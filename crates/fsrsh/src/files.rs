//! What the client remembers: the keys of servers, and which of the user's keys worked where.

use crate::target::{config_dir, state_dir};
use anyhow::{Context, Result};
use fsrsh_wire::proof::HostKey;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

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

/// Compares a server's key with the one in the file: lines of a name and a key.
pub fn check_host(file: &Path, name: &str, key: &HostKey) -> Result<Known> {
    let (key, mut seen) = (key.to_openssh(), false);
    for line in read(file)?.lines() {
        let Some((n, known)) = line.split_once(' ') else { continue };
        if n == name {
            if known.trim() == key {
                return Ok(Known::Yes);
            }
            seen = true;
        }
    }
    Ok(if seen { Known::Changed } else { Known::No })
}

pub fn remember_host(file: &Path, name: &str, key: &HostKey) -> Result<()> {
    make_dir(file)?;
    let mut out = OpenOptions::new().append(true).create(true).mode(0o600).open(file).with_context(|| file.display().to_string())?;
    // A file edited by hand may lack its last line break.
    let gap = if read(file)?.is_empty() || read(file)?.ends_with('\n') { "" } else { "\n" };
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
    DirBuilder::new().recursive(true).mode(0o700).create(dir).with_context(|| dir.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_remembered_and_changes_noticed() {
        let file = std::env::temp_dir().join(format!("fsrsh-test-{}/known_hosts", std::process::id()));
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
}
