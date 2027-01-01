//! A server and a client joined by a bad link, for tests.
#![allow(dead_code, missing_docs)]

use std::sync::Arc;
use std::time::{Duration, Instant};
use yon_screen::{Batch, Painter, Predictor, Program, Receiver, Screen, Sender, Terminal, View};

pub const ROUND_TRIP: Duration = Duration::from_millis(100);

const STEP: Duration = Duration::from_millis(10);

/// Repeatable random numbers.
pub struct Random(pub u64);
impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n.max(1)
    }
    pub fn percent(&mut self, chance: usize) -> bool {
        self.below(100) < chance
    }
    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

enum Packet {
    Update(Vec<u8>),
    Confirm(u64),
    Lines(Batch),
    HaveLines(u64),
}

/// Everything from the program to the user's own terminal.
pub struct Session {
    pub server: Terminal,
    sender: Sender,
    receiver: Receiver,
    pub received: Arc<Screen>,
    pub predictor: Predictor,
    painter: Painter,
    /// The user's terminal, played by another emulator.
    pub local: Terminal,
    /// Its scrollback.
    pub local_lines: Vec<String>,
    /// Scrollback the server sent.
    pub sent_lines: Vec<String>,
    packets: Vec<(Instant, Packet)>,
    lines_sent: u64,
    pub now: Instant,
    pub random: Random,
    /// Percentage of packets lost, and of packets delayed further.
    pub loss: usize,
    pub program: Program,
    pub updates: usize,
    pub payload: usize,
    pub rtt: Duration,
}

impl Session {
    /// The user's terminal already shows `before` lines.
    pub fn new(cols: u16, rows: u16, before: u16, loss: usize, seed: u64) -> Self {
        let mut local = Terminal::new(cols, rows, 0);
        for i in 0..before {
            local.write(format!("mine {i}\r\n").as_bytes());
        }
        let program = Program { seen: 0, echo: true, keys: false, shell: true };
        let cursor = local.screen(program).meta.cy;
        Self {
            server: Terminal::new(cols, rows, cursor),
            sender: Sender::new(),
            receiver: Receiver::new(),
            received: Arc::new(Screen::blank(cols, rows)),
            predictor: Predictor::new(true),
            painter: Painter::new(cols, rows),
            local,
            local_lines: Vec::new(),
            sent_lines: Vec::new(),
            packets: Vec::new(),
            lines_sent: 0,
            now: Instant::now(),
            random: Random(seed | 1),
            loss,
            program,
            updates: 0,
            payload: 0,
            rtt: ROUND_TRIP,
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.server.resize(cols, rows);
        self.local.resize(cols, rows);
        self.painter.resize(cols, rows);
    }

    fn send(&mut self, packet: Packet, reliable: bool) {
        if !reliable && self.random.percent(self.loss) {
            return;
        }
        let late = if !reliable && self.random.percent(self.loss) { STEP * self.random.below(20) as u32 } else { Duration::ZERO };
        self.packets.push((self.now + self.rtt / 2 + late, packet));
    }

    /// Lets a little time pass.
    pub fn step(&mut self) {
        self.now += STEP;
        let screen = self.server.screen(self.program);
        if let Some(update) = self.sender.next(&screen, self.rtt, self.now) {
            self.updates += 1;
            self.payload += update.len();
            self.send(Packet::Update(update), false);
        }
        if let Some(batch) = self.server.history().from(self.lines_sent.max(screen.meta.kept), 100) {
            self.lines_sent = batch.first + batch.lines.len() as u64;
            self.sent_lines.extend(batch.lines.iter().map(|l| show(&l.to_row(1000))));
            self.send(Packet::Lines(batch), true);
        }
        let now = self.now;
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.packets).into_iter().partition(|(at, _)| *at <= now);
        self.packets = wait;
        for (_, packet) in due {
            match packet {
                Packet::Update(bytes) => {
                    if let Some(new) = self.receiver.receive(&bytes).expect("our own update") {
                        self.predictor.confirmed(&self.received, &new);
                        self.received = new;
                    }
                    self.send(Packet::Confirm(self.receiver.confirmation()), false);
                }
                Packet::Confirm(id) => self.sender.confirm(id, now),
                Packet::Lines(batch) => {
                    self.painter.add_lines(&batch);
                    self.send(Packet::HaveLines(self.painter.lines_received()), true);
                }
                Packet::HaveLines(n) => self.server.history().confirm(n),
            }
        }
        self.show();
    }

    /// Draws the newest screen with predictions.
    pub fn show(&mut self) -> View {
        let view = self.predictor.view(&self.received, self.now);
        self.painter.paint(&self.received, &view, None);
        if let Some(out) = self.painter.take_output() {
            self.local.write(out.as_bytes());
        }
        if let Some(batch) = self.local.history().from(self.local_lines.len() as u64, usize::MAX) {
            assert_eq!(batch.skipped, 0);
            self.local_lines.extend(batch.lines.iter().map(|l| show(&l.to_row(1000))));
        }
        self.local.history().confirm(self.local_lines.len() as u64);
        view
    }

    pub fn settle(&mut self) {
        for _ in 0..3000 {
            self.step();
            let screen = self.server.screen(self.program);
            if self.sender.is_settled(&screen) && *self.received == *screen && self.packets.is_empty() {
                return;
            }
        }
        panic!("never settled");
    }

    /// The user must see exactly the server's screen.
    pub fn assert_same(&mut self, what: &str) {
        let server = self.server.screen(self.program);
        assert_eq!(*self.received, *server, "{what}: client has another screen");
        let local = self.local.screen(self.program);
        let users = if server.meta.alt { 0 } else { server.meta.kept.saturating_sub(server.meta.scrolled) as usize };
        for y in users..server.rows.len() {
            assert_eq!(show(&local.rows[y]), show(&server.rows[y]), "{what}: row {y} differs");
            assert_eq!(local.rows[y], server.rows[y], "{what}: looks of row {y} differ");
        }
        assert_eq!((local.meta.cy, local.meta.cx), (server.meta.cy, server.meta.cx), "{what}: cursor");
        assert_eq!((local.meta.alt, local.meta.modes), (server.meta.alt, server.meta.modes), "{what}: modes");
    }
}

pub fn show(row: &[yon_screen::Cell]) -> String {
    row.iter().map(|c| c.c).collect::<String>().trim_end().to_owned()
}
