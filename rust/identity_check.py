"""Run like replacement_check.py. Loopback only, synthetic PCM and no audio output."""
from pathlib import Path
import os
import subprocess

import replacement_check as check


def exercise(server, target, base, lengths):
    markers = (b'\x01\x80\xff\x7f' + b'\x00' * 44) * 3000
    subprocess.run([os.environ.get('FFMPEG', 'ffmpeg'), '-nostdin', '-v', 'error',
                    '-f', 's16le', '-ar', str(check.RATE), '-ac', '2', '-i', '-', 'D.flac'],
                   input=markers, timeout=10, check=True)
    server.sources['D'] = Path('D.flac').read_bytes()
    old = None
    for name, depth, expected in [('D', 16, markers), ('A', 24, check.data(2*check.RATE+133, 81371)),
                                  ('D', 16, markers)]:
        source = target + '/minimserver/' + name + '.flac'
        check.command(base, 'SetAVTransportURI', CurrentURI=source)
        link = server.current
        check.require(link.startswith(base + '/audio/jul-'), 'missing Unity tag')
        endpoint = link.replace('/audio/', '/local-source/')
        reads = len(server.reads)
        actions = len(server.actions)
        check.compare(check.request(endpoint), source.encode(), 'local mapping')
        if old:
            check.request(old, expected=404)
        check.require(reads == len(server.reads) and actions == len(server.actions), 'lookup caused traffic')
        old = endpoint
        wav = check.request(link)
        check.require(wav[:4] == b'RIFF' and int.from_bytes(wav[34:36], 'little') == depth,
                      'incorrect native depth')
        check.compare(wav[44:], expected, 'native PCM')
        check.compare(check.request(link, headers={'Range': 'bytes=123-'}, expected=206),
                      wav[123:], 'native range')
        print('PASS local mapping and native PCM', depth)
    # Submit only to the mock renderer. Never open this example source.
    check.command(base, 'SetAVTransportURI', CurrentURI='https://example.qbz.audio/fixture')
    check.request(server.current.replace('/audio/', '/local-source/'), expected=404)
    check.request(old, expected=404)
    print('PASS remote source and expired lookup excluded')


if __name__ == '__main__':
    check.run = exercise
    check.main('unity', '1')
