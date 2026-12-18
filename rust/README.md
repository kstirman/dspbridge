# DSPBridge Rust preview

This optional Linux renderer adapts Michael Glad’s ConvoProxy 1072 current and next URI handling and DIDL resource mapping in ohproxy.go. See [the upstream notice](LICENSE-ConvoProxy). Obtain FFmpeg, CamillaDSP and any vendor descriptor separately. The existing service is independent.

## Scope

Use a trusted isolated IPv4 /24. The controller interface accepts unauthenticated transport and volume commands from that subnet. It forwards event subscriptions directly to the target, which must be able to reach the subscribing controller. Media GET and HEAD are restricted to the host and renderer. Keep the listening socket off public interfaces. Only one controller or renderer route should drive the physical output at a time.

The target must expose /description.xml with URLBase and the AVTransport, RenderingControl and ConnectionManager service paths used in src/control.rs. Startup checks its UDN. The new renderer advertises its own UUID and uses a bounded in-memory map of 64 stream URLs. It does not store a playlist or restore a queue after restart.

Default processing accepts local MinimServer HTTP FLAC under /minimserver/ on the same IPv4 address, port 9790. SOURCE_PORT can override the port. Use stereo 16- or 24-bit sources with valid STREAMINFO lengths and the six rates in profiles.py. FFmpeg decodes to float64. CamillaDSP runs at unity gain and emits packed 24-bit samples. Rust frames the WAV to the original sample count. Seek requests reprocess from the start, which can be slow. Unsupported inputs can fail at selection or fetch. No cloud streaming, DSD, automatic fallback, gapless guarantee or room filter management in this preview.

## Build and verify

Use a clean checkout with stable Rust, Python 3, FFmpeg and a CamillaDSP 2.0.1 executable. Set CAMILLA to its absolute path. From this directory run

```sh
cargo test --locked --release
cargo build --locked --release
python3 profiles.py
python3 smoke.py
```

The generator creates six new unity files and refuses to overwrite. The loopback smoke test reserves ports 19013 and 19014. It exercises a synthetic source, mock renderer, current and next metadata, HEAD, full GET and suffix seeks. It compares decoded PCM at all six rates. It never selects a physical renderer.

## Optional trial

Set LISTEN to the host LAN IPv4 address and an unused port, RENDERER to the target IPv4 address and HTTP port, RENDERER_UDN to its full UDN, and BRIDGE_UUID to a new stable UUID without the uuid prefix. Optionally set CONNECTION_SCPD to a trusted local ConnectionManager.xml for a target whose SCPD returns 404. Launch target/release/dspbridge-rust from the profile directory as an unprivileged user. Stop that process to roll back. No system installation or automatic startup is required.

For a separate URI passthrough trial, set BYPASS=1 before launch. That forwards original URIs to the target without the local FLAC restriction or any DSP. Leave it unset for processing. Compare identical local sources and equal volume. Verify target format, event delivery and track boundaries on the actual system. Synthetic checks alone cannot establish audible quality or compatibility with a particular player.
