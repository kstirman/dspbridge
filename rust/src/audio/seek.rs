//! Give the renderer a ready WAV range before asking it to discard its buffer.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Sender};

#[derive(Default)]
pub(crate) struct State {
    epoch: u64,
    preparing: bool,
    cancel: Option<Arc<AtomicBool>>,
    ready: Option<Ready>,
}

struct Ready {
    id: String,
    start: u64,
    total: u64,
    stream: Box<dyn Read + Send>,
    // Dropping this sender releases the expiry thread immediately.
    _lease: Sender<()>,
}

impl State {
    pub(crate) fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.ready = None;
    }

    pub(super) fn take(
        &mut self,
        id: &str,
        range: &str,
    ) -> Option<(u64, u64, u64, Box<dyn Read + Send>)> {
        let entry = self.ready.as_ref()?;
        let (x, y) = interval(range, entry.total).ok()?;
        if id != entry.id || x != entry.start {
            return None;
        }
        let entry = self.ready.take()?;
        Some((x, y, entry.total, entry.stream))
    }
}

fn seconds(target: &str) -> Option<u64> {
    let mut fields = target.split(':');
    let h = fields.next()?.parse::<u64>().ok()?;
    let m = fields.next()?.parse::<u64>().ok()?;
    let s = fields.next()?.parse::<u64>().ok()?;
    if fields.next().is_some() || h > 24 || m >= 60 || s >= 60 {
        return None;
    }
    Some(h * 3600 + m * 60 + s)
}

// Stop speculative decoding on the next read after cancellation or timeout.
// A read already waiting on the source still has the HTTP read deadline.
struct Pending(Box<dyn Read + Send>, Arc<AtomicBool>);
impl Read for Pending {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.1.load(Ordering::Acquire) {
            return Err(std::io::ErrorKind::ConnectionAborted.into());
        }
        self.0.read(buf)
    }
}
fn render(
    c: &Config,
    id: String,
    source: String,
    sec: u64,
    lease: Sender<()>,
    cancel: Arc<AtomicBool>,
) -> Result<Ready> {
    let mut input = Pending(queue::input(c, &id, &source, false)?, cancel);
    let mut b = [0; 42];
    input.read_exact(&mut b)?;
    let (rate, frames, stride) = info(&b)?;
    if matches!(env::var("PROFILE").as_deref(), Ok("fir" | "flat")) {
        ensure!(rate <= 96000, "comparison rates only");
    }
    let size = frames * stride;
    let skip = sec * rate as u64 * stride as u64;
    ensure!(skip < size as u64, "past end");
    let previous = c.queue.lock().unwrap().prior(&id, rate);
    let discard = (skip / stride as u64) as usize / BLOCK_FRAMES * BLOCK_FRAMES;
    let partial = skip - discard as u64 * stride as u64;
    let mut stream = pipeline(
        c,
        &id,
        previous,
        Cursor::new(b).chain(input),
        rate,
        frames,
        stride,
        discard,
    )?;
    ensure!(
        std::io::copy(&mut stream.by_ref().take(partial), &mut std::io::sink())? == partial,
        "short seek"
    );
    Ok(Ready {
        id,
        start: 44 + skip,
        total: 44 + size as u64,
        stream,
        _lease: lease,
    })
}

// A renderer may already be downloading the successor while its predecessor
// is still playing. The most recent HTTP reader then identifies the wrong song.
fn playing(c: &Config) -> Option<String> {
    let req = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:GetPositionInfo xmlns:u="urn:schemas-upnp-org:service:AVTransport:1"><InstanceID>0</InstanceID></u:GetPositionInfo></s:Body></s:Envelope>"#;
    let res = c
        .client
        .post(&format!("http://{}/AVTransport/control", c.target))
        .set("Content-Type", "text/xml; charset=utf-8")
        .set(
            "SOAPAction",
            r#""urn:schemas-upnp-org:service:AVTransport:1#GetPositionInfo""#,
        )
        .timeout(Duration::from_millis(200))
        .send_string(req)
        .ok()?;
    let doc = xmltree::Element::parse(res.into_reader().take(1048576)).ok()?;
    let uri = doc
        .get_child("Body")?
        .get_child("GetPositionInfoResponse")?
        .get_child("TrackURI")?
        .get_text()?;
    Some(uri.into_owned())
}

// Keep one speculative render at most. Never hold a queue lock during I/O.
// A newer seek, Stop or track replacement supersedes a delayed command.
pub(crate) fn prepare(c: &Arc<Config>, target: &str, peer: Ipv4Addr) -> Result<()> {
    let epoch = {
        let mut s = c.seek.lock().unwrap();
        s.invalidate();
        s.epoch
    };
    let Some(sec) = seconds(target) else {
        return Ok(());
    };
    let (mut id, overlap) = c.queue.lock().unwrap().seek_source();
    if overlap {
        let Some(current) = playing(c) else {
            return Ok(());
        };
        id = current;
    }
    let Some(source) = c
        .map
        .lock()
        .unwrap()
        .iter()
        .find(|e| e.link == id && e.owner == peer)
        .map(|e| e.source.clone())
    else {
        return Ok(());
    };
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut s = c.seek.lock().unwrap();
        ensure!(s.epoch == epoch, "superseded");
        if s.preparing {
            return Ok(());
        }
        s.preparing = true;
        s.cancel = Some(cancel.clone());
    }
    let (tx, rx) = sync_channel(0);
    let shared = c.clone();
    let task = thread::Builder::new().name("seek".into()).spawn(move || {
        let (lease, done) = channel();
        let ready = render(&shared, id, source, sec, lease, cancel);
        shared.seek.lock().unwrap().preparing = false;
        if let Ok(entry) = ready {
            if tx.send(entry).is_ok() {
                let _ = done.recv_timeout(Duration::from_secs(3));
                let mut s = shared.seek.lock().unwrap();
                if s.epoch == epoch {
                    s.ready = None;
                }
            }
        }
    });
    if task.is_err() {
        let mut s = c.seek.lock().unwrap();
        s.preparing = false;
        ensure!(s.epoch == epoch, "superseded");
        s.invalidate();
        return Ok(());
    }
    let ready = rx.recv_timeout(Duration::from_millis(1800)).ok();
    let mut s = c.seek.lock().unwrap();
    ensure!(s.epoch == epoch, "superseded");
    if ready.is_none() {
        s.invalidate();
    } else {
        s.cancel = None;
        s.ready = ready;
    }
    Ok(())
}

#[test]
fn integer_time() {
    assert_eq!(seconds("0:01:22"), Some(82));
    for t in ["1:60:00", "1:00:60", "0:00:02.8", "1:02", "1:02:03:04"] {
        assert_eq!(seconds(t), None);
    }
}

#[test]
fn prepared_range_is_exact_and_single_use() {
    let (lease, done) = channel();
    let mut state = State {
        ready: Some(Ready {
            id: "one".into(),
            start: 44,
            total: 56,
            stream: Box::new(Cursor::new(vec![1u8; 12])),
            _lease: lease,
        }),
        ..Default::default()
    };
    assert!(state.take("two", "bytes=44-").is_none());
    assert!(state.take("one", "bytes=45-").is_none());
    assert!(state.take("one", "bytes=99-").is_none());
    let (x, y, n, _stream) = state.take("one", "bytes=44-46").unwrap();
    assert_eq!((x, y, n), (44, 46, 56));
    assert!(state.take("one", "bytes=44-").is_none());
    assert!(done.recv().is_err());
}

#[test]
fn invalidation_cancels_pending_input() {
    let flag = Arc::new(AtomicBool::new(false));
    let mut input = Pending(Box::new(Cursor::new([1, 2])), flag.clone());
    let mut s = State {
        cancel: Some(flag),
        ..Default::default()
    };
    assert_eq!(input.read(&mut [0]).unwrap(), 1);
    s.invalidate();
    assert_eq!(
        input.read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::ConnectionAborted
    );
}
