//! Linux and macOS.

use anyhow::{Context, Result};
use rustix::io::Errno;
use rustix::net::{AddressFamily, RecvFlags, SocketType, recv};
use rustix::stdio::{stdin, stdout};
use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::net::UnixListener;
use tokio::signal::unix::SignalKind;

pub use tokio::signal::unix::Signal;

/// Nothing to do before the first output.
pub fn prepare() {}

/// Every key goes to us, until dropped.
pub struct RawMode(Termios);

impl RawMode {
    pub fn start() -> Result<Self> {
        let old = tcgetattr(stdin()).context("cannot control the terminal")?;
        let mut raw = old.clone();
        raw.make_raw();
        tcsetattr(stdin(), OptionalActions::Drain, &raw)?;
        Ok(Self(old))
    }
}
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = tcsetattr(stdin(), OptionalActions::Drain, &self.0);
    }
}

/// Columns and rows of the terminal.
pub fn size() -> Option<(u16, u16)> {
    tcgetwinsize(stdout()).ok().map(|size| (size.ws_col, size.ws_row))
}

/// Reads the keyboard.
pub struct Keyboard;

impl Keyboard {
    pub fn new() -> Self {
        Self
    }

    /// Waits for keys. `None` once the terminal is gone.
    pub fn read(&mut self) -> Option<Vec<u8>> {
        let mut buffer = [0; 4096];
        loop {
            match std::io::stdin().lock().read(&mut buffer) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Ok(count @ 1..) => return Some(buffer[..count].to_vec()),
                _ => return None,
            }
        }
    }
}

/// A question on the user's terminal, even if our input and output go elsewhere. Dropping it
/// leaves the terminal as it was.
pub struct Prompt {
    terminal: File,
    old: Termios,
    answered: bool,
}

impl Prompt {
    pub fn start(question: &str, hidden: bool) -> Result<Self> {
        let terminal = File::options().read(true).write(true).open("/dev/tty").context("no terminal")?;
        let old = tcgetattr(&terminal)?;
        let mut modes = old.clone();
        if hidden {
            modes.local_modes.remove(LocalModes::ECHO);
            modes.local_modes.insert(LocalModes::ECHONL);
        }
        let mut prompt = Self { terminal, old, answered: false };
        // Before the question is there, so that what was typed earlier does not answer it, and what
        // is typed from then on is neither shown nor lost.
        tcsetattr(&prompt.terminal, OptionalActions::Flush, &modes)?;
        prompt.terminal.write_all(question.replace("\r\n", "\n").as_bytes())?;
        Ok(prompt)
    }

    /// Waits for a line. On a thread of its own, so that waiting can be given up.
    pub async fn answer(&mut self) -> Result<String> {
        let terminal = self.terminal.try_clone()?;
        let read = tokio::task::spawn_blocking(move || {
            let mut answer = String::new();
            BufReader::new(terminal).read_line(&mut answer).map(|count| (count, answer))
        });
        let (count, answer) = read.await??;
        anyhow::ensure!(count > 0, "no answer");
        self.answered = true;
        Ok(answer.trim_end_matches(['\r', '\n']).to_owned())
    }
}
impl Drop for Prompt {
    fn drop(&mut self) {
        // Half an answer is not for whoever reads the terminal next, who might show it.
        let action = if self.answered { OptionalActions::Now } else { OptionalActions::Flush };
        let _ = tcsetattr(&self.terminal, action, &self.old);
    }
}

/// Writes what a command printed, exactly.
pub fn write_out(out: &mut (impl Write + ?Sized), _: bool, _: &mut Vec<u8>, bytes: &[u8]) -> std::io::Result<()> {
    out.write_all(bytes)
}

/// Input that someone typed or a program wrote, as the server expects it.
pub fn input(bytes: &[u8], _: bool) -> Vec<u8> {
    bytes.to_vec()
}

/// Ctrl-C.
pub fn interrupted() -> Result<Signal> {
    Ok(tokio::signal::unix::signal(SignalKind::interrupt())?)
}
pub fn terminated() -> Result<Signal> {
    Ok(tokio::signal::unix::signal(SignalKind::terminate())?)
}
/// The terminal is gone.
pub fn hung_up() -> Result<Signal> {
    Ok(tokio::signal::unix::signal(SignalKind::hangup())?)
}
/// The terminal has another size.
pub fn resized() -> Result<Signal> {
    Ok(tokio::signal::unix::signal(SignalKind::window_change())?)
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}
pub fn user() -> Option<String> {
    std::env::var("USER").ok()
}
/// Where settings go, and then what we remember.
pub fn config_dir() -> PathBuf {
    base_dir("XDG_CONFIG_HOME", ".config")
}
pub fn state_dir() -> PathBuf {
    base_dir("XDG_STATE_HOME", ".local/state")
}
fn base_dir(variable: &str, default: &str) -> PathBuf {
    let dir = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
    dir.unwrap_or_else(|| home().join(default)).join("yon")
}

/// Makes a directory that only this user can enter.
pub fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}
/// Options for a file that only this user can read.
pub fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.mode(0o600);
    options
}

/// The SSH agent, for one question at a time.
pub type Agent = UnixStream;
/// The same without waiting.
pub type AsyncAgent = tokio::net::UnixStream;

/// Where the agent is, if the user did not say so.
pub fn default_agent() -> Option<PathBuf> {
    None
}
pub fn open_agent(path: &Path, patience: Duration) -> std::io::Result<Agent> {
    let agent = UnixStream::connect(path)?;
    agent.set_read_timeout(Some(patience))?;
    Ok(agent)
}
pub async fn open_agent_async(path: &Path) -> std::io::Result<AsyncAgent> {
    tokio::net::UnixStream::connect(path).await
}

/// Where running clients offer their numbers. Only its owner can enter this directory, which
/// protects the sockets. On macOS that is what TMPDIR is for.
pub fn offers_dir() -> Option<PathBuf> {
    let name = if cfg!(target_os = "macos") { "TMPDIR" } else { "XDG_RUNTIME_DIR" };
    std::env::var_os(name).map(|d| PathBuf::from(d).join("yon"))
}

/// Where other processes of this user can connect.
pub struct Listener(UnixListener);

impl Listener {
    pub fn bind(path: &Path) -> Option<Self> {
        let dir = path.parent()?;
        make_private_dir(dir).ok()?;
        // It may have been there already, open to others.
        let meta = std::fs::symlink_metadata(dir).ok()?;
        if !meta.is_dir() || meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return None;
        }
        let _ = std::fs::remove_file(path);
        UnixListener::bind(path).ok().map(Self)
    }
    pub async fn accept(&self) -> std::io::Result<tokio::net::UnixStream> {
        self.0.accept().await.map(|(stream, _)| stream)
    }
}

/// Connects to a [`Listener`].
pub fn connect(path: &Path, patience: Duration) -> std::io::Result<UnixStream> {
    open_agent(path, patience)
}

/// News about addresses and routes, of IPv4 and IPv6.
pub struct NetworkNews(OwnedFd);

impl NetworkNews {
    #[cfg(target_os = "linux")]
    pub fn listen() -> std::io::Result<Self> {
        use rustix::net::netlink::SocketAddrNetlink;
        use rustix::net::{SocketFlags, bind, socket_with};
        const GROUPS: u32 = 0x10 | 0x40 | 0x100 | 0x400; // from linux/rtnetlink.h
        let socket = socket_with(AddressFamily::NETLINK, SocketType::DGRAM, SocketFlags::CLOEXEC, None)?;
        bind(&socket, &SocketAddrNetlink::new(0, GROUPS))?;
        Ok(Self(socket))
    }
    #[cfg(target_os = "linux")]
    fn matters(_: &[u8]) -> bool {
        true
    }

    /// macOS tells everyone everything.
    #[cfg(not(target_os = "linux"))]
    pub fn listen() -> std::io::Result<Self> {
        let socket = rustix::net::socket(AddressFamily::ROUTE, SocketType::RAW, None)?;
        rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC)?;
        Ok(Self(socket))
    }
    /// An address that came or went, or a changed interface. From net/route.h.
    #[cfg(not(target_os = "linux"))]
    fn matters(news: &[u8]) -> bool {
        matches!(news.get(3), Some(0xc..=0xe))
    }

    /// Waits for some. An error means that there will be no more.
    pub fn wait(&mut self) -> std::io::Result<()> {
        loop {
            let mut buffer = [0; 64];
            match recv(&self.0, &mut buffer, RecvFlags::empty()) {
                Ok((_, length)) if !Self::matters(&buffer[..length.min(64)]) => {}
                // Having missed some is news too.
                Ok(_) | Err(Errno::NOBUFS) => return Ok(()),
                Err(Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    /// Runs [`asks`] in a terminal of its own.
    struct Terminal {
        child: Child,
        seen: String,
    }

    impl Terminal {
        fn start(hidden: bool) -> Self {
            let me = std::env::current_exe().unwrap();
            let command = format!("'{}' --exact system::unix::tests::asks --ignored --nocapture", me.display());
            let child = Command::new("script")
                .args(["-qec", &command, "/dev/null"])
                .env("SHELL", "/bin/sh")
                .env("YON_TEST_HIDDEN", if hidden { "1" } else { "" })
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            Self { child, seen: String::new() }
        }
        fn types(&mut self, text: &str) {
            self.child.stdin.as_mut().unwrap().write_all(text.as_bytes()).unwrap();
        }
        /// Waits for output that ends like this.
        fn sees(&mut self, end: &str) {
            while !self.seen.ends_with(end) {
                let mut byte = [0];
                let count = self.child.stdout.as_mut().unwrap().read(&mut byte).unwrap();
                assert!(count > 0, "`{end}` did not come: {}", self.seen);
                self.seen.push(byte[0].into());
            }
        }
    }

    #[test]
    fn a_question_is_answered_by_what_is_typed_after_it() {
        for hidden in [false, true] {
            let mut terminal = Terminal::start(hidden);
            terminal.sees("type ahead\r\n");
            terminal.types("stale\nalso stale");
            terminal.sees("Question? ");
            terminal.types("fresh\n");
            terminal.sees("right: true");
            let after = terminal.seen.split("Question? ").nth(1).unwrap();
            assert_eq!(after.contains("fresh"), !hidden, "{after}");
            // Given up halfway.
            terminal.sees("Again? ");
            terminal.types("half");
            terminal.sees("left: 0");
            let after = terminal.seen.split("Again? ").nth(1).unwrap();
            assert_eq!(after.contains("half"), !hidden, "{after}");
            terminal.child.wait().unwrap();
        }
    }

    #[test]
    #[ignore = "the test above runs it, in a terminal"]
    fn asks() {
        let Ok(hidden) = std::env::var("YON_TEST_HIDDEN") else { return };
        let hidden = !hidden.is_empty();
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(20));
            std::process::exit(1);
        });
        println!("type ahead");
        while rustix::io::ioctl_fionread(stdin()).unwrap() == 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut prompt = Prompt::start("Question? ", hidden).unwrap();
        let answer = tokio::runtime::Runtime::new().unwrap().block_on(prompt.answer()).unwrap();
        drop(prompt);
        println!("right: {}", answer == "fresh");

        let prompt = Prompt::start("Again? ", hidden).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        drop(prompt);
        // Without waiting for whole lines, half a line would count.
        let mut keys = tcgetattr(stdin()).unwrap();
        keys.local_modes.remove(LocalModes::ICANON);
        tcsetattr(stdin(), OptionalActions::Now, &keys).unwrap();
        println!("left: {}", rustix::io::ioctl_fionread(stdin()).unwrap());
    }
}
