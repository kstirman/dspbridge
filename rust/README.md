# DSPBridge Rust preview

This optional Linux renderer adapts Michael Glad’s ConvoProxy 1072 current and next URI handling and DIDL resource mapping in ohproxy.go. See [the upstream notice](LICENSE-ConvoProxy). Obtain CamillaDSP and any vendor descriptor separately. FFmpeg is used by the test and profile tools only. The existing service is independent.

## Scope

Use a trusted isolated IPv4 /24. The controller interface accepts unauthenticated transport and volume commands from that subnet. It forwards event subscriptions directly to the target, which must be able to reach the subscribing controller. Media GET and HEAD are restricted to the host and renderer. Keep the listening socket off public interfaces. Only one controller or renderer route should drive the physical output at a time.

The target must expose /description.xml with URLBase and the AVTransport, RenderingControl and ConnectionManager service paths used in src/control.rs. Startup checks its UDN. The new renderer advertises its own UUID and uses a bounded in-memory map of 64 stream URLs. It does not store a playlist or restore a queue after restart.

Processing accepts local MinimServer HTTP FLAC under /minimserver/ on the same IPv4 address, port 9790. SOURCE_PORT can override the port. Use stereo 16- or 24-bit sources with valid STREAMINFO lengths and the six rates in profiles.py. Symphonia decodes FLAC blocks in Rust and interleaves them as little-endian float64 for CamillaDSP. The decoder requires consecutive sample timestamps and a known total frame count. Decoding failures can truncate the HTTP response. There is no FFmpeg fallback. CamillaDSP runs at unity gain and emits packed 24-bit samples. Rust frames the WAV to the original sample count. Seek requests reprocess from the start, which can be slow. Unsupported inputs can fail at selection or fetch. DSD and automatic fallback are unsupported.

## Build and verify

Use stable Rust for the build. Tests also need Python 3, FFmpeg and a CamillaDSP 2.0.1 executable. Set CAMILLA to its absolute path. From this directory run

```sh
cargo test --locked --release
cargo build --locked --release
python3 profiles.py
python3 smoke.py
python3 boundary.py
```

The generator creates six new unity files and refuses to overwrite. The loopback smoke test reserves ports 19013 and 19014. It exercises a synthetic source, mock renderer, current and next metadata, HEAD, full GET and suffix seeks. It compares decoded PCM at all six rates. It never selects a physical renderer.

## Optional trial

Set LISTEN to the host LAN IPv4 address and an unused port, RENDERER to the target IPv4 address and HTTP port, RENDERER_UDN to its full UDN, and BRIDGE_UUID to a new stable UUID without the uuid prefix. Optionally set CONNECTION_SCPD to a trusted local ConnectionManager.xml for a target whose SCPD returns 404. Launch target/release/dspbridge-rust from the profile directory as an unprivileged user. Stop that process to roll back. No system installation or automatic startup is required.

For a separate URI passthrough trial, set BYPASS=1 before launch. That forwards original URIs to the target without the local FLAC restriction or any DSP. Leave it unset for processing. Compare identical local sources and equal volume. Verify target format, event delivery and track boundaries on the actual system. Synthetic checks alone cannot establish audible quality or compatibility with a particular player.

## JPLAY, Qobuz and gapless queues

The controller signs into Qobuz and supplies time-limited FLAC links through UPnP. The bridge accepts the delivery hosts listed in src/queue.rs, fetches over HTTPS with certificate verification and does not follow redirects. It retains up to 64 source mappings in memory and sends opaque media links to the renderer. For up to two hours after each submission, SOAP replies to the submitting IPv4 address restore its Qobuz URI so the controller can recognize the current track and queue the next one. Other addresses receive the opaque link. Renderer event notifications go directly to the controller and may still contain opaque links. A peer IP is not authentication. Use a trusted network with a stable, distinct address per controller and no shared proxy, since controller SOAP is cleartext. An expired URL, a new CDN, a local controller relay or a non-FLAC stream may require a fresh selection or a different route. This is separate from Qobuz Connect.

Turn on Gapless separately for each output in JPLAY. Keep full metadata. A SetNextAVTransportURI request starts a bounded 512 KiB range prefetch. When a prior decode finishes before the next same-rate fetch, the FIR worker primes CamillaDSP with the previous 65,536 input frames and discards the corresponding output. A fresh selection resets history. A rate change, a canceled stream or an early overlapping fetch can start with empty history. Actual transitions depend on the player sending the queue and the renderer scheduling it.

## Matched comparisons

Use a fresh profile directory with unity files generated by profiles.py. Run python3 comparison.py with four private stereo impulse WAV paths in order of 44.1, 48, 88.2 and 96 kHz. Supply causal zero-delay 65,536-tap filters. Validate physical channel order independently. The generator rejects filters whose absolute coefficient sum could reach 0.99 full scale after trim. It assumes the filter already has 1 dB of passband attenuation. Check the resulting levels for your own bank.

Start two processes with separate LISTEN ports, BRIDGE_UUID values and BRIDGE_NAME labels. Use PROFILE=flat for a −5 dB reference and PROFILE=fir for −4 dB into the filter. Both require one of the four comparison rates. Leave BYPASS unset. The default unity profile remains available separately at six rates. Select one route at a time. The flat and filtered routes are quieter than unity.

The boundary test uses synthetic impulses and two distinct FLAC sources with non-aligned end frames. TEST_PROFILES=existing uses the generated comparison files instead. It checks range prefetch and compares joined 24-bit samples against one uninterrupted render, allowing one count of rounding. Neither the test nor the build needs a Qobuz account. A live provider stream, controller and renderer require independent validation.

## Optional Frame display hints

Set FRAME_SIGNAL=1 for the fir or flat launch profiles to identify JPLAY submissions by their JPLAY/ user agent. Opaque media IDs gain a short prefix. The first letter j denotes the player, f or n indicates convolution or flat, and q or l indicates Qobuz or local. This discloses the route to the renderer and other observers on the trusted LAN. It adds no title or signed source. The default remains off. See the companion Listening Room Frame SIGNAL.md for limits and configuration.

## Reproducible decoder comparison on Linux

Set CAMILLA to the absolute CamillaDSP executable. Build the earlier renderer at commit 36e927d in a separate checkout and set BEFORE to its absolute executable path. From this checkout's rust directory, after building the candidate, run the following in Bash with loopback ports 19013 and 19014 free. Keep the results outside Git.

```sh
set -euo pipefail
python3 -B -m unittest test_bench
src="$PWD"
work=$(mktemp -d)
cd "$work"
python3 "$src/bench_profiles.py"
python3 "$src/bench.py" --binary "before=$BEFORE" --binary "after=$src/target/release/dspbridge-rust" > runs.jsonl
python3 "$src/bench_report.py" < runs.jsonl > medians.jsonl
```

The driver starts a fresh bridge process per trial with loopback source and target. It uses seeded stereo signals with nonaligned endings, one warmup and five measured runs in alternating order. Use --seconds to change the default 30 seconds of audio. For custom positive repeat counts pass --repeats N and give bench_report.py the same N as its first argument. One --binary is sufficient for a baseline. The optional --encoder path times a separate FFmpeg, float CamillaDSP and wav24 encoder chain without the vendor controller, proxy or network. Treat that row as a component reference only.

Synthetic profiles exercise flat gain, three biquads and stereo FIR at 44.1 and 96 kHz. The 192 kHz case uses unity. For real profiles use a private scratch copy of the same filenames and raw coefficients. EQ uses the flat launch mode with a private EQ configuration. Keep relative coefficient paths in the FIR directory. Review the scratch directory and remove it after saving the reports.

The driver rejects different PCM hashes between builds. The report checks matching inputs, YAML, binary consistency and repetition counts. CPU includes process startup through reaped descendants. First-block and wall times cover the HTTP GET through 4096 PCM bytes and the full response respectively. PSS, threads and processes are sampled about every 12 ms. Read/write calls come from Linux process I/O after worker exit. Short peaks can be missed. Exclude the fixture server and client. This measures burst processing with a fresh process per track. It cannot establish real-time latency, whole-host power or audible continuity.
