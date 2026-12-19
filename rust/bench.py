"""Offline Linux benchmark. Run in a private scratch directory, never against a renderer."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import resource
import shutil
from statistics import median
import subprocess as sp
import tempfile
import threading
import time
import urllib.request as http
import uuid
from http.server import ThreadingHTTPServer
from smoke import Fixture

FF = ['ffmpeg', '-nostdin', '-v', 'error', '-threads', '1']
RATES = [(44100, 16), (44100, 24), (96000, 24), (192000, 24)]
CLOCK = time.monotonic


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fixture(rate, bits, seconds):
    # Quiet, correlated, non-silent stereo with seeded noise and a partial final block.
    n = rate * seconds + 131
    expr = ('aevalsrc=0.14*sin(2*PI*223*t)+0.05*sin(2*PI*577*t)|'
            '0.13*sin(2*PI*224*t)+0.06*sin(2*PI*899*t):s=' + str(rate))
    fmt = f's{bits}le'
    seed = random.Random(rate + bits)
    raw = bytearray(sp.check_output(FF + ['-f', 'lavfi', '-i', expr, '-af',
                        f'atrim=end_sample={n}', '-f', fmt, '-']))
    if len(raw) != n * 2 * (bits // 8):
        raise ValueError('fixture length')
    # Replace low bits without changing the signal's sign.
    stride = bits // 8
    if bits == 24:
        raw[::stride] = seed.randbytes(2*n)
    else:
        raw[::stride] = bytes(x ^ (y & 15) for x, y in zip(raw[::stride], seed.randbytes(2*n)))
    with tempfile.TemporaryDirectory(dir='.') as tmp:
        f = Path(tmp) / 'input.flac'
        sp.run(FF + ['-f', fmt, '-ar', str(rate), '-ac', '2', '-i', '-', str(f)],
               input=raw, check=True)
        if sp.check_output(FF + ['-i', str(f), '-f', fmt, '-']) != raw:
            raise ValueError('lossless fixture round trip')
        return n, f.read_bytes()


def observe(pid, done, peak):
    # Include CamillaDSP and the legacy decoder. PID set is restricted to this trial.
    while not done.is_set():
        try:
            root = Path('/proc', str(pid))
            children = {p for f in root.glob('task/*/children') for p in f.read_text().split()}
            totals = [0, 0, 0]
            for proc in [root] + [Path('/proc', p) for p in children]:
                totals[0] += 1
                totals[1] += len(list((proc/'task').iterdir()))
                totals[2] += int((proc/'smaps_rollup').read_text().split('Pss:')[1].split()[0])
            peak[:] = list(map(max, peak, totals))
        except (OSError, IndexError):
            pass
        done.wait(.012)


def wait_ready(base, child):
    for _ in range(100):
        if child.poll() is not None:
            raise RuntimeError('bridge exited')
        try:
            with http.urlopen(base + '/device.xml', timeout=1) as r:
                if b'DSPBridge Rust' in r.read():
                    return
        except OSError:
            time.sleep(.01)
    raise TimeoutError('bridge startup')


def bridge(server, binary, profile, n, cwd, tracks=1, engine=None):
    base = 'http://127.0.0.1:19013'
    source = 'http://127.0.0.1:19014/minimserver/test.flac'
    env = dict(os.environ, SOURCE_PORT='19014', LISTEN=base[7:], PROFILE=profile,
               RENDERER='127.0.0.1:19014', RENDERER_UDN='fixture',
               BRIDGE_UUID=str(uuid.uuid4()), FRAME_SIGNAL='1', BYPASS='0')
    if engine:
        env['DSP_ENGINE'] = engine
    starts, elapsed, worker_ids = [], [], set()
    expected = None
    done, peak = threading.Event(), [0, 0, 0]
    with sp.Popen([binary], env=env, cwd=cwd) as p:
        try:
            wait_ready(base, p)
            body = f'<Envelope><Body><SetAVTransportURI><CurrentURI>{source}</CurrentURI></SetAVTransportURI></Body></Envelope>'
            req = http.Request(base+'/AVTransport/control', body.encode(), {'User-Agent':'JPLAY/fixture'})
            thread = threading.Thread(target=observe, args=(p.pid, done, peak))
            thread.start()
            try:
                for _ in range(tracks):
                    with http.urlopen(req, timeout=5):
                        pass
                    link = server.last.findtext('.//CurrentURI')
                    if not link.startswith(base + '/audio/'):
                        raise ValueError('unmapped media')
                    start = CLOCK()
                    with http.urlopen(link, timeout=30) as r:
                        head = r.read(44)
                        data = r.read(4096)
                        first = CLOCK()
                        data += r.read()
                    end = CLOCK()
                    if head[:4] != b'RIFF' or len(data) != n*6:
                        raise ValueError('short render')
                    root = Path('/proc', str(p.pid))
                    for _ in range(100):
                        if not any(f.read_text().strip() for f in root.glob('task/*/children')):
                            break
                        time.sleep(.01)
                    else:
                        raise TimeoutError('worker not reaped')
                    starts.append((first-start)*1000)
                    elapsed.append((end-start)*1000)
                    rendered = digest(data)
                    if expected is not None and expected != rendered:
                        raise ValueError('PCM changed after fresh selection')
                    expected = rendered
                    for path in root.glob('task/*/comm'):
                        try:
                            if path.read_text().strip() == 'flac-dsp':
                                worker_ids.add(path.parent.name)
                        except OSError:
                            pass
            finally:
                done.set()
                thread.join()
            io = dict(l.split(': ') for l in (root/'io').read_text().splitlines())
        finally:
            p.terminate()
    return dict(pcm=expected, first_ms=starts[0], wall_ms=sum(elapsed),
                warm_ms=median(starts[1:] or starts), tracks=tracks,
                retained_workers=len(worker_ids), engine=env.get('DSP_ENGINE','external'),
                processes=peak[0], threads=peak[1], pss_kib=peak[2],
                rw_calls=int(io['syscr']) + int(io['syscw']))


def original(encoder, rate, n, data):
    # Isolate the incumbent's decode -> float DSP -> separate WAV encoder chain.
    conf = Path(f'fir-{rate}.yml').read_text().replace('S24LE3', 'FLOAT64LE')
    with tempfile.TemporaryDirectory(dir='.') as tmp:
        yml = Path(tmp)/'reference.yml'
        yml.write_text(conf)
        start = CLOCK()
        with tempfile.TemporaryFile(dir='.') as src:
            src.write(data)
            src.seek(0)
            with sp.Popen(FF+['-f','flac','-i','-','-f','f64le','-'], stdin=src, stdout=sp.PIPE) as dec, \
                 sp.Popen([os.environ['CAMILLA'], str(yml)], stdin=dec.stdout,
                          stdout=sp.PIPE, stderr=sp.DEVNULL) as cam:
                dec.stdout.close()
                wav = sp.check_output([encoder, 'wav24', str(rate), '0', str(n), 'n', 'n'],
                                      stdin=cam.stdout, timeout=30)
                cam.stdout.close()
                if cam.wait(timeout=5) or dec.wait(timeout=5):
                    raise RuntimeError('reference pipeline')
        elapsed = CLOCK()-start
        if wav[:4] != b'RIFF' or len(wav) < n*6+44:
            raise ValueError('reference encoder length')
        return dict(wall_ms=elapsed*1000, output_bytes=len(wav))


def measure(fn):
    # Includes bridge startup, teardown and reaped descendants. Driver stays in parent.
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    row = fn()
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    for name in ('utime', 'stime', 'minflt', 'majflt', 'nvcsw', 'nivcsw'):
        row[name] = getattr(after, 'ru_'+name) - getattr(before, 'ru_'+name)
    row['cpu_ms'] = (row['utime']+row['stime'])*1000
    return row


def run(args):
    binaries = {label: str(Path(path).resolve(strict=True))
                for label, path in (a.split('=', 1) for a in args.binary)}
    tracks = getattr(args, 'tracks', 1)
    engines = dict(k.split('=',1) for k in getattr(args, 'engine', []))
    if tracks < 1 or (tracks > 1 and args.encoder) or not engines.keys() <= binaries.keys():
        raise ValueError('Invalid tracks, engine labels or multi-track reference')
    hashes = {k: digest(Path(v).read_bytes()) for k,v in binaries.items()}
    with ThreadingHTTPServer(('127.0.0.1', 19014), Fixture) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for rate,bits in RATES:
                n, server.flac = fixture(rate, bits, args.seconds)
                source = digest(server.flac)
                profiles = ['flat','eq','fir'] if rate <= 96000 else ['unity']
                for mode in profiles:
                    # Use a private copy of the flat profile slot for direct PEQ.
                    profile = 'flat' if mode == 'eq' else mode
                    name = Path(f'{profile}-{rate}.yml')
                    with tempfile.TemporaryDirectory(dir='.') as tmp:
                        cwd = '.'
                        if mode == 'eq':
                            cwd = tmp
                            name = Path(tmp)/name
                            shutil.copyfile(f'eq-{rate}.yml', name)
                        expected = None
                        for turn in range(args.repeats+1):
                            order = list(binaries)
                            if args.encoder and mode == 'fir':
                                order.append('reference')
                            for label in (order if turn%2 else order[::-1]):
                                if label == 'reference':
                                    row = measure(lambda: original(args.encoder, rate, n, server.flac))
                                else:
                                    row = measure(lambda: bridge(server, binaries[label], profile, n, cwd, tracks, engines.get(label)))
                                    expected = expected or row['pcm']
                                    if row['pcm'] != expected:
                                        raise ValueError(f'PCM mismatch {rate}/{bits} {mode} {label}')
                                row.update(rate=rate, bits=bits, frames=n*tracks, profile=mode,
                                           source=source, run=turn, label=label,
                                           binary=hashes.get(label), config=digest(name.read_bytes()))
                                print(json.dumps(row), flush=True)
        finally:
            server.shutdown()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', action='append', required=True, help='label=executable')
    parser.add_argument('--tracks', type=int, default=1, help='fresh selections per process')
    parser.add_argument('--engine', action='append', default=[], help='label=DSP_ENGINE')
    parser.add_argument('--encoder', help='optional original wav24 encoder path')
    parser.add_argument('--seconds', type=int, default=30)
    parser.add_argument('--repeats', type=int, default=5)
    run(parser.parse_args())
