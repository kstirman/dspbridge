use super::*;
use socket2::{Domain, Socket, Type};
use std::net::UdpSocket;
pub fn start(c: Arc<Config>) -> Result<()> {
    let group = Ipv4Addr::new(239, 255, 255, 250);
    let s = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
    s.set_reuse_address(true)?;
    #[cfg(target_os = "macos")]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddrV4::new(group, 1900).into())?;
    s.join_multicast_v4(&group, c.addr.ip())?;
    let rx: UdpSocket = s.into();
    let tx = Arc::new(UdpSocket::bind((*c.addr.ip(), 0))?);
    #[cfg(target_os = "macos")]
    socket2::SockRef::from(&tx).set_multicast_if_v4(c.addr.ip())?;
    tx.set_multicast_ttl_v4(1)?;
    let id = format!("uuid:{}", c.uuid);
    let mut types = vec![
        id.clone(),
        "upnp:rootdevice".into(),
        "urn:schemas-upnp-org:device:MediaRenderer:1".into(),
    ];
    types.extend(SERVICES.map(|s| format!("urn:schemas-upnp-org:service:{s}:1")));
    let messages=types.into_iter().map(|st|{
 let usn=if st==id{id.clone()}else{format!("{id}::{st}")};
 #[cfg(target_os = "macos")]
 let os = "Darwin";
 #[cfg(not(target_os = "macos"))]
 let os = "Linux";
 let rest=format!("USN: {usn}\r\nLOCATION: http://{}/device.xml\r\nCACHE-CONTROL: max-age=180\r\nSERVER: {os} UPnP/1.0 DSPBridge/0.1\r\n\r\n",c.addr);
 (st,rest)
 }).collect::<Vec<_>>();
    let (out, list) = (tx.clone(), messages.clone());
    thread::spawn(move || loop {
        for (st, rest) in &list {
            let msg = format!(
                "NOTIFY * HTTP/1.1\r\nHOST: {group}:1900\r\nNT: {st}\r\nNTS: ssdp:alive\r\n{rest}"
            );
            let _ = out.send_to(msg.as_bytes(), (group, 1900));
        }
        thread::sleep(Duration::from_secs(75))
    });
    thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok((n, peer)) = rx.recv_from(&mut buf) {
            let std::net::SocketAddr::V4(v) = peer else {
                continue;
            };
            let q = String::from_utf8_lossy(&buf[..n]);
            if !c.lan(*v.ip()) || !q.starts_with("M-SEARCH ") || !q.contains("ssdp:discover") {
                continue;
            }
            let Some(want) = q
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("st"))
                .map(|(_, v)| v.trim())
            else {
                continue;
            };
            for (st, rest) in &messages {
                if want == "ssdp:all" || want == st {
                    let msg = format!("HTTP/1.1 200 OK\r\nEXT:\r\nST: {st}\r\n{rest}");
                    let _ = tx.send_to(msg.as_bytes(), peer);
                }
            }
        }
    });
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses multicast on the Mac loopback interface"]
fn mac_pair_discovery() -> Result<()> {
    // Both outputs must be discoverable on the same interface and SSDP port.
    let mut pending = Vec::new();
    for port in [19014, 19015] {
        let mut c = crate::config_test();
        c.addr.set_port(port);
        c.uuid = crate::platform::uuid()?;
        pending.push((
            format!("uuid:{}", c.uuid),
            format!("http://{}/device.xml", c.addr),
        ));
        start(Arc::new(c))?;
    }
    let probe = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket2::SockRef::from(&probe).set_multicast_if_v4(&Ipv4Addr::LOCALHOST)?;
    probe.set_multicast_ttl_v4(0)?;
    probe.set_read_timeout(Some(Duration::from_secs(2)))?;
    let request = b"M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nST: upnp:rootdevice\r\n\r\n";
    probe.send_to(request, (Ipv4Addr::new(239, 255, 255, 250), 1900))?;
    for _ in 0..16 {
        let mut buf = [0; 4096];
        let (n, from) = probe.recv_from(&mut buf)?;
        let msg = std::str::from_utf8(&buf[..n])?;
        if from.ip().is_loopback() && msg.starts_with("HTTP/1.1 200 OK") {
            pending.retain(|(id, location)| !(msg.contains(id) && msg.contains(location)));
        }
        if pending.is_empty() {
            return Ok(());
        }
    }
    anyhow::bail!("Missing SSDP output")
}
