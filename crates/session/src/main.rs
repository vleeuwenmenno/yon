//! Runs one session, as the user who logged in. It keeps going when the network process stops,
//! and waits for the client to come back through another one.
//!
//! `yond-login` starts it. On Linux it gets a socket to listen on as standard input, which only
//! root can reach. On Windows it gets a secret that whoever connects has to know.

mod tunnel;
#[cfg(unix)]
#[path = "unix.rs"]
mod way_in;
#[cfg(windows)]
#[path = "windows.rs"]
mod way_in;

use std::io::{Error, Result};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{Semaphore, mpsc};
use yon_local::{FromSession, LINES_AHEAD, MAX_FRAME, MESSAGES_AHEAD, ToSession};
use yon_session::{Command, Link};
use yon_wire::message::{self, ToClient};

/// After the session is over, the last words have this long to leave.
const LAST_WORDS: Duration = Duration::from_secs(5);

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(way_in::run())
}

/// Passes messages between one client and the session, until either lets go. The first one is
/// `attach`. `meanwhile` never ends.
async fn serve(
    number: u64,
    attach: ToSession,
    (receive, send): (impl AsyncRead + Unpin, impl AsyncWrite + Unpin),
    session: mpsc::Sender<Command>,
    meanwhile: impl Future<Output = std::convert::Infallible>,
) {
    let ToSession::Attach { lines, output, round_trip } = attach else { return };
    let mut receive = BufReader::new(receive);
    let (messages, messages_out) = mpsc::channel(1);
    let (updates, updates_out) = mpsc::channel(64);
    let (scrollback, scrollback_out) = mpsc::channel(1);
    let link = Link { number, lines, output, round_trip: Duration::from_micros(round_trip), messages, updates, scrollback };
    if session.send(Command::Attach(link)).await.is_err() {
        return;
    }
    let room = [Arc::new(Semaphore::new(MESSAGES_AHEAD)), Arc::new(Semaphore::new(LINES_AHEAD))];
    let _: Result<()> = tokio::select! {
        end = listen(number, &mut receive, &session, &room) => end,
        // If the other side is gone, its last message may still be waiting to be read.
        Ok(()) = speak(send, messages_out, updates_out, scrollback_out, &room) => Ok(()),
        never = meanwhile => match never {},
    };
    let _ = session.send(Command::Detach(number)).await;
}

async fn listen(number: u64, receive: &mut (impl AsyncRead + Unpin), session: &mpsc::Sender<Command>, room: &[Arc<Semaphore>; 2]) -> Result<()> {
    loop {
        let command = match message::receive(receive, MAX_FRAME).await? {
            ToSession::Message(message) => Command::Message(number, message),
            ToSession::Confirm { screen, round_trip } => Command::Confirm(number, screen, Duration::from_micros(round_trip)),
            ToSession::MessageSent => {
                room[0].add_permits(1);
                continue;
            }
            ToSession::LinesSent => {
                room[1].add_permits(1);
                continue;
            }
            ToSession::Attach { .. } => return Err(Error::other("attached twice")),
        };
        if session.send(command).await.is_err() {
            return Ok(());
        }
    }
}

/// Sends until the session drops the client. Messages and scrollback wait for room, and never
/// keep the screen waiting.
async fn speak(
    mut send: impl AsyncWrite + Unpin,
    mut messages: mpsc::Receiver<ToClient>,
    mut updates: mpsc::Receiver<Vec<u8>>,
    mut scrollback: mpsc::Receiver<Vec<u8>>,
    room: &[Arc<Semaphore>; 2],
) -> Result<()> {
    loop {
        let frame = tokio::select! {
            biased;
            Some(update) = updates.recv() => FromSession::Update(update),
            Some(message) = with_room(&mut messages, &room[0]) => FromSession::Message(message),
            Some(lines) = with_room(&mut scrollback, &room[1]) => FromSession::Lines(lines),
            else => return Ok(()),
        };
        message::send(&mut send, &frame).await?;
    }
}

async fn with_room<T>(queue: &mut mpsc::Receiver<T>, room: &Semaphore) -> Option<T> {
    // Never closed, so it can only succeed.
    let permit = room.acquire().await.ok()?;
    let next = queue.recv().await?;
    permit.forget();
    Some(next)
}
