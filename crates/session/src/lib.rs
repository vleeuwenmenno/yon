//! One session on the server: it owns the program, its screen and its scrollback, and outlives
//! any single connection.
//!
//! It talks to the process that holds the connection through channels, and knows nothing about
//! the network.

mod job;
#[cfg(windows)]
#[path = "console.rs"]
mod pty;
#[cfg(unix)]
mod pty;

pub use pty::Account;

use job::Job;
use pty::{Child, Pty};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use yon_screen::{Event, Program, Screen, Sender, Terminal};
use yon_wire::message::{MAX_WAITING_INPUT, Positions, Size, Start, ToClient, ToServer};

/// If the last screen does not get through in this time, tell the exit status anyway.
const LAST_SCREEN: Duration = Duration::from_secs(10);
/// A program that shows what is typed does so within this time.
const ECHO: Duration = Duration::from_millis(50);
/// Text typed while connecting waits this long for a shell that reads keys. Given earlier, the
/// text would be shown twice: by the kernel, and again by the shell.
const PROMPT: Duration = Duration::from_millis(1500);
/// After Enter, the line break comes first and the prompt a moment later. Wait this long after
/// the last output to show them together.
const AFTER_ENTER: Duration = Duration::from_millis(5);
/// Programs left behind may keep the terminal open. Output this long after the shell ended is the
/// last.
const LAST_OUTPUT: Duration = Duration::from_millis(50);
/// Output of one moment often comes in several pieces.
const PIECES: Duration = Duration::from_millis(2);
/// A program that keeps drawing, such as a progress bar, gets this many updates at once, and then
/// one per round trip, within these limits. Nobody can follow more, and each costs a packet each
/// way. It does not hold up answers to what was typed.
const BURST: f64 = 3.0;
const FASTEST: Duration = Duration::from_millis(33);
const SLOWEST: Duration = Duration::from_millis(100);
const TYPED: Duration = Duration::from_millis(300);
/// How often to look whether echo or the foreground program changed: just after something
/// happened, and otherwise.
const LOOK_BUSY: Duration = Duration::from_millis(10);
const LOOK_IDLE: Duration = Duration::from_millis(500);
const BUSY: Duration = Duration::from_millis(100);
/// When to try again if a channel to the client is full.
const FULL: Duration = Duration::from_millis(20);
/// Scrollback sent at once, and sent without being confirmed.
const LINES_AT_ONCE: usize = 100;
const LINES_AHEAD: u64 = 400;

/// What a session is told.
pub enum Command {
    /// A client arrived, and replaces any earlier one.
    Attach(Link),
    /// The client's connection is gone.
    Detach(u64),
    /// A message from the client.
    Message(u64, ToServer),
    /// The client has this screen, and the connection has this round-trip time.
    Confirm(u64, u64, Duration),
}

/// The way to a client. The session drops it when it is done with the client.
pub struct Link {
    /// Tells this client from earlier ones.
    pub number: u64,
    /// First line of scrollback the client does not have.
    pub lines: u64,
    /// The output of a command that the client has.
    pub output: Positions,
    /// The connection's round-trip time.
    pub round_trip: Duration,
    /// Messages, delivered in order.
    pub messages: mpsc::Sender<ToClient>,
    /// Screen updates. They may get lost.
    pub updates: mpsc::Sender<Vec<u8>>,
    /// Scrollback, delivered in order.
    pub scrollback: mpsc::Sender<Vec<u8>>,
}

/// Limits how often the screen is sent.
struct Pace {
    /// Updates that may go at once.
    left: f64,
    at: Instant,
}
impl Pace {
    /// When the next update may go.
    fn next(&mut self, now: Instant, interval: Duration) -> Instant {
        self.left = (self.left + now.duration_since(self.at).as_secs_f64() / interval.as_secs_f64()).min(BURST);
        self.at = now;
        now + interval.mul_f64((1.0 - self.left).max(0.0))
    }
}

struct Client {
    link: Link,
    since: Instant,
    sender: Sender,
    pace: Pace,
    lines_sent: u64,
    lines_have: u64,
}

/// Only the newest of each matters, so a program cannot fill a queue with them.
#[derive(Default)]
struct News {
    title: Option<String>,
    clipboard: Option<String>,
    bell: bool,
}

/// Keystrokes on their way to the program.
#[derive(Default)]
struct Input {
    waiting: VecDeque<u8>,
    /// Bytes received from the client.
    received: u64,
    /// Bytes given to the program.
    given: u64,
    /// Bytes the program had when it last showed something.
    shown_after: u64,
    /// Bytes the program answered, or had time enough to answer.
    answered: u64,
    /// When the program was given what, until it answers.
    unanswered: VecDeque<(u64, Instant)>,
    /// The program reads keys, or has had time to start doing so.
    may_give: bool,
    /// When the program last got a key.
    last_given: Option<Instant>,
    /// When Enter was given, until the answer is shown.
    entered: Option<Instant>,
}

/// A program that was started for a client.
pub enum Session {
    /// In a terminal.
    Terminal(Box<InTerminal>),
    /// With plain input and output.
    Plain(Box<Plain>),
    /// No program, only tunnels.
    Tunnels(Duration),
}

/// See [`Session::Plain`].
pub struct Plain(Job);

impl Session {
    /// Starts what the client asked for: the account's login shell, or a command. `greeting` is
    /// shown first in a terminal. The session ends if nobody returns to it for as long as
    /// `abandoned`. Must be called inside a Tokio runtime.
    pub fn start(account: &Account, start: &Start, greeting: &str, abandoned: Duration) -> std::io::Result<Self> {
        if start.only_tunnels {
            return Ok(Self::Tunnels(abandoned));
        }
        let command = start.command.as_deref();
        Ok(match start.terminal {
            Some(size) => Self::Terminal(Box::new(InTerminal::start(account, size, command, greeting, abandoned)?)),
            None => Self::Plain(Box::new(Plain(Job::start(account, command, abandoned)?))),
        })
    }

    /// Runs until the program has ended and the client knows, or the client closes it, or nobody
    /// returns. What still runs then gets a hangup.
    pub async fn run(self, commands: mpsc::Receiver<Command>) {
        match self {
            Self::Terminal(session) => session.run(commands).await,
            Self::Plain(session) => session.0.run(commands).await,
            Self::Tunnels(abandoned) => wait(abandoned, commands).await,
        }
    }
}

/// Runs nothing, until the client closes the session or stays away.
async fn wait(abandoned: Duration, mut commands: mpsc::Receiver<Command>) {
    let (mut client, mut alone) = (None::<Link>, Instant::now());
    loop {
        let command = tokio::select! {
            command = commands.recv() => command,
            () = tokio::time::sleep_until((alone + abandoned).into()), if client.is_none() => None,
        };
        let is_current = |number| client.as_ref().is_some_and(|c| c.number == number);
        match command {
            None => return,
            Some(Command::Attach(link)) => client = Some(link),
            Some(Command::Detach(number)) if is_current(number) => (client, alone) = (None, Instant::now()),
            Some(Command::Message(number, ToServer::Close)) if is_current(number) => return,
            Some(_) => {}
        }
    }
}

/// A program and its screen.
pub struct InTerminal {
    pty: Pty,
    child: Child,
    terminal: Terminal,
    client: Option<Client>,
    /// Since when nobody is connected.
    alone: Instant,
    input: Input,
    started: Instant,
    echo: bool,
    keys: bool,
    shell: bool,
    screen: Arc<Screen>,
    /// `screen` differs from the last one sent, since this moment.
    changed: Option<Instant>,
    /// There is output that is not on `screen` yet.
    unseen: bool,
    resized: bool,
    last_output: Instant,
    last_event: Instant,
    title: Option<String>,
    news: News,
    /// Exit status of the shell, and when it ended.
    ended: Option<(i32, Instant)>,
    /// Nothing more will be shown.
    silent: bool,
    exit_told: bool,
    /// Bytes the program printed.
    printed: u64,
    abandoned: Duration,
}

enum Woken {
    Command(Option<Command>),
    Output(usize),
    Given(usize),
    Ended(i32),
    Time,
}

impl InTerminal {
    fn start(account: &Account, size: Size, command: Option<&str>, greeting: &str, abandoned: Duration) -> std::io::Result<Self> {
        let mut terminal = Terminal::new(size.cols, size.rows, size.cursor_row);
        #[cfg(windows)]
        terminal.write(pty::before_start(size.rows).as_bytes());
        terminal.write(greeting.replace('\n', "\r\n").as_bytes());
        let screen = terminal.screen(Program { seen: 0, echo: true, keys: false, shell: true });
        let (pty, child) = Pty::start(account, command, screen.meta.cols, screen.meta.rows)?;
        let now = Instant::now();
        Ok(Self {
            pty,
            child,
            terminal,
            client: None,
            alone: now,
            input: Input::default(),
            started: now,
            echo: true,
            keys: false,
            shell: true,
            screen,
            changed: None,
            unseen: false,
            resized: false,
            last_output: now,
            last_event: now,
            title: None,
            news: News::default(),
            ended: None,
            silent: false,
            exit_told: false,
            printed: 0,
            abandoned,
        })
    }

    /// Dropping the terminal at the end hangs up on the program.
    async fn run(mut self: Box<Self>, mut commands: mpsc::Receiver<Command>) {
        let mut buffer = vec![0; 1 << 16];
        while let Some(wake) = self.step(Instant::now()) {
            // Endless output would otherwise keep this task running, and keep keystrokes, Ctrl-C
            // among them, from ever arriving.
            tokio::task::yield_now().await;
            let offer = if self.input.may_give && !self.silent { self.input.waiting.as_slices().0 } else { &[] };
            let woken = tokio::select! {
                biased;
                command = commands.recv() => Woken::Command(command),
                given = self.pty.write(offer), if !offer.is_empty() => Woken::Given(given),
                read = self.pty.read(&mut buffer), if !self.silent => Woken::Output(read),
                status = self.child.wait(), if self.ended.is_none() => Woken::Ended(status.map_or(255, exit_code)),
                () = tokio::time::sleep_until(wake.into()) => Woken::Time,
            };
            let now = Instant::now();
            if !matches!(woken, Woken::Time) {
                self.last_event = now;
            }
            match woken {
                Woken::Command(None) => return,
                Woken::Command(Some(command)) => {
                    if !self.handle(command, now) {
                        return;
                    }
                }
                Woken::Output(0) => self.silent = true,
                Woken::Output(read) => {
                    self.printed += read as u64;
                    let events = self.terminal.write(&buffer[..read]);
                    self.handle_events(events);
                    self.input.shown_after = self.input.given;
                    (self.unseen, self.last_output) = (true, now);
                }
                Woken::Given(given) => self.input.given(given, now),
                Woken::Ended(code) => self.ended = Some((code, now)),
                Woken::Time => {}
            }
        }
    }

    /// Handles a command. False if the session should end.
    fn handle(&mut self, command: Command, now: Instant) -> bool {
        let current = self.client.as_mut();
        let current = |number: u64| current.filter(|c| c.link.number == number);
        match command {
            Command::Attach(link) => {
                let lines = link.lines.min(self.terminal.history().end());
                self.terminal.history().confirm(lines);
                self.client =
                    Some(Client { since: now, sender: Sender::new(), pace: Pace { left: BURST, at: now }, lines_sent: lines, lines_have: lines, link });
                self.news.title = self.title.clone();
                self.changed = Some(now);
                self.exit_told = false; // it may never have arrived
            }
            Command::Detach(number) => {
                if current(number).is_some() {
                    self.leave_client(now);
                }
            }
            Command::Confirm(number, screen, round_trip) => {
                if let Some(client) = current(number) {
                    client.link.round_trip = round_trip;
                    client.sender.confirm(screen, now);
                }
            }
            Command::Message(number, message) => {
                let Some(client) = current(number) else { return true };
                match message {
                    ToServer::Input { at, bytes } => {
                        if !self.input.receive(at, &bytes) {
                            self.leave_client(now);
                        }
                    }
                    ToServer::Resize { cols, rows } => {
                        self.terminal.resize(cols, rows);
                        self.resized = true;
                        let size = self.screen_now().meta;
                        self.pty.resize(size.cols, size.rows);
                    }
                    ToServer::HaveLines(number) => {
                        client.lines_have = client.lines_have.max(number.min(client.lines_sent));
                        self.terminal.history().confirm(client.lines_have);
                    }
                    ToServer::Close => return false,
                    ToServer::HowMuch => {
                        let _ = client.link.messages.try_send(ToClient::Printed(self.printed));
                    }
                    ToServer::Login(_) | ToServer::InputEnd(_) | ToServer::HaveOutput(_) => {}
                }
            }
        }
        true
    }

    fn leave_client(&mut self, now: Instant) {
        self.client = None;
        self.alone = now;
    }

    fn handle_events(&mut self, events: Vec<Event>) {
        for event in events {
            match event {
                Event::Reply(bytes) => self.pty.reply(&bytes),
                Event::Title(title) => {
                    self.title = Some(title.clone());
                    self.news.title = Some(title);
                }
                Event::Bell => self.news.bell = true,
                Event::Clipboard(text) => self.news.clipboard = Some(text),
            }
        }
    }

    fn screen_now(&mut self) -> Arc<Screen> {
        self.terminal.screen(Program { seen: self.input.answered, echo: self.echo, keys: self.keys, shell: self.shell })
    }

    /// Does everything there is to do at this moment. Returns when to look again if nothing
    /// happens before, or `None` if the session is over.
    fn step(&mut self, now: Instant) -> Option<Instant> {
        let is_busy = now.duration_since(self.last_event) < BUSY;
        let mut wake = Wake { now, at: now + if is_busy { LOOK_BUSY } else { LOOK_IDLE } };
        self.look_at_program(now, &mut wake);
        self.update_screen(now, &mut wake);
        if self.client.is_some() {
            self.serve_client(&mut wake);
            return Some(wake.at);
        }
        (now < self.alone + self.abandoned).then_some(wake.at)
    }

    fn look_at_program(&mut self, now: Instant, wake: &mut Wake) {
        if let Some((_, at)) = self.ended {
            self.silent |= wake.passed(at.max(self.last_output) + LAST_OUTPUT) || wake.passed(at + 20 * LAST_OUTPUT);
        }
        if !self.silent {
            (self.echo, self.keys) = self.pty.echo_and_keys();
            self.shell = self.pty.shell_in_front();
            self.input.may_give |= self.keys || !self.input.waiting.is_empty() && wake.passed(self.started + PROMPT);
        }
        if let Some(until) = self.terminal.drawing_until()
            && (self.silent || wake.passed(until))
        {
            let events = self.terminal.stop_waiting();
            self.handle_events(events);
            (self.unseen, self.last_output) = (true, now);
        }
    }

    /// Puts output on the screen, together with the keystrokes it answers.
    fn update_screen(&mut self, now: Instant, wake: &mut Wake) {
        let settled = self.silent || self.input.entered.is_none_or(|at| wake.passed((at + ECHO).min(self.last_output + AFTER_ENTER)));
        let refresh = self.unseen && settled && self.terminal.drawing_until().is_none();
        if refresh {
            self.input.answered = self.input.answered.max(self.input.shown_after);
            (self.unseen, self.input.entered) = (false, None);
        } else if self.unseen && !self.resized {
            return;
        }
        while let Some((given, _)) = self.input.unanswered.pop_front_if(|(given, at)| *given <= self.input.answered || wake.passed(*at + ECHO)) {
            self.input.answered = self.input.answered.max(given);
        }
        let screen = self.screen_now();
        self.resized = false;
        if *screen != *self.screen {
            self.changed.get_or_insert(now);
        }
        self.screen = screen;
    }

    fn serve_client(&mut self, wake: &mut Wake) {
        let Some(client) = &mut self.client else { return };
        let link = &client.link;

        // Whatever does not fit in the channel stays until there is room.
        if let Some(title) = self.news.title.take_if(|_| link.messages.capacity() > 0) {
            let _ = link.messages.try_send(ToClient::Title(title));
        }
        if let Some(text) = self.news.clipboard.take_if(|_| link.messages.capacity() > 0) {
            let _ = link.messages.try_send(ToClient::Clipboard(text));
        }
        if self.news.bell && link.messages.capacity() > 0 {
            self.news.bell = false;
            let _ = link.messages.try_send(ToClient::Bell);
        }
        if self.news.title.is_some() || self.news.clipboard.is_some() || self.news.bell {
            wake.after(FULL);
        }

        // Scrollback, only as fast as the client confirms it.
        let kept = self.screen.meta.kept;
        while client.lines_sent < client.lines_have.max(kept) + LINES_AHEAD {
            let Some(batch) = self.terminal.history().from(client.lines_sent.max(kept), LINES_AT_ONCE) else { break };
            let end = batch.first + batch.lines.len() as u64;
            if link.scrollback.try_send(batch.encode()).is_err() {
                wake.after(FULL);
                break;
            }
            client.lines_sent = end;
        }

        // The newest screen, once the output of this moment is complete.
        let is_waited_for = self.silent || self.input.last_given.is_some_and(|at| wake.now < at + TYPED);
        let next = client.pace.next(wake.now, link.round_trip.clamp(FASTEST, SLOWEST));
        let may_send = if is_waited_for { wake.now } else { next };
        let retry_at = client.sender.retry_at(link.round_trip);
        let is_due = retry_at.is_some_and(|at| wake.passed(at)) || self.changed.is_some_and(|at| wake.passed((at + PIECES).max(may_send)));
        if is_due && let Some(update) = client.sender.next(&self.screen, link.round_trip, wake.now) {
            // A full channel loses it, as the network might. A newer one will follow.
            let _ = link.updates.try_send(update);
            client.pace.left = (client.pace.left - 1.0).max(0.0);
            self.changed = None;
            if let Some(at) = client.sender.retry_at(link.round_trip) {
                wake.passed(at);
            }
        }

        if let Some((code, at)) = self.ended.filter(|_| self.silent && !self.exit_told) {
            let everything = client.sender.is_settled(&self.screen) && client.lines_have >= self.terminal.history().end();
            if everything || wake.passed(at.max(client.since) + LAST_SCREEN) {
                self.exit_told = link.messages.try_send(ToClient::Exit(code)).is_ok();
            }
        }
    }
}

impl Input {
    /// Takes what is new. False if the client breaks the rules.
    fn receive(&mut self, at: u64, bytes: &[u8]) -> bool {
        let Some(known) = self.received.checked_sub(at) else { return false };
        let new = bytes.get(usize::try_from(known).unwrap_or(usize::MAX)..).unwrap_or_default();
        self.waiting.extend(new);
        self.received += new.len() as u64;
        self.waiting.len() <= MAX_WAITING_INPUT
    }

    fn given(&mut self, count: usize, now: Instant) {
        if count == 0 {
            return;
        }
        if self.waiting.drain(..count).any(|b| b == b'\r') {
            self.entered = Some(now);
        }
        self.given += count as u64;
        self.last_given = Some(now);
        self.unanswered.push_back((self.given, now));
    }
}

/// Finds the earliest moment at which something is due.
struct Wake {
    now: Instant,
    at: Instant,
}
impl Wake {
    /// Whether that moment has come. If not, wakes up for it.
    fn passed(&mut self, moment: Instant) -> bool {
        if moment > self.now {
            self.at = self.at.min(moment);
        }
        moment <= self.now
    }
    fn after(&mut self, time: Duration) {
        self.at = self.at.min(self.now + time);
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    let killed = || 128 + std::os::unix::process::ExitStatusExt::signal(&status).unwrap_or(0);
    #[cfg(windows)]
    let killed = || 255;
    status.code().unwrap_or_else(killed)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use yon_screen::{Predictor, Receiver};

    /// A client without a network, and a bash whose prompt is `here> `.
    struct Typist {
        commands: mpsc::Sender<Command>,
        updates: mpsc::Receiver<Vec<u8>>,
        _others: (mpsc::Receiver<ToClient>, mpsc::Receiver<Vec<u8>>),
        receiver: Receiver,
        predictor: Predictor,
        screen: Arc<Screen>,
        sent: u64,
    }

    impl Typist {
        async fn start() -> Self {
            let environment = vec![("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into())];
            let account = Account { shell: "/bin/bash".into(), home: "/".into(), environment };
            // Not a login shell, which would read the settings of this machine.
            let start = Start {
                terminal: Some(Size { cols: 80, rows: 24, cursor_row: 0 }),
                command: Some("PS1='here> ' exec bash --norc --noprofile".into()),
                return_key: [0; 32],
                asked_before: None,
                forward_agent: false,
                only_tunnels: false,
                language: Vec::new(),
            };
            let session = Session::start(&account, &start, "", Duration::from_secs(60)).unwrap();
            let (commands, orders) = mpsc::channel(100);
            tokio::spawn(session.run(orders));
            let ((messages, a), (send_updates, updates), (scrollback, b)) = (mpsc::channel(100), mpsc::channel(100), mpsc::channel(100));
            let link = Link { number: 1, lines: 0, output: Positions::default(), round_trip: Duration::ZERO, messages, updates: send_updates, scrollback };
            assert!(commands.send(Command::Attach(link)).await.is_ok());
            let (receiver, predictor, screen) = (Receiver::new(), Predictor::new(true), Arc::new(Screen::blank(80, 24)));
            Self { commands, updates, _others: (a, b), receiver, predictor, screen, sent: 0 }
        }

        /// What the user sees on the cursor's row.
        fn row(&mut self) -> String {
            let view = self.predictor.view(&self.screen, Instant::now());
            view.rows[view.cy].iter().map(|cell| cell.c).collect::<String>().trim_end().to_owned()
        }

        /// Types, and returns the cursor's row as it is before the server knows.
        async fn types(&mut self, text: &str) -> String {
            self.predictor.typed(text.as_bytes(), Instant::now());
            let row = self.row();
            let input = ToServer::Input { at: self.sent, bytes: text.into() };
            self.sent += text.len() as u64;
            assert!(self.commands.send(Command::Message(1, input)).await.is_ok());
            row
        }

        /// Waits until the program has answered everything, reads keys, and the cursor's row is this.
        async fn sees(&mut self, row: &str) {
            let end = Instant::now() + Duration::from_secs(20);
            while !(self.screen.meta.seen == self.sent && self.screen.meta.modes.has(yon_screen::Modes::READS_KEYS) && self.row() == row) {
                let update = tokio::time::timeout_at(end.into(), self.updates.recv()).await;
                let update = update.unwrap_or_else(|_| panic!("`{row}` did not come; there is `{}`", self.row())).unwrap();
                if let Some(new) = self.receiver.receive(&update).unwrap() {
                    self.predictor.confirmed(&self.screen, &new);
                    self.screen = new;
                }
                let confirm = Command::Confirm(1, self.receiver.confirmation(), Duration::ZERO);
                assert!(self.commands.send(confirm).await.is_ok());
            }
        }
    }

    #[tokio::test]
    async fn typing_is_instant_except_where_a_program_hides_it() {
        let mut t = Typist::start().await;
        t.sees("here>").await;
        assert_eq!(t.types("e").await, "here>", "this could be a hidden question too");
        t.sees("here> e").await;
        assert_eq!(t.types("cho").await, "here> echo");
        t.sees("here> echo").await;
        t.types("\r").await;
        t.sees("here>").await;

        // Asked by another program, and by the shell itself.
        for (ask, shell) in [
            ("timeout --foreground 20 sh -c 'stty -icanon -echo; printf PIN:; head -c3 >/dev/null; stty sane; echo'", false),
            ("read -rsn3 -p PIN:; echo", true),
        ] {
            assert_eq!(t.types(ask).await, format!("here> {ask}").chars().take(79).collect::<String>().trim_end());
            t.types("\r").await;
            t.sees("PIN:").await;
            assert!(t.screen.meta.echo && t.screen.meta.shell == shell);
            assert_eq!(t.types("x").await, "PIN:");
            assert_eq!(t.types("q").await, "PIN:");
            t.sees("PIN:").await;
            assert_eq!(t.types("z").await, "PIN:");
            t.sees("here>").await;
            assert_eq!(t.types("true").await, "here> true", "the prompt is back");
            t.types("\r").await;
            t.sees("here>").await;
        }
    }
}
