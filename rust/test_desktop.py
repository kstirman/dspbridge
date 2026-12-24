"""Exercise the packaged macOS engine using a loopback renderer and synthetic data."""
from contextlib import ExitStack
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from unittest.mock import patch
import uuid

import controller_check as c
import replacement_check
from test_settings import impulse


@unittest.skipUnless(sys.platform == 'darwin' and os.getenv('DSPBRIDGE_BIN'), 'requires Mac binary')
class Desktop(unittest.TestCase):
    def setUp(self):
        self.binary = Path(os.environ['DSPBRIDGE_BIN']).resolve()
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.base = Path(stack.enter_context(tempfile.TemporaryDirectory())).resolve()
        self.home = self.base / 'Application Support' / 'DSPBridge'
        self.home.mkdir(parents=True)
        self.config = self.home / 'dspbridge.toml'
        self.target = stack.enter_context(c.listener())
        self.source = stack.enter_context(c.listener({}))
        stack.enter_context(patch.object(replacement_check, 'ROOT',
                                         replacement_check.ROOT.replace(b'fixture', b'uuid:fixture')))
        self.addr = self.target.url[7:]
        self.save = ['desktop', 'save', self.addr, 'uuid:fixture',
                     str(self.target.server_port), str(self.source.server_port)]

    def cli(self, *args, ok=True):
        proc = subprocess.run([self.binary, '--config', self.config, *args],
                              capture_output=True, text=True, timeout=20)
        self.assertEqual(proc.returncode == 0, ok, proc.stderr)
        self.assertNotIn('panicked', proc.stderr)
        return proc.stdout.strip()

    def test_pin_and_history(self):
        self.assertEqual(self.cli('desktop', 'show'), '')
        self.cli('desktop', 'identify', '192.0.2.1:80', ok=False)
        self.assertEqual(self.cli('desktop', 'identify', self.addr), '127.0.0.1\tuuid:fixture')
        self.cli(*self.save[:3], 'uuid:wrong', *self.save[4:], ok=False)
        self.assertFalse(self.config.exists())
        self.cli(*self.save)
        original = self.config.read_bytes()
        self.cli(*self.save[:-1], '9014', ok=False)
        self.cli(*self.save[:3], 'uuid:wrong', *self.save[4:], ok=False)
        self.assertEqual(original, self.config.read_bytes())
        self.cli(*self.save[:-1], '')
        self.assertNotIn('audirvana_ports', tomllib.loads(self.config.read_text()))
        self.assertEqual([original], [p.read_bytes() for p in (self.home/'history').glob('*.toml')])
        self.cli(*self.save)
        self.assertEqual(original, self.config.read_bytes())

    def test_managed_pair(self):
        self.cli(*self.save)
        # Avoid real listener ports, even when another bridge is already running.
        with socket.socket() as a, socket.socket() as b:
            for sock in (a, b):
                sock.bind((c.HOST, 0))
            off, on = [sock.getsockname()[1] for sock in (a, b)]
            text = self.config.read_text().replace('port = 9014', f'port = {off}')
            self.config.write_text(text.replace('port = 9015', f'port = {on}'))
        for rate in [44100, 48000, 88200, 96000]:
            (self.base/f'{rate}.wav').write_bytes(impulse(rate))
        self.cli('filters', 'import', 'fixture', self.base, '0')
        before = self.config.read_bytes()
        self.cli('filters', 'activate', 'fixture', '--restart', ok=False)
        self.assertEqual(before, self.config.read_bytes())
        self.cli('filters', 'activate', 'fixture')
        self.assertIn('\tfixture\tfalse', self.cli('desktop', 'show'))
        if helper := os.getenv('DSPBRIDGE_JOB_CHECK'):
            args = [helper, self.binary, self.home, str(uuid.uuid4())]
            self.addCleanup(subprocess.run, args + ['disable'], check=True, timeout=15)
            subprocess.run(args + ['enable'], check=True, timeout=15)
        else:
            for mode in ['off', 'on']:
                child = subprocess.Popen([self.binary, '--config', self.config, 'run', mode])
                self.addCleanup(child.wait, timeout=5)
                self.addCleanup(child.terminate)
        for _ in range(80):
            result = subprocess.run([self.binary, '--config', self.config, 'config', 'status'],
                                    capture_output=True, timeout=5)
            if result.returncode == 0:
                break
            time.sleep(.1)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.count(b'identity verified'), 2)
        raw = c.marks(24, c.RATE * 2 + 97)
        subprocess.run(
            [os.getenv('FFMPEG', 'ffmpeg'), '-v', 'error', '-f', 's24le', '-ar', str(c.RATE),
             '-ac', '2', '-i', '-', '-f', 'flac', 'A.flac'], cwd=self.base, input=raw,
            check=True, timeout=10)
        self.target.sources['A'] = (self.base/'A.flac').read_bytes()
        self.source.wav[c.name(110)] = c.wave(raw, 24)
        unity, fir = [f'http://{c.HOST}:{port}' for port in (off, on)]
        c.select(unity, self.target.url + '/minimserver/A.flac', c.JPLAY)
        c.action(unity, 'Play', c.JPLAY, Speed='1')
        c.compare(c.exchange(self.target.current)[1][44:], raw, 'managed unity FLAC')
        c.select(fir, c.path(self.source, 110))
        c.action(fir, 'Play', c.STUDIO, Speed='1')
        c.action(unity, 'Stop', c.JPLAY, c.DENIED)
        filtered = c.exchange(self.target.current)[1][44:]
        self.assertEqual(len(filtered), len(raw))
        self.assertNotEqual(filtered, raw)
        self.assertTrue(any(filtered))


if __name__ == '__main__':
    unittest.main()
