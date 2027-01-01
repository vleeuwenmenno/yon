//! Finds running sessions. Each has a directory with its socket, and a file that says whose it
//! is. Only root can enter, or for a server without root, the account that runs it.

use anyhow::{Context, Result};
use std::fs::{self, DirBuilder, File};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;
use yon_wire::message::SessionId;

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
pub const REMEMBERED: Duration = Duration::from_secs(600);
/// Most ended sessions remembered. With more, a client that asks again gets no new session.
const MOST_REMEMBERED: usize = 4096;
/// Added to the name of a session that has ended.
const ENDED: &str = ".ended";

/// A session's directory, removed when dropped.
pub struct Place(PathBuf);

impl Drop for Place {
    fn drop(&mut self) {
        forget(&self.0);
    }
}

/// The marks of ended sessions.
fn ended(all: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(all).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(ENDED))
}

/// Removes a session, but remembers that it was there.
fn forget(dir: &Path) {
    // A user can start and end many sessions, and these files belong to root.
    let is_room = dir.parent().is_some_and(|all| ended(all).count() < MOST_REMEMBERED);
    let _ = is_room.then(|| fs::write(dir.with_extension(&ENDED[1..]), ""));
    let _ = fs::remove_dir_all(dir);
}

/// What is there before the session itself starts.
#[cfg(unix)]
pub type Begun = (UnixListener, UnixStream);
#[cfg(windows)]
pub struct Begun;
/// What leads to a session.
#[cfg(unix)]
pub type Route = UnixStream;
#[cfg(windows)]
pub type Route = yon_local::way::Way;

/// What became of the wish for a session.
pub enum Claim {
    /// Its place, and on Linux the socket to give to it, and the first connection to that.
    Made(Place, Begun),
    /// It is there already, and may be someone else's.
    Exists,
    /// This user has too many.
    Full,
}

impl Sessions {
    /// Makes the directory if needed. Its parent must be safe from others.
    pub fn open(dir: PathBuf) -> Result<Self> {
        let context = || format!("cannot use {}", dir.display());
        private_dir().recursive(true).create(&dir).with_context(context)?;
        // On Windows it is in a place that only the user can enter.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::symlink_metadata(&dir).with_context(context)?;
            if !meta.is_dir() || meta.uid() != nix::unistd::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
                anyhow::bail!("{}: others can enter it", context());
            }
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

    /// Finds a session. `None` if it is gone.
    #[cfg(windows)]
    pub fn connect(&self, session: &SessionId) -> Result<Option<Route>> {
        let dir = self.dir(session);
        // It may just be starting.
        for _ in 0..100 {
            if let Some(way) = read_way(&dir) {
                if is_dead(&dir) {
                    forget(&dir); // left behind when a process was ended, or the machine stopped
                    return Ok(None);
                }
                // A busy session can be slow to answer. It is not gone, so the client may try again.
                anyhow::ensure!(yon_local::way::is_there(&way), "a session does not answer");
                return Ok(Some(way));
            }
            if !dir.exists() {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(None)
    }

    /// Connects to a session. `None` if it is gone.
    #[cfg(unix)]
    pub fn connect(&self, session: &SessionId) -> Result<Option<UnixStream>> {
        let dir = self.dir(session);
        match UnixStream::connect(dir.join("socket")) {
            Ok(stream) => Ok(Some(stream)),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => {
                if dir.exists() {
                    forget(&dir); // left behind when a process was killed
                }
                Ok(None)
            }
            Err(e) => Err(e).context("connecting to a session"),
        }
    }

    /// The directories of this user's sessions.
    fn of(&self, user: &str) -> impl Iterator<Item = PathBuf> {
        let entries = fs::read_dir(&self.0).into_iter().flatten().flatten();
        let sessions = entries.filter(|e| !e.file_name().to_string_lossy().ends_with(ENDED)).map(|e| e.path());
        sessions.filter(move |dir| fs::read_to_string(dir.join("owner")).is_ok_and(|text| text.split_once(' ').is_some_and(|(_, u)| u == user)))
    }

    /// How many sessions this user has.
    pub fn count(&self, user: &str) -> usize {
        let sessions = self.of(user);
        // On Windows, one that ended without anyone to clean up is still there until the next claim.
        #[cfg(any(windows, test))]
        let sessions = sessions.filter(|dir| !is_dead(dir));
        sessions.count()
    }

    /// Whether this session was there and has ended not too long ago, or may have.
    pub fn may_have_ended(&self, session: &SessionId) -> bool {
        self.dir(session).with_extension(&ENDED[1..]).exists() || ended(&self.0).count() >= MOST_REMEMBERED
    }

    fn clean_up(&self) {
        for entry in ended(&self.0) {
            let is_old = || entry.metadata().ok()?.modified().ok()?.elapsed().ok().map(|age| age > REMEMBERED);
            if is_old() == Some(true) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Makes room for a session, if its owner has fewer than `most`.
    pub fn claim(&self, session: &SessionId, owner: &Owner, most: usize) -> Result<Claim> {
        // One at a time, or two logins could both take the last place. Closing the file unlocks it.
        let lock = File::options().write(true).create(true).truncate(false).open(self.0.join("lock"))?;
        lock.lock()?;
        self.clean_up();
        // Only this user's, and without waiting for any of them: others wait for the lock.
        #[cfg(any(windows, test))]
        self.of(&owner.user).filter(|dir| is_dead(dir)).for_each(|dir| forget(&dir));
        if self.dir(session).exists() {
            return Ok(Claim::Exists);
        }
        if self.count(&owner.user) >= most {
            return Ok(Claim::Full);
        }
        // It appears complete, with our own connection first in line, or not at all.
        let dir = self.0.join("new");
        let _ = fs::remove_dir_all(&dir);
        private_dir().create(&dir)?;
        let made = || -> std::io::Result<Begun> {
            #[cfg(unix)]
            let begun = (UnixListener::bind(dir.join("socket"))?, UnixStream::connect(dir.join("socket"))?);
            #[cfg(windows)]
            let begun = Begun;
            fs::write(dir.join("owner"), format!("{} {}", hex(&owner.return_key), owner.user))?;
            fs::write(dir.join("pid"), std::process::id().to_string())?;
            Ok(begun)
        };
        let begun = made().context("making a session's socket")?;
        let place = self.dir(session);
        fs::rename(&dir, &place).context("making a session's directory")?;
        Ok(Claim::Made(Place(place), begun))
    }
}

/// Makes directories that only their owner can enter.
fn private_dir() -> DirBuilder {
    #[allow(unused_mut)]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// Whether a session on Windows is certainly gone: nothing holds its port any more. Looking costs
/// no waiting. A session that is slow to answer still holds it.
#[cfg(any(windows, test))]
fn is_dead(dir: &Path) -> bool {
    let way = fs::read_to_string(dir.join("way")).ok();
    #[cfg(windows)]
    if way.is_none() {
        let pid = fs::read_to_string(dir.join("pid")).ok().and_then(|s| s.parse().ok());
        return pid.is_some_and(crate::system::starter_exited) && !dir.join("way").try_exists().unwrap_or(true);
    }
    let port = way.and_then(|text| text.split_once(' ')?.0.parse::<u16>().ok());
    port.is_some_and(|port| std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok())
}

#[cfg(windows)]
fn read_way(dir: &Path) -> Option<Route> {
    let text = fs::read_to_string(dir.join("way")).ok()?;
    let (port, secret) = text.split_once(' ')?;
    Some(Route { port: port.parse().ok()?, secret: unhex(secret)? })
}

#[cfg(windows)]
impl Place {
    /// Tells others how to reach the session.
    pub fn lead_to(&self, way: &Route) -> Result<()> {
        let new = self.0.join("way.new");
        fs::write(&new, format!("{} {}", way.port, hex(&way.secret)))?;
        Ok(fs::rename(new, self.0.join("way"))?)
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

    #[cfg(windows)]
    #[test]
    fn only_a_dead_starter_releases_its_place() {
        let dir = std::env::temp_dir().join(format!("yond-starting-{}", std::process::id()));
        let sessions = Sessions::open(dir.clone()).unwrap();
        let owner = Owner { user: "me".into(), return_key: [1; 32] };
        let Claim::Made(place, _) = sessions.claim(&[1; 16], &owner, 1).unwrap() else { panic!() };
        assert_eq!(sessions.count("me"), 1);
        let mut child = std::process::Command::new("cmd.exe").args(["/d", "/c", "exit"]).spawn().unwrap();
        fs::write(place.0.join("pid"), child.id().to_string()).unwrap();
        child.wait().unwrap();
        assert_eq!(sessions.count("me"), 0);
        drop(place);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_session_whose_port_is_free_takes_no_place() {
        let dir = std::env::temp_dir().join(format!("yond-stale-{}", std::process::id()));
        let sessions = Sessions::open(dir.clone()).unwrap();
        let owner = Owner { user: "me".into(), return_key: [1; 32] };
        let other = Owner { user: "you".into(), return_key: [2; 32] };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let way = format!("{} {}", listener.local_addr().unwrap().port(), hex(&[3; 32]));
        let mut places = Vec::new();
        for (id, owner) in [(1, &owner), (2, &other)] {
            let Claim::Made(place, _) = sessions.claim(&[id; 16], owner, 1).unwrap() else { panic!() };
            fs::write(place.0.join("way"), &way).unwrap();
            places.push(place);
        }
        // It does not answer, but it is there.
        assert_eq!(sessions.count("me"), 1);
        assert!(matches!(sessions.claim(&[4; 16], &owner, 1).unwrap(), Claim::Full));
        drop(listener);
        assert_eq!(sessions.count("me"), 0);
        let Claim::Made(new, _) = sessions.claim(&[4; 16], &owner, 1).unwrap() else { panic!() };
        assert!(sessions.may_have_ended(&[1; 16]) && sessions.owner(&[1; 16]).is_none());
        assert_eq!(sessions.owner(&[2; 16]), Some(other), "left for its owner's next claim");
        drop((new, places));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_session_is_claimed_once_and_forgotten_when_it_ends() {
        let dir = std::env::temp_dir().join(format!("yond-sessions-{}", std::process::id()));
        let sessions = Sessions::open(dir.clone()).unwrap();
        let owner = Owner { user: "me and more".into(), return_key: [0xab; 32] };
        let Claim::Made(new, _begun) = sessions.claim(&[7; 16], &owner, 1).unwrap() else { panic!() };
        assert_eq!(sessions.owner(&[7; 16]), Some(owner.clone()));
        assert!(matches!(sessions.claim(&[7; 16], &owner, 9).unwrap(), Claim::Exists));
        assert!(matches!(sessions.claim(&[8; 16], &owner, 1).unwrap(), Claim::Full));
        assert!(sessions.connect(&[7; 16]).unwrap().is_some());
        assert_eq!((sessions.count("me and more"), sessions.count("me")), (1, 0));
        assert!(!sessions.may_have_ended(&[7; 16]));
        drop(new);
        assert!(sessions.may_have_ended(&[7; 16]) && !sessions.may_have_ended(&[8; 16]));
        assert_eq!(sessions.owner(&[7; 16]), None);
        assert!(sessions.connect(&[7; 16]).unwrap().is_none());
        for n in 0..MOST_REMEMBERED {
            fs::write(dir.join(format!("{n}{ENDED}")), "").unwrap();
        }
        assert!(sessions.may_have_ended(&[8; 16]), "too many to know");
        drop(sessions.claim(&[9; 16], &owner, 1).unwrap());
        assert!(!dir.join(hex(&[9; 16])).with_extension("ended").exists(), "no more marks than that");
        fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(Sessions::open(dir.clone()).is_err(), "others can enter");
        fs::remove_dir_all(dir).unwrap();
    }
}
