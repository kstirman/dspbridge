//! One consumer per rolling window. The producer never holds the queue while doing I/O.
use super::*;
use std::{
    io,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Condvar,
    },
};

const CAP: usize = 64 * 1024 * 1024;
const VERIFY: usize = 4096;
const RETRIES: usize = 3;
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

pub(super) fn enabled(c: &Config, source: &str) -> bool {
    env::var("ALBUM_PREFETCH").as_deref() == Ok("adaptive")
        && (qobuz(source) || c.addr.ip().is_loopback())
}

fn target(header: &[u8], total: usize, seconds: usize) -> usize {
    let v = u64::from_be_bytes(header[18..26].try_into().unwrap());
    let rate = v >> 44;
    let frames = v & 0xfffffffff;
    if frames == 0 || rate == 0 || total == 0 {
        return 8 * 1024 * 1024;
    }
    ((total as u128 * rate as u128 * seconds as u128 / frames as u128).clamp(65536, CAP as u128)
        as usize)
        .min(total)
}

#[derive(Default)]
struct State {
    bytes: VecDeque<u8>,
    done: bool,
    failed: bool,
    goal: usize,
    boost: bool,
    header: Vec<u8>,
    total: usize,
}

pub(super) struct Window {
    tag: u64,
    state: Mutex<State>,
    ready: Condvar,
}

impl Drop for Window {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Window {
    pub(super) fn open(id: &str, source: &str, next: bool) -> Option<Arc<Self>> {
        let tag = crate::tag(id);
        if ACTIVE.fetch_add(1, Ordering::AcqRel) >= 3 {
            ACTIVE.fetch_sub(1, Ordering::AcqRel);
            event(tag, "window_limit", 0, 0);
            return None;
        }
        let win = Arc::new(Self {
            tag,
            state: Mutex::new(State {
                goal: 65536,
                ..Default::default()
            }),
            ready: Condvar::new(),
        });
        static CLIENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let (client, url, task) = (
            CLIENT.get_or_init(|| timed_agent(4)).clone(),
            source.to_owned(),
            win.clone(),
        );
        event(tag, if next { "warm_next" } else { "current_fetch" }, 0, 0);
        thread::Builder::new()
            .name("flac-window".into())
            .spawn(move || {
                let ok = task.fetch(&client, &url);
                let mut s = task.state.lock().unwrap();
                s.done = true;
                s.failed = !ok;
                event(
                    tag,
                    if ok {
                        "origin_complete"
                    } else {
                        "origin_failed"
                    },
                    s.bytes.len(),
                    0,
                );
                task.ready.notify_all();
            })
            .ok()?;
        Some(win)
    }

    fn fetch(self: &Arc<Self>, client: &ureq::Agent, url: &str) -> bool {
        let secure;
        let url = if qobuz(url) && url.starts_with("http://") {
            secure = url.replacen("http://", "https://", 1);
            &secure
        } else {
            url
        };
        let mut at = 0usize;
        let mut total = None;
        let mut validator = None::<String>;
        let mut tail = Vec::new();
        let mut attempts = 0;
        let mut sample = Instant::now();
        let mut first_full = true;
        let mut buf = [0u8; 32768];
        loop {
            if Arc::strong_count(self) == 1 {
                event(self.tag, "cancelled", at, 0);
                return true;
            }
            if attempts > 0 {
                if attempts > RETRIES {
                    return false;
                }
                event(self.tag, "retry", at, attempts as u128);
                thread::sleep(Duration::from_millis([250, 750, 2000][attempts - 1]));
                if Arc::strong_count(self) == 1 {
                    return true;
                }
            }
            let start = at - tail.len();
            let mut request = client.get(url).set("Accept-Encoding", "identity");
            // No whole-response deadline: a full reader window deliberately pauses the socket.
            if at > 0 {
                request = request.set("Range", &format!("bytes={start}-"));
                if let Some(v) = &validator {
                    request = request.set("If-Range", v);
                }
            }
            let then = Instant::now();
            let res = match request.call() {
                Ok(r) => r,
                Err(ureq::Error::Status(code, _)) => {
                    event(
                        self.tag,
                        "http_error",
                        code as usize,
                        then.elapsed().as_millis(),
                    );
                    if !matches!(code, 408 | 500 | 502 | 503 | 504) {
                        return false;
                    }
                    attempts += 1;
                    continue;
                }
                Err(_) => {
                    event(self.tag, "connect_failed", at, then.elapsed().as_millis());
                    attempts += 1;
                    continue;
                }
            };
            event(
                self.tag,
                "http_response",
                res.status() as usize,
                then.elapsed().as_millis(),
            );
            let etag = res
                .header("ETag")
                .filter(|v| v.starts_with('"'))
                .map(str::to_owned);
            if res
                .header("Content-Encoding")
                .is_some_and(|v| !v.eq_ignore_ascii_case("identity"))
            {
                event(self.tag, "unexpected_encoding", at, 0);
                return false;
            }
            if at == 0 {
                if res.status() != 200 {
                    return false;
                }
                total = res
                    .header("Content-Length")
                    .and_then(|v| v.parse::<usize>().ok());
                validator = etag;
            } else {
                let Some(size) = total else { return false };
                let span = format!("bytes {start}-{}/{size}", size - 1);
                if res.status() != 206
                    || res.header("Content-Range") != Some(span.as_str())
                    || (validator.is_some() && validator != etag)
                {
                    event(self.tag, "resume_rejected", at, 0);
                    return false;
                }
            }
            let mut input = res.into_reader();
            if at > 0 {
                if input.read_exact(&mut buf[..tail.len()]).is_err() {
                    attempts += 1;
                    continue;
                }
                if buf[..tail.len()] != tail[..] {
                    event(self.tag, "identity_changed", at, 0);
                    return false;
                }
                event(self.tag, "resumed", at, then.elapsed().as_millis());
            }
            loop {
                let available = {
                    let mut s = self.state.lock().unwrap();
                    if s.bytes.len() >= s.goal && first_full {
                        first_full = false;
                        event(
                            self.tag,
                            "window_full",
                            s.bytes.len(),
                            sample.elapsed().as_millis(),
                        );
                        sample = Instant::now();
                    }
                    while s.bytes.len() >= s.goal && Arc::strong_count(self) > 1 {
                        s = self
                            .ready
                            .wait_timeout(s, Duration::from_millis(250))
                            .unwrap()
                            .0;
                    }
                    if Arc::strong_count(self) == 1 {
                        event(self.tag, "cancelled", at, 0);
                        return true;
                    }
                    s.goal - s.bytes.len()
                };
                let t = Instant::now();
                let n = match input.read(&mut buf[..available.min(32768)]) {
                    Ok(0) if total.is_none() => return true,
                    Ok(0) | Err(_) => {
                        event(self.tag, "origin_break", at, t.elapsed().as_millis());
                        break;
                    }
                    Ok(n) => n,
                };
                if total.is_some_and(|size| n > size - at) {
                    return false;
                }
                at += n;
                if n >= VERIFY {
                    tail.clear();
                    tail.extend_from_slice(&buf[n - VERIFY..n]);
                } else {
                    tail.drain(..(tail.len() + n).saturating_sub(VERIFY));
                    tail.extend_from_slice(&buf[..n]);
                }
                let mut s = self.state.lock().unwrap();
                if s.header.len() < 42 {
                    let k = n.min(42 - s.header.len());
                    s.header.extend_from_slice(&buf[..k]);
                    if s.header.len() == 42 {
                        if !s.header.starts_with(b"fLaC") {
                            return false;
                        }
                        s.total = total.unwrap_or(0);
                        s.goal = target(&s.header, s.total, 120);
                        event(self.tag, "target_120s", s.goal, 0);
                    }
                }
                if t.elapsed() >= Duration::from_millis(500) {
                    event(
                        self.tag,
                        "origin_slow",
                        s.bytes.len(),
                        t.elapsed().as_millis(),
                    );
                    s.boost = true;
                }
                if (attempts > 0 || s.boost) && s.header.len() == 42 {
                    let raised = target(&s.header, s.total, 300);
                    if raised > s.goal {
                        s.goal = raised;
                        event(self.tag, "target_300s", s.goal, 0);
                    }
                }
                s.bytes.extend(&buf[..n]);
                if sample.elapsed() >= Duration::from_secs(5)
                    || (s.bytes.len() == s.goal && sample.elapsed() >= Duration::from_secs(1))
                {
                    event(
                        self.tag,
                        "buffer_bytes",
                        s.bytes.len(),
                        sample.elapsed().as_millis(),
                    );
                    sample = Instant::now();
                }
                self.ready.notify_all();
                if total == Some(at) {
                    return true;
                }
            }
            if at > 0 && total.is_none() {
                return false;
            }
            attempts += 1;
        }
    }

    pub(super) fn failed(&self) -> bool {
        self.state.lock().unwrap().failed
    }
    pub(super) fn reader(self: Arc<Self>, head: bool) -> Input {
        Box::new(Consumer {
            win: self,
            head,
            pos: 0,
        })
    }
}

struct Consumer {
    win: Arc<Window>,
    head: bool,
    pos: usize,
}
impl Read for Consumer {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let t = Instant::now();
        let mut s = self.win.state.lock().unwrap();
        if self.pos == 0 {
            event(self.win.tag, "buffer_at_open", s.bytes.len(), 0);
        }
        while (if self.head {
            s.header.len() < 42
        } else {
            s.bytes.is_empty()
        }) && !s.done
        {
            let (next, status) = self
                .win
                .ready
                .wait_timeout(s, Duration::from_millis(500))
                .unwrap();
            s = next;
            if status.timed_out() {
                s.boost = true;
                event(
                    self.win.tag,
                    if self.pos == 0 {
                        "startup_wait"
                    } else {
                        "buffer_empty"
                    },
                    self.pos,
                    t.elapsed().as_millis(),
                );
            }
        }
        if s.bytes.is_empty() && s.failed {
            return Err(io::Error::other("source unavailable"));
        }
        let n = if self.head {
            let n = buf.len().min(s.header.len().saturating_sub(self.pos));
            for (dst, v) in buf.iter_mut().zip(s.header.iter().skip(self.pos)) {
                *dst = *v;
            }
            n
        } else {
            s.bytes.read(buf)?
        };
        self.pos += n;
        self.win.ready.notify_all();
        Ok(n)
    }
}

#[test]
fn sizing() {
    let mut h = [0; 42];
    h[18..26].copy_from_slice(&((48000u64 << 44) | (48000 * 600u64)).to_be_bytes());
    assert_eq!(target(&h, 60_000_000, 120), 12_000_000);
    assert_eq!(target(&h, 60_000_000, 300), 30_000_000);
    assert_eq!(target(&h, 600_000_000, 300), CAP);
}
