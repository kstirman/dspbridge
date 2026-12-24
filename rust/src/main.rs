mod audio;
mod control;
mod discovery;
mod platform;
mod queue;
#[cfg(feature = "embedded")]
mod settings;
mod status;
mod transport;
use anyhow::{ensure, Context, Result};
use std::{
    collections::VecDeque,
    env,
    io::Read,
    net::{Ipv4Addr, SocketAddrV4},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tiny_http::{Header, Request, Response, ResponseBox, Server, StatusCode};
use url::Url;
const SERVICES: [&str; 3] = ["AVTransport", "RenderingControl", "ConnectionManager"];
struct Config {
    transport: transport::State,
    seek: Mutex<audio::seek::State>,
    source_port: u16,
    addr: SocketAddrV4,
    target: SocketAddrV4,
    uuid: String,
    description: String,
    client: ureq::Agent,
    queue: Arc<Mutex<queue::Queue>>,
    prefetch: Arc<std::sync::atomic::AtomicBool>,
    map: Mutex<VecDeque<control::Mapping>>,
}
impl Config {
    fn local_flac(&self, s: &str) -> bool {
        let Ok(u) = Url::parse(s) else { return false };
        u.scheme() == "http"
            && u.host_str() == Some(&self.addr.ip().to_string())
            && u.port() == Some(self.source_port)
            && u.username().is_empty()
            && u.password().is_none()
            && u.fragment().is_none()
            && u.path().starts_with("/minimserver/")
            && u.path().to_ascii_lowercase().ends_with(".flac")
    }
    fn lan(&self, ip: Ipv4Addr) -> bool {
        ip.octets()[..3] == self.addr.ip().octets()[..3]
    }
}
fn field<'a>(r: &'a Request, k: &str) -> Option<&'a str> {
    r.headers()
        .iter()
        .find(|v| v.field.as_str().as_str().eq_ignore_ascii_case(k))
        .map(|v| v.value.as_str())
}
fn h(k: &str, v: &str) -> Header {
    Header::from_bytes(k, v).unwrap()
}
fn handle(c: &Arc<Config>, r: &mut Request) -> Result<ResponseBox> {
    let peer = match r.remote_addr() {
        Some(std::net::SocketAddr::V4(v)) => *v.ip(),
        _ => anyhow::bail!("peer"),
    };
    if let Some(name) = r.url().strip_prefix("/local-source/") {
        let found = if c.transport.enabled
            && env::var("FRAME_SIGNAL").as_deref() == Ok("1")
            && r.method().as_str() == "GET"
        {
            local_source(c, peer, name)
        } else {
            None
        };
        return Ok(match found {
            Some(url) => Response::from_string(url)
                .with_header(h("Cache-Control", "no-store"))
                .boxed(),
            None => Response::empty(404).boxed(),
        });
    }
    ensure!(c.lan(peer), "network");
    if r.url() == "/device.xml" && matches!(r.method().as_str(), "GET" | "HEAD") {
        return Ok(Response::from_data(c.description.as_bytes().to_owned())
            .with_header(h("Content-Type", "text/xml; charset=utf-8"))
            .boxed());
    }
    if r.url().starts_with("/audio/") {
        ensure!(peer == *c.target.ip() || peer == *c.addr.ip(), "renderer");
        ensure!(matches!(r.method().as_str(), "GET" | "HEAD"), "method");
        let link = format!("http://{}{}", c.addr, r.url());
        c.transport.await_commit(c, &link)?;
        let source = c
            .map
            .lock()
            .unwrap()
            .iter()
            .find(|entry| entry.link == link)
            .map(|entry| entry.source.clone())
            .context("unknown")?;
        return audio::serve(
            c,
            &link,
            &source,
            field(r, "Range").unwrap_or(""),
            r.method().as_str() == "HEAD",
        );
    }
    control::relay(c, r, peer)
}
fn tag(id: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    id.hash(&mut hash);
    hash.finish()
}

fn diagnostics() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| env::var("DSP_DIAGNOSTICS").as_deref() == Ok("1"))
}

// Only static labels, hashed internal links and numeric fields may enter the log.
fn event(track: u64, stage: &'static str, value: usize, elapsed_ms: u128) {
    if diagnostics() {
        use std::io::Write;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let _=writeln!(std::io::stderr().lock(),"dspbridge ts_ms={} track={track:016x} stage={stage} value={value} elapsed_ms={elapsed_ms}",now.as_millis());
    }
}

fn agent() -> ureq::Agent {
    timed_agent(20)
}
fn timed_agent(read_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(read_secs))
        .timeout_write(Duration::from_secs(10))
        .build()
}
fn main() -> Result<()> {
    #[cfg(feature = "embedded")]
    if env::args_os()
        .nth(1)
        .is_some_and(|a| a != "--check-profiles")
    {
        return settings::cli();
    }
    serve()
}

fn serve() -> Result<()> {
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--check-profiles")
    {
        #[cfg(feature = "embedded")]
        return audio::check_profiles();
        #[cfg(not(feature = "embedded"))]
        anyhow::bail!("profile checks require the embedded feature");
    }
    #[cfg(feature = "embedded")]
    if env::var("CHECK_PROFILES").as_deref() == Ok("1") && env::var("BYPASS").as_deref() != Ok("1")
    {
        ensure!(
            matches!(
                env::var("DSP_ENGINE").as_deref(),
                Ok("embedded" | "oneshot")
            ),
            "profile checks require an embedded engine"
        );
        audio::check_profiles()?;
    }
    let addr: SocketAddrV4 = env::var("LISTEN")?.parse()?;
    let target: SocketAddrV4 = env::var("RENDERER")?.parse()?;
    let uuid = env::var("BRIDGE_UUID")?;
    ensure!(
        uuid.len() == 36
            && uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            && (addr.ip().is_private() || addr.ip().is_loopback()),
        "config"
    );
    let client = agent();
    let raw = client
        .get(&format!("http://{target}/description.xml"))
        .call()?
        .into_string()?;
    let mut doc = xmltree::Element::parse(raw.as_bytes())?;
    let device = doc.get_mut_child("device").context("device")?;
    ensure!(
        device
            .get_child("UDN")
            .and_then(|x| x.get_text())
            .as_deref()
            == Some(env::var("RENDERER_UDN")?.as_str()),
        "renderer identity"
    );
    for (k, v) in [
        ("UDN", format!("uuid:{uuid}")),
        (
            "friendlyName",
            env::var("BRIDGE_NAME").unwrap_or_else(|_| "DSPBridge Rust".into()),
        ),
        ("modelName", "DSPBridge Rust".into()),
        ("manufacturer", "DSPBridge".into()),
    ] {
        device.get_mut_child(k).context("description")?.children = vec![xmltree::XMLNode::Text(v)];
    }
    doc.get_mut_child("URLBase").context("URLBase")?.children =
        vec![xmltree::XMLNode::Text(format!("http://{addr}/"))];
    let mut bytes = vec![];
    doc.write(&mut bytes)?;
    let c = Arc::new(Config {
        transport: transport::State::configured()?,
        source_port: env::var("SOURCE_PORT")
            .unwrap_or_else(|_| "9790".into())
            .parse()?,
        addr,
        target,
        uuid,
        description: String::from_utf8(bytes)?,
        client,
        seek: Mutex::default(),
        queue: Default::default(),
        prefetch: Default::default(),
        map: Mutex::default(),
    });
    c.queue.lock().unwrap().confirmed = c.transport.enabled;
    let server = Arc::new(Server::http(addr).map_err(|_| anyhow::anyhow!("listen"))?);
    if !addr.ip().is_loopback() {
        discovery::start(c.clone())?
    }
    let workers = match env::var("DSP_ENGINE").as_deref().unwrap_or("external") {
        "external" => 8,
        #[cfg(feature = "embedded")]
        "embedded" | "oneshot" | "compact" => 4,
        _ => anyhow::bail!("unsupported DSP engine or missing embedded feature"),
    };
    // Separate bounded pools in confirmed mode. In particular Play can block
    // on the renderer while the renderer is opening its HTTP reader here.
    let split = c.transport.enabled;
    let (audio_tx, audio_rx) = std::sync::mpsc::sync_channel::<Request>(3);
    let (ctl_tx, ctl_rx) = std::sync::mpsc::sync_channel::<Request>(8);
    let audio_rx = Arc::new(Mutex::new(audio_rx));
    let ctl_rx = Arc::new(Mutex::new(ctl_rx));
    for i in 0..workers + if split { 3 } else { 0 } {
        let (c, s) = (c.clone(), server.clone());
        let inbox = if i < workers {
            ctl_rx.clone()
        } else {
            audio_rx.clone()
        };
        thread::spawn(move || loop {
            let mut r = if split {
                let Ok(r) = inbox.lock().unwrap().recv() else {
                    break;
                };
                r
            } else {
                let Ok(r) = s.recv() else { break };
                r
            };
            let trace = diagnostics() && r.url().starts_with("/audio/");
            let track = if trace {
                tag(&format!("http://{}{}", c.addr, r.url()))
            } else {
                0
            };
            let start = std::time::Instant::now();
            if trace {
                event(
                    track,
                    if r.method().as_str() == "HEAD" {
                        "renderer_head"
                    } else {
                        "renderer_get"
                    },
                    0,
                    0,
                );
            }
            let response = handle(&c, &mut r).unwrap_or_else(|error| {
                if error.is::<audio::HistoryUnavailable>() {
                    Response::empty(503)
                        .with_header(h("Retry-After", "1"))
                        .boxed()
                } else {
                    Response::empty(502).boxed()
                }
            });
            let status = response.status_code().0 as usize;
            if trace {
                event(track, "response_ready", status, start.elapsed().as_millis());
            }
            let buffered = matches!(
                std::env::var("DELIVERY_MODE").as_deref(),
                Ok("buffered" | "burst")
            );
            let result = if buffered
                && r.url().starts_with("/audio/")
                && r.method().as_str() == "GET"
                && matches!(status, 200 | 206)
            {
                let version = r.http_version().clone();
                let headers = r.headers().to_vec();
                let mut out = std::io::BufWriter::with_capacity(128 * 1024, r.into_writer());
                response
                    .raw_print(&mut out, version, &headers, false, None)
                    .and_then(|_| std::io::Write::flush(&mut out))
            } else {
                r.respond(response)
            };
            if trace {
                event(
                    track,
                    if result.is_ok() {
                        "response_end"
                    } else {
                        "response_write_error"
                    },
                    status,
                    start.elapsed().as_millis(),
                );
            }
        });
    }
    if split {
        for r in server.incoming_requests() {
            let dest = if r.url().starts_with("/audio/") {
                &audio_tx
            } else {
                &ctl_tx
            };
            if let Err(std::sync::mpsc::TrySendError::Full(r)) = dest.try_send(r) {
                let _ = r.respond(Response::empty(503).with_header(h("Retry-After", "1")));
            }
        }
        anyhow::bail!("server stopped");
    }
    loop {
        thread::park()
    }
}
#[cfg(test)]
fn config_test() -> Config {
    Config {
        transport: Default::default(),
        source_port: 9790,
        addr: "127.0.0.1:9010".parse().unwrap(),
        target: "127.0.0.1:4005".parse().unwrap(),
        uuid: String::new(),
        description: String::new(),
        client: agent(),
        seek: Mutex::default(),
        queue: Default::default(),
        prefetch: Default::default(),
        map: Mutex::default(),
    }
}
#[test]
fn origins() {
    let c = config_test();
    for bad in [
        "http://localhost:9790/minimserver/x.flac",
        "http://127.0.0.1:9790/minimserver/../x.flac",
        "http://127.0.0.1:9790/minimserver/x.dsf",
        "http://127.0.0.1:9791/minimserver/x.flac",
    ] {
        assert!(!c.local_flac(bad))
    }
}

// Local display integration. Never publish credentials, parameters, remote
// media, or arbitrary URI lookups. Match an accepted opaque occurrence only.
fn local_source(c: &Config, peer: Ipv4Addr, name: &str) -> Option<String> {
    if peer != *c.addr.ip()
        || !name.ends_with(".wav")
        || name.len() > 64
        || !name
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || matches!(x, b'-' | b'.'))
    {
        return None;
    }
    let link = format!("http://{}/audio/{name}", c.addr);
    let map = c.map.lock().unwrap();
    let m = map.iter().find(|m| m.link == link)?;
    if !c.queue.lock().unwrap().accepts(&link) {
        return None;
    }
    if let Some(port) = c.transport.relay(c, &m.source) {
        return Some(format!("http://{}:{port}/audirvana/", c.addr.ip()));
    }
    if !c.local_flac(&m.source) {
        return None;
    }
    Some(m.source.split('?').next()?.to_owned())
}

#[test]
fn local_lookup_is_host_scoped_and_excludes_remote_media() {
    let c = config_test();
    c.queue.lock().unwrap().confirmed = true;
    let name = "jul-fixture.wav";
    let link = format!("http://{}/audio/{name}", c.addr);
    let source = "http://127.0.0.1:9790/minimserver/a%20b.flac";
    c.map.lock().unwrap().push_back(control::Mapping {
        link: link.clone(),
        source: format!("{source}?ignored"),
        caller: None,
        wav: None,
        owner: Ipv4Addr::LOCALHOST,
        issued: std::time::Instant::now(),
    });
    let local = Ipv4Addr::LOCALHOST;
    assert!(local_source(&c, local, name).is_none());
    c.queue.lock().unwrap().select(&link, false);
    assert_eq!(local_source(&c, local, name).as_deref(), Some(source));
    assert!(local_source(&c, Ipv4Addr::new(127, 0, 0, 2), name).is_none());
    assert!(local_source(&c, local, "jul-fixture.wav?x").is_none());
    c.map.lock().unwrap()[0].source = "https://a.qbz.audio/music.flac?ignored".into();
    assert!(local_source(&c, local, name).is_none());
}
