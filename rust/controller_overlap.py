"""Deterministic overlap checks using controller_check's loopback fixture and CLI."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
import os
import subprocess
import threading
import time

import controller_check as c
from replacement_check import require


@contextmanager
def gate(file):
    enter = threading.Event()
    release = threading.Event()
    original = c.Fixture.source

    def hold(self, head):
        if self.path == file and not enter.is_set():
            enter.set()
            require(release.wait(4), 'unreleased source response')
        original(self, head)

    with patch.object(c.Fixture, 'source', hold):
        try:
            yield enter, release
        finally:
            release.set()


def replace(unity, fir, renderer, source):
    # A slow Studio selection begins first. A later valid JPLAY selection must win.
    local = renderer.url + '/minimserver/A.flac'
    c.select(unity, local, c.JPLAY)
    first = renderer.current
    c.action(unity, 'Play', c.JPLAY, Speed='1')
    with ThreadPoolExecutor(2) as pool:
        with gate(c.name(115)) as (entered, release):
            early = pool.submit(c.select, fir, c.path(source, 115), expected=(200, *c.DENIED))
            require(entered.wait(2), 'no preflight')
            later = pool.submit(c.select, unity, local, c.JPLAY)
            time.sleep(.18)
            release.set()
            early.result(timeout=4)
            later.result(timeout=4)
    require(renderer.current != first and renderer.current.startswith(unity + '/audio/jul-'),
            'a delayed Studio request reclaimed control after a newer selection')
    c.action(unity, 'Play', c.JPLAY, Speed='1')
    c.stale(fir, renderer, c.STUDIO, c.path(source, 115))
    print('PASS later selection wins despite delayed Studio preflight', flush=True)


def stale_stop(unity, renderer, source):
    # A foreign Stop cannot dispatch or invalidate the active owner's pending seek.
    c.select(unity, c.path(source, 115))
    c.action(unity, 'Play', c.STUDIO, Speed='1')
    start = len(renderer.actions)
    with ThreadPoolExecutor(2) as pool:
        with gate(c.name(115)) as (entered, release):
            seek = pool.submit(c.action, unity, 'Seek', c.STUDIO, Unit='REL_TIME', Target='00:00:01')
            require(entered.wait(2), 'no pending seek')
            stale = pool.submit(c.action, unity, 'Stop', c.JPLAY, c.DENIED)
            time.sleep(.18)
            release.set()
            seek.result(timeout=4)
            stale.result(timeout=4)
    observed = renderer.actions[start:]
    require(observed.count('Seek') == 1 and 'Stop' not in observed, 'stale Stop disrupted seek')
    print('PASS inactive controller cannot cancel an active seek', flush=True)


def owner_stop(unity, renderer, source):
    c.select(unity, c.path(source, 115))
    c.action(unity, 'Play', c.STUDIO, Speed='1')
    start = len(renderer.actions)
    with ThreadPoolExecutor(2) as pool:
        with gate(c.name(115)) as (entered, release):
            seek = pool.submit(c.action, unity, 'Seek', c.STUDIO, c.DENIED, Unit='REL_TIME', Target='00:00:01')
            require(entered.wait(2), 'no pending seek')
            stop = pool.submit(c.action, unity, 'Stop', c.STUDIO)
            time.sleep(.18)
            release.set()
            seek.result(timeout=4)
            stop.result(timeout=4)
    observed = renderer.actions[start:]
    require('Seek' not in observed and observed.count('Stop') == 1, 'owner Stop failed to supersede seek')
    print('PASS active controller can cancel its own seek', flush=True)


def changed(unity, renderer, source):
    c.select(unity, c.path(source, 115))
    c.action(unity, 'Play', c.STUDIO, Speed='1')
    link = renderer.current
    original = source.wav[c.name(115)]
    try:
        source.wav[c.name(115)] = c.wave(c.marks(16, 2 * c.RATE + 97), 16)
        c.exchange(link, expected=c.DENIED)
    finally:
        source.wav[c.name(115)] = original
    c.compare(c.exchange(link)[1], original, 'same layout recovery')
    print('PASS reject a WAV layout change after preflight', flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('binary', type=Path)
    parser.add_argument('rust', type=Path)
    args = parser.parse_args()
    binary, rust = args.binary.resolve(), args.rust.resolve()
    with ExitStack() as stack:
        scratch = stack.enter_context(TemporaryDirectory())
        stack.callback(os.chdir, Path.cwd())
        os.chdir(scratch)
        c.profiles(rust)
        renderer = stack.enter_context(c.listener())
        source = stack.enter_context(c.listener({}))
        raw = c.marks(24, 2 * c.RATE + 97)
        source.wav[c.name(115)] = c.wave(raw, 24)
        subprocess.run([os.environ.get('FFMPEG', 'ffmpeg'), '-nostdin', '-v', 'error',
                        '-f', 's24le', '-ar', str(c.RATE), '-ac', '2', '-i', '-', 'A.flac'],
                       input=raw, check=True, timeout=10)
        renderer.sources['A'] = Path('A.flac').read_bytes()
        unity = stack.enter_context(c.launch(binary, renderer, source, 'unity'))
        fir = stack.enter_context(c.launch(binary, renderer, source, 'fir'))
        failures = []
        for run, params in [(replace, (unity, fir)), (stale_stop, (unity,)), (owner_stop, (unity,)), (changed, (unity,))]:
            try:
                run(*params, renderer, source)
            except (AssertionError, OSError) as error:
                failures.append(run.__name__)
                print('FAIL', run.__name__, str(error), flush=True)
        require(not failures, f'failed gates {failures}')


if __name__ == '__main__':
    main()
