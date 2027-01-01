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
/// Most ended sessions remembered with a mark. With more, they keep their directories.
const MOST_REMEMBERED: usize = 4096;
/// Added to the name of a session that has ended.
const ENDED: &str = ".ended";
/// Where a session's directory is made. It is not a session yet.
const NEW: &str = "new";

/// A session's directory, removed when dropped. On Linux the file is locked for as long as this
/// process lives, however it ends.
pub struct Place(
    PathBuf,
    #[cfg(unix)]
    #[allow(dead_code)] // only held
    File,
);

impl Drop for Place {
    fn drop(&mut self) {
        forget(&self.0);
    }
}

/// Claims and endings both reserve space in this directory.
fn lock_directory(all: &Path) -> std::io::Result<File> {
    let lock = File::options().write(true).create(true).truncate(false).open(all.join("lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn is_mark(entry: &fs::DirEntry) -> bool {
    entry.file_name().to_string_lossy().ends_with(ENDED)
}

/// The mark of this session, if it has ended.
fn mark(dir: &Path) -> PathBuf {
    dir.with_extension(&ENDED[1..])
}

/// If the mark cannot be made, the directory itself remembers the session.
fn forget(dir: &Path) {
    let Some(all) = dir.parent() else { return };
    let Ok(_lock) = lock_directory(all) else { return };
    let Ok(entries) = fs::read_dir(all) else { return };
    if entries.filter(|entry| entry.as_ref().map_or(true, is_mark)).take(MOST_REMEMBERED).count() < MOST_REMEMBERED {
        record_end(dir);
    }
}

fn record_end(dir: &Path) -> bool {
    if fs::write(mark(dir), "").is_err() {
        return false;
    }
    fs::remove_dir_all(dir).is_ok()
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
    /// It was there and has ended, or may have.
    Ended,
    /// This user has too many.
    Full,
    /// This user's places are held by sessions whose end could not be recorded.
    HistoryFull,
    /// All users together have too many.
    FullForAll,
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
                if dir.exists() && is_dead(&dir) {
                    forget(&dir); // left behind when a process was killed
                }
                Ok(None)
            }
            Err(e) => Err(e).context("connecting to a session"),
        }
    }

    /// The directories of all sessions.
    fn all(&self) -> std::io::Result<Vec<PathBuf>> {
        let mut all = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.file_name() != NEW {
                all.push(entry.path());
            }
        }
        Ok(all)
    }

    /// How many sessions this user has. Those that ended without anyone to clean up are still
    /// there until the next claim, and do not count.
    pub fn count(&self, user: &str) -> Result<usize> {
        Ok(self.all()?.iter().filter(|dir| is_of(dir, user) && !is_dead(dir)).count())
    }

    /// Whether this session was there and has ended, or may have. It cannot have started before
    /// `since`, in time since the machine started. `None` if it may have been before that.
    pub fn may_have_ended(&self, session: &SessionId, since: Option<Duration>) -> bool {
        let is_too_long = since.is_none_or(|since| crate::system::uptime().saturating_sub(since) >= REMEMBERED);
        is_too_long || mark(&self.dir(session)).try_exists().unwrap_or(true)
    }

    fn clean_up(&self) -> std::io::Result<usize> {
        let mut room = MOST_REMEMBERED;
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if !is_mark(&entry) {
                continue;
            }
            let is_old = || entry.metadata().ok()?.modified().ok()?.elapsed().ok().map(|age| age > REMEMBERED);
            if is_old() != Some(true) || fs::remove_file(entry.path()).is_err() {
                room = room.saturating_sub(1);
            }
        }
        Ok(room)
    }

    /// Makes room for a session, if its owner has fewer than `most`, and everyone together fewer
    /// than `most_in_all`. About `since`, see `may_have_ended`.
    pub fn claim(&self, session: &SessionId, owner: &Owner, since: Option<Duration>, most: usize, most_in_all: usize) -> Result<Claim> {
        // One at a time, or two logins could both take the last place. Closing the file unlocks it.
        let _lock = lock_directory(&self.0)?;
        let mut room = self.clean_up()?;
        // Without waiting for any of them: others wait for the lock.
        let (mut own, mut all, mut retained) = (0, 0, 0);
        for dir in self.all()? {
            let is_own = is_of(&dir, &owner.user);
            if cfg!(windows) && !is_own {
                continue; // left for its owner's next claim
            }
            if !is_dead(&dir) {
                all += 1;
                own += usize::from(is_own);
            } else if room > 0 && record_end(&dir) {
                room -= 1;
            } else if is_own {
                // Keep the directory as proof, bounded by this user's quota.
                retained += 1;
            }
        }
        if self.dir(session).exists() {
            return Ok(Claim::Exists);
        }
        // Since the caller looked, the same client may have asked again, and that one has ended.
        if self.may_have_ended(session, since) {
            return Ok(Claim::Ended);
        }
        if own >= most {
            return Ok(Claim::Full);
        }
        if own + retained >= most {
            return Ok(Claim::HistoryFull);
        }
        if all >= most_in_all {
            return Ok(Claim::FullForAll);
        }
        // It appears complete, with our own connection first in line, or not at all.
        let dir = self.0.join(NEW);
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
        #[cfg(unix)]
        let alive = File::open(dir.join("pid"))?;
        #[cfg(unix)]
        alive.lock()?;
        let place = self.dir(session);
        fs::rename(&dir, &place).context("making a session's directory")?;
        #[cfg(unix)]
        let place = Place(place, alive);
        #[cfg(windows)]
        let place = Place(place);
        Ok(Claim::Made(place, begun))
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

/// Whether a session belongs to this user.
fn is_of(dir: &Path, user: &str) -> bool {
    fs::read_to_string(dir.join("owner")).is_ok_and(|text| text.split_once(' ').is_some_and(|(_, u)| u == user))
}

/// Whether a session is certainly gone: the process that started it, and the one that listens.
/// Looking costs no waiting, and the session does not notice.
#[cfg(unix)]
fn is_dead(dir: &Path) -> bool {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    // Shared, so that two that look at the same moment do not take each other for the owner.
    let starter_lives = File::open(dir.join("pid")).map(|pid| pid.try_lock_shared().is_err()).unwrap_or_else(|e| e.kind() != NotFound);
    // The wrong kind of socket cannot connect, and the error tells whether anyone listens.
    let look = || std::os::unix::net::UnixDatagram::unbound()?.connect(dir.join("socket"));
    !starter_lives && look().is_err_and(|e| matches!(e.kind(), NotFound | ConnectionRefused))
}

/// Whether a session on Windows is certainly gone: nothing holds its port any more. Looking costs
/// no waiting. A session that is slow to answer still holds it.
#[cfg(windows)]
fn is_dead(dir: &Path) -> bool {
    let way = fs::read_to_string(dir.join("way")).ok();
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

    const ANY: usize = usize::MAX;

    fn now() -> Option<Duration> {
        Some(crate::system::uptime())
    }

    #[cfg(windows)]
    #[test]
    fn only_a_dead_starter_releases_its_place() {
        let dir = std::env::temp_dir().join(format!("yond-starting-{}", std::process::id()));
        let sessions = Sessions::open(dir.clone()).unwrap();
        let owner = Owner { user: "me".into(), return_key: [1; 32] };
        let Claim::Made(place, _) = sessions.claim(&[1; 16], &owner, now(), 1, ANY).unwrap() else { panic!() };
        assert_eq!(sessions.count("me").unwrap(), 1);
        let mut child = std::process::Command::new("cmd.exe").args(["/d", "/c", "exit"]).spawn().unwrap();
        fs::write(place.0.join("pid"), child.id().to_string()).unwrap();
        child.wait().unwrap();
        assert_eq!(sessions.count("me").unwrap(), 0);
        drop(place);
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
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
            let Claim::Made(place, _) = sessions.claim(&[id; 16], owner, now(), 1, ANY).unwrap() else { panic!() };
            fs::write(place.0.join("way"), &way).unwrap();
            places.push(place);
        }
        // It does not answer, but it is there.
        assert_eq!(sessions.count("me").unwrap(), 1);
        assert!(matches!(sessions.claim(&[4; 16], &owner, now(), 1, ANY).unwrap(), Claim::Full));
        drop(listener);
        assert_eq!(sessions.count("me").unwrap(), 0);
        let Claim::Made(new, _) = sessions.claim(&[4; 16], &owner, now(), 1, ANY).unwrap() else { panic!() };
        assert!(sessions.may_have_ended(&[1; 16], now()) && sessions.owner(&[1; 16]).is_none());
        assert_eq!(sessions.owner(&[2; 16]), Some(other), "left for its owner's next claim");
        drop((new, places));
        fs::remove_dir_all(dir).unwrap();
    }

    /// A new directory for sessions.
    #[cfg(unix)]
    fn open(name: &str) -> (PathBuf, Sessions) {
        let dir = std::env::temp_dir().join(format!("yond-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        (dir.clone(), Sessions::open(dir).unwrap())
    }
    #[cfg(unix)]
    fn owner(user: &str) -> Owner {
        Owner { user: user.into(), return_key: [0xab; 32] }
    }
    #[cfg(unix)]
    fn made(claim: Result<Claim>) -> (Place, Begun) {
        let Claim::Made(place, begun) = claim.unwrap() else { panic!("no place") };
        (place, begun)
    }
    /// What is left when a login process is killed: nobody cleans up.
    #[cfg(unix)]
    fn kill(place: Place) {
        place.1.unlock().unwrap();
        std::mem::forget(place);
    }

    #[test]
    #[cfg(unix)]
    fn a_session_is_claimed_once_and_forgotten_when_it_ends() {
        let (dir, sessions) = open("sessions");
        let me = owner("me and more");
        let (new, _begun) = made(sessions.claim(&[7; 16], &me, now(), 1, ANY));
        assert_eq!(sessions.owner(&[7; 16]), Some(me.clone()));
        assert!(matches!(sessions.claim(&[7; 16], &me, now(), 9, ANY).unwrap(), Claim::Exists));
        assert!(matches!(sessions.claim(&[8; 16], &me, now(), 1, ANY).unwrap(), Claim::Full));
        assert!(sessions.connect(&[7; 16]).unwrap().is_some());
        assert_eq!((sessions.count("me and more").unwrap(), sessions.count("me").unwrap()), (1, 0));
        assert!(!sessions.may_have_ended(&[7; 16], now()));
        drop(new);
        assert!(sessions.may_have_ended(&[7; 16], now()) && !sessions.may_have_ended(&[8; 16], now()));
        assert_eq!(sessions.owner(&[7; 16]), None);
        assert!(sessions.connect(&[7; 16]).unwrap().is_none());
        // Someone who looked before it started, and comes to the claim only now.
        assert!(matches!(sessions.claim(&[7; 16], &me, now(), 9, ANY).unwrap(), Claim::Ended));
        fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(Sessions::open(dir.clone()).is_err(), "others can enter");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn nothing_starts_if_its_end_may_be_forgotten_by_now() {
        let (dir, sessions) = open("since");
        let long_ago = crate::system::uptime().checked_sub(REMEMBERED);
        for since in [None, long_ago] {
            assert!(matches!(sessions.claim(&[7; 16], &owner("me"), since, 1, ANY).unwrap(), Claim::Ended), "{since:?}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_session_that_ends_with_too_many_marks_never_starts_again() {
        let (dir, sessions) = open("marks");
        let (me, you) = (owner("me"), owner("you"));
        let (place, begun) = made(sessions.claim(&[7; 16], &me, now(), 1, ANY));
        let marks: Vec<_> = (0..MOST_REMEMBERED).map(|n| dir.join(format!("{n}{ENDED}"))).collect();
        marks.iter().for_each(|m| fs::write(m, "").unwrap());
        drop((place, begun));
        assert!(!mark(&dir.join(hex(&[7; 16]))).exists(), "no more marks than that");
        let again = || {
            assert!(sessions.owner(&[7; 16]).is_some() || sessions.may_have_ended(&[7; 16], now()));
            assert!(sessions.connect(&[7; 16]).unwrap().is_none());
            matches!(sessions.claim(&[7; 16], &me, now(), 9, ANY).unwrap(), Claim::Exists | Claim::Ended)
        };
        assert!(again());
        // It takes a place of its user, so these do not pile up. Nobody else notices.
        assert!(matches!(sessions.claim(&[8; 16], &me, now(), 1, ANY).unwrap(), Claim::HistoryFull));
        drop(made(sessions.claim(&[9; 16], &you, now(), 1, 1)));

        // The marks expire, all but one, and with that there is room for this one.
        let old = std::time::SystemTime::now() - REMEMBERED - Duration::from_secs(1);
        marks[1..].iter().for_each(|m| File::options().write(true).open(m).unwrap().set_modified(old).unwrap());
        assert!(again());
        assert_eq!(sessions.owner(&[7; 16]), None);
        assert!(again());
        drop(made(sessions.claim(&[8; 16], &me, now(), 1, ANY)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_session_whose_mark_cannot_be_written_never_starts_again() {
        let (dir, sessions) = open("unwritable");
        let me = owner("me");
        let (place, begun) = made(sessions.claim(&[7; 16], &me, now(), 1, ANY));
        let mark = mark(&place.0);
        std::os::unix::fs::symlink(dir.join("nowhere/at/all"), &mark).unwrap();
        drop((place, begun));
        assert!(!sessions.may_have_ended(&[7; 16], now()) && sessions.owner(&[7; 16]).is_some());
        assert!(matches!(sessions.claim(&[7; 16], &me, now(), 9, ANY).unwrap(), Claim::Exists));
        assert!(sessions.connect(&[7; 16]).unwrap().is_none());
        fs::remove_file(&mark).unwrap();
        assert!(matches!(sessions.claim(&[7; 16], &me, now(), 9, ANY).unwrap(), Claim::Ended));
        assert_eq!(sessions.owner(&[7; 16]), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn what_killed_processes_leave_behind_takes_no_place() {
        let (dir, sessions) = open("killed");
        let [me, you] = ["me", "you"].map(owner);
        // Both are gone, only the login process is, only the session is, and neither.
        let (gone, gone_begun) = made(sessions.claim(&[1; 16], &me, now(), ANY, ANY));
        let (orphan, orphan_begun) = made(sessions.claim(&[2; 16], &me, now(), ANY, ANY));
        let (ending, ending_begun) = made(sessions.claim(&[3; 16], &you, now(), ANY, ANY));
        let (_alive, alive_begun) = made(sessions.claim(&[4; 16], &you, now(), ANY, ANY));
        drop((gone_begun, ending_begun));
        kill(gone);
        kill(orphan);
        // One that is being made, by someone who was killed too.
        private_dir().create(dir.join(NEW)).unwrap();
        fs::write(dir.join(NEW).join("owner"), format!("{} me", hex(&[0; 32]))).unwrap();

        assert_eq!((sessions.count("me").unwrap(), sessions.count("you").unwrap()), (1, 2));
        assert!(dir.join(hex(&[1; 16])).exists(), "counting changes nothing");
        // Another user's claim finds what is gone.
        assert!(matches!(sessions.claim(&[5; 16], &owner("they"), now(), 1, 3).unwrap(), Claim::FullForAll));
        assert!(sessions.owner(&[1; 16]).is_none() && sessions.may_have_ended(&[1; 16], now()));
        for alive in 2..=4 {
            assert!(sessions.owner(&[alive; 16]).is_some(), "{alive}");
        }
        assert!(dir.join(NEW).exists());
        // Its starter still cleans up, so a client that returns only hears that it is over.
        assert!(sessions.connect(&[3; 16]).unwrap().is_none() && sessions.owner(&[3; 16]).is_some());
        drop(ending);
        drop(made(sessions.claim(&[5; 16], &owner("they"), now(), 1, 3)));
        // Looking at a session did not disturb it: there is only our own first connection.
        for (listener, _first) in [orphan_begun, alive_begun] {
            listener.set_nonblocking(true).unwrap();
            assert!(listener.accept().is_ok() && listener.accept().is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn concurrent_ends_share_the_last_mark() {
        let (dir, sessions) = open("ends");
        let jobs: Vec<_> = (0..4).map(|id| made(sessions.claim(&[id; 16], &owner("me"), now(), 4, ANY))).collect();
        for n in 1..MOST_REMEMBERED {
            fs::write(dir.join(format!("{n}{ENDED}")), "").unwrap();
        }
        let start = std::sync::Barrier::new(jobs.len());
        std::thread::scope(|scope| {
            for job in jobs {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    drop(job);
                });
            }
        });
        assert_eq!(sessions.all().unwrap().len(), 3);
        for id in 0..4 {
            assert!(sessions.owner(&[id; 16]).is_some() || sessions.may_have_ended(&[id; 16], now()));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn claims_at_the_same_moment_keep_to_the_limit_for_all() {
        let (dir, sessions) = open("crowd");
        let start = std::sync::Barrier::new(16);
        let claims: Vec<_> = std::thread::scope(|scope| {
            let claim = |n: u8| {
                start.wait();
                sessions.claim(&[n; 16], &owner(&n.to_string()), now(), 1, 5).unwrap()
            };
            let claims: Vec<_> = (0..16).map(|n| scope.spawn(move || claim(n))).collect();
            claims.into_iter().map(|c| c.join().unwrap()).collect()
        });
        assert_eq!(claims.iter().filter(|c| matches!(c, Claim::Made(..))).count(), 5);
        assert_eq!(claims.iter().filter(|c| matches!(c, Claim::FullForAll)).count(), 11);
        // A place that becomes free can be taken again.
        drop(claims);
        drop(made(sessions.claim(&[16; 16], &owner("me"), now(), 1, 1)));
        fs::remove_dir_all(dir).unwrap();
    }
}
