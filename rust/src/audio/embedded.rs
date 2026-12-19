//! Optional in-process CamillaDSP for the generated stereo profiles.
use super::*;
use camillalib::{
    config::{
        self, CaptureDevice, ConvParameters, FileFormat, Filter, PlaybackDevice, SampleFormat,
    },
    conversions::{buffer_to_chunk_rawbytes, chunk_to_buffer_rawbytes},
    filters::Pipeline,
    ProcessingParameters,
};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};

const CHUNK: usize = 8192;
const INPUT: usize = CHUNK * 16;
const OUTPUT: usize = CHUNK * 6;

pub(super) struct Job {
    pub input: Box<dyn Read + Send>,
    pub profile: String,
    pub rate: u32,
    pub frames: u32,
    pub previous: Option<Arc<Vec<u8>>>,
    pub history: Arc<Mutex<queue::Queue>>,
    pub key: String,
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

type Output = SyncSender<Vec<u8>>;
type Request = (Job, Output);

fn process(job: Job, out: Output, cache: &mut Option<Engine>) -> Result<()> {
    let Job {
        profile,
        rate,
        frames,
        input,
        previous,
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
        let ring = previous
            .as_ref()
            .map_or_else(|| vec![0; HISTORY], |p| p.as_ref().clone());
        // A full impulse length replaces all prior overlap and delay state,
        // including the padding on the previous track's last short block.
        if reused || previous.is_some() {
            for chunk in ring.chunks_exact(INPUT) {
                engine.chunk(chunk, INPUT);
            }
        }
        tail = Some(ring);
    }
    let mut pos = 0;
    let mut buffer = vec![0; INPUT];
    let mut filled = 0;
    let mut remaining = frames as usize * 16;
    decode(input, rate, frames, |mut pcm| {
        if let Some(ring) = tail.as_mut() {
            remember(ring, &mut pos, pcm);
        }
        while !pcm.is_empty() {
            let n = pcm.len().min(INPUT - filled);
            buffer[filled..filled + n].copy_from_slice(&pcm[..n]);
            filled += n;
            pcm = &pcm[n..];
            remaining -= n;
            if filled == INPUT || remaining == 0 {
                buffer[filled..].fill(0);
                let audio = engine.chunk(&buffer, filled);
                let mut bytes = vec![0; OUTPUT];
                let (valid, _) =
                    chunk_to_buffer_rawbytes(&audio, &mut bytes, &SampleFormat::S24LE3);
                bytes.truncate(valid);
                if remaining == 0 {
                    if let Some(mut ring) = tail.take() {
                        ring.rotate_left(pos);
                        history.lock().unwrap().save(key.clone(), rate, ring);
                    }
                }
                out.send(bytes).map_err(|_| anyhow::anyhow!("cancelled"))?;
                filled = 0;
            }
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
}
impl Read for Audio {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.current.position() == self.current.get_ref().len() as u64 {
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
    let (tx, blocks) = sync_channel(2);
    dispatch((job, tx), persistent)?;
    let current = Cursor::new(blocks.recv().context("DSP startup failed")?);
    Ok(Box::new(Audio { blocks, current }))
}
