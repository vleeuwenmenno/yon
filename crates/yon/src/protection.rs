//! Protect mobile Ed25519 keys in place. The server sees the same public key.
use anyhow::{Context, Result, ensure};
use ssh_key::{Algorithm, Cipher, Kdf, LineEnding, PrivateKey};
use std::io::Write;
use std::path::Path;

pub fn encrypted(path: &Path) -> Result<bool> {
    Ok(read(path)?.is_encrypted())
}

fn read(path: &Path) -> Result<PrivateKey> {
    ensure!(path.symlink_metadata()?.is_file(), "Expected a private key file");
    let key = PrivateKey::read_openssh_file(path).context("Cannot open private key")?;
    ensure!(key.algorithm() == Algorithm::Ed25519, "Expected Ed25519");
    Ok(key)
}

pub fn open(path: &Path, current: &str) -> Result<PrivateKey> {
    let key = read(path)?;
    if key.is_encrypted() {
        ensure!(!current.is_empty(), "Enter the current passphrase");
        key.decrypt(current).map_err(|_| anyhow::anyhow!("Incorrect passphrase or damaged key"))
    } else {
        ensure!(current.is_empty(), "This key has no passphrase");
        Ok(key)
    }
}

pub fn verify(path: &Path, current: &str) -> Result<()> {
    ensure!(!current.is_empty(), "Enter the current passphrase");
    open(path, current)?;
    Ok(())
}

pub fn lock(key: &PrivateKey, new: &str) -> Result<PrivateKey> {
    ensure!(new.chars().count() >= 12, "Use at least 12 characters");
    ensure!(new.len() <= 1024, "Use at most 1024 UTF-8 bytes");
    ensure!(!new.chars().any(char::is_control), "Passphrase contains a control character");
    let (mut salt, mut check) = (vec![0; 16], [0; 4]);
    for random in [&mut salt[..], &mut check[..]] {
        aws_lc_rs::rand::fill(random).ok().context("No system randomness")?;
    }
    Ok(key.encrypt_with(Cipher::Aes256Ctr, Kdf::Bcrypt { salt, rounds: 24 }, u32::from_ne_bytes(check), new)?)
}

/// Remove interrupted writes on startup without disturbing a live writer.
#[cfg(unix)]
pub fn clean_up(dir: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".changing")) else { continue };
        if id != "device_key" && !id.strip_prefix("identity-").is_some_and(|s| s.len() == 36 && s.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')) {
            continue;
        }
        let path = dir.join(id);
        let _guard = match std::fs::File::open(&path) {
            Ok(f) if f.try_lock().is_ok() && f.metadata().is_ok_and(|m| path.symlink_metadata().is_ok_and(|p| p.ino() == m.ino())) => Some(f),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            _ => continue,
        };
        let _ = std::fs::remove_file(entry.path());
    }
}

pub fn change(path: &Path, current: &str, new: &str) -> Result<()> {
    ensure!(!current.is_empty() || !new.is_empty(), "Enter a new passphrase");
    #[cfg(unix)]
    let original = {
        use std::os::unix::fs::MetadataExt;
        let file = std::fs::File::open(path)?;
        file.try_lock().context("Key already being changed")?;
        ensure!(file.metadata()?.ino() == path.symlink_metadata()?.ino(), "Key changed");
        // A killed writer can leave this file. Only the lock holder may clean it up.
        match std::fs::remove_file(path.with_extension("changing")) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        file
    };
    let key = open(path, current)?;
    let encoded = if new.is_empty() { key.to_openssh(LineEnding::LF)? } else { lock(&key, new)?.to_openssh(LineEnding::LF)? };
    // Use a private sibling so even a failed write cannot truncate the only copy.
    let temporary = path.with_extension("changing");
    let mut file = crate::system::private_file().write(true).create_new(true).open(&temporary)?;
    let result = (|| {
        file.write_all(encoded.as_bytes())?;
        file.sync_all()?;
        let checked = open(&temporary, new)?;
        ensure!(checked.public_key() == key.public_key() && checked.key_data() == key.key_data(), "Key verification failed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(original.metadata()?.ino() == path.symlink_metadata()?.ino(), "Key changed");
        }
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}
