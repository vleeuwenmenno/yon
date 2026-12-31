//! Runs one session, as the user who logged in. It keeps going when the network process stops,
//! and waits for the client to come back through another one.
//!
//! `yond-login` starts it, with a socket to listen on as standard input. Only root can reach
//! that socket.

mod tunnel;

use std::io::{Error, Result};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader, Interest};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use yon_local::{FromSession, LINES_AHEAD, MAX_FRAME, MESSAGES_AHEAD, Ports, Setup, ToSession, receive_file};
use yon_session::{Account, Command, Link, Session};
use yon_wire::message::{self, ToClient};

/// After the session is over, the last words have this long to leave.
const LAST_WORDS: Duration = Duration::from_secs(5);

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(run())
}

async fn run() -> Result<()> {
    let listener = std::os::unix::net::UnixListener::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    listener.set_nonblocking(true)?;
    let listener = UnixListener::from_std(listener)?;
    let (mut first, _) = listener.accept().await?;
    let mut setup: Setup = message::receive(&mut first, MAX_FRAME).await?;
    let agent = setup.start.forward_agent.then(|| tunnel::Agent::offer(&mut setup.environment)).and_then(Result::ok);
    let account = Account { shell: setup.shell, home: setup.home, environment: setup.environment };
    let session = match Session::start(&account, &setup.start, &setup.greeting, Duration::from_secs(setup.abandoned)) {
        Ok(session) => session,
        Err(e) => {
            let why = ToClient::Failed(format!("cannot start {}: {e}", account.shell.display()));
            message::send(&mut first, &FromSession::Message(why)).await?;
            first.shutdown().await?;
            // Closing with something unread would throw away what we just said.
            let _ = tokio::time::timeout(LAST_WORDS, tokio::io::copy(&mut first, &mut tokio::io::sink())).await;
            return Ok(());
        }
    };
    let (commands, inbox) = mpsc::channel(256);
    let mut clients = JoinSet::new();
    let ports = Arc::new(setup.ports);
    let (doors, door) = watch::channel(None);
    clients.spawn(serve(1, first, commands.clone(), ports.clone(), doors.clone()));
    let accept = async {
        for number in 2.. {
            let Ok((next, _)) = listener.accept().await else { return };
            clients.spawn(serve(number, next, commands.clone(), ports.clone(), doors.clone()));
            while clients.try_join_next().is_some() {}
        }
    };
    tokio::select! {
        () = session.run(inbox) => {}
        () = accept => {}
        () = tunnel::lend(agent.as_ref(), door) => {}
    }
    drop(commands);
    let _ = tokio::time::timeout(LAST_WORDS, async { while clients.join_next().await.is_some() {} }).await;
    Ok(())
}

/// Passes messages between one client and the session, until either lets go.
async fn serve(number: u64, mut socket: UnixStream, session: mpsc::Sender<Command>, ports: Arc<Ports>, doors: watch::Sender<tunnel::Door>) {
    let Ok(ToSession::Attach { lines, output, round_trip }) = message::receive(&mut socket, MAX_FRAME).await else { return };
    // Nothing has read ahead, so the next byte still has the file with it.
    let Ok(door) = socket.async_io(Interest::READABLE, || receive_file(&socket)).await else { return };
    let Ok(door) = tunnel::socket(door).map(Arc::new) else { return };
    let (receive, send) = socket.into_split();
    let mut receive = BufReader::new(receive);
    let (messages, messages_out) = mpsc::channel(1);
    let (updates, updates_out) = mpsc::channel(64);
    let (scrollback, scrollback_out) = mpsc::channel(1);
    let link = Link { number, lines, output, round_trip: Duration::from_micros(round_trip), messages, updates, scrollback };
    if session.send(Command::Attach(link)).await.is_err() {
        return;
    }
    doors.send_replace(Some(door.clone()));
    let room = [Arc::new(Semaphore::new(MESSAGES_AHEAD)), Arc::new(Semaphore::new(LINES_AHEAD))];
    let _: Result<()> = tokio::select! {
        end = listen(number, &mut receive, &session, &room) => end,
        // If the other side is gone, its last message may still be waiting to be read.
        Ok(()) = speak(send, messages_out, updates_out, scrollback_out, &room) => Ok(()),
        never = tunnel::open(&door, &ports) => never,
    };
    // Unless a newer connection has taken its place.
    doors.send_if_modified(|now| now.take_if(|now| Arc::ptr_eq(now, &door)).is_some());
    let _ = session.send(Command::Detach(number)).await;
}

async fn listen(number: u64, receive: &mut BufReader<OwnedReadHalf>, session: &mpsc::Sender<Command>, room: &[Arc<Semaphore>; 2]) -> Result<()> {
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
    mut send: OwnedWriteHalf,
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
