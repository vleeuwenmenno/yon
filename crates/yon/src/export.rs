//! The Android app's own key, for use on another device. It leaves the app only with a passphrase.

use anyhow::{Context, Result, ensure};
use ssh_key::LineEnding;
use std::io::{Read, Write};
use std::path::Path;

/// The optional current passphrase precedes the new export passphrase, separated by NUL.
pub fn device_key(path: &Path, input: impl Read, mut output: impl Write) -> Result<()> {
    let mut data = zeroize::Zeroizing::new(String::new());
    let length = input.take(65537).read_to_string(&mut data).ok().context("Cannot read passphrase")?;
    ensure!(length <= 65536, "Passphrase too long");
    let (current, new) = data.split_once('\0').unwrap_or(("", &data));
    let key = crate::protection::open(path, current)?;
    let locked = crate::protection::lock(&key, new)?;
    output.write_all(locked.to_openssh(LineEnding::LF)?.as_bytes())?;
    Ok(output.flush()?)
}

pub fn command(home: &Path, id: &str, input: impl std::io::Read) -> Result<serde_json::Value> {
    use crate::protection::{change, encrypted, verify};
    use serde_json::json;
    use std::io::Read;
    use zeroize::Zeroizing;
    #[derive(serde::Deserialize)]
    #[serde(tag = "op", rename_all = "lowercase")]
    enum Action {
        Protection,
        VerifyKey { current: String },
        Protect { current: String, new: String },
    }
    ensure!(
        id == "device_key" || id.strip_prefix("identity-").is_some_and(|s| s.len() == 36 && s.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')),
        "Invalid key"
    );
    let path = home.join(id);
    let mut data = Zeroizing::new(Vec::new());
    input.take(65537).read_to_end(&mut data)?;
    ensure!(data.len() <= 65536, "Request too large");
    match serde_json::from_slice(&data).ok().context("Invalid key request")? {
        Action::Protection => return Ok(json!({"encrypted":encrypted(&path)?})),
        Action::VerifyKey { current } => verify(&path, &Zeroizing::new(current))?,
        Action::Protect { current, new } => change(&path, &Zeroizing::new(current), &Zeroizing::new(new))?,
    }
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_key::{Algorithm, PrivateKey, private::Ed25519Keypair};

    /// A device key as the app makes it, in a directory that goes away.
    struct Device(std::path::PathBuf, PrivateKey);

    impl Device {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("yon-export-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let key = PrivateKey::new(Ed25519Keypair::from_seed(&[7; 32]).into(), "yon-android").unwrap();
            std::fs::write(dir.join("device_key"), key.to_openssh(LineEnding::LF).unwrap()).unwrap();
            Self(dir, key)
        }
        fn export(&self, passphrase: &[u8]) -> Result<String> {
            let mut out = Vec::new();
            let result = device_key(&self.0.join("device_key"), passphrase, &mut out);
            assert!(result.is_ok() || out.is_empty());
            result.map(|()| String::from_utf8(out).unwrap())
        }
    }
    impl Drop for Device {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn mobile_key_lifecycle_preserves_identity() {
        use serde_json::json;
        let device = Device::new("lifecycle");
        let path = device.0.join("device_key");
        let call = |request: serde_json::Value| command(&device.0, "device_key", request.to_string().as_bytes());
        let status = || call(json!({"op":"protection"})).unwrap()["encrypted"].as_bool().unwrap();
        let change = |current: &str, new: &str| call(json!({"op":"protect","current":current,"new":new}));
        let first = "first trial é phrase";
        let second = "a different password";
        assert!(!status());
        assert!(change("", "short").is_err());
        assert!(command(&device.0, "../device_key", br#"{"op":"protection"}"#.as_slice()).is_err());
        change("", first).unwrap();
        assert!(status());
        let before = std::fs::read(&path).unwrap();
        assert!(change("incorrect", "").is_err());
        assert!(change("", second).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        call(json!({"op":"verifykey","current":first})).unwrap();
        change(first, second).unwrap();
        assert!(call(json!({"op":"verifykey","current":first})).is_err());
        assert!(device.export(first.as_bytes()).is_err());
        let export = device.export(format!("{second}\0{first}").as_bytes()).unwrap();
        let copy = PrivateKey::from_openssh(export).unwrap().decrypt(first).unwrap();
        assert_eq!(copy.key_data(), device.1.key_data());
        change(second, "").unwrap();
        assert!(!status());
        assert_eq!(PrivateKey::read_openssh_file(&path).unwrap().key_data(), device.1.key_data());
        assert_eq!(std::fs::read_dir(&device.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn startup_preserves_active_changes_only() {
        let device = Device::new("cleanup");
        let key = std::fs::File::open(device.0.join("device_key")).unwrap();
        key.try_lock().unwrap();
        let tmp = device.0.join("device_key.changing");
        let orphan = device.0.join("identity-12345678-1234-1234-1234-123456789abc.changing");
        std::fs::write(&tmp, "active").unwrap();
        std::fs::write(&orphan, "stale").unwrap();
        crate::protection::clean_up(&device.0);
        assert!(tmp.exists() && !orphan.exists());
        drop(key);
        crate::protection::clean_up(&device.0);
        assert!(!tmp.exists());
    }

    #[test]
    fn an_exported_key_opens_only_with_its_passphrase() {
        let device = Device::new("opens");
        let text = device.export("correct horse é battery".as_bytes()).unwrap();
        // What the iPhone app checks when it imports a file.
        let locked = PrivateKey::from_openssh(&text).unwrap();
        assert!(text.len() <= 65536 && locked.public_key().algorithm() == Algorithm::Ed25519);
        assert!(locked.is_encrypted());
        assert_eq!(locked.public_key().key_data(), device.1.public_key().key_data());
        assert!(locked.decrypt("correct horse e battery").is_err());
        assert!(locked.decrypt("").is_err());
        let opened = locked.decrypt("correct horse é battery").unwrap();
        assert_eq!(opened.public_key(), device.1.public_key());
        assert_eq!(opened.key_data(), device.1.key_data());

        // The app's own key stays as it was, alone, and a second export shares nothing with the first.
        assert_eq!(std::fs::read_dir(&device.0).unwrap().count(), 1);
        assert!(!PrivateKey::read_openssh_file(&device.0.join("device_key")).unwrap().is_encrypted());
        let again = PrivateKey::from_openssh(device.export("correct horse é battery".as_bytes()).unwrap()).unwrap();
        assert_ne!(again.kdf(), locked.kdf());
    }

    #[test]
    fn a_passphrase_that_will_not_do_exports_nothing() {
        let device = Device::new("refuses");
        for bad in [&b""[..], b"elevenchars", b"two lines\nof text", b"not utf-8 \xff\xff\xff", &[b'a'; 1025]] {
            let error = format!("{:#}", device.export(bad).unwrap_err());
            assert!(bad.is_empty() || !error.contains(&*String::from_utf8_lossy(bad)), "{error}");
        }
    }
}
