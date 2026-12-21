"""Per-user UPnP read coordinator. No discovery, media, writes or disk cache."""
import argparse
import http.client
import ipaddress
import os
from pathlib import Path
import socketserver
import time
import xml.etree.ElementTree as ET

SERVICE = 'urn:schemas-upnp-org:service:AVTransport:1'
ACTIONS = ('GetTransportInfo', 'GetPositionInfo')
LIMIT = 1048576


class Snapshot:
    def __init__(self, target, ttl=0.05):
        host, port = target.split(':')
        ip = ipaddress.IPv4Address(host)
        if not (ip.is_private or ip.is_loopback) or not 0 < int(port) < 65536:
            raise ValueError('expected a local renderer')
        self.host, self.port, self.target = host, int(port), target
        self.ttl = ttl
        self.saved = {}
        self.hits = self.reads = self.clears = self.errors = 0

    def fetch(self, action):
        body = ('<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/">'
                f'<s:Body><u:{action} xmlns:u="{SERVICE}"><InstanceID>0</InstanceID>'
                f'</u:{action}></s:Body></s:Envelope>')
        client = http.client.HTTPConnection(self.host, self.port, timeout=0.55)
        try:
            client.request('POST', '/AVTransport/control', body, {
                'Content-Type': 'text/xml; charset=utf-8', 'SOAPAction': f'"{SERVICE}#{action}"'})
            response = client.getresponse()
            data = response.read(LIMIT + 1)
            if response.status != 200 or len(data) > LIMIT or b'<!DOCTYPE' in data:
                raise ValueError('invalid status')
            root = ET.fromstring(data.decode('utf-8'))
            if root.find(f'{{*}}Body/{{{SERVICE}}}{action}Response') is None:
                raise ValueError('unexpected status')
            return data
        finally:
            client.close()

    def request(self, target, action):
        if target != self.target:
            return b''
        if action == 'clear':
            self.saved.clear()
            self.clears += 1
            return b''
        if action not in ACTIONS:
            return b''
        now = time.monotonic()
        expiry, data = self.saved.get(action, (0, b''))
        if now < expiry:
            self.hits += 1
            return data
        self.reads += 1
        self.saved.pop(action, None)
        try:
            data = self.fetch(action)
        except (OSError, ValueError, ET.ParseError, http.client.HTTPException):
            self.errors += 1
            return b''
        self.saved[action] = (now + self.ttl, data)
        return data


class Request(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(0.7)
        try:
            target, action = self.rfile.readline(128).decode('ascii').strip().split()
            self.wfile.write(self.server.snapshot.request(target, action))
        except (OSError, ValueError):
            pass


class Server(socketserver.UnixStreamServer):
    # Serialize reads and invalidation. A slow coordinator can always be bypassed.
    def handle_error(self, request, client_address):
        self.snapshot.errors += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('target')
    parser.add_argument('socket', type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    parent = args.socket.parent.stat()
    if parent.st_uid != os.getuid() or parent.st_mode & 0o077:
        raise ValueError('socket directory must be private')
    snapshot = Snapshot(args.target)
    with Server(str(args.socket), Request) as server:
        server.snapshot = snapshot
        server.timeout = 1
        report = time.monotonic() + 60
        try:
            while True:
                server.handle_request()
                now = time.monotonic()
                for key, (expiry, _) in list(snapshot.saved.items()):
                    if expiry <= now:
                        del snapshot.saved[key]
                if now >= report:
                    print('status totals', snapshot.reads, snapshot.hits, snapshot.clears,
                          snapshot.errors, flush=True)
                    report = now + 60
        finally:
            args.socket.unlink(missing_ok=True)


if __name__ == '__main__':
    main()
