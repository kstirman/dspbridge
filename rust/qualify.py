"""Run private, reproducible DSPBridge release checks on Linux loopback."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess as sp
import sys
import tempfile
import time

from bench import RATES
from bench_report import report

ROOT = Path(__file__).resolve().parent
# Seconds per selection, measured passes, selections per process, album cycles.
MODES = {'quick': (2, 1, 1, 0), 'standard': (6, 3, 4, 1),
         'qualification': (30, 5, 4, 10), 'endurance': (6, 3, 4, 1)}
METRICS = ('cpu_ms', 'first_ms', 'warm_ms', 'pss_kib', 'threads', 'processes',
           'nvcsw', 'nivcsw', 'rw_calls', 'minflt', 'majflt')


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def environment(camilla):
    # Discard service overrides, proxy variables, player credentials and library paths.
    env = {k: os.environ[k] for k in ('PATH', 'LD_LIBRARY_PATH', 'TMPDIR') if k in os.environ}
    return dict(env, CAMILLA=str(camilla), DSP_ENGINE='embedded',
                NO_PROXY='*', no_proxy='*', LC_ALL='C')


def summarize(rows, labels, repeats, seconds, tracks, limit):
    expected = {(rate, bits, mode, label) for rate, bits in RATES
                for mode in (('flat', 'eq', 'fir') if rate <= 96000 else ('unity',))
                for label in labels}
    for row in rows:
        if (row['tracks'] != tracks or row['frames'] != (seconds*row['rate']+131)*tracks
                or (row['binary'], row['engine']) != labels[row['label']]):
            raise ValueError('unexpected build, length or engine')
        if any(not math.isfinite(row[k]) or row[k] < 0 for k in METRICS):
            raise ValueError('invalid measurement')
        if not all(row[k] for k in ('cpu_ms', 'pss_kib', 'threads', 'processes')):
            raise ValueError('missing samples')
    groups = {(hz, bits, mode, label): values for hz, bits, mode, label, values
              in report(map(json.dumps, rows), repeats)}
    if set(groups) != expected:
        raise ValueError('incomplete workload or missing comparison arm')
    cases = []
    for hz, bits, mode in sorted({k[:3] for k in expected}):
        a, b = (groups[hz, bits, mode, name] for name in labels)
        changes = {k: round(100*(b[k]/a[k]-1), 2) if a[k] else None for k in METRICS}
        flags = [k for k in ('cpu_ms', 'pss_kib', 'first_ms', 'warm_ms')
                 if changes[k] is not None and changes[k] > limit]
        cases.append(dict(rate=hz, bits=bits, profile=mode, reference=a, candidate=b,
                          change_pct=changes, review=flags))
    return cases


def original_chain(rows, repeats):
    """The optional historical encoder is a length check, never a PCM oracle."""
    expected = {(hz, bits, i) for hz, bits in RATES if hz <= 96000 for i in range(repeats+1)}
    controls = {(r['rate'], r['bits'], r['run']): r for r in rows
                if r['profile'] == 'fir' and r['label'] == 'candidate'}
    for r in rows:
        if r['label'] == 'reference':
            key = r['rate'], r['bits'], r['run']
            if (r['profile'] != 'fir' or key not in expected or
                    any(controls[key][f] != r[f] for f in ('frames', 'source', 'config')) or
                    r['output_bytes'] < 44 + 6*r['frames'] or not math.isfinite(r['cpu_ms'])
                    or r['cpu_ms'] <= 0):
                raise ValueError('invalid original processing chain')
            expected.remove(key)
    if expected:
        raise ValueError('incomplete original processing chain')
    return [dict(rate=hz, bits=bits, cpu_ms=m['cpu_ms'], cpu_range_ms=m['cpu_range_ms'])
            for hz, bits, _, name, m in report(map(json.dumps, rows), repeats)
            if name == 'reference']


def save(folder, state):
    temp = folder/'summary.tmp'
    temp.write_text(json.dumps(state, indent=2, allow_nan=False)+'\n')
    temp.replace(folder/'summary.json')
    lines = ['# DSPBridge loopback · '+state['status'], '',
             f"Mode **{state['mode']}**. Control **{state['control']}**. "
             'Hardware and listening unmeasured.', '']
    for step in state['steps']:
        lines.append(f"- {step['name']} · {step['status']} · {step['seconds']} s")
    for name, cases in state['batches'].items():
        lines += ['', '## '+name, '', '| Input | Profile | CPU ms control → candidate | CPU Δ | '
                  'First 4 KiB ms | Peak PSS KiB | Review |', '|---|---|---:|---:|---:|---:|---|']
        for case in cases:
            a, b = case['reference'], case['candidate']
            def pair(k):
                return f'{a[k]:.2f} → {b[k]:.2f}'
            lines.append(f"| {case['bits']}/{case['rate']} | {case['profile']} | "
                         f"{pair('cpu_ms')} | {case['change_pct']['cpu_ms']:+.1f}% | "
                         f"{pair('first_ms')} | {pair('pss_kib')} | {', '.join(case['review'])} |")
    if 'original_chain' in state:
        lines += ['', '## Original processing chain', '',
                  'Cold FIR only. Encoder length checked. Excludes HTTP service and PCM equality.', '']
        for r in state['original_chain']:
            lines.append(f"- {r['bits']}/{r['rate']} · median CPU {r['cpu_ms']} ms · "
                         f"range {r['cpu_range_ms']} ms")
    (folder/'report.md').write_text('\n'.join(lines)+'\n')


def run_step(command, cwd, env, output, timeout):
    with output.open('xb') as out, output.with_suffix('.err').open('xb') as err:
        child = sp.Popen(command, cwd=cwd, env=env, stdout=out, stderr=err,
                         stdin=sp.DEVNULL, start_new_session=True)
        try:
            if child.wait(timeout=timeout):
                raise RuntimeError('child failed')
        finally:
            # Include fixture servers and any unfinished processing children.
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.wait()


def run(args):
    seconds, repeats, tracks, cycles = MODES[args.mode]
    candidate = args.candidate.resolve(strict=True)
    control = args.previous.resolve(strict=True) if args.previous else candidate
    camilla = args.camilla.resolve(strict=True)
    if not all(p.is_file() and os.access(p, os.X_OK) for p in (control, candidate, camilla)):
        raise ValueError('check executables')
    if not shutil.which('ffmpeg') or not sys.platform.startswith('linux') or sys.byteorder != 'little':
        raise ValueError('requires FFmpeg on little-endian Linux')
    labels = {'previous' if args.previous else 'external':
              (digest(control), 'embedded' if args.previous else 'external'),
              'candidate': (digest(candidate), 'embedded')}
    ref = next(iter(labels))
    out = args.output.resolve()
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    state = dict(schema=1, mode=args.mode, control=ref, builds=labels, camilla=digest(camilla),
                 machine=platform.machine(), kernel=platform.release(), status='RUNNING',
                 limit_pct=args.limit, steps=[], batches={}, started_unix=int(time.time()))
    encoder = args.encoder.resolve(strict=True) if args.encoder else None
    if encoder:
        state['encoder'] = digest(encoder)
    save(out, state)
    print('Results', out, flush=True)
    env = environment(camilla)
    with tempfile.TemporaryDirectory(prefix='dsp-check-') as temp:
        work = Path(temp)
        binary = work/'target/release/dspbridge-rust'
        binary.parent.mkdir(parents=True)
        binary.symlink_to(candidate)
        env['TMPDIR'] = str(work)
        for path in ROOT.glob('*.py'):
            shutil.copyfile(path, work/path.name)

        def step(name, script, *options, timeout=300, extra=None, batch=False):
            print(name, flush=True)
            path = out/(name+('.jsonl' if batch else '.log'))
            start = time.monotonic()
            item = dict(name=name, status='FAIL', seconds=0)
            state['steps'].append(item)
            try:
                run_step([sys.executable, '-B', script, *map(str, options)],
                         work, dict(env, **(extra or {})), path, timeout)
                if name == 'profiles':
                    state['coefficients'] = {p.name: digest(p) for p in sorted(work.glob('ch*-*.raw'))}
                    if len(state['coefficients']) != 8:
                        raise ValueError('missing synthetic filters')
                if batch:
                    rows = list(map(json.loads, path.read_text().splitlines()))
                    if name == 'cold' and encoder:
                        state['original_chain'] = original_chain(rows, repeats)
                        rows = [r for r in rows if r['label'] != 'reference']
                    state['batches'][name] = summarize(
                        rows, labels, repeats, seconds, 1 if name == 'cold' else tracks, args.limit)
                item['status'] = 'PASS'
            except (KeyboardInterrupt, SystemExit):
                item['status'] = 'INTERRUPTED'
                raise
            finally:
                item['seconds'] = round(time.monotonic()-start, 2)
                if item['status'] != 'PASS':
                    state['status'] = item['status']
                save(out, state)

        step('profiles', 'bench_profiles.py', '--all-rates')
        step('formats', 'smoke.py')
        step('joins', 'boundary.py')
        if cycles:
            step('seeks', 'seek_test.py')
            step('continuity', 'persistent_test.py')
            step('handoff', 'handoff_test.py')
            step('network', 'adaptive_test.py')
        if args.mode in ('qualification', 'endurance'):
            for script in ('controller_check', 'controller_overlap'):
                step(script, script+'.py', binary, work)
        for name, count in [('cold', 1)] + ([('repeated', tracks)] if tracks > 1 else []):
            step(name, 'bench.py', '--seconds', seconds, '--repeats', repeats, '--tracks', count,
                 '--binary', f'{ref}={control}', '--engine', f'{ref}={labels[ref][1]}',
                 '--binary', f'candidate={candidate}', '--engine', 'candidate=embedded',
                 *(['--encoder', encoder] if encoder and name == 'cold' else []),
                 timeout=3600, batch=True)
        if cycles:
            duration = args.hours*3600 if args.mode == 'endurance' else 0
            step('albums', 'endurance.py', timeout=duration+1800,
                 extra=dict(CYCLES=str(cycles), SOAK_SECONDS=str(duration)))
    flagged = any(c['review'] for group in state['batches'].values() for c in group)
    state['status'] = 'REVIEW' if flagged else 'PASS'
    save(out, state)
    return 2 if flagged else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=MODES)
    parser.add_argument('--candidate', type=Path, default=ROOT/'target/release/dspbridge-rust')
    parser.add_argument('--encoder', type=Path, help='optional original wav24 encoder executable')
    parser.add_argument('--previous', type=Path)
    parser.add_argument('--camilla', type=Path, default=os.environ.get('CAMILLA'))
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--hours', type=int, choices=range(1, 25), default=8)
    parser.add_argument('--limit', type=float, default=15)
    args = parser.parse_args()
    if not __debug__ or not args.camilla or not math.isfinite(args.limit) or args.limit < 0:
        parser.error('require assertions, CAMILLA and a nonnegative finite review threshold')
    os.umask(0o077)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    return run(args)


if __name__ == '__main__':
    sys.exit(main())
