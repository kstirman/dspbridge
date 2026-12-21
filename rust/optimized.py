"""Build a separate optimized executable using only the locked CamillaDSP revision."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent
REV = 'aa33441c8e8e88891248b0b2b5ad7c76e6c7cf85'
URL = 'https://github.com/HEnquist/camilladsp.git'
SOURCE = f'git+{URL}?rev={REV}#{REV}'


def replace(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise ValueError(f'Unexpected source layout in {path.name}')
    path.write_text(text.replace(old, new))


def prepare(work, upstream):
    shutil.copytree(ROOT / 'src', work / 'src')
    for name in ('Cargo.toml', 'Cargo.lock'):
        shutil.copyfile(ROOT / name, work / name)
    cam = work / 'camilla'
    shutil.copytree(upstream, cam, ignore=shutil.ignore_patterns('.git', 'target'))
    mixer = cam / 'src/mixer.rs'
    replace(mixer, 'pub struct Mixer {', 'pub struct Mixer {\n    spare: Vec<Vec<PrcFmt>>,')
    replace(mixer, 'Mixer {\n            name,', 'Mixer {\n            spare: Vec::new(),\n            name,')
    with mixer.open('a') as out:
        out.write('\n' + (ROOT / 'pooled.rs').read_text())
    replace(cam / 'src/filters.rs', 'mix.process_chunk(&chunk)', 'mix.process_reusing(chunk)')
    replace(work / 'Cargo.toml', f'git = "{URL}"\nrev = "{REV}"', 'path = "camilla"')
    replace(work / 'Cargo.lock', f'source = "{SOURCE}"\n', '')
    shutil.copyfile(ROOT / 'pool_tests.rs', work / 'src/pool_tests.rs')
    with (work / 'src/main.rs').open('a') as out:
        out.write('\n#[cfg(test)]\nmod pool_tests;\n')


def main():
    cargo = os.environ.get('CARGO', 'cargo')
    args = [cargo, 'metadata', '--locked', '--features', 'embedded', '--format-version=1']
    data = json.loads(subprocess.check_output(args, cwd=ROOT))
    package, = [p for p in data['packages'] if p['name'] == 'camilladsp' and p['source'] == SOURCE]
    target = ROOT / 'target' / 'optimized'
    target.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target) as tmp:
        work = Path(tmp)
        prepare(work, Path(package['manifest_path']).parent)
        for action in ('test', 'build'):
            subprocess.run([cargo, action, '--offline', '--locked', '--release',
                            '--features', 'embedded,simd', '--target-dir', str(work / 'build')],
                           cwd=work, check=True)
        name = 'dspbridge-rust'
        os.replace(work / 'build/release' / name, target / name)
        print(target / name)


if __name__ == '__main__':
    main()
