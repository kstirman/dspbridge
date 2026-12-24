//! Host primitives. Playback selects the implementation at compile time.
use anyhow::Result;

#[cfg(feature = "embedded")]
pub(crate) fn executable() -> Result<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        Ok("/proc/self/exe".into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(std::env::current_exe()?)
    }
}

#[cfg(any(feature = "embedded", not(target_os = "linux")))]
pub(crate) fn uuid() -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("no entropy"))?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    let s: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &s[..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..]
    ))
}

// Expand to the original expression on Linux, including its io::Error path.
#[cfg(target_os = "linux")]
macro_rules! playback_id {
    () => {
        std::fs::read_to_string("/proc/sys/kernel/random/uuid")
    };
}
#[cfg(not(target_os = "linux"))]
macro_rules! playback_id {
    () => {
        $crate::platform::uuid()
    };
}
pub(crate) use playback_id;

#[test]
fn distinct_playback_ids() {
    let id = playback_id!().unwrap();
    let value = id.trim();
    assert_eq!(value.len(), 36);
    assert_eq!(&value[14..15], "4");
    assert!(matches!(value.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    assert_ne!(value, playback_id!().unwrap().trim());
}
