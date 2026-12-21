"""Synthetic loopback regression for opt-in embedded FIR handoff."""
from array import array
from concurrent.futures import ThreadPoolExecutor
from http.server import ThreadingHTTPServer
import os
from pathlib import Path
import random
import runpy
import subprocess as sp
import sys
import tempfile
import threading
import time
from urllib.error import HTTPError
import urllib.request as http
import uuid

from bench import wait_ready
from boundary import Tracks
from comparison import profiles
from persistent_test import BASE, render, select

ROOT = Path(__file__).resolve().parent
RATE = 96000


def encode(samples, path):
    sp.run(["ffmpeg", "-v", "error", "-f", "s24le", "-ar", str(RATE),
            "-ac", "2", "-i", "-", path], input=samples, check=True)
    return path.read_bytes()


def test_overlap(server, child):
    wait_ready(BASE, child)
    rng = random.Random(731)
    # A slow first consumer must outlive the bounded output queue and TCP buffers.
    first = rng.randbytes((RATE * 26 + 133) * 6)
    second = rng.randbytes((RATE * 2 + 19) * 6)
    paths = ["/minimserver/a.flac", "/minimserver/b.flac", "/minimserver/all.flac"]
    server.offsets = set()
    server.tracks = {path: encode(data, Path(str(i) + ".flac"))
                     for i, (path, data) in enumerate(zip(paths, (first, second, first + second)))}
    expected = render(select(server, paths[2], False))
    assert len(expected) == len(first) + len(second) and any(expected)

    for test in ("retry", "overlap", "tail"):
        current = select(server, paths[0], False)
        successor = select(server, paths[1], True)
        with http.urlopen(current, timeout=10) as response, ThreadPoolExecutor(1) as worker:
            head = response.read(44)
            assert head[:4] == b"RIFF"
            lead = response.read(len(first) - 4 * 1024**2 if test == "tail" else 262144)
            if test == "retry":
                try:
                    render(successor)
                except HTTPError as exc:
                    assert exc.code == 503 and exc.headers["Retry-After"] == "1"
                    exc.close()
                else:
                    raise AssertionError("expected a bounded wait with a stalled consumer")
            future = worker.submit(render, successor)
            if test == "tail":
                # The successor must finish even while the final 4 MiB go unread.
                future.result(timeout=2)
            else:
                time.sleep(.15)
                assert not future.done()
            output = lead + response.read() + future.result(timeout=4)
            assert output == expected, test
            print(test, "exact", len(output), flush=True)


def main(binary):
    env = dict(os.environ, PROFILE="fir", SOURCE_PORT="19014", LISTEN=BASE[7:],
               RENDERER="127.0.0.1:19014", RENDERER_UDN="fixture", BYPASS="0",
               BRIDGE_UUID=str(uuid.uuid4()), FRAME_SIGNAL="1", DSP_ENGINE="embedded",
               FIR_HANDOFF="1", CHECK_PROFILES="0", DELIVERY_MODE="standard",
               ALBUM_PREFETCH="0")
    with tempfile.TemporaryDirectory() as temp, ThreadingHTTPServer(("127.0.0.1", 19014), Tracks) as server:
        previous = Path.cwd()
        os.chdir(temp)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            runpy.run_path(str(ROOT / "profiles.py"))
            taps = array("d", [.75, .1, -.04] + [0.] * 65532 + [.025])
            profiles(RATE, [taps, taps])
            with sp.Popen([binary], env=env) as child:
                try:
                    test_overlap(server, child)
                finally:
                    child.terminate()
        finally:
            server.shutdown()
            os.chdir(previous)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/release/dspbridge-rust")
