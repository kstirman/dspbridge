# DSPBridge for Mac

**Preview for Apple Silicon and Intel, targeting macOS 13 or later.** The Mac sends a WAV stream to the existing network renderer. With DirettaUPnP, the Diretta Host and Target stay in place. No Mac audio driver, external CamillaDSP installation or Python runtime is needed for playback. Keep your existing direct output available.

## First setup

1. Use a trusted private network with multicast. Keep the Mac, controller and renderer on the same IPv4 /24. UPnP control is unauthenticated. Keep the Mac awake and use a stable address.
2. Unzip and move **DSPBridge.app** to a permanent Applications folder before opening it. This local build is ad hoc signed. It has no Apple Developer ID or notarization, so macOS may block a transferred copy. You can build locally using the instructions below.
3. Enter the DirettaUPnP host's IPv4 address and **HTTP description port** in the Renderer field. Use the address that serves `/description.xml`. The SSDP discovery port and the Diretta Target address are different. Click **Identify**, verify the displayed Mac address and renderer ID, then **Save settings**. Allow local network access if prompted. The app checks the ID again when saving and on each worker start.
4. Start with **Filters Off** and blank Studio ports. Click **Start and enable at login**. Wait a few seconds and click **Check outputs** to verify the advertised device identities. This checks the endpoints only. It cannot verify the sound, active coefficients or a successful login after reboot.
5. In JPLAY select **DSPBridge Filters Off**. Use a direct stereo FLAC track from MinimServer running on that Mac (default port 9790) or a supported controller-supplied Qobuz link. Enable Gapless for each JPLAY output. Verify two consecutive tracks, a seek and a rate change. Other server URLs may be rejected.

## Room correction

Click **Stop and disable login** before changing settings. Prepare [four stereo impulse files](CONFIGURATION.md#2-import-your-own-fir-bank) named `44100.wav`, `48000.wav`, `88200.wav` and `96000.wav`. Each must be a 65,536-frame float32 stereo WAV with the peak at the first sample. Choose gain for your own filters. The displayed −4 dB is an example.

Choose **Import and activate**, select the directory, then start again. The additional **DSPBridge Filters On** output uses the selected bank. Use one output at a time. **Restore previous** swaps back to the prior bank when available. Original files remain untouched.

## Experimental Audirvāna Studio

Run Studio on the same Mac. Enter its actual HTTP audio port or comma-separated ports in **Studio audio ports**, save, then start. The remote-control port is unrelated. Keep Studio's own upsampling and room correction off for the initial test. Choose PCM and try Filters Off first. Check a new track, next track, seek and switching back to JPLAY.

This input expects an Audirvana, AudirvanaStudio or Audirvāna product token, a local `/audirvana/audio_f_<digits>.wav` URL on an allowed port, PCM WAV and matching metadata. A generic client string alone is rejected. The Linux systemd socket check stays on Linux. Mac Studio's actual identifiers, ports, stream format and transition behavior need live verification. Discovery alone cannot establish compatibility. Clear the ports to disable Studio input and the shared controller guard.

With Studio enabled, start a new track to switch controllers. An accepted selection takes ownership. Commands sent directly to the physical renderer bypass DSPBridge.

## Operation and removal

The app installs per-user jobs only when you click **Start and enable at login**. They run while logged in, including after closing the window. launchd retries failed starts with a 30-second throttle. Keep the app at the same path. Before moving, updating or deleting it, click **Stop and disable login**. This unloads the jobs and removes their `io.github.kstirman.dspbridge.{off,on}.plist` files from `~/Library/LaunchAgents`. Return to the direct renderer in your player at any time.

**Show files** opens `~/Library/Application Support/DSPBridge`. Keep this folder private. It contains the configuration, filters, history and shared transport lock. To recover a prior configuration, disable the jobs, preserve a copy of the current folder, restore the desired history file as `dspbridge.toml`, then reopen the app. Keep its associated filter banks. Use **Identify** and save again after an address change.

For foreground troubleshooting with login jobs disabled, use the packaged helper. Adjust the app path if installed elsewhere.

```sh
bin="/Applications/DSPBridge.app/Contents/Helpers/dspbridge"
cfg="$HOME/Library/Application Support/DSPBridge/dspbridge.toml"
"$bin" --config "$cfg" config validate
"$bin" --config "$cfg" run off
```

Stop with Ctrl-C. CLI activation and rollback on macOS require a manual restart. The systemd `--restart` flag is refused before writing changes.

## Build and verify

Install Apple's Command Line Tools, current stable Rust with Cargo, Make and Python 3.11+. Build from this repository on macOS.

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
make mac
```

The last line gives the ZIP path. The adjacent app contains both CPU architectures. For development tests install FFmpeg and substitute the app path below. Only the optional jobs test registers temporary loopback jobs with unique labels outside the login folder.

```sh
bash macos/check.sh "/path/to/DSPBridge.app" --jobs
cd rust
cargo test --locked --release --features embedded
cargo test --locked --release --features embedded mac_pair_discovery -- --ignored
```

The Mac suite exercises both outputs with arithmetic sample markers and a simulated renderer. It skips two foreign-peer cases when a second loopback address is unavailable. The Linux suite still requires both addresses. Live network discovery, player compatibility, login persistence and listening need separate tests.

## Portability

The Mac window calls a small setup interface in the same Rust executable. It never processes audio. Platform-specific UUID and process choices happen at compile time. Linux retains its kernel UUID path, systemd verification and the existing optimization targets. The Rust audio, queue, filter and controller logic is shared.

Windows is a future target. Keep its supervisor, local client identification and packaging separate from the engine. Implement Windows process startup, locking and atomic configuration updates, validate the embedded dependencies and multicast behavior, then run the same sample and controller tests. No Windows build is claimed.
