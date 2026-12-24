//! Managed embedded pair. No settings polling or additional daemon.
mod bank;
#[cfg(target_os = "macos")]
mod desktop;
use crate::platform::uuid;
use anyhow::{bail, ensure, Context, Result};
use bank::Bank;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const HELP: &str = "dspbridge-rust [--config PATH] COMMAND
init LISTEN_IP RENDERER_IP:PORT UDN
config show | config validate | config status
filters import NAME DIRECTORY GAIN_DB [--swap]
filters list | filters activate NAME [--restart]
rollback [--restart]
run off | run on";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u8,
    listen_ip: Ipv4Addr,
    renderer: SocketAddrV4,
    renderer_udn: String,
    source_port: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    audirvana_ports: Vec<u16>,
    engine: String,
    delivery: String,
    album_prefetch: String,
    prepare_seek: bool,
    confirm_transport: bool,
    diagnostics: bool,
    frame_signal: bool,
    status_socket: Option<PathBuf>,
    transport_lock: Option<PathBuf>,
    off: Off,
    on: On,
    active: Option<Bank>,
    previous: Option<Bank>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Off {
    unit: String,
    name: String,
    port: u16,
    uuid: String,
    native_depth: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct On {
    unit: String,
    name: String,
    port: u16,
    uuid: String,
    handoff: bool,
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = fs::File::create_new(path).with_context(|| path.display().to_string())?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}

fn check_engine(dir: &Path, profile: &str) -> Result<()> {
    ensure!(
        Command::new(env::current_exe()?)
            .current_dir(dir)
            .arg("--check-profiles")
            .env("PROFILE", profile)
            .env("DSP_ENGINE", "embedded")
            .status()?
            .success(),
        "profile validation failed"
    );
    Ok(())
}

impl Config {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1 && self.engine == "embedded",
            "expected version 1 embedded"
        );
        ensure!(
            (self.listen_ip.is_private() || self.listen_ip.is_loopback())
                && (self.renderer.ip().is_private() || self.renderer.ip().is_loopback())
                && self.renderer.port() > 0
                && self.source_port > 0
                && self.renderer_udn.starts_with("uuid:")
                && self.renderer_udn.len() > 5
                && !self.renderer_udn.chars().any(char::is_whitespace),
            "check local IPv4 addresses, ports and renderer UDN"
        );
        ensure!(
            self.on.port != self.off.port
                && self.on.port > 0
                && self.off.port > 0
                && self.on.uuid != self.off.uuid
                && self.off.name != self.on.name,
            "outputs need distinct ports, UUIDs and names"
        );
        ensure!(self.on.unit != self.off.unit, "duplicate unit");
        for unit in [&self.off.unit, &self.on.unit] {
            ensure!(
                unit.starts_with("dspbridge")
                    && unit.ends_with(".service")
                    && unit
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"@.-_".contains(&b)),
                "invalid DSPBridge service"
            );
        }
        for (name, id) in [
            (&self.off.name, &self.off.uuid),
            (&self.on.name, &self.on.uuid),
        ] {
            ensure!(
                !name.trim().is_empty()
                    && !name.chars().any(char::is_control)
                    && id.len() == 36
                    && id
                        .bytes()
                        .enumerate()
                        .all(|(i, b)| if [8, 13, 18, 23].contains(&i) {
                            b == b'-'
                        } else {
                            b.is_ascii_hexdigit()
                        }),
                "invalid output identity"
            );
        }
        ensure!(
            matches!(self.delivery.as_str(), "standard" | "buffered" | "burst")
                && matches!(self.album_prefetch.as_str(), "off" | "1" | "adaptive"),
            "bad delivery or album_prefetch"
        );
        if !self.audirvana_ports.is_empty() {
            ensure!(self.confirm_transport && self.transport_lock.is_some()
                && self.audirvana_ports.iter().all(|p| *p>=1024 && ![self.on.port,self.off.port,self.source_port].contains(p)),
                "Audirvana requires dedicated local ports, confirm_transport and a shared transport_lock");
        }
        for path in [&self.transport_lock, &self.status_socket]
            .into_iter()
            .flatten()
        {
            ensure!(
                path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0),
                "expected absolute path"
            );
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        self.validate()?;
        bank::check_unity()?;
        check_engine(Path::new("filters/unity"), "unity")?;
        if let Some(bank) = &self.active {
            bank.verify()?;
            check_engine(&bank.dir(), "fir")?;
        }
        Ok(())
    }

    fn dir(&self, on: bool) -> Result<PathBuf> {
        if on {
            Ok(self
                .active
                .as_ref()
                .context("activate a filter bank first")?
                .dir())
        } else {
            Ok("filters/unity".into())
        }
    }

    fn run(&self, on: bool) -> Result<()> {
        let dir = self.dir(on)?;
        if on {
            self.active.as_ref().unwrap().verify()?;
        } else {
            bank::check_unity()?;
        }
        let mut command = self.command(on)?;
        command.current_dir(dir);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            Err(command.exec().into())
        }
        #[cfg(not(unix))]
        anyhow::bail!("managed startup unavailable on this platform")
    }

    fn command(&self, on: bool) -> Result<Command> {
        let mut command = Command::new(crate::platform::executable()?);
        let (name, port, id) = if on {
            (&self.on.name, self.on.port, &self.on.uuid)
        } else {
            (&self.off.name, self.off.port, &self.off.uuid)
        };
        for k in [
            "CAMILLA",
            "BYPASS",
            "DSP_STATUS_SOCKET",
            "TRANSPORT_LOCK",
            "AUDIRVANA_PORT",
        ] {
            command.env_remove(k);
        }
        for (k, v) in [
            ("BRIDGE_NAME", name.as_str()),
            ("BRIDGE_UUID", id),
            ("RENDERER_UDN", &self.renderer_udn),
            ("PROFILE", if on { "fir" } else { "unity" }),
            ("DSP_ENGINE", &self.engine),
            ("DELIVERY_MODE", &self.delivery),
            ("ALBUM_PREFETCH", &self.album_prefetch),
        ] {
            command.env(k, v);
        }
        for (k, v) in [
            ("CHECK_PROFILES", true),
            ("FIR_HANDOFF", on && self.on.handoff),
            ("UNITY_NATIVE_DEPTH", !on && self.off.native_depth),
            ("FRAME_SIGNAL", self.frame_signal),
            ("CONFIRM_TRANSPORT", self.confirm_transport),
            ("DSP_DIAGNOSTICS", self.diagnostics),
            ("PREPARE_SEEK", self.prepare_seek),
        ] {
            command.env(k, if v { "1" } else { "0" });
        }
        command.env(
            "LISTEN",
            SocketAddrV4::new(self.listen_ip, port).to_string(),
        );
        command.env("RENDERER", self.renderer.to_string());
        command.env("SOURCE_PORT", self.source_port.to_string());
        if !self.audirvana_ports.is_empty() {
            command.env(
                "AUDIRVANA_PORT",
                self.audirvana_ports
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        if let Some(p) = &self.status_socket {
            command.env("DSP_STATUS_SOCKET", p);
        }
        if self.confirm_transport {
            command.env(
                "TRANSPORT_LOCK",
                self.transport_lock
                    .clone()
                    .unwrap_or(env::current_dir()?.join("transport.lock")),
            );
        }
        Ok(command)
    }
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = PathBuf::from(format!(".config-{}", uuid()?));
    write_new(&tmp, bytes)?;
    fs::rename(tmp, path)?;
    fs::File::open(".")?.sync_all()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn running(c: &Config, on: bool) -> Result<()> {
    let (unit, id, port) = if on {
        (c.on.unit.as_str(), &c.on.uuid, c.on.port)
    } else {
        (c.off.unit.as_str(), &c.off.uuid, c.off.port)
    };
    let out = Command::new("systemctl")
        .args(["--user", "show", "-p", "MainPID", "--value", unit])
        .output()?;
    let pid = std::str::from_utf8(&out.stdout)?.trim().parse::<u32>()?;
    ensure!(out.status.success() && pid > 0, "{unit} inactive");
    let dir = fs::read_link(format!("/proc/{pid}/cwd"))?;
    ensure!(
        dir == c.dir(on)?.canonicalize()?
            && fs::read_link(format!("/proc/{pid}/exe"))? == env::current_exe()?,
        "{unit} directory or binary differs: {}",
        dir.display()
    );
    let vars = fs::read(format!("/proc/{pid}/environ"))?;
    for (k, v) in c.command(on)?.get_envs() {
        let key = k.as_encoded_bytes();
        let actual = vars
            .split(|b| *b == 0)
            .find_map(|pair| pair.strip_prefix(key)?.strip_prefix(b"="));
        ensure!(
            actual == v.map(|x| x.as_encoded_bytes()),
            "{unit} setting differs: {k:?}"
        );
    }
    verify_output(c, port, id)?;
    println!("{unit} PID {pid} {}", dir.display());
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn running(c: &Config, on: bool) -> Result<()> {
    let (name, port, id) = if on {
        (&c.on.name, c.on.port, &c.on.uuid)
    } else {
        (&c.off.name, c.off.port, &c.off.uuid)
    };
    verify_output(c, port, id)?;
    println!("{name} on port {port}: UPnP identity verified (endpoint only)");
    Ok(())
}

fn verify_output(c: &Config, port: u16, id: &str) -> Result<()> {
    let xml = crate::agent()
        .get(&format!("http://{}:{port}/device.xml", c.listen_ip))
        .timeout(Duration::from_secs(1))
        .call()?
        .into_string()?;
    let doc = xmltree::Element::parse(xml.as_bytes())?;
    ensure!(
        doc.get_child("device")
            .and_then(|d| d.get_child("UDN"))
            .and_then(|e| e.get_text())
            .as_deref()
            == Some(format!("uuid:{id}").as_str()),
        "unexpected output"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn restart(c: &Config) -> Result<()> {
    ensure!(
        Command::new("systemctl")
            .args(["--user", "restart", c.on.unit.as_str()])
            .status()?
            .success(),
        "restart failed"
    );
    for _ in 0..40 {
        if running(c, true).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    running(c, true)
}

fn activate(mut c: Config, path: &Path, old: &str, bank: Bank, apply: bool) -> Result<()> {
    ensure!(c.active.as_ref() != Some(&bank), "already selected");
    #[cfg(not(target_os = "linux"))]
    ensure!(
        !apply,
        "--restart requires systemd. Save without --restart and restart the on output manually."
    );
    if apply {
        running(&c, true).context("start the existing managed FIR service before --restart")?;
    }
    c.previous = c.active.replace(bank);
    c.check()?;
    fs::create_dir_all("history")?;
    write_new(
        &Path::new("history").join(format!("{}.toml", uuid()?)),
        old.as_bytes(),
    )?;
    ensure!(fs::read_to_string(path)? == old, "concurrent config change");
    save(path, toml::to_string_pretty(&c)?.as_bytes())?;
    #[cfg(target_os = "linux")]
    if apply {
        if let Err(e) = restart(&c) {
            save(path, old.as_bytes()).context("restore config from history")?;
            restart(&toml::from_str(old)?).with_context(|| {
                format!("apply failed ({e}), config restored but recovery restart failed")
            })?;
            bail!("apply failed ({e}), restored previous service");
        }
    }
    if !apply {
        println!("Selection saved. Start or restart the on output to apply.");
    }
    Ok(())
}

fn management_lock() -> Result<fs::File> {
    let f = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(".management.lock")?;
    f.try_lock()
        .context("another management command is active")?;
    Ok(f)
}

pub fn cli() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let mut a: Vec<_> = args.iter().map(String::as_str).collect();
    let file = if a.first() == Some(&"--config") {
        ensure!(a.len() > 2, "{HELP}");
        let p = a[1];
        a.drain(..2);
        PathBuf::from(p)
    } else {
        PathBuf::from("dspbridge.toml")
    };
    if matches!(a.as_slice(), ["--help"] | ["help"]) {
        println!("{HELP}");
        return Ok(());
    }
    let path = Path::new(file.file_name().context("config filename")?);
    let cwd = env::current_dir()?;
    let init = matches!(a.as_slice(), ["init", _, _, _]);
    if let Some(parent) = file.parent().filter(|p| !p.as_os_str().is_empty()) {
        if init {
            fs::create_dir_all(parent)?;
        }
        env::set_current_dir(parent)?;
    }
    #[cfg(target_os = "macos")]
    if let ["desktop", args @ ..] = a.as_slice() {
        let _guard = management_lock()?;
        return desktop::cli(path, args);
    }
    let _lock = if matches!(
        a.as_slice(),
        ["init", ..] | ["filters", "import" | "activate", ..] | ["rollback", ..]
    ) {
        Some(management_lock()?)
    } else {
        None
    };
    if let ["init", ip, target, udn] = a.as_slice() {
        ensure!(!path.try_exists()?, "config exists");
        let mut c: Config = toml::from_str(include_str!("example.toml"))?;
        c.listen_ip = ip.parse()?;
        c.renderer = target.parse()?;
        c.renderer_udn = udn.to_string();
        c.off.uuid = uuid()?;
        c.on.uuid = uuid()?;
        c.validate()?;
        bank::init()?;
        c.check()?;
        write_new(path, toml::to_string_pretty(&c)?.as_bytes())?;
        return Ok(());
    }
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected regular config"
    );
    let old = fs::read_to_string(path)?;
    let c: Config = toml::from_str(&old)?;
    c.validate()?;
    match a.as_slice() {
        ["config", "show"] => println!("{}", toml::to_string_pretty(&c)?),
        ["config", "validate"] => c.check()?,
        ["config", "status"] => {
            running(&c, false)?;
            if c.active.is_some() {
                running(&c, true)?;
            }
        }
        ["run", mode @ ("on" | "off")] => return c.run(*mode == "on"),
        ["filters", "list"] => bank::list(c.active.as_ref())?,
        ["filters", "import", name, dir, gain]
        | ["filters", "import", name, dir, gain, "--swap"] => {
            bank::import(name, &cwd.join(dir), gain.parse()?, a.len() == 6)?
        }
        ["filters", "activate", name] | ["filters", "activate", name, "--restart"] => {
            activate(c, path, &old, Bank::load(name)?, a.len() == 4)?
        }
        ["rollback"] | ["rollback", "--restart"] => {
            let bank = c.previous.clone().context("no prior bank")?;
            activate(c, path, &old, bank, a.len() == 2)?;
        }
        _ => bail!("{HELP}"),
    }
    Ok(())
}
