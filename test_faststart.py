import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from convostreamer import faststart as fast


def device(role, service):
    return f"""<root><device><UDN>uuid:{role}</UDN>
    <deviceType>urn:schemas-upnp-org:device:{role}:1</deviceType>
    <serviceList><service>
    <serviceType>urn:schemas-upnp-org:service:{service}:1</serviceType>
    <controlURL>/control</controlURL><eventSubURL>/event</eventSubURL>
    </service></serviceList></device></root>""".encode()


class FastStart(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "settings.txt").write_text(
            "ConvoProxy_ProxyTo = uuid:MediaServer\n"
            "ConvoProxy_ProxyTo_Streamer = uuid:MediaRenderer\n")
        self.pair = {}
        documents = []
        for i, (role, service) in enumerate([("MediaServer", "ContentDirectory"),
                                             ("MediaRenderer", "AVTransport")]):
            data = device(role, service)
            documents.append(data)
            self.pair[role[5:].lower()] = dict(
                url=f"http://192.0.2.{i+1}:1234/device.xml",
                uuid="uuid:" + role, media_port=5678,
                sha256=hashlib.sha256(data).hexdigest())
        client = patch.object(fast, "HTTPConnection")
        self.response = client.start().return_value.getresponse.return_value
        self.addCleanup(client.stop)
        self.response.status = 200
        self.response.read.side_effect = documents
        sock = patch.object(fast.socket, "create_connection")
        sock.start()
        self.addCleanup(sock.stop)

    def test_pair(self):
        self.assertTrue(fast.prepare(self.root, self.pair))
        for name, role, key, value in [
                ("streamers", "MediaRenderer", "avtransport_uri", "/control"),
                ("music_servers", "MediaServer", "real_music_port", "5678")]:
            row = json.loads((self.root / (name + ".json")).read_text())
            self.assertEqual(row["uuid:" + role][key], value)

    def test_changed_descriptor(self):
        self.pair["renderer"]["sha256"] = "wrong"
        with self.assertRaises(ValueError):
            fast.prepare(self.root, self.pair)
        self.assertFalse(list(self.root.glob("*.json")))

    def test_wrong_selection(self):
        self.pair["renderer"]["uuid"] = "uuid:another"
        with self.assertRaises(ValueError):
            fast.prepare(self.root, self.pair)
        self.response.read.assert_not_called()

    def test_no_redirects(self):
        self.response.status = 302
        with self.assertRaises(ValueError):
            fast.prepare(self.root, self.pair)
        self.assertFalse(list(self.root.glob("*.json")))

    def test_preserve_native_restart(self):
        dest = self.root / "streamers.json"
        dest.write_text("existing")
        self.assertFalse(fast.prepare(self.root, self.pair))
        self.assertEqual(dest.read_text(), "existing")
        self.assertFalse((self.root / "music_servers.json").exists())
