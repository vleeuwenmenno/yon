//! Accepts connections and passes messages between clients and the processes that decide about
//! them and run their sessions. It has no rights of its own.

use anyhow::{Context, Result, anyhow, ensure};
use quinn::{Connection, ConnectionError, Endpoint, Incoming, RecvStream, SendStream};
use std::collections::HashMap;
use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::OwnedFd;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader, Interest};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedReadHalf;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinSet;
use yon_local::{
    Answer, FromSession, LINES_AHEAD, LOGIN_SOCKET, MAX_FRAME, MAX_LOGIN, MESSAGES_AHEAD, Request, ToSession, helper, log, receive_file, send_file,
};
use yon_wire::message::{self, MAX_BEFORE_LOGIN, MAX_MESSAGE, Open, Positions, ToClient, ToServer};
use yon_wire::quic::{self, Close, Passed};

/// Time to log in; leaves a person time to compare a fingerprint.
const LOGIN_TIME: Duration = Duration::from_secs(120);
/// Connections that have not logged in: together, and from one address.
const MAX_STRANGERS: usize = 64;
const MAX_STRANGERS_PER_ADDRESS: usize = 8;
/// What a client may send for each login attempt, with keystrokes.
const MAX_PER_ATTEMPT: usize = 2 * MAX_BEFORE_LOGIN;
/// Bytes from one session that wait for its client: messages and scrollback, and separately
/// updates, because those may be dropped and must not get in the way of the rest.
const MAX_HELD: usize = 16 << 20;
const MAX_HELD_UPDATES: usize = 8 << 20;
/// Updates too large for a packet that may be under way at once.
const LARGE_UPDATES: usize = 4;
/// Time for a login process to end. It gives a user's files less than this.
const LOGIN_ENDS: Duration = Duration::from_secs(15);
/// Time for the last messages to arrive.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// If a session ends without a word, the machine may be stopping. We hear that within this time.
const REASON: Duration = Duration::from_secs(2);

/// When the machine stops, it also kills programs. Their end waits this long for that news.
const KILLED: Duration = Duration::from_millis(500);

/// Who decides about logins.
pub enum Logins {
    /// A systemd service that runs as root.
    System,
    /// A program we start for each connection, with these arguments, as ourselves.
    Own(Vec<OsString>),
}

impl Logins {
    /// A new login process, to decide about one connection.
    async fn ask(&self) -> Result<UnixStream> {
        match self {
            Self::System => UnixStream::connect(LOGIN_SOCKET).await.context(LOGIN_SOCKET),
            Self::Own(arguments) => {
                let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
                ours.set_nonblocking(true)?;
                let mut command = tokio::process::Command::new(helper("yond-login")?);
                command.args(arguments).stdin(OwnedFd::from(theirs)).stdout(Stdio::null());
                command.spawn().context("cannot start yond-login")?;
                Ok(UnixStream::from_std(ours)?)
            }
        }
    }
}

pub struct Server {
    logins: Logins,
    strangers: Mutex<HashMap<IpAddr, usize>>,
}

/// Counts a connection that has not logged in, until dropped.
struct Stranger<'a> {
    server: &'a Server,
    address: IpAddr,
}
impl Drop for Stranger<'_> {
    fn drop(&mut self) {
        let mut strangers = lock(&self.server.strangers);
        if let Some(count) = strangers.get_mut(&self.address) {
            *count -= 1;
            if *count == 0 {
                strangers.remove(&self.address);
            }
        }
    }
}

struct Channel {
    connection: Connection,
    send: SendStream,
    receive: RecvStream,
}

/// A client that was let in, and the way to its session.
struct Accepted {
    proof: u8,
    session: UnixStream,
    lines: u64,
    output: Positions,
}

impl Server {
    pub fn new(logins: Logins) -> Arc<Self> {
        Arc::new(Self { logins, strangers: Mutex::default() })
    }

    /// Serves until the endpoint is closed.
    pub async fn serve(self: Arc<Self>, endpoint: Endpoint) {
        let port = endpoint.local_addr().map_or(0, |a| a.port());
        while let Some(incoming) = endpoint.accept().await {
            let address = network_of(incoming.remote_address().ip());
            let (total, here) = {
                let strangers = lock(&self.strangers);
                (strangers.values().sum::<usize>(), strangers.get(&address).copied().unwrap_or(0))
            };
            if total >= MAX_STRANGERS / 2 && incoming.may_retry() && !incoming.remote_address_validated() {
                // Busy: first prove that the address is real, at the cost of a round trip.
                let _ = incoming.retry();
                continue;
            }
            if total >= MAX_STRANGERS || here >= MAX_STRANGERS_PER_ADDRESS {
                incoming.refuse();
                continue;
            }
            *lock(&self.strangers).entry(address).or_default() += 1;
            let server = self.clone();
            tokio::spawn(async move {
                let stranger = Stranger { server: &server, address };
                if let Err(e) = server.handle(incoming, stranger, port).await
                    // Clients leave, and networks fail. That is not worth a line.
                    && !matches!(e.downcast_ref(), Some(ConnectionError::ApplicationClosed(_) | ConnectionError::ConnectionClosed(_) | ConnectionError::TimedOut))
                {
                    // Anything a stranger sent is printed escaped, or it could forge log lines.
                    log(&format!("{address}: {:?}", format!("{e:#}")));
                }
            });
        }
    }

    async fn handle(&self, incoming: Incoming, stranger: Stranger<'_>, port: u16) -> Result<()> {
        let mut connecting = incoming.accept()?;
        // Wait for all of the client's first message, which takes two packets. Then the challenge
        // can go out together with our half of the handshake. It is not secret.
        connecting.handshake_data().await?;
        let connection = match connecting.into_0rtt() {
            Ok((connection, _)) => connection,
            Err(connecting) => connecting.await?,
        };
        let mut decider = self.logins.ask().await?;
        let login = tokio::time::timeout(LOGIN_TIME, async {
            let (send, receive) = connection.open_bi().await?;
            let mut channel = Channel { connection: connection.clone(), send, receive };
            let outcome = self.log_in(&mut channel, &mut decider, port).await?;
            Ok((channel, outcome))
        });
        let (mut channel, outcome) = match login.await.unwrap_or_else(|_| Err(anyhow!("did not log in in time"))) {
            Ok(done) => done,
            Err(e) => {
                // The client leaving is not worth a line in the log.
                let e = connection.close_reason().map_or(e, Into::into);
                connection.close(Close::Refused.into(), b"");
                // The client counts until the root process it caused is gone, or many clients that
                // leave at once could take all places for logins.
                let _ = decider.shutdown().await;
                let _ = tokio::time::timeout(LOGIN_ENDS, tokio::io::copy(&mut decider, &mut tokio::io::sink())).await;
                return Err(e);
            }
        };
        match outcome {
            Ok(accepted) => {
                drop(stranger);
                quic::trust_client(&connection);
                message::send(&mut channel.send, &ToClient::Accepted { proof: accepted.proof }).await?;
                relay(channel, accepted).await
            }
            Err(refusal) => {
                refuse(&mut channel, &refusal).await?;
                connection.close(Close::Done.into(), b"");
                Ok(())
            }
        }
    }

    /// Lets the login process and the client talk, until the first has decided.
    async fn log_in(&self, channel: &mut Channel, decider: &mut UnixStream, port: u16) -> Result<Result<Accepted, ToClient>> {
        let connection = &channel.connection;
        let server = SocketAddr::new(connection.local_ip().unwrap_or(Ipv4Addr::UNSPECIFIED.into()), port);
        let mut wanted = (0, Positions::default());
        loop {
            match message::receive(decider, MAX_LOGIN).await.context("no key was accepted")? {
                Answer::Challenge(challenge) => message::send(&mut channel.send, &ToClient::Challenge(challenge)).await?,
                Answer::Accepted(proof) => {
                    let session = decider.async_io(Interest::READABLE, || receive_file(&*decider)).await.context("no way to the session")?;
                    let session = std::os::unix::net::UnixStream::from(session);
                    session.set_nonblocking(true)?;
                    let (lines, output) = wanted;
                    return Ok(Ok(Accepted { proof, session: UnixStream::from_std(session)?, lines, output }));
                }
                Answer::Gone => return Ok(Err(ToClient::Gone)),
                Answer::Failed(why) => return Ok(Err(ToClient::Failed(why))),
            }
            let mut left = MAX_PER_ATTEMPT;
            let login = loop {
                // Keystrokes that were sent along with a refused login are dropped.
                let bytes = message::receive_bytes(&mut channel.receive, MAX_BEFORE_LOGIN).await?;
                left = left.checked_sub(bytes.len() + 4).context("too much before the login")?;
                if let ToServer::Login(login) = message::decode(&bytes)? {
                    break login;
                }
            };
            if let Open::Return { lines, output } = login.open {
                wanted = (lines, output);
            }
            let unique = quic::unique(&channel.connection).context("no handshake")?;
            let client = channel.connection.remote_address();
            message::send(decider, &Request { login, unique, client, server }).await?;
        }
    }
}

/// Passes messages between a client and its session until one of them leaves.
async fn relay(channel: Channel, accepted: Accepted) -> Result<()> {
    let Channel { connection, send, receive } = channel;
    let mut session = accepted.session;
    let round_trip = connection.rtt().as_micros() as u64;
    let attach = ToSession::Attach { lines: accepted.lines, output: accepted.output, round_trip };
    message::send(&mut session, &attach).await?;
    let (door, far) = UnixStream::pair()?;
    session.async_io(Interest::WRITABLE, || send_file(&session, &far)).await?;
    drop(far);
    let (from_session, mut to_session) = session.into_split();
    let (session, mut waiting) = mpsc::channel(64);
    let (messages, messages_out) = mpsc::channel(MESSAGES_AHEAD);
    let (updates, updates_out) = mpsc::channel(256);
    let (scrollback, scrollback_out) = mpsc::channel(LINES_AHEAD);
    // On a task of its own, so that it never stops in the middle of a message.
    let writer = tokio::spawn(async move {
        while let Some(message) = waiting.recv().await {
            if message::send(&mut to_session, &message).await.is_err() {
                return;
            }
        }
    });
    // Ends when the session has let go of us: it is over, or another connection took our place.
    // First, everything it said has to arrive.
    let session_ends = async {
        let read = read_session(BufReader::new(from_session), messages, updates, scrollback);
        let (read, sent) = tokio::join!(read, send_messages(send, messages_out, &session));
        let mut send = sent?;
        if !read? {
            tokio::time::sleep(REASON).await;
        }
        send.finish()?;
        let _ = tokio::time::timeout(LAST_WORDS, send.stopped()).await;
        connection.close(Close::Done.into(), b"");
        anyhow::Ok(())
    };
    let end = tokio::select! {
        end = session_ends => end,
        end = read_messages(receive, &session) => end,
        end = read_confirmations(&connection, &session) => end,
        end = send_updates(&connection, updates_out) => end,
        end = send_scrollback(&connection, scrollback_out, &session) => end,
        end = pass_tunnels(&connection, &door) => end,
        end = pass_agent(&connection, &door) => end,
    };
    let reason = connection.close_reason();
    connection.close(Close::Confused.into(), b"");
    if matches!(&reason, Some(ConnectionError::ApplicationClosed(close)) if close.error_code == Close::Done.into()) {
        // The user left on purpose. Otherwise the session waits for them.
        let _ = tokio::time::timeout(LAST_WORDS, session.send(ToSession::Message(ToServer::Close))).await;
    }
    drop(session);
    let stop = writer.abort_handle();
    if tokio::time::timeout(LAST_WORDS, writer).await.is_err() {
        stop.abort();
    }
    // Losing a connection is normal; anything else is worth a line in the log.
    if reason.is_some() { Ok(()) } else { end }
}

/// Gives the session one end of each stream that the client opens. What it is for, and whether
/// that is allowed, is between those two.
async fn pass_tunnels(connection: &Connection, door: &UnixStream) -> Result<()> {
    let mut tunnels = JoinSet::new();
    loop {
        let stream = connection.accept_bi().await?;
        while tunnels.try_join_next().is_some() {}
        let Ok((near, far)) = UnixStream::pair() else { continue };
        if door.async_io(Interest::WRITABLE, || send_file(door, &far)).await.is_err() {
            return std::future::pending().await; // the session is over; its last words may still be under way
        }
        tunnels.spawn(pass(near, stream));
    }
}

/// Opens a stream to the client for each program that the session lets through. A client that did
/// not offer its agent allows none.
async fn pass_agent(connection: &Connection, door: &UnixStream) -> Result<()> {
    let mut users = JoinSet::new();
    loop {
        let Ok(program) = door.async_io(Interest::READABLE, || receive_file(door)).await else { return std::future::pending().await };
        while users.try_join_next().is_some() {}
        let program = std::os::unix::net::UnixStream::from(program);
        let Ok(program) = program.set_nonblocking(true).and_then(|()| UnixStream::from_std(program)) else { continue };
        users.spawn(pass(program, connection.open_bi().await?));
    }
}

async fn pass(socket: UnixStream, stream: (SendStream, RecvStream)) {
    // Either side may break off. That concerns only the two of them.
    let _ = quic::join(socket, stream, &Passed::default(), async |_| Ok(())).await;
}

/// Sends the last message of a connection, and waits a moment until it has arrived.
async fn refuse(channel: &mut Channel, why: &ToClient) -> Result<()> {
    message::send(&mut channel.send, why).await?;
    channel.send.finish()?;
    let _ = tokio::time::timeout(LAST_WORDS, channel.send.stopped()).await;
    Ok(())
}

async fn read_messages(mut receive: RecvStream, session: &mpsc::Sender<ToSession>) -> Result<()> {
    loop {
        tell(session, ToSession::Message(message::receive(&mut receive, MAX_MESSAGE).await?)).await;
    }
}

async fn read_confirmations(connection: &Connection, session: &mpsc::Sender<ToSession>) -> Result<()> {
    loop {
        let screen = message::decode(&connection.read_datagram().await?)?;
        tell(session, ToSession::Confirm { screen, round_trip: connection.rtt().as_micros() as u64 }).await;
    }
}

/// If the session is gone, waits for ever: its last words may still be on their way to the client.
async fn tell(session: &mpsc::Sender<ToSession>, message: ToSession) {
    if session.send(message).await.is_err() {
        std::future::pending().await
    }
}

/// Something from a session, counted as in our memory until dropped.
struct Held<T> {
    contents: T,
    _room: OwnedSemaphorePermit,
}

/// Reads until the session closes. It never waits for the network, so that large messages do not
/// keep the screen waiting. A session belongs to its user, who may have changed it, so what it
/// can make us keep has limits. Returns whether the session said that it was over.
async fn read_session(
    mut session: BufReader<OwnedReadHalf>,
    messages: mpsc::Sender<Held<ToClient>>,
    updates: mpsc::Sender<Held<Vec<u8>>>,
    scrollback: mpsc::Sender<Held<Vec<u8>>>,
) -> Result<bool> {
    let mut is_over = false;
    let (memory, memory_for_updates) = (Arc::new(Semaphore::new(MAX_HELD)), Arc::new(Semaphore::new(MAX_HELD_UPDATES)));
    while let Ok(bytes) = message::receive_bytes(&mut session, MAX_FRAME).await {
        let frame = message::decode(&bytes)?;
        is_over |= matches!(frame, FromSession::Message(ToClient::Exit(_) | ToClient::Failed(_)));
        let memory = if matches!(frame, FromSession::Update(_)) { &memory_for_updates } else { &memory };
        let is_allowed = match (frame, memory.clone().try_acquire_many_owned(bytes.len() as u32)) {
            (FromSession::Message(contents), Ok(_room)) => messages.try_send(Held { contents, _room }).is_ok(),
            (FromSession::Lines(contents), Ok(_room)) => scrollback.try_send(Held { contents, _room }).is_ok(),
            // If there is no room it is lost, as in the network. A newer one follows.
            (FromSession::Update(contents), Ok(_room)) => updates.try_send(Held { contents, _room }).is_ok() || !updates.is_closed(),
            (FromSession::Update(_), Err(_)) => true,
            _ => false,
        };
        ensure!(is_allowed, "a session sends more than it may");
    }
    Ok(is_over)
}

async fn send_messages(mut send: SendStream, mut messages: mpsc::Receiver<Held<ToClient>>, session: &mpsc::Sender<ToSession>) -> Result<SendStream> {
    while let Some(message) = messages.recv().await {
        // The status after a hangup, a kill, or a request to stop.
        if matches!(message.contents, ToClient::Exit(129 | 137 | 143)) {
            tokio::time::sleep(KILLED).await;
        }
        message::send(&mut send, &message.contents).await?;
        let _ = session.send(ToSession::MessageSent).await;
    }
    Ok(send)
}

async fn send_scrollback(connection: &Connection, mut batches: mpsc::Receiver<Held<Vec<u8>>>, session: &mpsc::Sender<ToSession>) -> Result<()> {
    let mut stream = None;
    while let Some(batch) = batches.recv().await {
        if stream.is_none() {
            let new = connection.open_uni().await?;
            new.set_priority(-1)?; // never in the way of the screen
            stream = Some(new);
        }
        if let Some(stream) = &mut stream {
            stream.write_all(&[&(batch.contents.len() as u32).to_be_bytes()[..], &batch.contents].concat()).await?;
            let _ = session.send(ToSession::LinesSent).await;
        }
    }
    std::future::pending().await
}

/// Screens go in packets that may get lost, except those that do not fit in one.
async fn send_updates(connection: &Connection, mut updates: mpsc::Receiver<Held<Vec<u8>>>) -> Result<()> {
    let slots = Arc::new(Semaphore::new(LARGE_UPDATES));
    while let Some(update) = updates.recv().await {
        if connection.max_datagram_size().is_some_and(|max| update.contents.len() <= max) {
            connection.send_datagram(update.contents.into())?;
            continue;
        }
        // Without a slot it is lost. The session notices, and sends the newest screen instead.
        let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
        let connection = connection.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let update = update; // all of it, or it would no longer count as held
            let mut stream = connection.open_uni().await?;
            stream.set_priority(1)?;
            // An empty message first: this is not scrollback.
            stream.write_all(&[0; 4]).await?;
            stream.write_all(&update.contents).await?;
            stream.finish()?;
            anyhow::Ok(())
        });
    }
    std::future::pending().await
}

/// Who counts as one stranger: an address, or for IPv6 the network of one customer.
fn network_of(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6((v6.to_bits() & !u128::from(u64::MAX)).into()),
        v4 => v4,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
