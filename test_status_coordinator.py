import unittest
from unittest.mock import Mock, patch
import status_coordinator as sc


class TestStatus(unittest.TestCase):
    def setUp(self):
        self.target = '127.0.0.1:10000'
        self.cache = sc.Snapshot(self.target)
        self.cache.fetch = Mock(side_effect=[b'one', b'two', b'three'])

    def call(self, action='GetTransportInfo'):
        return self.cache.request(self.target, action)

    def test_reads_expire_and_clear(self):
        with patch.object(sc.time, 'monotonic', return_value=1) as now:
            self.assertEqual(self.call(), b'one')
            self.assertEqual(self.call(), b'one')
            self.assertEqual(self.call('GetPositionInfo'), b'two')
            self.call('clear')
            self.assertEqual(self.call(), b'three')
            now.return_value += 0.06
            self.cache.fetch.side_effect = TimeoutError
            self.assertEqual(self.call(), b'')
            self.assertEqual(self.cache.errors, 1)

    def test_no_other_actions_or_targets(self):
        self.assertFalse(self.call('Play'))
        self.assertFalse(self.cache.request('127.0.0.1:1', 'GetPositionInfo'))
        self.cache.fetch.assert_not_called()

    def test_faults_are_not_shared(self):
        s = sc.Snapshot(self.target)
        with patch.object(sc.http.client, 'HTTPConnection') as connection:
            r = connection.return_value.getresponse.return_value
            r.status = 200
            r.read.return_value = b'<Envelope><Body><Fault/></Body></Envelope>'
            self.assertFalse(s.request(self.target, 'GetTransportInfo'))
            self.assertFalse(s.saved)
