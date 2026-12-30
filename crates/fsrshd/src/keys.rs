//! Which keys may log in: OpenSSH's `authorized_keys` files, read strictly.

use rustix::process::geteuid;
use ssh_key::PublicKey;
use std::fs::Metadata;
use std::io::{Error, Read, Result};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Restrictions that forbid what fsrsh does not have anyway.
const HARMLESS: [&str; 4] = ["no-agent-forwarding", "no-port-forwarding", "no-user-rc", "no-x11-forwarding"];
const MAX_FILE: u64 = 1 << 20;

/// Whether one of the files lets this key in.
pub fn is_authorized(key: &PublicKey, files: &[PathBuf], home: &Path) -> bool {
    files.iter().any(|file| match read_checked(file, home) {
        Ok(text) => text.lines().any(|line| allows(line, key)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            eprintln!("not using {}: {e}", file.display());
            false
        }
    })
}

fn allows(line: &str, key: &PublicKey) -> bool {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return false;
    }
    let (options, listed) = match line.parse::<PublicKey>() {
        Ok(listed) => (Vec::new(), listed),
        Err(_) => {
            let (options, rest) = split_options(line);
            let Ok(listed) = rest.trim_start().parse() else { return false };
            (options, listed)
        }
    };
    if listed.key_data() != key.key_data() {
        return false;
    }
    // Ignoring a restriction would turn a backup key into a full shell, so an unknown one refuses.
    let restriction = options.iter().find(|o| !HARMLESS.contains(&o.to_ascii_lowercase().as_str()));
    if let Some(restriction) = restriction {
        let name = restriction.split('=').next().unwrap_or_default();
        eprintln!("key {} refused: fsrsh does not support its restriction {name:?}", key.fingerprint(ssh_key::HashAlg::Sha256));
    }
    restriction.is_none()
}

/// Splits `option,option="a, b" rest`. As in OpenSSH, commas and spaces inside quotes do not
/// count, nor do quotes after a backslash.
fn split_options(line: &str) -> (Vec<&str>, &str) {
    let (mut options, mut from, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (i, c) in line.char_indices() {
        match c {
            '"' if !escaped => quoted = !quoted,
            ',' if !quoted => {
                options.push(&line[from..i]);
                from = i + 1;
            }
            ' ' | '\t' if !quoted => {
                options.push(&line[from..i]);
                return (options, &line[i..]);
            }
            _ => {}
        }
        escaped = c == '\\' && !escaped;
    }
    (options, "")
}

/// Reads a file only if nobody else could have written it. As in OpenSSH, what is above the home
/// directory is the administrator's business.
fn read_checked(path: &Path, home: &Path) -> Result<String> {
    let (path, home) = (path.canonicalize()?, home.canonicalize()?);
    for parent in path.ancestors().skip(1) {
        check_owner(&parent.metadata()?, parent)?;
        if parent == home {
            break;
        }
    }
    let file = std::fs::File::open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(Error::other("not a normal file, or too large"));
    }
    check_owner(&meta, &path)?;
    let mut text = Vec::new();
    file.take(MAX_FILE).read_to_end(&mut text)?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

fn check_owner(meta: &Metadata, path: &Path) -> Result<()> {
    let trusted = meta.uid() == 0 || meta.uid() == geteuid().as_raw();
    let others_write = meta.mode() & 0o022 != 0;
    // In a directory with the sticky bit, such as /tmp, others cannot replace our files.
    if trusted && (!others_write || meta.is_dir() && meta.mode() & 0o1000 != 0) {
        return Ok(());
    }
    Err(Error::other(format!("others can write to {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILM+rvN+ot98qgEN796jTiQfZfG1KaT0PtFDJ/XFSqti";
    const OTHER: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

    #[test]
    fn restrictions_are_never_ignored() {
        let key: PublicKey = KEY.parse().unwrap();
        for (line, expected) in [
            (KEY.to_owned(), true),
            (format!("{KEY} me@laptop"), true),
            (format!("  {KEY}"), true),
            (format!("no-port-forwarding,no-X11-forwarding {KEY}"), true),
            (format!("# {KEY}"), false),
            (OTHER.to_owned(), false),
            (format!("command=\"backup\" {KEY}"), false),
            (format!("from=\"10.0.0.0/8\" {KEY}"), false),
            (format!("no-pty {KEY}"), false),
            (format!("restrict {KEY}"), false),
            (format!("expiry-time=\"20200101\" {KEY}"), false),
            (format!("cert-authority {KEY}"), false),
            (format!("no-port-forwarding,invented-tomorrow {KEY}"), false),
            (format!("command=\"echo , {KEY}\" {OTHER}"), false),
            (format!("command=\"say \\\" {KEY}\" {OTHER}"), false),
            (format!("command=\"a b\",no-port-forwarding {KEY}"), false),
            (format!(",{KEY}"), false),
        ] {
            assert_eq!(allows(&line, &key), expected, "{line}");
        }
    }

    #[test]
    fn a_file_others_can_write_is_not_used() {
        let dir = std::env::temp_dir().join(format!("fsrshd-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |path: &Path, mode: u32| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(&dir, 0o700);
        let file = dir.join("authorized_keys");
        std::fs::write(&file, format!("{OTHER}\n{KEY} me\n")).unwrap();
        let key: PublicKey = KEY.parse().unwrap();
        let allowed = || is_authorized(&key, std::slice::from_ref(&file), Path::new("/"));
        mode(&file, 0o600);
        assert!(allowed());
        mode(&file, 0o620);
        assert!(!allowed(), "group can write the file");
        mode(&file, 0o644);
        mode(&dir, 0o777);
        assert!(!allowed(), "others can write the directory");
        assert!(!is_authorized(&key, std::slice::from_ref(&file), &dir), "the home directory itself counts");
        mode(&dir, 0o700);
        assert!(is_authorized(&key, std::slice::from_ref(&file), &dir));
        assert!(!is_authorized(&key, &[dir.join("missing")], &dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
