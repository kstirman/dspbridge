# DSPBridge

**Prepare the audio on your music server before it reaches the Diretta Host.**

We built DSPBridge to give the small computer feeding our Diretta Target as little work as possible. We wanted to keep our UPnP player, preserve each recording’s sample rate and run room correction on the server.

DSPBridge adds a network output to your UPnP player. Start with **Filters Off**. The server decodes FLAC and your existing renderer pulls the uncompressed PCM in a WAV stream. With **Filters On**, the same server applies stereo room correction using **CamillaDSP**.

[Linux setup](CONFIGURATION.md) · [Mac preview](MACOS.md) · [DSPBridge Manager](https://github.com/kstirman/dspbridge-manager) · [Player compatibility](#choosing-a-player) · [CamillaDSP](#what-can-i-do-with-camilladsp) · [Playback tests](#how-we-tested-playback)

**Managing a Linux server from a Mac?** [DSPBridge Manager](https://github.com/kstirman/dspbridge-manager) is a separate macOS preview for inspecting both outputs and preparing room correction presets. Try its offline Studio simulator or use existing SSH access with a supported installation. Import stores an inactive preset. Apply restarts Filters On only.

## Where it fits

In our listening room, a Raspberry Pi Compute Module 5 (CM5) runs the UPnP renderer and Diretta Host. DSPBridge runs on a separate music server alongside MinimServer. JPLAY controls playback. The audio takes this route.

```text
Music server      MinimServer → DSPBridge
                                    │
                              PCM over HTTP
                                    ↓
CM5               UPnP renderer + Diretta Host
                                    │
                                 Diretta
                                    ↓
Audio system      Diretta Target → DAC
```

Point DSPBridge at the **UPnP renderer on the Host**. In JPLAY, keep MinimServer as the library and select DSPBridge as the output. Both the Host and Target keep their existing software. Systems without Diretta can use a [compatible UPnP AV renderer](rust/README.md#scope) feeding their usual audio output.

## Three ways to play the same album

| Select in your player | What the renderer receives | Where the work happens |
|---|---|---|
| **Direct** · your physical renderer | FLAC | The renderer decodes the track. |
| **DSPBridge Filters Off** · Unity | Native-rate PCM | The server decodes FLAC at unity gain (0 dB), without EQ, convolution or resampling. |
| **DSPBridge Filters On** · FIR | Corrected native-rate PCM | The server decodes and applies your stereo room correction filters. |

Compare **Direct with Filters Off** to try upstream decoding. Then compare **Filters Off with Filters On** to hear the effect of correction. Use the same recording, match playback levels and start a fresh selection each time. Filters can change the level.

### Why listen with the filters off?

**For one listener in our room, changing the UPnP output made a much bigger difference than changing players.**

In an informal blind comparison across a few tracks, we switched between direct CM5 playback and **DSPBridge Filters Off**. We left the volume setting and the rest of the system unchanged. The listener preferred Filters Off, describing it as clearer, quieter and richer. Neither path used room correction.

The same listener heard little difference when we switched between Audirvāna and JPLAY. A second listener liked both players and preferred JPLAY.

In a separate receiver test, direct FLAC and [native-depth Unity](rust/README.md#preserving-unity-bit-depth) produced matching decoded PCM checksums and frame counts on **all 25 tracks**. That check ended before the Diretta output and DAC. Moving decoding upstream also changes buffering and network activity. The cause of the listening preference remains open.

## What can I do with CamillaDSP?

The Linux setup and Mac app both include CamillaDSP 2.0.1. DSPBridge builds the processing chain for you.

**Filters Off** uses a unity mixer. **Filters On** applies gain for headroom and one 65,536-tap FIR filter per channel. [Import a bank of stereo impulse responses](CONFIGURATION.md#2-import-your-own-fir-bank) and DSPBridge selects the pair that matches each track’s sample rate. You can [switch between filter banks](CONFIGURATION.md#4-change-filters-and-recover) as you refine your room correction.

**Can I add parametric EQ?** The advanced `flat` profile supports biquad EQ on its own. Our [benchmark](rust/bench_profiles.py) uses three bands per channel. The standard Filters On output can’t stack an independent EQ or delay stage with convolution. For a combined correction curve, incorporate the EQ when designing your FIR files.

<details>
<summary>Which standalone CamillaDSP features apply?</summary>

The [embedded engine](rust/src/audio/embedded.rs) accepts a limited set of processing steps and keeps the original sample rate, stereo output and track length. It has no general YAML import, multichannel crossover output, resampling or live CamillaDSP control server.

Advanced users can try other configurations with a [separate CamillaDSP process](rust/README.md#embedded-camilladsp-and-external-processing). DSPBridge sends it stereo float64 samples and expects packed 24-bit PCM back at the original rate and frame count. Test other filter combinations separately, especially across track boundaries.

</details>

## How we tested playback

We tested track changes, seeks and interrupted downloads on earlier builds. You can run the [software checks](QUALIFICATION.md) without connecting a renderer.

### Can a concert split into tracks match one continuous recording?

Imagine applause that starts on one track and continues into the next. With convolution, the first samples of track two depend on the end of track one. Playback can continue without a pause and still get those samples wrong.

We split a 24-bit/96 kHz recording at two different points and varied when a test renderer requested the next track. We compared the joined output sample by sample with a continuous render. **8 of 16 comparisons matched exactly without FIR handoff. All 16 matched with it.**

[The handoff](PERFORMANCE.md#how-the-current-implementation-protects-playback) carries the last 65,536 input frames into the next queued track at the same rate. An early request can wait up to two seconds and may need a retry. The software test checks sample continuity. Audible transitions also depend on the player and renderer.

### Can you skip ahead without running the renderer dry?

The CM5 ran out of audio data three times in six seeks using a silent 24-bit/96 kHz track. Then we let DSPBridge [prepare the new position](rust/README.md#embedded-audio-blocks-and-prepared-seeks) while the renderer could still play from its existing buffer. **We repeated the six seeks and recorded zero buffer underruns.**

Preparing a seek can hold the command for up to 1.8 seconds. In a separate software test, jumping to the 82-second mark took about 867 ms either way. The time the renderer spent waiting for its first 4 KiB of audio fell from 866 ms to 1 ms. Preparation shifted most of the wait to the command itself.

### What happens if the network slows down?

[Adaptive read-ahead](rust/README.md#adaptive-buffering-and-recovery) targets about two minutes of compressed audio for eligible Qobuz FLAC streams. A stall or retry can raise the target to five minutes, capped at 64 MiB per window. Playback can start as data arrives.

We [simulated interrupted downloads](rust/adaptive_test.py) and servers returning the wrong bytes. Before resuming, DSPBridge checks the range and compares overlapping data. Long outages and expired links can still interrupt playback.

Local MinimServer playback can prefetch the first 512 KiB of the next queued FLAC. Studio supplies WAV and skips FLAC prefetch. The [managed defaults](CONFIGURATION.md#settings-reference) enable adaptive buffering, prepared seeks and FIR handoff. Manual launches have separate settings.

### What changed on the CM5?

**Adding room correction barely moved the renderer CPU reading.** In a short local 24-bit/96 kHz test, the CM5 renderer used 0.565% of one core with Filters Off and 0.571% with Filters On. The music server did the convolution.

<details>
<summary>See CPU and network results, HTTP write sizes and DSP block sizes</summary>

| Local 24-bit/96 kHz FLAC | Renderer CPU during music | LAN data received | LAN interrupts/sec |
|---|---:|---:|---:|
| Direct | 0.857% | 7.22 MB | 363 |
| Filters Off | 0.565% | 14.45 MB | 653 |
| Filters On | 0.571% | 14.47 MB | 658 |

Moving FLAC decoding to the server saved 0.292 percentage points of one core during music. Sending uncompressed PCM roughly doubled incoming data and increased network interrupts.

These [historical Linux results](PERFORMANCE.md#a-local-music-comparison) average two passes per route with a short excerpt. Renderer CPU excludes startup, the track change and stopping. The LAN counters cover the full transfer. Some network work falls outside the renderer process.

**Could we change the traffic reaching the Target by batching writes on the server?** In a separate 60-second digital silence test, increasing HTTP writes from 8 to 128 KiB cut the server’s write count from 4,220 to 265. The CM5 still sent about 386 packets per second to the Diretta Target during steady playback in both cases. A server write can span many Ethernet packets. Diretta controls the separate link to the Target.

**Would larger processing blocks help?** We tried 8,192, 16,384 and 32,768 frames per block. Larger blocks saved server CPU time in a 96 kHz loopback test but took longer to deliver the first data and used more memory. The standard build processes 8,192 audio frames at a time. DSPBridge leaves the network adapter and Diretta settings alone.

One saving we kept was [native depth for Unity](rust/README.md#preserving-unity-bit-depth). Keeping a 16-bit recording at 16 bits cuts the PCM payload by a third compared with widening it to 24 bits.

### Why the bridge runs upstream

DSPBridge keeps the renderer independent of the room correction software. The music server runs FLAC decoding and CamillaDSP in one process per output.

In a separate [100-second JPLAY and Qobuz comparison](PERFORMANCE.md#a-live-streaming-comparison) with identical FIR filters, the original ConvoProxy integration used 7.53% of one server core. The embedded Rust bridge used 0.76%. Mean proportional memory fell from 118.85 to 15.43 MiB. Renderer CPU stayed at 0.36% in both runs.

[Qualification suite](QUALIFICATION.md) · [Compare releases](PERFORMANCE.md#comparing-releases) · [Rust guide](rust/README.md) · [Changes](CHANGELOG.md)

</details>

## Getting started

1. Follow the [Linux setup](CONFIGURATION.md) or [macOS preview](MACOS.md) on a trusted private IPv4 /24 network with multicast. UPnP playback and volume controls are unauthenticated. Keep the service off public interfaces.
2. Start with **Filters Off** and a familiar local FLAC album. In JPLAY, enable Gapless for each output. Check the sample rate, seek and listen through a track change.
3. For **Filters On**, [import a stereo FIR bank](CONFIGURATION.md#2-import-your-own-fir-bank) for your room. Use one output at a time. You can switch back to the physical renderer at any time.

Filters Off supports six rates from 44.1 to 192 kHz and can preserve 16-bit input depth. Filters On delivers 24-bit PCM at 44.1, 48, 88.2 or 96 kHz. DSD and automatic fallback are unsupported. See [source and queue limits](rust/README.md#jplay-qobuz-and-gapless-queues).

## Choosing a player

**JPLAY with MinimServer is the best-tested starting point.** The player results below are for Linux. See [Mac preview limitations](MACOS.md).

DSPBridge needs a direct stereo FLAC link from MinimServer on the bridge computer or a [supported Qobuz host](rust/README.md#jplay-qobuz-and-gapless-queues). The optional Studio input receives WAV, so the FLAC decoding comparison above does not apply to that route.

| Player | What to expect with the Rust bridge | How to use it |
|---|---|---|
| [JPLAY](https://jplay.app/userguide) | **Tested with real playback** using local FLAC and Qobuz. | Choose the bridge as the renderer. Enable Gapless separately for each output so JPLAY can queue the next track. Sign into Qobuz in JPLAY. |
| [Audirvāna Studio](https://help.audirvana.com/en/support/solutions/articles/202000059923-how-to-troubleshoot-upnp-connection-) | **Experimental.** Studio 3.4.4 on Linux discovered the bridge and played 24-bit/96 kHz through Filters On in a live test. Studio sends WAV, even for FLAC albums. Test queue transitions separately. | Run Studio on the bridge host. Enable the [Studio option](CONFIGURATION.md#optional-studio-input), check the Linux service requirements and select the bridge in Studio. Avoid applying the same correction twice. |
| [BubbleUPnP for Android](https://www.bubblesoftapps.com/bubbleupnp/) | **Untested app.** Direct MinimServer FLAC is the promising route. | Select the network library and the regular UPnP bridge renderer. Avoid transcoding or relaying through the phone. |
| [mconnect Player](https://apps.apple.com/us/app/mconnect-player-hd/id826333314) | **Untested app.** A direct MinimServer link may work. Streaming-service compatibility depends on the URL and format supplied. | Browse MinimServer, pick the bridge as the UPnP destination and try local FLAC first. Phone, cloud and TIDAL links fall outside the supported inputs. |
| [foobar2000](https://www.foobar2000.org/components/view/foo_out_upnp) | **Generic player output unsupported.** UPnP output can expose a player-hosted stream. | A stream served by foobar2000 falls outside the accepted origins. Use a control point that passes the original MinimServer link. |
| [LUMIN and Linn Kazoo](https://meta.luminmusic.com/manual/glossary.html) | **No native OpenHome support.** DSPBridge implements UPnP AV. | An OpenHome playlist needs a separate adapter. This combination has not been tested. |
| [Roon](https://help.roonlabs.com/portal/en/kb/articles/roon-ready) | **No native Roon endpoint.** DSPBridge does not implement RAAT. | Use a UPnP AV control point for this route. |

### Switching between apps

1. Stop the old queue in the first app and turn off any automatic continuation there.
2. Select a DSPBridge output in the second app and **start a track**. Pressing Resume alone cannot transfer a queue.
3. Check the next transition and a seek. Each app keeps its own queue. Switching back works the same way.

With the optional [controller guard](rust/README.md#controller-switching), an accepted new current track takes control of the paired outputs. Late Stop, Pause, Play, Seek, volume and next-track commands from the previous controller are refused. A fresh current-track request can take control again, including one sent automatically by the old app. The bridge cannot intercept commands sent straight to the physical renderer. Without the guard, keep only one controller active.

## Installation

Start with the [Linux configuration guide](CONFIGURATION.md) or the [Mac app](MACOS.md). The Linux build needs current stable Rust (at least 1.89), Cargo, Make, Python 3, pkg-config and ALSA development files. Check the [renderer requirements](rust/README.md#scope) first. The renderer must be able to reach the controller for events.

<details>
<summary>Alternative Linux setup for a single foreground output</summary>

Run these commands from the repository root as an unprivileged user. Skip `make profiles` if the Unity profiles already exist.

```sh
make
make test
make profiles
```

This builds `rust/target/release/dspbridge-rust` with embedded CamillaDSP. The tests use a simulated renderer. Run `make check-profiles` to validate the six Unity profiles. The Makefile installs no services.

### Run

Replace each placeholder. Give the bridge a unique, stable UUID and a free port. Copy the physical renderer’s full UDN from its device description.

```sh
export LISTEN='<server IPv4>:<free port>'
export RENDERER='<physical renderer IPv4>:<HTTP port>'
export RENDERER_UDN='uuid:<physical renderer UUID>'
export BRIDGE_UUID='<separate bridge UUID without the uuid prefix>'
export BRIDGE_NAME='DSPBridge Rust'
PROFILE=unity make run
```

Select **DSPBridge Rust** and start at low volume. Keep the full profile set available. `make run` validates every rate before discovery. When launching the binary directly for this workflow set `DSP_ENGINE=embedded`. Without it the binary expects an external CamillaDSP executable. See [engine options and licensing](rust/README.md#embedded-camilladsp-and-external-processing).

The advanced `BYPASS=1` [option](rust/README.md#run-the-renderer) forwards the original URI, leaving FLAC decoding on the physical renderer. Use Unity for the Filters Off comparison.

See [confirmed transport](rust/README.md#confirmed-transport) for queue replacement protection, shared renderer locking and optional display integration.

</details>

## Comparison and rollback

Keep the [original ConvoProxy service](ORIGINAL.md#installation), settings and filters intact if you use them. Give each bridge its own name, UUID and ports. The original service starts in bypass. For a processing comparison, check the active filters and trim on both paths. See [matched profiles](rust/README.md#matched-comparisons) and [album endurance testing](rust/README.md#album-endurance-test).

To leave the foreground trial, stop playback, exit with Ctrl-C and select your previous output. Start a fresh queue. See [recovery and removal](ORIGINAL.md#recovery-and-removal) and `make test-original` for the original integration.

## Credits

Michael Glad created [ConvoProxy](https://convoproxy.net/) and ConvoStreamer. DSPBridge’s Rust implementation adapts his work on current and next track addresses and UPnP metadata. It runs independently of ConvoProxy. See the [ConvoProxy license notice](rust/LICENSE-ConvoProxy).

DSPBridge uses Symphonia for FLAC decoding and [CamillaDSP](https://github.com/HEnquist/camilladsp) for audio processing. See the [DSPBridge license](LICENSE).
