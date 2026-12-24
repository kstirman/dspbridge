//! Bounded next-track warmup and optional FIR input history.
use super::*;
use std::{io::Cursor, time::Instant};
mod adaptive;
mod album;
#[cfg(feature = "embedded")]
pub(crate) mod fir;

#[derive(Clone)]
struct SharedPrefix(Arc<Vec<u8>>);
impl AsRef<[u8]> for SharedPrefix {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}
type Input = Box<dyn Read + Send>;
const PREFIX: usize = 512 * 1024;
#[derive(Default)]
pub struct Queue {
    #[cfg(feature = "embedded")]
    fir: fir::Handoff,
    pub(crate) confirmed: bool,
    // The current occurrence keeps its original predecessor for range reads.
    current_parent: String,
    current: String,
    next: String,
    previous: String,
    album: Option<(Instant, Arc<album::Album>)>,
    window: Option<(Instant, Arc<adaptive::Window>)>,
    prefix: Option<(Instant, SharedPrefix)>,
    history: VecDeque<(String, u32, Arc<Vec<u8>>)>,
}
impl Queue {
    pub fn accepts(&self, id: &str) -> bool {
        !self.confirmed || (!id.is_empty() && (id == self.current || id == self.next))
    }
    // Reuse a freshly promoted occurrence if a retransmission arrives just
    // after the boundary. The renderer suppresses Next equal to Current.
    pub fn retry_target(&self) -> &str {
        if self.next.is_empty() && !self.current_parent.is_empty() {
            &self.current
        } else {
            &self.next
        }
    }
    pub fn next(&self) -> &str {
        &self.next
    }
    pub fn observe(&mut self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        if id == self.current {
            return true;
        }
        if id != self.next {
            return false;
        }
        self.current_parent = self.current.clone();
        self.current = id.to_owned();
        self.select("", true);
        true
    }
    pub fn stop_prefetch(&mut self) {
        #[cfg(feature = "embedded")]
        self.fir.invalidate(true);
        self.window = None;
        self.album = None;
        if self.confirmed {
            self.prefix = None;
            self.next.clear();
            self.current_parent.clear();
            self.previous.clear();
            self.history.clear();
        }
    }
    pub fn seek_source(&self) -> (String, bool) {
        (
            self.current.clone(),
            !self.next.is_empty() && self.next == self.current,
        )
    }
    pub fn select(&mut self, id: &str, next: bool) {
        #[cfg(feature = "embedded")]
        if !next || self.next != id {
            self.fir.invalidate(!next);
        }
        if !next {
            self.current_parent.clear();
            self.current = id.to_owned();
            self.next.clear();
            self.previous.clear();
            self.history.clear();
            self.window = None;
            self.album = None;
            self.prefix = None;
        } else if self.next != id {
            self.next = id.to_owned();
            self.previous = self.current.clone();
            if self.confirmed {
                self.history.retain(|(k, _, _)| {
                    k == &self.current || k == &self.current_parent || k == &self.next
                });
            }
            self.window = None;
            self.album = None;
            self.prefix = None;
        }
    }
    pub fn start(&mut self, id: &str, rate: u32) -> Option<Arc<Vec<u8>>> {
        if !self.confirmed && id != self.next {
            return None;
        }
        if !self.confirmed {
            self.current = id.to_owned();
        }
        self.prior(id, rate)
    }
    pub fn prior(&self, id: &str, rate: u32) -> Option<Arc<Vec<u8>>> {
        let parent = if self.confirmed && id == self.current {
            &self.current_parent
        } else if id == self.next {
            &self.previous
        } else {
            return None;
        };
        self.history
            .iter()
            .rev()
            .find(|(k, r, _)| k == parent && *r == rate)
            .map(|x| x.2.clone())
    }
    pub fn save(&mut self, id: String, rate: u32, bytes: Vec<u8>) {
        if !self.accepts(&id) {
            return;
        }
        self.history.retain(|(k, _, _)| *k != id);
        self.history.push_back((id, rate, Arc::new(bytes)));
        while self.history.len() > 3 {
            self.history.pop_front();
        }
    }
}
pub fn qobuz(s: &str) -> bool {
    let Ok(u) = Url::parse(s) else { return false };
    let Some(host) = u.host_str() else {
        return false;
    };
    matches!(u.scheme(), "http" | "https")
        && u.port().is_none()
        && u.password().is_none()
        && u.username().is_empty()
        && u.fragment().is_none()
        && (matches!(
            host,
            "streaming-qobuz-std.akamaized.net" | "streaming-qobuz-sec.akamaized.net"
        ) || host.ends_with(".qbz.audio")
            || (host.ends_with(".qobuz.com") && host.starts_with("streaming")))
}
fn get(client: &ureq::Agent, source: &str, range: Option<&str>) -> Result<ureq::Response> {
    let secure;
    let url = if qobuz(source) && source.starts_with("http://") {
        secure = source.replacen("http://", "https://", 1);
        &secure
    } else {
        source
    };
    let mut q = client.get(url).set("Accept-Encoding", "identity");
    if let Some(r) = range {
        q = q.set("Range", r)
    }
    q.call().map_err(|_| anyhow::anyhow!("media fetch"))
}
pub fn warm(c: &Config, id: String, source: String) {
    if adaptive::enabled(c, &source) {
        let mut q = c.queue.lock().unwrap();
        if q.next == id
            && q.window
                .as_ref()
                .is_none_or(|(t, _)| t.elapsed().as_secs() >= 120)
        {
            q.window = None;
            q.window = adaptive::Window::open(&id, &source, true).map(|w| (Instant::now(), w));
        }
        return;
    }
    let (queue, client) = (c.queue.clone(), c.client.clone());
    if c.prefetch
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    let album = if env::var("ALBUM_PREFETCH").as_deref() == Ok("1")
        && (qobuz(&source) || c.addr.ip().is_loopback())
    {
        let mut q = queue.lock().unwrap();
        if q.next != id
            || q.album
                .as_ref()
                .is_some_and(|(t, _)| t.elapsed().as_secs() < 120)
        {
            c.prefetch
                .store(false, std::sync::atomic::Ordering::Release);
            return;
        }
        let cache = Arc::new(album::Album::default());
        q.album = Some((Instant::now(), cache.clone()));
        Some(cache)
    } else {
        None
    };
    let busy = c.prefetch.clone();
    thread::spawn(move || {
        let run = || -> Result<()> {
            let res = get(&client, &source, Some(&format!("bytes=0-{}", PREFIX - 1)))?;
            ensure!(
                res.status() == 206
                    && res
                        .header("Content-Range")
                        .is_some_and(|h| h.starts_with("bytes 0-")),
                "no range"
            );
            let mut data = Vec::new();
            res.into_reader()
                .take(PREFIX as u64)
                .read_to_end(&mut data)?;
            ensure!(data.starts_with(b"fLaC"), "not FLAC");
            let mut q = queue.lock().unwrap();
            if q.next == id {
                q.prefix = Some((Instant::now(), SharedPrefix(Arc::new(data))));
            }
            Ok(())
        };
        if let Some(cache) = album {
            cache.fill(&client, &source);
        } else {
            let _ = run();
        }
        busy.store(false, std::sync::atomic::Ordering::Release);
    });
}
pub fn input(c: &Config, id: &str, source: &str, head: bool) -> Result<Input> {
    if adaptive::enabled(c, source) {
        let window = {
            let mut q = c.queue.lock().unwrap();
            if q.window
                .as_ref()
                .is_some_and(|(t, w)| t.elapsed().as_secs() >= 120 || w.failed())
            {
                q.window = None;
            }
            if q.next == id
                && q.window
                    .as_ref()
                    .is_some_and(|(t, w)| t.elapsed().as_secs() < 120 && !w.failed())
            {
                if head {
                    q.window.as_ref().map(|(_, w)| w.clone())
                } else {
                    q.window.take().map(|(_, w)| w)
                }
            } else {
                None
            }
        };
        if let Some(w) = window.or_else(|| {
            if head {
                None
            } else {
                adaptive::Window::open(id, source, false)
            }
        }) {
            return Ok(w.reader(head));
        }
    }
    let bytes = {
        let q = c.queue.lock().unwrap();
        if let Some((t, cache)) = &q.album {
            if q.next == id && t.elapsed().as_secs() < 120 {
                if let Some(reader) = cache.reader(c, source) {
                    return Ok(reader);
                }
            }
        }
        q.prefix
            .as_ref()
            .filter(|(t, _)| q.next == id && t.elapsed().as_secs() < 120)
            .map(|(_, b)| b.clone())
    };
    if let Some(data) = bytes {
        if head {
            return Ok(Box::new(Cursor::new(data)));
        }
        let offset = data.as_ref().len();
        if offset == PREFIX {
            if let Ok(r) = get(&c.client, source, Some(&format!("bytes={offset}-"))) {
                if r.status() == 206
                    && r.header("Content-Range")
                        .is_some_and(|v| v.starts_with(&format!("bytes {offset}-")))
                {
                    return Ok(Box::new(Cursor::new(data).chain(r.into_reader())));
                }
                if r.status() == 200 {
                    return Ok(r.into_reader());
                }
            }
        }
    }
    let r = get(&c.client, source, None)?;
    ensure!(r.status() == 200, "source status");
    Ok(r.into_reader())
}
#[test]
fn cdn() {
    for s in [
        "https://streaming-qobuz-sec.akamaized.net/a?x=1&y=2",
        "https://a.qbz.audio/t",
        "http://streaming-qobuz-std.akamaized.net/f",
    ] {
        assert!(qobuz(s))
    }
    for s in [
        "https://foo.akamaized.net/a",
        "https://a.qbz.audio.invalid/a",
        "https://a.qbz.audio:9010/a",
        "https://foo@a.qbz.audio/x",
        "file:///etc/hosts",
    ] {
        assert!(!qobuz(s))
    }
}
#[test]
fn history() {
    let mut q = Queue::default();
    q.select("a", false);
    q.select("b", true);
    q.save("a".into(), 44100, vec![1]);
    assert!(q.start("b", 48000).is_none());
    assert_eq!(q.start("b", 44100).unwrap()[0], 1);
    q.select("", true);
    assert!(q.start("b", 44100).is_none());
}
