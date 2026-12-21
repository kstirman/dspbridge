//! Optional in-process CamillaDSP for the generated stereo profiles.
use super::*;
use camillalib::{
    audiodevice::AudioChunk,
    config::{
        self, CaptureDevice, ConvParameters, FileFormat, Filter, PlaybackDevice, SampleFormat,
    },
    conversions::buffer_to_chunk_rawbytes,
    filters::Pipeline,
    ProcessingParameters,
};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};

const CHUNK: usize = BLOCK_FRAMES;
const INPUT: usize = CHUNK * 16;
const OUTPUT: usize = CHUNK * 6;

pub(super) struct Job {
    pub input: Box<dyn Read + Send>,
    pub profile: String,
    pub rate: u32,
    pub frames: u32,
    pub stride: u32,
    pub discard: usize,
    pub completion: Option<queue::fir::Render>,
    pub previous: Option<Arc<Vec<u8>>>,
    pub history: Arc<Mutex<queue::Queue>>,
    pub key: String,
}

// Use the playback constructor so startup and playback enforce the same format.
pub(super) fn check(profile: &str, rate: u32) -> Result<()> {
    Engine::new(profile, rate).map(drop)
}

struct Engine {
    profile: String,
    rate: u32,
    dsp: Pipeline,
    reusable: bool,
}
impl Engine {
    fn new(profile: &str, rate: u32) -> Result<Self> {
        let cfg = config::load_validate_config(&format!("{profile}-{rate}.yml"))
            .map_err(|_| anyhow::anyhow!("invalid CamillaDSP profile"))?;
        let d = &cfg.devices;
        ensure!(
            d.samplerate == rate as usize
                && d.chunksize == CHUNK
                && d.resampler.is_none()
                && matches!(&d.capture,CaptureDevice::Stdin(dev) if dev.channels==2 && matches!(dev.format,SampleFormat::FLOAT64LE))
                && matches!(
                    d.playback,
                    PlaybackDevice::Stdout {
                        channels: 2,
                        format: SampleFormat::S24LE3
                    }
                )
                && cfg.processors.is_none(),
            "unsupported embedded format"
        );
        // Only reuse the fixed FIR bank or a stateless gain mixer. Rebuild
        // biquads so an old selection can never seed a new one.
        let filters = cfg.filters.iter().flat_map(|bank| bank.values());
        let mut conv = 0;
        let mut reusable = true;
        for f in filters {
            match f {
                Filter::Biquad { .. } if profile == "flat" => reusable = false,
                Filter::Conv {
                    parameters: ConvParameters::Raw(raw),
                    ..
                } if profile == "fir" => {
                    ensure!(
                        matches!(raw.format(), FileFormat::FLOAT64LE)
                            && raw.skip_bytes_lines() == 0
                            && raw.read_bytes_lines() == 0
                            && fs::metadata(&raw.filename)?.len() == (HISTORY / 2) as u64,
                        "FIR length"
                    );
                    conv += 1;
                }
                _ => anyhow::bail!("unsupported embedded filter"),
            }
        }
        if profile == "fir" {
            ensure!(conv == 2, "stereo FIR required");
            let steps = cfg.pipeline.as_ref().context("missing FIR steps")?;
            ensure!(
                steps.len() == 3 && matches!(steps[0], config::PipelineStep::Mixer(_)),
                "FIR pipeline"
            );
            for ch in 0..2 {
                ensure!(
                    matches!(&steps[ch+1], config::PipelineStep::Filter(f)
                    if f.channel==ch && f.names.len()==1 && !f.is_bypassed()),
                    "FIR channel"
                );
            }
        }
        let params = Arc::new(ProcessingParameters::new(&[0.0; 5], &[false; 5]));
        let dsp = Pipeline::from_config(cfg, params);
        Ok(Self {
            profile: profile.to_owned(),
            rate,
            dsp,
            reusable,
        })
    }

    fn chunk(&mut self, data: &[u8], valid: usize) -> camillalib::audiodevice::AudioChunk {
        let input =
            buffer_to_chunk_rawbytes(data, 2, &SampleFormat::FLOAT64LE, valid, &[true, true]);
        self.dsp.process_chunk(input)
    }
}

struct Output {
    blocks: SyncSender<Vec<u8>>,
    recycled: Receiver<Vec<u8>>,
}

// Same sample conversion as CamillaDSP, without a scratch vector per frame
// or encoding padding beyond the end of the track.
fn pack(audio: &AudioChunk, dst: &mut [u8]) {
    use rawsample::Sample;
    let [left, right] = audio.waveforms.as_slice() else {
        unreachable!()
    };
    for ((pair, l), r) in dst.chunks_exact_mut(6).zip(left).zip(right) {
        pair[..3].copy_from_slice(&l.to_s24_3_le().0);
        pair[3..].copy_from_slice(&r.to_s24_3_le().0);
    }
}

// Keep target-specific instructions inside this leaf. Other hosts use the
// normal portable loop even when running the optimized build.
fn convert(dst: &mut [f64], src: &[i32]) {
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    if std::is_x86_feature_detected!("avx2") {
        // SAFETY: the runtime guard checks CPU and OS vector support.
        return unsafe { convert_avx2(dst, src) };
    }
    convert_portable(dst, src);
}

#[inline(always)]
fn convert_portable(dst: &mut [f64], src: &[i32]) {
    for (d, &v) in dst.iter_mut().zip(src) {
        *d = normalized(v);
    }
}

#[cfg(all(feature = "simd", target_arch = "x86_64"))]
#[target_feature(enable = "avx2")]
unsafe fn convert_avx2(dst: &mut [f64], src: &[i32]) {
    convert_portable(dst, src);
}

#[test]
fn normalization_matches_portable() {
    let mut src = vec![i32::MIN, i32::MAX, -1, 0, 1];
    src.extend((0..CHUNK as i32).map(|i| i.wrapping_mul(341125751)));
    for n in [0, 1, 3, 4, 7, 8, 15, CHUNK, src.len()] {
        let mut dst = vec![42.0; n + 2];
        convert(&mut dst[1..=n], &src[..n]);
        assert_eq!(dst[0], 42.0);
        assert_eq!(dst[n + 1], 42.0);
        for (d, &v) in dst[1..=n].iter().zip(&src) {
            assert_eq!(d.to_bits(), normalized(v).to_bits());
        }
    }
}

type Request = (Job, Output);

fn process(job: Job, out: Output, cache: &mut Option<Engine>) -> Result<()> {
    let Job {
        profile,
        rate,
        frames,
        stride,
        mut discard,
        input,
        previous,
        completion,
        history,
        key,
    } = job;
    let existing = cache
        .take()
        .filter(|x| x.rate == rate && x.profile == profile);
    let reused = existing.is_some();
    let mut engine = match existing {
        Some(e) => e,
        None => Engine::new(&profile, rate)?,
    };
    let mut tail = None;
    if profile == "fir" {
        let mut ring = vec![0; HISTORY];
        // A full impulse length replaces all prior overlap and delay state,
        // including the padding on the previous track's last short block.
        if reused || previous.is_some() {
            let prior = previous.as_deref().unwrap_or(&ring);
            for chunk in prior.chunks_exact(INPUT) {
                engine.chunk(chunk, INPUT);
            }
        }
        // Only short tracks need to retain any predecessor bytes.
        if let Some(prior) = previous {
            let keep = HISTORY.saturating_sub(frames as usize * 16);
            ring[..keep].copy_from_slice(&prior[HISTORY - keep..]);
        }
        tail = Some(ring);
    }
    let mut planes = vec![vec![0.0; CHUNK]; 2];
    let mut filled = 0;
    let mut remaining = frames as usize;
    decode_planes(input, rate, frames, |left, right| {
        let mut offset = 0;
        while offset < left.len() {
            let n = (left.len() - offset).min(CHUNK - filled);
            for (plane, src) in planes.iter_mut().zip([left, right]) {
                convert(&mut plane[filled..filled + n], &src[offset..offset + n]);
            }
            filled += n;
            offset += n;
            remaining -= n;
            if filled < CHUNK && remaining != 0 {
                continue;
            }
            // Keep the last impulse length aligned to the original FFT
            // blocks. IIR state, unlike FIR, needs every preceding block.
            if profile == "fir" && discard >= CHUNK + HISTORY / 16 {
                discard -= CHUNK;
                filled = 0;
                continue;
            }
            if let Some(ring) = tail.as_mut() {
                let count = filled.min((HISTORY / 16).saturating_sub(remaining));
                if count > 0 {
                    let start = HISTORY - (remaining + count) * 16;
                    for (frame, i) in ring[start..]
                        .chunks_exact_mut(16)
                        .zip(filled - count..filled)
                    {
                        frame[..8].copy_from_slice(&planes[0][i].to_le_bytes());
                        frame[8..].copy_from_slice(&planes[1][i].to_le_bytes());
                    }
                }
            }
            for plane in &mut planes {
                plane[filled..].fill(0.0);
            }
            // The supported fixed mixer and filters read the waveforms, not
            // input peak metadata. Reuse their output as the next input.
            let audio = engine.dsp.process_chunk(AudioChunk {
                frames: CHUNK,
                channels: 2,
                minval: 0.0,
                maxval: 0.0,
                timestamp: std::time::Instant::now(),
                valid_frames: filled,
                waveforms: std::mem::take(&mut planes),
            });
            ensure!(
                audio.waveforms.len() == 2 && audio.waveforms.iter().all(|p| p.len() == CHUNK),
                "unexpected DSP layout"
            );
            if discard >= CHUNK {
                planes = audio.waveforms;
                discard -= CHUNK;
                filled = 0;
                continue;
            }
            let mut bytes = out
                .recycled
                .try_recv()
                .unwrap_or_else(|_| Vec::with_capacity(OUTPUT));
            bytes.resize(filled * stride as usize, 0);
            if stride == 4 {
                // Unity should only produce exactly representable input samples.
                for (pair, i) in bytes.chunks_exact_mut(4).zip(0..) {
                    for (dst, channel) in pair.chunks_exact_mut(2).zip(&audio.waveforms) {
                        let scaled = channel[i] * 32768.0;
                        let sample = scaled as i16;
                        ensure!(sample as f64 == scaled, "lossy Unity conversion");
                        dst.copy_from_slice(&sample.to_le_bytes());
                    }
                }
            } else {
                pack(&audio, &mut bytes);
            }
            planes = audio.waveforms;
            if remaining == 0 {
                if let Some(ring) = tail.take() {
                    if let Some(render) = &completion {
                        render.publish(ring);
                    } else {
                        history.lock().unwrap().save(key.clone(), rate, ring);
                    }
                }
            }
            out.blocks
                .send(bytes)
                .map_err(|_| anyhow::anyhow!("cancelled"))?;
            filled = 0;
        }
        Ok(())
    })?;
    if engine.reusable {
        *cache = Some(engine);
    }
    Ok(())
}

// Pipeline need not be Send. Keep it on its owner thread. An overlapping
// preload gets independent state instead of waiting for a slow HTTP reader.
static WORKER: Mutex<Option<SyncSender<Request>>> = Mutex::new(None);
fn dispatch(request: Request, persistent: bool) -> Result<()> {
    let mut worker = WORKER.lock().unwrap();
    let mut job = request;
    if persistent {
        if let Some(tx) = worker.as_ref() {
            match tx.try_send(job) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(j)) => {
                    job = j;
                    *worker = None;
                }
                Err(TrySendError::Full(j)) => job = j,
            }
        }
    }
    let (tx, rx) = sync_channel::<Request>(0);
    thread::Builder::new()
        .name("flac-dsp".into())
        .spawn(move || {
            let mut cache = None;
            let _ = process(job.0, job.1, &mut cache);
            while let Ok((job, output)) = rx.recv() {
                let _ = process(job, output, &mut cache);
            }
        })?;
    if persistent && worker.is_none() {
        *worker = Some(tx);
    }
    Ok(())
}

struct Audio {
    blocks: Receiver<Vec<u8>>,
    current: Cursor<Vec<u8>>,
    recycle: SyncSender<Vec<u8>>,
}
impl Read for Audio {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.current.position() == self.current.get_ref().len() as u64 {
            let spent = std::mem::take(self.current.get_mut());
            let _ = self.recycle.try_send(spent);
            self.current = Cursor::new(
                self.blocks
                    .recv()
                    .map_err(|_| std::io::ErrorKind::UnexpectedEof)?,
            );
        }
        self.current.read(buf)
    }
}
pub(super) fn render(job: Job, persistent: bool) -> Result<Box<dyn Read + Send>> {
    // Bound queued output while letting the worker finish before the
    // current HTTP consumer drains the final few seconds.
    let depth = if job.completion.is_some() {
        (4 << 20) / OUTPUT
    } else {
        2
    };
    let (tx, blocks) = sync_channel(depth);
    let (recycle, recycled) = sync_channel(4);
    dispatch(
        (
            job,
            Output {
                blocks: tx,
                recycled,
            },
        ),
        persistent,
    )?;
    let current = Cursor::new(blocks.recv().context("DSP startup failed")?);
    Ok(Box::new(Audio {
        blocks,
        current,
        recycle,
    }))
}
