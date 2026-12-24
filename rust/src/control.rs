// Adapted from Michael Glad's ConvoProxy 1072 ohproxy.go, mangle_body1
// and mangle_streamuri. See LICENSE-ConvoProxy. Use opaque local IDs.
use super::*;
use xmltree::{Element, EmitterConfig, XMLNode};
pub(crate) fn xml(e: &Element) -> Result<String> {
    let mut buf = vec![];
    e.write_with_config(
        &mut buf,
        EmitterConfig::new().write_document_declaration(false),
    )?;
    Ok(String::from_utf8(buf)?)
}
fn text(e: &mut Element, s: String) {
    e.children = vec![XMLNode::Text(s)]
}
fn resources(e: &mut Element, from: &str, to: &str, forward: bool) -> Result<()> {
    if e.name == "res" && e.get_text().as_deref() == Some(from) {
        text(e, to.into());
        if forward {
            e.attributes
                .insert("protocolInfo".into(), "http-get:*:audio/wav:*".into());
            if audio::native_depth() {
                // The FLAC header is authoritative and is read after queue submission.
                e.attributes.remove("bitsPerSample");
            } else {
                e.attributes.insert("bitsPerSample".into(), "24".into());
            }
            e.attributes.remove("size");
            e.attributes.remove("bitrate");
        }
    }
    for n in &mut e.children {
        if let XMLNode::Element(k) = n {
            resources(k, from, to, forward)?
        }
    }
    Ok(())
}
pub(crate) fn transform(e: &mut Element, from: &str, to: &str, forward: bool) -> Result<()> {
    if matches!(e.name.as_str(), "CurrentURI" | "NextURI" | "TrackURI")
        && e.get_text().as_deref() == Some(from)
    {
        text(e, to.into())
    }
    if matches!(
        e.name.as_str(),
        "CurrentURIMetaData" | "NextURIMetaData" | "TrackMetaData"
    ) {
        let raw = e.get_text().unwrap_or_default().to_string();
        if !raw.is_empty() {
            let mut didl = Element::parse(raw.as_bytes())?;
            resources(&mut didl, from, to, forward)?;
            text(e, xml(&didl)?);
        }
    }
    for n in &mut e.children {
        if let XMLNode::Element(k) = n {
            transform(k, from, to, forward)?
        }
    }
    Ok(())
}
// Only the controller that supplied a protected URL may get it back.
// Never use forwarded headers to determine the controller on this LAN.
#[derive(Clone)]
pub struct Mapping {
    pub(crate) caller: Option<transport::Caller>,
    pub(crate) wav: Option<audio::wav::Layout>,
    pub link: String,
    pub source: String,
    pub(crate) owner: Ipv4Addr,
    pub(crate) issued: std::time::Instant,
}
// Optional coarse display hints. Never include a controller address or source identifier.
pub(crate) fn marker(profile: &str, agent: &str, provider: bool) -> &'static str {
    if !agent.starts_with("JPLAY/") {
        return "";
    }
    match (profile, provider) {
        ("unity", true) => "juq-",
        ("unity", false) => "jul-",
        ("fir", true) => "jfq-",
        ("fir", false) => "jfl-",
        ("flat", true) => "jnq-",
        ("flat", false) => "jnl-",
        _ => "",
    }
}
#[cfg(test)]
fn outgoing(c: &Config, body: &str, peer: Ipv4Addr) -> Result<String> {
    tagged(c, body, peer, "", "", |_| Ok(()))
}
fn tagged(
    c: &Config,
    body: &str,
    peer: Ipv4Addr,
    profile: &str,
    agent: &str,
    observe: impl FnOnce(&Element) -> Result<()>,
) -> Result<String> {
    ensure!(!body.contains("<!DOCTYPE"), "DTD");
    let mut doc = Element::parse(body.as_bytes())?;
    let action = doc
        .get_child("Body")
        .and_then(|b| b.children.iter().find_map(XMLNode::as_element))
        .context("soap")?;
    observe(action)?;
    let next = action.get_child("NextURI").is_some();
    if next
        && action
            .get_child("NextURI")
            .and_then(Element::get_text)
            .is_none_or(|s| s.is_empty())
    {
        c.queue.lock().unwrap().select("", true);
    }
    let Some(uri) = action
        .get_child("CurrentURI")
        .or_else(|| action.get_child("NextURI"))
        .and_then(Element::get_text)
        .map(|v| v.to_string())
    else {
        return Ok(body.into());
    };
    if uri.is_empty() || std::env::var("BYPASS").as_deref() == Ok("1") {
        return Ok(body.into());
    }
    ensure!(
        c.local_flac(&uri) || queue::qobuz(&uri),
        "unsupported origin"
    );
    let label = marker(profile, agent, queue::qobuz(&uri));
    let prefix = format!("http://{}/audio/{}", c.addr, label);
    let mut map = c.map.lock().unwrap();
    let link = if let Some(entry) = map.iter_mut().find(|entry| {
        entry.source == uri
            && entry.owner == peer
            && entry
                .link
                .strip_prefix(&prefix)
                .is_some_and(|rest| rest.len() == 40)
    }) {
        entry.issued = std::time::Instant::now();
        entry.link.clone()
    } else {
        #[cfg(all(test, target_os = "macos"))]
        let id = {
            let uuid = std::process::Command::new("/usr/bin/uuidgen").output()?;
            ensure!(uuid.status.success(), "test UUID unavailable");
            String::from_utf8(uuid.stdout)?.to_lowercase()
        };
        #[cfg(not(all(test, target_os = "macos")))]
        let id = std::fs::read_to_string("/proc/sys/kernel/random/uuid")?;
        let u = format!("{}{}.wav", prefix, id.trim());
        if map.len() >= 64 {
            map.pop_front();
        }
        map.push_back(Mapping {
            wav: None,
            link: u.clone(),
            source: uri.clone(),
            owner: peer,
            caller: None,
            issued: std::time::Instant::now(),
        });
        u
    };
    drop(map);
    transform(&mut doc, &uri, &link, true)?;
    let result = xml(&doc)?;
    event(
        tag(&link),
        if next {
            "controller_next"
        } else {
            "controller_current"
        },
        0,
        0,
    );
    c.queue.lock().unwrap().select(&link, next);
    if next && !cfg!(test) {
        queue::warm(c, link, uri)
    }
    Ok(result)
}
#[cfg(test)]
fn incoming(c: &Config, body: &str, peer: Ipv4Addr) -> Result<String> {
    incoming_for(c, body, peer, "")
}
fn incoming_for(c: &Config, body: &str, peer: Ipv4Addr, agent: &str) -> Result<String> {
    let identity = transport::Caller::new(peer, agent);
    if !body.contains("/audio/") {
        return Ok(body.to_owned());
    }
    let mut doc = Element::parse(body.as_bytes())?;
    let links = c.map.lock().unwrap().clone();
    for Mapping {
        link,
        source,
        owner,
        issued,
        wav,
        caller,
    } in links
    {
        let visible = (wav.is_none() && !queue::qobuz(&source))
            || (owner == peer
                && (!c.transport.guarded() || caller.as_ref() == Some(&identity))
                && issued.elapsed() < Duration::from_secs(7200));
        if body.contains(&link) && visible {
            transform(&mut doc, &link, &source, false)?
        }
    }
    xml(&doc)
}
// A player can use the protocol list to decide whether to offer the output.
// Describe what this bridge accepts, even when the downstream DAC supports more.
fn protocols(local: bool, studio: bool) -> ResponseBox {
    let flac = "http-get:*:audio/flac:*,http-get:*:audio/x-flac:*";
    let wav = "http-get:*:audio/wav:*,http-get:*:audio/x-wav:*";
    let formats = match (local, studio) {
        (false, _) => flac.to_string(),
        (true, true) => wav.to_string(),
        (true, false) => format!("{flac},{wav}"),
    };
    let body = format!(
        r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:GetProtocolInfoResponse xmlns:u="urn:schemas-upnp-org:service:ConnectionManager:1"><Source></Source><Sink>{formats}</Sink></u:GetProtocolInfoResponse></s:Body></s:Envelope>"#
    );
    Response::from_data(body.into_bytes())
        .with_header(h("Content-Type", "text/xml; charset=utf-8"))
        .with_header(h("EXT", ""))
        .boxed()
}
// Studio on Linux can use the generic libupnp product string. A shared
// User-Agent cannot identify the application. Verify the local sending socket
// belongs to the sibling Studio user service, never to the bridge server.
fn local_libupnp(agent: &str) -> bool {
    let mut parts = agent.split_ascii_whitespace();
    parts.next().is_some_and(|v| v.starts_with("Linux/"))
        && parts.any(|v| v.eq_ignore_ascii_case("UPnP/1.0"))
        && parts.any(|v| v.to_ascii_lowercase().starts_with("libupnp/"))
}

fn studio_socket(group: &str, rows: &str, client: SocketAddrV4, server: SocketAddrV4) -> bool {
    let Some(parent) = group
        .trim()
        .strip_prefix("0::")
        .and_then(|path| path.rsplit_once('/'))
        .map(|p| p.0)
    else {
        return false;
    };
    if !parent.starts_with('/') || !parent.ends_with("/app.slice") {
        return false;
    }
    let expected = format!("cgroup:{parent}/audirvanaStudio.service");
    let (src, dst) = (client.to_string(), server.to_string());
    rows.lines().any(|line| {
        let mut fields = line.split_ascii_whitespace().skip(2);
        fields.next() == Some(src.as_str())
            && fields.next() == Some(dst.as_str())
            && fields.next() == Some(expected.as_str())
    })
}

fn studio_peer(c: &Config, port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let Ok(group) = std::fs::read_to_string("/proc/self/cgroup") else {
        return false;
    };
    let client = SocketAddrV4::new(*c.addr.ip(), port);
    let filter = format!("( sport = :{port} and dport = :{} )", c.addr.port());
    let start = std::time::Instant::now();
    let verified = std::process::Command::new("/usr/bin/ss")
        .env_clear()
        .args(["-Htn", "--cgroup", "state", "established", &filter])
        .output()
        .ok()
        .is_some_and(|o| {
            o.status.success()
                && studio_socket(&group, &String::from_utf8_lossy(&o.stdout), client, c.addr)
        });
    event(
        0,
        "studio_socket",
        usize::from(verified),
        start.elapsed().as_millis(),
    );
    verified
}

#[test]
fn studio_linux_requires_the_exact_client_socket() {
    let ua = "Linux/test UPnP/1.0 libupnp/1.2.3";
    assert!(local_libupnp(ua));
    for bad in [
        "Linux/test",
        "Linux/test UPnP/1.0",
        "libupnp/1.2",
        "JPLAY/test",
        "",
    ] {
        assert!(!local_libupnp(bad));
    }
    let a = "127.0.0.1:43210".parse().unwrap();
    let b = "127.0.0.1:9014".parse().unwrap();
    let group = "0::/user.slice/user-123.slice/user@123.service/app.slice/dspbridge.service\n";
    let row="0 0 127.0.0.1:43210 127.0.0.1:9014 cgroup:/user.slice/user-123.slice/user@123.service/app.slice/audirvanaStudio.service";
    assert!(studio_socket(group, row, a, b));
    assert!(!studio_socket(group, row, b, a));
    for bad in [
        row.replace("123", "234"),
        row.replace("43210", "43211"),
        row.replace("9014", "9015"),
        row.replace("audirvanaStudio", "other"),
        row.replace("127.0.0.1", "127.0.0.2"),
        format!("{row}-copy"),
    ] {
        assert!(!studio_socket(group, &bad, a, b));
    }
    assert!(!studio_socket("0::/", row, a, b));
}

pub fn relay(c: &Arc<Config>, r: &mut Request, peer: Ipv4Addr) -> Result<ResponseBox> {
    let path = r.url().to_owned();
    let (name, end) = path
        .strip_prefix('/')
        .and_then(|p| p.split_once('/'))
        .context("path")?;
    ensure!(SERVICES.contains(&name), "service");
    let method = r.method().as_str().to_owned();
    ensure!(
        matches!(
            (method.as_str(), end),
            ("GET", "scpd.xml") | ("POST", "control") | ("SUBSCRIBE" | "UNSUBSCRIBE", "event")
        ),
        "method"
    );
    let mut agent = field(r, "User-Agent").unwrap_or("").to_owned();
    let mut q = c
        .client
        .request(&method, &format!("http://{}{path}", c.target));
    for key in [
        "SOAPAction",
        "Content-Type",
        "SID",
        "TIMEOUT",
        "CALLBACK",
        "NT",
    ] {
        if let Some(val) = field(r, key) {
            if key == "CALLBACK" {
                let url = Url::parse(
                    val.strip_prefix('<')
                        .and_then(|s| s.strip_suffix('>'))
                        .context("callback")?,
                )?;
                ensure!(
                    url.scheme() == "http"
                        && url.host_str() == Some(&peer.to_string())
                        && url.port().is_some()
                        && !val[1..val.len() - 1].contains(['<', '>'])
                        && url.username().is_empty()
                        && url.password().is_none(),
                    "callback"
                );
            }
            q = q.set(key, val)
        }
    }
    let result = if method == "POST" {
        let mut body = String::new();
        r.as_reader().take(524289).read_to_string(&mut body)?;
        ensure!(body.len() <= 524288, "size");
        let profile = if env::var("FRAME_SIGNAL").as_deref() == Ok("1") {
            env::var("PROFILE").unwrap_or_default()
        } else {
            String::new()
        };
        if c.transport.enabled && (name == "AVTransport" || c.transport.guarded()) {
            ensure!(!body.contains("<!DOCTYPE"), "DTD");
            let doc = Element::parse(body.as_bytes())?;
            let action = doc
                .get_child("Body")
                .and_then(|b| b.children.iter().find_map(XMLNode::as_element))
                .context("SOAP action")?;
            if let Some(header) = field(r, "SOAPAction") {
                ensure!(
                    header
                        .trim_matches('"')
                        .rsplit_once('#')
                        .is_some_and(|(_, verb)| verb == action.name),
                    "action mismatch"
                );
            }
            if c.transport.guarded() {
                if peer == *c.addr.ip()
                    && local_libupnp(&agent)
                    && (!action.name.starts_with("Get")
                        || matches!(
                            action.name.as_str(),
                            "GetProtocolInfo" | "GetPositionInfo" | "GetMediaInfo"
                        ))
                    && r.remote_addr()
                        .is_some_and(|remote| studio_peer(c, remote.port()))
                {
                    agent = String::from("Audirvana");
                }
                let body = doc.get_child("Body").context("SOAP body")?;
                ensure!(
                    body.children.iter().filter_map(XMLNode::as_element).count() == 1,
                    "ambiguous action"
                );
                if name == "ConnectionManager" && action.name == "GetProtocolInfo" {
                    let studio = transport::Caller::new(peer, &agent).studio();
                    return Ok(protocols(peer == *c.addr.ip(), studio));
                }
                if name != "AVTransport" {
                    ensure!(
                        action.get_child("CurrentURI").is_none()
                            && action.get_child("NextURI").is_none(),
                        "unexpected selection"
                    );
                }
            }
            if name != "ConnectionManager" && !action.name.starts_with("Get") {
                let result = transport::submit(c, q, doc, peer, &profile, &agent)?;
                return response(c, peer, name, end, result, &agent);
            }
        }
        let mut shared = None;
        let tagged_body = tagged(c, &body, peer, &profile, &agent, |action| {
            if c.transport.enabled {
                ensure!(
                    action.get_child("CurrentURI").is_none()
                        && action.get_child("NextURI").is_none(),
                    "unexpected selection"
                );
            }
            if name == "AVTransport" && status::read_action(action) {
                let expected =
                    format!("urn:schemas-upnp-org:service:AVTransport:1#{}", action.name);
                if field(r, "SOAPAction").is_some_and(|v| v.trim_matches('"') == expected) {
                    shared = Some(action.name.clone());
                }
            }
            if name == "AVTransport" && action.name == "Stop" {
                event(0, "controller_stop", 0, 0);
                c.queue.lock().unwrap().stop_prefetch();
            }
            if name == "AVTransport"
                && matches!(action.name.as_str(), "Stop" | "SetAVTransportURI" | "Seek")
                && env::var("PREPARE_SEEK").as_deref() == Ok("1")
                && env::var("DSP_ENGINE").as_deref() == Ok("embedded")
                && env::var("BYPASS").as_deref() != Ok("1")
            {
                if action.name == "Seek"
                    && action
                        .get_child("Unit")
                        .and_then(Element::get_text)
                        .as_deref()
                        == Some("REL_TIME")
                {
                    if let Some(target) = action.get_child("Target").and_then(Element::get_text) {
                        return audio::seek::prepare(c, &target, peer);
                    }
                }
                c.seek.lock().unwrap().invalidate();
            }
            Ok(())
        })?;
        if let Some(action) = shared {
            if let Some(raw) = status::exchange(c.target, Some(&action)) {
                return Ok(
                    Response::from_data(incoming_for(c, &raw, peer, &agent)?.into_bytes())
                        .with_header(h("Content-Type", "text/xml; charset=utf-8"))
                        .with_header(h("EXT", ""))
                        .boxed(),
                );
            }
            q.send_bytes(tagged_body.as_bytes())
        } else if name == "AVTransport" {
            // Even on an uncertain write outcome, discard any older snapshots.
            status::exchange(c.target, None);
            let result = q.send_bytes(tagged_body.as_bytes());
            status::exchange(c.target, None);
            result
        } else {
            q.send_bytes(tagged_body.as_bytes())
        }
    } else {
        q.call()
    };
    response(c, peer, name, end, result, &agent)
}
fn response(
    c: &Config,
    peer: Ipv4Addr,
    name: &str,
    end: &str,
    result: std::result::Result<ureq::Response, ureq::Error>,
    agent: &str,
) -> Result<ResponseBox> {
    let res = match result {
        Ok(x) | Err(ureq::Error::Status(_, x)) => x,
        Err(e) => return Err(e.into()),
    };
    let status = res.status();
    // Some renderers implement the control endpoint but omit its descriptor.
    if status == 404 && name == "ConnectionManager" && end == "scpd.xml" {
        return Ok(
            Response::from_data(include_bytes!("connection_manager.xml").as_slice())
                .with_header(h("Content-Type", "text/xml; charset=utf-8"))
                .boxed(),
        );
    }
    let headers = ["Content-Type", "SID", "TIMEOUT", "EXT"]
        .into_iter()
        .filter_map(|k| res.header(k).map(|v| h(k, v)))
        .collect::<Vec<_>>();
    let mut body = String::new();
    res.into_reader().take(1048577).read_to_string(&mut body)?;
    ensure!(body.len() <= 1048576, "response");
    let mut out = Response::from_data(incoming_for(c, &body, peer, agent)?.into_bytes())
        .with_status_code(status);
    for header in headers {
        out.add_header(header)
    }
    Ok(out.boxed())
}
#[test]
fn queue() {
    let c = config_test();
    for key in ["Current", "Next"] {
        let uri = "http://127.0.0.1:9790/minimserver/a.flac";
        let body=format!("<Envelope><Body><Set><{key}URI>{uri}</{key}URI><{key}URIMetaData>&lt;DIDL&gt;&lt;res&gt;{uri}&lt;/res&gt;&lt;/DIDL&gt;</{key}URIMetaData></Set></Body></Envelope>");
        let out = outgoing(&c, &body, Ipv4Addr::LOCALHOST).unwrap();
        assert!(!out.contains(uri));
        assert_eq!(out.matches("/audio/").count(), 2);
        assert_eq!(
            incoming(&c, &out, Ipv4Addr::LOCALHOST)
                .unwrap()
                .matches(uri)
                .count(),
            2
        );
    }
    assert_eq!(c.map.lock().unwrap().len(), 1);
}

#[test]
fn protected_stream_uses_opaque_link() {
    let c = config_test();
    let src = "https://streaming-qobuz-sec.akamaized.net/example?one=1&two=2";
    let uri = src.replace('&', "&amp;");
    let didl = format!(
        "&lt;DIDL&gt;&lt;res&gt;{}&lt;/res&gt;&lt;/DIDL&gt;",
        uri.replace('&', "&amp;")
    );
    for key in ["Current", "Next"] {
        let request = format!("<Envelope><Body><Set><{key}URI>{uri}</{key}URI><{key}URIMetaData>{didl}</{key}URIMetaData></Set></Body></Envelope>");
        let body = outgoing(&c, &request, Ipv4Addr::LOCALHOST).unwrap();
        assert_eq!(body.matches("/audio/").count(), 2);
        assert!(!body.contains("one=1"));
        assert!(!incoming(&c, &body, Ipv4Addr::new(127, 0, 0, 2))
            .unwrap()
            .contains("one=1"));
        let reply = incoming(&c, &body, Ipv4Addr::LOCALHOST).unwrap();
        assert_eq!(reply.matches("one=1").count(), 2);
        assert_eq!(c.map.lock().unwrap()[0].source, src);
    }
}

#[test]
fn track_identity_scoped_to_originating_controller() {
    let c = config_test();
    let source = "https://streaming-qobuz-std.akamaized.net/synthetic";
    let a = Ipv4Addr::LOCALHOST;
    let b = Ipv4Addr::new(127, 0, 0, 2);
    let set =
        format!("<Envelope><Body><Set><CurrentURI>{source}</CurrentURI></Set></Body></Envelope>");
    outgoing(&c, &set, a).unwrap();
    outgoing(&c, &set, b).unwrap();
    let link = c.map.lock().unwrap()[0].link.clone();
    assert_ne!(link, c.map.lock().unwrap()[1].link);
    let pos =
        format!("<GetPositionInfoResponse><TrackURI>{link}</TrackURI></GetPositionInfoResponse>");
    assert!(incoming(&c, &pos, a).unwrap().contains(source));
    assert!(!incoming(&c, &pos, b).unwrap().contains(source));
    c.map.lock().unwrap()[0].issued -= Duration::from_secs(7201);
    assert!(!incoming(&c, &pos, a).unwrap().contains(source));
}

#[test]
fn optional_display_hint_is_scoped_to_submission() {
    let c = config_test();
    let a = Ipv4Addr::LOCALHOST;
    let set="<Envelope><Body><Set><NextURI>https://streaming-qobuz-std.akamaized.net/synthetic</NextURI></Set></Body></Envelope>";
    for (profile, agent, label) in [
        ("unity", "JPLAY/1", "juq-"),
        ("unity", "Unknown", ""),
        ("fir", "JPLAY/1", "jfq-"),
        ("flat", "JPLAY/1", "jnq-"),
        ("fir", "Unknown", ""),
        ("", "JPLAY/1", ""),
    ] {
        let out = tagged(&c, set, a, profile, agent, |_| Ok(())).unwrap();
        let rest = out
            .split("/audio/")
            .nth(1)
            .unwrap()
            .split(".wav")
            .next()
            .unwrap();
        assert_eq!(rest.len(), 36 + label.len());
        assert!(rest.starts_with(label));
        assert!(!out.contains("synthetic"));
    }
    assert_eq!(marker("unity", "JPLAY/1", false), "jul-");
    assert_eq!(marker("fir", "JPLAY/1", false), "jfl-");
    assert_eq!(marker("flat", "JPLAY/1", false), "jnl-");
}
