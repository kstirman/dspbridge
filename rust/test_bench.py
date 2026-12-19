import json
import unittest

from bench import RATES
from bench_report import report


class Comparisons(unittest.TestCase):
    def setUp(self):
        self.rows = [dict(label=label, binary=label, rate=rate, bits=bits, profile=mode,
                          run=i, frames=rate*10, pcm='pcm', source='fixture', config='cfg',
                          cpu_ms=(1000 if i==0 else 100))
                     for rate,bits in RATES
                     for mode in (['flat','eq','fir'] if rate<=96000 else ['unity'])
                     for label in ('before','after') for i in range(3)]

    def summarize(self):
        return list(report(map(json.dumps,self.rows),2))

    def test_ignores_warmup(self):
        self.assertEqual(len(self.summarize()),20)
        self.assertEqual(self.summarize()[0][-1]['cpu_percent'],1.0)

    def test_incomplete(self):
        self.rows.pop()
        with self.assertRaises(ValueError):
            self.summarize()

    def test_mismatch(self):
        for field in ('pcm','source','config','binary'):
            with self.subTest(field=field):
                original = self.rows[-1][field]
                self.rows[-1][field]='changed'
                with self.assertRaises(ValueError):
                    self.summarize()
                self.rows[-1][field]=original

    def test_mixed_engines_or_batch_lengths(self):
        for field, changed in (('tracks', 3), ('engine', 'embedded')):
            with self.subTest(field=field):
                self.rows[-1][field] = changed
                with self.assertRaises(ValueError):
                    self.summarize()
                self.rows[-1].pop(field)
