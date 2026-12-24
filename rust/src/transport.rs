//! Optional confirmed transport. Serialize mutations and bounded selection checks.
//! A track URL identifies one accepted occurrence, not a download or a file.
use super::*;
mod ownership;
pub(crate) use ownership::Caller;
use std::fs::File;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Condvar;
use std::time::Instant;
use xmltree::{Element, XMLNode};

#[derive(Default)]
pub struct State {
    pub enabled: bool,
    owner: ownership::Ownership,
    serial: Mutex<()>,
    revision: AtomicUsize,
    pending: Mutex<Option<String>>,
    changed: Condvar,
    lock_path: Option<std::path::PathBuf>,
}
impl State {
    pub fn configured() -> Result<Self> {
        let enabled = env::var("CONFIRM_TRANSPORT").as_deref() == Ok("1");
        if !enabled {
            ensure!(
                env::var_os("AUDIRVANA_PORT").is_none(),
                "Studio requires confirmed transport"
            );
            return Ok(Self::default());
        }
        ensure!(
            env::var("BYPASS").as_deref() != Ok("1"),
            "confirmed transport requires processing"
        );
        let lock_path = env::var_os("TRANSPORT_LOCK").map(std::path::PathBuf::from);
        if let Some(path) = &lock_path {
            ensure!(path.is_absolute(), "transport lock must be absolute");
            let f = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            ensure!(
                f.metadata()?.is_file(),
                "transport lock must be a regular file"
            );
        }
        Ok(Self {
            enabled,
            owner: ownership::Ownership::configured(enabled, lock_path.is_some())?,
            lock_path,
            ..Default::default()
        })
    }
    fn shared(&self) -> Result<Option<File>> {
        let Some(path) = &self.lock_path else {
            return Ok(None);
        };
        let file = File::options().read(true).write(true).open(path)?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(std::fs::TryLockError::WouldBlock)
                    if start.elapsed() < Duration::from_secs(3) =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                _ => anyhow::bail!("renderer busy"),
            }
        }
    }
    // A fast renderer can start a pull before the setter's SOAP reply arrives.
    // Wait only for this specific new link. Never stall the previous reader.
    pub fn await_commit(&self, c: &Config, id: &str) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let (pending, _) = self
            .changed
            .wait_timeout_while(self.pending.lock().unwrap(), Duration::from_secs(2), |p| {
                p.as_deref() == Some(id)
            })
            .unwrap();
        ensure!(
            pending.as_deref() != Some(id) && c.queue.lock().unwrap().accepts(id),
            "unconfirmed media"
        );
        Ok(())
    }
}

fn action(doc: &Element) -> Result<&Element> {
    doc.get_child("Body")
        .and_then(|b| b.children.iter().find_map(XMLNode::as_element))
        .context("SOAP")
}
fn value(e: &Element, name: &str) -> String {
    e.get_child(name)
        .and_then(Element::get_text)
        .unwrap_or_default()
        .into_owned()
}

// Never consult the display snapshot for a playback decision.
fn observe(c: &Config) -> Result<String> {
    let id = audio::seek::playing(c)
        .filter(|id| !id.is_empty() && id != "NOT_IMPLEMENTED")
        .or_else(|| media(c, false))
        .context("renderer position unavailable")?;
    ensure!(
        c.queue.lock().unwrap().observe(&id),
        "unknown renderer selection"
    );
    Ok(id)
}

struct Selection {
    wav: Option<audio::wav::Layout>,
    next: bool,
    link: String,
    source: String,
}
impl Selection {
    fn new(
        c: &Config,
        doc: &mut Element,
        next: bool,
        profile: &str,
        agent: &str,
        peer: Ipv4Addr,
        wav: Option<audio::wav::Layout>,
    ) -> Result<Self> {
        let field = if next { "NextURI" } else { "CurrentURI" };
        let source = value(action(doc)?, field);
        if source.is_empty() {
            ensure!(
                next && action(doc)?.get_child(field).is_some(),
                "empty current"
            );
            return Ok(Self {
                wav,
                next,
                link: String::new(),
                source,
            });
        }
        ensure!(
            wav.is_some() || c.local_flac(&source) || queue::qobuz(&source),
            "unsupported origin"
        );
        let label = if wav.is_some() {
            match profile {
                "unity" => "aux-",
                "fir" => "afx-",
                "flat" => "anx-",
                _ => "",
            }
        } else {
            control::marker(profile, agent, queue::qobuz(&source))
        };
        if next {
            let queued = c.queue.lock().unwrap().retry_target().to_owned();
            if c.map
                .lock()
                .unwrap()
                .iter()
                .any(|m| m.source == source && m.link == queued && m.owner == peer && m.wav == wav)
            {
                control::transform(doc, &source, &queued, true)?;
                return Ok(Self {
                    wav,
                    next,
                    link: queued,
                    source,
                });
            }
        }
        let uuid = std::fs::read_to_string("/proc/sys/kernel/random/uuid")?;
        let link = format!("http://{}/audio/{}{}.wav", c.addr, label, uuid.trim());
        control::transform(doc, &source, &link, true)?;
        Ok(Self {
            wav,
            next,
            link,
            source,
        })
    }
    fn commit(self, c: &Config, peer: Ipv4Addr, caller: &Caller) {
        if !self.link.is_empty() {
            let mut map = c.map.lock().unwrap();
            let q = c.queue.lock().unwrap();
            if self.next && q.accepts(&self.link) {
                return;
            }
            if map.len() >= 64 {
                if let Some(i) = map.iter().position(|m| !q.accepts(&m.link)) {
                    map.remove(i);
                }
            }
            map.push_back(control::Mapping {
                link: self.link.clone(),
                source: self.source.clone(),
                owner: peer,
                caller: Some(caller.clone()),
                wav: self.wav,
                issued: Instant::now(),
            });
        }
        c.queue.lock().unwrap().select(&self.link, self.next);
        event(
            tag(&self.link),
            if self.next {
                "controller_next"
            } else {
                "controller_current"
            },
            0,
            0,
        );
        if self.next && self.wav.is_none() && !self.link.is_empty() {
            queue::warm(c, self.link, self.source)
        }
    }
}

type Reply = std::result::Result<ureq::Response, ureq::Error>;
// A lost acknowledgement must never cause a second write. Reconcile only
// with an exact occurrence link from the physical renderer.
fn media(c: &Config, next: bool) -> Option<String> {
    let req = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:GetMediaInfo xmlns:u="urn:schemas-upnp-org:service:AVTransport:1"><InstanceID>0</InstanceID></u:GetMediaInfo></s:Body></s:Envelope>"#;
    let res = c
        .client
        .post(&format!("http://{}/AVTransport/control", c.target))
        .set("Content-Type", "text/xml; charset=utf-8")
        .set(
            "SOAPAction",
            r#""urn:schemas-upnp-org:service:AVTransport:1#GetMediaInfo""#,
        )
        .timeout(Duration::from_millis(350))
        .send_string(req);
    let doc = Element::parse(res.ok()?.into_reader().take(1048576)).ok()?;
    let a = action(&doc).ok()?;
    (a.name == "GetMediaInfoResponse")
        .then(|| value(a, if next { "NextURI" } else { "CurrentURI" }))
}

pub fn submit(
    c: &Arc<Config>,
    req: ureq::Request,
    mut doc: Element,
    peer: Ipv4Addr,
    profile: &str,
    agent: &str,
) -> Result<Reply> {
    let a = action(&doc)?;
    let name = a.name.clone();
    let seek = name == "Seek";
    let stop = name == "Stop";
    let current = name == "SetAVTransportURI";
    let next = name == "SetNextAVTransportURI";
    let prepare = seek
        && value(a, "Unit") == "REL_TIME"
        && env::var("PREPARE_SEEK").as_deref() == Ok("1")
        && env::var("DSP_ENGINE").as_deref() == Ok("embedded");
    let caller = Caller::new(peer, agent);
    let guarded = c.transport.guarded();
    if !current {
        ensure!(c.transport.owner.owns_here(&caller), "inactive controller")
    }
    // A prepared seek holds both locks. Only this output's matching caller
    // can supersede its own seek early. Recheck the shared owner at dispatch.
    if guarded && (stop || seek) {
        c.transport.revision.fetch_add(1, Ordering::AcqRel);
    }
    // Guarded sessions serialize the bounded header check with selection. An
    // invalid or stale request must never cancel another controller's seek.
    let serial = || c.transport.serial.lock().unwrap();
    let mut guard = guarded.then(serial);
    let mut shared = None;
    if guarded {
        shared = c.transport.shared()?;
        if !current {
            c.transport.owner.check(&mut shared, &caller)?;
        }
    }
    let wav = if current || next {
        ownership::preflight(c, &caller, a, next)?
    } else {
        None
    };
    // Keep eager cancellation for unguarded transport.
    let ticket = if seek || stop || current {
        let n = c
            .transport
            .revision
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        c.seek.lock().unwrap().invalidate();
        n
    } else {
        0
    };
    if !guarded {
        guard = Some(serial());
        shared = c.transport.shared()?;
    }
    let _serial = guard;
    let valid = || c.transport.revision.load(Ordering::Acquire) == ticket;
    let ambiguous = next && !c.queue.lock().unwrap().next().is_empty();
    if next || seek {
        let id = observe(c)?;
        if prepare {
            ensure!(valid(), "superseded seek");
            audio::seek::prepare(c, &value(a, "Target"), peer)?;
            if observe(c).ok().as_deref() != Some(id.as_str()) || !valid() {
                c.seek.lock().unwrap().invalidate();
                anyhow::bail!("selection changed while preparing seek");
            }
        }
    }
    if stop && !c.queue.lock().unwrap().next().is_empty() {
        // CM5 retains the current URI for a later Play. Never require a
        // successful observation in order to forward a Stop.
        let _ = observe(c);
    }
    let selection = if next || current {
        Some(Selection::new(
            c, &mut doc, next, profile, agent, peer, wav,
        )?)
    } else {
        None
    };
    let body = control::xml(&doc)?;
    status::exchange(c.target, None);
    if seek && !valid() {
        c.seek.lock().unwrap().invalidate();
        anyhow::bail!("seek superseded at dispatch");
    }
    *c.transport.pending.lock().unwrap() = selection
        .as_ref()
        .filter(|s| !s.link.is_empty() && !c.queue.lock().unwrap().accepts(&s.link))
        .map(|s| s.link.clone());
    // Leave time for GetMediaInfo before an early reader times out.
    // Play and seek retain their normal audio-opening deadlines.
    let req = if selection.is_some() {
        req.timeout(Duration::from_millis(1200))
    } else {
        req
    };
    let reply = req.send_bytes(body.as_bytes());
    status::exchange(c.target, None);
    let accepted = match &reply {
        Ok(r) => (200..300).contains(&r.status()),
        Err(ureq::Error::Transport(_)) => selection
            .as_ref()
            .is_some_and(|s| media(c, s.next).as_deref() == Some(s.link.as_str())),
        _ => false,
    };
    if accepted {
        if stop {
            event(0, "controller_stop", 0, 0);
            c.queue.lock().unwrap().stop_prefetch();
        }
        if let Some(s) = selection {
            // A natural transition may occur during the write. Only promote
            // the old next track on a fresh matching renderer observation.
            if ambiguous && !c.queue.lock().unwrap().next().is_empty() {
                if let Some(id) = audio::seek::playing(c) {
                    c.queue.lock().unwrap().observe(&id);
                }
            }
            s.commit(c, peer, &caller);
        }
    } else {
        if seek {
            c.seek.lock().unwrap().invalidate();
        }
        event(0, "transport_unconfirmed", 0, 0);
    }
    let owned = if accepted && current {
        c.transport.owner.claim(&mut shared, caller)
    } else {
        Ok(())
    };
    *c.transport.pending.lock().unwrap() = None;
    c.transport.changed.notify_all();
    owned?;
    Ok(reply)
}
