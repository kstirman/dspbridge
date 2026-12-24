import argparse
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import qualify as q
from qualify_host import ROUTES, plan, summary


class Suite(unittest.TestCase):
    def setUp(self):
        self.labels = {'previous': ('a', 'embedded'), 'candidate': ('b', 'embedded')}
        self.rows = [
            dict(dict.fromkeys(q.METRICS, 1), label=label, binary=build, engine=engine,
                 run=i, frames=hz*2+131, rate=hz, bits=bits, profile=mode, tracks=1,
                 cpu_ms=999 if not i else 10, pcm='pcm', config='config', source='source')
            for hz, bits in q.RATES
            for mode in (('flat', 'eq', 'fir') if hz <= 96000 else ('unity',))
            for label, (build, engine) in self.labels.items()
            for i in range(3)]

    def compare(self, rows):
        return q.summarize(rows, self.labels, 2, 2, 1, 15)

    def test_review(self):
        self.rows[-1]['cpu_ms'] = 16
        cases = self.compare(self.rows)
        self.assertEqual(len(cases), 10)
        self.assertEqual(cases[-1]['change_pct']['cpu_ms'], 30)
        self.assertEqual(cases[-1]['review'], ['cpu_ms'])
        self.assertEqual(cases[0]['reference']['cpu_ms'], 10)

    def test_reject_bad_results(self):
        for key, val in [('pss_kib', 0), ('cpu_ms', float('nan')), ('source', 'different'),
                         ('frames', 1), ('pcm', 'other'), ('engine', 'unknown')]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.compare(self.rows[:-1]+[dict(self.rows[-1], **{key: val})])
        with self.assertRaises(ValueError):
            self.compare([row for row in self.rows if row['label'] == 'candidate'])

    def test_original_is_separate(self):
        legacy = [dict(r, label='reference', output_bytes=44+6*r['frames'])
                  for r in self.rows if r['label'] == 'candidate' and r['profile'] == 'fir']
        self.assertEqual(len(q.original_chain(self.rows+legacy, 2)), 3)
        for broken in [legacy[:-1], legacy+[legacy[0]], legacy[:-1]+[dict(legacy[-1], source='x')]]:
            with self.assertRaises(ValueError):
                q.original_chain(self.rows+broken, 2)

    def test_private_environment(self):
        with patch.dict(q.os.environ, LISTEN='outside', PROFILE='bad', HTTP_PROXY='outside',
                        PREPARE_SEEK='1', QOBUZ_TOKEN='private'):
            env = q.environment('/example')
        self.assertFalse({'LISTEN', 'PROFILE', 'HTTP_PROXY', 'PREPARE_SEEK', 'QOBUZ_TOKEN'} & env.keys())
        self.assertEqual(env['no_proxy'], '*')

    def test_timeout(self):
        with tempfile.TemporaryDirectory() as folder:
            with self.assertRaises(q.sp.TimeoutExpired):
                q.run_step([sys.executable, '-c', 'import time;time.sleep(10)'],
                           folder, {}, Path(folder)/'timeout.log', .05)

    def test_interruption_is_distinct_from_failure(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)/'private'
            args = argparse.Namespace(mode='quick', candidate=Path(sys.executable),
                                      camilla=Path(sys.executable), encoder=None, previous=None,
                                      output=out, limit=15)
            with patch.object(q.sys, 'platform', 'linux'), patch.object(q.shutil, 'which', return_value='ffmpeg'), \
                    patch.object(q, 'run_step', side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
                q.run(args)
            result = json.loads((out/'summary.json').read_text())
            self.assertEqual(result['status'], 'INTERRUPTED')
            self.assertEqual(result['steps'][-1]['status'], 'INTERRUPTED')
            with patch.object(q.sys, 'platform', 'linux'), patch.object(q.shutil, 'which', return_value='ffmpeg'), \
                    self.assertRaises(FileExistsError):
                q.run(args)

    def test_host(self):
        passes = list(plan(4))
        self.assertEqual(passes[0], list(ROUTES))
        self.assertEqual(passes[1], passes[0][::-1])
        self.assertNotEqual(passes[2], passes[0])
        rows = [dict(elapsed=i, interfaces=[dict(rx_bytes=i*100, irq=None, tx_errors=1-i)],
                     service=dict(cpu_us=i*5000, threads=2, processes=1,
                                  pss_kib=4, rss_kib=8, partial=False)) for i in range(2)]
        result = summary(rows)
        self.assertEqual(result['cpu_pct'], .5)
        self.assertEqual(result['interfaces'], [dict(rx_bytes=100, irq=None, tx_errors=None)])
        rows[1]['service']['pss_kib'] = None
        self.assertIsNone(summary(rows)['peak_pss_kib'])

    def test_report(self):
        cases = self.compare(self.rows)
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            q.save(out, dict(status='PASS', mode='quick', control='previous',
                             steps=[], batches={'cold': cases}))
            self.assertEqual(json.loads((out/'summary.json').read_text())['status'], 'PASS')
            self.assertIn('24/96000', (out/'report.md').read_text())
