"""Compare queued tracks with one uninterrupted CamillaDSP render."""
import array
import os
from pathlib import Path
import random
import subprocess as sp
import tempfile
import threading
import time
import urllib.request as http
import uuid
from http.server import ThreadingHTTPServer
from xml.sax.saxutils import escape

import comparison
from smoke import Fixture


class Tracks(Fixture):
    def do_GET(self):
        if self.path == "/description.xml":
            return super().do_GET()
        data = self.server.tracks[self.path]
        spec = self.headers.get("Range")
        if not spec:
            try:
                self.reply(data)
            except (ConnectionResetError, BrokenPipeError):
                pass
            return
        start, end = spec[6:].split("-")
        start = int(start)
        end = min(int(end or len(data) - 1), len(data) - 1)
        self.send_response(206)
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(data)}")
        self.send_header("Content-Length", str(end - start + 1))
        self.end_headers()
        self.wfile.write(data[start:end + 1])
        self.server.offsets.add(start)


def check(server, rate, mode, binary):
    raw = []
    paths = ["/minimserver/first.flac", "/minimserver/second.flac"]
    server.tracks = {}
    server.offsets = set()
    for i, path in enumerate(paths):
        data = random.Random(rate + i).randbytes(6 * (rate * 3 + 133))
        raw.append(data)
        with tempfile.NamedTemporaryFile(suffix=".flac") as f:
            sp.run(["ffmpeg", "-v", "error", "-y", "-f", "s24le", "-ar", str(rate),
                    "-ac", "2", "-i", "-", f.name], input=data, check=True)
            server.tracks[path] = f.read()
    address = "127.0.0.1:19013"
    env = dict(os.environ, PROFILE=mode, SOURCE_PORT="19014", LISTEN=address,
               RENDERER="127.0.0.1:19014", RENDERER_UDN="fixture",
               BRIDGE_UUID=str(uuid.uuid4()), BYPASS="0")
    p = sp.Popen([binary], env=env)
    try:
        for _ in range(60):
            if p.poll() is not None:
                raise RuntimeError("bridge stopped")
            try:
                http.urlopen("http://" + address + "/device.xml", timeout=1).close()
                break
            except OSError:
                time.sleep(.05)
        links = []
        for key, path in zip(("Current", "Next"), paths):
            uri = "http://127.0.0.1:19014" + path
            action = "SetAVTransportURI" if key == "Current" else "SetNextAVTransportURI"
            didl = escape(f"<DIDL><res>{uri}</res></DIDL>")
            body = (f"<Envelope><Body><{action}><{key}URI>{uri}</{key}URI>"
                    f"<{key}URIMetaData>{didl}</{key}URIMetaData></{action}></Body></Envelope>")
            http.urlopen("http://" + address + "/AVTransport/control", body.encode(), timeout=4).close()
            links.append(server.last.findtext(".//" + key + "URI"))
        assert links[0] != links[1]
        output = b""
        for link, data in zip(links, raw):
            with http.urlopen(link, timeout=12) as r:
                part = r.read()[44:]
            assert len(part) == len(data)
            output += part
        assert {0, 524288}.issubset(server.offsets)
        doubles = sp.check_output(["ffmpeg", "-v", "error", "-f", "s24le", "-ar", str(rate),
                                   "-ac", "2", "-i", "-", "-f", "f64le", "-"], input=b"".join(raw))
        expected = sp.check_output([env["CAMILLA"], f"{mode}-{rate}.yml"],
                                   input=doubles, stderr=sp.DEVNULL)[:len(output)]
        if output != expected:
            def samples(buf):
                return (int.from_bytes(buf[i:i+3], "little", signed=True)
                        for i in range(0, len(buf), 3))
            assert len(expected) == len(output)
            error = max(abs(a-b) for a,b in zip(samples(output), samples(expected)))
            assert error <= 1, error
        else:
            error = 0
        print(rate, mode, len(output), "bytes, max delta", error, flush=True)
    finally:
        p.terminate()
        p.wait(timeout=5)


if __name__ == "__main__":
    root = Path.cwd()
    server = ThreadingHTTPServer(("127.0.0.1", 19014), Tracks)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as work:
            if os.environ.get("TEST_PROFILES") != "existing":
                os.chdir(work)
                sp.run(["python3", root / "profiles.py"], check=True)
                for rate in comparison.RATES:
                    taps = array.array("d", [.75, .12, -.08] + [0.] * 65533)
                    comparison.profiles(rate, [taps, taps])
            for rate in comparison.RATES:
                for mode in ("flat", "fir"):
                    check(server, rate, mode, root / "target/release/dspbridge-rust")
            os.chdir(root)
    finally:
        server.shutdown()
        server.server_close()
