"""Synthetic integration tests. Set DSPBRIDGE_BIN to an embedded release."""
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import tomllib
import unittest


def impulse(rate, extra=True, left=0.5):
    fmt = struct.pack("<HHIIHH", 3, 2, rate, rate*8, 8, 32) + bytes(2 if extra else 0)
    data = struct.pack("<ff", left, 0.25) + bytes(65535*8)
    def chunk(tag, value):
        return tag + struct.pack("<I", len(value)) + value + bytes(len(value) % 2)
    body = b"WAVE" + chunk(b"fmt ", fmt) + chunk(b"JUNK", b"x") + chunk(b"data", data)
    return chunk(b"RIFF", body)


@unittest.skipUnless(os.getenv("DSPBRIDGE_BIN"), "set DSPBRIDGE_BIN")
class Managed(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.file = self.root / "private" / "dspbridge.toml"
        self.banks = self.file.parent / "filters"
        self.init = ["init", "127.0.0.1", "127.0.0.1:4005", "uuid:fixture"]
        self.cli(*self.init)
        for rate in [44100, 48000, 88200, 96000]:
            (self.root / f"{rate}.wav").write_bytes(impulse(rate, rate != 48000))

    def cli(self, *args, ok=True):
        result = subprocess.run([Path(os.environ["DSPBRIDGE_BIN"]).resolve(), "--config",
                                 self.file, *args], cwd=self.root, capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        self.assertNotIn("panicked", result.stderr)
        return result.stdout

    def test_identity_and_validation(self):
        cfg = tomllib.loads(self.cli("config", "show"))
        self.assertNotEqual(cfg["off"]["uuid"], cfg["on"]["uuid"])
        self.cli(*self.init, ok=False)
        self.cli("config", "validate")
        self.cli("run", "on", ok=False)
        text = self.file.read_text()
        for bad in [text.replace("9015", "9014"), text + "typo = 42\n",
                    text.replace("adaptive", "unknown"), text.replace("127.0.0.1","203.0.113.1")]:
            self.file.write_text(bad)
            self.cli("config", "validate", ok=False)

    def test_studio_requires_confirmed_pair(self):
        base = self.file.read_text()
        self.assertNotIn("audirvana_ports", tomllib.loads(self.cli("config", "show")))
        ports = "audirvana_ports = [22001, 22002]\n"
        lock = 'transport_lock = "/tmp/dspbridge-test.lock"\n'
        self.file.write_text(ports + lock + base)
        self.cli("config", "validate")
        self.assertEqual(tomllib.loads(self.cli("config", "show"))["audirvana_ports"], [22001, 22002])
        for bad in [ports + base, ports + lock + base.replace("confirm_transport = true", "confirm_transport = false"),
                    *(ports.replace("22001", str(p)) + lock + base for p in (0, 80, 9014, 9015, 9790))]:
            self.file.write_text(bad)
            self.cli("config", "validate", ok=False)

    def test_roundtrip(self):
        before = self.file.read_bytes()
        self.cli("filters", "import", "first", ".", "-4")
        self.cli("filters", "import", "first", ".", "-4", ok=False)
        self.cli("filters", "import", "next", ".", "-6", "--swap")
        self.assertEqual(self.file.read_bytes(), before)
        for name, value in [("first", 0.5), ("next", 0.25)]:
            raw = self.banks / name / "ch0-44100.raw"
            self.assertEqual(raw.read_bytes(), struct.pack("<d", value) + bytes(65535*8))
            self.cli("filters", "activate", name)
        self.cli("rollback")
        self.assertEqual(tomllib.loads(self.file.read_text())["active"]["name"], "first")
        self.assertIn("first", self.cli("filters", "list"))
        self.cli("config", "validate")
        raw.write_bytes(b"invalid")
        before = self.file.read_bytes()
        self.cli("rollback", ok=False)
        self.assertEqual(before, self.file.read_bytes())
        (self.banks / "first" / "fir-44100.yml").write_text("bad")
        self.cli("config", "validate", ok=False)

    def test_invalid(self):
        self.cli("filters", "import", "../escape", ".", "-4", ok=False)
        p = self.root / "44100.wav"
        p.unlink()
        self.cli("filters", "import", "broken", ".", "-4", ok=False)
        for data in [b"", impulse(48000), impulse(44100)[:-1],
                     impulse(44100, left=float("nan")), impulse(44100, left=2),
                     impulse(44100, left=0)]:
            p.write_bytes(data)
            self.cli("filters", "import", "broken", ".", "-4", ok=False)
            self.assertFalse((self.banks / "broken").exists())


if __name__ == "__main__":
    unittest.main()
