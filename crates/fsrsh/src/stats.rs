//! Live numbers about running sessions, for `fsrsh stat` and for scripts. Never any content.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream as Reader;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio::sync::watch;

/// One moment of one session. Bytes are IP bytes, with headers.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct Stats {
    pub host: String,
    pub seconds: u64,
    pub sent: u64,
    pub received: u64,
    pub sent_per_second: f64,
    pub received_per_second: f64,
    pub packets: u64,
    pub lost_packets: u64,
    pub round_trip_ms: f64,
    /// Median time from pressing a key to seeing it.
    pub key_ms: f64,
    /// How long the oldest keystroke has been waiting for the server.
    pub waiting_ms: u64,
    pub guessed: u64,
    pub guessed_wrong: u64,
    pub connected: bool,
}

/// Offers the newest numbers on a socket, until dropped.
pub struct Offer {
    path: PathBuf,
    numbers: watch::Sender<String>,
}

fn dir() -> Option<PathBuf> {
    // Only its owner can enter this directory, which protects the socket.
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("fsrsh"))
}

impl Offer {
    /// `None` if there is no place for a socket. The session works without.
    pub fn start() -> Option<Self> {
        let dir = dir()?;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
        let path = dir.join(std::process::id().to_string());
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        let (numbers, newest) = watch::channel(String::new());
        tokio::spawn(async move {
            while let Ok((mut reader, _)) = listener.accept().await {
                let mut newest = newest.clone();
                newest.mark_changed();
                tokio::spawn(async move {
                    while newest.changed().await.is_ok() {
                        let line = newest.borrow_and_update().clone();
                        if !line.is_empty() && reader.write_all(line.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Some(Self { path, numbers })
    }

    pub fn update(&self, stats: &Stats) {
        if let Ok(line) = serde_json::to_string(stats) {
            self.numbers.send_replace(line + "\n");
        }
    }
}
impl Drop for Offer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// `fsrsh stat`: shows every session of this user, once a second.
pub fn show(json: bool) -> Result<()> {
    let dir = dir().context("XDG_RUNTIME_DIR is not set")?;
    loop {
        let mut sessions = Vec::new();
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            match Reader::connect(entry.path()) {
                Ok(socket) => {
                    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
                    let mut line = String::new();
                    if BufReader::new(socket).read_line(&mut line).is_ok() {
                        sessions.extend(serde_json::from_str::<Stats>(&line));
                    }
                }
                // Left behind by a client that was killed.
                Err(_) => drop(std::fs::remove_file(entry.path())),
            }
        }
        if json {
            sessions.iter().try_for_each(|s| serde_json::to_string(s).map(|line| println!("{line}")))?;
        } else {
            print!("\x1b[H\x1b[2J{}", table(&sessions));
            std::io::Write::flush(&mut std::io::stdout())?;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn table(sessions: &[Stats]) -> String {
    let mut out =
        format!("{:<20}{:>12}{:>12}{:>12}{:>11}{:>8}{:>10}{:>10}\n", "server", "up/s", "down/s", "total", "round trip", "lost", "key shown", "waiting");
    for s in sessions {
        let lost = 100.0 * s.lost_packets as f64 / s.packets.max(1) as f64;
        out += &format!(
            "{:<20}{:>12}{:>12}{:>12}{:>8.0} ms{:>6.1} %{:>7.0} ms{:>8.1} s{}\n",
            s.host.chars().take(19).collect::<String>(),
            bytes(s.sent_per_second),
            bytes(s.received_per_second),
            bytes((s.sent + s.received) as f64),
            s.round_trip_ms,
            lost,
            s.key_ms,
            s.waiting_ms as f64 / 1000.0,
            if s.connected { "" } else { "  no connection" }
        );
    }
    if sessions.is_empty() {
        out += "no sessions\n";
    }
    out + "\nIP bytes, headers included. Ctrl-C leaves.\n"
}

/// A number of bytes for people.
pub fn bytes(count: f64) -> String {
    match count {
        c if c < 1e3 => format!("{c:.0} B"),
        c if c < 1e6 => format!("{:.1} KB", c / 1e3),
        c => format!("{:.1} MB", c / 1e6),
    }
}
