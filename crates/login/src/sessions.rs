//! Finds running sessions. Each has a directory with its socket, and a file that says whose it
//! is. Only root can enter, or for a server without root, the account that runs it.

use anyhow::{Context, Result, bail};
use fsrsh_wire::message::SessionId;
use nix::unistd::geteuid;
use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

/// Whose a session is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Owner {
    pub user: String,
    /// Proves that the same client returns.
    pub return_key: [u8; 32],
}

pub struct Sessions(PathBuf);

/// A session's directory, removed when dropped.
pub struct Place(PathBuf);

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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
                let _ = fs::remove_dir_all(dir); // left behind when a process was killed
                Ok(None)
            }
            Err(e) => Err(e).context("connecting to a session"),
        }
    }

    /// Makes room for a session: its place, the socket to give to it, and the first connection to
    /// that. `None` if it exists already.
    pub fn claim(&self, session: &SessionId, owner: &Owner) -> Result<Option<(Place, UnixListener, UnixStream)>> {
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
        let mut place = Place(dir);
        match fs::rename(&place.0, self.dir(session)) {
            Ok(()) => {
                place.0 = self.dir(session);
                Ok(Some((place, listener, first)))
            }
            Err(e) if matches!(e.kind(), ErrorKind::DirectoryNotEmpty | ErrorKind::AlreadyExists) => Ok(None),
            Err(e) => Err(e).context("making a session's directory"),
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
        drop(new);
        assert_eq!(sessions.owner(&[7; 16]), None);
        assert!(sessions.connect(&[7; 16]).unwrap().is_none());
        fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(Sessions::open(dir.clone()).is_err(), "others can enter");
        fs::remove_dir_all(dir).unwrap();
    }
}
