use super::*;
use std::{
    fs,
    io::{Cursor, Write},
    process::{Child, Command, Stdio},
};

pub(super) fn native_depth() -> bool {
    env::var("UNITY_NATIVE_DEPTH").as_deref() == Ok("1")
        && env::var("PROFILE").unwrap_or_else(|_| "unity".into()) == "unity"
        && matches!(
            env::var("DSP_ENGINE").as_deref(),
            Ok("embedded" | "oneshot")
        )
}

fn info(b: &[u8; 42]) -> Result<(u32, u32, u32)> {
    ensure!(
        &b[..4] == b"fLaC" && b[4] & 127 == 0 && b[5..8] == [0, 0, 34],
        "FLAC STREAMINFO required"
    );
    let v = u64::from_be_bytes(b[18..26].try_into()?);
    let rate = (v >> 44) as u32;
    let frames = v & 0xfffffffff;
    ensure!(
        ((v >> 41) & 7) == 1
            && matches!((v >> 36) & 31, 15 | 23)
            && matches!(rate, 44100 | 48000 | 88200 | 96000 | 176400 | 192000),
        "unsupported PCM"
    );
    let stride = if native_depth() && (v >> 36) & 31 == 15 {
        4
    } else {
        6
    };
    ensure!(
        frames > 0 && frames * stride <= u32::MAX as u64 - 36,
        "unknown or oversized length"
    );
    Ok((rate, frames as u32, stride as u32))
}
fn header(rate: u32, size: u32, stride: u32) -> Vec<u8> {
    let mut h = b"RIFF".to_vec();
    h.extend((size + 36).to_le_bytes());
    h.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    h.extend(rate.to_le_bytes());
    h.extend((rate * stride).to_le_bytes());
    h.extend((stride as u16).to_le_bytes());
    h.extend(((stride * 4) as u16).to_le_bytes());
    h.extend(b"data");
    h.extend(size.to_le_bytes());
    h
}
fn interval(r: &str, n: u64) -> Result<(u64, u64)> {
    if r.is_empty() {
        return Ok((0, n - 1));
    }
    let (a, b) = r
        .strip_prefix("bytes=")
        .and_then(|s| s.split_once('-'))
        .context("range")?;
    let x = if a.is_empty() {
        n.saturating_sub(b.parse()?)
    } else {
        a.parse()?
    };
    let y = if a.is_empty() || b.is_empty() {
        n - 1
    } else {
        b.parse::<u64>()?.min(n - 1)
    };
    ensure!(x <= y, "range");
    Ok((x, y))
}
#[cfg(feature = "embedded")]
mod embedded;

#[cfg(feature = "embedded")]
pub(crate) fn check_profiles() -> Result<()> {
    let profile = env::var("PROFILE").unwrap_or_else(|_| "unity".into());
    let rates: &[u32] = match profile.as_str() {
        "unity" => &[44100, 48000, 88200, 96000, 176400, 192000],
        "flat" | "fir" => &[44100, 48000, 88200, 96000],
        _ => anyhow::bail!("expected PROFILE=unity, flat or fir"),
    };
    for &rate in rates {
        embedded::check(&profile, rate)
            .with_context(|| format!("check {profile}-{rate}.yml and its filter files"))?;
    }
    eprintln!("Validated {} {profile} profiles", rates.len());
    Ok(())
}
pub(crate) mod seek;
pub(crate) mod wav;

struct Media {
    body: Box<dyn Read + Send>,
    layout: Option<wav::Layout>,
}
fn open_media(c: &Config, id: &str, source: &str, head: bool) -> Result<(Media, u32, u32, u32)> {
    if c.transport.relay(c, source).is_some() {
        let expected = c
            .map
            .lock()
            .unwrap()
            .iter()
            .find(|m| m.link == id && m.source == source)
            .and_then(|m| m.wav)
            .context("missing WAV preflight")?;
        let body: Box<dyn Read + Send> = if head {
            Box::new(std::io::empty())
        } else {
            let (actual, body) = wav::open(c, source, false)?;
            ensure!(actual == expected, "changed WAV format");
            body
        };
        Ok((
            Media {
                body,
                layout: Some(expected),
            },
            expected.rate,
            expected.frames,
            expected.stride(),
        ))
    } else {
        ensure!(c.local_flac(source) || queue::qobuz(source), "origin");
        let mut input = queue::input(c, id, source, head)?;
        let mut b = [0; 42];
        input.read_exact(&mut b)?;
        let (rate, frames, stride) =
            info(&b).inspect_err(|_| event(tag(id), "invalid_flac", 0, 0))?;
        Ok((
            Media {
                body: Box::new(Cursor::new(b).chain(input)),
                layout: None,
            },
            rate,
            frames,
            stride,
        ))
    }
}

struct Pipe(Child);
impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Read for Pipe {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.stdout.as_mut().unwrap().read(b)
    }
}
const BLOCK_FRAMES: usize = if cfg!(feature = "large-blocks") {
    16384
} else {
    8192
};
const HISTORY: usize = 65536 * 16;

// Symphonia requires Sync even for single-owner, non-seekable media.
struct Source<R>(Mutex<R>);
impl<R: Read> Read for Source<R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.get_mut().unwrap().read(b)
    }
}

fn decode_planes(
    input: Media,
    rate: u32,
    frames: u32,
    mut emit: impl FnMut(&[i32], &[i32]) -> Result<()>,
) -> Result<()> {
    use symphonia_bundle_flac::{FlacDecoder, FlacReader};
    use symphonia_core::{
        audio::{AudioBufferRef, Signal},
        codecs::Decoder,
        formats::FormatReader,
        io::{MediaSourceStream, ReadOnlySource},
    };
    if let Some(layout) = input.layout {
        return layout.decode(input.body, emit);
    }
    let source = ReadOnlySource::new(Source(Mutex::new(input.body)));
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut reader = FlacReader::try_new(stream, &Default::default())?;
    let track = reader.default_track().context("missing FLAC track")?;
    let mut decoder = FlacDecoder::try_new(&track.codec_params, &Default::default())?;

    let mut count = 0;
    while count < frames as usize {
        let packet = reader.next_packet()?;
        ensure!(packet.ts() == count as u64, "discontinuous FLAC");
        let AudioBufferRef::S32(block) = decoder.decode(&packet)? else {
            anyhow::bail!("unexpected FLAC sample type");
        };
        ensure!(
            block.spec().rate == rate && block.spec().channels.count() == 2,
            "format changed"
        );
        let n = block.frames();
        ensure!(n > 0 && n <= frames as usize - count, "FLAC frame count");
        emit(block.chan(0), block.chan(1))?;
        count += n;
    }
    Ok(())
}

// Symphonia S32 is left-justified at both source bit depths.
fn normalized(sample: i32) -> f64 {
    sample as f64 / 2147483648.0
}

// Only the external stdin protocol needs interleaved little-endian f64.
fn decode(
    input: Media,
    rate: u32,
    frames: u32,
    mut emit: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut pcm = Vec::new();
    decode_planes(input, rate, frames, |left, right| {
        pcm.clear();
        pcm.reserve(left.len() * 16);
        for (&l, &r) in left.iter().zip(right) {
            pcm.extend_from_slice(&normalized(l).to_le_bytes());
            pcm.extend_from_slice(&normalized(r).to_le_bytes());
        }
        emit(&pcm)
    })
}

fn remember(ring: &mut [u8], pos: &mut usize, data: &[u8]) {
    let n = data.len().min(ring.len());
    let data = &data[data.len() - n..];
    let first = n.min(ring.len() - *pos);
    ring[*pos..*pos + first].copy_from_slice(&data[..first]);
    ring[..n - first].copy_from_slice(&data[first..]);
    *pos = (*pos + n) % ring.len();
}

#[derive(Debug)]
pub(super) struct HistoryUnavailable;
impl std::fmt::Display for HistoryUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FIR history unavailable")
    }
}
impl std::error::Error for HistoryUnavailable {}

fn pipeline(
    c: &Config,
    id: &str,
    seek: bool,
    input: Media,
    rate: u32,
    frames: u32,
    stride: u32,
    discard: usize,
) -> Result<Box<dyn Read + Send>> {
    let profile = env::var("PROFILE").unwrap_or_else(|_| "unity".into());
    ensure!(
        matches!(profile.as_str(), "unity" | "flat" | "fir"),
        "profile"
    );
    let conf = format!("{profile}-{rate}.yml");
    ensure!(fs::metadata(&conf)?.is_file(), "missing profile");
    let prior = || {
        let mut q = c.queue.lock().unwrap();
        if seek {
            q.prior(id, rate)
        } else {
            q.start(id, rate)
        }
    };
    #[cfg(feature = "embedded")]
    if let Ok(engine) = env::var("DSP_ENGINE") {
        if engine == "embedded" || engine == "oneshot" {
            let (previous, completion) = if profile == "fir"
                && engine == "embedded"
                && env::var("FIR_HANDOFF").as_deref() == Ok("1")
            {
                let (history, render) =
                    queue::fir::begin(&c.queue, id, rate, seek, Duration::from_secs(2))
                        .ok_or(HistoryUnavailable)?;
                (history, Some(render))
            } else {
                (prior(), None)
            };
            return embedded::render(
                embedded::Job {
                    input,
                    profile,
                    rate,
                    frames,
                    stride,
                    discard,
                    previous,
                    completion,
                    history: c.queue.clone(),
                    key: id.to_owned(),
                },
                engine == "embedded",
            );
        }
    }
    let previous = prior();
    ensure!(stride == 6, "external engine requires S24");
    ensure!(discard == 0, "embedded seek required");
    let mut p = Pipe(
        Command::new(env::var("CAMILLA")?)
            .arg(conf)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut dst = p.0.stdin.take().unwrap();
    let history = c.queue.clone();
    let key = id.to_owned();
    let fir = profile == "fir";
    let primed = fir && previous.is_some();
    thread::Builder::new().name("flac".into()).spawn(move || {
        let mut ring = fir.then(|| vec![0; HISTORY]);
        let mut pos = 0;
        if let (Some(tail), Some(buf)) = (previous, ring.as_mut()) {
            if dst.write_all(&tail).is_err() {
                return;
            }
            buf.copy_from_slice(&tail);
        }
        let result = decode(input, rate, frames, |pcm| {
            dst.write_all(pcm)?;
            if let Some(buf) = ring.as_mut() {
                remember(buf, &mut pos, pcm);
            }
            Ok(())
        });
        if let (Ok(()), Some(mut buf)) = (result, ring) {
            buf.rotate_left(pos);
            history.lock().unwrap().save(key, rate, buf);
        }
    })?;
    if primed {
        let skip = 65536 * 6;
        ensure!(
            std::io::copy(&mut p.by_ref().take(skip), &mut std::io::sink())? == skip,
            "history"
        );
    }
    Ok(Box::new(p))
}

#[test]
fn tail_wraps_and_replaces() {
    let mut ring = [0; 4];
    let mut pos = 0;
    for data in [&[1, 2, 3][..], &[4, 5], &[6, 7, 8, 9, 10]] {
        remember(&mut ring, &mut pos, data);
        let mut ordered = ring;
        ordered.rotate_left(pos);
        assert_eq!(ordered[3], *data.last().unwrap());
    }
    ring.rotate_left(pos);
    assert_eq!(ring, [7, 8, 9, 10]);
}
struct OutputWatch {
    stream: Box<dyn Read + Send>,
    track: u64,
    sent: u64,
    expected: u64,
    last: std::time::Instant,
}
impl Read for OutputWatch {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let gap = self.last.elapsed().as_millis();
        if gap >= 500 {
            event(self.track, "downstream_read_gap", self.sent as usize, gap);
        }
        let start = std::time::Instant::now();
        let result = self.stream.read(buf);
        self.last = std::time::Instant::now();
        let ms = start.elapsed().as_millis();
        if ms >= 500 {
            event(self.track, "pipeline_wait", self.sent as usize, ms);
        }
        match result {
            Ok(n) => self.sent += n as u64,
            Err(_) => event(self.track, "pipeline_error", self.sent as usize, ms),
        }
        result
    }
}
impl Drop for OutputWatch {
    fn drop(&mut self) {
        event(
            self.track,
            if self.sent == self.expected {
                "pcm_complete"
            } else {
                "pcm_short"
            },
            self.sent as usize,
            0,
        );
    }
}
fn watch(id: &str, len: u64, stream: Box<dyn Read + Send>) -> Box<dyn Read + Send> {
    if !diagnostics() {
        return stream;
    }
    Box::new(OutputWatch {
        track: tag(id),
        stream,
        sent: 0,
        expected: len,
        last: std::time::Instant::now(),
    })
}

pub fn serve(c: &Config, id: &str, source: &str, range: &str, head: bool) -> Result<ResponseBox> {
    if !head && !range.is_empty() {
        if let Some((x, y, n, stream)) = c.seek.lock().unwrap().take(id, range) {
            return response(
                range,
                x,
                y,
                n,
                watch(id, y - x + 1, Box::new(stream.take(y - x + 1))),
            );
        }
    }
    let (input, rate, frames, stride) = open_media(c, id, source, head)?;
    event(tag(id), "source_rate", rate as usize, 0);
    if matches!(env::var("PROFILE").as_deref(), Ok("fir" | "flat")) {
        ensure!(rate <= 96000, "comparison rates only");
    }
    let size = frames * stride;
    let n = size as u64 + 44;
    let Ok((x, y)) = interval(range, n) else {
        return Ok(Response::empty(416)
            .with_header(h("Content-Range", &format!("bytes */{n}")))
            .boxed());
    };
    let len = y - x + 1;
    let stream: Box<dyn Read + Send> = if head {
        Box::new(std::io::empty())
    } else {
        let mut bytes = Cursor::new(header(rate, size, stride))
            .chain(pipeline(c, id, false, input, rate, frames, stride, 0)?);
        ensure!(
            std::io::copy(&mut bytes.by_ref().take(x), &mut std::io::sink())? == x,
            "short seek"
        );
        let body = bytes.take(len);
        if std::env::var("DELIVERY_MODE").as_deref() == Ok("burst") {
            Box::new(Burst {
                body,
                start: std::time::Instant::now(),
                sent: 0,
                per_second: u64::from(rate) * u64::from(stride),
                len,
            })
        } else {
            Box::new(body)
        }
    };
    response(
        range,
        x,
        y,
        n,
        if head { stream } else { watch(id, len, stream) },
    )
}
// Start with two seconds of stereo PCM, then grant one more second at a time.
struct Burst<R> {
    body: R,
    start: std::time::Instant,
    sent: u64,
    per_second: u64,
    len: u64,
}

impl<R: Read> Read for Burst<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.sent == self.len || buf.is_empty() {
            return Ok(0);
        }
        let second = self.sent / self.per_second;
        let due = std::time::Duration::from_secs(second.saturating_sub(1));
        if let Some(delay) = due.checked_sub(self.start.elapsed()) {
            std::thread::sleep(delay);
        }
        let remaining = self.per_second - self.sent % self.per_second;
        let limit = buf.len().min(remaining as usize);
        let count = self.body.read(&mut buf[..limit])?;
        self.sent += count as u64;
        Ok(count)
    }
}

fn response(
    range: &str,
    x: u64,
    y: u64,
    n: u64,
    stream: Box<dyn Read + Send>,
) -> Result<ResponseBox> {
    let len = y - x + 1;
    let mut response = Response::new(
        StatusCode(if range.is_empty() { 200 } else { 206 }),
        vec![
            h("Content-Type", "audio/wav"),
            h("Accept-Ranges", "bytes"),
            h("transferMode.dlna.org", "Streaming"),
        ],
        stream,
        Some(len as usize),
        None,
    )
    .with_chunked_threshold(usize::MAX);
    if !range.is_empty() {
        response.add_header(h("Content-Range", &format!("bytes {x}-{y}/{n}")))
    }
    Ok(response.boxed())
}
#[test]
fn ranges() {
    assert_eq!(interval("bytes=8-", 10).unwrap(), (8, 9));
    assert_eq!(interval("bytes=-4", 10).unwrap(), (6, 9));
    assert!(interval("bytes=10-", 10).is_err());
    assert!(interval("bytes=1-3,5-6", 10).is_err());
}
#[test]
fn wav() {
    let h = header(96000, 600, 6);
    assert_eq!(h.len(), 44);
    assert_eq!(&h[40..], &600u32.to_le_bytes());
}
#[test]
fn formats() {
    let mut b = [0; 42];
    b[..8].copy_from_slice(b"fLaC\0\0\0\x22");
    for (ch, count, ok) in [
        (1, 20, true),
        (0, 20, false),
        (1, 0, false),
        (1, 1 << 30, false),
    ] {
        b[18..26]
            .copy_from_slice(&((44100u64 << 44) | (ch << 41) | (15 << 36) | count).to_be_bytes());
        assert_eq!(info(&b).is_ok(), ok);
    }
}

#[test]
fn native_block_validation() {
    // Single 256-frame stereo silence block, 16 bits. No external tools needed.
    let data: [u8; 56] = [
        102, 76, 97, 67, 128, 0, 0, 34, 1, 0, 1, 0, 0, 0, 0, 0, 4, 56, 10, 196, 66, 240, 0, 0, 1,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 248, 137, 24, 0, 68, 0, 0, 0, 0, 0,
        0, 51, 222,
    ];
    let mut output = Vec::new();
    let media = |bytes: &[u8]| Media {
        body: Box::new(Cursor::new(bytes.to_vec())),
        layout: None,
    };
    decode(media(&data), 44100, 256, |chunk| {
        output.extend_from_slice(chunk);
        Ok(())
    })
    .unwrap();
    assert_eq!(output, vec![0; 256 * 16]);
    for (len, rate, n) in [
        (55, 44100, 256),
        (56, 48000, 256),
        (56, 44100, 255),
        (56, 44100, 257),
    ] {
        assert!(decode(media(&data[..len]), rate, n, |_| Ok(())).is_err());
    }
    assert!(decode(media(&data), 44100, 256, |_| anyhow::bail!("cancelled")).is_err());
}
