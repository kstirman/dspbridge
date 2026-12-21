// Only share raw renderer reads. Per-controller URI mapping still happens in relay.
use std::io::{Read, Write};
use std::time::Duration;
use xmltree::{Element, XMLNode};

pub fn read_action(action: &Element) -> bool {
    matches!(action.name.as_str(), "GetTransportInfo" | "GetPositionInfo")
        && action.namespace.as_deref() == Some("urn:schemas-upnp-org:service:AVTransport:1")
        && action.attributes.is_empty()
        && action
            .children
            .iter()
            .filter_map(XMLNode::as_element)
            .count()
            == 1
        && action
            .get_child("InstanceID")
            .and_then(Element::get_text)
            .as_deref()
            == Some("0")
}

#[cfg(unix)]
fn ask(target: std::net::SocketAddrV4, action: &str) -> Option<String> {
    use std::os::unix::net::UnixStream;
    let path = std::env::var_os("DSP_STATUS_SOCKET")?;
    let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None).ok()?;
    socket.set_nonblocking(true).ok()?;
    socket.connect(&socket2::SockAddr::unix(path).ok()?).ok()?;
    socket.set_nonblocking(false).ok()?;
    let s = UnixStream::from(std::os::fd::OwnedFd::from(socket));
    let timeout = Some(Duration::from_millis(if action == "clear" {
        50
    } else {
        800
    }));
    s.set_read_timeout(timeout).ok()?;
    s.set_write_timeout(timeout).ok()?;
    let mut stream = s;
    writeln!(stream, "{target} {action}").ok()?;
    let mut raw = String::new();
    stream.take(1048577).read_to_string(&mut raw).ok()?;
    if raw.len() > 1048576 || action == "clear" || raw.contains("<!DOCTYPE") {
        return None;
    }
    let doc = Element::parse(raw.as_bytes()).ok()?;
    doc.get_child("Body")?
        .get_child(format!("{action}Response").as_str())?;
    Some(raw)
}

#[cfg(not(unix))]
fn ask(_: std::net::SocketAddrV4, _: &str) -> Option<String> {
    None
}

pub fn exchange(target: std::net::SocketAddrV4, action: Option<&str>) -> Option<String> {
    ask(target, action.unwrap_or("clear"))
}

#[test]
fn only_standard_instance_zero() {
    for (method, instance, expected) in [
        ("GetTransportInfo", 0, true),
        ("GetPositionInfo", 0, true),
        ("GetPositionInfo", 1, false),
        ("SetAVTransportURI", 0, false),
        ("Play", 0, false),
        ("Seek", 0, false),
    ] {
        let xml = format!(
            r#"<u:{method} xmlns:u="urn:schemas-upnp-org:service:AVTransport:1"><InstanceID>{instance}</InstanceID></u:{method}>"#
        );
        assert_eq!(
            read_action(&Element::parse(xml.as_bytes()).unwrap()),
            expected
        );
    }
}
