"""Accelerated album regression, using synthetic tracks and loopback only."""
from array import array
import hashlib
import itertools
import os
from pathlib import Path
import random
import runpy
import struct
import subprocess as sp
import sys
import tempfile
import threading
import time
from urllib.error import HTTPError
import urllib.request as http
import uuid
from http.server import ThreadingHTTPServer

from bench import fixture, wait_ready
from boundary import Tracks
from comparison import profiles, RATES
from persistent_test import BASE, reference, select

ROOT = Path(__file__).resolve().parent
BINARY = ROOT / 'target/release/dspbridge-rust'
# Each directed change occurs once per cycle including the wrap to 44.1.
ORDER = (0, 1, 0, 2, 0, 3, 1, 2, 1, 3, 2, 3)


def prepare():
    runpy.run_path(str(ROOT / 'profiles.py'))
    cases = {}
    for rate in RATES:
        rng = random.Random(rate)
        taps = [array('d', [.8] + [rng.uniform(-1e-5, 1e-5) for _ in range(65535)])
                for _ in range(2)]
        profiles(rate, taps)
        raw = []
        tracks = []
        for bits in (16, 24):
            frames, data = fixture(rate, bits, 1)
            raw.append(sp.check_output(['ffmpeg', '-v', 'error', '-i', '-', '-f', 'f64le', '-'],
                                       input=data))
            tracks.append((frames, data))
        # Compare each album with one uninterrupted render, including partial blocks.
        pcm = reference(rate, b''.join(raw))
        album = []
        for frames, data in tracks:
            audio, pcm = pcm[:frames*6], pcm[frames*6:]
            assert len(audio) == frames*6 and any(audio)
            album.append((data, hashlib.sha256(audio).digest()))
        cases[rate] = album
    return cases


def preflight(env):
    for mode in ('unity', 'flat', 'fir'):
        sp.run([BINARY, '--check-profiles'], env=dict(env, PROFILE=mode), check=True, timeout=15)
    for name, replacement in [
        ('fir-96000.yml', None),
        ('fir-44100.yml', Path('fir-48000.yml').read_bytes()),
        ('ch0-88200.raw', b'broken'),
    ]:
        path = Path(name)
        saved = path.read_bytes()
        try:
            if replacement is None:
                path.unlink()
            else:
                path.write_bytes(replacement)
            result = sp.run([BINARY], env=env, capture_output=True, timeout=10)
            assert result.returncode == 1 and b'check fir-' in result.stderr, name
        finally:
            path.write_bytes(saved)
    print('Missing profile, wrong rate and truncated FIR rejected before discovery', flush=True)


def sample(pid):
    proc = Path('/proc', str(pid))
    rss = int((proc/'status').read_text().split('VmRSS:')[1].split()[0])
    return rss, len(list((proc/'fd').iterdir())), len(list((proc/'task').iterdir()))


def exercise(server, cases, cycles, duration=0):
    env = dict(os.environ, SOURCE_PORT='19014', LISTEN=BASE[7:], PROFILE='fir',
               RENDERER='127.0.0.1:19014', RENDERER_UDN='fixture', FRAME_SIGNAL='1',
               BRIDGE_UUID=str(uuid.uuid4()), BYPASS='0', DSP_ENGINE='embedded',
               CHECK_PROFILES='1', CAMILLA='/nonexistent')
    server.tracks, server.offsets = {}, set()
    preflight(env)
    with sp.Popen([BINARY], env=env) as child:
        try:
            wait_ready(BASE, child)
            # A failed current selection must leave the bridge usable.
            bad = '/minimserver/invalid.flac'
            server.tracks[bad] = b'not FLAC'
            try:
                http.urlopen(select(server, bad, False), timeout=5).close()
            except HTTPError as exc:
                assert exc.code == 502
            else:
                raise AssertionError('bad input accepted')
            count = 0
            previous = None
            changes = set()
            start = time.monotonic()
            # Keep one process alive throughout a timed soak. Finish the last
            # album and at least one full set of directed rate changes.
            for index in itertools.count():
                if index > cycles * len(ORDER) and time.monotonic() - start >= duration:
                    break
                rate = RATES[ORDER[index % len(ORDER)]]
                if previous is not None:
                    changes.add((previous, rate))
                previous = rate
                for data, expected in cases[rate]:
                    # Rotate unique URLs through the bridge's bounded mapping table.
                    path = f'/minimserver/{count % 96}.flac'
                    server.tracks[path] = data
                    link = select(server, path, count > 0)
                    with http.urlopen(link, timeout=10) as response:
                        wav = response.read()
                    assert wav[:4] == b'RIFF' and wav[8:12] == b'WAVE'
                    assert struct.unpack_from('<HHIIHH', wav, 20) == (1, 2, rate, rate*6, 6, 24)
                    assert struct.unpack_from('<I', wav, 40)[0] == len(wav)-44
                    assert hashlib.sha256(wav[44:]).digest() == expected, (count, rate)
                    count += 1
                    if duration:
                        # Pace requests by the verified sample count. HTTP itself
                        # still runs at loopback speed.
                        play_until = time.monotonic() + (len(wav)-44)/(rate*6)
                        time.sleep(max(0, play_until - time.monotonic()))
                if index % len(ORDER) == 0:
                    print('tracks', count, 'RSS_KiB/fds/threads', sample(child.pid), flush=True)
            assert changes == {(a, b) for a in RATES for b in RATES if a != b}
            print(count, 'tracks,', count//2, 'same-rate joins,', count//2-1,
                  'rate changes, all PCM exact in', round(time.monotonic()-start, 2), 's')
        finally:
            child.terminate()


if __name__ == '__main__':
    cycles = int(os.environ.get('CYCLES', '10'))
    if not __debug__ or cycles < 1 or sys.byteorder != 'little':
        raise SystemExit('Use normal Python on little-endian Linux and positive CYCLES')
    if not Path(os.environ.get('CAMILLA', '')).is_absolute():
        raise SystemExit('Set CAMILLA to the absolute reference executable path')
    with tempfile.TemporaryDirectory() as scratch:
        os.chdir(scratch)
        cases = prepare()
        with ThreadingHTTPServer(('127.0.0.1', 19014), Tracks) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                exercise(server, cases, cycles, int(os.environ.get("SOAK_SECONDS", "0")))
            finally:
                server.shutdown()
