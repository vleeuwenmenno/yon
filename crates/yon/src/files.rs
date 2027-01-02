//! What the client remembers: the keys of servers, and which of the user's keys worked where.

use crate::system::{config_dir, make_private_dir, private_file, state_dir};
use anyhow::{Context, Result};
use std::fs::Metadata;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use yon_wire::proof::HostKey;

#[derive(Debug, PartialEq, Eq)]
pub enum Known {
    /// Never seen.
    No,
    /// The key we remember.
    Yes,
    /// Another key than the one we remember.
    Changed,
}

pub fn known_hosts() -> PathBuf {
    config_dir().join("known_hosts")
}

/// Refuses what belongs to another user, and what others can write to or, if it is `secret`, use at
/// all. Root can change anything anyway, so it may own it.
#[cfg(unix)]
pub fn check_access(metadata: &Metadata, secret: bool) -> Result<()> {
    check_access_for(rustix::process::geteuid().as_raw(), metadata, secret)
}
#[cfg(unix)]
fn check_access_for(user: u32, metadata: &Metadata, secret: bool) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let (rights, problem) =
        if secret { (0o077, "others have access to it; run chmod go= on it") } else { (0o022, "others can write to it; run chmod go-w on it") };
    anyhow::ensure!([user, 0].contains(&metadata.uid()), "it belongs to another user");
    anyhow::ensure!(metadata.mode() & rights == 0, problem);
    Ok(())
}
/// Windows keeps others out of the user's folders.
#[cfg(windows)]
pub fn check_access(_: &Metadata, _: bool) -> Result<()> {
    Ok(())
}

/// Whoever can write to the file of known hosts, or put another in its place, can pose as a server.
fn check_hosts_file(file: &Path) -> Result<()> {
    let dir = file.parent().unwrap_or(file);
    match std::fs::metadata(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        result => check_access(&result?, false).with_context(|| dir.display().to_string())?,
    }
    let metadata = match std::fs::symlink_metadata(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        result => result.with_context(|| file.display().to_string())?,
    };
    #[cfg(unix)]
    anyhow::ensure!(metadata.is_file(), "{} must be a regular file", file.display());
    check_access(&metadata, false).with_context(|| file.display().to_string())
}

/// Compares a server's key with the one in the file: lines of a name and a key.
pub fn check_host(file: &Path, name: &str, key: &HostKey) -> Result<Known> {
    check_hosts_file(file)?;
    Ok(compare(&read(file)?, name, key))
}

fn compare(text: &str, name: &str, key: &HostKey) -> Known {
    let key = key.to_openssh();
    let mut result = Known::No;
    for line in text.lines() {
        let Some((n, known)) = line.split_once(' ') else { continue };
        if n == name {
            if known.trim() != key {
                return Known::Changed;
            }
            result = Known::Yes;
        }
    }
    result
}

pub fn remember_host(file: &Path, name: &str, key: &HostKey) -> Result<()> {
    make_dir(file)?;
    check_hosts_file(file)?;
    let mut out = private_file().read(true).append(true).create(true).open(file).with_context(|| file.display().to_string())?;
    // Another tab or process may have approved a different key while the card was open.
    // Read through the locked handle, including on Windows where locks are mandatory.
    out.lock().context("Cannot lock known hosts")?;
    let mut text = String::new();
    out.read_to_string(&mut text)?;
    match compare(&text, name, key) {
        Known::Changed => anyhow::bail!("The key of {name} changed while awaiting approval. Connection refused."),
        Known::Yes => return Ok(()),
        Known::No => {}
    }
    let gap = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
    out.write_all(format!("{gap}{name} {}\n", key.to_openssh()).as_bytes())?;
    Ok(())
}

fn last_keys() -> PathBuf {
    state_dir().join("last_keys")
}

/// Fingerprint of the key that worked last time.
pub fn last_key(name: &str) -> Option<String> {
    let text = read(&last_keys()).ok()?;
    text.lines().find_map(|l| l.split_once(' ').filter(|(n, _)| *n == name)).map(|(_, key)| key.to_owned())
}

/// Losing this only costs a round trip next time, so errors are ignored.
pub fn remember_key(name: &str, fingerprint: &str) {
    if last_key(name).as_deref() == Some(fingerprint) {
        return;
    }
    let file = last_keys();
    let others: String = read(&file).unwrap_or_default().lines().filter(|l| l.split(' ').next() != Some(name)).flat_map(|l| [l, "\n"]).collect();
    let new = file.with_extension(std::process::id().to_string());
    let _ = make_dir(&file);
    let _ = std::fs::write(&new, format!("{others}{name} {fingerprint}\n")).and_then(|()| std::fs::rename(&new, &file));
}

fn read(file: &Path) -> Result<String> {
    match std::fs::read_to_string(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        text => text.with_context(|| file.display().to_string()),
    }
}

fn make_dir(file: &Path) -> Result<()> {
    let dir = file.parent().unwrap_or(file);
    make_private_dir(dir).with_context(|| dir.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_approvals_accept_only_one_host_key() {
        let file = std::env::temp_dir().join(format!("yon-approve-{}/known_hosts", std::process::id()));
        let barrier = std::sync::Barrier::new(2);
        let approve = |key| {
            assert_eq!(check_host(&file, "server", &key).unwrap(), Known::No);
            barrier.wait();
            remember_host(&file, "server", &key).is_ok()
        };
        let a = HostKey([1; 32]);
        let b = HostKey([2; 32]);
        let first = std::thread::scope(|scope| {
            let other = scope.spawn(|| approve(b));
            let accepted = approve(a);
            assert_ne!(accepted, other.join().unwrap());
            accepted
        });
        let (winner, other) = if first { (a, b) } else { (b, a) };
        remember_host(&file, "server", &winner).unwrap();
        assert_eq!(read(&file).unwrap().lines().count(), 1);
        assert!(remember_host(&file, "server", &other).is_err());
        assert_eq!(check_host(&file, "server", &other).unwrap(), Known::Changed);
        std::fs::write(&file, format!("server {}\nserver {}\n", a.to_openssh(), b.to_openssh())).unwrap();
        for key in [a, b] {
            assert_eq!(check_host(&file, "server", &key).unwrap(), Known::Changed);
        }
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn hosts_are_remembered_and_changes_noticed() {
        let file = std::env::temp_dir().join(format!("yon-test-{}/known_hosts", std::process::id()));
        let (a, b) = (HostKey([1; 32]), HostKey([2; 32]));
        assert_eq!(check_host(&file, "[x]:444", &a).unwrap(), Known::No);
        remember_host(&file, "[x]:444", &a).unwrap();
        assert_eq!(check_host(&file, "[x]:444", &a).unwrap(), Known::Yes);
        assert_eq!(check_host(&file, "[x]:444", &b).unwrap(), Known::Changed);
        assert_eq!(check_host(&file, "[x]:445", &a).unwrap(), Known::No, "another port is another server");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.trim_end()).unwrap();
        remember_host(&file, "[y]:444", &b).unwrap();
        assert_eq!(check_host(&file, "[x]:444", &a).unwrap(), Known::Yes);
        assert_eq!(check_host(&file, "[y]:444", &b).unwrap(), Known::Yes);
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn known_hosts_that_others_can_change_are_refused() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let file = std::env::temp_dir().join(format!("yon-hosts-{}/known_hosts", std::process::id()));
        let (dir, key) = (file.parent().unwrap(), HostKey([1; 32]));
        let allow = |path: &Path, mode| std::fs::set_permissions(path, PermissionsExt::from_mode(mode)).unwrap();
        make_dir(&file).unwrap();
        allow(dir, 0o770);
        assert!(check_host(&file, "x", &key).is_err() && remember_host(&file, "x", &key).is_err(), "others could make the file");
        assert!(!file.exists());
        allow(dir, 0o755);
        remember_host(&file, "x", &key).unwrap();
        for (path, good, bad) in [(&*file, 0o644, [0o620, 0o602]), (dir, 0o755, [0o720, 0o1777])] {
            for mode in bad {
                allow(path, mode);
                let error = format!("{:#}", check_host(&file, "x", &key).unwrap_err());
                assert!(error.starts_with(&format!("{}: others can write", path.display())), "{error}");
                assert!(remember_host(&file, "y", &key).is_err());
            }
            allow(path, good);
            assert_eq!(check_host(&file, "x", &key).unwrap(), Known::Yes);
        }
        assert_eq!(check_host(&file, "y", &key).unwrap(), Known::No, "nothing was added");

        let metadata = std::fs::metadata(&file).unwrap();
        assert!(check_access_for(metadata.uid(), &metadata, false).is_ok());
        if metadata.uid() != 0 {
            assert!(check_access_for(metadata.uid() + 1, &metadata, false).is_err(), "the file of another user");
        }
        let link = dir.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(check_host(&link, "x", &key).is_err() && remember_host(&link, "x", &key).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
