"""Black-box DSPBridge exercise with a loopback-only source and renderer.

python3 -B replacement_check.py /path/to/dspbridge-rust /path/to/rust
Only synthetic sample markers are encoded. No audio output, services or hardware.
"""
from array import array
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit
from xml.etree import ElementTree as ET
from xml.sax.saxutils import escape
import argparse
import os
import runpy
import socket
import struct
import subprocess
import sys
import threading
import time
import uuid

AV = 'urn:schemas-upnp-org:service:AVTransport:1'
HOST = '127.0.0.1'
RATE = 44100
BYTES = 6
SEEK = 44 + RATE * BYTES
CONTROL = '/AVTransport/control'
ROOT = b'<root><device><UDN>fixture</UDN><friendlyName/><modelName/><manufacturer/></device><URLBase/></root>'


def require(ok, detail):
    if not ok:
        raise AssertionError(detail)


def request(url, data=None, headers=None, expected=200, sent=None):
    parsed = urlsplit(url)
    require(parsed.scheme == 'http' and parsed.hostname == HOST and parsed.port,
            'refusing non-loopback URL')
    conn = HTTPConnection(HOST, parsed.port, timeout=8)
    try:
        conn.request('GET' if data is None else 'POST', parsed.path,
                     body=data, headers=headers or {})
        if sent is not None:
            sent.set()
        response = conn.getresponse()
        allowed = expected if isinstance(expected,tuple) else (expected,)
        require(response.status in allowed, f'HTTP {response.status} expected {expected}')
        return response.read()
    finally:
        conn.close()


def envelope(action, fields):
    values = ''.join(f'<{k}>{escape(v)}</{k}>' for k, v in fields.items())
    return ('<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">'
            f'<s:Body><u:{action} xmlns:u="{AV}">{values}</u:{action}>'
            '</s:Body></s:Envelope>').encode()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_): pass

    def send(self, code, payload, mime, headers=None):
        self.send_response(code)
        self.send_header('Content-Type', mime)
        self.send_header('Content-Length', str(len(payload)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        try:
            self.wfile.write(payload)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def do_GET(self):
        if self.path == '/description.xml':
            return self.send(200, ROOT, 'text/xml')
        name = self.path.split('/')[-1].removesuffix('.flac')
        source = self.server.sources.get(name)
        if source is None or self.path != f'/minimserver/{name}.flac':
            return self.send_error(404)
        spec = self.headers.get('Range')
        self.server.reads.append((name, spec))
        if spec is None:
            return self.send(200, source, 'audio/flac')
        first, last = spec.removeprefix('bytes=').split('-')
        start, end = int(first), min(int(last or len(source)-1), len(source)-1)
        if start > end:
            return self.send_error(416)
        self.send(206, source[start:end+1], 'audio/flac',
                  {'Content-Range': f'bytes {start}-{end}/{len(source)}'})

    def do_POST(self):
        if self.path != CONTROL:
            return self.send_error(404)
        action = ET.fromstring(self.rfile.read(int(self.headers['Content-Length']))).find('{*}Body')[0]
        method = action.tag.split('}')[-1]
        server = self.server
        server.actions.append(method)
        out = {}
        if method == server.reject:
            server.reject = None
            return self.send(500, envelope('Fault', {'faultstring': 'rejected'}), 'text/xml')
        if method == 'SetAVTransportURI':
            server.current = action.findtext('{*}CurrentURI', '')
            server.next_track = ''
            server.playing = False
        elif method == 'SetNextAVTransportURI':
            server.next_track = action.findtext('{*}NextURI', '')
        elif method == 'Stop':
            server.next_track = ''
            server.playing = False
        elif method == 'Play':
            server.playing = True
        elif method == 'GetPositionInfo':
            out = {'Track': '1', 'TrackURI': server.current, 'TrackMetaData': '',
                   'RelTime': '0:00:00', 'TrackDuration': '0:00:02'}
        elif method == 'GetMediaInfo':
            out = {'CurrentURI': server.current, 'NextURI': server.next_track}
        elif method == 'GetTransportInfo':
            out = {'CurrentTransportState': 'PLAYING' if server.playing else 'STOPPED',
                   'CurrentTransportStatus': 'OK',
                   'CurrentSpeed': '1'}
        elif method != 'Seek':
            return self.send_error(400)
        if method == server.drop:
            server.drop = None
            self.close_connection = True
            self.connection.shutdown(socket.SHUT_RDWR)
            return
        self.send(200, envelope(method+'Response', out), 'text/xml')


def data(frames, value):
    # A distinct last-sample impulse on each track makes the previous track observable.
    samples = bytearray(frames*BYTES)
    for position, sample in ((0, 7001), (frames//2, -50103), (frames-1, value)):
        for ch, amplitude in enumerate((sample, -sample)):
            i = position * BYTES + ch*3
            samples[i:i+3] = amplitude.to_bytes(3, 'little', signed=True)
    return bytes(samples)


def prepare(root):
    require(sys.byteorder == 'little', 'requires little-endian profile generation')
    runpy.run_path(str(root/'profiles.py'))
    taps = array('d', [0.7, 0.12]+[0.]*65533+[0.013])
    runpy.run_path(str(root/'comparison.py'))['profiles'](RATE, (taps, taps))
    a = data(2*RATE+133, 81371)
    b = data(22222, -100291)  # Full preload fits inside 256 KiB.
    c = data(2*RATE+93, 203941)
    raw = dict(A=a, B=b, C=c, L=data(30*RATE, 40711), AC=a+c, ABC=a+b+c)
    encoded = {}
    for name, samples in raw.items():
        path = Path(name+'.flac')
        subprocess.run([os.environ.get('FFMPEG','ffmpeg'), '-nostdin','-v','error',
                        '-f','s24le','-ar',str(RATE),'-ac','2','-i','-',str(path)],
                       input=samples, check=True,timeout=10)
        encoded[name] = path.read_bytes()
        info = int.from_bytes(encoded[name][18:26],'big')
        require(encoded[name].startswith(b'fLaC') and info>>44 == RATE
                and (info>>36)&31 == 23 and (info & ((1<<36)-1))*BYTES == len(samples),
                'bad FLAC fixture')
    lengths = {name: len(buf) for name,buf in raw.items()}
    for alias in ('D','E'):
        encoded[alias] = encoded['C']
        lengths[alias] = lengths['C']
    return encoded, lengths


def command(base, method, expected=200, **kv):
    return request(base+CONTROL, envelope(method, dict(InstanceID='0', **kv)),
                   {'Content-Type':'text/xml; charset=utf-8','SOAPAction':f'"{AV}#{method}"',
                    'User-Agent':'JPLAY/test'}, expected)


def compare(body, reference, step):
    if body != reference:
        difference = next((i for i,(x,y) in enumerate(zip(body,reference)) if x != y), None)
        raise AssertionError(f'{step} first differing byte {difference} lengths {len(body)}/{len(reference)}')


def run(server, target, base, lengths):
    def choose(name, next_track=False, reject=False, drop=False):
        uri = target+f'/minimserver/{name}.flac' if name else ''
        key = 'Next' if next_track else 'Current'
        method = 'SetNextAVTransportURI' if next_track else 'SetAVTransportURI'
        if reject:
            server.reject = method
        if drop:
            server.drop = method
        start = len(server.actions)
        command(base, method, 500 if reject else (200,502) if drop else 200,
                **{key+'URI':uri, key+'URIMetaData':''})
        require(server.reject is None, 'missing rejected command')
        if drop:
            actions = server.actions[start:]
            require(server.drop is None and actions.count(method)==1, 'dropped write was replayed or missing')
            after = actions[actions.index(method)+1:]
            require('GetMediaInfo' in after or ('GetPositionInfo' in after and not next_track),
                    'no reconciliation after lost reply')
        result = server.next_track if next_track else server.current
        if name and not reject:
            require(result.startswith(base+'/audio/'), 'missing rewritten link')
        if not next_track and not reject:
            command(base, 'Play', Speed='1')
        return result

    def get(uri, name, sent=None):
        b = request(uri, sent=sent)
        require(b[:4]==b'RIFF' and b[8:12]==b'WAVE' and len(b)==44+lengths[name], 'unexpected WAV')
        require(struct.unpack_from('<HI',b,22)==(2,RATE) and int.from_bytes(b[34:36],'little')==24,
                'wrong WAV format')
        return b[44:]

    ac = get(choose('AC'),'AC')
    abc = get(choose('ABC'),'ABC')
    cold_b = get(choose('B'),'B')
    cold_c = get(choose('C'),'C')
    before = ac[:lengths['A']]
    expected_b = abc[lengths['A']:lengths['A']+lengths['B']]
    after_a = ac[lengths['A']:]
    after_b = abc[lengths['A']+lengths['B']:]
    require(after_a[:6] != after_b[:6], 'fixture must distinguish A and B as predecessor')
    require(cold_b != expected_b and cold_c != after_a, 'fixture must distinguish fresh starts')
    # A deliberate Next of the original current file has a distinct identity.
    repeat = choose('A')
    compare(get(repeat, 'A'), before, 'repeat initial A')
    again = choose('A', True)
    require(again != repeat and choose('A', True) == again, 'repeat vs duplicate')
    require(choose('A') not in (again, repeat), 'explicit restart reused an old occurrence')
    print('PASS repeat and explicit restart', flush=True)
    failures = []
    for case in ('replace', 'advance', 'clear', 'cancel_range', 'reject_next', 'reject_current',
                 'seek', 'advance_seek', 'advance_range', 'churn', 'advance_churn',
                 'advance_stop_play', 'duplicate_next', 'advance_duplicate_next',
                 'lost_next', 'lost_current', 'early'):
        start = len(server.actions)
        try:
            a = choose('A')
            if case == 'early':
                b = choose('B',True)
                sent = threading.Event()
                with ThreadPoolExecutor(1) as pool:
                    future = pool.submit(get,b,'B',sent)
                    require(sent.wait(3),'B HTTP request missing')
                    time.sleep(.15)
                    require(not future.done(),'B completed before A was available')
                    compare(get(a,'A'), before, 'delayed A')
                    compare(future.result(timeout=4), expected_b,'B after delayed A')
            else:
                compare(get(a,'A'), before, 'fresh A')
            if case == 'cancel_range':
                b = choose('L', True)
                partial = request(b, headers={'Range':'bytes=0-65535'}, expected=206)
                require(len(partial)==65536 and partial[:4]==b'RIFF','short range')
            elif case != 'early':
                b = choose('B', True)
                compare(get(b,'B'), expected_b, 'B preload')
            require(server.current == a and server.next_track == b, 'unexpected playback before transition')
            if case.startswith('advance'):
                server.current, server.next_track = b, ''
            if case == 'clear':
                choose('',True)
                require(server.next_track=='', 'queue clear was not forwarded')
            if case == 'duplicate_next':
                require(choose('B',True)==b,'duplicate next changed link')
                compare(get(b,'B'),expected_b,'duplicate B read')
            if case == 'advance_duplicate_next':
                # A delayed repeat must use the already-playing link. The
                # renderer discards an exact match to prevent replaying B.
                mark = len(server.actions)
                forwarded = choose('B', True)
                require(server.actions[mark:].count('SetNextAVTransportURI') == 1,
                        'missing or repeated next command after transition')
                require(forwarded == server.current == b,
                        'duplicate next after transition would replay B')
                server.next_track = ''
                compare(get(b, 'B'), expected_b, 'active B after duplicate next')
            if case == 'advance_stop_play':
                command(base,'Stop')
                command(base,'Play',Speed='1')
                require(server.current==b and server.playing,'replay lost B')
                compare(get(b,'B'), cold_b, 'B after Stop and Play')
            elif case == 'lost_current':
                c=choose('C',drop=True)
                compare(get(c,'C'), cold_c, 'new C after dropped reply')
            elif case in ('reject_next','reject_current'):
                choose('C', case=='reject_next', True)
                require(server.current==a and server.next_track==b, 'mock changed after fault')
                compare(get(b,'B'), expected_b, 'retained B after rejected C')
            else:
                if case.endswith('churn'):
                    for candidate in ('D','E'):
                        compare(get(choose(candidate, True), candidate),
                                after_b if case.startswith('advance') else after_a,
                                candidate + ' handoff under churn')
                c = choose('C',True,drop=case=='lost_next')
                if case == 'seek':
                    mark = len(server.reads)
                    command(base,'Seek',Unit='REL_TIME',Target='0:00:01')
                    reads = server.reads[mark:]
                    require(any(name=='A' for name,_ in reads) and not any(name=='B' for name,_ in reads),
                            f'seek prepared wrong track {reads}')
                    seek = request(a,headers={'Range':f'bytes={SEEK}-'},expected=206)
                    compare(seek, before[SEEK-44:], 'A seek response')
                if case in ('advance_seek', 'advance_range', 'advance_churn', 'advance_duplicate_next'):
                    # B is playing and C is queued. Re-reading B must still use
                    # the same A history as its initial preloaded representation.
                    if case == 'advance_seek':
                        command(base,'Seek',Unit='REL_TIME',Target='0:00:00')
                    duplicate = request(b,headers={'Range':'bytes=44-'},expected=206)
                    compare(duplicate, expected_b, 'active B re-read while C queued')
                compare(get(c,'C'), after_b if case.startswith('advance') else after_a, 'C handoff')
            print('PASS',case,'actions',server.actions[start:],flush=True)
        except (OSError, AssertionError) as exc:
            print('FAIL',case,str(exc),'actions',server.actions[start:],flush=True)
            failures.append(case)
    require(not failures, f'failed cases {failures}')


def main(profile='fir', native='0'):
    p=argparse.ArgumentParser()
    p.add_argument('binary',type=Path)
    p.add_argument('rust',type=Path)
    p.add_argument('--fixture-only',action='store_true')
    args=p.parse_args()
    binary, rust = args.binary.resolve(), args.rust.resolve()
    old=Path.cwd()
    with TemporaryDirectory() as scratch, ThreadingHTTPServer((HOST,0),Handler) as server:
        os.chdir(scratch)
        server.current=server.next_track=''
        server.actions,server.reads,server.reject,server.drop=[],[],None,None
        server.playing=False
        target=f'http://{HOST}:{server.server_port}'
        threading.Thread(target=server.serve_forever,args=(.05,),daemon=True).start()
        try:
            server.sources, lengths=prepare(rust)
            if args.fixture_only:
                uri=target+'/minimserver/B.flac'
                command(target,'SetAVTransportURI',CurrentURI=uri)
                command(target,'SetNextAVTransportURI',NextURI='C')
                server.reject='SetNextAVTransportURI'
                command(target,'SetNextAVTransportURI',500,NextURI='D')
                require(server.next_track=='C' and server.current==uri,'mock fault behavior')
                for method in ('GetPositionInfo','GetMediaInfo','GetTransportInfo'):
                    ET.fromstring(command(target,method))
                server.drop = 'SetNextAVTransportURI'
                try:
                    command(target,server.drop,NextURI='E')
                except ConnectionError:
                    pass
                else:
                    raise AssertionError('mock did not drop reply')
                require(server.next_track=='E' and server.drop is None, 'lost write did not apply')
                compare(request(uri,headers={'Range':'bytes=11-21'},expected=206),server.sources['B'][11:22],'mock range')
                print('PASS synthetic fixture, profile, control, fault and range mock only')
                return
            with socket.socket() as reserved:
                reserved.bind((HOST,0))
                base=f'http://{HOST}:{reserved.getsockname()[1]}'
            env=dict(os.environ, LISTEN=base[7:], RENDERER=target[7:], RENDERER_UDN='fixture',
                     SOURCE_PORT=str(server.server_port), BRIDGE_UUID=str(uuid.uuid4()),
                     DSP_ENGINE='embedded', CONFIRM_TRANSPORT='1', FIR_HANDOFF='1',
                     PREPARE_SEEK='1', PROFILE=profile, UNITY_NATIVE_DEPTH=native, BYPASS='0', FRAME_SIGNAL='1',
                     DELIVERY_MODE='standard', CHECK_PROFILES='0', DSP_DIAGNOSTICS='0')
            env.setdefault('ALBUM_PREFETCH','0')
            env['TRANSPORT_LOCK']=str(Path(scratch)/'transport.lock')
            env.pop('DSP_STATUS_SOCKET',None)
            with subprocess.Popen([binary],env=env) as child:
                try:
                    for _ in range(100):
                        require(child.poll() is None,'child exited')
                        try:
                            descriptor=ET.fromstring(request(base+'/device.xml'))
                            require(descriptor.findtext('.//UDN')=='uuid:'+env['BRIDGE_UUID'],'wrong listener')
                            break
                        except OSError:
                            time.sleep(.04)
                    else:
                        raise TimeoutError('bridge listener not ready')
                    run(server,target,base,lengths)
                finally:
                    child.terminate()
                    try:
                        child.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        child.kill()
        finally:
            server.shutdown()
            os.chdir(old)


if __name__=='__main__':
    main()
