//! Runs a single command: its input and output are ours, and nothing else is shown.

use crate::connect::say_goodbye;
use crate::connect::{Event, Link, Pulse, Wanted, clean, keep_connected};
use crate::forward::Forward;
use crate::log::Log;
use crate::outbound::{self, Outbox};
use crate::stats::{Kind, Offer, Stats, Traffic, summary};
use crate::style::{self, Ink, Pen};
use crate::system;
use crate::target::Target;
use crate::terminal::{self, Prompt};
use anyhow::{Context, Result, bail, ensure};
use std::io::{IsTerminal, Read, Write};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use yon_wire::message::{MAX_WAITING_INPUT, Open, Positions, ToClient, ToServer};

const TICK: Duration = Duration::from_millis(500);
/// Time after which the user is told what we are waiting for.
const TELL_AFTER: Duration = Duration::from_secs(3);
/// Input that is not confirmed, with nothing arriving at all: try another connection.
const STALLED_AFTER: Duration = Duration::from_secs(4);
/// Something turns while we connect, if that takes longer than this.
const TURN: Duration = Duration::from_millis(100);
const TURN_AFTER: Duration = Duration::from_millis(500);
const PIECE: usize = 32 << 10;

pub struct Options {
    /// Without one, the login shell reads our input.
    pub command: Option<String>,
    /// Pass on our input.
    pub input: bool,
    /// Run nothing: there are only tunnels.
    pub only_tunnels: bool,
    /// Print a summary at the end.
    pub summary: bool,
}

/// What came out of the program, in the order it arrived.
struct Piece {
    err: bool,
    bytes: Vec<u8>,
}

struct Job {
    link: Option<(u64, Link)>,
    log: Log,
    outbox: Outbox,
    input_ended: bool,
    /// Output that arrived, and that was written.
    got: Positions,
    written: Positions,
    out: mpsc::Sender<Piece>,
    exit: Option<i32>,
}

pub async fn run(target: Target, options: Options, forward: Forward) -> Result<i32> {
    let started = Instant::now();
    let (send, mut events) = mpsc::channel(256);
    let (stall, stalled) = watch::channel(0);
    let name = target.name.clone();
    let numbers = forward.numbers.clone();
    let pen = Pen::err();
    let mut tunnels = options.only_tunnels.then(|| forward.describe(pen));
    let wanted = Wanted { terminal: false, command: options.command, only_tunnels: options.only_tunnels, forward };
    let connector = tokio::spawn(keep_connected(target, wanted, send, stalled));
    let mut input = if options.input { None } else { Some(mpsc::channel(1).1) };
    // The user may still have to answer questions on the same terminal.
    let is_typed = std::io::stdin().is_terminal();
    let (out, mut written) = write_output();
    let mut job = Job {
        link: None,
        log: Log::default(),
        outbox: Outbox::default(),
        input_ended: false,
        got: Positions::default(),
        written: Positions::default(),
        out,
        exit: None,
    };
    let mut interrupted = system::interrupted()?;
    let mut terminated = system::terminated()?;
    let mut hung_up = system::hung_up()?;
    let mut tick = tokio::time::interval(TICK);
    let mut turn = tokio::time::interval(TURN);
    let mut spinner = Spinner { may_turn: std::io::stderr().is_terminal(), is_shown: false, started };
    let mut traffic = Traffic::new(numbers.clone());
    let kind = if options.only_tunnels { Kind::Tunnels } else { Kind::Command };
    let offer = Offer::start();
    let mut connected_at = None;
    let mut waiting = Some((format!("connecting to {name}"), Instant::now()));
    let (mut last_stall, mut pulse) = (Instant::now(), Pulse::new());

    let end = loop {
        let full = job.send();
        if let Some(code) = job.exit.filter(|_| job.written == job.got) {
            break Ok(code);
        }
        let may_read = !job.input_ended && job.log.bytes.len() + PIECE <= MAX_WAITING_INPUT;
        tokio::select! {
            // Every event can produce at most one piece. The writer wakes us
            // after each write, even when the pipe is slower than the network.
            event = events.recv(), if job.out.capacity() > 0 => match event {
                Some(Event::Status(status)) => waiting = Some((status, Instant::now())),
                Some(Event::Ready) => {
                    waiting = None;
                    traffic.connections += 1;
                    connected_at = Some(Instant::now());
                    spinner.stop();
                    if let Some(tunnels) = tunnels.take() {
                        // Enable the Android browser shortcut only after login and binding succeeded.
                        #[cfg(target_os = "android")]
                        eprint!("\x1b]0;yon-tunnel-ready\x07");
                        remark(&format!("{} {}\n{tunnels}", pen.paint(Ink::Title, "TUNNELS"), pen.paint(Ink::Strong, &name)));
                    }
                    job.log.ready();
                    input.get_or_insert_with(read_input);
                }
                Some(Event::Ask { question, hidden, answer }) => {
                    spinner.stop();
                    let mut prompt = match Prompt::start(&question, hidden) {
                        Ok(prompt) => prompt,
                        Err(e) => break Err(e.context(format!("cannot ask you this without a terminal; run yon {name} by hand once"))),
                    };
                    tokio::select! {
                        text = prompt.answer() => match text {
                            Ok(text) => drop(answer.send(text)),
                            Err(e) => break Err(e),
                        },
                        _ = interrupted.recv() => break Ok(130),
                        _ = terminated.recv() => break Ok(143),
                        _ = hung_up.recv() => break Ok(129),
                    }
                }
                Some(Event::Up { number, mut login, link }) => {
                    if let Open::Return { output, .. } = &mut login.open {
                        // Not `got`: the server would send more on top of what we still have to write.
                        *output = job.written;
                    }
                    if !is_typed {
                        input.get_or_insert_with(read_input);
                    }
                    job.outbox = Outbox { login: Some(login), ..Outbox::default() };
                    traffic.count(job.link.as_ref());
                    traffic.restart();
                    job.link = Some((number, link));
                    job.log.restart();
                }
                Some(Event::Notice(text)) => remark(&format!("{} {text}", pen.paint(Ink::Title, "yon"))),
                Some(Event::Down(number, restarts)) if job.is_current(number) => {
                    traffic.count(job.link.as_ref());
                    job.link = None;
                    let status = if restarts { format!("yond on {name} is restarting") } else { format!("no connection to {name}") };
                    waiting = Some((status, Instant::now()));
                }
                Some(Event::Message(number, message)) if job.is_current(number) => {
                    if let Err(e) = job.handle(message) {
                        break Err(e);
                    }
                }
                Some(Event::Failed(e)) => break Err(e),
                Some(_) => {}
                None => break Ok(255),
            },
            bytes = next(&mut input), if may_read => {
                match bytes {
                    Some(bytes) => job.log.bytes.extend(bytes),
                    None => job.input_ended = true,
                }
            }
            done = written.changed() => {
                if done.is_err() { break Ok(255); }
                job.written = *written.borrow_and_update();
                job.outbox.output = Some(job.written);
            }
            () = outbound::room(full) => {}
            _ = interrupted.recv() => break Ok(130),
            _ = terminated.recv() => break Ok(143),
            _ = hung_up.recv() => break Ok(129),
            _ = turn.tick(), if spinner.may_turn => {
                if let Some((status, since)) = &waiting {
                    spinner.show(status, *since, pen);
                }
            }
            _ = tick.tick() => {
                traffic.count(job.link.as_ref());
                if let Some(offer) = &offer {
                    offer.update(&Stats {
                        kind,
                        seconds: started.elapsed().as_secs(),
                        connected: job.link.is_some(),
                        connected_seconds: connected_at.filter(|_| job.link.is_some()).map_or(0, |at| at.elapsed().as_secs()),
                        input_bytes: job.log.end(),
                        output_bytes: job.got.out + job.got.err,
                        ..traffic.stats()
                    });
                }
                // Before the first answer nothing else is on this line.
                if !spinner.may_turn && waiting.as_ref().is_some_and(|(_, since)| since.elapsed() > TELL_AFTER) && std::io::stderr().is_terminal()
                    && let Some((status, _)) = waiting.take()
                {
                    eprintln!("{} {status}; still trying {}", pen.paint(Ink::Warning, "yon"), pen.paint(Ink::Quiet, "· Ctrl-C stops"));
                }
                // A command that does not read may leave input waiting; that is no reason to reconnect.
                let silence = pulse.silence(job.link.as_ref().map(|(_, l)| l), !job.log.bytes.is_empty() || numbers.waiting.load(Ordering::Relaxed) > 0);
                if job.link.is_some() && silence > STALLED_AFTER && last_stall.elapsed() > STALLED_AFTER {
                    last_stall = Instant::now();
                    stall.send_modify(|n| *n += 1);
                }
            }
        }
    };
    traffic.count(job.link.as_ref());
    spinner.stop();
    drop(offer);
    events.close(); // or a new connection would replace the one we close
    let rest = std::iter::from_fn(|| job.outbox.next(&mut job.log, job.input_ended));
    say_goodbye(connector, job.link.as_ref().map(|(_, l)| l), job.exit.is_some(), rest).await;
    if options.summary {
        eprintln!("{}", summary(&Stats { kind, seconds: started.elapsed().as_secs(), ..traffic.stats() }, pen));
    }
    end
}

impl Job {
    fn is_current(&self, number: u64) -> bool {
        self.link.as_ref().is_some_and(|(n, _)| *n == number)
    }

    /// Queues what the connection is owed. Returns its queue if that is full and more waits.
    fn send(&mut self) -> Option<mpsc::Sender<ToServer>> {
        let (_, link) = self.link.as_ref()?;
        self.outbox.send(&mut self.log, self.input_ended, &link.to_server)
    }

    fn handle(&mut self, message: ToClient) -> Result<()> {
        match message {
            ToClient::Output { err, at, bytes } => {
                let got = if err { &mut self.got.err } else { &mut self.got.out };
                let known = got.checked_sub(at).context("the server skipped output")?;
                let new = bytes.get(usize::try_from(known)?..).unwrap_or_default();
                *got += new.len() as u64;
                if !new.is_empty() {
                    self.out.try_send(Piece { err, bytes: new.to_vec() }).map_err(|_| anyhow::anyhow!("cannot write command output"))?;
                }
            }
            ToClient::HaveInput(position) => self.log.confirm(position),
            ToClient::Exit(code) => self.exit = Some(code),
            ToClient::Failed(why) => bail!(clean(&why)),
            message => ensure!(matches!(message, ToClient::Title(_) | ToClient::Bell | ToClient::Clipboard(_)), "the server does not make sense"),
        }
        Ok(())
    }
}

/// One line that shows that something happens, until the first answer.
struct Spinner {
    may_turn: bool,
    is_shown: bool,
    started: Instant,
}
impl Spinner {
    fn show(&mut self, status: &str, since: Instant, pen: Pen) {
        if self.started.elapsed() < TURN_AFTER {
            return;
        }
        let waited = if since.elapsed() > TELL_AFTER { format!(" for {} s · Ctrl-C stops", since.elapsed().as_secs()) } else { String::new() };
        let room = usize::from(terminal::size().0).saturating_sub(3);
        let text: String = format!("{status}{waited}").chars().take(room).collect();
        eprint!("\r\x1b[K{} {text}", pen.paint(Ink::Accent, style::spinner(self.started.elapsed().as_millis())));
        self.is_shown = true;
    }
    /// Removes the line for good.
    fn stop(&mut self) {
        if std::mem::take(&mut self.is_shown) {
            eprint!("\r\x1b[K");
        }
        self.may_turn = false;
    }
}

/// Tells a person. Scripts get only what the command says.
fn remark(text: &str) {
    if std::io::stderr().is_terminal() {
        eprintln!("{text}");
    }
}

/// More input, once we read it.
async fn next(input: &mut Option<mpsc::Receiver<Vec<u8>>>) -> Option<Vec<u8>> {
    match input {
        Some(input) => input.recv().await,
        None => std::future::pending().await,
    }
}

/// Reads our input on a thread of its own, because it can block for ever.
fn read_input() -> mpsc::Receiver<Vec<u8>> {
    let (send, receive) = mpsc::channel(2);
    std::thread::spawn(move || {
        let is_typed = std::io::stdin().is_terminal();
        let mut buffer = vec![0; PIECE];
        while let Ok(read) = std::io::stdin().read(&mut buffer) {
            if read == 0 || send.blocking_send(system::input(&buffer[..read], is_typed)).is_err() {
                return;
            }
        }
    });
    receive
}

/// Writes output on a thread of its own, because whoever reads it can be slow. Reports how much
/// was written, until writing fails.
fn write_output() -> (mpsc::Sender<Piece>, watch::Receiver<Positions>) {
    let (send, mut pieces) = mpsc::channel::<Piece>(64);
    let (report, written) = watch::channel(Positions::default());
    std::thread::spawn(move || {
        let (is_out_shown, is_err_shown) = (std::io::stdout().is_terminal(), std::io::stderr().is_terminal());
        let (mut held_out, mut held_err) = (Vec::new(), Vec::new());
        let mut positions = Positions::default();
        while let Some(Piece { err, bytes }) = pieces.blocking_recv() {
            let done = if err {
                system::write_out(&mut std::io::stderr(), is_err_shown, &mut held_err, &bytes)
            } else {
                let mut out = std::io::stdout().lock();
                system::write_out(&mut out, is_out_shown, &mut held_out, &bytes).and_then(|()| out.flush())
            };
            *(if err { &mut positions.err } else { &mut positions.out }) += bytes.len() as u64;
            if done.is_err() || report.send(positions).is_err() {
                return;
            }
        }
    });
    (send, written)
}
