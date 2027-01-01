//! The Android app's own key, for use on another device. It leaves the app only with a passphrase.

use anyhow::{Context, Result, ensure};
use ssh_key::{Algorithm, Cipher, Kdf, LineEnding, PrivateKey};
use std::io::{Read, Write};
use std::path::Path;

/// What the app asks for too. Whoever gets the file can guess without limit.
const SHORTEST: usize = 12;
const LONGEST: u64 = 1024;
/// As ssh-keygen does now. Each step makes guessing slower, and unlocking too.
const ROUNDS: u32 = 24;

/// Reads the passphrase from `input`, all of it, and writes the encrypted OpenSSH file to `output`.
/// Nothing else is stored, and no error repeats the passphrase.
pub fn device_key(path: &Path, input: impl Read, mut output: impl Write) -> Result<()> {
    let mut passphrase = String::new();
    let length = input.take(LONGEST + 1).read_to_string(&mut passphrase).ok().context("cannot read the passphrase")?;
    ensure!(length as u64 <= LONGEST, "the passphrase is too long");
    ensure!(passphrase.chars().count() >= SHORTEST, "the passphrase needs at least {SHORTEST} characters");
    // It has to fit on one line wherever it is asked for.
    ensure!(!passphrase.chars().any(char::is_control), "the passphrase has a character that cannot be typed");

    let key = PrivateKey::read_openssh_file(path).context("cannot open the device key")?;
    ensure!(key.algorithm() == Algorithm::Ed25519, "expected Ed25519");
    let (mut salt, mut check) = (vec![0; 16], [0; 4]);
    for random in [&mut salt[..], &mut check[..]] {
        aws_lc_rs::rand::fill(random).ok().context("the system has no random numbers")?;
    }
    let locked = key.encrypt_with(Cipher::Aes256Ctr, Kdf::Bcrypt { salt, rounds: ROUNDS }, u32::from_ne_bytes(check), &passphrase)?;
    output.write_all(locked.to_openssh(LineEnding::LF)?.as_bytes())?;
    Ok(output.flush()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_key::private::Ed25519Keypair;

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
