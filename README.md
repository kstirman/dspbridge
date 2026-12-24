# DSPBridge

DSPBridge is a Rust UPnP renderer for Linux. Select it in your player to send stereo FLAC through CamillaDSP to your existing network renderer. The bridge preserves the source sample rate and delivers 24-bit PCM in a WAV stream by default. Unity can preserve 16-bit input depth. Your usual direct output stays available.

**[Design and measured performance](PERFORMANCE.md)** · [Rust guide](rust/README.md) · [Original DSPBridge with ConvoProxy](ORIGINAL.md) · [Changes and benchmarks](CHANGELOG.md)

| Output | Audio path |
|---|---|
| DSPBridge Rust | Local MinimServer or controller-supplied Qobuz FLAC → Symphonia → embedded CamillaDSP → renderer |
| Original DSPBridge | ConvoProxy and ConvoStreamer → renderer |
| Direct | Source → renderer |

The Rust implementation runs without ConvoProxy. It supports queued tracks, seeking and optional stereo FIR correction. DSD and automatic fallback are unsupported. A controller such as JPLAY handles Qobuz sign-in. See [source and queue limits](rust/README.md#jplay-qobuz-and-gapless-queues).

## Why the bridge runs upstream

The original DSPBridge wrapped Michael Glad’s ConvoProxy and ConvoStreamer. We moved FLAC decoding and CamillaDSP into one Rust process to reduce server work while preserving the existing renderer and its native sample rates.

In a matched 100-second JPLAY streaming test with stereo FIR, bridge CPU fell from 7.53% to 0.76% of one core and mean proportional memory from 118.85 to 15.43 MiB. Renderer CPU stayed at 0.36%. Compared with direct FLAC in a separate local test, sending PCM reduced renderer CPU while increasing network traffic.

[Follow the design decisions, measurements and tradeoffs](PERFORMANCE.md) or [compare two releases](PERFORMANCE.md#comparing-releases). The figures describe specific historical builds and workloads.

## Installation

**[New installation and FIR management](CONFIGURATION.md)** · Start with a single TOML file, generated identities and optional user services. One embedded executable manages both outputs. Use the steps below for the environment-based workflow.

Use Linux with current stable Rust (at least 1.89 for file locks) and Cargo, Make, Python 3, pkg-config and ALSA development files. Run these commands from the repository root as an unprivileged user.

```sh
make
make test
make profiles
```

The default build produces `rust/target/release/dspbridge-rust` with embedded CamillaDSP. Tests exercise both implementations without starting a real renderer. Generate the six unity profiles once in a fresh checkout. Skip `make profiles` if they already exist. It refuses to overwrite files.

Run `make check-profiles` to validate the unity set without contacting a renderer. For generated comparison profiles use `PROFILE=fir make check-profiles` or `PROFILE=flat make check-profiles`. See [album endurance testing](rust/README.md#album-endurance-test) for an optional offline check.

## Run

Use a trusted private IPv4 /24. Transport and volume controls are unauthenticated. Keep the listener off public interfaces. The physical renderer must be able to reach the controller for event delivery. Check the [renderer requirements](rust/README.md#scope) first.

Replace each placeholder. Give the bridge a unique, stable UUID and a free port. Copy the physical renderer’s full UDN from its device description.

```sh
export LISTEN='<server IPv4>:<free port>'
export RENDERER='<physical renderer IPv4>:<HTTP port>'
export RENDERER_UDN='uuid:<physical renderer UUID>'
export BRIDGE_UUID='<separate bridge UUID without the uuid prefix>'
export BRIDGE_NAME='DSPBridge Rust'
PROFILE=unity make run
```

Select **DSPBridge Rust** in one controller. Start at low volume with a familiar local track. Check the renderer’s sample rate, seek in both directions and queue two adjacent tracks. In JPLAY enable Gapless separately for each output. Test streamed music separately.

`make run` uses the embedded engine in the foreground. For processed playback it loads and validates every rate in the selected profile before discovery. A missing or incompatible file stops startup. Keep the full profile set available. For a direct binary launch from the profile directory set `DSP_ENGINE=embedded`. With that variable unset the binary expects an external CamillaDSP executable. See [engine options and licensing](rust/README.md#embedded-camilladsp-and-external-processing).

See [confirmed transport](rust/README.md#confirmed-transport) for optional queue replacement protection, shared renderer locking and local display integration.

## Comparison and rollback

1. Keep the [original service](ORIGINAL.md#installation), settings and filters intact. Give each bridge its own name, UUID and ports. Run only one playback route at a time.
2. Compare the same track at matched levels, sample rates and processing settings. The original service starts in bypass. For a processing comparison verify the active filter and trim on both paths. See [matched profiles](rust/README.md#matched-comparisons).
3. To roll back, stop playback, exit the foreground Rust process with Ctrl-C and select the original output or the physical renderer. Start a fresh queue. If the original service needs repair, follow [recovery and removal](ORIGINAL.md#recovery-and-removal).

The Makefile installs no services and changes no startup settings. Existing ConvoProxy users can continue with the [original guide](ORIGINAL.md) and `make test-original`.

## Credits

DSPBridge uses Symphonia and [CamillaDSP](https://github.com/HEnquist/camilladsp). Rust control and metadata handling adapt Michael Glad’s ConvoProxy work. See the [upstream notice](rust/LICENSE-ConvoProxy) and [DSPBridge license](LICENSE).
