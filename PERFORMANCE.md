# How DSPBridge moved processing upstream

[Quick start](README.md) · [Test the next release](#comparing-releases) · [Change history](CHANGELOG.md)

We wanted room correction with a familiar UPnP player, native sample rates and a quiet workload on the small computer feeding the audio system. The question was where to spend CPU time. Would decoding and filtering on the server leave less work for the renderer? Would sending uncompressed audio erase that advantage?

**The biggest saving was on the server.** In a matched streaming comparison, moving from the original ConvoProxy integration to embedded Rust reduced bridge CPU by 90% and proportional memory by 87%. The renderer used 0.36% of one core in all three runs. A different comparison, against direct FLAC, showed where the renderer benefited and what that cost in network traffic.

These are December 2026 measurements on one Linux system. The comparison builds are identified below. The current implementation includes later changes. We have no matched end-to-end figure yet for that exact combination.

Run the [qualification suite](QUALIFICATION.md) to compare two local builds, reproduce the synthetic checks and collect private measurements on a supervised system.

## From a wrapper to a single process

The [original integration](ORIGINAL.md) wrapped Michael Glad’s [ConvoProxy and ConvoStreamer](https://convoproxy.net/) with a Linux user service, storage and identity checks, and a readiness probe. ConvoStreamer exposed the virtual renderer. ConvoProxy supplied the audio engine. We kept the physical renderer selectable for direct playback and the original integration available for rollback.

That solved the routing problem. Profiling processed playback showed a second opportunity. The server ran a chain of processes for fetching, conversion, convolution and encoding. We first moved FLAC decoding into Rust with Symphonia while keeping CamillaDSP external. Then we embedded CamillaDSP and reused a processing worker across tracks.

### A live streaming comparison

JPLAY controlled the same four-track Qobuz sequence on the same renderer. We verified identical stereo FIR coefficients (65,536 taps per channel), −4 dB trim and 24-bit/44.1 kHz output. Each column covers one 100-second window including startup and two transitions, in the order shown. CPU is the bridge process tree’s share of one logical core. Proportional set size (PSS) apportions shared pages among processes.

| Measure | Original, build 1072 | Rust with external DSP | Rust with embedded DSP |
|---|---:|---:|---:|
| Bridge CPU | 7.53% | 2.75% | 0.76% |
| Mean bridge PSS | 118.85 MiB | 11.71 MiB | 15.43 MiB |
| Peak processes sampled | 16 | 2 | 1 |
| Peak tasks sampled | 308 | 26 | 14 |
| Renderer CPU | 0.36% | 0.36% | 0.36% |
| Renderer LAN receive volume | 38.04 MB | 38.05 MB | 38.06 MB |

The [embedded worker](https://github.com/kstirman/dspbridge/commit/32b6432fd48344eed5b836e069a1c8207da7db96) used 72% less bridge CPU than the [external Rust path](https://github.com/kstirman/dspbridge/commit/d24a80b187ee7686e9d6a6610c626fccdb0efd2a) and retained 3.72 MiB more PSS. This was a whole-implementation comparison. Worker counts also changed. Fixed order, background activity and one window per engine limit attribution. The measurements do not isolate a programming language effect.

## Where the work went

```text
Control   JPLAY ──► DSPBridge ──► physical UPnP renderer
Audio     FLAC ──► Symphonia ──► CamillaDSP ──► WAV over HTTP ──► renderer ──► target
```

The test system used an x86-64 Linux server and a Raspberry Pi Compute Module 5 (CM5) running a UPnP renderer and Diretta Host. The CM5 used a separate interface to a Diretta Target. DSPBridge runs entirely upstream. Diretta is optional and unchanged.

### A local music comparison

For each format we served the same 12-second excerpt twice under distinct URLs, queued the successor early and reversed route order on the second pass. The table reports means of the two completed passes. Direct sent FLAC. Unity moved decoding upstream without EQ. Both FIR paths applied identical coefficients and trim. The [Rust comparison build](https://github.com/kstirman/dspbridge/commit/df5ce7c3c6d1668cae81368c073968e7fb1fcec4) used 16,384-frame blocks and standard WAV delivery. Unity preserved input depth in this experiment. FIR delivered 24 bits.

| Source | Route | Server bridge CPU | Bridge PSS (MiB) | CM5 music CPU | CM5 LAN MB received | LAN IRQ/s |
|---|---|---:|---:|---:|---:|---:|
| 16/44.1 | Direct FLAC | — | — | 0.440% | 1.30 | 117 |
| 16/44.1 | Rust Unity | 0.144% | 5.26 | 0.300% | 4.50 | 237 |
| 16/44.1 | Original FIR | 6.595% | 86.88 | 0.315% | 6.70 | 327 |
| 16/44.1 | Rust FIR | 0.337% | 20.51 | 0.317% | 6.71 | 341 |
| 24/96 | Direct FLAC | — | — | 0.857% | 7.22 | 363 |
| 24/96 | Rust Unity | 0.297% | 5.74 | 0.565% | 14.45 | 653 |
| 24/96 | Original FIR | 10.988% | 115.65 | 0.568% | 14.45 | 647 |
| 24/96 | Rust FIR | 0.714% | 27.34 | 0.571% | 14.47 | 658 |

- **Compare FIR with FIR for implementation cost.** At 24/96, bridge CPU fell 93.5% and PSS fell 76.4%. CM5 CPU stayed within 0.003 percentage points. The two bridges delivered similar amounts of PCM.
- **Compare direct with Unity for decode placement.** At 24/96, CM5 music CPU fell 34%, a saving of 0.292 percentage points of one core. LAN volume doubled and interrupts rose about 80%. The dedicated link toward the target stayed near 386 packets/s across all four routes. That counter says nothing about target CPU.
- **Separate playback from stopping.** Server CPU covers the whole transaction. CM5 music CPU excludes the first two seconds, two seconds around the observed join and the last two seconds. At 24/96 the final window averaged about 9–10% of a core on every route. Including the whole transaction changes direct versus Unity to 1.648% versus 1.416%.

One recording per format limits generalization, especially for compression. Control and sampling traffic count toward LAN totals. Local requests did not exercise adaptive streaming prefetch. Two earlier runs stopped after unexpected URI changes. We excluded them from performance means, retained them as reliability failures and repeated affected cases. The sender of those changes was unresolved. No matched underruns or interface drops appeared in accepted runs. Neither a transition log nor a successful transfer establishes audible continuity.

## What improved performance

| Decision | Evidence and tradeoff |
|---|---|
| Decode in process and retain the DSP worker | Largest measured server reduction in the live comparison above. A retained worker costs some resident memory and requires care with state at track boundaries. |
| Reuse PCM blocks and reduce conversions | In a [block processing comparison](CHANGELOG.md#prepared-seeks-and-reusable-audio-blocks), five measured 30-second synthetic FIR runs after warmup gave median CPU of 349.51 → 244.02 ms at 96 kHz and 162.77 → 120.98 ms at 44.1 kHz. Packed PCM matched. |
| Reuse stereo mixer buffers | At 96 kHz the optional pool reduced requested allocation volume from 64.902 to 18.879 MB per synthetic clip. Allocation volume counts repeated requests. It differs from resident memory. Pooling plus AVX2 gave no repeatable CPU time saving in the separate timing runs. |
| Preserve 16-bit Unity depth when compatible | Packed stereo at 44.1 kHz needs 10.58 MB/min at 16 bits versus 15.88 at 24 bits before framing. The opt-in path avoids one third of the PCM bytes. Corrected output stays 24-bit. |
| Batch receiver interrupts where supported | In a separate eight-block 24/96 FIR hardware test, two receive batching settings averaged 113.42 and 104.03 LAN interrupts/s, down 8.3%. Steady voluntary switches barely changed (253.67 → 253.47/s). This depends on the adapter and driver. DSPBridge never configures the NIC. |

The interrupt test used four repeats of a 60-second excerpt per block, ordered AB BA BA AB, with a relay and fixed transmit settings. Bridge plus relay CPU was 1.127% versus 1.126% of one core. Target host busy was 0.448% in both cases. These windows and settings differ from the local music table. Do not add the savings across tests.

Some seemingly efficient options worked against the goal. In four 24/96 FIR hardware blocks (WAV, FLAC, FLAC, WAV) with three repeats of one minute per block, lossless FLAC level 5 output cut LAN interrupts from 265 to 161/s but raised renderer CPU from 0.553% to 0.841% and server processing from 1.02% to 1.65%. A serial test relay limited preload conclusions. An isolated raw PCM receiver also missed about 1.5 seconds under a two-second source stall. We kept HTTP WAV with read-ahead.

## How the current implementation protects playback

The [reference revision](https://github.com/kstirman/dspbridge/commit/e95f4b6439f8d4f677663519b8d835ea5ff932e0) supports the following design. The later optimized configuration checked for continuity uses 8,192-frame blocks, embedded DSP, standard delivery and separate Unity and FIR profiles. The ordinary build and optional settings are documented in the [Rust guide](rust/README.md).

1. [Discovery](rust/src/discovery.rs) advertises a virtual renderer. [Control](rust/src/control.rs) translates current and next media URIs and metadata, while the physical renderer still controls playback. A bounded map keeps 64 URI entries. The optional [status coordinator](STATUS.md) shares eligible reads for up to 50 ms. Writes go to the renderer.
2. [Source buffering](rust/src/queue.rs) separates compressed input from output delivery. Optional adaptive prefetch targets roughly two minutes of eligible FLAC, rising to five after a stall or retry. Three windows of up to 64 MiB each bound compressed payload. Ordinary LAN library sources keep the default policy. These estimates say nothing about PCM already available at the renderer.
3. [Audio processing](rust/src/audio.rs) decodes stereo FLAC, applies Unity or a rate-specific profile, packs PCM and serves WAV ranges. Prepared seeks can spend up to 1.8 seconds getting a range ready. Decoding still begins at the source start. A profile check before discovery catches mismatched rates or block sizes.
4. [FIR handoff](rust/src/queue/fir.rs) addresses an overlap bug. The next request can arrive before the current response finishes. For a distinct queued successor at the same rate, the producer can publish the last 65,536 input frames before sending the final block. A single waiter can wait up to two seconds. The option allows up to 4 MiB of packed output per stream, in addition to working and socket buffers.

**Correctness changed the decision.** In a 24/96 loopback test, we split 60 seconds at aligned and unaligned boundaries, varied reader timing and compared joined PCM with one continuous render. Handoff enabled matched 16/16 comparisons. Disabled matched 8/16. All eight disabled early or near-end overlaps differed. With 4 MiB left to read, the correct response took 45–51 ms to deliver 256 KiB instead of 16–17 ms for the incorrect one. This used a 16,384-frame experiment. The 8,192-frame optimized build separately matched all 16,128,912 bytes in each synthetic overlap, paused-tail and explicit-retry case. A stalled or superseded request can return HTTP 503. Automatic client retry remains unproven.

## Comparing releases

Keep one current build in the quick start. For each release, compare the candidate with the preceding release on the same machine using the same harness. Record the commit, compiler, feature flags, block size, OS, CPU architecture, profile, source depth and sample rate. Keep a fixed reference for long-term trends. If the fixture or metric changes, rerun both sides or start a new series.

### Repeatable Linux loopback test

Build each revision separately with the same target. Set `PREVIOUS` and `CANDIDATE` to absolute binary paths. Start at the candidate repository root with Python 3.10+, FFmpeg, free loopback ports 19013 and 19014 and a clean environment without bridge overrides. Use little-endian Linux.

```bash
set -euo pipefail
src="$PWD/rust"
work=$(mktemp -d)
cd "$work"
python3 -B "$src/bench_profiles.py"
python3 -B "$src/bench.py" --seconds 30 --repeats 5 \
  --binary "previous=$PREVIOUS" --engine previous=embedded \
  --binary "candidate=$CANDIDATE" --engine candidate=embedded > runs.jsonl
python3 -B "$src/bench_report.py" 5 < runs.jsonl > medians.jsonl
```

The [driver](rust/bench.py) generates seeded stereo input with 131 extra frames, alternates order and runs one warmup plus five measured passes. Flat, EQ and FIR cover 16/44.1, 24/44.1 and 24/96. Unity at 24/192 is a software-only control. The [reporter](rust/bench_report.py) rejects incomplete and mismatched comparisons. Verify both labels are present in every case. Compare CPU ms, range, GET time through the WAV header and first 4,096 PCM bytes, sampled peak PSS, processes and threads per case. Keep raw results outside Git. Run the [handoff regression](rust/README.md#optional-fir-history-handoff) separately.

### Release note checklist

Copy this table for each release. Identify the two commits and state whether smaller or larger values are preferable. Keep the software and hardware series separate.

| Workload | Metric | Previous median [range] | Candidate median [range] | Relative change | Correctness |
|---|---|---|---|---|---|
| Loopback 24/96 FIR | CPU ms | — | — | — | PCM hash |
| Loopback 24/96 FIR | Time to first 4 KiB of PCM (ms) | — | — | — | Full length |
| Loopback 24/96 FIR | Peak PSS (KiB) | — | — | — | Same profile |
| Hardware 24/96 Unity | Renderer steady CPU (% core) | — | — | — | Rate and joins |
| Hardware 24/96 Unity | LAN interrupts/s | — | — | — | Errors and drops |

- **Features and compatibility.** State what changed, which options default on, how to revert and any new costs.
- **Performance.** Publish a row per workload with unit, previous and candidate medians, range and relative change. Use `100 × (candidate / previous − 1)`. For a zero baseline report the absolute difference. Mark missing results unmeasured. Preserve negative results.
- **Correctness.** Require matching frame counts, rates and PCM hashes for equivalent processing. Compare joined FIR output against continuous output. Report exclusions, retries, seeks, skips, cancellations and failures separately.
- **Hardware.** Repeat the same local clips in both orders with fixed link settings and one controller. Report steady, join and end CPU separately, LAN bytes, interrupts/s, switches/s, errors, drops, target traffic and memory after idle. Exercise a full album and mixed rates separately. A response header, first body byte, complete transfer, buffered PCM and sound are distinct observations.

The public fixtures reproduce the method for software comparisons. The private music, filters and hardware traces stay out of the repository. The figures above establish workload and continuity results under the stated conditions. They cannot establish energy savings, electrical noise or sound quality.
