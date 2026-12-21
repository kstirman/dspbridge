"""Fault injection on loopback only. No provider links or real renderer."""
from http.client import IncompleteRead
from http.server import ThreadingHTTPServer
import os
from pathlib import Path
import runpy
import subprocess as sp
import tempfile
import threading
import time
import urllib.error
import urllib.request as http
import uuid

from bench import fixture, wait_ready
from persistent_test import BASE
from seek_test import command
from smoke import Fixture

ROOT = Path(__file__).resolve().parent
CUT = 786432


class Origin(Fixture):
    def do_GET(self):
        if not self.path.endswith('.flac'):
            return super().do_GET()
        s = self.server
        spec = self.headers.get('Range')
        s.calls.append(spec)
        if s.mode == 'denied':
            return self.send_error(403)
        if s.mode == 'offline' or (s.mode == 'busy' and len(s.calls) == 1):
            return self.send_error(503)
        start = int(spec[6:-1]) if spec else 0
        data = s.data
        size = len(data)
        self.send_response(206 if spec else 200)
        if spec:
            begin = start + int(s.mode == 'wrong')
            self.send_header('Content-Range', f'bytes {begin}-{size-1}/{size}')
            if s.mode == 'changed':
                data = data[:start] + bytes([data[start] ^ 1]) + data[start+1:]
        self.send_header('Content-Length', str(size-start))
        self.send_header('ETag', '"test-private-entity"')
        self.end_headers()
        try:
            if not spec and s.mode in ('drop', 'wrong', 'changed'):
                self.wfile.write(data[:CUT])
                return
            if s.mode == 'slow':
                self.wfile.write(data[:CUT])
                time.sleep(.8)
                start = CUT
            self.wfile.write(data[start:])
            s.sent.set()
        except (ConnectionResetError, BrokenPipeError):
            pass


def choose(s, mode, queued=False):
    s.mode, s.calls = mode, []
    s.sent.clear()
    key = 'Next' if queued else 'Current'
    action = 'SetNextAVTransportURI' if queued else 'SetAVTransportURI'
    uri = f'http://127.0.0.1:19014/minimserver/private-marker-{mode}.flac'
    command(action, f'<{key}URI>{uri}</{key}URI>')
    return s.last.findtext('.//'+key+'URI')


def fetch(link):
    with http.urlopen(link, timeout=12) as response:
        return response.read()


def long_track(s, log):
    import hashlib
    import re
    import struct
    path = Path('long.flac')
    sp.run(['ffmpeg', '-v', 'error', '-f', 'lavfi', '-i',
            'sine=sample_rate=44100:duration=330', '-ac', '2', '-sample_fmt', 's16', str(path)],
           check=True)
    s.data = path.read_bytes()
    assert 65536 < len(s.data) * 120 // 330 < len(s.data) * 300 // 330 < 64*1024*1024

    def digest(link):
        h = hashlib.sha256()
        with http.urlopen(link, timeout=15) as r:
            header = r.read(44)
            assert struct.unpack_from('<I', header, 24)[0] == 44100
            n = 0
            while chunk := r.read(65536):
                n += len(chunk)
                h.update(chunk)
            assert n == 330 * 44100 * 6, n
        return h.digest()

    expected = digest(choose(s, 'normal'))
    begin = os.fstat(log.fileno()).st_size
    link = choose(s, 'slow', True)
    for _ in range(200):
        trace = os.pread(log.fileno(), 65536, begin).decode()
        if 'stage=window_full' in trace:
            break
        time.sleep(.025)
    for stage, seconds in [('target_120s', 120), ('target_300s', 300), ('window_full', 300)]:
        match = re.search(f'stage={stage} value=([0-9]+)', trace)
        assert match and int(match[1]) == len(s.data)*seconds//330, stage
    assert digest(link) == expected
    print('330 s track: 120 to 300 s target, bounded fill and exact rolling output passed')


def exercise(s, binary):
    env = dict(os.environ, PROFILE='unity', SOURCE_PORT='19014', LISTEN=BASE[7:],
               RENDERER='127.0.0.1:19014', RENDERER_UDN='fixture', BYPASS='0',
               BRIDGE_UUID=str(uuid.uuid4()), DSP_ENGINE='embedded', CHECK_PROFILES='1',
               ALBUM_PREFETCH='adaptive', DSP_DIAGNOSTICS='1', CAMILLA='/nonexistent')
    with tempfile.TemporaryFile() as log, sp.Popen([binary], env=env, stderr=log) as child:
        try:
            wait_ready(BASE, child)
            expected = fetch(choose(s, 'normal'))
            assert len(expected) == 44 + s.frames*6
            for mode in ('drop', 'busy', 'slow'):
                assert fetch(choose(s, mode)) == expected, mode
                if mode == 'drop':
                    assert s.calls == [None, f'bytes={CUT-4096}-'], s.calls
                if mode == 'busy':
                    assert s.calls == [None, None]
            link = choose(s, 'next', True)
            assert s.sent.wait(4)
            s.mode = 'offline'
            with http.urlopen(http.Request(link, method='HEAD'), timeout=5) as r:
                assert int(r.headers['Content-Length']) == len(expected)
            assert fetch(link) == expected and s.calls == [None]
            for mode in ('wrong', 'changed', 'denied', 'offline'):
                try:
                    result = fetch(choose(s, mode))
                except (IncompleteRead, urllib.error.HTTPError, ConnectionResetError):
                    pass
                else:
                    raise AssertionError((mode, len(result)))
                assert len(s.calls) == dict(wrong=2, changed=2, denied=1, offline=4)[mode]
                assert fetch(choose(s, 'recovery')) == expected
            long_track(s, log)
            command('Stop')
        finally:
            child.terminate()
            child.wait(timeout=10)
        log.seek(0)
        trace = log.read().decode()
        assert not any(x in trace for x in ('private-marker', 'test-private-entity', 'http://', '127.0.0.1'))
        for stage in ('controller_next','warm_next','buffer_at_open','origin_break','retry',
                      'resumed','origin_slow','identity_changed','resume_rejected','http_error',
                      'origin_failed','pcm_complete','controller_stop'):
            assert 'stage='+stage+' ' in trace, stage
        print('Exact PCM through reset, 503, slow body and offline successor. '
              'Rejected changed data, wrong offset and 403. Bounded outage, recovery and log checks passed.')


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Assertions required')
    with tempfile.TemporaryDirectory() as scratch:
        os.chdir(scratch)
        runpy.run_path(str(ROOT/'profiles.py'))
        with ThreadingHTTPServer(('127.0.0.1', 19014), Origin) as server:
            server.frames, server.data = fixture(96000, 24, 9)
            server.sent = threading.Event()
            assert len(server.data) > CUT
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                exercise(server, ROOT/'target/release/dspbridge-rust')
            finally:
                server.shutdown()
