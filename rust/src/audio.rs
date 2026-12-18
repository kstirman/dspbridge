use super::*;
use std::{
    fs,
    io::{Cursor, Write},
    process::{Child, Command, Stdio},
};

fn info(b: &[u8; 42]) -> Result<(u32, u32)> {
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
    ensure!(
        frames > 0 && frames * 6 <= u32::MAX as u64 - 36,
        "unknown or oversized length"
    );
    Ok((rate, (frames * 6) as u32))
}
fn header(rate: u32, size: u32) -> Vec<u8> {
    let mut h = b"RIFF".to_vec();
    h.extend((size + 36).to_le_bytes());
    h.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    h.extend(rate.to_le_bytes());
    h.extend((rate * 6).to_le_bytes());
    h.extend(b"\x06\0\x18\0data");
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
struct Pipe {
    children: Vec<Child>,
}
impl Drop for Pipe {
    fn drop(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
impl Read for Pipe {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.children[1].stdout.as_mut().unwrap().read(b)
    }
}
const HISTORY: usize = 65536 * 16;
fn pipeline(
    c: &Config,
    id: &str,
    previous: Option<Arc<Vec<u8>>>,
    mut input: impl Read + Send + 'static,
    rate: u32,
) -> Result<Pipe> {
    let profile = env::var("PROFILE").unwrap_or_else(|_| "unity".into());
    ensure!(
        matches!(profile.as_str(), "unity" | "flat" | "fir"),
        "profile"
    );
    let conf = format!("{profile}-{rate}.yml");
    ensure!(fs::metadata(&conf)?.is_file(), "missing profile");
    let mut p = Pipe { children: vec![] };
    p.children.push(
        Command::new("ffmpeg")
            .args([
                "-nostdin", "-v", "error", "-threads", "1", "-f", "flac", "-i", "pipe:0", "-map",
                "0:a:0", "-f", "f64le", "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut feed = p.children[0].stdin.take().unwrap();
    let mut pcm = p.children[0].stdout.take().unwrap();
    thread::spawn(move || {
        let _ = std::io::copy(&mut input, &mut feed);
        let _ = feed.flush();
    });
    let mut cam = Command::new(env::var("CAMILLA")?);
    cam.arg(conf).stdout(Stdio::piped()).stderr(Stdio::null());
    if profile == "fir" {
        let mut child = cam.stdin(Stdio::piped()).spawn()?;
        let mut dst = child.stdin.take().unwrap();
        p.children.push(child);
        let history = c.queue.clone();
        let key = id.to_owned();
        let primed = previous.is_some();
        thread::spawn(move || {
            let mut ring = vec![0; HISTORY];
            if let Some(previous) = previous {
                if dst.write_all(&previous).is_err() {
                    return;
                }
                ring.copy_from_slice(&previous);
            }
            let mut pos = 0;
            let mut buf = [0; 32768];
            while let Ok(n) = pcm.read(&mut buf) {
                if n == 0 {
                    ring.rotate_left(pos);
                    history.lock().unwrap().save(key, rate, ring);
                    return;
                }
                let first = n.min(HISTORY - pos);
                ring[pos..pos + first].copy_from_slice(&buf[..first]);
                ring[..n - first].copy_from_slice(&buf[first..n]);
                pos = (pos + n) % HISTORY;
                if dst.write_all(&buf[..n]).is_err() {
                    return;
                }
            }
        });
        if primed {
            let skip = 65536 * 6;
            ensure!(
                std::io::copy(&mut p.by_ref().take(skip), &mut std::io::sink())? == skip,
                "history"
            );
        }
    } else {
        p.children.push(cam.stdin(pcm).spawn()?);
    }
    Ok(p)
}
pub fn serve(c: &Config, id: &str, source: &str, range: &str, head: bool) -> Result<ResponseBox> {
    ensure!(c.local_flac(source) || queue::qobuz(source), "origin");
    let mut input = queue::input(c, id, source, head)?;
    let mut b = [0u8; 42];
    input.read_exact(&mut b)?;
    let (rate, size) = info(&b)?;
    if matches!(env::var("PROFILE").as_deref(), Ok("fir" | "flat")) {
        ensure!(rate <= 96000, "comparison rates only");
    }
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
        let previous = c.queue.lock().unwrap().start(id, rate);
        let mut bytes = Cursor::new(header(rate, size)).chain(pipeline(
            c,
            id,
            previous,
            Cursor::new(b).chain(input),
            rate,
        )?);
        ensure!(
            std::io::copy(&mut bytes.by_ref().take(x), &mut std::io::sink())? == x,
            "short seek"
        );
        Box::new(bytes.take(len))
    };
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
    let h = header(96000, 600);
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
