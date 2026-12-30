//! Accepts connections and passes messages between clients and the processes that decide about
//! them and run their sessions. It has no rights of its own.

use anyhow::{Context, Result, anyhow, ensure};
use fsrsh_local::{Answer, FromSession, LINES_AHEAD, LOGIN_SOCKET, MAX_FRAME, MAX_LOGIN, MESSAGES_AHEAD, Request, ToSession, helper, log, receive_file};
use fsrsh_wire::message::{self, MAX_BEFORE_LOGIN, MAX_MESSAGE, Open, Positions, ToClient, ToServer};
use fsrsh_wire::quic::{self, Close};
use quinn::{Connection, ConnectionError, Endpoint, Incoming, RecvStream, SendStream};
use std::collections::HashMap;
use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::OwnedFd;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{BufReader, Interest};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedReadHalf;
use tokio::sync::mpsc;

/// Time to log in; leaves a person time to compare a fingerprint.
const LOGIN_TIME: Duration = Duration::from_secs(120);
/// Connections that have not logged in: together, and from one address.
const MAX_STRANGERS: usize = 64;
const MAX_STRANGERS_PER_ADDRESS: usize = 8;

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
                let mut command = tokio::process::Command::new(helper("fsrshd-login")?);
                command.args(arguments).stdin(OwnedFd::from(theirs)).stdout(Stdio::null());
                command.spawn().context("cannot start fsrshd-login")?;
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
            let address = incoming.remote_address().ip().to_canonical();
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
        let login = tokio::time::timeout(LOGIN_TIME, async {
            let (send, receive) = connection.open_bi().await?;
            let mut channel = Channel { connection: connection.clone(), send, receive };
            let outcome = self.log_in(&mut channel, port).await?;
            Ok((channel, outcome))
        });
        let (mut channel, outcome) = match login.await.unwrap_or_else(|_| Err(anyhow!("did not log in in time"))) {
            Ok(done) => done,
            Err(e) => {
                // The client leaving is not worth a line in the log.
                let e = connection.close_reason().map_or(e, Into::into);
                connection.close(Close::Refused.into(), b"");
                return Err(e);
            }
        };
        drop(stranger);
        match outcome {
            Ok(accepted) => {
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
    async fn log_in(&self, channel: &mut Channel, port: u16) -> Result<Result<Accepted, ToClient>> {
        let mut decider = self.logins.ask().await?;
        let connection = &channel.connection;
        let server = SocketAddr::new(connection.local_ip().unwrap_or(Ipv4Addr::UNSPECIFIED.into()), port);
        let mut wanted = (0, Positions::default());
        loop {
            match message::receive(&mut decider, MAX_LOGIN).await.context("no key was accepted")? {
                Answer::Challenge(challenge) => message::send(&mut channel.send, &ToClient::Challenge(challenge)).await?,
                Answer::Accepted(proof) => {
                    let session = decider.async_io(Interest::READABLE, || receive_file(&decider)).await.context("no way to the session")?;
                    let session = std::os::unix::net::UnixStream::from(session);
                    session.set_nonblocking(true)?;
                    let (lines, output) = wanted;
                    return Ok(Ok(Accepted { proof, session: UnixStream::from_std(session)?, lines, output }));
                }
                Answer::Gone => return Ok(Err(ToClient::Gone)),
                Answer::Failed(why) => return Ok(Err(ToClient::Failed(why))),
            }
            let login = loop {
                // Keystrokes that were sent along with a refused login are dropped.
                if let ToServer::Login(login) = message::receive(&mut channel.receive, MAX_BEFORE_LOGIN).await? {
                    break login;
                }
            };
            if let Open::Return { lines, output } = login.open {
                wanted = (lines, output);
            }
            let unique = quic::unique(&channel.connection).context("no handshake")?;
            let client = channel.connection.remote_address();
            message::send(&mut decider, &Request { login, unique, client, server }).await?;
        }
    }
}

/// Passes messages between a client and its session until one of them leaves.
async fn relay(channel: Channel, accepted: Accepted) -> Result<()> {
    let Channel { connection, send, receive } = channel;
    let (from_session, mut to_session) = accepted.session.into_split();
    let round_trip = connection.rtt().as_micros() as u64;
    let attach = ToSession::Attach { lines: accepted.lines, output: accepted.output, round_trip };
    message::send(&mut to_session, &attach).await?;
    let (session, mut waiting) = mpsc::channel(64);
    let (messages, messages_out) = mpsc::channel(MESSAGES_AHEAD);
    let (updates, updates_out) = mpsc::channel(256);
    let (scrollback, scrollback_out) = mpsc::channel(LINES_AHEAD);
    let write = async {
        while let Some(message) = waiting.recv().await {
            message::send(&mut to_session, &message).await?;
        }
        anyhow::Ok(())
    };
    // Both end when the session has let go of us: it is over, or another connection took our
    // place. First, everything it said goes out.
    let session_ends = async {
        let read = read_session(BufReader::new(from_session), messages, updates, scrollback);
        let (read, sent) = tokio::join!(read, send_messages(send, messages_out, &session));
        read.and(sent)?;
        connection.close(Close::Done.into(), b"");
        anyhow::Ok(())
    };
    let end = tokio::select! {
        end = write => end,
        end = session_ends => end,
        end = read_messages(receive, &session) => end,
        end = read_confirmations(&connection, &session) => end,
        end = send_updates(&connection, updates_out) => end,
        end = send_scrollback(&connection, scrollback_out, &session) => end,
    };
    let reason = connection.close_reason();
    if matches!(&reason, Some(ConnectionError::ApplicationClosed(close)) if close.error_code == Close::Done.into()) {
        // The user left on purpose. Otherwise the session waits for them.
        let _ = message::send(&mut to_session, &ToSession::Message(ToServer::Close)).await;
    }
    connection.close(Close::Confused.into(), b"");
    // Losing a connection is normal; anything else is worth a line in the log.
    if reason.is_some() { Ok(()) } else { end }
}

/// Sends the last message of a connection, and waits a moment until it has arrived.
async fn refuse(channel: &mut Channel, why: &ToClient) -> Result<()> {
    message::send(&mut channel.send, why).await?;
    channel.send.finish()?;
    let _ = tokio::time::timeout(Duration::from_secs(5), channel.send.stopped()).await;
    Ok(())
}

async fn read_messages(mut receive: RecvStream, session: &mpsc::Sender<ToSession>) -> Result<()> {
    loop {
        session.send(ToSession::Message(message::receive(&mut receive, MAX_MESSAGE).await?)).await?;
    }
}

async fn read_confirmations(connection: &Connection, session: &mpsc::Sender<ToSession>) -> Result<()> {
    loop {
        let screen = message::decode(&connection.read_datagram().await?)?;
        session.send(ToSession::Confirm { screen, round_trip: connection.rtt().as_micros() as u64 }).await?;
    }
}

/// Reads until the session closes. It never waits for the network, so that large messages do not
/// keep the screen waiting, and never keeps more than a session is allowed to send ahead.
async fn read_session(
    mut session: BufReader<OwnedReadHalf>,
    messages: mpsc::Sender<ToClient>,
    updates: mpsc::Sender<Vec<u8>>,
    scrollback: mpsc::Sender<Vec<u8>>,
) -> Result<()> {
    while let Ok(frame) = message::receive(&mut session, MAX_FRAME).await {
        let is_allowed = match frame {
            FromSession::Message(message) => messages.try_send(message).is_ok(),
            FromSession::Lines(lines) => scrollback.try_send(lines).is_ok(),
            // If there is no room it is lost, as in the network. A newer one follows.
            FromSession::Update(update) => updates.try_send(update).is_ok() || !updates.is_closed(),
        };
        ensure!(is_allowed, "a session sends more than it may");
    }
    Ok(())
}

async fn send_messages(mut send: SendStream, mut messages: mpsc::Receiver<ToClient>, session: &mpsc::Sender<ToSession>) -> Result<()> {
    while let Some(message) = messages.recv().await {
        message::send(&mut send, &message).await?;
        session.send(ToSession::MessageSent).await?;
    }
    Ok(())
}

async fn send_scrollback(connection: &Connection, mut batches: mpsc::Receiver<Vec<u8>>, session: &mpsc::Sender<ToSession>) -> Result<()> {
    let mut stream = None;
    while let Some(batch) = batches.recv().await {
        if stream.is_none() {
            let new = connection.open_uni().await?;
            new.set_priority(-1)?; // never in the way of the screen
            stream = Some(new);
        }
        if let Some(stream) = &mut stream {
            stream.write_all(&[&(batch.len() as u32).to_be_bytes()[..], &batch].concat()).await?;
            session.send(ToSession::LinesSent).await?;
        }
    }
    std::future::pending().await
}

/// Screens go in packets that may get lost, except those that do not fit in one.
async fn send_updates(connection: &Connection, mut updates: mpsc::Receiver<Vec<u8>>) -> Result<()> {
    while let Some(update) = updates.recv().await {
        if connection.max_datagram_size().is_some_and(|max| update.len() <= max) {
            connection.send_datagram(update.into())?;
            continue;
        }
        let connection = connection.clone();
        tokio::spawn(async move {
            let mut stream = connection.open_uni().await?;
            stream.set_priority(1)?;
            // An empty message first: this is not scrollback.
            stream.write_all(&[0; 4]).await?;
            stream.write_all(&update).await?;
            stream.finish()?;
            anyhow::Ok(())
        });
    }
    std::future::pending().await
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
