"""Offline persistent-worker regression with actual or synthetic comparison profiles."""
import os
from pathlib import Path
import subprocess as sp
import threading
import urllib.request as http
import uuid
from http.server import ThreadingHTTPServer

from bench import fixture, wait_ready
from boundary import Tracks

BASE = 'http://127.0.0.1:19013'


def select(server, path, next_track):
    key = 'Next' if next_track else 'Current'
    action = 'SetNextAVTransportURI' if next_track else 'SetAVTransportURI'
    url = 'http://127.0.0.1:19014' + path
    msg = (f'<Envelope><Body><{action}><{key}URI>{url}</{key}URI>'
           f'</{action}></Body></Envelope>')
    req = http.Request(BASE+'/AVTransport/control', msg.encode(), {'User-Agent': 'JPLAY/test'})
    with http.urlopen(req, timeout=5):
        pass
    link = server.last.findtext('.//'+key+'URI')
    assert link.startswith(BASE+'/audio/jfl-')
    return link


def render(link):
    with http.urlopen(link, timeout=15) as response:
        return response.read()[44:]


def reference(rate, raw):
    return sp.check_output([os.environ['CAMILLA'], f'fir-{rate}.yml'],
                           input=raw, stderr=sp.DEVNULL)[:len(raw)//16*6]


def run(server, binary):
    env = dict(os.environ, PROFILE='fir', SOURCE_PORT='19014', LISTEN=BASE[7:],
               RENDERER='127.0.0.1:19014', RENDERER_UDN='fixture', BYPASS='0',
               BRIDGE_UUID=str(uuid.uuid4()), FRAME_SIGNAL='1', DSP_ENGINE='embedded', CAMILLA='/nonexistent')
    server.tracks, server.offsets = {}, set()
    signal = []
    for index, rate in enumerate([44100, 44100, 96000]):
        _, data = fixture(rate, 16 if index == 0 else 24, 1)
        server.tracks[f'/minimserver/{index}.flac'] = data
        signal.append(sp.check_output(['ffmpeg','-v','error','-i','-','-f','f64le','-'],input=data))
    with sp.Popen([binary], env=env) as child:
        try:
            wait_ready(BASE, child)
            def get(i, queued=False):
                return render(select(server, f'/minimserver/{i}.flac', queued))

            # Short non-aligned tracks carry more than one track of history.
            expected = reference(44100, (signal[0]+signal[1])*50 + signal[0])
            actual = b''.join(get(i%2, i>0) for i in range(101))
            assert actual == expected, 'continuous render differs'
            assert get(1) == reference(44100, signal[1]), 'stale FIR history on restart'
            assert get(2, True) == reference(96000, signal[2]), 'stale state on rate change'
            assert get(0, True) == reference(44100, signal[0]), 'stale state on return'
            # Leave one body unread to exercise overlap, then cancel it.
            server.tracks['/minimserver/slow.flac'] = fixture(44100, 24, 30)[1]
            slow = select(server, '/minimserver/slow.flac', False)
            with http.urlopen(slow, timeout=10) as stream:
                assert len(stream.read(512)) == 512
                assert get(1) == reference(44100, signal[1])
            assert get(0) == reference(44100, signal[0])
            print('100 joins, fresh selection, two rate changes, overlap and cancellation passed')
        finally:
            child.terminate()


if __name__ == '__main__':
    with ThreadingHTTPServer(('127.0.0.1', 19014), Tracks) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run(server, Path('target/release/dspbridge-rust').resolve())
        finally:
            server.shutdown()
