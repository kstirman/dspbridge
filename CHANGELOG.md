# DSPBridge changes

## 2026-12-24

Add the [Mac preview](MACOS.md) with a universal SwiftUI setup app, opt-in per-user launchd jobs and the same embedded Rust engine. Synthetic tests cover endpoint identity, managed FLAC and WAV playback, filter import, controller changes and paired discovery on loopback. Intel is build-only. No live Mac player result yet.

Compared to fc0b356, 43 named Linux functions in audio, queue, control, discovery and transport matched in optimized LLVM IR after normalizing metadata, attribute numbers and allocation labels. The same comparison matched 44 named functions for each pooled mixer build (embedded with simd, with and without large-blocks). Used optimized.prepare for pooled builds, Rust 1.101.0, x86_64-unknown-linux-musl, locked embedded release, one codegen unit and dynamic CRT. Management code changed. These static comparisons measure neither CPU nor latency on real hardware.

Add optional [controller switching](rust/README.md#controller-switching) and bounded same-host Studio PCM input. Simulated paired-output tests cover WAV samples, ranges, filter history, stale commands and selection races. The Linux Studio 3.4.4 compatibility update checks the originating systemd service when libupnp omits the app name. Live discovery and playback passed. Queue transitions remain experimental. See the [client guide](README.md#choosing-a-player).

Add [managed embedded playback](CONFIGURATION.md), versioned stereo FIR imports, offline validation, status and reversible activation in the Rust executable. The environment launch remains available. Bank validation regenerates and compares coefficients at startup in exchange for detecting drift before discovery. No new resident process. Synthetic CLI tests cover import, channel order, malformed input, integrity and rollback. No new audio performance claim.

## 2026-12-23

Add [optional confirmed transport](rust/README.md#confirmed-transport) and host-only lookup of accepted local FLAC links for displays. Preserve current-track FIR history across preload replacement, serialize mutations and isolate media workers. The lock uses Rust 1.89 or later. This trades additional renderer checks at command boundaries and bounded waits for stronger queue consistency. Defaults remain unchanged.

On one Linux x86-64 server the optimized embedded build passed 18 synthetic selection checks, five concurrency checks and four local identity and PCM checks in each of two buffering modes. Stop returned in under 3 ms with four pending pulls in each loopback run. These are individual observations with a mock renderer. They establish neither device latency nor audible continuity.

With FRAME_SIGNAL=1 and PROFILE=unity, JPLAY requests carry a source hint for Frame (juq- for Qobuz, jul- for local). No new requests, audio processing or default changes.

Published the [implementation history and benchmark results](PERFORMANCE.md). The guide separates matched FIR comparisons from direct FLAC, loopback and receiver tests. It defines a [release comparison protocol](PERFORMANCE.md#comparing-releases) for reporting features, resource changes and correctness against the preceding release. Documentation only. No new binary or default changes.

## 2026-12-21

Added an opt-in [embedded FIR history handoff](rust/README.md#optional-fir-history-handoff) for overlapping HTTP requests. A synthetic stereo 24-bit/96 kHz loopback test compares a 26-second plus 133-frame track followed by two seconds plus 19 frames with one continuous render. Overlap, paused final 4 MiB and explicit retry matched all 16,128,912 PCM bytes. Costs include a larger bounded output queue and possible HTTP 503 on a stalled predecessor. Disabled by default. No hardware playback required.

Optional [local status coordinator](STATUS.md) for duplicate transport and position reads. Disabled by default. No audio engine or routing changes. Test with `python3 -m unittest test_status_coordinator` and the embedded Rust tests.

## Optional native-depth Unity WAV

[Preserve 16-bit sources](rust/README.md#preserving-unity-bit-depth) in embedded Unity with `UNITY_NATIVE_DEPTH=1`. Updates packing, HTTP lengths, range offsets, pacing, prepared seeks and queue metadata. Test synthetic depth changes with `make test-unity`. The default stays at 24 bits for compatibility.

## Optional native-rate Unity comparison

[make test-unity](rust/README.md#native-rate-unity-trial) builds a separate 16,384-frame Unity candidate and runs six synthetic stereo rates through standard, buffered and paced delivery. The extra HTTP buffer trades up to 128 KiB per active response and potential startup delay for write aggregation. Pacing can keep workers occupied longer. Measure both endpoints with matched inputs before adopting either. Existing builds retain their default block size and delivery.

## Optional mixer reuse and targeted SIMD

[make optimized](rust/README.md#optional-pooled-mixer-and-simd) builds a separate embedded renderer with per-mixer stereo buffer reuse and runtime AVX2 normalization. Adds sample, tail, buffer identity and metadata tests. In 30-second synthetic stereo FIR trials at 44.1 and 96 kHz the prototype reduced worker allocation volume with overlapping CPU ranges. The extra pair trades retained memory for fewer temporary allocations. Compare locally before switching. Mac unit tests use the system UUID tool because Linux procfs is unavailable.

## Adaptive playback trial

[Opt-in rolling FLAC buffering and diagnostics](rust/README.md#adaptive-buffering-and-recovery) cover current and queued Qobuz tracks with bounded retries and checked range recovery. Fixed prefetch readers share compressed bytes and FIR priming borrows the preceding history. The standard build remains portable. Use the loopback tests to check output before timing alternative CPU targets.

## Optional next-track read-ahead

[ALBUM_PREFETCH=1](rust/README.md#optional-qobuz-read-ahead) shares up to 32 MiB of compressed next-track data in memory for Qobuz. The default remains 512 KiB. A cached track can start while the origin is unavailable. Partial tracks still require network access.

## Native-rate startup checks and album endurance

`make run` now validates the selected embedded profile set before discovery. This adds startup work and requires complete rate coverage for processed playback. Direct binary launches retain their prior behavior unless explicitly enabled. Use `make check-profiles` for offline validation and [make endurance](rust/README.md#album-endurance-test) for repeatable mixed-rate regression testing.

## Rust as the primary implementation

The repository now builds and runs Rust with embedded CamillaDSP through Make. Existing Cargo feature defaults, DSP profiles and installed services are unchanged. The [original ConvoProxy integration](ORIGINAL.md) stays available for comparisons and rollback.

## Standalone Rust descriptor

Rust now embeds a ConnectionManager v1 fallback for renderers missing that description. Remove CONNECTION_SCPD from launchers. The embedded engine also needs no CAMILLA executable at runtime. The original ConvoProxy service and attribution are unchanged.

## Native FLAC playback

The Rust renderer now uses Symphonia for streaming stereo FLAC. It removes a child process from playback while retaining the CamillaDSP worker and existing FIR history. Unsupported or damaged FLAC can fail without a fallback. The original renderer is unchanged. The [loopback benchmark](rust/README.md#reproducible-decoder-comparison-on-linux) checks output hashes and compares CPU, first-block latency, memory, threads and I/O at three rates. The driver and offline checks still use FFmpeg. Live streaming, long queues and actual hardware require separate validation.

## Optional in-process CamillaDSP

A feature-gated camillalib build can retain a processing worker across tracks and use four HTTP workers. Direct launches without DSP_ENGINE use external CamillaDSP with eight HTTP workers. The [multi-track benchmark](rust/README.md#embedded-camilladsp-and-external-processing) separates worker count, in-process DSP and reuse. It records CPU including startup, peak sampled PSS and threads, and first versus subsequent GET latency. Holding filter state between requests increases idle residence and requires a restart for profile changes. The separate queue test checks sequential PCM and restart isolation. Results from loopback do not establish live transport timing or electrical savings.

## Prepared seeks and reusable audio blocks

The optional embedded worker reuses sample buffers and skips FIR work outside the impulse history during prepared seeks. Set `PREPARE_SEEK=1` with `DSP_ENGINE=embedded` to prepare a matching WAV range before forwarding an integer-second seek. The default remains off. Preparation can hold a control command for up to 1.8 seconds and a fallback may fetch the source again. The bridge still decodes the FLAC from the start and keeps the source sample rate.

In a Linux loopback comparison against `32b6432`, five measured runs after warmup used synthetic 30-second stereo 24-bit FLAC and a 65,536-tap FIR per channel. Median bridge CPU time fell from 162.77 to 120.98 ms at 44.1 kHz and from 349.51 to 244.02 ms at 96 kHz. Packed PCM matched. These measurements cover the bridge process and exclude renderer power and listening quality. See [seek tests and limits](rust/README.md#embedded-audio-blocks-and-prepared-seeks).
