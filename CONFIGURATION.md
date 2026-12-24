# One binary, two outputs

Use this path for a new Linux installation. One Rust binary handles setup, filter imports, validation and playback. Each enabled output runs its own copy with CamillaDSP embedded. Both read one private TOML file at startup. Each service can restart independently. Only use one output at a time with a given physical renderer.

## 1. Get Filters Off running

Use a trusted private IPv4 /24 with multicast. UPnP control is unauthenticated. Keep it off the public Internet. The server must be reachable by the controller and renderer. For a local library, run MinimServer on the bridge host. Check [source and renderer requirements](rust/README.md#scope).

Install the [build dependencies](README.md#installation). From the repository root, as your normal user, build and copy the binary. The following commands assume a fresh installation. Keep your previous executable and configuration when upgrading.

```sh
make build
umask 077
mkdir -p "$HOME/.local/bin" "$HOME/.config/dspbridge"
install -m 755 rust/target/release/dspbridge-rust "$HOME/.local/bin/dspbridge"
export PATH="$HOME/.local/bin:$PATH"
cfg="$HOME/.config/dspbridge/dspbridge.toml"
```

Find the physical renderer's UPnP device description. DSPBridge expects HTTP at `/description.xml` with URLBase, UDN, friendlyName, manufacturer and modelName. Use its HTTP port, not the SSDP port. Replace the two example addresses with your private LAN addresses. The optional Python command reads the full UDN including `uuid:`. You can also copy it manually from the XML.

```sh
server=192.0.2.10
renderer=192.0.2.11:4005
udn=$(curl -fsS "http://$renderer/description.xml" | python3 -c 'import sys,xml.etree.ElementTree as ET; print(ET.parse(sys.stdin).findtext("./{*}device/{*}UDN"))')
dspbridge --config "$cfg" init "$server" "$renderer" "$udn"
dspbridge --config "$cfg" config validate
dspbridge --config "$cfg" run off
```

Init generates two stable UUIDs and six Unity profiles. It refuses to replace an existing config. Select **DSPBridge Filters Off** in your controller. Stop the foreground process with Ctrl-C before starting the service. No Python, external CamillaDSP, FFmpeg, Frame, coordinator or database is required for normal managed playback.

## 2. Import your own FIR bank

Prepare exactly these four input names in a private directory. Other files are ignored.

```text
44100.wav    48000.wav    88200.wav    96000.wav
```

Use stereo IEEE float32 little-endian RIFF WAV (format tag 3, 16- or 18-byte fmt chunk, up to 2 MiB each), 65,536 frames per file, one causal zero-delay impulse per channel. The largest absolute coefficient must occur at index zero. Use the correct native rate for each file. No resampling, trimming, padding, normalization or automatic rate fallback occurs. Linear-phase delayed impulses, mono pairs, extensible WAV and integer PCM require separate preparation.

The example uses −4 dB of gain before convolution. Choose gain for your own correction and verify channel routing and acoustic levels independently. For each channel the sum of absolute coefficients times linear gain must be below 0.99. This conservative digital bound can reject otherwise usable filters. Use `--swap` after gain only if the channels must be reversed. Verify the choice before listening.

```sh
cd "$HOME/.config/dspbridge"
dspbridge filters import room-v1 "$HOME/impulses" -4
dspbridge filters list
dspbridge filters activate room-v1
dspbridge config validate
dspbridge run on
```

Use a new name for each version. Letters, digits, hyphen and underscore are allowed, up to 64 characters. The name unity is reserved. Import copies the originals, generates raw float64 coefficients and profiles, checks them with the playback engine and publishes the complete directory. It never activates a bank. Keep the originals and generated files private and unchanged. Checksum validation detects drift. It does not authenticate a configuration written by someone else.

## 3. Optional systemd user services

Stop foreground processes first. From the repository root install the template. Skip the last enable command until a bank is selected.

```sh
mkdir -p "$HOME/.config/systemd/user"
install -m 644 dspbridge@.service "$HOME/.config/systemd/user/"
systemctl --user daemon-reload
systemctl --user enable --now dspbridge@off.service
systemctl --user enable --now dspbridge@on.service
```

User services require a running user manager. For startup without login, arrange user lingering according to your host policy. Verify startup after a reboot. Disable either output with `systemctl --user disable --now dspbridge@on.service` or its off counterpart. Inspect failures with `journalctl --user -u dspbridge@on.service`.

## 4. Change filters and recover

```sh
cd "$HOME/.config/dspbridge"
dspbridge config show
dspbridge config status
dspbridge filters import room-v2 "$HOME/new-impulses" -5
dspbridge filters activate room-v2 --restart
dspbridge config status
# To return to the previous bank
dspbridge rollback --restart
```

Without `--restart`, activation or rollback only saves the next selection. Start or restart the output yourself. With it, the current managed On service must match the saved settings. The command validates the candidate, saves the prior TOML under history, atomically replaces the selection and restarts only On. If the restart or readiness check fails, it attempts to restore the old file and restart again. Check status after any interruption. For manual recovery, restore a known good TOML from history with its matching banks, validate and restart the affected services. Rollback exchanges the current and previous banks. A first selection has no predecessor.

`config show` prints saved settings. `config validate` checks Unity and the selected FIR bank offline. `filters list` verifies all banks and marks the saved selection. `config status` checks the Off service and, if selected, On against Linux process settings, executable, directory and advertised identity. It requires systemd and access to your own /proc entries. It does not test sound. Run validate separately for on-disk integrity.

## Settings reference

[Example TOML](rust/src/example.toml) uses documentation addresses and placeholder identities. Use init for real values. The default file is dspbridge.toml in the current directory. Put `--config PATH` before the command to use another location. Keep one installation per directory. Avoid concurrent edits. Selection changes reserialize TOML, so keep comments separately. Back up the whole configuration directory privately.

| Key | Meaning |
|---|---|
| version, engine | 1 and embedded. Managed startup always checks profiles. |
| listen_ip, renderer, renderer_udn | Local private IPv4, physical IPv4 and port, full renderer identity |
| source_port | Local MinimServer HTTP port, default 9790 |
| delivery | standard, buffered or burst |
| album_prefetch | "off", "1" for fixed prefetch or "adaptive" for eligible controller streams |
| prepare_seek, confirm_transport | Prepare seeks and verify renderer selections, both initially true |
| transport_lock | Optional absolute shared path, defaults to transport.lock beside TOML when confirmation is enabled. Only participating instances share this lock. |
| diagnostics, frame_signal | Diagnostic events and optional display hints, initially false |
| status_socket | Optional absolute path for the [status coordinator](STATUS.md), omitted by default |
| off / on | Each has a unique name, port, uuid and systemd user unit. Keep unit names synchronized with systemd. |
| off.native_depth | Preserve supported input depth at unity gain, otherwise 24-bit output. Six rates through 192 kHz. |
| on.handoff | Preserve eligible same-rate FIR history. Fixed 24-bit output, four rates through 96 kHz. |
| active / previous | Managed bank name, SHA-256, gain_db (−120 to 0) and swap_channels. Set these through import and activation. |

Manual edits require validation and restart of each affected output. The service manager owns enablement, restart policy and resource limits. Network adapter tuning stays with the host. The [environment launch path](README.md#run) remains available for bypass, external processing, flat comparisons and experiments. Do not run two copies on the same port.

## Optional Studio input

This is an experimental Linux input for Audirvāna Studio running on the same machine as the embedded bridge. It is disabled by default. A live Studio 3.4.4 test confirmed discovery, a 24-bit/96 kHz WAV selection and playback through Filters On. Early requests for the following track can fail. Verify the transitions you use before relying on it. Only enable this on a trusted network.

Back up the existing file. Set these **top-level** values once, before the output tables. Use the actual Studio audio ports, separate from its remote-control port, the source server and both bridge listeners. Use an absolute lock path in an existing private directory shared by both output processes. The ports and path below are examples.

```toml
audirvana_ports = [22001, 22002]
confirm_transport = true
transport_lock = "/home/example/.config/dspbridge/transport.lock"
```

Run `dspbridge --config "$cfg" config validate` and restart both managed outputs. Start a fresh queue. Both outputs now enforce [controller ownership and input checks](rust/README.md#controller-switching), including for FLAC controllers. A controller must send a stable, nonempty product token. Older installations should remove the new key before downgrading. To disable the feature, remove `audirvana_ports`, validate and restart both outputs.

On Linux, Studio can send a generic libupnp identifier. For this client run Studio as `audirvanaStudio.service` and the bridge outputs under the same systemd user manager and `app.slice`. The host must expose unified cgroup v2 membership and `/usr/bin/ss --cgroup` from iproute2 to the bridge user. The bridge verifies the client side of the exact local TCP connection on relevant SOAP calls. A missing or mismatched service identity leaves the generic client unrecognized. With diagnostics enabled look for `studio_socket` value 1, followed by `studio_supported_wav` and `controller_current`. A configured port or Linux header alone cannot grant Studio access.

Studio must be able to offer the bridge as a UPnP output. Set PCM and disable extra upsampling and duplicate room correction for the first comparison. Test Filters Off before Filters On. If discovery works but selection fails, check the caller, resource metadata, HTTP response and audio format locally. Keep signed URLs, account information and track metadata out of public logs. A different source path, unknown length, unsupported format or missing metadata can prevent playback.
