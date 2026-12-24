"""Read-only Linux counters for a supervised private hardware trial."""
import argparse
import itertools
import json
import os
from pathlib import Path
import time

ROUTES = ('direct', 'original-off', 'rust-off', 'original-on', 'rust-on')
NET = ('rx_bytes', 'tx_bytes', 'rx_packets', 'tx_packets',
       'rx_errors', 'tx_errors', 'rx_dropped', 'tx_dropped')


def plan(passes):
    """Rotate the lead and mirror each pair. Never change a renderer."""
    for run in range(passes):
        offset = (run // 2) % len(ROUTES)
        order = ROUTES[offset:] + ROUTES[:offset]
        yield list(reversed(order)) if run % 2 else list(order)


def service(group):
    counters = dict(line.split() for line in (group/'cpu.stat').read_text().splitlines())
    result = dict(cpu_us=int(counters['usage_usec']), processes=0, threads=0, rss_kib=0,
                  pss_kib=0, partial=False)
    for pid in (group/'cgroup.procs').read_text().split():
        proc = Path('/proc', pid)
        try:
            data = dict(line.split(':', 1) for line in (proc/'status').read_text().splitlines())
            result['threads'] += int(data['Threads'])
            result['rss_kib'] += int(data['VmRSS'].split()[0])
            result['processes'] += 1
            pss = (proc/'smaps_rollup').read_text().split('Pss:')[1]
            result['pss_kib'] += int(pss.split()[0])
        except (OSError, KeyError, IndexError):
            result['partial'] = True
    if result['partial'] or not result['processes']:
        result['pss_kib'] = None
    return result


def interface(name):
    if not name or Path(name).name != name or name in ('.', '..'):
        raise ValueError('invalid interface')
    net = Path('/sys/class/net', name)
    row = {k: int((net/'statistics'/k).read_text()) for k in NET}
    row['irq'] = None
    # Only count vectors explicitly assigned to this device.
    try:
        ids = {p.name for p in (net/'device/msi_irqs').iterdir()}
        lines = Path('/proc/interrupts').read_text().splitlines()
        ncpu = len(lines[0].split())
        values = {parts[0][:-1]: sum(map(int, parts[1:ncpu+1]))
                  for parts in map(str.split, lines[1:]) if parts and parts[0][:-1] in ids}
        if ids and ids == values.keys():
            row['irq'] = sum(values.values())
    except (OSError, IndexError, ValueError):
        pass
    return row


def delta(first, last):
    if first is None or last is None or first > last:
        return None
    return last-first


def summary(rows):
    # Keep memory usage constant for long runs on small renderers.
    iterator = iter(rows)
    first = last = next(iterator)
    peaks = {key: 0 for key in ('pss_kib', 'threads', 'rss_kib', 'processes')}
    incomplete = False
    for row in itertools.chain([first], iterator):
        last = row
        if row['service']:
            entry = row['service']
            incomplete |= entry['partial'] or not entry['processes']
            for key in peaks:
                if entry[key] is None:
                    peaks[key] = None
                elif peaks[key] is not None:
                    peaks[key] = max(peaks[key], entry[key])
    elapsed = last['elapsed']-first['elapsed']
    if elapsed <= 0:
        raise ValueError('invalid window')
    result = dict(seconds=elapsed, interfaces=[], cpu_pct=None)
    if first['service']:
        cpu = delta(first['service']['cpu_us'], last['service']['cpu_us'])
        result['cpu_pct'] = None if cpu is None else 100*cpu/1e6/elapsed
        result.update({'peak_'+key: value for key, value in peaks.items()})
        result['incomplete'] = incomplete or cpu is None
    for start, end in zip(first['interfaces'], last['interfaces']):
        result['interfaces'].append({key: delta(start[key], end[key]) for key in start})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--plan', type=int, choices=range(1, 11))
    parser.add_argument('--route', choices=ROUTES)
    parser.add_argument('--role', choices=('server', 'renderer'))
    parser.add_argument('--group', type=Path)
    parser.add_argument('--interface', action='append', default=[])
    parser.add_argument('--seconds', type=int, default=100)
    parser.add_argument('--start', type=int, help='future Unix second, at most 10 minutes ahead')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    if args.plan:
        print(json.dumps(list(plan(args.plan))))
        return
    if not (args.output and args.role and args.route and args.interface and 1 <= args.seconds <= 43200):
        parser.error('provide output, role, route, interface and 1–43200 seconds')
    if args.group:
        group = args.group.resolve(strict=True)
        if Path('/sys/fs/cgroup') not in group.parents:
            parser.error('expected cgroup v2 service directory')
    elif args.role != 'server' or args.route != 'direct':
        parser.error('provide the measured service cgroup')
    os.umask(0o077)
    def samples(sink):
        if args.start is not None:
            wait = args.start-time.time()
            if not 0 < wait <= 600:
                parser.error('invalid start time')
            time.sleep(wait)
        start = time.monotonic()
        for i in range(args.seconds+1):
            time.sleep(max(0, start+i-time.monotonic()))
            row = dict(unix=time.time(), elapsed=time.monotonic()-start,
                       service=service(group) if args.group else None,
                       interfaces=[interface(name) for name in args.interface])
            print(json.dumps(row), file=sink, flush=True)
            yield row

    with args.output.open('x') as sink:
        result = summary(samples(sink))
        print(json.dumps(dict(route=args.route, role=args.role, summary=result)), file=sink)


if __name__ == '__main__':
    main()
