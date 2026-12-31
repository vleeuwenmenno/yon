//! Live numbers about running sessions, for `yon stat` and for scripts. Never any content.

use crate::connect::Link;
use crate::dashboard;
use crate::forward::Numbers;
use crate::style::{Ink, Pen};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, IsTerminal};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::UnixStream as Reader;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio::sync::watch;

/// `yon stat` looks once a second.
const WATCHED: Duration = Duration::from_secs(3);

/// What a session is for.
#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Terminal,
    Command,
    Tunnels,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Command => "command",
            Self::Tunnels => "tunnels only",
        }
    }
}

/// One port of `-L`. Bytes are contents, without headers.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct TunnelStats {
    pub port: String,
    pub to: String,
    pub open: u64,
    pub opened: u64,
    pub sent: u64,
    pub received: u64,
    pub sent_per_second: f64,
    pub received_per_second: f64,
}

/// One moment of one session. Bytes are IP bytes, with headers, unless noted.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Stats {
    pub kind: Kind,
    pub host: String,
    pub address: String,
    pub seconds: u64,
    pub first_screen_ms: f64,
    /// Connections that got as far as the session, and how long the last one has been there.
    pub connections: u64,
    pub connected_seconds: u64,
    pub sent: u64,
    pub received: u64,
    pub sent_per_second: f64,
    pub received_per_second: f64,
    /// Bytes in each of the last 60 seconds.
    pub sent_history: Vec<u64>,
    pub received_history: Vec<u64>,
    /// Contents alone, without encryption and headers: keys, screens and scrollback.
    pub typed: u64,
    pub screens: u64,
    pub screen_bytes: u64,
    pub history_bytes: u64,
    /// Of a command.
    pub input_bytes: u64,
    pub output_bytes: u64,
    /// Bytes that programs printed on the server. Only known while someone looks.
    pub printed: Option<u64>,
    /// Bytes that went through tunnels.
    pub tunnels_sent: u64,
    pub tunnels_received: u64,
    pub tunnels: Vec<TunnelStats>,
    pub packets: u64,
    pub lost_packets: u64,
    pub packets_received: u64,
    pub round_trip_ms: f64,
    pub round_trip_min_ms: f64,
    pub round_trip_max_ms: f64,
    /// Median time from pressing a key to seeing it.
    pub key_ms: f64,
    /// 95 of 100 keys are shown within this time.
    pub key_p95_ms: f64,
    /// How long the oldest keystroke has been waiting for the server.
    pub waiting_ms: u64,
    pub guessed: u64,
    pub guessed_wrong: u64,
    pub connected: bool,
}

/// How to show them outside a terminal.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Table,
    Detailed,
    Json,
}

/// Offers the newest numbers on a socket, until dropped.
pub struct Offer {
    path: PathBuf,
    numbers: watch::Sender<String>,
    /// When someone last looked.
    looked: Arc<Mutex<Option<Instant>>>,
}

fn dir() -> Option<PathBuf> {
    // Only its owner can enter this directory, which protects the socket. On macOS that is what
    // TMPDIR is for.
    let name = if cfg!(target_os = "macos") { "TMPDIR" } else { "XDG_RUNTIME_DIR" };
    std::env::var_os(name).map(|d| PathBuf::from(d).join("yon"))
}

impl Offer {
    /// `None` if there is no place for a socket. The session works without.
    pub fn start() -> Option<Self> {
        let dir = dir()?;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
        // It may have been there already, open to others.
        let meta = std::fs::symlink_metadata(&dir).ok()?;
        if !meta.is_dir() || meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return None;
        }
        let path = dir.join(std::process::id().to_string());
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        let (numbers, newest) = watch::channel(String::new());
        let looked = Arc::new(Mutex::new(None));
        let looks = looked.clone();
        tokio::spawn(async move {
            while let Ok((mut reader, _)) = listener.accept().await {
                *looks.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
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
        Some(Self { path, numbers, looked })
    }

    /// Whether someone looked just now.
    pub fn is_watched(&self) -> bool {
        self.looked.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|at| at.elapsed() < WATCHED)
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

/// `yon stat`: every session of this user, live. In a file or pipe: once, as text.
pub fn show(format: Format) -> Result<()> {
    let dir = dir().context("there is no private directory for sockets: XDG_RUNTIME_DIR is not set")?;
    if format == Format::Json {
        loop {
            sample(&dir).iter().try_for_each(|(_, s)| serde_json::to_string(s).map(|line| println!("{line}")))?;
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    if std::io::stdout().is_terminal() && std::io::stdin().is_terminal() {
        return dashboard::run(dir);
    }
    let sessions: Vec<Stats> = sample(&dir).into_iter().map(|(_, s)| s).collect();
    print!("{}", if format == Format::Detailed { details(&sessions) } else { table(&sessions) });
    Ok(())
}

/// The newest numbers of each session, oldest first, with a name that stays the same.
pub fn sample(dir: &Path) -> Vec<(String, Stats)> {
    let mut sessions = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match Reader::connect(entry.path()) {
            Ok(socket) => {
                let mut line = String::new();
                if socket.set_read_timeout(Some(Duration::from_secs(2))).is_ok() && BufReader::new(socket).read_line(&mut line).is_ok() {
                    sessions.extend(serde_json::from_str::<Stats>(&line).map(|s| (entry.file_name().to_string_lossy().into_owned(), s)));
                }
            }
            // Left behind by a client that was killed.
            Err(_) => drop(std::fs::remove_file(entry.path())),
        }
    }
    sessions.sort_by_key(|(_, s)| std::cmp::Reverse(s.seconds));
    sessions
}

/// What `--stats` prints at the end.
pub fn summary(s: &Stats, pen: Pen) -> String {
    let mut facts =
        vec![format!("{} {}", pen.paint(Ink::Name, "↓"), bytes(s.received as f64)), format!("{} {}", pen.paint(Ink::Accent, "↑"), bytes(s.sent as f64))];
    facts.push(format!("{} of {} packets lost", s.lost_packets, s.packets));
    if s.kind == Kind::Terminal {
        facts.push(format!("first screen after {:.2} s", s.first_screen_ms / 1000.0));
        facts.push(format!("keys shown after {:.0} ms", s.key_ms));
        facts.push(format!("{} of {} guesses wrong", s.guessed_wrong, s.guessed));
    }
    format!("{} {}  {}", pen.paint(Ink::Title, "yon"), pen.paint(Ink::Strong, time(s.seconds)), facts.join(&pen.paint(Ink::Quiet, " · ")))
}

fn table(sessions: &[Stats]) -> String {
    let mut out =
        format!("{:<20}{:>12}{:>12}{:>12}{:>11}{:>8}{:>10}{:>10}\n", "server", "up/s", "down/s", "total", "round trip", "lost", "key shown", "waiting");
    for s in sessions {
        let typing =
            if s.kind == Kind::Terminal { format!("{:>7.0} ms{:>8.1} s", s.key_ms, s.waiting_ms as f64 / 1000.0) } else { format!("{:>20}", s.kind.name()) };
        let lost = 100.0 * s.lost_packets as f64 / s.packets.max(1) as f64;
        out += &format!(
            "{:<20}{:>12}{:>12}{:>12}{:>8.0} ms{:>6.1} %{typing}{}\n",
            s.host.chars().take(19).collect::<String>(),
            bytes(s.sent_per_second),
            bytes(s.received_per_second),
            bytes((s.sent + s.received) as f64),
            s.round_trip_ms,
            lost,
            if s.connected { "" } else { "  no connection" }
        );
        for t in &s.tunnels {
            out += &format!(
                "{:<20}{:>12}{:>12}{:>12}   to {}, {} open\n",
                format!("  port {}", t.port),
                bytes(t.sent_per_second),
                bytes(t.received_per_second),
                bytes((t.sent + t.received) as f64),
                t.to,
                t.open
            );
        }
    }
    if sessions.is_empty() {
        out += "no sessions\n";
    }
    out + "\nIP bytes, headers included. More with yon stat -v.\n"
}

/// Everything there is to know about each session.
fn details(sessions: &[Stats]) -> String {
    let mut out = String::new();
    for s in sessions {
        let total = s.sent + s.received;
        let share = |part: u64, of: u64| 100.0 * part as f64 / of.max(1) as f64;
        let size = |n: u64| bytes(n as f64);
        let state = if s.connected { format!("connected for {}", time(s.connected_seconds)) } else { "NO CONNECTION, trying".into() };
        out += &format!("{}  {}  {}, {state}\n\n", s.host, s.address, s.kind.name());
        let mut line = |name: &str, text: String| out += &format!("  {name:<12}{text}\n");
        let is_terminal = s.kind == Kind::Terminal;
        let first = if is_terminal { format!(" first screen after {:.2} s,", s.first_screen_ms / 1000.0) } else { String::new() };
        line("session", format!("{} old,{first} {} new connections since", time(s.seconds), s.connections.saturating_sub(1)));
        line("round trip", format!("{:.0} ms now, {:.0} to {:.0} ms so far", s.round_trip_ms, s.round_trip_min_ms, s.round_trip_max_ms));
        line("packets", format!("{} sent, {} received, {} lost ({:.1} %)", s.packets, s.packets_received, s.lost_packets, share(s.lost_packets, s.packets)));
        let waiting = if s.waiting_ms > 0 { format!(", oldest waiting {:.1} s", s.waiting_ms as f64 / 1000.0) } else { String::new() };
        if is_terminal {
            line("typing", format!("keys shown after {:.0} ms, 95 % within {:.0} ms{waiting}", s.key_ms, s.key_p95_ms));
            line("guesses", format!("{} shown ahead of the server, {} wrong", s.guessed, s.guessed_wrong));
        }
        line("total", format!("{}, on average {}/s", size(total), bytes(total as f64 / s.seconds.max(1) as f64)));
        let (mut down, mut up) = (Vec::new(), Vec::new());
        match s.kind {
            Kind::Terminal => {
                down.push(format!("{} in {} screens", size(s.screen_bytes), s.screens));
                down.push(format!("{} scrollback", size(s.history_bytes)));
                up.push(format!("{} typed", size(s.typed)));
            }
            Kind::Command => {
                down.push(format!("{} output", size(s.output_bytes)));
                up.push(format!("{} input", size(s.input_bytes)));
            }
            Kind::Tunnels => {}
        }
        if !s.tunnels.is_empty() {
            down.push(format!("{} tunnels", size(s.tunnels_received)));
            up.push(format!("{} tunnels", size(s.tunnels_sent)));
        }
        let contents = s.screen_bytes + s.history_bytes + s.output_bytes + s.tunnels_received;
        down.push(format!("{} packaging", size(s.received.saturating_sub(contents))));
        up.push(format!("{} packaging and confirmations", size(s.sent.saturating_sub(s.typed + s.input_bytes + s.tunnels_sent))));
        line("  down", format!("{:>9}   {}", size(s.received), down.join(", ")));
        line("  up", format!("{:>9}   {}", size(s.sent), up.join(", ")));
        match s.printed {
            Some(printed) if printed > total => line("programs", format!("printed {}; yon needed {:.1} % of that", size(printed), share(total, printed))),
            Some(printed) => line("programs", format!("printed {}", size(printed))),
            None => {}
        }
        for (name, history, now) in [("down", &s.received_history, s.received_per_second), ("up", &s.sent_history, s.sent_per_second)] {
            let most = history.iter().copied().max().unwrap_or(0);
            line(if name == "down" { "last minute" } else { "" }, format!("{name:<5}{:<60} {}/s now, {}/s at most", bars(history), bytes(now), size(most)));
        }
        for (n, t) in s.tunnels.iter().enumerate() {
            line(if n == 0 { "tunnels" } else { "" }, format!("port {} to {}: {} open now, {} so far", t.port, t.to, t.open, t.opened));
            for (name, total, now) in [("down", t.received, t.received_per_second), ("up", t.sent, t.sent_per_second)] {
                line("", format!("  {name:<5}{:>9}   {}/s now", size(total), bytes(now)));
            }
        }
        line("security", "TLS 1.3, X25519 with ML-KEM-768 (post-quantum)".into());
        out += "\n";
    }
    if sessions.is_empty() {
        out += "no sessions\n\n";
    }
    out + "IP bytes. Packaging is headers, encryption, acknowledgements and the login. Tunnels are counted without.\n"
}

/// A small chart, the highest value at full height.
fn bars(values: &[u64]) -> String {
    const HEIGHTS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let most = values.iter().copied().max().unwrap_or(0).max(1);
    values.iter().map(|v| if *v == 0 { ' ' } else { HEIGHTS[(v * 7 / most) as usize] }).collect()
}

pub fn time(seconds: u64) -> String {
    match seconds {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// A number of bytes for people.
pub fn bytes(count: f64) -> String {
    match count {
        c if c < 1e3 => format!("{c:.0} B"),
        c if c < 1e6 => format!("{:.1} KB", c / 1e3),
        c => format!("{:.1} MB", c / 1e6),
    }
}

/// A number that starts again at zero with every connection.
#[derive(Default)]
pub struct Counter {
    pub total: u64,
    before: u64,
    pub rate: f64,
    marked: u64,
}
impl Counter {
    fn set(&mut self, value: u64) {
        self.total += value.saturating_sub(self.before);
        self.before = value;
    }
    fn mark(&mut self, seconds: f64) {
        self.rate = (self.total - self.marked) as f64 / seconds;
        self.marked = self.total;
    }
}

/// Counts IP traffic over all connections of the session.
#[derive(Default)]
pub struct Traffic {
    pub sent: Counter,
    pub received: Counter,
    pub packets: Counter,
    pub lost: Counter,
    pub packets_received: Counter,
    marked: Option<Instant>,
    pub connections: u64,
    /// Contents, without packaging.
    pub typed: u64,
    pub screens: u64,
    pub screen: u64,
    pub history: u64,
    pub printed: Option<u64>,
    pub round_trip: Duration,
    pub fastest: Option<Duration>,
    pub slowest: Duration,
    /// Bytes sent and received in each of the last 60 seconds.
    pub minute: VecDeque<(u64, u64)>,
    second: Option<(Instant, u64, u64)>,
    /// What went through tunnels, and for each port the bytes sent and received.
    pub tunnels: Arc<Numbers>,
    ports: Vec<(Counter, Counter)>,
}
impl Traffic {
    pub fn new(tunnels: Arc<Numbers>) -> Self {
        Self { tunnels, ..Self::default() }
    }

    pub fn count(&mut self, link: Option<&(u64, Link)>) {
        if let Some((_, link)) = link {
            let (stats, is_v6) = (link.connection.stats(), !link.connection.remote_address().ip().to_canonical().is_ipv4());
            let header = if is_v6 { 48 } else { 28 };
            self.sent.set(stats.udp_tx.bytes + header * stats.udp_tx.datagrams);
            self.received.set(stats.udp_rx.bytes + header * stats.udp_rx.datagrams);
            self.packets.set(stats.path.sent_packets);
            self.lost.set(stats.path.lost_packets);
            self.packets_received.set(stats.udp_rx.datagrams);
            // Before the first answer it is only an assumption.
            if stats.udp_rx.datagrams > 2 {
                self.round_trip = stats.path.rtt;
                self.fastest = Some(self.fastest.map_or(stats.path.rtt, |f| f.min(stats.path.rtt)));
                self.slowest = self.slowest.max(stats.path.rtt);
            }
        }
        self.ports.resize_with(self.tunnels.ports.len(), Default::default);
        for (port, (sent, received)) in self.tunnels.ports.iter().zip(&mut self.ports) {
            sent.set(port.passed.sent.load(Ordering::Relaxed));
            received.set(port.passed.received.load(Ordering::Relaxed));
        }
        let (at, sent, received) = *self.second.get_or_insert_with(|| (Instant::now(), 0, 0));
        if at.elapsed() >= Duration::from_millis(990) {
            self.minute.push_back((self.sent.total - sent, self.received.total - received));
            if self.minute.len() > 60 {
                self.minute.pop_front();
            }
            self.second = Some((Instant::now(), self.sent.total, self.received.total));
        }
        let since = self.marked.get_or_insert_with(Instant::now).elapsed();
        if since > Duration::from_millis(900) {
            let ports = self.ports.iter_mut().flat_map(|(sent, received)| [sent, received]);
            for counter in [&mut self.sent, &mut self.received].into_iter().chain(ports) {
                counter.mark(since.as_secs_f64());
            }
            self.marked = Some(Instant::now());
        }
    }
    /// What is known of any session. The caller fills in the rest.
    pub fn stats(&self) -> Stats {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let tunnels = self.tunnels.ports.iter().zip(&self.ports).map(|(port, (sent, received))| TunnelStats {
            port: port.name.clone(),
            to: port.to.clone(),
            open: port.open.load(Ordering::Relaxed),
            opened: port.opened.load(Ordering::Relaxed),
            sent: sent.total,
            received: received.total,
            sent_per_second: sent.rate,
            received_per_second: received.rate,
        });
        let tunnels: Vec<_> = tunnels.collect();
        Stats {
            connections: self.connections,
            sent: self.sent.total,
            received: self.received.total,
            sent_per_second: self.sent.rate,
            received_per_second: self.received.rate,
            sent_history: self.minute.iter().map(|(sent, _)| *sent).collect(),
            received_history: self.minute.iter().map(|(_, received)| *received).collect(),
            typed: self.typed,
            screens: self.screens,
            screen_bytes: self.screen,
            history_bytes: self.history,
            printed: self.printed,
            tunnels_sent: tunnels.iter().map(|t| t.sent).sum(),
            tunnels_received: tunnels.iter().map(|t| t.received).sum(),
            tunnels,
            packets: self.packets.total,
            lost_packets: self.lost.total,
            packets_received: self.packets_received.total,
            round_trip_ms: ms(self.round_trip),
            round_trip_min_ms: ms(self.fastest.unwrap_or_default()),
            round_trip_max_ms: ms(self.slowest),
            ..Stats::default()
        }
    }

    /// A new connection starts counting at zero.
    pub fn restart(&mut self) {
        for counter in [&mut self.sent, &mut self.received, &mut self.packets, &mut self.lost, &mut self.packets_received] {
            counter.before = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        assert_eq!([5, 65, 7260].map(time), ["5 s", "1 min 5 s", "2 h 1 min"]);
        assert_eq!(bars(&[0, 1, 50, 100]), " ▁▄█");
        let stats = Stats { host: "far".into(), sent: 1000, received: 3000, screen_bytes: 500, printed: Some(400_000), connected: true, ..Stats::default() };
        let text = details(&[stats]);
        assert!(text.contains("500 B in 0 screens, 0 B scrollback, 2.5 KB packaging"), "{text}");
        assert!(text.contains("yon needed 1.0 %"), "{text}");

        // Tunnels alone: nothing about typing, and each port by itself.
        let tunnel = TunnelStats {
            port: "8081".into(),
            to: "db:80".into(),
            open: 2,
            opened: 9,
            received: 2_000_000,
            received_per_second: 5e5,
            ..TunnelStats::default()
        };
        let stats = Stats { kind: Kind::Tunnels, received: 2_100_000, tunnels_received: 2_000_000, tunnels: vec![tunnel], ..Stats::default() };
        let text = details(std::slice::from_ref(&stats));
        assert!(text.contains("2.0 MB tunnels, 100.0 KB packaging") && !text.contains("typing"), "{text}");
        assert!(text.contains("port 8081 to db:80: 2 open now, 9 so far") && text.contains("2.0 MB   500.0 KB/s now"), "{text}");
        assert!(table(&[stats]).contains("to db:80, 2 open"));
    }
}
