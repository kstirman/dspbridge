"""Black-box WAV and controller checks for an embedded DSPBridge.

Run python3 -B controller_check.py /path/to/dspbridge-rust /path/to/rust.
The sockets are loopback-only, data are arithmetic markers, and no audio is played.
"""
import argparse
import errno
from array import array
from contextlib import contextmanager, ExitStack
from http.client import HTTPConnection
from http.server import ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit
from xml.etree import ElementTree as ET
from xml.sax.saxutils import escape
import os
import runpy
import socket
import struct
import subprocess
import sys
import threading
import time
import uuid

from replacement_check import AV, CONTROL, Handler, HOST, compare, envelope, require

RATE = 44100
CURRENT = 'SetAVTransportURI'
NEXT = 'SetNextAVTransportURI'
JPLAY = 'JPLAY/test'
STUDIO = 'Audirvana/test'
PCM_GUID = bytes.fromhex('0100000000001000800000aa00389b71')


def chunk(name, payload):
    return struct.pack('<4sI', name, len(payload)) + payload + bytes(len(payload) & 1)


def wave(raw, bits, rate=RATE, *, extensible=False, guid=PCM_GUID, channels=2,
         code=1, mask=3, valid=None, extra=b''):
    stride = bits // 8 * channels
    fmt = struct.pack('<HHIIHH', 0xfffe if extensible else code, channels, rate,
                      rate * stride, stride, bits)
    if extensible:
        fmt += struct.pack('<HHI16s', 22, bits if valid is None else valid, mask, guid)
    return chunk(b'RIFF', b'WAVE' + extra + chunk(b'fmt ', fmt) + chunk(b'data', raw))


def marks(bits, frames, seed=1):
    """Distinct signed channels, extrema, low bits and nonzero partial final blocks."""
    width = bits // 8
    limit = 1 << (bits - 1)
    values = (-limit, limit - 1, -1, 0, 1, -257, 259, limit // 3 + seed)
    marker = bytearray(frames * 2 * width)
    for n in (*range(23), 8191, 8192, 16385, 44100, 65535, frames - 1):
        if n >= frames:
            continue
        for ch in (0, 1):
            i = (n * 2 + ch) * width
            value = values[(n * 3 + ch + seed) % len(values)]
            marker[i:i + width] = value.to_bytes(width, 'little', signed=True)
    return bytes(marker)


def fir_check(actual, raw, bits, prior=None):
    """Independent two-tap FIR reference. Allow one output unit for S24 rounding."""
    size = bits // 8
    require(len(actual) * size == 3 * len(raw), 'wrong FIR frame count')
    prior = list(prior or [0, 0])
    for index in range(0, len(actual), 3):
        channel = (index // 3) % 2
        offset = index // 3 * size
        value = int.from_bytes(raw[offset:offset + size], 'little', signed=True)
        expected = (value * .5 + prior[channel] * .25) * 2 ** (24 - bits)
        prior[channel] = value
        got = int.from_bytes(actual[index:index + 3], 'little', signed=True)
        require(abs(got - expected) <= 1, f'bad FIR at sample {index // 3}: {got} vs {expected}')


def put(blob, offset, code, value):
    new = bytearray(blob)
    struct.pack_into('<' + code, new, offset, value)
    return bytes(new)


def dop_blob(width):
    # Both channels carry alternating top bytes. Use inert zero payloads.
    marker = lambda n: (bytes(width - 1) + bytes([n])) * 2
    data = (marker(0x05) + marker(0xfa)) * 88200
    return wave(data, width * 8, rate=176400, extensible=width == 4, valid=24)


def invalid_sources():
    raw = marks(24, 500)
    wav = wave(raw, 24)
    return {
        'float': wave(marks(32, 500), 32, code=3),
        'mono': wave(raw, 24, channels=1),
        'rate': wave(raw, 24, rate=12345),
        'depth': wave(raw, 8),
        'dsd': b'DSD ' + wav[4:],
        'bad_align': put(wav, 32, 'H', 4),
        'bad_bytes_per_second': put(wav, 28, 'I', RATE),
        'truncated': wav[:-6],
        'bad_chunk': put(wav, 40, 'I', 0xffffffff),
        'partial_frame': wave(raw[:-2], 24),
        'empty': wave(b'', 24),
        'ext_float': wave(raw, 24, extensible=True, guid=b'\x03' + PCM_GUID[1:]),
    }


class Fixture(Handler):
    def do_HEAD(self):
        self.source(True)

    def do_GET(self):
        if self.server.wav is None:
            return super().do_GET()
        self.source(False)

    def source(self, head):
        self.server.reads.append((self.path, self.headers.get('Range')))
        blob = self.server.wav.get(self.path)
        if blob is None:
            return self.send_error(404)
        total = len(blob)
        start, end = 0, total - 1
        spec = self.headers.get('Range')
        if spec:
            first, last = spec.removeprefix('bytes=').split('-')
            start = int(first) if first else max(0, total - int(last))
            if last and first:
                end = min(int(last), end)
            if start > end:
                return self.send_error(416)
        self.send_response(206 if spec else 200)
        self.send_header('Content-Length', str(end - start + 1))
        self.send_header('Content-Type', 'audio/wav')
        self.send_header('Accept-Ranges', 'bytes')
        if spec:
            self.send_header('Content-Range', f'bytes {start}-{end}/{total}')
        self.end_headers()
        if not head:
            try:
                self.wfile.write(blob[start:end + 1])
            except (BrokenPipeError, ConnectionResetError):
                pass


@contextmanager
def listener(wav=None):
    with ThreadingHTTPServer((HOST, 0), Fixture) as server:
        server.wav = wav
        server.current = server.next_track = ''
        server.actions, server.reads, server.reject, server.drop = [], [], None, None
        server.playing = False
        server.sources = {}
        server.url = f'http://{HOST}:{server.server_port}'
        thread = threading.Thread(target=server.serve_forever, args=(.05,), daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join(timeout=2)


def has_second_peer():
    # Darwin normally assigns only 127.0.0.1. Never change host networking.
    if sys.platform == 'darwin':
        with socket.socket() as probe:
            try:
                probe.bind(('127.0.0.2', 0))
            except OSError as exc:
                if exc.errno != errno.EADDRNOTAVAIL:
                    raise
                print('SKIP second loopback IP unavailable on this Mac', flush=True)
                return False
    return True


def exchange(url, method='GET', headers=None, body=None, expected=200, peer=HOST):
    address = urlsplit(url)
    require(address.scheme == 'http' and address.hostname == HOST and address.port
            and not address.query and not address.fragment, 'expected loopback target')
    require(peer in (HOST, '127.0.0.2'), 'non-loopback peer')
    conn = HTTPConnection(HOST, address.port, timeout=8, source_address=(peer, 0))
    try:
        conn.request(method, address.path, headers=headers or {}, body=body)
        response = conn.getresponse()
        allowed = (expected,) if isinstance(expected, int) else expected
        require(response.status in allowed, f'{method} HTTP {response.status}, expected {expected}')
        return response.headers, response.read()
    finally:
        conn.close()


def action(bridge, verb, agent, expected=200, peer=HOST, **fields):
    headers = {'Content-Type': 'text/xml', 'SOAPAction': f'"{AV}#{verb}"'}
    if agent is not None:
        headers['User-Agent'] = agent
    return exchange(bridge + CONTROL, 'POST', headers,
                    envelope(verb, dict(InstanceID='0', **fields)), expected, peer)[1]


def didl(uri, *, title='Marker', duration='00:00:02.002', bits=24, resource=None, size=None, rate=RATE):
    mime = 'audio/flac' if uri.endswith('.flac') else 'audio/wav'
    extra = f' duration="{duration}"' if duration is not None else ''
    if size is not None:
        extra += f' size="{size}"'
    return ('<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" '
            'xmlns:dc="http://purl.org/dc/elements/1.1/" '
            'xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/">'
            '<item id="1" parentID="0" restricted="1">'
            f'<dc:title>{escape(title)}</dc:title>'
            '<upnp:class>object.item.audioItem.musicTrack</upnp:class>'
            f'<res protocolInfo="http-get:*:{mime}:*" sampleFrequency="{rate}" '
            f'bitsPerSample="{bits}" nrAudioChannels="2"{extra}>'
            f'{escape(uri if resource is None else resource)}</res></item></DIDL-Lite>')


def select(bridge, source, agent=STUDIO, next_track=False, expected=200, metadata=None, peer=HOST):
    if metadata is None:
        metadata = didl(source) if source else ''
    key = 'Next' if next_track else 'Current'
    action(bridge, NEXT if next_track else CURRENT, agent, expected, peer,
           **{key + 'URI': source, key + 'URIMetaData': metadata})


def profiles(rust):
    runpy.run_path(str(rust / 'profiles.py'))
    taps = array('d', [.5, .25] + [0.] * 65534)
    runpy.run_path(str(rust / 'comparison.py'))['profiles'](RATE, (taps, taps), trim=0.)


@contextmanager
def launch(binary, renderer, source, profile):
    with socket.socket() as reserved:
        reserved.bind((HOST, 0))
        base = f'http://{HOST}:{reserved.getsockname()[1]}'
    uid = str(uuid.uuid4())
    env = dict(PATH=os.environ.get('PATH', ''), LISTEN=base[7:], RENDERER=renderer.url[7:],
               RENDERER_UDN='fixture', SOURCE_PORT=str(renderer.server_port),
               AUDIRVANA_PORT=str(source.server_port), BRIDGE_UUID=uid, DSP_ENGINE='embedded',
               CONFIRM_TRANSPORT='1', FIR_HANDOFF='1', PREPARE_SEEK='1', PROFILE=profile,
               UNITY_NATIVE_DEPTH='1', BYPASS='0', FRAME_SIGNAL='1', DELIVERY_MODE='standard',
               TRANSPORT_LOCK=str(Path.cwd() / 'shared.lock'), ALBUM_PREFETCH=os.environ.get('ALBUM_PREFETCH','0'))
    with subprocess.Popen([binary], env=env) as child:
        try:
            for _ in range(100):
                require(child.poll() is None, 'bridge exited before ready')
                try:
                    doc = ET.fromstring(exchange(base + '/device.xml')[1])
                    require(doc.findtext('.//UDN') == 'uuid:' + uid, 'wrong listener identity')
                    break
                except OSError:
                    time.sleep(.04)
            else:
                raise TimeoutError('bridge listener not ready')
            yield base
        finally:
            child.terminate()
            try:
                child.wait(timeout=4)
            except subprocess.TimeoutExpired:
                child.kill()


def name(number):
    return f'/audirvana/audio_f_{number}.wav'


def path(source, number):
    return source.url + name(number)


def canonical_pcm(link, nbytes, bits):
    length = nbytes + 44
    headers, empty = exchange(link, 'HEAD')
    require(not empty and int(headers.get('Content-Length', -1)) == length, 'invalid HEAD')
    headers, body = exchange(link)
    require(int(headers.get('Content-Length', -1)) == length and len(body) == length,
            'inconsistent WAV length')
    compare(body[:44], wave(bytes(nbytes), bits)[:44], 'canonical header')
    for spec, start, end in [('bytes=17-57', 17, 57), ('bytes=175-182', 175, 182),
                             ('bytes=-83', length - 83, length - 1)]:
        headers, part = exchange(link, headers={'Range': spec}, expected=206)
        require(headers.get('Content-Range') == f'bytes {start}-{end}/{length}', 'invalid range bounds')
        compare(part, body[start:end + 1], spec)
    headers, _ = exchange(link, headers={'Range': f'bytes={length}-'}, expected=416)
    require(headers.get('Content-Range') == f'bytes */{length}', 'missing unsatisfiable range length')
    return body


def pack24(pcm32):
    # Unity cannot represent the last eight bits of an S32 sample in packed S24.
    return b''.join(pcm32[i + 1:i + 4] for i in range(0, len(pcm32), 4))


def unity_check(actual, raw, bits):
    if bits in (16, 24):
        compare(actual, raw, 'identity samples')
        return
    reference = pack24(raw)
    require(len(actual) == len(reference), 'wrong 32-bit conversion length')
    for i in range(0, len(reference), 3):
        got = int.from_bytes(actual[i:i + 3], 'little', signed=True)
        want = int.from_bytes(reference[i:i + 3], 'little', signed=True)
        require(abs(got - want) <= 1, f'32-bit conversion failed at {i // 3}')


def playback(bridge, renderer, source, profile, bits, number, **kwargs):
    frames = RATE * 2 + 97
    logical = kwargs.get('valid', bits)
    raw = marks(logical, frames)
    if logical != bits:
        width = logical // 8
        raw = b''.join(bytes(4 - width) + raw[i:i + width] for i in range(0, len(raw), width))
    source.wav[name(number)] = wave(raw, bits, **kwargs)
    original = path(source, number)
    select(bridge, original, metadata=didl(original, bits=logical))
    link = renderer.current
    marker = 'aux-' if profile == 'unity' else 'afx-'
    require(link.startswith(bridge + '/audio/' + marker) and '/audirvana/' not in link,
            'wrong Studio media link')
    action(bridge, 'Play', STUDIO, Speed='1')
    for controller in (JPLAY, None, STUDIO):
        position = action(bridge, 'GetPositionInfo', controller)
        visible = ET.fromstring(position).findtext('.//{*}TrackURI')
        require(visible == (original if controller == STUDIO else link), 'wrong reply visibility')
    route = link.replace('/audio/', '/local-source/')
    compare(exchange(route)[1], (source.url + '/audirvana/').encode(), 'sanitized origin')
    depth = 16 if profile == 'unity' and logical == 16 else 24
    stride = depth // 4
    output = canonical_pcm(link, frames * stride, depth)
    if profile == 'unity':
        unity_check(output[44:], marks(logical, frames), logical)
    else:
        fir_check(output[44:], raw, bits)
    mark = len(renderer.actions)
    action(bridge, 'Seek', STUDIO, Unit='REL_TIME', Target='00:00:01')
    require(renderer.actions[mark:].count('Seek') == 1, 'renderer did not receive one seek')
    offset = 44 + RATE * stride
    reads = len(source.reads)
    headers, result = exchange(link, headers={'Range': f'bytes={offset}-'}, expected=206)
    require(len(source.reads) == reads, 'seek ignored prepared range and fetched a second copy')
    require(headers.get('Content-Range') == f'bytes {offset}-{len(output)-1}/{len(output)}',
            'seek byte offsets')
    compare(result, output[offset:], 'prepared seek suffix')
    print('PASS', profile, bits, '→', depth, 'PCM, HEAD, GET, ranges, seek', sorted(kwargs), flush=True)


def transition(bridge, renderer, source):
    # Both candidates are preloaded while A remains current. C must use A's
    # final sample, even when B and C have different source container depths.
    tracks = [(16, 0), (24, 1), (32, 2)]
    output = []
    for index, (bits, seed) in enumerate(tracks):
        number = 200 + index
        raw = marks(bits, 8192 + 11, seed)
        source.wav[name(number)] = wave(raw, bits)
        uri = path(source, number)
        select(bridge, uri, next_track=index > 0,
               metadata=didl(uri, bits=bits, duration='00:00:00.186', size=len(source.wav[name(number)])))
        if not index:
            action(bridge, 'Play', STUDIO, Speed='1')
        link = renderer.next_track if index else renderer.current
        body = exchange(link)[1][44:]
        if not index:
            fir_check(body, raw, bits)
            output = [int.from_bytes(raw[i:i + 2], 'little', signed=True)
                      for i in (len(raw) - 4, len(raw) - 2)]
            require(any(output), 'fixture needs nonzero A tail')
        else:
            # Check B and C as independent immediate successors, never A→B→C.
            prior = [v << (bits - 16) for v in output]
            fir_check(body, raw, bits, prior)
    print('PASS FIR mixed-depth predecessor after queue replacement', flush=True)


DENIED = tuple(range(400, 600))


def unchanged(renderer, operation, label, *, allow_reads=False):
    mark = len(renderer.actions)
    before = renderer.current, renderer.next_track, renderer.playing
    operation()
    actions = renderer.actions[mark:]
    if allow_reads:
        actions = [verb for verb in actions if not verb.startswith('Get')]
    require(not actions, f'{label} sent {actions} to renderer')
    require(before == (renderer.current, renderer.next_track, renderer.playing),
            f'{label} changed renderer state')


def invalid_headers(bridge, renderer, source):
    cases = invalid_sources()
    for number, (case, blob) in enumerate(cases.items(), start=300):
        source.wav[name(number)] = blob
        uri = path(source, number)
        mark = len(source.reads)
        try:
            unchanged(renderer, lambda: select(bridge, uri, expected=DENIED), case)
            require(len(source.reads) > mark, f'{case} did not exercise header inspection')
        except AssertionError as error:
            raise AssertionError(f'{case}: {error}') from error
    print('PASS rejected', len(cases), 'malformed or unsupported WAVs before renderer mutation',
          flush=True)


def detect_dop(bridge, renderer, source):
    # Check a valid high-rate control so rejecting the sample rate alone cannot pass.
    for number, width in [(321, 3), (322, 4)]:
        blob = dop_blob(width)
        source.wav[name(number)] = blob
        uri = path(source, number)
        metadata = didl(uri, duration='00:00:01', rate=176400, size=len(blob))
        unchanged(renderer, lambda: select(bridge, uri, expected=DENIED, metadata=metadata),
                  f'DoP in {8 * width} bits')
    uri = path(source, 323)
    raw = marks(24, 176400)
    source.wav[name(323)] = wave(raw, 24, rate=176400)
    select(bridge, uri, metadata=didl(uri, duration='00:00:01', rate=176400))
    action(bridge, 'Play', STUDIO, Speed='1')
    compare(exchange(renderer.current)[1], wave(raw, 24, rate=176400), 'high-rate Unity')
    print('PASS DoP markers in two containers denied and high-rate PCM retained', flush=True)


def probes(bridge, renderer, source):
    valid = path(source, 110)
    source.wav[name(0)] = source.wav[name(110)]
    for file in ('/audirvana/test.wav', '/audirvana/capability.wav', '/test.wav'):
        source.wav[file] = source.wav[name(110)]
    zero = path(source, 0)
    cases = [
        ('test path', source.url + '/audirvana/test.wav', None),
        ('capability', source.url + '/audirvana/capability.wav', None),
        ('outside path', source.url + '/test.wav', None),
        ('wrong port', renderer.url + name(110), None),
        ('query', valid + '?fixture=1', None),
        ('fragment', valid + '#fixture', None),
        ('wrong scheme', valid.replace('http:', 'https:'), None),
        ('empty metadata', zero, ''),
        ('no title', zero, didl(zero, title='')),
        ('missing duration', zero, didl(zero, duration=None)),
        ('wrong resource', valid, didl(valid, resource=zero)),
        ('wrong format', valid, didl(valid).replace('audio/wav', 'audio/dsd')),
        ('multiple tracks', valid, didl(valid).replace('</item>', '</item><item/>')),
        ('duration mismatch', valid, didl(valid, duration='00:15:00')),
        ('valid address without DIDL', valid, ''),
        ('valid address without title', valid, didl(valid, title='')),
        ('valid address without duration', valid, didl(valid, duration=None)),
    ]
    for case, uri, metadata in cases:
        try:
            unchanged(renderer, lambda: select(bridge, uri, expected=DENIED, metadata=metadata), case)
        except AssertionError as error:
            raise AssertionError(f'{case}: {error}') from error
    clients = [(None, HOST), ('Other/test', HOST), ('Linux/test UPnP/1.0 libupnp/1.2.3', HOST), (JPLAY, HOST)]
    if has_second_peer():
        clients.append((STUDIO, '127.0.0.2'))
    for agent, peer in clients:
        unchanged(renderer, lambda: select(bridge, valid, agent, expected=DENIED, peer=peer),
                  f'wrong application or peer {agent} {peer}')
    print('PASS', len(cases), 'probe, origin and DIDL rejections and', len(clients), 'foreign clients', flush=True)


def stale(bridge, renderer, agent, uri):
    for verb, fields in [('Pause', {}), ('Play', {'Speed': '1'}), ('Stop', {}),
                         ('Seek', {'Unit': 'REL_TIME', 'Target': '00:00:01'}),
                         (NEXT, {'NextURI': '', 'NextURIMetaData': ''}),
                         (NEXT, {'NextURI': uri, 'NextURIMetaData': didl(uri)})]:
        label = f'{agent} {verb}'
        try:
            unchanged(renderer, lambda: action(bridge, verb, agent, DENIED, **fields),
                      label, allow_reads=True)
        except AssertionError as error:
            raise AssertionError(f'{label}: {error}') from error


def discovery(bridge, renderer):
    before = list(renderer.actions)
    cm = 'urn:schemas-upnp-org:service:ConnectionManager:1'
    body = envelope('GetProtocolInfo', {}).replace(AV.encode(), cm.encode())
    clients = [(HOST, STUDIO), (HOST, None), (HOST, JPLAY)]
    if has_second_peer():
        clients.append(('127.0.0.2', JPLAY))
    for peer, client in clients:
        headers = {'SOAPAction': f'"{cm}#GetProtocolInfo"', 'Content-Type': 'text/xml'}
        if client:
            headers['User-Agent'] = client
        _, raw = exchange(bridge + '/ConnectionManager/control', 'POST', headers, body, peer=peer)
        formats = ET.fromstring(raw).findtext('.//{*}Sink').split(',')
        require(('http-get:*:audio/flac:*' in formats) == (client != STUDIO) and
                ('http-get:*:audio/wav:*' in formats) == (peer == HOST), 'wrong input capabilities')
    require(before == renderer.actions, 'discovery touched the renderer')
    print('PASS FLAC discovery and host-only WAV capability', flush=True)


def ownership(unity, fir, renderer, source):
    local = renderer.url + '/minimserver/A.flac'
    studio = path(source, 110)
    select(unity, local, JPLAY)
    action(unity, 'Play', JPLAY, Speed='1')
    first = renderer.current
    require(first.startswith(unity + '/audio/jul-'), 'missing original JPLAY selection')
    probes(unity, renderer, source)
    invalid_headers(unity, renderer, source)
    stale(unity, renderer, STUDIO, studio)
    action(unity, 'Play', JPLAY, Speed='1')
    require(renderer.current == first, 'denied command displaced active owner')

    # Exercise an additional controller submitting the same permitted FLAC format.
    select(unity, local, 'ControlPoint/1')
    action(unity, 'Play', 'ControlPoint/2', Speed='1')
    stale(unity, renderer, JPLAY, local)
    select(unity, local, JPLAY)
    action(unity, 'Play', JPLAY, Speed='1')
    first = renderer.current
    print('PASS additional FLAC controller and return to JPLAY', flush=True)

    # Renderer fault on an otherwise valid switch must not revoke the owner.
    renderer.reject = CURRENT
    select(fir, studio, expected=500)
    require(renderer.reject is None and renderer.current == first, 'renderer fault missing')
    stale(fir, renderer, STUDIO, studio)
    action(unity, 'Play', JPLAY, Speed='1')

    # Same bridge, same peer IP. The only controller distinction is the family.
    select(unity, studio)
    action(unity, 'Play', STUDIO, Speed='1')
    require(renderer.current.startswith(unity + '/audio/aux-'), 'local explicit switch failed')
    for client in (JPLAY, None, 'Other/test'):
        stale(unity, renderer, client, local)
    action(unity, 'Play', STUDIO, Speed='1')
    print('PASS same-IP ownership, renderer rejection and ambiguous clients', flush=True)

    # Same family and same IP, but a different process owns the shared renderer.
    select(fir, studio)
    action(fir, 'Play', STUDIO, Speed='1')
    require(renderer.current.startswith(fir + '/audio/afx-'), 'FIR switch failed')
    stale(unity, renderer, STUDIO, studio)
    stale(unity, renderer, JPLAY, local)
    action(fir, 'Play', STUDIO, Speed='1')
    select(unity, local, JPLAY)
    action(unity, 'Play', JPLAY, Speed='1')
    stale(fir, renderer, STUDIO, studio)
    stale(fir, renderer, JPLAY, local)
    require(renderer.current.startswith(unity + '/audio/jul-'), 'reverse switch failed')
    action(unity, 'Stop', JPLAY)
    require(not renderer.playing, 'owner Stop was not delivered')
    select(fir, studio)
    action(fir, 'Play', STUDIO, Speed='1')
    require(renderer.current.startswith(fir + '/audio/afx-') and renderer.playing,
            'switch after Stop failed')
    stale(unity, renderer, JPLAY, local)
    print('PASS shared-lock ownership, stale writes, reverse switch and switch after Stop', flush=True)


def fixture_checks(renderer, source):
    original = path(source, 110)
    select(renderer.url, original)
    require(renderer.current == original, 'fixture command missing')
    headers, raw = exchange(original)
    require(raw == source.wav[name(110)] and int(headers['Content-Length']) == len(raw),
            'fixture response mismatch')
    headers, part = exchange(original, headers={'Range': 'bytes=7-64'}, expected=206)
    compare(part, raw[7:65], 'fixture range')
    headers, _ = exchange(original, 'HEAD')
    require(int(headers['Content-Length']) == len(raw), 'fixture HEAD mismatch')
    action(renderer.url, 'Play', STUDIO, Speed='1')
    unchanged(renderer, lambda: None, 'fixture')
    try:
        unchanged(renderer, lambda: action(renderer.url, 'Stop', JPLAY), 'broken')
    except AssertionError:
        pass
    else:
        raise AssertionError('fixture missed a stale command')
    sample = (1000).to_bytes(2, 'little', signed=True)
    positive = sample + bytes(6)
    result = (128000).to_bytes(3, 'little') + bytes(3) + (64000).to_bytes(3, 'little') + bytes(3)
    fir_check(result, positive, 16)
    try:
        fir_check(bytes(12), positive, 16)
    except AssertionError:
        pass
    else:
        raise AssertionError('fixture missed FIR mismatch')
    print('PASS fixture header, origin, range, renderer, stale-write and FIR controls')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('binary', type=Path)
    parser.add_argument('rust', type=Path)
    parser.add_argument('--fixture-only', action='store_true')
    args = parser.parse_args()
    binary, rust = args.binary.resolve(), args.rust.resolve()
    require(sys.byteorder == 'little', 'requires little-endian profile generation')
    with ExitStack() as stack:
        scratch = stack.enter_context(TemporaryDirectory())
        stack.callback(os.chdir, Path.cwd())
        os.chdir(scratch)
        profiles(rust)
        renderer = stack.enter_context(listener())
        source = stack.enter_context(listener({}))
        source.wav[name(110)] = wave(marks(24, RATE * 2 + 97), 24)
        subprocess.run([os.environ.get('FFMPEG', 'ffmpeg'), '-nostdin', '-v', 'error',
                        '-f', 's24le', '-ar', str(RATE), '-ac', '2', '-i', '-', 'A.flac'],
                       input=marks(24, RATE * 2 + 97), check=True, timeout=10)
        renderer.sources['A'] = Path('A.flac').read_bytes()
        if args.fixture_only:
            return fixture_checks(renderer, source)
        unity = stack.enter_context(launch(binary, renderer, source, 'unity'))
        fir = stack.enter_context(launch(binary, renderer, source, 'fir'))
        for profile, bridge in [('unity', unity), ('fir', fir)]:
            for number, (bits, options) in enumerate([
                (16, {}), (24, {}), (32, {}),
                (24, {'extra': chunk(b'JUNK', b'odd')}),
                (32, {'extensible': True, 'valid': 16}),
                (32, {'extensible': True, 'valid': 24}),
                (32, {'extensible': True, 'valid': 32}),
            ], start=111):
                playback(bridge, renderer, source, profile, bits, number, **options)
        discovery(unity, renderer)
        detect_dop(unity, renderer, source)
        transition(fir, renderer, source)
        ownership(unity, fir, renderer, source)


if __name__ == '__main__':
    main()
