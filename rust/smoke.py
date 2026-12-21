"""Loopback only. Requires CAMILLA, ffmpeg and a release build."""
import os
import random
import subprocess as sp
import threading
import time
import tempfile
import uuid
import urllib.request as http
from urllib.error import HTTPError
import xml.etree.ElementTree as ET
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from xml.sax.saxutils import escape


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body):
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/description.xml":
            return self.reply(b"""<root><device><UDN>fixture</UDN>
            <friendlyName/><modelName/><manufacturer/></device><URLBase/></root>""")
        if self.path.endswith("/scpd.xml"):
            if self.server.descriptor_status == 200:
                return self.reply(b"<scpd><native/></scpd>")
            return self.send_error(self.server.descriptor_status)
        assert self.path == "/minimserver/test.flac"
        if not hasattr(self.server, "flac"):
            return self.send_error(404)
        try:
            self.reply(self.server.flac)
        except (ConnectionResetError, BrokenPipeError):
            # HEAD probes need only the initial STREAMINFO block.
            pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.last = ET.fromstring(body)
        self.reply(b"<ok/>")


def check_descriptors(server, base):
    path = base + "/ConnectionManager/scpd.xml"
    server.descriptor_status = 404
    with http.urlopen(path, timeout=3) as response:
        assert response.headers.get_content_type() == "text/xml"
        doc = ET.parse(response)
    assert doc.getroot().tag == "{urn:schemas-upnp-org:service-1-0}scpd"
    ns = {"": "urn:schemas-upnp-org:service-1-0"}
    states = {s.findtext("name", namespaces=ns) for s in doc.findall("serviceStateTable/stateVariable", ns)}
    signatures = {}
    for action in doc.findall("actionList/action", ns):
        args = []
        for arg in action.findall("argumentList/argument", ns):
            assert arg.findtext("relatedStateVariable", namespaces=ns) in states
            args.append(arg.findtext("direction", namespaces=ns) + ":" + arg.findtext("name", namespaces=ns))
        signatures[action.findtext("name", namespaces=ns)] = " ".join(args)
    assert signatures == {
        "GetProtocolInfo": "out:Source out:Sink",
        "GetCurrentConnectionIDs": "out:ConnectionIDs",
        "GetCurrentConnectionInfo": ("in:ConnectionID out:RcsID out:AVTransportID out:ProtocolInfo "
                                     "out:PeerConnectionManager out:PeerConnectionID out:Direction out:Status"),
    }
    for url, status in [(base + "/AVTransport/scpd.xml", 404), (path, 503)]:
        server.descriptor_status = status
        try:
            http.urlopen(url, timeout=3)
        except HTTPError as exc:
            assert exc.code == status
        else:
            raise AssertionError("masked renderer error")
    server.descriptor_status = 200
    with http.urlopen(path, timeout=3) as response:
        assert ET.parse(response).find("native") is not None


def run():
    server = ThreadingHTTPServer(("127.0.0.1", 19014), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    address = "127.0.0.1:19013"
    base = "http://" + address
    source = "http://127.0.0.1:19014/minimserver/test.flac"
    env = dict(os.environ, SOURCE_PORT="19014", LISTEN=address, RENDERER="127.0.0.1:19014",
               RENDERER_UDN="fixture", BRIDGE_UUID=str(uuid.uuid4()), BYPASS="0")
    # The driver uses FFmpeg for fixtures. The release bridge must run without it.
    env["CAMILLA"] = os.path.abspath(env["CAMILLA"])
    env["CONNECTION_SCPD"] = "/nonexistent/obsolete.xml"
    env["PATH"] = "/nonexistent"
    p = sp.Popen(["target/release/dspbridge-rust"], env=env)
    try:
        for _ in range(60):
            if p.poll() is not None:
                raise RuntimeError("bridge stopped")
            try:
                with http.urlopen(base + "/device.xml", timeout=2) as resp:
                    assert b"DSPBridge Rust" in resp.read()
                break
            except OSError:
                time.sleep(.05)
        check_descriptors(server, base)
        native = (env.get("UNITY_NATIVE_DEPTH") == "1"
                  and env.get("PROFILE", "unity") == "unity"
                  and env.get("DSP_ENGINE") in ("embedded", "oneshot"))
        for key in ("Current", "Next", "Current"):
            action = "SetAVTransportURI" if key == "Current" else "SetNextAVTransportURI"
            didl = escape(f'<DIDL><res bitsPerSample="16">{source}</res></DIDL>')
            body = f"""<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">
              <s:Body><u:{action} xmlns:u="urn:schemas-upnp-org:service:AVTransport:1">
              <{key}URI>{source}</{key}URI><{key}URIMetaData>{didl}</{key}URIMetaData>
              </u:{action}></s:Body></s:Envelope>"""
            with http.urlopen(base + "/AVTransport/control", body.encode(), timeout=4):
                pass
            link = server.last.findtext(".//" + key + "URI")
            assert link.startswith(base + "/audio/")
            metadata = server.last.findtext(".//" + key + "URIMetaData")
            assert link in metadata
            depth_hint = ET.fromstring(metadata).find("res").get("bitsPerSample")
            assert depth_hint == (None if native else "24")
        for rate, bits in [(44100, 16), (44100, 24), (44100, 16),
                           (48000, 24), (88200, 16), (96000, 24),
                           (176400, 24), (192000, 24)]:
            data = random.Random(rate).randbytes((rate * 2 + 17) * 2 * (bits // 8))
            cmd = ["ffmpeg", "-v", "error", "-nostdin", "-y"]
            with tempfile.NamedTemporaryFile(suffix=".flac") as tmp:
                sp.run(cmd + ["-f", f"s{bits}le", "-ar", str(rate), "-ac", "2",
                          "-i", "-", tmp.name], input=data, check=True)
                server.flac = tmp.read()
            depth = bits if native else 24
            reference = sp.check_output(cmd + ["-i", "-", "-f", f"s{depth}le", "-"],
                                        input=server.flac)
            with http.urlopen(http.Request(link, method="HEAD"), timeout=5) as r:
                assert int(r.headers["Content-Length"]) == len(reference) + 44
            started = time.monotonic()
            with http.urlopen(link, timeout=8) as r:
                wave = r.read()
                stride = depth // 4
                assert int.from_bytes(wave[24:28], "little") == rate
                assert int.from_bytes(wave[28:32], "little") == rate * stride
                assert int.from_bytes(wave[32:34], "little") == stride
                assert int.from_bytes(wave[34:36], "little") == depth
                assert int.from_bytes(wave[40:44], "little") == len(reference)
                assert wave[:4] == b"RIFF" and wave[44:] == reference
                if os.environ.get("DELIVERY_MODE") == "burst":
                    # Even the short final block after two seconds must be paced.
                    assert time.monotonic() - started >= 0.95
            with http.urlopen(http.Request(link, headers={"Range": "bytes=-1001"}), timeout=8) as r:
                assert r.status == 206 and r.read() == wave[-1001:]
            if native and env.get("PREPARE_SEEK") == "1" and env.get("DSP_ENGINE") == "embedded":
                action = b"<Envelope><Body><Seek><Unit>REL_TIME</Unit><Target>00:00:01</Target></Seek></Body></Envelope>"
                with http.urlopen(base + "/AVTransport/control", data=action, timeout=5):
                    pass
                # A prepared seek must work even if the origin goes away.
                del server.flac
                offset = 44 + rate * stride
                req = http.Request(link, headers={"Range": f"bytes={offset}-"})
                with http.urlopen(req, timeout=8) as r:
                    assert r.status == 206 and r.read() == wave[offset:]
            print(rate, bits, len(reference), "PCM and range passed")
    finally:
        p.terminate()
        p.wait(timeout=5)
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    run()
