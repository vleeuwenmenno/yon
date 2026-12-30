//! Runs a session in the user's terminal.

use crate::connect::{Event, Link, clean, keep_connected};
use crate::stats::{Offer, Stats, bytes};
use crate::target::Target;
use crate::terminal::{self, Escape, RawMode};
use anyhow::{Result, bail};
use fsrsh_screen::{Counters, Painter, Predictor, Receiver, Screen};
use fsrsh_wire::message::{MAX_INPUT, MAX_WAITING_INPUT, Open, Start, ToClient, ToServer};
use fsrsh_wire::quic::Close;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot, watch};

const TICK: Duration = Duration::from_millis(500);
/// Silence after which the user is told, and after which another connection is tried.
const TELL_AFTER: Duration = Duration::from_secs(3);
const STALLED_AFTER: Duration = Duration::from_secs(4);
/// A new connection gets this long to do better.
const STALLED_AGAIN: Duration = Duration::from_secs(5);
/// If the clock moved this much more than we did, the machine slept, and the connection is dead.
const SLEPT: Duration = Duration::from_secs(10);
/// Most time spent telling the server that we leave.
const GOODBYE: Duration = Duration::from_secs(1);
const CTRL_C: u8 = 3;

/// Everything typed that no screen has shown the effect of. Resent on a new connection.
#[derive(Default)]
struct Log {
    /// Position of the first byte.
    start: u64,
    bytes: VecDeque<u8>,
}

impl Log {
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
    fn confirm(&mut self, seen: u64) {
        let count = seen.saturating_sub(self.start).min(self.bytes.len() as u64);
        self.bytes.drain(..count as usize);
        self.start += count;
    }
    /// The bytes from position `from` on, as messages.
    fn messages(&mut self, from: u64) -> Vec<ToServer> {
        let skip = (from.saturating_sub(self.start) as usize).min(self.bytes.len());
        let pieces = self.bytes.make_contiguous()[skip..].chunks(MAX_INPUT);
        let start = self.start + skip as u64;
        pieces.enumerate().map(|(i, piece)| ToServer::Input { at: start + (i * MAX_INPUT) as u64, bytes: piece.to_vec() }).collect()
    }
}

/// A question to the user, and the answer so far.
struct Question {
    hidden: bool,
    answer: Vec<u8>,
    reply: oneshot::Sender<String>,
}

struct Ui {
    name: String,
    painter: Painter,
    predictor: Predictor,
    receiver: Receiver,
    screen: Arc<Screen>,
    log: Log,
    escape: Escape,
    question: Option<Question>,
    /// Questions are on the screen, so nothing may be drawn over them until the session starts.
    asked: bool,
    /// The connection in use, and its number.
    link: Option<(u64, Link)>,
    /// What we are waiting for, and since when, until the first login.
    status: Option<(String, Instant)>,
    /// Since when there is no connection, after there was one.
    down: Option<Instant>,
    traffic: Traffic,
    started: Instant,
    first_screen: Option<Duration>,
    /// Text typed before the first screen was shown in a place we could not know. Its end, and
    /// then the counters to leave out.
    early: Option<u64>,
    early_guesses: Counters,
}

/// How the session ended.
enum End {
    /// The program ended with this status.
    Exit(i32),
    /// The user left, or was made to.
    Leave(i32),
    Failed(anyhow::Error),
}

pub struct Options {
    pub predict: bool,
    /// Print a summary at the end.
    pub summary: bool,
}

pub async fn run(target: Target, options: Options) -> Result<i32> {
    let started = Instant::now();
    let raw = RawMode::start()?;
    let mut keyboard = terminal::keyboard();
    let mut early = Vec::new();
    let row = terminal::cursor_row(&mut keyboard, &mut early).await;
    let (send, mut events) = mpsc::channel(256);
    let (stall, stalled) = watch::channel(0);
    let name = target.name.clone();
    tokio::spawn(keep_connected(target, send, stalled));

    let mut ui = Ui::new(name, row, options.predict, started);
    let offer = Offer::start();
    let mut resized = signal(SignalKind::window_change())?;
    let mut terminated = signal(SignalKind::terminate())?;
    let mut hung_up = signal(SignalKind::hangup())?;
    let mut tick = tokio::time::interval(TICK);
    let mut clock = (Instant::now(), SystemTime::now());
    let mut last_stall = Instant::now();
    let mut end = ui.typed(early);

    while end.is_none() {
        ui.draw();
        end = tokio::select! {
            biased;
            keys = keyboard.recv() => match keys {
                Some(keys) => ui.typed(keys),
                None => Some(End::Leave(129)),
            },
            event = events.recv() => {
                let mut next = event;
                let mut end = None;
                // Everything that is already here, before drawing.
                while let Some(event) = next {
                    end = ui.handle(event, &mut keyboard).await;
                    next = if end.is_none() { events.try_recv().ok() } else { None };
                }
                end
            }
            _ = resized.recv() => { ui.resize(); None }
            _ = terminated.recv() => Some(End::Leave(143)),
            _ = hung_up.recv() => Some(End::Leave(129)),
            _ = tick.tick() => {
                let now = Instant::now();
                ui.predictor.paused(now);
                ui.traffic.count(ui.link.as_ref());
                if let Some(offer) = &offer {
                    offer.update(&ui.stats());
                }
                let slept = clock.1.elapsed().unwrap_or_default().saturating_sub(clock.0.elapsed()) > SLEPT;
                clock = (now, SystemTime::now());
                let is_stalled = ui.link.is_some() && ui.status.is_none() && ui.waiting() > STALLED_AFTER && last_stall.elapsed() > STALLED_AGAIN;
                if slept && ui.status.is_none() || is_stalled {
                    last_stall = now;
                    stall.send_modify(|n| *n += 1);
                }
                None
            }
        };
    }

    let end = end.unwrap_or(End::Leave(255));
    ui.traffic.count(ui.link.as_ref());
    ui.leave();
    drop(offer);
    if let Some((_, link)) = &ui.link {
        say_goodbye(link, &end).await;
    }
    drop(raw);
    if options.summary {
        ui.print_summary();
    }
    match end {
        End::Exit(code) | End::Leave(code) => Ok(code),
        End::Failed(e) if ui.log.bytes.is_empty() => Err(e),
        // It may contain a password, so only say how much it was.
        End::Failed(e) => {
            let count = String::from_utf8_lossy(ui.log.bytes.make_contiguous()).chars().count();
            let fate = if ui.first_screen.is_none() { "were dropped, and ran nowhere" } else { "may not have arrived" };
            bail!("{e:#}\n{count} typed characters {fate}")
        }
    }
}

async fn say_goodbye(link: &Link, end: &End) {
    if let End::Exit(_) = end {
        link.connection.close(Close::Done.into(), b"");
        tokio::time::sleep(Duration::from_millis(20)).await; // lets it out of the door
        return;
    }
    // The program still runs. Make sure the server hears that it has to end it.
    let _ = link.to_server.send(ToServer::Close);
    let _ = tokio::time::timeout(GOODBYE, link.connection.closed()).await;
    link.connection.close(Close::Done.into(), b"");
    tokio::time::sleep(Duration::from_millis(20)).await;
}

impl Ui {
    fn new(name: String, row: u16, predict: bool, started: Instant) -> Self {
        let (cols, rows) = terminal::size();
        Self {
            name,
            painter: Painter::new(cols, rows),
            predictor: Predictor::new(predict),
            receiver: Receiver::new(),
            screen: starting_screen(row),
            log: Log::default(),
            escape: Escape::new(),
            question: None,
            asked: false,
            link: None,
            status: Some(("connecting".into(), started)),
            down: None,
            traffic: Traffic::default(),
            started,
            first_screen: None,
            early: None,
            early_guesses: Counters::default(),
        }
    }

    /// Handles keys. Returns something if the user wants to leave.
    fn typed(&mut self, keys: Vec<u8>) -> Option<End> {
        if keys.is_empty() {
            return None;
        }
        if let Some(question) = &mut self.question {
            let (taken, leave) = question.typed(&keys);
            if let Some(taken) = taken
                && let Some(question) = self.question.take()
            {
                let _ = question.reply.send(String::from_utf8_lossy(&question.answer).into_owned());
                return self.typed(keys[taken..].to_vec());
            }
            return leave.then_some(End::Leave(130));
        }
        if self.status.is_some() && keys.contains(&CTRL_C) {
            return Some(End::Leave(130)); // nothing is running yet that could want it
        }
        let (keys, leave) = self.escape.filter(keys);
        if leave {
            return Some(End::Leave(255));
        }
        if self.log.bytes.len() + keys.len() > MAX_WAITING_INPUT {
            self.painter.bell(); // full: refuse visibly instead of losing something later
            return None;
        }
        let (at, now) = (self.log.end(), Instant::now());
        self.predictor.typed(&keys, now);
        if keys == [0x1b] {
            self.predictor.paused(now);
        }
        self.log.bytes.extend(&keys);
        if let Some((_, link)) = &self.link {
            for message in self.log.messages(at) {
                let _ = link.to_server.send(message);
            }
        }
        None
    }

    async fn handle(&mut self, event: Event, keyboard: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Option<End> {
        let current = self.link.as_ref().map(|(n, _)| *n);
        match event {
            Event::Status(status) => self.status = Some((status, Instant::now())),
            Event::Ask { question, hidden, answer } => {
                if !std::mem::replace(&mut self.asked, true) {
                    // What was typed ahead is for the shell, not an answer. Show it again later.
                    terminal::write(&format!("\x1b[0m\x1b[{};1H\x1b[J", self.screen.meta.cy + 1));
                }
                terminal::write(&question);
                self.question = Some(Question { hidden, answer: Vec::new(), reply: answer });
            }
            Event::Prepare(reply) => {
                let mut early = Vec::new();
                // A question may have moved the cursor.
                let row = terminal::cursor_row(keyboard, &mut early).await;
                self.asked = false;
                self.screen = starting_screen(row);
                let (cols, rows) = terminal::size();
                self.painter = Painter::new(cols, rows);
                let language = std::env::vars().filter(|(name, _)| name == "LANG" || name.starts_with("LC_")).collect();
                let _ = reply.send(Start { return_key: [0; 32], cols, rows, cursor_row: row, language });
                return self.typed(early);
            }
            Event::Up { number, mut login, link } => {
                if let Open::Return { lines } = &mut login.open {
                    *lines = self.painter.lines_received();
                }
                let (cols, rows) = terminal::size();
                let mut messages = vec![ToServer::Login(login), ToServer::Resize { cols, rows }];
                messages.extend(self.log.messages(self.log.start));
                for message in messages {
                    let _ = link.to_server.send(message);
                }
                self.traffic.count(self.link.as_ref());
                self.traffic.restart();
                self.receiver = Receiver::new();
                self.link = Some((number, link));
                self.down = None;
            }
            Event::Ready => self.status = None,
            Event::Down(number) if current == Some(number) => {
                self.traffic.count(self.link.as_ref());
                self.link = None;
                self.down = Some(Instant::now());
            }
            Event::Update(number, update) if current == Some(number) => match self.receiver.receive(&update) {
                Ok(new) => {
                    if let Some(new) = new {
                        self.predictor.confirmed(&self.screen, &new);
                        self.log.confirm(new.meta.seen);
                        if self.first_screen.is_none() {
                            self.early = Some(self.log.end());
                        }
                        if self.early.take_if(|end| new.meta.seen >= *end).is_some() {
                            self.early_guesses = self.predictor.counters();
                        }
                        self.screen = new;
                        self.first_screen.get_or_insert_with(|| self.started.elapsed());
                    }
                    if let Some((_, link)) = &self.link {
                        let _ = link.connection.send_datagram(confirmation(self.receiver.confirmation()).into());
                    }
                }
                Err(e) => return Some(End::Failed(e.into())),
            },
            Event::Lines(number, batch) if current == Some(number) => {
                self.painter.add_lines(&batch);
                if let Some((_, link)) = &self.link {
                    let _ = link.to_server.send(ToServer::HaveLines(self.painter.lines_received()));
                }
            }
            Event::Message(number, message) if current == Some(number) => match message {
                ToClient::Title(title) => self.painter.title(&title),
                ToClient::Bell => self.painter.bell(),
                ToClient::Clipboard(text) => self.painter.clipboard(&base64(text.as_bytes())),
                ToClient::Exit(code) => {
                    self.log.bytes.clear(); // the program is gone; what it did not read is lost, as in SSH
                    return Some(End::Exit(code));
                }
                ToClient::Failed(why) => return Some(End::Failed(anyhow::anyhow!(clean(&why)))),
                _ => {}
            },
            Event::Failed(e) => return Some(End::Failed(e)),
            // From a connection we no longer use.
            Event::Down(_) | Event::Update(..) | Event::Lines(..) | Event::Message(..) => {}
        }
        None
    }

    fn resize(&mut self) {
        let (cols, rows) = terminal::size();
        self.painter.resize(cols, rows);
        if let Some((_, link)) = &self.link {
            let _ = link.to_server.send(ToServer::Resize { cols, rows });
        }
        if self.link.is_none() && self.first_screen.is_none() {
            self.screen = starting_screen(self.screen.meta.cy);
        }
    }

    /// How long the server has owed us an answer.
    fn waiting(&self) -> Duration {
        self.predictor.waiting_since().map_or(Duration::ZERO, |at| at.elapsed())
    }

    fn note(&self) -> Option<String> {
        let waiting = self.waiting();
        let keys = |n: usize| if n > 0 { format!("; {n} keystrokes waiting, none lost") } else { String::new() };
        let text = match (&self.status, self.down) {
            (Some((status, since)), _) if since.elapsed() > TELL_AFTER => format!("{status} for {} s (Ctrl-C stops)", since.elapsed().as_secs()),
            (Some(_), _) => return None,
            (None, _) if waiting > TELL_AFTER => {
                format!("no answer from {} for {} s{} (Enter ~ . leaves)", self.name, waiting.as_secs(), keys(self.log.bytes.len()))
            }
            (None, Some(since)) if since.elapsed() > TELL_AFTER => {
                format!("no connection to {} for {} s (Enter ~ . leaves)", self.name, since.elapsed().as_secs())
            }
            _ => return None,
        };
        Some(format!(" {text} "))
    }

    fn draw(&mut self) {
        if self.asked {
            return;
        }
        let view = self.predictor.view(&self.screen, Instant::now());
        self.painter.paint(&self.screen, &view, self.note().as_deref());
        self.flush();
    }

    fn flush(&mut self) {
        if let Some(output) = self.painter.take_output() {
            terminal::write(&output);
        }
    }

    fn leave(&mut self) {
        if self.asked {
            if self.question.is_some() {
                terminal::write("\r\n");
            }
            return;
        }
        // Without guesses and notes: what stays on the screen is what really happened.
        self.painter.paint(&self.screen, &fsrsh_screen::View::exact(&self.screen), None);
        self.painter.leave(&self.screen);
        self.flush();
    }

    fn stats(&self) -> Stats {
        let connection = self.link.as_ref().map(|(_, link)| link.connection.stats());
        let counters = self.predictor.counters();
        let mut delays: Vec<Duration> = self.predictor.delays().collect();
        delays.sort_unstable();
        Stats {
            host: self.name.clone(),
            seconds: self.started.elapsed().as_secs(),
            sent: self.traffic.sent.total,
            received: self.traffic.received.total,
            sent_per_second: self.traffic.sent.rate,
            received_per_second: self.traffic.received.rate,
            packets: self.traffic.packets.total,
            lost_packets: self.traffic.lost.total,
            round_trip_ms: connection.map_or(0.0, |c| c.path.rtt.as_secs_f64() * 1000.0),
            key_ms: delays.get(delays.len() / 2).map_or(0.0, |d| d.as_secs_f64() * 1000.0),
            waiting_ms: self.waiting().as_millis() as u64,
            guessed: counters.guessed - self.early_guesses.guessed,
            guessed_wrong: counters.wrong - self.early_guesses.wrong,
            connected: self.link.is_some(),
        }
    }

    fn print_summary(&self) {
        let s = self.stats();
        eprintln!(
            "fsrsh: {} s, first screen after {:.2} s, {} sent, {} received, {} of {} packets lost, keys shown after {:.0} ms, {} of {} guesses wrong",
            s.seconds,
            self.first_screen.unwrap_or_default().as_secs_f64(),
            bytes(s.sent as f64),
            bytes(s.received as f64),
            s.lost_packets,
            s.packets,
            s.key_ms,
            s.guessed_wrong,
            s.guessed
        );
    }
}

impl Question {
    /// How many keys it took to complete the answer, and whether the user wants to leave.
    fn typed(&mut self, keys: &[u8]) -> (Option<usize>, bool) {
        for (i, key) in keys.iter().enumerate() {
            match key {
                b'\r' | b'\n' => {
                    terminal::write("\r\n");
                    return (Some(i + 1), false);
                }
                &CTRL_C => return (None, true),
                0x7f | 8 => {
                    // One character can be several bytes.
                    while self.answer.pop().is_some_and(|b| b & 0xc0 == 0x80) {}
                    if !self.hidden {
                        terminal::write("\x08 \x08");
                    }
                }
                0x20.. => {
                    self.answer.push(*key);
                    if !self.hidden && key.is_ascii() {
                        terminal::write(&char::from(*key).to_string());
                    }
                }
                _ => {}
            }
        }
        (None, false)
    }
}

/// Before the first screen arrives: nothing but the cursor, on the row where the session starts.
fn starting_screen(row: u16) -> Arc<Screen> {
    let (cols, rows) = terminal::size();
    let mut screen = Screen::blank(cols, rows);
    screen.meta.cy = row.min(screen.meta.rows - 1);
    screen.meta.kept = screen.meta.cy.into();
    Arc::new(screen)
}

fn confirmation(screen: u64) -> Vec<u8> {
    fsrsh_wire::message::encode(&screen)[4..].to_vec()
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for part in bytes.chunks(3) {
        let bits = part.iter().chain([&0, &0]).take(3).fold(0u32, |n, b| n << 8 | u32::from(*b));
        text.extend((0..4).map(|i| if i <= part.len() { char::from(LETTERS[(bits >> (18 - 6 * i) & 63) as usize]) } else { '=' }));
    }
    text
}

/// A number that starts again at zero with every connection.
#[derive(Default)]
struct Counter {
    total: u64,
    before: u64,
    rate: f64,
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
struct Traffic {
    sent: Counter,
    received: Counter,
    packets: Counter,
    lost: Counter,
    marked: Option<Instant>,
}
impl Traffic {
    fn count(&mut self, link: Option<&(u64, Link)>) {
        if let Some((_, link)) = link {
            let (stats, is_v6) = (link.connection.stats(), !link.connection.remote_address().ip().to_canonical().is_ipv4());
            let header = if is_v6 { 48 } else { 28 };
            self.sent.set(stats.udp_tx.bytes + header * stats.udp_tx.datagrams);
            self.received.set(stats.udp_rx.bytes + header * stats.udp_rx.datagrams);
            self.packets.set(stats.path.sent_packets);
            self.lost.set(stats.path.lost_packets);
        }
        let since = self.marked.get_or_insert_with(Instant::now).elapsed();
        if since > Duration::from_millis(900) {
            for counter in [&mut self.sent, &mut self.received] {
                counter.mark(since.as_secs_f64());
            }
            self.marked = Some(Instant::now());
        }
    }
    fn restart(&mut self) {
        for counter in [&mut self.sent, &mut self.received, &mut self.packets, &mut self.lost] {
            counter.before = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_padded() {
        assert_eq!(["", "f", "fo", "foo", "foob"].map(|t| base64(t.as_bytes())), ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }

    #[test]
    fn the_log_resends_only_what_was_not_seen() {
        let mut log = Log::default();
        log.bytes.extend(vec![b'x'; MAX_INPUT + 5]);
        log.confirm(3);
        log.confirm(2); // an older screen
        assert_eq!((log.start, log.end()), (3, MAX_INPUT as u64 + 5));
        let sizes = |messages: Vec<ToServer>| {
            messages.into_iter().map(|m| if let ToServer::Input { at, bytes } = m { (at, bytes.len()) } else { (0, 0) }).collect::<Vec<_>>()
        };
        assert_eq!(sizes(log.messages(3)), [(3, MAX_INPUT), (3 + MAX_INPUT as u64, 2)]);
        assert_eq!(sizes(log.messages(log.end() - 1)), [(MAX_INPUT as u64 + 4, 1)]);
        log.confirm(u64::MAX);
        assert_eq!((log.start, log.bytes.len()), (MAX_INPUT as u64 + 5, 0));
    }
}
