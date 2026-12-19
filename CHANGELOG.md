# Experimental renderer changes

## Native FLAC playback

The opt-in Rust renderer now uses Symphonia for streaming stereo FLAC. It removes a child process from playback while retaining the CamillaDSP worker and existing FIR history. Unsupported or damaged FLAC can fail without a fallback. The original renderer is unchanged. The [loopback benchmark](rust/README.md#reproducible-decoder-comparison-on-linux) checks output hashes and compares CPU, first-block latency, memory, threads and I/O at three rates. The driver and offline checks still use FFmpeg. Live streaming, long queues and actual hardware require separate validation.

## Optional in-process CamillaDSP

A feature-gated camillalib build can retain a processing worker across tracks and use four HTTP workers. External CamillaDSP with eight HTTP workers remains the default. The [multi-track benchmark](rust/README.md#optional-embedded-camilladsp-trial) separates worker count, in-process DSP and reuse. It records CPU including startup, peak sampled PSS and threads, and first versus subsequent GET latency. Holding filter state between requests increases idle residence and requires a restart for profile changes. The separate queue test checks sequential PCM and restart isolation. Results from loopback do not establish live transport timing or electrical savings.
