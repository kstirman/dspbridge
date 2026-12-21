//! Opt-in, one-next-track FLAC read-ahead. Share compressed bytes with readers.
use super::*;
use std::{io, sync::Condvar};

const LIMIT: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct State {
    data: Vec<u8>,
    total: usize,
    finished: bool,
}

#[derive(Default)]
pub(super) struct Album {
    state: Mutex<State>,
    ready: Condvar,
}

fn range(response: &ureq::Response, start: usize) -> Result<(usize, usize)> {
    let (span, length) = response
        .header("Content-Range")
        .and_then(|v| v.strip_prefix("bytes "))
        .and_then(|v| v.split_once('/'))
        .context("range")?;
    let (first, last) = span.split_once('-').context("span")?;
    let (last, total) = (last.parse::<usize>()?, length.parse::<usize>()?);
    ensure!(
        response.status() == 206 && first.parse::<usize>()? == start
            && last >= start && last < total,
        "invalid range"
    );
    Ok((last + 1, total))
}

impl Album {
    pub(super) fn fill(self: &Arc<Self>, client: &ureq::Agent, source: &str) {
        let _ = self.download(client, source);
        self.state.lock().unwrap().finished = true;
        self.ready.notify_all();
    }

    fn download(self: &Arc<Self>, client: &ureq::Agent, source: &str) -> Result<()> {
        let res = get(client, source, Some(&format!("bytes=0-{}", LIMIT - 1)))?;
        let (end, total) = range(&res, 0)?;
        ensure!(end <= LIMIT, "oversized prefix");
        self.state.lock().unwrap().data.try_reserve_exact(end)?;
        let mut input = res.into_reader().take(end as u64);
        let mut buf = [0; 32768];
        while Arc::strong_count(self) > 1 {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let mut s = self.state.lock().unwrap();
            s.total = total;
            s.data.extend_from_slice(&buf[..n]);
            if s.data.len() >= 4 {
                ensure!(s.data.starts_with(b"fLaC"), "invalid FLAC");
            }
            drop(s);
            self.ready.notify_all();
        }
        Ok(())
    }

    pub(super) fn reader(self: &Arc<Self>, c: &Config, source: &str) -> Option<Input> {
        let s = self.state.lock().unwrap();
        if s.data.len() < 42 || !s.data.starts_with(b"fLaC") {
            return None;
        }
        Some(Box::new(Reader {
            cache: self.clone(),
            offset: 0,
            client: c.client.clone(),
            source: source.to_owned(),
            tail: None,
        }))
    }
}

struct Reader {
    cache: Arc<Album>,
    offset: usize,
    client: ureq::Agent,
    source: String,
    tail: Option<Input>,
}

impl Reader {
    fn resume(&self, total: usize) -> Result<Input> {
        let res = get(&self.client, &self.source, Some(&format!("bytes={}-", self.offset)))?;
        let (end, size) = range(&res, self.offset)?;
        ensure!(size == total && end == total, "changed remainder");
        Ok(res.into_reader())
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(tail) = &mut self.tail {
            return tail.read(buf);
        }
        let s = self.cache.state.lock().unwrap();
        let s = self.cache.ready.wait_while(s, |s| {
            self.offset == s.data.len() && self.offset < s.total && !s.finished
        }).unwrap();
        if self.offset < s.data.len() {
            let n = buf.len().min(s.data.len() - self.offset);
            buf[..n].copy_from_slice(&s.data[self.offset..self.offset + n]);
            self.offset += n;
            return Ok(n);
        }
        let total = s.total;
        drop(s);
        if self.offset == total {
            return Ok(0);
        }
        // Never wait on the origin before returning already available bytes.
        let mut tail = self.resume(total).map_err(|_| io::Error::other("FLAC continuation"))?;
        let n = tail.read(buf)?;
        self.tail = Some(tail);
        Ok(n)
    }
}
