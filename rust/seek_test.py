"""Loopback only. Verify exact range reuse, cancellation and FIR history."""
from pathlib import Path
import os
import struct
import subprocess as sp
import threading
import urllib.request as http
import uuid
from http.server import ThreadingHTTPServer

from bench import fixture, wait_ready
from boundary import Tracks
from persistent_test import BASE


class Counted(Tracks):
    def do_POST(self):
        if 'GetPositionInfo' in self.headers.get('SOAPAction', ''):
            self.rfile.read(int(self.headers["Content-Length"]))
            return self.reply(('<Envelope><Body><GetPositionInfoResponse><TrackURI>'
                               + self.server.playing +
                               '</TrackURI></GetPositionInfoResponse></Body></Envelope>').encode())
        super().do_POST()

    def do_GET(self):
        if self.path.endswith('.flac'):
            self.server.fetches += 1
        super().do_GET()


def command(action, args=''):
    body = f'<Envelope><Body><{action}>{args}</{action}></Body></Envelope>'
    with http.urlopen(http.Request(BASE+'/AVTransport/control', body.encode()), timeout=5):
        pass


def test(server, rate, profile, bits):
    path = '/minimserver/test.flac'
    server.tracks = {path: fixture(rate, bits, 9)[1]}
    server.offsets, server.fetches = set(), 0
    env = dict(os.environ, PROFILE=profile, SOURCE_PORT='19014', LISTEN=BASE[7:],
               RENDERER='127.0.0.1:19014', RENDERER_UDN='fixture', BYPASS='0',
               BRIDGE_UUID=str(uuid.uuid4()), FRAME_SIGNAL='1', DSP_ENGINE='embedded',
               CAMILLA='/nonexistent', PREPARE_SEEK='1')
    with sp.Popen([Path('target/release/dspbridge-rust').resolve()], env=env) as child:
        try:
            wait_ready(BASE, child)
            command('SetAVTransportURI', f'<CurrentURI>http://127.0.0.1:19014{path}</CurrentURI>')
            link = server.last.findtext('.//CurrentURI')
            assert link.startswith(BASE+'/audio/')
            with http.urlopen(link, timeout=5) as response:
                full = response.read()
            # Compare the complete stream to a separate offline render
            # at the source rate before testing slices of that stream.
            assert struct.unpack_from('<I', full, 24)[0] == rate
            assert struct.unpack_from('<H', full, 34)[0] == 24
            raw = sp.check_output(['ffmpeg', '-v', 'error', '-i', '-', '-f', 'f64le', '-'],
                                  input=server.tracks[path])
            expected = sp.check_output([os.environ['CAMILLA'], f'{profile}-{rate}.yml'],
                                       input=raw, stderr=sp.DEVNULL)
            length = len(raw) // 16 * 6
            assert len(full) == 44 + length
            assert full[44:] == expected[:length], 'offline PCM differs'
            for sec in (7, 1, 4, 0, 9):
                start = 44 + sec * rate * 6
                count = server.fetches
                command('Seek', f'<Unit>REL_TIME</Unit><Target>0:00:0{sec}</Target>')
                assert server.fetches == count+1
                with http.urlopen(http.Request(link, headers={'Range': f'bytes={start}-'}), timeout=5) as r:
                    assert r.status == 206 and r.read() == full[start:]
                assert server.fetches == count+1, 'seek fetched twice'
            command('Seek', '<Unit>REL_TIME</Unit><Target>0:00:04</Target>')
            command('Stop')
            count = server.fetches
            start = 44 + 4 * rate * 6
            with http.urlopen(http.Request(link, headers={'Range': f'bytes={start}-{start+10}'}), timeout=5) as r:
                assert r.read() == full[start:start+11]
            assert server.fetches == count+1, 'stop left a prepared stream'
            # Start the next download early while the first URI still plays.
            server.playing = link
            server.tracks['/minimserver/next.flac'] = server.tracks[path]
            command('SetNextAVTransportURI',
                    '<NextURI>http://127.0.0.1:19014/minimserver/next.flac</NextURI>')
            nxt = server.last.findtext('.//NextURI')
            with http.urlopen(nxt, timeout=5) as r:
                r.read()
            command('Seek', '<Unit>REL_TIME</Unit><Target>0:00:04</Target>')
            count = server.fetches
            with http.urlopen(http.Request(link, headers={'Range': f'bytes={start}-'}), timeout=5) as r:
                assert r.read() == full[start:]
            assert server.fetches == count, 'prepared the successor instead of the playing URI'
            print(profile, rate, bits, 'offline PCM, prepared ranges and cancellation passed')
        finally:
            child.terminate()


if __name__ == '__main__':
    with ThreadingHTTPServer(('127.0.0.1', 19014), Counted) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for rate in (44100, 48000, 88200, 96000):
                for profile in ('flat', 'fir'):
                    for bits in (16, 24):
                        test(server, rate, profile, bits)
        finally:
            server.shutdown()
