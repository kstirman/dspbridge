"""Generate public synthetic benchmark profiles in an empty scratch directory."""
from array import array
from pathlib import Path
import random
import runpy
import sys

from comparison import RATES, profiles


def prepare(rates=(44100, 96000)):
    if sys.byteorder != 'little':
        raise ValueError('little-endian required')
    runpy.run_path(str(Path(__file__).with_name('profiles.py')))
    for rate in rates:
        rng = random.Random(rate)
        taps = [array('d', [.8]+[rng.uniform(-1e-5,1e-5) for _ in range(65535)])
                for _ in range(2)]
        profiles(rate, taps)
        with open(f'eq-{rate}.yml', 'x') as out:
            out.write(Path(f'flat-{rate}.yml').read_text())
            for ch in (0,1):
                out.write(f'  - {{type: Filter, channel: {ch}, names: [a,b,c]}}\n')
            out.write('filters:\n')
            for name, freq in zip('abc', (180,550,1100)):
                out.write(f'  {name}: {{type: Biquad, parameters: {{type: Peaking, '
                          f'freq: {freq}.0, gain: -2.0, q: 2.0}}}}\n')


if __name__ == '__main__':
    prepare(RATES if sys.argv[1:] == ["--all-rates"] else (44100, 96000))
