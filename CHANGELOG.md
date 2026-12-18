# Experimental renderer changes

## Native FLAC playback

The opt-in Rust renderer now uses Symphonia for streaming stereo FLAC. It removes a child process from playback while retaining the CamillaDSP worker and existing FIR history. Unsupported or damaged FLAC can fail without a fallback. The original renderer is unchanged. The [loopback benchmark](rust/README.md#reproducible-decoder-comparison-on-linux) checks output hashes and compares CPU, first-block latency, memory, threads and I/O at three rates. The driver and offline checks still use FFmpeg. Live streaming, long queues and actual hardware require separate validation.
