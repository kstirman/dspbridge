# DSPBridge Rust implementation

[Quick start](../README.md#installation) · [Original ConvoProxy integration](../ORIGINAL.md)

This renderer for Linux and [macOS preview](../MACOS.md) adapts Michael Glad’s [ConvoProxy](https://convoproxy.net/) 1072 current and next URI handling and DIDL resource mapping in ohproxy.go. See [the upstream notice](LICENSE-ConvoProxy). Rust needs no ConvoProxy installation or service. Obtain CamillaDSP separately for external processing and reference tests. FFmpeg is used by the test and profile tools only. The existing service is independent.

## Optional pooled mixer and SIMD

Run `make optimized` from the repository root with Python 3.10+ and the usual embedded build dependencies. This tests and builds `rust/target/optimized/dspbridge-rust` separately. To try it, use that executable with `DSP_ENGINE=embedded` and your existing profile settings. Restore the standard executable under `rust/target/release` to undo. The ordinary build and service template remain unchanged.

The builder uses Cargo metadata to locate the locked CamillaDSP revision. It applies the stereo mixer change in a disposable copy, preserving the cached source and the repository lockfile. Each eligible mixer keeps a spare pair of channel buffers (128 KiB at 8,192 frames). It clears them on each use and preserves source order and gain calculations. Other layouts use the original mixer. The modified CamillaDSP source remains subject to its upstream GPL license. Review the upstream license and retain corresponding source when distributing builds.

The S32 normalization loop uses runtime AVX2 detection on x86-64. Other CPUs take the portable path. For SIMD alone, build with `cargo build --locked --release --features embedded,simd` in the rust directory. Audio rates, filters, buffering policy and output format are unchanged.

For a comparison, run `bench_profiles.py` in an empty scratch directory and use `bench.py` with absolute executable paths and `--binary before=... --binary optimized=... --engine before=embedded --engine optimized=embedded --seconds 30 --repeats 5`. Compare PCM hashes and CPU ranges before choosing a build. Repeat after CPU, compiler or dependency changes. Reduced allocation activity alone does not demonstrate lower CPU time or prevent source interruptions.

## Scope

Use a trusted isolated IPv4 /24. The controller interface accepts unauthenticated transport and volume commands from that subnet. It forwards event subscriptions directly to the target, which must be able to reach the subscribing controller. Media GET and HEAD are restricted to the host and renderer. Keep the listening socket off public interfaces. Only one controller or renderer route should drive the physical output at a time.

The target must expose /description.xml with URLBase and the AVTransport, RenderingControl and ConnectionManager service paths used in src/control.rs. Startup checks its UDN. The Rust renderer advertises its own UUID and uses a bounded in-memory map of 64 stream URLs. It does not store a playlist or restore a queue after restart.

Processing accepts local MinimServer HTTP FLAC under /minimserver/ on the same IPv4 address, port 9790. SOURCE_PORT can override the port. Use stereo 16- or 24-bit sources with valid STREAMINFO lengths and the six rates in profiles.py. Symphonia decodes FLAC blocks in Rust. The external path interleaves them as little-endian float64 for CamillaDSP. The decoder requires consecutive sample timestamps and a known total frame count. Decoding failures can truncate the HTTP response. There is no FFmpeg fallback. CamillaDSP runs at unity gain and emits packed 24-bit samples. Rust frames the WAV to the original sample count. Seek requests reprocess from the start, which can be slow. Unsupported inputs can fail at selection or fetch. DSD and automatic fallback are unsupported.

## Controller switching

See the [player table](../README.md#choosing-a-player) and [managed Studio setup](../CONFIGURATION.md#optional-studio-input). For environment launches set `DSP_ENGINE=embedded`, `CONFIRM_TRANSPORT=1`, the same absolute `TRANSPORT_LOCK` and the same comma-separated `AUDIRVANA_PORT` audio ports on both processes. Unset the port variable on both to restore single-controller operation.

With the guard enabled, a controller is identified by IPv4 address and the first User-Agent product, ignoring version. This coordinates trusted apps. It cannot authenticate a sender or distinguish apps sharing the same identity. The accepted SetAVTransportURI claims control, including a write reconciled by an exact renderer URI after a lost reply. The shared lock holds a random output token. The caller stays in memory. Reads remain available. Protected source addresses are returned only to a matching caller within the existing time limit. Stop retains ownership for resume. A restart requires a fresh selection. The bridge cannot infer intent from a valid unsolicited new track or arbitrate direct renderer writes.

GetProtocolInfo lists FLAC for network controllers, WAV for recognized local Studio and both for other local discovery requests. Renderer event subscriptions still go directly to the renderer and may reflect its own capabilities. The Studio input recognizes an Audirvana, AudirvanaStudio or Audirvāna product token. For the generic Linux UPnP/libupnp signature it checks the originating TCP socket against the sibling Studio user service with [these requirements](../CONFIGURATION.md#optional-studio-input). This adds a local socket inspection on writes, protocol discovery and media or position queries from this client. The bridge requires an exact HTTP resource on the bridge IPv4 address, at a configured port under `/audirvana/audio_f_<digits>.wav`. It requires a single DIDL item with title, one matching WAV resource and a positive duration close to the frame count. Standalone discovery and incomplete track probes cannot claim playback. A complete probe indistinguishable from a track remains a limitation.

When diagnostics are enabled, fixed `studio_*` events distinguish unrecognized callers, unsupported origins, invalid metadata, WAV failures, duration mismatches and successful header checks. No caller or media address is logged.

The bridge makes a bounded header request before changing selection, then reopens the resource and checks the layout for each playback read. The server must provide a finite Content-Length and accept either a prefix range or a full read. Header checks can delay selection by up to the 1.2 second request timeout. Studio data bypass FLAC prefetch. A later server error, changed payload or truncated body can still interrupt playback.

Supported input is stereo little-endian integer RIFF/WAVE with a final data chunk, at 44.1, 48, 88.2, 96, 176.4 or 192 kHz. FIR and Flat stop at 96 kHz. Integer 16, 24 and 32 bits are accepted, including extensible 16 or 24 valid bits left-aligned in 32. Output is 24-bit except that native Unity can keep 16 bits. Float, RF64, indefinite streams and DSD are unsupported. The decoder rejects the tested alternating DoP markers. Use PCM at the source.

With `FRAME_SIGNAL=1`, Studio links carry `aux-`, `afx-` or `anx-` for Unity, FIR or Flat. The provider remains unknown. The same-host local lookup returns only the canonical service origin and `/audirvana/`. It does not return the track address. See [Frame integration](https://github.com/kstirman/listening-room-frame/blob/main/SIGNAL.md#audirvāna-through-dspbridge).

From the repository root, test with Python 3, FFmpeg and the embedded binary on Linux. Both scripts use temporary synthetic PCM data, loopback listeners and a simulated renderer.

```sh
make build test-settings
python3 -B rust/controller_check.py rust/target/release/dspbridge-rust rust
python3 -B rust/controller_overlap.py rust/target/release/dspbridge-rust rust
```

## Build and verify

For the embedded build, follow the [root instructions](../README.md#installation). The following commands exercise the external engine. Use stable Rust for the build. Tests also need Python 3, FFmpeg and a CamillaDSP 2.0.1 executable. Set CAMILLA to its absolute path. From this directory run

```sh
cargo test --locked --release
cargo build --locked --release
python3 profiles.py
python3 smoke.py
python3 boundary.py
```

The generator creates six new unity files and refuses to overwrite. The loopback smoke test reserves ports 19013 and 19014. It exercises a synthetic source, mock renderer, current and next metadata, HEAD, full GET and suffix seeks. It compares decoded PCM at all six rates. It never selects a physical renderer.

## Run the renderer

Set LISTEN to the host LAN IPv4 address and an unused port, RENDERER to the target IPv4 address and HTTP port, RENDERER_UDN to its full UDN, and BRIDGE_UUID to a new stable UUID without the uuid prefix. Remove the obsolete CONNECTION_SCPD setting. Only a 404 for /ConnectionManager/scpd.xml selects the built-in ConnectionManager v1 description. It assumes the target implements GetProtocolInfo, GetCurrentConnectionIDs and GetCurrentConnectionInfo. Control requests still go to the target. Launch target/release/dspbridge-rust from the profile directory as an unprivileged user. Stop that process to roll back. No system installation or automatic startup is required.

For a separate URI passthrough trial, set BYPASS=1 before launch. That forwards original URIs to the target without the local FLAC restriction or any DSP. Leave it unset for processing. Compare identical local sources and equal volume. Verify target format, event delivery and track boundaries on the actual system. Synthetic checks alone cannot establish audible quality or compatibility with a particular player.

## Profile checks

The root `make run` enables `CHECK_PROFILES=1` for embedded playback. Direct launches can opt in with the same variable. URI bypass skips startup validation. To check files without starting a server, run the embedded binary with `--check-profiles` from the profile directory. It builds and drops each processing pipeline using the playback constructor. Unity requires all six profiles. Flat and FIR require 44.1, 48, 88.2 and 96 kHz. Checks cover the selected set only and cannot establish channel assignment, filter suitability or acoustic safety. Keep files unchanged until the process exits.

## Album endurance test

On little-endian Linux, set `CAMILLA` to an absolute CamillaDSP 2.0.1 executable path for the independent reference. Install FFmpeg and use Python 3.10 or later. From the repository root run `make endurance` or `make endurance CYCLES=250`. This uses temporary synthetic profiles, a loopback source and a mock renderer on ports 19013 and 19014. Run separately from other tests using those ports.

Each cycle plays 12 pairs of short stereo FLAC fixtures through one embedded FIR worker process. Each pair joins a 16-bit and a 24-bit track at one rate. The next pair changes rate. A final pair closes the cycle so every directed rate change is exercised. The default 10 cycles render 242 tracks. The test checks WAV format and exact PCM against a continuous reference per pair, rotates 96 URLs through the mapping table and checks recovery after a malformed source. It also tests three broken profile sets in scratch space.

Read the periodic RSS, file descriptor and thread samples as diagnostics. They are snapshots, not peak values or proof of leak freedom. The accelerated run checks the bridge output. It cannot measure real-time delivery, provider reliability, hardware switching or audible gaps.

## Confirmed transport

Set `CONFIRM_TRANSPORT=1` for processed playback on Linux. Leave it unset to use the original queue behavior. This option requires a renderer that reports its actual track URI in GetPositionInfo or CurrentURI in GetMediaInfo. Start with a fresh selection. If multiple bridge processes feed one renderer, set `TRANSPORT_LOCK` to the same absolute file in a private, writable runtime directory for those processes. Use a separate file per renderer. The lock coordinates transport writes among participating processes. Use one controller and one route at a time. Direct control and other applications can still change the renderer independently.

An early HTTP pull may prepare a track without promoting it to current. Before queuing a successor or seeking, the bridge checks the renderer directly. A new selection commits on successful transport status. After a transport error it checks for the exact submitted link without replaying the command. The controller can still receive an error. A rejected change preserves the previous selection. The current track retains its own FIR predecessor for repeated range reads. Stop cancels queued work and clears filter history. An explicit current selection always gets a fresh link. Repeated Next for the same controller and source reuses the pending link. Immediately after promotion with no other successor, it reuses the current link to respect renderer duplicate suppression. Use an explicit current selection for deliberate replay in that case.

There is no background polling. Control and media use separate bounded worker pools. A new media request may wait up to two seconds for a selection to commit. URI setters have a 1.2-second reply deadline. A shared lock can wait three seconds. A busy listener or missing FIR history can return 503. Unknown positions and unconfirmed links fail closed. A renderer can still change state during a write or lose an accepted command internally. These checks cannot guarantee gapless output.

With both `FRAME_SIGNAL=1` and confirmed transport enabled, a display on the same server can request `GET /local-source/<wav-basename>` for the exact opaque link it observed on the renderer. The peer must match the listener's own IPv4 address. Only an accepted current or queued local MinimServer FLAC can resolve. Responses omit query parameters and disable caching. Remote media and unknown links return 404. There is no listing or upstream fetch. Treat local paths as private. Keep the listener on a trusted network, allow only trusted local processes and never expose the endpoint through a forwarding proxy.

### Offline transport checks

Build with `make optimized`. On little-endian Linux with FFmpeg and Python 3.10 or later, run from the repository root.

```sh
for mode in 0 adaptive; do
  for test in replacement concurrent identity; do
    ALBUM_PREFETCH=$mode python3 -B rust/${test}_check.py rust/target/optimized/dspbridge-rust rust
  done
done
```

The loopback renderer uses synthetic sample markers, early pulls, replacement and promotion, canceled ranges, repeated links, lost or rejected writes and deliberately stalled requests. The FIR oracle compares separate tracks with joined input rendered through the same engine. Identity tests check native 16/24-bit Unity WAV payloads, ranges, local lookup and remote exclusion. No physical playback occurs.

## JPLAY, Qobuz and gapless queues

The controller signs into Qobuz and supplies time-limited FLAC links through UPnP. The bridge accepts the delivery hosts listed in src/queue.rs, fetches over HTTPS with certificate verification and does not follow redirects. It retains up to 64 source mappings in memory and sends opaque media links to the renderer. For up to two hours after each submission, SOAP replies to the submitting IPv4 address (also matching the submitting product when guarded) restore its Qobuz URI so the controller can recognize the current track and queue the next one. Other addresses receive the opaque link. Renderer event notifications go directly to the controller and may still contain opaque links. A peer IP is not authentication. Use a trusted network with a stable, distinct address per controller and no shared proxy, since controller SOAP is cleartext. An expired URL, a new CDN, a local controller relay or a non-FLAC stream may require a fresh selection or a different route. This is separate from Qobuz Connect.

Turn on Gapless separately for each output in JPLAY. Keep full metadata. A SetNextAVTransportURI request starts a bounded 512 KiB range prefetch. When a prior decode finishes before the next same-rate fetch, the FIR worker primes CamillaDSP with the previous 65,536 input frames and discards the corresponding output. A fresh selection resets history. A rate change, a canceled stream or an early overlapping fetch can start with empty history. Actual transitions depend on the player sending the queue and the renderer scheduling it.

### Adaptive buffering and recovery

For a controlled trial set `ALBUM_PREFETCH=adaptive` and `DSP_DIAGNOSTICS=1` before launch. Unset both and restart to return to the default 512 KiB prefetch without tracing. The fixed `ALBUM_PREFETCH=1` mode below remains available. Adaptive mode applies to accepted Qobuz sources and the loopback test listener. Ordinary LAN library sources keep the default policy.

A renderer GET starts a producer if there is no queued window to claim. The controller’s next URI can start another producer in advance. The first GET claims that window, while a queued HEAD can inspect the header without consuming audio. A new selection or Stop releases the queued reference. An active reader can finish independently. Unclaimed windows become ineligible after 120 seconds. Repeat GETs and seeks may open fresh downloads.

The producer estimates two minutes of FLAC from Content-Length and STREAMINFO duration. After a retry or a read stall of at least 500 ms it targets five minutes for the rest of the stream. These are encoded byte estimates relative to decoder consumption. Variable bitrate and downstream buffering affect actual play time. Playback starts as data arrives. A full window pauses downloading until consumption frees space. There is a 64 MiB payload ceiling per window and at most three concurrent windows per process, plus allocator, DSP and network overhead. Excess requests fall back to ordinary fetching. Unknown length uses an 8 MiB target without midstream resume.

After transport errors, short reads or HTTP 408, 500, 502, 503 or 504, the producer can retry three times per stream with 250, 750 and 2000 ms backoff. Reads have a four-second socket timeout. A resume requires the expected 206 byte range and total size, matching strong ETag when supplied initially, and identical overlap of up to 4096 bytes. It fails closed on changed data. Authentication failures and expired links may require fresh selection. Buffering cannot recover an outage lasting longer than available audio and retries.

Run `python3 -B adaptive_test.py` from this directory after the embedded release build. Requires Python 3.10+, FFmpeg and free loopback ports 19013/19014. Includes a 330-second generated source, a stalled transfer, truncated body, changed data, invalid resume offset, complete outage and a cached successor. Run separately from other loopback tests.

### Reading diagnostics

Each optional stderr event begins with `dspbridge`, Unix milliseconds and a numeric tag derived from an internal link. No titles, source URLs, request headers or account identifiers are emitted by this trace. A tag can cover repeated requests. Compare synchronized renderer logs with events for the same time window.

| Events | What to check |
|---|---|
| controller_current, controller_next, renderer_get, renderer_head | When the controller supplied a track and when the renderer requested it. A late next URI limits prefetch. |
| http_response, http_error, connect_failed, origin_slow, origin_break | Origin status or connection failure. A slow read alone does not establish an audible dropout. |
| target_120s, target_300s, buffer_bytes, buffer_at_open, window_full | The value is compressed bytes. window_limit means the adaptive slots were occupied. |
| startup_wait, buffer_empty, retry, resumed, resume_rejected, identity_changed | The value is the byte offset. For retry the last field is the retry number. Other waits use milliseconds. |
| response_ready, pipeline_wait, pipeline_error, pcm_short, pcm_complete | Status at response start, delay producing output and bytes read by the HTTP server. A seek or cancellation can shorten a response. |
| downstream_read_gap, response_write_error, response_end | Check client pacing, backpressure and connection loss against renderer underruns. A completed HTTP response cannot prove audible playback. |

### Optional Qobuz read-ahead

Set `ALBUM_PREFETCH=1` before launch to request up to 32 MiB of the next controller-supplied Qobuz FLAC when SetNextAVTransportURI arrives. This also applies to fixtures on a loopback listener. Normal LAN library playback keeps the 512 KiB policy. Leave the variable unset to restore the default everywhere.

The bridge shares compressed bytes between readers in RAM. A complete cached response can play without another source request. A partial response can start before the download finishes. Once buffered data runs out the reader waits for more bytes, then tries a validated range continuation for an incomplete track. If the initial range is ignored or the header is not available when playback starts, the normal fetch path remains available. A stall or a failed continuation can still interrupt playback.

The queue retains one next item. New reads can use its cache for 120 seconds from selection. Stop, replacement or queue clearing drops the queue reference. Existing readers can retain a buffer until they finish. Budget 32 MiB per active cached track plus normal processing memory. One speculative download can run at a time. An in-flight request may delay another prefetch. This does not predict future tracks, cache a playlist or protect an initial selection. Duration depends on compressed bitrate.

From `rust/`, build the embedded release and run `python3 -B prefetch_test.py` with FFmpeg installed. It uses synthetic stereo FLAC on loopback ports 19013 and 19014, testing offline replay, ranged seeking, Stop, delayed data, a partial range and an origin ignoring ranges. Live provider and controller behavior require separate checks.

## Matched comparisons

Use a fresh profile directory with unity files generated by profiles.py. Run python3 comparison.py with four private stereo impulse WAV paths in order of 44.1, 48, 88.2 and 96 kHz. Supply causal zero-delay 65,536-tap filters. Validate physical channel order independently. The generator rejects filters whose absolute coefficient sum could reach 0.99 full scale after trim. It assumes the filter already has 1 dB of passband attenuation. Check the resulting levels for your own bank.

Start two processes with separate LISTEN ports, BRIDGE_UUID values and BRIDGE_NAME labels. Use PROFILE=flat for a −5 dB reference and PROFILE=fir for −4 dB into the filter. Both require one of the four comparison rates. Leave BYPASS unset. The default unity profile remains available separately at six rates. Select one route at a time. The flat and filtered routes are quieter than unity.

The boundary test uses synthetic impulses and two distinct FLAC sources with non-aligned end frames. TEST_PROFILES=existing uses the generated comparison files instead. It checks range prefetch and compares joined 24-bit samples against one uninterrupted render, allowing one count of rounding. Neither the test nor the build needs a Qobuz account. A live provider stream, controller and renderer require independent validation.

## Optional Frame display hints

Set FRAME_SIGNAL=1 for explicit unity, fir or flat launch profiles to identify JPLAY submissions by their JPLAY/ user agent. Opaque media IDs gain a short prefix. The first letter j denotes the player, u, f or n indicates Unity, convolution or flat, and q or l indicates Qobuz or local. This discloses the route to the renderer and other observers on the trusted LAN. It adds no title or signed source. The default remains off. See the companion Listening Room Frame SIGNAL.md for limits and configuration.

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

## Embedded CamillaDSP and external processing

The root Makefile selects embedded processing. Direct Cargo builds without feature flags use the external executable. The embedded build links [CamillaDSP 2.0.1](https://github.com/HEnquist/camilladsp/tree/aa33441c8e8e88891248b0b2b5ad7c76e6c7cf85) as camillalib with its default features disabled. Review the [upstream GPLv3 license](https://github.com/HEnquist/camilladsp/blob/aa33441c8e8e88891248b0b2b5ad7c76e6c7cf85/LICENSE.txt) before distributing a linked executable. The bridge sources remain MIT. Cargo needs access to the pinned Git revision. The Linux build also needs pkg-config and ALSA development files.

Build with `cargo build --locked --release --features embedded`. Select one mode with DSP_ENGINE when starting that binary.

| Mode | HTTP workers | Processing |
|---|---:|---|
| external (when DSP_ENGINE is unset) | 8 | CamillaDSP child per stream |
| compact | 4 | Same external child, fewer HTTP workers |
| oneshot | 4 | New in-process pipeline and worker per stream |
| embedded | 4 | One retained worker with a reusable pipeline |

The embedded modes run the upstream processing pipeline and PCM conversions in memory. They do not open an audio device or provide CamillaDSP's control server. Use only the generated stereo profiles with 8,192-frame chunks and one 65,536-tap raw filter per FIR channel. Keep the YAML and coefficients fixed for the process lifetime. Restart after any profile change. The retained worker discards the cached engine on rate changes and rebuilds biquads for each selection. A full input history replaces old FIR state on reuse. Only a completed same-rate predecessor can prime a queued track. Overlapping streams can use temporary workers and may have no predecessor history. By default a two-block channel bounds output buffering per stream. The in-process design trades child-process isolation for fewer copies and launches.

For a persistent benchmark, follow the previous scratch-directory instructions with BEFORE pointing to the native decoder release at d24a80b. Build the candidate with the feature enabled and use the following commands from the prepared scratch directory. Keep CAMILLA set for reference renders. Each trial repeats a fresh selection four times in one process and checks identical samples after every reset. The first selection is included in CPU time. Warm latency is the median of subsequent GETs to the first 4 KiB of PCM. The retained worker count tracks distinct named worker threads visible after requests on Linux. Loopback omits discovery and can use fewer threads than a live renderer.

```sh
candidate="$src/target/release/dspbridge-rust"
python3 "$src/bench.py" --seconds 6 --tracks 4 \
  --binary "baseline=$BEFORE" \
  --binary "compact=$candidate" --engine compact=compact \
  --binary "oneshot=$candidate" --engine oneshot=oneshot \
  --binary "embedded=$candidate" --engine embedded=embedded > batch.jsonl
python3 "$src/bench_report.py" < batch.jsonl
```

For the queue regression, run `python3 persistent_test.py` in the Rust build directory with generated comparison profiles and CAMILLA set for the independent continuous render. It tests 100 sequential transitions, fresh selection, rate changes and overlapping requests on loopback. Keep the normal six-rate smoke and boundary tests in the release checks. Set DSP_ENGINE=embedded for the candidate. Restart without DSP_ENGINE to revert to the external path.

## Embedded audio blocks and prepared seeks

With the embedded feature and `DSP_ENGINE=embedded`, the decoder passes borrowed stereo S32 planes to the worker. The worker normalizes directly into planar f64 blocks and gives the resulting audio to CamillaDSP. It reuses returned waveforms and recycles packed S24LE3 buffers over a bounded return channel. The output uses the same rawsample conversion as CamillaDSP. Only the final 65,536 input frames need the portable interleaved FIR history layout. CamillaDSP mixers, the HTTP reader and transport can still allocate or copy data.

Set `PREPARE_SEEK=1` on the embedded worker to try preparing an integer-second UPnP REL_TIME seek while the renderer can still play its previous buffer. Leave it unset to restore immediate command forwarding. This is an opt-in tradeoff for renderers that block their audio thread during a WAV range request.

- One speculative stream per bridge can prepare at a time. Only the submitting controller can trigger preparation for its mapped URI. During next-track overlap the bridge asks the renderer for the playing URI with a 200 ms timeout.
- Preparation can delay the command by up to 1.8 seconds of additional waiting. A prepared stream expires after three seconds. The first matching byte range claims it once. A Stop, replacement selection or newer seek invalidates the pending result. An in-flight read may finish before cancellation takes effect.
- The source is still decoded from its start. Aligned FIR blocks older than the impulse history can skip processing. Biquad state advances through every block. Blocks before the target never need packing. This keeps output aligned to the same FFT boundaries as a full render.
- Unsupported seek formats, busy or failed preparation, timeouts and unmatched ranges use ordinary forwarding or rendering. Slow sources may need a second fetch and can still underrun. Paused seeks may outlive the prepared stream.

Run `python3 seek_test.py` from the same prepared build directory as the persistent regression. It compares the packed 24-bit output with an independent offline CamillaDSP render for Flat and FIR, using 16- and 24-bit stereo FLAC at 44.1, 48, 88.2 and 96 kHz. It verifies the source sample rate is retained, then checks each seek against the full render, one source fetch per prepared seek, partial last blocks, Stop invalidation and early successor downloads. The test uses a loopback renderer. Verify actual seek timing and renderer underrun counters separately.

## Native-rate Unity trial

Run `make test-unity` with the optimized build prerequisites and FFmpeg. This builds a separate pooled mixer and SIMD candidate in `rust/target/unity`, regenerates its six Unity profiles, then checks synthetic full tracks, HEAD and suffix ranges on loopback. Keep custom profiles elsewhere. To repeat only the delivery tests, run `python3 -B rust/test_unity_delivery.py`.

Use the candidate directory as the working directory with the usual private renderer and listener settings and a unique bridge identity. Set `DSP_ENGINE=embedded PROFILE=unity CHECK_PROFILES=1 BYPASS=0`. This pair uses 16,384-frame blocks. Other builds still use 8,192 by default. Unity preserves native rates and defaults to 24-bit WAV. **There is no gain reduction or room correction.** Check level locally before listening.

Compare the same source and same binary with one setting changed at a time.

- Unset `DELIVERY_MODE` or use `standard` for normal HTTP delivery.
- `buffered` puts a 128 KiB buffer around successful audio GET responses. This can delay first data. Writes may split or combine below the application layer.
- `burst` adds a two-second initial byte allowance followed by one second per second on ordinary renders. It counts WAV bytes including the header. Each range restarts the budget. Already prepared seeks skip pacing. A slow consumer may catch up after a stall. This is an experimental sender clock with no renderer feedback or guarantee about packet timing.

Keep the direct renderer available. Compare renderer CPU over full tracks and steady windows separately, incoming traffic, interrupts, outgoing traffic, and errors. Compressed silence can greatly understate the cost of receiving FLAC. Treat synthetic results as transport checks. Stop the trial and return to the previous binary, profiles and environment to roll back.

## Preserving Unity bit depth

Set `UNITY_NATIVE_DEPTH=1` with the generated Unity profiles and `DSP_ENGINE=embedded` or `oneshot`. Revert by unsetting it. A 16-bit stereo FLAC then produces 16-bit WAV with four bytes per frame. This removes one third of the PCM payload compared with expanding to 24 bits. A 24-bit source keeps all six bytes per frame. Other profiles and external processing keep their existing 24-bit output.

The FLAC stream header determines depth for each request. The bridge omits the depth hint during queue submission because it has not yet read that header. The WAV header carries the actual depth. Use only an identity mixer for Unity. The 16-bit packer rejects values that cannot be represented exactly. Verify controller and renderer behavior on mixed-depth album transitions before switching a live system.

Run `make test-unity` to check the opt-in and fallback, including same-rate depth changes, HEAD, ranges and prepared seeks. For receiver comparisons, keep the source and decoded samples identical and vary only the output depth. Record interface bytes and decoder CPU separately. A WAV demuxer's packet size and the bridge's HTTP write size are independent.

## Optional FIR history handoff

For a trial with `PROFILE=fir` and `DSP_ENGINE=embedded`, set `FIR_HANDOFF=1` at launch. Unset it and restart to restore the default. This changes neither the HTTP protocol nor the renderer. Use independent connections for overlapping responses.

The default path can start a queued track with empty filter history if the previous render is still active. With the option enabled, a distinct next URI at the same rate can wait for the previous render to publish its last 65,536 input frames. Publication happens before sending the last output block. The waiting thread releases the queue lock. Source warmup can still proceed. The bridge allows one such waiter for at most two seconds. A competing waiter, superseded request, failed predecessor or timeout can return HTTP 503 with Retry-After set to one second. A client that does not retry may miss a preload. Verify client behavior before adoption.

The output channel now holds up to 4 MiB of packed PCM per embedded FIR stream, rounded down to whole DSP blocks. This allows the producer to finish ahead of a slow reader. It can increase memory and read-ahead throughout a track. The cap excludes working buffers, socket buffers, source caches and filter state. There is no whole-track cache. Stop and fresh selections invalidate pending publications. This handoff depends on a registered predecessor and a controller-supplied next URI. It does not infer continuity for unannounced tracks, a repeated identical URI, a predecessor that has not started, or sample-rate changes.

After `make build`, run `cd rust && python3 -B handoff_test.py` on Linux with FFmpeg and free loopback ports 19013 and 19014. The synthetic test compares concatenated output with an uninterrupted render across a partial block. It exercises an overlapping GET, a paused tail, and timeout followed by explicit retry. `make test-rust` also exercises cancellation, selection changes, duplicate readers, repeated tracks, rate changes and speculative seek state.
