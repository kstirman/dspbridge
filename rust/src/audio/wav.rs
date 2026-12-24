//! Strict local Studio input. Parse the container separately from decoding PCM.
//! The 64 KiB header budget also bounds work for malformed metadata chunks.
use super::*;
const LIMIT: usize = 65536;
const PCM: [u8; 16] = [1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub rate: u32,
    pub frames: u32,
    width: usize,
    valid: u16,
    offset: usize,
    length: u64,
}
impl Layout {
    // DSD over PCM alternates a marker in both channel high bytes.
    fn reject_dop(self, bytes: &[u8]) -> Result<()> {
        if self.valid < 24 {
            return Ok(());
        }
        let mut run = 0;
        let mut prev = 0;
        for frame in bytes.chunks_exact(2 * self.width) {
            let marker = frame[self.width - 1];
            if matches!(marker, 5 | 250) && frame[2 * self.width - 1] == marker {
                run = if marker == prev { 1 } else { run + 1 };
                ensure!(run < 8, "DoP is unsupported");
                prev = marker;
            } else {
                run = 0;
            }
        }
        Ok(())
    }
    pub(super) fn stride(self) -> u32 {
        if native_depth() && self.valid == 16 {
            4
        } else {
            6
        }
    }
    pub(super) fn decode(
        self,
        mut input: impl Read,
        mut emit: impl FnMut(&[i32], &[i32]) -> Result<()>,
    ) -> Result<()> {
        let mut bytes = vec![0; 4096 * 2 * self.width];
        let mut planes = [[0i32; 4096]; 2];
        let mut remaining = self.frames as usize;
        let width = self.width;
        while remaining > 0 {
            let n = remaining.min(4096);
            let buf = &mut bytes[..n * 2 * width];
            input.read_exact(buf)?;
            self.reject_dop(buf)?;
            for (i, frame) in buf.chunks_exact(2 * width).enumerate() {
                for (dest, sample) in planes.iter_mut().zip(frame.chunks_exact(width)) {
                    let mut word = [0; 4];
                    word[4 - width..].copy_from_slice(sample);
                    let s = i32::from_le_bytes(word);
                    ensure!(
                        s.trailing_zeros() >= 32 - u32::from(self.valid),
                        "nonzero PCM padding"
                    );
                    dest[i] = s;
                }
            }
            emit(&planes[0][..n], &planes[1][..n])?;
            remaining -= n;
        }
        Ok(())
    }
}

fn u16le(b: &[u8]) -> u16 {
    u16::from_le_bytes(b[..2].try_into().unwrap())
}
fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

fn parse(mut r: impl Read, length: u64) -> Result<Layout> {
    let mut hdr = [0; 12];
    r.read_exact(&mut hdr)?;
    ensure!(
        &hdr[..4] == b"RIFF" && &hdr[8..] == b"WAVE" && u64::from(u32le(&hdr[4..])) + 8 == length,
        "WAV container"
    );
    let mut offset = 12;
    let mut fmt = None;
    loop {
        ensure!(offset + 8 <= LIMIT, "oversized WAV header");
        let mut chunk = [0; 8];
        r.read_exact(&mut chunk)?;
        offset += 8;
        let size = u32le(&chunk[4..]) as usize;
        if &chunk[..4] == b"data" {
            let (rate, width, valid) = fmt.context("missing WAV format")?;
            ensure!(
                size > 0 && size % (2 * width) == 0 && offset as u64 + size as u64 == length,
                "WAV data length"
            );
            let frames = (size / (2 * width)) as u32;
            ensure!(
                u64::from(frames) * 6 <= u64::from(u32::MAX) - 36,
                "oversized WAV output"
            );
            return Ok(Layout {
                rate,
                width,
                valid,
                frames,
                offset,
                length,
            });
        }
        ensure!(size <= LIMIT - offset, "oversized WAV chunk");
        let mut data = vec![0; size + (size & 1)];
        r.read_exact(&mut data)?;
        offset += data.len();
        match &chunk[..4] {
            b"fmt " => {
                ensure!(fmt.is_none() && matches!(size, 16 | 18 | 40), "WAV fmt");
                let rate = u32le(&data[4..]);
                let bits = u16le(&data[14..]);
                ensure!(
                    u16le(&data[2..]) == 2
                        && matches!(bits, 16 | 24 | 32)
                        && matches!(rate, 44100 | 48000 | 88200 | 96000 | 176400 | 192000)
                        && u16le(&data[12..]) == bits / 4
                        && u32le(&data[8..]) == rate * u32::from(bits / 4),
                    "unsupported WAV layout"
                );
                let valid = match u16le(&data) {
                    1 if size == 16 || (size == 18 && u16le(&data[16..]) == 0) => bits,
                    0xfffe
                        if size == 40
                            && u16le(&data[16..]) == 22
                            && matches!(u32le(&data[20..]), 0 | 3)
                            && data[24..] == PCM =>
                    {
                        u16le(&data[18..])
                    }
                    _ => anyhow::bail!("integer PCM required"),
                };
                ensure!(
                    bits == valid || (bits == 32 && matches!(valid, 16 | 24)),
                    "WAV valid bits"
                );
                fmt = Some((rate, usize::from(bits / 8), valid));
            }
            b"LIST" | b"JUNK" | b"bext" | b"fact" | b"PAD " => (),
            _ => anyhow::bail!("unsupported WAV chunk"),
        }
    }
}

// A bounded preflight protects the old selection. Never send a command to the
// renderer just to discover whether a relay URL is a real, supported track.
pub(crate) fn open(
    c: &Config,
    source: &str,
    probe: bool,
) -> Result<(Layout, Box<dyn Read + Send>)> {
    ensure!(
        c.transport.relay(c, source).is_some(),
        "untrusted WAV source"
    );
    let mut req = c.client.get(source).set("Accept-Encoding", "identity");
    if probe {
        req = req
            .set("Range", "bytes=0-65535")
            .timeout(Duration::from_millis(1200));
    }
    let res = req
        .call()
        .map_err(|_| anyhow::anyhow!("local WAV unavailable"))?;
    event(
        0,
        if probe {
            "studio_probe_http"
        } else {
            "studio_read_http"
        },
        usize::from(res.status()),
        0,
    );
    ensure!(
        res.header("Content-Encoding")
            .is_none_or(|v| v.eq_ignore_ascii_case("identity"))
            && res.header("Transfer-Encoding").is_none(),
        "WAV encoding"
    );
    let count = res
        .header("Content-Length")
        .context("WAV length")?
        .parse::<u64>()?;
    let length = match res.status() {
        200 if res.header("Content-Range").is_none() => count,
        206 if probe => {
            let (last, total) = res
                .header("Content-Range")
                .and_then(|s| s.strip_prefix("bytes 0-"))
                .and_then(|s| s.split_once('/'))
                .context("WAV range")?;
            let length = total.parse::<u64>()?;
            ensure!(
                count > 0 && count == length.min(LIMIT as u64) && last.parse::<u64>()? == count - 1,
                "WAV range length"
            );
            length
        }
        _ => anyhow::bail!("unexpected WAV response"),
    };
    let mut body = res.into_reader();
    let layout = parse(&mut body, length).inspect_err(|_| event(0, "studio_bad_header", 0, 0))?;
    event(0, "studio_pcm_bits", usize::from(layout.valid), 0);
    if matches!(env::var("PROFILE").as_deref(), Ok("fir" | "flat")) {
        ensure!(layout.rate <= 96000, "unsupported profile rate");
    }
    let mut prefix = vec![0; layout.frames.min(16) as usize * 2 * layout.width];
    body.read_exact(&mut prefix)?;
    layout.reject_dop(&prefix)?;
    Ok((layout, Box::new(Cursor::new(prefix).chain(body))))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse_test(b: &[u8]) -> Result<Layout> {
        parse(b, b.len() as u64)
    }
    #[test]
    fn validate_before_decoding() {
        let mut b = header(44100, 12, 6);
        b.extend([0; 12]);
        assert_eq!(parse_test(&b).unwrap().frames, 2);
        for i in 0..b.len() {
            assert!(parse_test(&b[..i]).is_err());
        }
        for i in [0, 4, 8, 12, 16, 20, 22, 24, 28, 32, 34, 36, 40] {
            let mut bad = b.clone();
            bad[i] ^= 1;
            assert!(parse_test(&bad).is_err(), "{i}");
        }
        let mut junk = b.clone();
        junk.splice(12..12, b"JUNK\x01\0\0\0\x05\0".iter().copied());
        junk[4..8].copy_from_slice(&58u32.to_le_bytes());
        assert_eq!(parse_test(&junk).unwrap().offset, 54);
        junk[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_test(&junk).is_err());
    }
    #[test]
    fn stereo_signed_samples() {
        for width in [2, 3, 4] {
            let layout = Layout {
                width,
                valid: width as u16 * 8,
                rate: 48000,
                frames: 1,
                length: 0,
                offset: 0,
            };
            let mut b = vec![0; 2 * width];
            b[width - 1] = 128;
            b[width..].fill(255);
            layout
                .decode(&b[..], |l, r| {
                    assert_eq!(l, &[i32::MIN]);
                    assert_eq!(r, &[-1i32 << (32 - 8 * width)]);
                    Ok(())
                })
                .unwrap();
            assert!(layout.decode(&b[1..], |_, _| Ok(())).is_err());
        }
    }
}
