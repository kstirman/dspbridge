# DSPBridge

Run Michael Glad’s ConvoProxy as a systemd user service with startup checks on a headless Linux music server. Choose the direct or processed path in your player, with the same downstream renderer for both.

| Output in the player | Signal path |
| --- | --- |
| Your usual renderer | Source → renderer → audio system |
| DSPBridge | Source → ConvoProxy / ConvoStreamer → same renderer → audio system |

DSPBridge provides a Linux user service, startup checks, a readiness probe and an optional renderer naming patch for Michael Glad’s ConvoProxy. ConvoProxy supplies the audio engine. Obtain it separately and follow its license. No display, specific audio hardware, cloud account or other project is required. The integration was tested with build 1072, JPLAY and Audirvāna. The supplied service starts in **bypass** every time. Enable processing deliberately in the vendor interface after checking levels.

## Why use DSPBridge?

[Michael Glad’s ConvoProxy](https://convoproxy.net/) already handles audio processing, filter banks and resampling. Its [ConvoStreamer feature](https://convoproxy.net/installing.html) advertises a virtual renderer and forwards playback to the physical streamer you choose. Upstream also ships a Linux boot script. If the standard installation meets your needs, start there.

DSPBridge is for an unattended Linux server where the audio software lives on a separate drive and a restart should return to a known playback configuration. For example, if a data drive fails to mount or the saved settings point to the wrong renderer, the service should stop and report the mismatch before launching the proxy.

| When | What the persistent DSPBridge unit adds |
| --- | --- |
| Before launch | Requires an active access-control service, checks the exact mount and filesystem UUID, and compares the executable with a SHA-256 digest you supply. |
| Before changing settings | Compares the configured server and renderer IDs with your expected route. Requires ReplayGain and resampling to be disabled. These checks verify saved settings. Test connectivity separately. |
| After interrupted DSP use | Preserves changed settings in a private rollback copy before restoring pass-through at startup. Per-streamer and per-folder preferences can still affect playback. |
| During startup | Waits for a local ping response and checks the advertised renderer name and AVTransport service. Verify an actual track separately. |
| In your controller | An optional source patch lets you set a stable renderer label while preserving the upstream default when unset. |

## Credits

- **Michael Glad** created ConvoProxy and ConvoStreamer. The [upstream installation guide](https://convoproxy.net/installing.html) covers the audio engine, its dependencies including [FFmpeg](https://ffmpeg.org/), and optional [CamillaDSP](https://github.com/HEnquist/camilladsp) processing.
- **DSPBridge** packages the service, checks, recovery tools and optional naming patch. It originated in [Listening Room Frame](https://github.com/kstirman/listening-room-frame/commit/8b99e6b4ad30f27893f8bb746a07fb69cc20a1ce) and runs independently.
- JPLAY and Audirvāna are playback clients used for testing. No affiliation or endorsement is implied.

## Installation

You need a Linux host with systemd user services, Python 3.10 or newer, Bash, GNU coreutils, findmnt, Git, and the dependencies for your vendor build including FFmpeg. Use a regular user and a trusted network. Verify the original direct output before changing anything.

1. Choose a mounted data volume under your home directory, outside the served music library. The example uses `~/AudioData`. Verify the mount before cloning. Keep vendor files, filters and settings outside the checkout.

   ```sh
   mountpoint -q "$HOME/AudioData" &&
     git clone https://github.com/kstirman/dspbridge.git "$HOME/AudioData/dspbridge"
   cd "$HOME/AudioData/dspbridge" && python3 -B -m unittest
   ```

2. Install the vendor app separately, for example in `~/AudioData/audio/ConvoProxy-3`. In its interface choose the media server and downstream renderer. Never select the proxy itself as its destination. Disable convolution, ReplayGain and resampling. Stop the vendor app. Back up the whole installation privately, including original filters, executable and settings. Create a private sibling directory `~/AudioData/audio/rollback24` and save a copy of `var/settings.txt` there. The guard uses this directory for interrupted settings even in persistent mode.
3. Copy [dspbridge.service.in](convostreamer/dspbridge.service.in) to `~/.config/systemd/user/dspbridge.service`. Keep it private. Replace every marker in the copy. Use simple relative paths without spaces, symlinks or shell metacharacters.

   | Marker | Value |
   | --- | --- |
   | `@MOUNT@` | Mount point relative to home, e.g. `AudioData` |
   | `@APP@` | App directory relative to that volume, e.g. `audio/ConvoProxy-3` |
   | `@VOLUME_UUID@` | Verified filesystem UUID from `findmnt -nro UUID -M ~/AudioData` |
   | `@BINARY_SHA256@` | SHA-256 of the verified executable installed as `convoproxy` |
   | `@ACCESS_UNIT@` | Existing system service that restricts management to localhost and media delivery to trusted devices. Host-specific network rules are not included. |
   | `@SERVER_UDN@`, `@RENDERER_UDN@` | Exact media server and final renderer IDs including the `uuid:` prefix |

4. **For a stock build**, change `STREAMER_NAME=DSPBridge` in the unit to match the actual advertised name, normally `ConvoStreamer-<hostname>`. To advertise DSPBridge, apply the [optional naming patch](#optional-renderer-name) first. The media server has its own name. Keep your original library selected to avoid duplicate catalogs. Adjust the optional ordering after MinimServer if you use a different server.
5. Stop any [evaluation unit](TRIAL.md). Check that the access service is active and the volume is mounted. The probe expects local endpoints on ports 8996 and 8998. Start the persistent service manually first.

   ```sh
   systemd-analyze --user verify "$HOME/.config/systemd/user/dspbridge.service" &&
     systemctl --user daemon-reload &&
     systemctl --user start dspbridge.service
   systemctl --user status dspbridge.service
   ```

6. Verify both outputs in your player. Test a local track through each. After success, use `systemctl --user enable dspbridge.service` for automatic startup. Ensure the user manager, data mount and access service are ready at boot. Verify again after a restart.

## Listen and verify

Select the proxy in one controller. Check the title, artist, album and cover at the final renderer. The forwarded stream URL can differ from the original. Keep metadata intact and do not add arbitrary media hosts to the artwork allowlist.

Test local and streamed tracks separately. In JPLAY check Gapless for the proxy profile independently of the direct profile. Leave compact metadata off. Queue two consecutive tracks and check the next track is queued before the boundary. Verify pause, seek, resume, track change and artwork refresh. Confirm timing and audible transitions separately.

For DSP, check an identity filter first, then compare room filters at matched levels. Verify channel assignment, headroom and matching filters for every input rate you use. Start at low volume. Avoid stacking processing in the player and proxy. Stop playback immediately if unexpected noise occurs.

## Optional renderer name

[streamer-name.patch](convostreamer/streamer-name.patch) targets the ConvoProxy build 1072 Go source. It changes the UPnP renderer label only. The media server name, renderer UUID and transport URLs stay unchanged. The source excerpts are covered by the [ConvoProxy MIT license](convostreamer/ConvoProxy-LICENSE).

In a disposable copy of the matching vendor source with its Go dependencies available, apply the patch and run the synthetic tests. Use Go 1.24 or later for the test directory helper. The tested compiler was Go 1.27.4.

```sh
patch -p1 < /path/to/streamer-name.patch
go test -vet=off -run '^TestStreamerFriendlyName$' .
go build -o convoproxy-custom .
```

Back up the executable, settings and service configuration before deploying. With the service stopped, set a single line in `var/settings.txt`, for example `ConvoProxy_StreamerName = DSPBridge`. Set the readiness check's `STREAMER_NAME` to the same label and update the executable path and checksum pin for the reviewed build. Restart and refresh the controller's output list.

An absent or blank setting preserves `ConvoStreamer-<hostname>`. To revert the label, remove the setting and restore the expected default in the readiness check before restarting. For a full rollback restore the original executable, settings and service configuration together. Recheck compatibility before applying this patch to another release.

## Recovery and removal

Select your direct output and start a fresh queue. Run `systemctl --user disable --now dspbridge.service`. Restore the matching executable, unit, settings and filters together with the service stopped. Reload the user manager after changing the unit. Preserve any interrupted settings privately before removing the checkout. No music library changes are needed.

## Development

Run `python3 -B -m unittest` from the repository root. Tests use synthetic settings, mocked responses and temporary directories. They require no vendor files or audio equipment. They do not measure audible quality.

The service integration is [MIT licensed](LICENSE). The [upstream notice](convostreamer/ConvoProxy-LICENSE) covers source excerpts in the patch.

### Optional direct startup for a fixed device pair

For Michael Glad’s ConvoProxy build 1072, `convostreamer/faststart.py` can skip
multicast discovery on a stable network with a local HTTP media server and
one plain UPnP AVTransport renderer. It uses the vendor’s short-lived restart
files. The vendor binary, signal handling and cache lifetime stay unchanged.
This mode omits other devices from the initial list. Leave it off for roaming
devices, OpenHome, dynamic media ports, or when switching outputs.

Keep a private JSON profile outside the checkout with two objects named
`server` and `renderer`. Each needs `url` (an HTTP device descriptor with a
literal IPv4 address and explicit port), `uuid` (the full selected UDN) and
`sha256` (lowercase digest of the exact XML bytes from a trusted discovery).
Set `server.media_port` to the verified HTTP media port. Keep the profile
private and writable only by the service account. Addresses must be stable.
The hashes check for changes, and do not authenticate devices on an untrusted LAN.

From the vendor working directory run
`python3 -I -B /path/to/faststart.py /path/to/pair.json --check` with Python
3.10 or newer. For a systemd service, append the following after settings
selection and device readiness checks. Use absolute paths and a private umask.

```ini
[Service]
ExecStartPre=-/usr/bin/timeout 5 /usr/bin/python3 -I -B /path/to/faststart.py /path/to/pair.json
```

The helper checks both selections, fetches both descriptors without redirects,
verifies hashes and services, and checks TCP access to the media port. It
writes temporary maps only after both pass. Missing devices or changed XML
leave discovery to the vendor. Existing native restart files take precedence.
Run the normal readiness check and verify a catalog browse from a controller.
If the pair changes, disable the hook, rediscover, and verify the new profile.
Remove the drop-in and reload systemd to revert on the next service start.

### Optional renderer announcement patch

[discovery.patch](convostreamer/discovery.patch) targets Michael Glad’s
ConvoProxy build 1072. Apply it with `patch -p1 < /path/to/discovery.patch`
in a disposable source copy, alongside the optional name patch if used.
Run `go test -vet=off -run 'TestDiscoverySequence|TestStreamerFriendlyName'`
with the matching modules before rebuilding. The upstream excerpts retain
the [ConvoProxy license](convostreamer/ConvoProxy-LICENSE).

The original startup sequence repeatedly withdraws active UPnP advertisements
over roughly 70 seconds. Some controllers drop the selected renderer and retry.
The patch withdraws stale entries once, sends three rounds of live notices
200 ms apart, and corrects the MediaRenderer device type. Periodic refresh,
audio processing and renderer IDs are unchanged. This trades a short burst
of LAN traffic for fewer invalidations. The patch is opt-in at build time.

For a comparison, start the controller and bridge together on an established
network. Check the first renderer subscription, confirm no later startup
withdrawal and watch for reconnects for at least 90 seconds. Test catalog
browsing separately. Keep the previous binary and its service checksum
together for rollback. The test measures discovery, not audio quality.

## Experimental Rust renderer

[Build and test the opt-in Rust bridge](rust/README.md) alongside the existing service. This preview supports local and controller-supplied Qobuz FLAC, queued playback and optional matched CamillaDSP convolution profiles.
