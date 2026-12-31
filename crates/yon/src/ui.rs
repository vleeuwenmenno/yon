//! Runs a session in the user's terminal.

use crate::connect::{Event, Link, Pulse, Wanted, clean, keep_connected};
use crate::forward::{Forward, Numbers};
use crate::log::Log;
use crate::stats::{Offer, Stats, Traffic, bytes};
use crate::target::Target;
use crate::terminal::{self, Escape, RawMode};
use anyhow::{Result, bail};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot, watch};
use yon_screen::{Counters, Painter, Predictor, Receiver, Screen};
use yon_wire::message::{MAX_WAITING_INPUT, Open, Size, ToClient, ToServer};
use yon_wire::quic::Close;

const TICK: Duration = Duration::from_millis(500);
/// Silence after which the user is told, and after which another connection is tried.
const TELL_AFTER: Duration = Duration::from_secs(3);
const STALLED_AFTER: Duration = Duration::from_secs(4);
/// A new connection gets this long to do better.
const STALLED_AGAIN: Duration = Duration::from_secs(5);
/// Most time spent telling the server that we leave.
const GOODBYE: Duration = Duration::from_secs(1);
/// How long a notice stays.
const NOTICE: Duration = Duration::from_secs(5);
const CTRL_C: u8 = 3;
/// How often to ask the server how much the program printed.
const ASK_AGAIN: Duration = Duration::from_secs(3);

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
    /// The server said that it restarts.
    restarts: bool,
    notice: Option<(String, Instant)>,
    tunnels: Arc<Numbers>,
    traffic: Traffic,
    started: Instant,
    first_screen: Option<Duration>,
    /// When the connection in use was ready.
    connected_at: Option<Instant>,
    /// Whether the server may have something that was typed.
    sent: bool,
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
    /// What to run instead of the login shell.
    pub command: Option<String>,
    pub predict: bool,
    /// Print a summary at the end.
    pub summary: bool,
}

pub async fn run(target: Target, options: Options, forward: Forward) -> Result<i32> {
    let started = Instant::now();
    let raw = RawMode::start()?;
    let mut keyboard = terminal::keyboard();
    let mut early = Vec::new();
    let row = terminal::cursor_row(&mut keyboard, &mut early).await;
    let (send, mut events) = mpsc::channel(256);
    let (stall, stalled) = watch::channel(0);
    let name = target.name.clone();
    let tunnels = forward.numbers.clone();
    let wanted = Wanted { terminal: true, command: options.command, only_tunnels: false, forward };
    let connector = tokio::spawn(keep_connected(target, wanted, send, stalled));

    let mut ui = Ui::new(name, row, options.predict, started, tunnels);
    let offer = Offer::start();
    let mut resized = signal(SignalKind::window_change())?;
    let mut terminated = signal(SignalKind::terminate())?;
    let mut hung_up = signal(SignalKind::hangup())?;
    let mut tick = tokio::time::interval(TICK);
    let (mut last_stall, mut pulse) = (Instant::now(), Pulse::new());
    let mut last_question = started;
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
                    // Only while someone looks, because the answer costs a packet.
                    if offer.is_watched() && last_question.elapsed() > ASK_AGAIN && let Some((_, link)) = &ui.link {
                        last_question = now;
                        let _ = link.to_server.send(ToServer::HowMuch);
                    }
                }
                // A program that does not read may leave keys waiting; that is no reason to reconnect.
                let silence = pulse.silence(ui.link.as_ref().map(|(_, l)| l), ui.waiting() > Duration::ZERO || ui.tunnels.waiting.load(Ordering::Relaxed) > 0);
                if ui.link.is_some() && ui.status.is_none() && silence > STALLED_AFTER && last_stall.elapsed() > STALLED_AGAIN {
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
    events.close(); // or a new connection would replace the one we close
    say_goodbye(connector, ui.link.as_ref().map(|(_, l)| l), matches!(end, End::Exit(_))).await;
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
            let fate = if !ui.sent { "were dropped, and ran nowhere" } else { "may not have arrived" };
            bail!("{e:#}\n{count} typed characters {fate}")
        }
    }
}

/// Lets the last packets out of the door.
const DOOR: Duration = Duration::from_millis(20);

/// Leaves. The session on the server ends too, unless its program is `done` already.
pub async fn say_goodbye(connector: tokio::task::JoinHandle<()>, link: Option<&Link>, done: bool) {
    let Some(link) = link else {
        // There may be a connection that is not ready yet. Dropping it tells the server.
        connector.abort();
        return tokio::time::sleep(DOOR).await;
    };
    if done {
        link.connection.close(Close::Done.into(), b"");
        return tokio::time::sleep(DOOR).await;
    }
    // The program still runs. Make sure the server hears that it has to end it.
    let _ = link.to_server.send(ToServer::Close);
    let _ = tokio::time::timeout(GOODBYE, link.connection.closed()).await;
    link.connection.close(Close::Done.into(), b"");
    tokio::time::sleep(DOOR).await;
}

impl Ui {
    fn new(name: String, row: u16, predict: bool, started: Instant, tunnels: Arc<Numbers>) -> Self {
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
            restarts: false,
            notice: None,
            tunnels,
            traffic: Traffic::default(),
            started,
            first_screen: None,
            connected_at: None,
            sent: false,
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
        let now = Instant::now();
        self.predictor.typed(&keys, now);
        if keys == [0x1b] {
            self.predictor.paused(now);
        }
        self.log.bytes.extend(&keys);
        self.traffic.typed += keys.len() as u64;
        self.send_input();
        None
    }

    fn send_input(&mut self) {
        if let Some((_, link)) = &self.link {
            for message in self.log.unsent() {
                let _ = link.to_server.send(message);
            }
        }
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
                let _ = reply.send(Size { cols, rows, cursor_row: row });
                return self.typed(early);
            }
            Event::Up { number, mut login, link } => {
                if let Open::Return { lines, .. } = &mut login.open {
                    *lines = self.painter.lines_received();
                }
                let (cols, rows) = terminal::size();
                for message in [ToServer::Login(login), ToServer::Resize { cols, rows }] {
                    let _ = link.to_server.send(message);
                }
                self.traffic.count(self.link.as_ref());
                self.traffic.restart();
                self.receiver = Receiver::new();
                self.link = Some((number, link));
                self.sent = true;
                self.down = None;
                self.log.restart();
                self.send_input();
            }
            Event::Refused => self.sent = false,
            Event::Ready => {
                self.traffic.connections += 1;
                self.connected_at = Some(Instant::now());
                self.status = None;
                self.log.ready();
                self.send_input();
            }
            Event::Notice(text) => self.notice = Some((text, Instant::now())),
            Event::Down(number, restarts) if current == Some(number) => {
                self.restarts = restarts;
                self.traffic.count(self.link.as_ref());
                self.link = None;
                self.down = Some(Instant::now());
            }
            Event::Update(number, update) if current == Some(number) => match self.count_update(&update).receive(&update) {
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
            Event::Lines(number, batch, size) if current == Some(number) => {
                self.traffic.history += size;
                self.painter.add_lines(&batch);
                if let Some((_, link)) = &self.link {
                    let _ = link.to_server.send(ToServer::HaveLines(self.painter.lines_received()));
                }
            }
            Event::Message(number, message) if current == Some(number) => match message {
                ToClient::Title(title) => self.painter.title(&title),
                ToClient::Bell => self.painter.bell(),
                ToClient::Printed(count) => self.traffic.printed = Some(count),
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
            Event::Down(..) | Event::Update(..) | Event::Lines(..) | Event::Message(..) => {}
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
            (None, Some(since)) if since.elapsed() > TELL_AFTER => {
                let what = if self.restarts { format!("yond on {} restarts, gone", self.name) } else { format!("no connection to {}", self.name) };
                format!("{what} for {} s{} (Enter ~ . leaves)", since.elapsed().as_secs(), keys(self.log.bytes.len()))
            }
            (None, _) if waiting > TELL_AFTER => {
                format!("no answer from {} for {} s{} (Enter ~ . leaves)", self.name, waiting.as_secs(), keys(self.log.bytes.len()))
            }
            _ => match &self.notice {
                Some((text, since)) if since.elapsed() < NOTICE => text.clone(),
                _ => return None,
            },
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
        self.painter.paint(&self.screen, &yon_screen::View::exact(&self.screen), None);
        self.painter.leave(&self.screen);
        self.flush();
    }

    fn count_update(&mut self, update: &[u8]) -> &mut Receiver {
        self.traffic.screens += 1;
        self.traffic.screen += update.len() as u64;
        &mut self.receiver
    }

    fn stats(&self) -> Stats {
        let counters = self.predictor.counters();
        let mut delays: Vec<Duration> = self.predictor.delays().collect();
        delays.sort_unstable();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let delay = |part: usize| delays.get(delays.len() * part / 100).map_or(0.0, |d| ms(*d));
        let traffic = &self.traffic;
        Stats {
            host: self.name.clone(),
            address: self.link.as_ref().map_or(String::new(), |(_, link)| link.connection.remote_address().to_string()),
            seconds: self.started.elapsed().as_secs(),
            first_screen_ms: self.first_screen.map_or(0.0, ms),
            connections: traffic.connections,
            connected_seconds: self.connected_at.filter(|_| self.link.is_some()).map_or(0, |at| at.elapsed().as_secs()),
            sent: traffic.sent.total,
            received: traffic.received.total,
            sent_per_second: traffic.sent.rate,
            received_per_second: traffic.received.rate,
            sent_history: traffic.minute.iter().map(|(sent, _)| *sent).collect(),
            received_history: traffic.minute.iter().map(|(_, received)| *received).collect(),
            typed: traffic.typed,
            screens: traffic.screens,
            screen_bytes: traffic.screen,
            history_bytes: traffic.history,
            printed: traffic.printed,
            tunnels_sent: self.tunnels.passed.sent.load(Ordering::Relaxed),
            tunnels_received: self.tunnels.passed.received.load(Ordering::Relaxed),
            packets: traffic.packets.total,
            lost_packets: traffic.lost.total,
            packets_received: traffic.packets_received.total,
            round_trip_ms: ms(traffic.round_trip),
            round_trip_min_ms: ms(traffic.fastest.unwrap_or_default()),
            round_trip_max_ms: ms(traffic.slowest),
            key_ms: delay(50),
            key_p95_ms: delay(95),
            waiting_ms: self.waiting().as_millis() as u64,
            guessed: counters.guessed - self.early_guesses.guessed,
            guessed_wrong: counters.wrong - self.early_guesses.wrong,
            connected: self.link.is_some(),
        }
    }

    fn print_summary(&self) {
        let s = self.stats();
        eprintln!(
            "yon: {} s, first screen after {:.2} s, {} sent, {} received, {} of {} packets lost, keys shown after {:.0} ms, {} of {} guesses wrong",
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
    yon_wire::message::encode(&screen)[4..].to_vec()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_padded() {
        assert_eq!(["", "f", "fo", "foo", "foob"].map(|t| base64(t.as_bytes())), ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }
}
