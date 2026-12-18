"""Generate a level-matched pair for stereo, causal, zero-delay IRs."""
import array
import json
import math
import subprocess as sp
import sys
from pathlib import Path

RATES = (44100, 48000, 88200, 96000)


def profiles(rate, channels, trim=-4.0, reference=-5.0):
    if len(channels) != 2 or rate not in RATES:
        raise ValueError("Expected stereo at a supported rate")
    for channel in channels:
        if (len(channel) != 65536 or not all(map(math.isfinite, channel))
                or abs(channel[0]) != max(map(abs, channel)) or not channel[0]
                or sum(map(abs, channel)) * 10 ** (trim / 20) >= .99):
            raise ValueError("Check tap count, latency and peak bound")
    for mode, gain in (("flat", reference), ("fir", trim)):
        yaml = Path(f"unity-{rate}.yml").read_text().replace("gain: 0.0", f"gain: {gain}")
        if mode == "fir":
            definitions = "filters:\n"
            for i, channel in enumerate(channels):
                name = f"ch{i}-{rate}.raw"
                with open(name, "xb") as out:
                    channel.tofile(out)
                definitions += (f"  ch{i}: {{type: Conv, parameters: {{type: Raw, "
                                f'filename: "{name}", format: FLOAT64LE}}}}\n')
                yaml += f"  - {{type: Filter, channel: {i}, names: [ch{i}]}}\n"
            yaml += definitions
        with open(f"{mode}-{rate}.yml", "x") as out:
            out.write(yaml)


if __name__ == "__main__":
    if sys.byteorder != "little" or len(sys.argv) != 5:
        raise SystemExit("Supply four stereo FIR WAVs in ascending rate order on little-endian Linux")
    for rate, name in zip(RATES, sys.argv[1:]):
        meta = json.loads(sp.check_output(["ffprobe", "-v", "error", "-select_streams",
                          "a:0", "-show_streams", "-of", "json", name]))["streams"][0]
        if meta["channels"] != 2 or int(meta["sample_rate"]) != rate:
            raise ValueError("Channel count or rate mismatch")
        taps = array.array("d", sp.check_output(["ffmpeg", "-v", "error", "-i", name,
                                                "-map", "0:a:0", "-f", "f64le", "-"]))
        profiles(rate, [taps[::2], taps[1::2]])
