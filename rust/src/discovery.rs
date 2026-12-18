use super::*;
use socket2::{Domain, Socket, Type};
use std::net::UdpSocket;
pub fn start(c: Arc<Config>) -> Result<()> {
    let group = Ipv4Addr::new(239, 255, 255, 250);
    let s = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
    s.set_reuse_address(true)?;
    s.bind(&SocketAddrV4::new(group, 1900).into())?;
    s.join_multicast_v4(&group, c.addr.ip())?;
    let rx: UdpSocket = s.into();
    let tx = Arc::new(UdpSocket::bind((*c.addr.ip(), 0))?);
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
 let rest=format!("USN: {usn}\r\nLOCATION: http://{}/device.xml\r\nCACHE-CONTROL: max-age=180\r\nSERVER: Linux UPnP/1.0 DSPBridge/0.1\r\n\r\n",c.addr);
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
