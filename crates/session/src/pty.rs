//! A program in a terminal of its own. The only unsafe code of this crate is here.

use rustix::io::Errno;
use rustix::process::{Pid, Signal, ioctl_tiocsctty, kill_process_group, setsid};
use rustix::pty::{OpenptFlags, grantpt, ioctl_tiocgptpeer, openpt, ptsname, unlockpt};
use rustix::termios::{InputModes, LocalModes, OptionalActions, Winsize, tcgetattr, tcgetpgrp, tcsetattr, tcsetwinsize};
use std::io::Result;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::unix::AsyncFd;
use tokio::process::Command;

pub(crate) use tokio::process::Child;

const SHELLS: [&str; 9] = ["bash", "dash", "elvish", "fish", "ksh", "nu", "sh", "tcsh", "zsh"];

/// The account a session runs in.
#[derive(Clone, Debug)]
pub struct Account {
    /// Its login shell.
    pub shell: PathBuf,
    /// Where it starts.
    pub home: PathBuf,
    /// The whole environment, except what describes the terminal.
    pub environment: Vec<(String, String)>,
}

pub(crate) struct Pty {
    master: AsyncFd<OwnedFd>,
    leader: Pid,
}

/// The account's shell. Without something to run it is a login shell, as with SSH.
fn shell(account: &Account, run: Option<&str>) -> Command {
    let name = account.shell.file_name().unwrap_or_default().to_string_lossy();
    let mut command = Command::new(&account.shell);
    match run {
        Some(run) => command.arg0(name.as_ref()).arg("-c").arg(run),
        None => command.arg0(format!("-{name}")),
    };
    command
        .current_dir(if account.home.is_dir() { account.home.as_path() } else { "/".as_ref() })
        .env_clear()
        .envs(account.environment.iter().map(|(k, v)| (k, v)));
    command
}

/// Starts the shell or a command without a terminal.
pub(crate) fn start_plain(account: &Account, run: Option<&str>) -> Result<Child> {
    let mut command = shell(account, run);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    own_session(&mut command);
    command.spawn()
}

/// Tells a program that was started without a terminal, and what it started, that the user left.
pub(crate) fn hang_up(leader: Option<u32>) {
    if let Some(leader) = leader.and_then(|id| Pid::from_raw(id as i32)) {
        let _ = kill_process_group(leader, Signal::HUP);
    }
}

impl Pty {
    /// Starts the account's login shell, or a command in it.
    pub fn start(account: &Account, run: Option<&str>, cols: u16, rows: u16) -> Result<(Self, Child)> {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
        let master = openpt(flags)?;
        grantpt(&master)?;
        unlockpt(&master)?;
        rustix::io::ioctl_fionbio(&master, true)?;
        let slave = ioctl_tiocgptpeer(&master, flags)?;
        tcsetwinsize(&slave, size(cols, rows))?;
        let mut modes = tcgetattr(&slave)?;
        modes.input_modes |= InputModes::IUTF8; // Backspace removes whole characters
        tcsetattr(&slave, OptionalActions::Now, &modes)?;

        let mut command = shell(account, run);
        command
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("SSH_TTY", ptsname(&master, Vec::new())?.to_string_lossy().as_ref())
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        own_terminal(&mut command);
        let child = command.spawn()?;
        let leader = child.id().and_then(|id| Pid::from_raw(id as i32)).ok_or(Errno::SRCH)?;
        Ok((Self { master: watch(master)?, leader }, child))
    }

    /// Output of the program. Nothing means that every program has let go of the terminal.
    pub async fn read(&self, buffer: &mut [u8]) -> usize {
        loop {
            let Ok(mut ready) = self.master.readable().await else { return 0 };
            match ready.try_io(|fd| Ok(rustix::io::read(fd, &mut *buffer)?)) {
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Ok(read) => return read.unwrap_or(0),
                Err(_) => {} // not ready after all
            }
        }
    }

    /// Waits until the program may accept input, and offers it. Returns how much was taken.
    pub async fn write(&self, bytes: &[u8]) -> usize {
        let Ok(mut ready) = self.master.writable().await else { return bytes.len() };
        match ready.try_io(|fd| Ok(rustix::io::write(fd, bytes)?)) {
            Ok(Ok(count)) => count,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::Interrupted => 0,
            Ok(Err(_)) => bytes.len(), // nobody will ever read it
            Err(_) => 0,               // not ready after all
        }
    }

    /// Answers a question of the program. If it does not read, the answer is dropped.
    pub fn reply(&self, bytes: &[u8]) {
        let _ = rustix::io::write(self.master.get_ref(), bytes);
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = tcsetwinsize(self.master.get_ref(), size(cols, rows));
    }

    /// Whether typed text may be shown and whether an application handles its own echo.
    /// A concealed password line has the same wire representation with either line editor.
    pub fn echo_and_keys(&self) -> (bool, bool) {
        // If we cannot know, assume that what is typed is not shown: it could be a password.
        let Ok(modes) = tcgetattr(self.master.get_ref()) else { return (false, false) };
        let by_line = modes.local_modes.contains(LocalModes::ICANON);
        let echo = modes.local_modes.contains(LocalModes::ECHO);
        // sudo-rs edits the password line itself. Recognize its terminal settings only
        // while sudo owns the foreground group. Neither the name nor the flags prove
        // who is asking. The user must still initiate and approve each insertion.
        if !by_line
            && !echo
            && modes.local_modes.contains(LocalModes::ECHONL | LocalModes::ISIG)
            && self.foreground_name().is_some_and(|s| matches!(s.trim(), "sudo" | "sudo-rs"))
        {
            return (false, false);
        }
        (!by_line || echo, !by_line)
    }

    fn foreground_name(&self) -> Option<String> {
        let front = tcgetpgrp(self.master.get_ref()).ok()?;
        std::fs::read_to_string(format!("/proc/{}/comm", front.as_raw_nonzero())).ok()
    }

    /// Whether a shell is in the foreground: the login shell, or one started from it.
    pub fn shell_in_front(&self) -> bool {
        let Ok(front) = tcgetpgrp(self.master.get_ref()) else { return false };
        front == self.leader || std::fs::read_to_string(format!("/proc/{}/comm", front.as_raw_nonzero())).is_ok_and(|name| SHELLS.contains(&name.trim()))
    }
}

fn size(cols: u16, rows: u16) -> Winsize {
    Winsize { ws_col: cols, ws_row: rows, ws_xpixel: 0, ws_ypixel: 0 }
}

#[allow(unsafe_code)]
fn watch(terminal: OwnedFd) -> Result<AsyncFd<OwnedFd>> {
    // SAFETY: the `AsyncFd` owns the descriptor, so it stays open and the same as long as it is
    // watched. We only ever borrow it.
    Ok(unsafe { AsyncFd::register(terminal) }?)
}

/// Gives the program its own process session, with its standard input as controlling terminal.
/// Closing our end of the terminal then sends it a hangup.
#[allow(unsafe_code)]
fn own_terminal(command: &mut Command) {
    let setup = || {
        setsid()?;
        ioctl_tiocsctty(rustix::stdio::stdin())?;
        Ok(())
    };
    // SAFETY: between fork and exec only async-signal-safe calls are allowed. The closure makes
    // two system calls and does not allocate, lock or panic.
    unsafe { command.pre_exec(setup) };
}

/// Gives the program its own process session, without a terminal.
#[allow(unsafe_code)]
fn own_session(command: &mut Command) {
    let setup = || {
        setsid()?;
        Ok(())
    };
    // SAFETY: as above; the closure makes one system call.
    unsafe { command.pre_exec(setup) };
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    async fn prompt(command: &str) -> (bool, bool) {
        let account = Account { shell: "/bin/bash".into(), home: "/".into(), environment: vec![("PATH".into(), "/usr/bin:/bin".into())] };
        let (pty, mut child) = Pty::start(&account, Some(command), 80, 24).unwrap();
        let mut buf = [0; 256];
        let n = tokio::time::timeout(std::time::Duration::from_secs(5), pty.read(&mut buf)).await.unwrap();
        assert!(n > 0);
        let state = pty.echo_and_keys();
        drop(pty);
        let _ = child.wait().await;
        state
    }

    #[tokio::test]
    async fn sudo_password_line_is_hidden_but_raw_editors_stay_ambiguous() {
        for (name, flags, expected) in [
            ("sudo", "-icanon -echo echonl isig", (false, false)),
            ("sudo", "-icanon echo echonl isig", (true, true)),
            ("sudo", "-icanon -echo -echonl isig", (true, true)),
            ("editor", "-icanon -echo echonl isig", (true, true)),
            ("editor", "icanon -echo", (false, false)),
        ] {
            let cmd = format!("printf '%s' {name} >/proc/self/comm; stty {flags}; printf 'Password: '; read -r line");
            assert_eq!(prompt(&cmd).await, expected, "{name} {flags}");
        }
    }

    #[tokio::test]
    #[ignore = "requires installed sudo-rs and an account that prompts for a password"]
    async fn installed_sudo_password_mode() {
        assert_eq!(prompt("exec sudo -k true").await, (false, false));
    }
}
