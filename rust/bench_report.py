"""Summarize benchmark JSON lines, rejecting unmatched or incomplete comparisons."""
import json
from statistics import median
import sys

from bench import RATES


def report(lines, repeats):
    groups = {}
    identity = {}
    binaries = {}
    for line in lines:
        row = json.loads(line)
        key = row['rate'], row['bits'], row['profile']
        label = row['label']
        if label != 'reference':
            value = row.get('tracks',1), row['source'], row['frames'], row['pcm'], row['config']
            if identity.setdefault(key, value) != value:
                raise ValueError(f'Changed fixture, output or configuration for {key}')
            build = row['binary'], row.get('engine','external')
            if binaries.setdefault(label, build) != build:
                raise ValueError('Changed binary')
        runs = groups.setdefault((*key, label), {})
        if row['run'] in runs:
            raise ValueError('Duplicate trial')
        runs[row['run']] = row
    expected = {(hz, bits, mode, name) for hz,bits in RATES
                for mode in (['flat','eq','fir'] if hz <= 96000 else ['unity'])
                for name in binaries}
    if not binaries or not expected.issubset(groups):
        raise ValueError('Missing cases')
    for key,runs in sorted(groups.items()):
        if set(runs) != set(range(repeats+1)):
            raise ValueError(f'Incomplete runs for {key}')
        rows = [runs[i] for i in range(1,repeats+1)]
        result = {}
        for metric in ('cpu_ms','stime','first_ms','warm_ms','retained_workers','wall_ms','pss_kib','threads',
                       'processes','rw_calls','minflt','majflt','nvcsw','nivcsw'):
            if metric in rows[0]:
                result[metric] = round(median(r[metric] for r in rows), 4)
        result['cpu_range_ms'] = [round(f(r['cpu_ms'] for r in rows),2) for f in (min,max)]
        result['cpu_percent'] = round(result['cpu_ms']*key[0]/rows[0]['frames']/10, 3)
        yield (*key, result)


if __name__ == '__main__':
    for item in report(sys.stdin, int(sys.argv[1]) if len(sys.argv)>1 else 5):
        print(json.dumps(item))
