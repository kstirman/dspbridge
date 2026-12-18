// Adapted from Michael Glad's ConvoProxy 1072 ohproxy.go, mangle_body1
// and mangle_streamuri. See LICENSE-ConvoProxy. Use opaque local IDs.
use super::*;
use xmltree::{Element, EmitterConfig, XMLNode};
fn xml(e: &Element) -> Result<String> {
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
            e.attributes.insert("bitsPerSample".into(), "24".into());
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
fn transform(e: &mut Element, from: &str, to: &str, forward: bool) -> Result<()> {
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
pub fn outgoing(c: &Config, body: &str) -> Result<String> {
    ensure!(!body.contains("<!DOCTYPE"), "DTD");
    let mut doc = Element::parse(body.as_bytes())?;
    let action = doc
        .get_child("Body")
        .and_then(|b| b.children.iter().find_map(XMLNode::as_element))
        .context("soap")?;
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
    let mut map = c.map.lock().unwrap();
    let link = if let Some((u, _)) = map.iter().find(|(_, s)| *s == uri) {
        u.clone()
    } else {
        let id = std::fs::read_to_string("/proc/sys/kernel/random/uuid")?;
        let u = format!("http://{}/audio/{}.wav", c.addr, id.trim());
        if map.len() >= 64 {
            map.pop_front();
        }
        map.push_back((u.clone(), uri.clone()));
        u
    };
    drop(map);
    transform(&mut doc, &uri, &link, true)?;
    let result = xml(&doc)?;
    c.queue.lock().unwrap().select(&link, next);
    if next && !cfg!(test) {
        queue::warm(c, link, uri)
    }
    Ok(result)
}
fn incoming(c: &Config, body: &str) -> Result<String> {
    if !body.contains("/audio/") {
        return Ok(body.to_owned());
    }
    let mut doc = Element::parse(body.as_bytes())?;
    let links = c.map.lock().unwrap().clone();
    for (link, source) in links {
        if body.contains(&link) && !queue::qobuz(&source) {
            transform(&mut doc, &link, &source, false)?
        }
    }
    xml(&doc)
}
pub fn relay(c: &Config, r: &mut Request, peer: Ipv4Addr) -> Result<ResponseBox> {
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
        q.send_bytes(outgoing(c, &body)?.as_bytes())
    } else {
        q.call()
    };
    let res = match result {
        Ok(x) | Err(ureq::Error::Status(_, x)) => x,
        Err(e) => return Err(e.into()),
    };
    let status = res.status();
    // Some renderers implement the control endpoint but omit its descriptor.
    if status == 404 && name == "ConnectionManager" && end == "scpd.xml" {
        if let Ok(file) = env::var("CONNECTION_SCPD") {
            let data = std::fs::read(file)?;
            ensure!(Element::parse(&data[..])?.name == "scpd", "bad SCPD");
            return Ok(Response::from_data(data)
                .with_header(h("Content-Type", "text/xml"))
                .boxed());
        }
    }
    let headers = ["Content-Type", "SID", "TIMEOUT", "EXT"]
        .into_iter()
        .filter_map(|k| res.header(k).map(|v| h(k, v)))
        .collect::<Vec<_>>();
    let mut body = String::new();
    res.into_reader().take(1048577).read_to_string(&mut body)?;
    ensure!(body.len() <= 1048576, "response");
    let mut out = Response::from_data(incoming(c, &body)?.into_bytes()).with_status_code(status);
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
        let out = outgoing(&c, &body).unwrap();
        assert!(!out.contains(uri));
        assert_eq!(out.matches("/audio/").count(), 2);
        assert_eq!(incoming(&c, &out).unwrap().matches(uri).count(), 2);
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
        let body = outgoing(&c, &request).unwrap();
        assert_eq!(body.matches("/audio/").count(), 2);
        assert!(!body.contains("one=1"));
        assert!(!incoming(&c, &body).unwrap().contains("one=1"));
        assert_eq!(c.map.lock().unwrap()[0].1, src);
    }
}
