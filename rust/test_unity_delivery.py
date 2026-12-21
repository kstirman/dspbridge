"""Exercise the isolated Unity executable over loopback with synthetic FLAC."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main():
    src = Path(__file__).resolve().parent
    build = src / "target/unity"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        release = root / "target/release"
        release.mkdir(parents=True)
        shutil.copy2(build / "dspbridge-rust", release)
        for profile in build.glob("unity-*.yml"):
            shutil.copyfile(profile, root / profile.name)
        for depth, mode in [("0", "standard"), ("1", "standard"),
                            ("1", "buffered"), ("1", "burst")]:
            print("Checking", mode, "native depth", depth, flush=True)
            env = dict(os.environ, PROFILE="unity", DSP_ENGINE="embedded",
                       CAMILLA="/nonexistent", CHECK_PROFILES="1",
                       PREPARE_SEEK="1", UNITY_NATIVE_DEPTH=depth, DELIVERY_MODE=mode)
            subprocess.run([sys.executable, "-B", str(src / "smoke.py")],
                           cwd=root, env=env, check=True, timeout=90)


if __name__ == "__main__":
    main()
