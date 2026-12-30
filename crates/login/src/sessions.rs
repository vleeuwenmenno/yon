//! Finds running sessions. Each has a directory with its socket, and a file that says whose it
//! is. Only root can enter, or for a server without root, the account that runs it.

use anyhow::{Context, Result, bail};
use fsrsh_wire::message::SessionId;
use nix::unistd::geteuid;
use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Whose a session is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Owner {
    pub user: String,
    /// Proves that the same client returns.
    pub return_key: [u8; 32],
}

pub struct Sessions(PathBuf);

/// How long an ended session is remembered, so that a client that never heard of its start does
/// not start it again.
pub const REMEMBERED: Duration = Duration::from_secs(3600);
/// Added to the name of a session that has ended.
const ENDED: &str = ".ended";

/// A session's directory, removed when dropped.
pub struct Place(PathBuf);

impl Drop for Place {
    fn drop(&mut self) {
        forget(&self.0);
    }
}

/// Removes a session, but remembers that it was there.
fn forget(dir: &Path) {
    let _ = fs::write(dir.with_extension(&ENDED[1..]), "");
    let _ = fs::remove_dir_all(dir);
}

impl Sessions {
    /// Makes the directory if needed. Its parent must be safe from others.
    pub fn open(dir: PathBuf) -> Result<Self> {
        let context = || format!("cannot use {}", dir.display());
        DirBuilder::new().recursive(true).mode(0o700).create(&dir).with_context(context)?;
        let meta = fs::symlink_metadata(&dir).with_context(context)?;
        if !meta.is_dir() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            bail!("{}: others can enter it", context());
        }
        Ok(Self(dir))
    }

    fn dir(&self, session: &SessionId) -> PathBuf {
        self.0.join(hex(session))
    }

    /// Whose this session is, if it exists.
    pub fn owner(&self, session: &SessionId) -> Option<Owner> {
        let text = fs::read_to_string(self.dir(session).join("owner")).ok()?;
        let (key, user) = text.split_once(' ')?;
        Some(Owner { user: user.into(), return_key: unhex(key)? })
    }

    /// Connects to a session. `None` if it is gone.
    pub fn connect(&self, session: &SessionId) -> Result<Option<UnixStream>> {
        let dir = self.dir(session);
        match UnixStream::connect(dir.join("socket")) {
            Ok(stream) => Ok(Some(stream)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                if dir.exists() {
                    forget(&dir); // left behind when a process was killed
                }
                Ok(None)
            }
            Err(e) => Err(e).context("connecting to a session"),
        }
    }

    /// How many sessions this user has.
    pub fn count(&self, user: &str) -> usize {
        let owners = fs::read_dir(&self.0).into_iter().flatten().flatten().filter_map(|e| fs::read_to_string(e.path().join("owner")).ok());
        owners.filter(|text| text.split_once(' ').is_some_and(|(_, u)| u == user)).count()
    }

    /// Whether this session was there and has ended, not too long ago.
    pub fn has_ended(&self, session: &SessionId) -> bool {
        self.dir(session).with_extension(&ENDED[1..]).exists()
    }

    fn clean_up(&self) {
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let is_old = || entry.metadata().ok()?.modified().ok()?.elapsed().ok().map(|age| age > REMEMBERED);
            if entry.file_name().to_string_lossy().ends_with(ENDED) && is_old() == Some(true) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Makes room for a session: its place, the socket to give to it, and the first connection to
    /// that. `None` if it exists already.
    pub fn claim(&self, session: &SessionId, owner: &Owner) -> Result<Option<(Place, UnixListener, UnixStream)>> {
        self.clean_up();
        // It appears complete, with our own connection first in line, or not at all.
        let dir = self.0.join(format!("new-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        DirBuilder::new().mode(0o700).create(&dir)?;
        let made = || -> std::io::Result<_> {
            let listener = UnixListener::bind(dir.join("socket"))?;
            let first = UnixStream::connect(dir.join("socket"))?;
            fs::write(dir.join("owner"), format!("{} {}", hex(&owner.return_key), owner.user))?;
            fs::write(dir.join("pid"), std::process::id().to_string())?;
            Ok((listener, first))
        };
        let (listener, first) = made().context("making a session's socket")?;
        let place = self.dir(session);
        match fs::rename(&dir, &place) {
            Ok(()) => Ok(Some((Place(place), listener, first))),
            Err(e) => {
                let _ = fs::remove_dir_all(&dir);
                match e.kind() {
                    ErrorKind::DirectoryNotEmpty | ErrorKind::AlreadyExists => Ok(None),
                    _ => Err(e).context("making a session's directory"),
                }
            }
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_claimed_once_and_forgotten_when_it_ends() {
        let dir = std::env::temp_dir().join(format!("fsrshd-sessions-{}", std::process::id()));
        let sessions = Sessions::open(dir.clone()).unwrap();
        let owner = Owner { user: "me and more".into(), return_key: [0xab; 32] };
        let new = sessions.claim(&[7; 16], &owner).unwrap().unwrap();
        assert_eq!(sessions.owner(&[7; 16]), Some(owner.clone()));
        assert!(sessions.claim(&[7; 16], &owner).unwrap().is_none(), "exists");
        assert!(sessions.connect(&[7; 16]).unwrap().is_some());
        assert_eq!((sessions.count("me and more"), sessions.count("me")), (1, 0));
        assert!(!sessions.has_ended(&[7; 16]));
        drop(new);
        assert!(sessions.has_ended(&[7; 16]) && !sessions.has_ended(&[8; 16]));
        assert_eq!(sessions.owner(&[7; 16]), None);
        assert!(sessions.connect(&[7; 16]).unwrap().is_none());
        fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(Sessions::open(dir.clone()).is_err(), "others can enter");
        fs::remove_dir_all(dir).unwrap();
    }
}
