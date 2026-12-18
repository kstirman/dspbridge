"""Generate unity profiles for the tested CamillaDSP 2.x interface."""
from pathlib import Path

for rate in (44100, 48000, 88200, 96000, 176400, 192000):
    with Path(f"unity-{rate}.yml").open("x") as out:
        out.write(f"""devices:
  samplerate: {rate}
  chunksize: 8192
  enable_rate_adjust: false
  capture: {{type: Stdin, channels: 2, format: FLOAT64LE}}
  playback: {{type: Stdout, channels: 2, format: S24LE3}}
mixers:
  unity:
    channels: {{in: 2, out: 2}}
    mapping:
      - {{dest: 0, sources: [{{channel: 0, gain: 0.0, inverted: false}}]}}
      - {{dest: 1, sources: [{{channel: 1, gain: 0.0, inverted: false}}]}}
pipeline:
  - {{type: Mixer, name: unity}}
""")
