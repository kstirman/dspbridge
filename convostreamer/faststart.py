"""Opt-in startup for a fixed UPnP pair on ConvoProxy build 1072."""
import hashlib
from http.client import HTTPConnection, HTTPException
from ipaddress import IPv4Address
import json
from pathlib import Path
import socket
import sys
import tempfile
from urllib.parse import urlsplit
from xml.etree import ElementTree as ET


def require(ok):
    if not ok:
        raise ValueError("Device profile mismatch")


def describe(profile, role, interface):
    url = profile["url"]
    addr = urlsplit(url)
    host = str(IPv4Address(addr.hostname))
    require(addr.scheme == "http" and addr.port and not addr.username)
    client = HTTPConnection(host, addr.port, timeout=1.5)
    try:
        client.request("GET", addr.path)
        response = client.getresponse()
        data = response.read(262145)
        require(response.status == 200 and len(data) <= 262144)
    finally:
        client.close()
    require(hashlib.sha256(data).hexdigest() == profile["sha256"])
    device = ET.fromstring(data).find("{*}device")
    require(device is not None)
    uid = device.findtext("{*}UDN")
    require(uid == profile["uuid"] and uid.startswith("uuid:"))
    kind = "urn:schemas-upnp-org:device:" + role + ":1"
    require(device.findtext("{*}deviceType") == kind)
    row = dict(uuid=uid, ip=host, iface_ip=interface, loc=url, LOCATION=url,
               surl="http://" + addr.netloc, device_xml=data.decode(),
               friendlyname=device.findtext("{*}friendlyName", ""),
               manufacturer=device.findtext("{*}manufacturer", ""),
               model=device.findtext("{*}modelName", ""))
    services = {}
    for service in device.findall("{*}serviceList/{*}service"):
        name = service.findtext("{*}serviceType", "")
        require("av-openhome-org" not in name)
        control = service.findtext("{*}controlURL", "")
        require(control.startswith("/") and not control.startswith("//"))
        services[name] = control
        for key in ("AVTransport", "RenderingControl", "ConnectionManager"):
            if name == "urn:schemas-upnp-org:service:" + key + ":1":
                row[key.lower() + "_uri"] = control
                row[key.lower() + "_servicetype"] = name
                if key == "AVTransport":
                    row["event_transport"] = service.findtext("{*}eventSubURL", "")
    if role == "MediaRenderer":
        require(row.get("event_transport"))
        row.update(ST=row["avtransport_servicetype"], openhome="n")
    else:
        require(host == interface and
                "urn:schemas-upnp-org:service:ContentDirectory:1" in services)
        port = int(profile["media_port"])
        with socket.create_connection((host, port), timeout=1.5):
            pass
        row.update(ST=kind, music_server_location=url,
                   real_soap_scheme="http", real_soap_port=str(addr.port),
                   real_music_scheme="http", real_music_port=str(port))
    return {uid: row}


def prepare(root, profiles, check=False):
    settings = dict(tuple(part.strip() for part in line.split("=", 1))
                    for line in (root / "settings.txt").read_text().splitlines()
                    if "=" in line)
    server, renderer = profiles["server"], profiles["renderer"]
    require(settings["ConvoProxy_ProxyTo"] == server["uuid"])
    require(settings["ConvoProxy_ProxyTo_Streamer"] == renderer["uuid"])
    interface = str(IPv4Address(urlsplit(server["url"]).hostname))
    maps = {"music_servers.json": describe(server, "MediaServer", interface),
            "streamers.json": describe(renderer, "MediaRenderer", interface)}
    if check:
        return
    # Preserve the vendor's own short-lived restart files when present.
    if any((root / name).exists() for name in maps):
        return False
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        for name, mapping in maps.items():
            (Path(tmp) / name).write_text(json.dumps(mapping))
        created = []
        try:
            for name in maps:
                dest = root / name
                dest.hardlink_to(Path(tmp) / name)
                created.append(dest)
        except OSError:
            for dest in created:
                dest.unlink(missing_ok=True)
            raise
    return True


if __name__ == "__main__":
    try:
        check = sys.argv[2:] == ["--check"]
        result = prepare(Path("var"), json.loads(Path(sys.argv[1]).read_text()), check)
        print("Verified UPnP pair" if check else
              "Prepared verified UPnP pair" if result else "Keeping vendor restart state")
    except (OSError, HTTPException, ET.ParseError, ValueError, KeyError, TypeError,
            AttributeError, OverflowError):
        if sys.argv[2:] == ["--check"]:
            raise
        print("UPnP pair unavailable or changed. Using standard discovery.")
