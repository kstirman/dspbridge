# Original DSPBridge 24-hour evaluation

The evaluation timer is a local service policy. It does not grant or extend any vendor license. For normal use, see the [persistent service](ORIGINAL.md#installation). Never run both units together.

## Prepare a private trial

Use a dedicated non-root account or your regular music-server account. Obtain the vendor software separately and check its license, binary digest, FFmpeg dependencies and compatibility with your system. No vendor binary, room filters or network rules are included.

1. Verify direct playback first. Save the controller settings. Configure the vendor app in a private directory on mounted storage outside any served library. Use the vendor UI to select the media server and the final renderer. Start with processing, ReplayGain and resampling off. Stop the app before using the service.
2. Back up the whole deployment privately. Under the trial root, retain the executable at `ConvoProxy-3/convoproxy`, its `var/settings.txt` and a separate copy of those initial settings at `rollback24/settings.txt`. Verify your device identifiers against the intended devices. Never point the proxy back at itself.
3. From the `convostreamer/` directory, copy `trial.py` and `ready.py` to `~/.config/convostreamer/` and the unit to `~/.config/systemd/user/`. Create a private `~/.config/convostreamer/trial.env` with mode 600. Replace every placeholder. Use an absolute path without symlinks. Keep the file outside the repository.

```ini
TRIAL_ROOT=<absolute path to private trial directory>
TRIAL_FS_UUID=<mounted filesystem UUID>
BINARY_SHA256=<verified vendor executable digest>
SERVER_UDN=<media server UUID including uuid prefix>
RENDERER_UDN=<downstream renderer UUID including uuid prefix>
STREAMER_NAME=<advertised proxy name>
TRIAL_START=<fixed Unix start time in seconds>
```

4. On a trusted network, confirm the controller can see the proxy and the renderer can retrieve its streams. Keep the administration interface private. The readiness check expects the local ping on port 8996 and AVTransport description on 8998. Check vendor port assignments before use.
5. Run `systemctl --user daemon-reload` then `systemctl --user start convostreamer.service`. The service has no boot enablement. Each start checks the trial window, storage, executable and configured routing. If processing was active, the helper saves a private copy of the interrupted settings and restores bypass. A restart uses only the time left in the original 24 hours.

## Rollback and recovery

Select the direct renderer again in each controller, start a fresh queue. Stop the proxy with `systemctl --user stop convostreamer.service`. Remove the optional unit and run `systemctl --user daemon-reload` if retiring it. Remove any temporary network allowances. Restore saved settings only with the service stopped.

The Python helper `convostreamer.recovery.inventory(root, original_filters, config, unit)` takes four absolute pathlib paths and returns a map of archive names to local files. It includes the private trial payload, settings, deployed banks, original WAVs, launch files and unit. Use only with a private backup destination and appropriate licensing. It does not transfer files. Preserve the interrupted snapshots separately if needed. Back up controller preferences separately too. Verify a restore in fresh staging, recreate empty filter directories and recheck dependencies, permissions, identities and expiry before starting. Keep the restored service stopped until deliberately selected.

From the repository root, run `python -m unittest test_convostreamer` for the synthetic checks. These tests do not exercise the vendor binary or confirm sound quality on your equipment.
