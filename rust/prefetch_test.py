"""Offline next-track test. No account, media library or physical renderer."""
from http.server import ThreadingHTTPServer
import os
from pathlib import Path
import runpy
import subprocess as sp
import tempfile
import threading
import time
import urllib.request as http
import uuid

from bench import fixture, wait_ready
from persistent_test import BASE
from seek_test import command
from smoke import Fixture

ROOT = Path(__file__).resolve().parent
CUT = 768 * 1024


class Origin(Fixture):
    def do_GET(self):
        if not self.path.endswith('.flac'):
            return super().do_GET()
        server = self.server
        start = int(self.headers.get('Range', 'bytes=0-')[6:].split('-')[0])
        server.requests.append((self.path, self.headers.get('Range')))
        if server.offline:
            self.send_error(503)
            return
        if not self.headers.get('Range'):
            return self.reply(server.data)
        if server.mode == 'ignore':
            # The speculative reader can close as soon as it sees a 200.
            try:
                return self.reply(server.data)
            except (ConnectionResetError, BrokenPipeError):
                return
        total = len(server.data)
        end = CUT if server.mode == 'short' and start == 0 else total
        self.send_response(206)
        self.send_header('Content-Range', f'bytes {start}-{end-1}/{total}')
        self.send_header('Content-Length', str(end-start))
        self.end_headers()
        if server.mode == 'slow':
            self.wfile.write(server.data[:CUT])
            server.sent.set()
            if not server.release.wait(8):
                return
            start = CUT
        self.wfile.write(server.data[start:end])
        server.sent.set()


def choose(name, queued=True):
    key = 'Next' if queued else 'Current'
    uri = f'http://127.0.0.1:19014/minimserver/{name}.flac'
    action = 'SetNextAVTransportURI' if queued else 'SetAVTransportURI'
    command(action, f'<{key}URI>{uri}</{key}URI>')


def get(link):
    with http.urlopen(link, timeout=5) as response:
        return response.read()


def run(server):
    env = dict(os.environ, PROFILE='unity', SOURCE_PORT='19014', LISTEN=BASE[7:],
               RENDERER='127.0.0.1:19014', RENDERER_UDN='fixture', BYPASS='0',
               BRIDGE_UUID=str(uuid.uuid4()), DSP_ENGINE='embedded', CHECK_PROFILES='1',
               ALBUM_PREFETCH='1', CAMILLA='/nonexistent')
    server.offline = False
    server.requests = []
    server.release = threading.Event()
    server.sent = threading.Event()
    with sp.Popen([ROOT/'target/release/dspbridge-rust'], env=env) as child:
        try:
            wait_ready(BASE, child)
            choose('baseline', False)
            expected = get(server.last.findtext('.//CurrentURI'))
            assert len(expected) == 44 + server.frames*6
            for mode in ('cached', 'short', 'slow', 'ignore'):
                server.requests.clear()
                server.mode = mode
                server.sent.clear()
                choose(mode)
                link = server.last.findtext('.//NextURI')
                if mode != 'ignore':
                    assert server.sent.wait(3)
                else:
                    for _ in range(100):
                        if server.requests:
                            break
                        time.sleep(.01)
                assert server.requests[0][1] == 'bytes=0-33554431'
                if mode == 'cached':
                    server.offline = True
                    with http.urlopen(http.Request(link, method='HEAD'), timeout=5) as r:
                        assert int(r.headers['Content-Length']) == len(expected)
                    assert get(link) == expected
                    with http.urlopen(http.Request(link, headers={'Range': 'bytes=600044-'}), timeout=5) as r:
                        assert r.read() == expected[600044:]
                    assert len(server.requests) == 1
                    command('Stop')
                    server.offline = False
                    assert get(link) == expected and len(server.requests) == 2
                elif mode == 'slow':
                    with http.urlopen(link, timeout=5) as response:
                        first = response.read(4096)
                        assert first == expected[:4096] and len(server.requests) == 1
                        server.release.set()
                        assert first + response.read() == expected
                else:
                    assert get(link) == expected
                    assert len(server.requests) == 2
                    assert server.requests[-1][1] == (f'bytes={CUT}-' if mode == 'short' else None)
                print(mode, 'exact WAV', len(expected), flush=True)
        finally:
            server.release.set()
            child.terminate()


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Assertions required')
    with tempfile.TemporaryDirectory() as scratch:
        os.chdir(scratch)
        runpy.run_path(str(ROOT/'profiles.py'))
        with ThreadingHTTPServer(('127.0.0.1', 19014), Origin) as server:
            server.frames, server.data = fixture(96000, 24, 9)
            assert CUT < len(server.data) < 32*1024*1024
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                run(server)
            finally:
                server.shutdown()
