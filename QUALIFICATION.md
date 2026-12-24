# DSPBridge qualification suite

[Project](README.md) · [Performance history](PERFORMANCE.md) · [Build guide](rust/README.md)

## First run

Use a little-endian Linux development machine with Python 3.11+, Rust, the embedded build dependencies, FFmpeg and a local CamillaDSP 2.0.1 reference executable. Allow the build to fetch its locked dependencies. Use an unprivileged account, normal Python assertions and free loopback ports 19013 and 19014. Run one suite at a time.

```sh
export CAMILLA=/absolute/path/to/camilladsp
make qualify
make qualify MODE=standard
make qualify MODE=qualification PREVIOUS=/absolute/path/to/previous-embedded-bridge
make qualify MODE=endurance HOURS=8
```

The runner starts disposable instances on loopback. It sends no commands to your player or physical renderer. It builds the standard embedded release in the normal Cargo target directory. Keep installed executables and any comparison build separate. Run the script directly to choose two already built, compatible 8,192-frame executables.

```sh
python3 -B rust/qualify.py qualification --candidate "$CANDIDATE" \
  --previous "$PREVIOUS" --output "$PRIVATE_OUTPUT" --limit 15
```

Loopback shares CPU and memory with other applications. Use a quiet host for comparable resource figures. Use a fresh results directory for every run. The Make target defaults to a timestamped, ignored folder under `qualification-results/`. Set `RESULTS` to override it. Set `TMPDIR` to a private, writable scratch filesystem with ample free space. Normal completion and handled timeouts remove the scratch directory. A hard kill may leave files there.

## What runs

| Mode | Seconds per selection | Measured passes | Checks |
|---|---:|---:|---|
| quick | 2 | 1 | Formats, ranges, joins and cold performance |
| standard | 6 | 3 | Quick checks, seeks, cancellation, continuous FIR, overlap, source interruptions, repeated selections and mixed rates |
| qualification | 30 | 5 | Standard checks, controller and ownership mocks, ten mixed-rate cycles |
| endurance | 6 | 3 | Standard checks and controller mocks, followed by one persistent timed mixed-rate process |

All modes exclude one warmup and alternate execution order. The short run is a smoke check. Longer modes compare cold processes and four fresh selections per process. Performance uses ten cases covering flat gain, three biquads per channel and stereo FIR at 16/44.1, 24/44.1 and 24/96 plus Unity at 24/192. The separate six-rate checks cover 48, 88.2 and 176.4 kHz as well. A 192 kHz Unity result says nothing about high-rate FIR support.

The continuous regression compares 100 joins against a single uninterrupted reference. The boundary test permits at most one unit in the last place in packed 24-bit output. The benchmark requires identical decoded bytes across compared Rust routes. The timed album phase sleeps for each verified track's playing time after download, with one child retained throughout. It records RSS, file descriptors and threads in `albums.log`. It finishes the last album and a complete rate-change cycle even if the requested time expires. HOURS accepts 1–24. Network transfers still run at loopback speed. This tests process lifetime and state turnover, not DAC timing.

## Controls and interpretation

By default the control runs the **same Rust executable with an external CamillaDSP child**. With PREVIOUS, both executables use embedded processing. The candidate is always embedded. The runner clears inherited routing, profile and proxy overrides. The tests set their own options. This suite does not replicate a deployed service configuration.

Optional `ENCODER=/absolute/path/to/encoder` on the Make target, or `--encoder` on the script, also runs the original FFmpeg → float CamillaDSP → wav24 encoder chain for cold FIR cases. Supply your own compatible executable. Its results have a separate table. A valid length and header do not establish matching PCM. This control excludes the original UPnP service, so use the hardware protocol for a complete ConvoStreamer comparison.

Open `report.md` for medians and review flags. `summary.json` includes per-stage status, workload measurements, CPU ranges, kernel, architecture and executable and synthetic coefficient hashes. The JSON lines retain warmups, source and output hashes, time to the first 4 KiB of PCM, wall time, CPU including reaped children, sampled PSS, process and thread counts, Linux I/O calls, context switches and page faults. Sampling can miss short peaks. The I/O counters exclude reaped children. GET time is distinct from audible start.

- **PASS** (0) means all selected checks completed without a review flag.
- **REVIEW** (2 from the Python runner) indicates a median CPU, first-read, warm-read or peak PSS increase above the threshold. The default 15% is a screening heuristic. Repeat measurements and inspect the spread. A zero denominator has no relative change.
- **FAIL** marks a failed stage. Inspect its private log and error file. A missing comparison arm, inconsistent output, wrong build or incomplete run invalidates the result. A handled interruption records **INTERRUPTED**. An interrupted or missing summary cannot certify a release. Make treats nonzero statuses as errors.

## Audio and publication

The public suite needs no music files, account, streaming URL or downloaded impulse response. Existing test tools generate seeded numeric test signals, quiet tones with controlled low-bit variation, silence, boundary markers and synthetic 65,536-tap stereo filters in scratch storage. Keep these signals on loopback. They exercise numerical and transport behavior without relying on musical content.

For supervised listening, use material you have permission to play through the normal controller. Keep recordings, album art, private filters, credentials, signed links, device details, histories and raw logs out of Git. Do not capture streams as fixtures. For shared reports, export reviewed aggregate figures and build identifiers only. A short excerpt is not a publication license. A recording and its underlying composition can have separate rights. See the [US Copyright Office guide](https://www.copyright.gov/circs/circ56a.pdf).

## Supervised five-path hardware checks

`rust/qualify_host.py` is an optional read-only Linux sampler. It never changes services or selects music. Use `python3 rust/qualify_host.py --plan 6` for three mirrored pairs of route orders. Keep the same source, controller, network settings, window and sample rate within each comparison. Compare direct playback with both bypass paths. Compare the two corrected paths with identical filters, gain, rate and output depth. Keep bypass, correction, real music and silence results separate.

On each host choose the relevant cgroup v2 service directory, network interface and the same future Unix second on synchronized clocks. For direct playback omit the server group. Supply interfaces in a consistent order, LAN first and the target link second on the renderer. Output files are exclusive and private.

```sh
python3 rust/qualify_host.py --role server --route rust-on --start "$START" \
  --group "$BRIDGE_CGROUP" --interface "$LAN" --seconds 100 --output "$SERVER_RESULT"
python3 rust/qualify_host.py --role renderer --route rust-on --start "$START" \
  --group "$RENDERER_CGROUP" --interface "$LAN" --interface "$TARGET_LINK" \
  --seconds 100 --output "$RENDERER_RESULT"
```

The last JSON line summarizes CPU as a percentage of one core, peak sampled service memory and tasks, network bytes, packets, errors, drops and available device interrupt counts. Earlier lines support separating startup, steady playback, joins and drain. Interfaces include unrelated traffic. Missing counters are null. Inspect partial samples, process turnover and any counter reset before comparing. Service memory covers direct members of the chosen cgroup. Interface counters cannot measure downstream device CPU or verify sound.

For release acceptance, check natural joins and seeks in the real controller, same-rate and mixed-rate transitions, cancellation, recovery, display timing and complete track endings. Record failures and retries separately. Mark unmeasured items such as power, CPU cache events, per-block execution tails and audible continuity explicitly. Keep hardware evidence independent of the automated verdict.
