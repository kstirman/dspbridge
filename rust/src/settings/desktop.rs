//! One-shot setup calls from the desktop UI. No polling in the playback process.
use super::*;
use std::io::Read;

fn identify(addr: SocketAddrV4) -> Result<(Ipv4Addr, String)> {
    ensure!(
        addr.port() > 0 && (addr.ip().is_private() || addr.ip().is_loopback()),
        "Enter the renderer's private IPv4 address and HTTP port"
    );
    let route = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    route.connect(addr)?;
    let std::net::SocketAddr::V4(local) = route.local_addr()? else {
        bail!("IPv4 required")
    };
    ensure!(
        local.ip().octets()[..3] == addr.ip().octets()[..3],
        "Use the same private /24 network"
    );
    let response = crate::agent()
        .get(&format!("http://{addr}/description.xml"))
        .timeout(Duration::from_secs(5))
        .call()
        .context("Cannot reach renderer description")?;
    ensure!(response.status() == 200, "Unexpected renderer response");
    let mut xml = String::new();
    response
        .into_reader()
        .take(131073)
        .read_to_string(&mut xml)?;
    ensure!(
        xml.len() <= 131072 && !xml.contains("<!DOCTYPE"),
        "Invalid renderer description"
    );
    let doc = xmltree::Element::parse(xml.as_bytes())?;
    let device = doc.get_child("device").context("Missing device")?;
    ensure!(
        doc.get_child("URLBase").is_some()
            && ["modelName", "manufacturer", "friendlyName"]
                .iter()
                .all(|&k| device.get_child(k).is_some()),
        "Incompatible renderer description"
    );
    let id = device
        .get_child("UDN")
        .and_then(|e| e.get_text())
        .context("Missing UDN")?;
    ensure!(
        id.starts_with("uuid:")
            && id.len() > 5
            && id.len() <= 256
            && id.bytes().all(|b| b.is_ascii_graphic()),
        "Invalid renderer UDN"
    );
    Ok((*local.ip(), id.into_owned()))
}

fn summary(c: &Config) {
    let ports = c
        .audirvana_ports
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    println!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}",
        c.renderer,
        c.listen_ip,
        c.renderer_udn,
        c.source_port,
        ports,
        c.active.as_ref().map_or("", |b| b.name.as_str()),
        c.previous.is_some()
    );
}

pub(super) fn cli(path: &Path, args: &[&str]) -> Result<()> {
    if let ["identify", target] = args {
        let (ip, id) = identify(target.parse().context("Expected IPv4:port")?)?;
        println!("{ip}\t{id}");
        return Ok(());
    }
    let existing = match path.symlink_metadata() {
        Ok(meta) => {
            ensure!(meta.is_file(), "Expected regular configuration file");
            Some(fs::read_to_string(path)?)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if let ["show"] = args {
        if let Some(data) = existing {
            let c: Config = toml::from_str(&data)?;
            c.validate()?;
            summary(&c);
        }
        return Ok(());
    }
    let ["save", target, id, source, ports] = args else {
        bail!("Unknown setup request")
    };
    let target: SocketAddrV4 = target.parse()?;
    let (ip, observed) = identify(target)?;
    ensure!(
        *id == observed,
        "Renderer changed. Check the address and verify its identity again."
    );
    let mut c: Config = toml::from_str(
        existing
            .as_deref()
            .unwrap_or(include_str!("../example.toml")),
    )?;
    c.listen_ip = ip;
    c.renderer = target;
    c.renderer_udn = observed;
    c.source_port = source.parse().context("Invalid MinimServer port")?;
    c.audirvana_ports = if ports.is_empty() {
        Vec::new()
    } else {
        ports
            .split(',')
            .map(|s| s.trim().parse())
            .collect::<std::result::Result<_, _>>()
            .context("Enter comma-separated Studio audio ports")?
    };
    ensure!(c.audirvana_ports.len() <= 16, "Too many Studio ports");
    if !c.audirvana_ports.is_empty() && c.transport_lock.is_none() {
        c.transport_lock = Some(env::current_dir()?.join("transport.lock"));
    }
    if existing.is_none() {
        c.off.uuid = uuid()?;
        c.on.uuid = uuid()?;
        c.validate()?;
        bank::init()?;
    }
    c.check()?;
    let data = toml::to_string_pretty(&c)?;
    if let Some(old) = existing {
        if old != data {
            fs::create_dir_all("history")?;
            write_new(
                &Path::new("history").join(format!("{}.toml", uuid()?)),
                old.as_bytes(),
            )?;
            ensure!(
                fs::read_to_string(path)? == old,
                "Concurrent configuration change"
            );
            save(path, data.as_bytes())?;
        }
    } else {
        write_new(path, data.as_bytes())?;
    }
    summary(&c);
    Ok(())
}
