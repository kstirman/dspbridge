//! A trusted-LAN controller identity coordinates writes, never authenticates a user.
//! Only an accepted explicit selection can transfer control. No media addresses,
//! IPs or user agents are written to the cross-process lock file.
use super::*;
use std::io::{Seek, Write};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Caller(Ipv4Addr, String);
impl Caller {
    pub(crate) fn new(peer: Ipv4Addr, agent: &str) -> Self {
        let token = agent
            .split_whitespace()
            .next()
            .unwrap_or("")
            .split('/')
            .next()
            .unwrap_or("");
        Self(peer, token.to_ascii_lowercase())
    }
    pub(crate) fn studio(&self) -> bool {
        matches!(
            self.1.as_str(),
            "audirvana" | "audirvanastudio" | "audirvāna"
        )
    }
}
#[derive(Default)]
pub(super) struct Ownership {
    ports: Vec<u16>,
    stamp: String,
    last: Mutex<Option<Caller>>,
}

impl Ownership {
    pub(super) fn configured(enabled: bool, lock: bool) -> Result<Self> {
        let Some(value) = env::var_os("AUDIRVANA_PORT") else {
            return Ok(Self::default());
        };
        ensure!(
            enabled && lock && env::var("DSP_ENGINE").as_deref() == Ok("embedded"),
            "Studio requires embedded, confirmed transport and a lock"
        );
        let ports = value
            .to_str()
            .context("ports")?
            .split(',')
            .map(str::parse)
            .collect::<std::result::Result<Vec<u16>, _>>()?;
        ensure!(
            !ports.is_empty() && ports.iter().all(|p| *p >= 1024),
            "invalid relay port"
        );
        Ok(Self {
            ports,
            stamp: std::fs::read_to_string("/proc/sys/kernel/random/uuid")?,
            last: Default::default(),
        })
    }
    pub(super) fn enabled(&self) -> bool {
        !self.ports.is_empty()
    }
    pub(super) fn owns_here(&self, caller: &Caller) -> bool {
        !self.enabled() || self.last.lock().unwrap().as_ref() == Some(caller)
    }
    pub(super) fn check(&self, file: &mut Option<File>, caller: &Caller) -> Result<()> {
        if !self.enabled() {
            return Ok(());
        }
        ensure!(self.owns_here(caller), "inactive controller");
        let mut stamp = String::new();
        file.as_mut()
            .context("lock")?
            .take(64)
            .read_to_string(&mut stamp)?;
        ensure!(stamp == self.stamp, "inactive output");
        Ok(())
    }
    pub(super) fn claim(&self, file: &mut Option<File>, caller: Caller) -> Result<()> {
        if !self.enabled() {
            return Ok(());
        }
        let file = file.as_mut().context("lock")?;
        file.rewind()?;
        file.write_all(self.stamp.as_bytes())?;
        file.set_len(self.stamp.len() as u64)?;
        *self.last.lock().unwrap() = Some(caller);
        Ok(())
    }
}

impl State {
    pub(crate) fn relay(&self, c: &Config, uri: &str) -> Option<u16> {
        if !self.owner.enabled() {
            return None;
        }
        let port = Url::parse(uri).ok()?.port()?;
        if !self.owner.ports.contains(&port) || port == c.addr.port() {
            return None;
        }
        let number = uri
            .strip_prefix(&format!("http://{}:{port}/audirvana/audio_f_", c.addr.ip()))?
            .strip_suffix(".wav")?;
        (!number.is_empty() && number.len() <= 20 && number.bytes().all(|b| b.is_ascii_digit()))
            .then_some(port)
    }
    pub(crate) fn guarded(&self) -> bool {
        self.owner.enabled()
    }
}

fn duration(text: &str) -> Option<f64> {
    let mut fields = text.split(':');
    let h = fields.next()?.parse::<u16>().ok()?;
    let m = fields.next()?.parse::<u8>().ok()?;
    let s = fields.next()?.parse::<f64>().ok()?;
    let total = h as f64 * 3600. + m as f64 * 60. + s;
    (fields.next().is_none() && m < 60 && (0.0..60.0).contains(&s) && total > 0.).then_some(total)
}

// Require a real track-shaped resource, so format-discovery probes do not
// replace a track. Reject before updating the seek epoch or contacting the renderer.
pub(super) fn preflight(
    c: &Config,
    caller: &Caller,
    a: &Element,
    next: bool,
) -> Result<Option<audio::wav::Layout>> {
    if !c.transport.guarded() {
        return Ok(None);
    }
    let field = if next { "NextURI" } else { "CurrentURI" };
    let metadata = format!("{field}MetaData");
    let count = |key: &str| {
        a.children
            .iter()
            .filter_map(XMLNode::as_element)
            .filter(|el| el.name == key)
            .count()
    };
    ensure!(
        count(field) == 1
            && count(&metadata) <= 1
            && count(if next { "CurrentURI" } else { "NextURI" }) == 0,
        "ambiguous selection"
    );
    let uri = value(a, field);
    if next && uri.is_empty() {
        return Ok(None);
    }
    // Keep the first live compatibility check useful without logging headers,
    // track metadata, user agents or source addresses.
    let relay = c.transport.relay(c, &uri).is_some();
    if relay && !caller.studio() {
        event(0, "studio_unrecognized_caller", 0, 0);
    }
    ensure!(!caller.1.is_empty(), "unnamed controller");
    if !caller.studio() {
        ensure!(
            c.local_flac(&uri) || queue::qobuz(&uri),
            "unsupported track"
        );
        return Ok(None);
    }
    if caller.0 != *c.addr.ip() || !relay {
        event(0, "studio_unsupported_origin", 0, 0);
        anyhow::bail!("invalid Studio origin");
    }
    let seconds =
        track_seconds(a, field, &uri).inspect_err(|_| event(0, "studio_invalid_metadata", 0, 0))?;
    let (layout, _) =
        audio::wav::open(c, &uri, true).inspect_err(|_| event(0, "studio_invalid_wav", 0, 0))?;
    if (seconds - f64::from(layout.frames) / f64::from(layout.rate)).abs() > 2.0 {
        event(0, "studio_duration_mismatch", 0, 0);
        anyhow::bail!("WAV duration mismatch");
    }
    event(0, "studio_supported_wav", layout.rate as usize, 0);
    Ok(Some(layout))
}

fn track_seconds(a: &Element, field: &str, uri: &str) -> Result<f64> {
    let metadata = format!("{field}MetaData");
    let meta = value(a, &metadata);
    ensure!(!meta.contains("<!DOCTYPE"), "invalid metadata");
    let root = Element::parse(meta.as_bytes())?;
    let item = root.get_child("item").context("track")?;
    ensure!(
        root.name == "DIDL-Lite" && !value(item, "title").trim().is_empty(),
        "not a track"
    );
    ensure!(
        root.children.iter().filter_map(XMLNode::as_element).count() == 1,
        "ambiguous track"
    );
    let res = item.get_child("res").context("resource")?;
    let protocol = res
        .attributes
        .get("protocolInfo")
        .context("media type")?
        .to_ascii_lowercase();
    ensure!(
        protocol.starts_with("http-get:*:audio/wav:")
            || protocol.starts_with("http-get:*:audio/x-wav:"),
        "WAV resource required"
    );
    ensure!(
        res.get_text().as_deref() == Some(uri)
            && item
                .children
                .iter()
                .filter_map(XMLNode::as_element)
                .filter(|x| x.name == "res")
                .count()
                == 1,
        "ambiguous resource"
    );
    res.attributes
        .get("duration")
        .and_then(|v| duration(v))
        .context("duration")
}
