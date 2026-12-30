//! A command without a terminal: plain bytes in and out, all of them, in order.

use crate::pty::{Account, hang_up, start_plain};
use crate::{ABANDONED_AFTER_EXIT, Command, Link, exit_code};
use fsrsh_wire::message::{MAX_OUTPUT, MAX_WAITING_INPUT, MAX_WAITING_OUTPUT, Positions, ToClient, ToServer};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin};
use tokio::sync::mpsc;

/// One kind of output that the client may still have to get.
struct Flow<R> {
    /// `None` once the program and all it started have closed it.
    source: Option<R>,
    /// Position of the first byte kept. The client has everything before it.
    start: u64,
    kept: VecDeque<u8>,
    /// Position up to which the current connection got it.
    sent: u64,
}

impl<R: AsyncRead + Unpin> Flow<R> {
    fn new(source: Option<R>) -> Self {
        Self { source, start: 0, kept: VecDeque::new(), sent: 0 }
    }
    fn end(&self) -> u64 {
        self.start + self.kept.len() as u64
    }
    fn may_read(&self) -> bool {
        self.source.is_some() && self.kept.len() < MAX_WAITING_OUTPUT
    }
    /// Reads more, or finds the end.
    async fn read(&mut self, buffer: &mut [u8]) -> usize {
        match &mut self.source {
            Some(source) => source.read(buffer).await.unwrap_or(0),
            None => std::future::pending().await,
        }
    }
    fn add(&mut self, bytes: &[u8]) {
        self.kept.extend(bytes);
        if bytes.is_empty() {
            self.source = None;
        }
    }
    fn confirm(&mut self, position: u64) {
        let count = position.saturating_sub(self.start).min(self.kept.len() as u64);
        self.kept.drain(..count as usize);
        self.start += count;
        self.sent = self.sent.max(self.start);
    }
    /// The next piece to send.
    fn next(&mut self) -> Option<(u64, Vec<u8>)> {
        let at = self.sent;
        let bytes: Vec<u8> = self.kept.range((at - self.start) as usize..).take(MAX_OUTPUT).copied().collect();
        self.sent += bytes.len() as u64;
        (!bytes.is_empty()).then_some((at, bytes))
    }
    fn is_done(&self) -> bool {
        self.source.is_none() && self.sent == self.end()
    }
}

#[derive(Default)]
struct Input {
    waiting: VecDeque<u8>,
    received: u64,
    /// Where the input ends, once known.
    end: Option<u64>,
}

/// A command and what it reads and writes.
pub(crate) struct Job {
    child: Child,
    stdin: Option<ChildStdin>,
    input: Input,
    out: Flow<tokio::process::ChildStdout>,
    err: Flow<tokio::process::ChildStderr>,
    client: Option<Link>,
    /// Input that the client was told has been taken.
    input_told: u64,
    alone: Instant,
    ended: Option<i32>,
    exit_told: bool,
    abandoned: Duration,
}

enum Woken {
    Command(Option<Command>),
    Out(usize),
    Err(usize),
    Given(Option<usize>),
    Room,
    Ended(i32),
    Time,
}

impl Job {
    pub fn start(account: &Account, command: Option<&str>, abandoned: Duration) -> std::io::Result<Self> {
        let mut child = start_plain(account, command)?;
        Ok(Self {
            stdin: child.stdin.take(),
            input: Input::default(),
            out: Flow::new(child.stdout.take()),
            err: Flow::new(child.stderr.take()),
            child,
            client: None,
            input_told: 0,
            alone: Instant::now(),
            ended: None,
            exit_told: false,
            abandoned,
        })
    }

    pub async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let leader = self.child.id();
        self.serve(&mut commands).await;
        if self.ended.is_none() {
            hang_up(leader);
        }
    }

    async fn serve(&mut self, commands: &mut mpsc::Receiver<Command>) {
        let (mut out_buffer, mut err_buffer) = (vec![0; 1 << 16], vec![0; 1 << 16]);
        loop {
            let is_full = self.serve_client();
            let limit = if self.exit_told { ABANDONED_AFTER_EXIT } else { self.abandoned };
            let is_alone = self.client.is_none();
            // Endless output must not keep commands from arriving.
            tokio::task::yield_now().await;
            let offer = self.input.waiting.as_slices().0;
            let (may_read_out, may_read_err) = (self.out.may_read(), self.err.may_read());
            let woken = tokio::select! {
                biased;
                command = commands.recv() => Woken::Command(command),
                given = give(&mut self.stdin, offer), if !offer.is_empty() => Woken::Given(given),
                () = room(self.client.as_ref()), if is_full => Woken::Room,
                read = self.out.read(&mut out_buffer), if may_read_out => Woken::Out(read),
                read = self.err.read(&mut err_buffer), if may_read_err => Woken::Err(read),
                status = self.child.wait(), if self.ended.is_none() => Woken::Ended(status.map_or(255, exit_code)),
                () = tokio::time::sleep_until((self.alone + limit).into()), if is_alone => Woken::Time,
            };
            match woken {
                Woken::Command(None) | Woken::Time => return,
                Woken::Command(Some(command)) => {
                    if !self.handle(command) {
                        return;
                    }
                }
                Woken::Given(Some(count)) => drop(self.input.waiting.drain(..count)),
                Woken::Given(None) => {
                    // It reads no more. What is left disappears, as in a pipe.
                    self.stdin = None;
                    self.input.waiting.clear();
                }
                Woken::Out(read) => self.out.add(&out_buffer[..read]),
                Woken::Err(read) => self.err.add(&err_buffer[..read]),
                Woken::Ended(code) => self.ended = Some(code),
                Woken::Room => {}
            }
        }
    }

    /// Handles a command. False if the job should end.
    fn handle(&mut self, command: Command) -> bool {
        let is_current = |number: u64, client: &Option<Link>| client.as_ref().is_some_and(|c| c.number == number);
        match command {
            Command::Attach(link) => {
                self.confirm(link.output);
                (self.out.sent, self.err.sent, self.input_told) = (self.out.start, self.err.start, 0);
                self.client = Some(link);
            }
            Command::Detach(number) if is_current(number, &self.client) => self.leave_client(),
            Command::Message(number, message) if is_current(number, &self.client) => match message {
                ToServer::Input { at, bytes } => {
                    let Some(known) = self.input.received.checked_sub(at) else {
                        self.leave_client();
                        return true;
                    };
                    let new = bytes.get(usize::try_from(known).unwrap_or(usize::MAX)..).unwrap_or_default();
                    self.input.received += new.len() as u64;
                    if self.stdin.is_some() {
                        self.input.waiting.extend(new);
                    }
                    if self.input.waiting.len() > MAX_WAITING_INPUT {
                        self.leave_client();
                    }
                }
                ToServer::InputEnd(at) => self.input.end = Some(at),
                ToServer::HaveOutput(positions) => self.confirm(positions),
                ToServer::Close => return false,
                ToServer::Login(_) | ToServer::Resize { .. } | ToServer::HaveLines(_) => {}
            },
            Command::Detach(_) | Command::Message(..) | Command::Confirm(..) => {}
        }
        true
    }

    fn confirm(&mut self, output: Positions) {
        self.out.confirm(output.out);
        self.err.confirm(output.err);
    }

    fn leave_client(&mut self) {
        (self.client, self.alone) = (None, Instant::now());
    }

    /// Sends what there is. True if there is more than fits.
    fn serve_client(&mut self) -> bool {
        if self.input.end == Some(self.input.received) && self.input.waiting.is_empty() {
            self.stdin = None;
        }
        let taken = self.input.received - self.input.waiting.len() as u64;
        let Some(link) = &self.client else { return false };
        loop {
            let Ok(place) = link.messages.try_reserve() else { return !link.messages.is_closed() };
            if self.input_told != taken {
                self.input_told = taken;
                place.send(ToClient::HaveInput(taken));
            } else if let Some((at, bytes)) = self.err.next() {
                place.send(ToClient::Output { err: true, at, bytes });
            } else if let Some((at, bytes)) = self.out.next() {
                place.send(ToClient::Output { err: false, at, bytes });
            } else if let Some(code) = self.ended.filter(|_| !self.exit_told && self.out.is_done() && self.err.is_done()) {
                self.exit_told = true;
                place.send(ToClient::Exit(code));
            } else {
                return false;
            }
        }
    }
}

/// Gives the command input. `None` if it does not want any.
async fn give(stdin: &mut Option<ChildStdin>, bytes: &[u8]) -> Option<usize> {
    stdin.as_mut()?.write(bytes).await.ok()
}

/// Waits until the client's channel has room.
async fn room(link: Option<&Link>) {
    match link {
        Some(link) => drop(link.messages.reserve().await),
        None => std::future::pending().await,
    }
}
