use super::*;
use ring::digest::{Context as Hash, SHA256};
use std::collections::BTreeMap;

const RATES: [u32; 6] = [44100, 48000, 88200, 96000, 176400, 192000];
type Files = BTreeMap<String, Vec<u8>>;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Bank {
    pub name: String,
    pub sha256: String,
    pub gain_db: f64,
    pub swap_channels: bool,
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name != "unity"
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn unity(rate: u32) -> String {
    include_str!("../unity.template").replace("{rate}", &rate.to_string())
}

pub fn init() -> Result<()> {
    fs::create_dir_all("filters/unity")?;
    for rate in RATES {
        let path = format!("filters/unity/unity-{rate}.yml");
        if Path::new(&path).exists() {
            ensure!(
                fs::read_to_string(path)? == unity(rate),
                "unexpected Unity profile"
            );
        } else {
            write_new(Path::new(&path), unity(rate).as_bytes())?;
        }
    }
    Ok(())
}

pub fn check_unity() -> Result<()> {
    for rate in RATES {
        ensure!(
            fs::read_to_string(format!("filters/unity/unity-{rate}.yml"))? == unity(rate),
            "Unity profile changed"
        );
    }
    Ok(())
}

// Accept the tested IEEE float format only. Walk padded RIFF chunks, including fact and LIST.
fn wav(bytes: &[u8], rate: u32) -> Result<&[u8]> {
    let u32le = |s: &[u8]| u32::from_le_bytes(s[..4].try_into().unwrap());
    ensure!(
        bytes.len() >= 12
            && &bytes[..4] == b"RIFF"
            && &bytes[8..12] == b"WAVE"
            && u32le(&bytes[4..]) as usize == bytes.len() - 8,
        "bad RIFF length or format"
    );
    let mut rest = &bytes[12..];
    let mut fmt = false;
    let mut data = None;
    while !rest.is_empty() {
        ensure!(rest.len() >= 8, "truncated header");
        let n = u32le(&rest[4..]) as usize;
        let padded = n.checked_add(n % 2).context("chunk overflow")?;
        ensure!(padded <= rest.len() - 8, "truncated chunk");
        let body = &rest[8..8 + n];
        match &rest[..4] {
            b"fmt " => {
                ensure!(
                    !fmt && (n == 16 || (n == 18 && body[16..] == [0, 0]))
                        && body[..4] == [3, 0, 2, 0]
                        && u32le(&body[4..]) == rate
                        && u32le(&body[8..]) == rate * 8
                        && body[12..16] == [8, 0, 32, 0],
                    "expected stereo IEEE float32 at {rate} Hz"
                );
                fmt = true;
            }
            b"data" => {
                ensure!(
                    fmt && data.is_none() && n == 65536 * 8,
                    "expected one 65536-frame impulse"
                );
                data = Some(body);
            }
            _ => {}
        }
        rest = &rest[8 + padded..];
    }
    data.context("missing impulse")
}

fn generate(src: &Path, gain: f64, swap: bool) -> Result<Files> {
    ensure!((-120.0..=0.0).contains(&gain), "gain must be -120 to 0 dB");
    let mut files = Files::new();
    for rate in &RATES[..4] {
        let name = format!("{rate}.wav");
        let path = src.join(&name);
        let meta = path
            .symlink_metadata()
            .with_context(|| path.display().to_string())?;
        ensure!(
            meta.is_file() && meta.len() <= 2_097_152,
            "expected regular WAV up to 2 MiB"
        );
        let bytes = fs::read(path)?;
        let data = wav(&bytes, *rate).with_context(|| name.clone())?;
        let base = unity(*rate);
        files.insert(
            format!("flat-{rate}.yml"),
            base.replace("gain: 0.0", "gain: -5.0").into_bytes(),
        );
        let mut yaml = base.replace("gain: 0.0", &format!("gain: {gain:?}"));
        let mut defs = String::from("filters:\n");
        for i in 0..2 {
            let offset = (i ^ usize::from(swap)) * 4;
            let mut raw = Vec::with_capacity(65536 * 8);
            let mut sum = 0.0;
            let mut peak = 0.0;
            for (j, frame) in data.chunks_exact(8).enumerate() {
                let v = f32::from_le_bytes(frame[offset..offset + 4].try_into()?) as f64;
                if j == 0 {
                    peak = v.abs();
                }
                ensure!(
                    v.is_finite() && peak > 0.0 && v.abs() <= peak,
                    "{rate} channel {i}: invalid or delayed impulse"
                );
                sum += v.abs();
                raw.extend(v.to_le_bytes());
            }
            ensure!(
                sum * 10f64.powf(gain / 20.0) < 0.99,
                "{rate} channel {i}: insufficient headroom"
            );
            let raw_name = format!("ch{i}-{rate}.raw");
            yaml += &format!("  - {{type: Filter, channel: {i}, names: [ch{i}]}}\n");
            defs+=&format!("  ch{i}: {{type: Conv, parameters: {{type: Raw, filename: \"{raw_name}\", format: FLOAT64LE}}}}\n");
            files.insert(raw_name, raw);
        }
        files.insert(format!("fir-{rate}.yml"), (yaml + &defs).into_bytes());
        files.insert(name, bytes);
    }
    Ok(files)
}

fn hash(files: &Files) -> String {
    let mut h = Hash::new(&SHA256);
    for (name, data) in files {
        h.update(name.as_bytes());
        h.update(ring::digest::digest(&SHA256, data).as_ref());
    }
    h.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Bank {
    pub fn dir(&self) -> PathBuf {
        Path::new("filters").join(&self.name)
    }
    pub fn load(name: &str) -> Result<Self> {
        ensure!(name_ok(name), "invalid bank name");
        let bank: Self =
            toml::from_str(&fs::read_to_string(format!("filters/{name}/filter.toml"))?)?;
        ensure!(
            bank.name == name && bank.dir().symlink_metadata()?.is_dir(),
            "bank identity mismatch"
        );
        Ok(bank)
    }
    pub fn verify(&self) -> Result<()> {
        ensure!(Self::load(&self.name)? == *self, "bank metadata mismatch");
        let files = generate(&self.dir(), self.gain_db, self.swap_channels)?;
        ensure!(hash(&files) == self.sha256, "source or gain changed");
        for (name, data) in files {
            let p = self.dir().join(&name);
            ensure!(
                p.symlink_metadata()?.is_file() && fs::read(p)? == data,
                "modified {name}"
            );
        }
        Ok(())
    }
}

pub fn import(name: &str, src: &Path, gain: f64, swap: bool) -> Result<()> {
    ensure!(
        name_ok(name),
        "use letters, digits, - or _ and a unique name"
    );
    let files = generate(src, gain, swap)?;
    let bank = Bank {
        name: name.into(),
        gain_db: gain,
        swap_channels: swap,
        sha256: hash(&files),
    };
    ensure!(!bank.dir().try_exists()?, "bank already exists");
    let tmp = Path::new("filters").join(format!(".import-{}", std::process::id()));
    fs::create_dir(&tmp)?;
    let result = (|| -> Result<()> {
        for (name, data) in files {
            write_new(&tmp.join(name), &data)?;
        }
        write_new(&tmp.join("filter.toml"), toml::to_string(&bank)?.as_bytes())?;
        check_engine(&tmp, "fir")?;
        fs::File::open(&tmp)?.sync_all()?;
        fs::rename(&tmp, bank.dir())?;
        fs::File::open("filters")?.sync_all()?;
        println!("Imported {bank:?}. No output changed.");
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(tmp);
    }
    result
}

pub fn list(active: Option<&Bank>) -> Result<()> {
    for entry in fs::read_dir("filters")? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name_ok(&name) {
            let bank = Bank::load(&name)?;
            bank.verify()?;
            println!("{} {bank:?}", if Some(&bank) == active { "*" } else { " " });
        }
    }
    Ok(())
}
