//! Accepts connections, checks who is there, and connects clients to their sessions.

use crate::keys::is_authorized;
use anyhow::{Context, Result, anyhow, bail};
use fsrsh_session::{Account, Command, Link, Session};
use fsrsh_wire::message::{self, Login, MAX_ATTEMPTS, MAX_BEFORE_LOGIN, MAX_MESSAGE, MAX_PROOFS, Open, SessionId, Start, ToClient, ToServer};
use fsrsh_wire::proof::{self, Purpose, Statement};
use fsrsh_wire::quic::{self, Close, HostKey};
use quinn::{Connection, ConnectionError, Endpoint, Incoming, RecvStream, SendStream};
use ssh_key::{HashAlg, PublicKey};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;

/// Time to log in; leaves a person time to compare a fingerprint.
const LOGIN_TIME: Duration = Duration::from_secs(120);
/// Connections that have not logged in: together, and from one address.
const MAX_STRANGERS: usize = 64;
const MAX_STRANGERS_PER_ADDRESS: usize = 8;
const MAX_SESSIONS: usize = 200;
const MAX_LANGUAGE: usize = 32;

/// What the server serves.
pub struct Settings {
    pub user: String,
    pub account: Account,
    pub authorized_keys: Vec<PathBuf>,
}

pub struct Server {
    settings: Settings,
    host: HostKey,
    sessions: Mutex<HashMap<SessionId, Handle>>,
    strangers: Mutex<HashMap<IpAddr, usize>>,
    links: AtomicU64,
}

/// A running session.
struct Handle {
    return_key: PublicKey,
    commands: mpsc::Sender<Command>,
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

impl Server {
    pub fn new(settings: Settings, host: HostKey) -> Arc<Self> {
        Arc::new(Self { settings, host, sessions: Mutex::default(), strangers: Mutex::default(), links: AtomicU64::new(1) })
    }

    /// Serves until the endpoint is closed.
    pub async fn serve(self: Arc<Self>, endpoint: Endpoint) {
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
                if let Err(e) = server.handle(incoming, stranger).await
                    // Clients leave, and networks fail. That is not worth a line.
                    && !matches!(e.downcast_ref(), Some(ConnectionError::ApplicationClosed(_) | ConnectionError::ConnectionClosed(_) | ConnectionError::TimedOut))
                {
                    // Anything a stranger sent is printed escaped, or it could forge log lines.
                    eprintln!("{address}: {:?}", format!("{e:#}"));
                }
            });
        }
    }

    async fn handle(&self, incoming: Incoming, stranger: Stranger<'_>) -> Result<()> {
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
            let login = self.log_in(&mut channel).await?;
            Ok((channel, login))
        });
        let (mut channel, (login, proof)) = match login.await.unwrap_or_else(|_| Err(anyhow!("did not log in in time"))) {
            Ok(done) => done,
            Err(e) => {
                // The client leaving is not worth a line in the log.
                let e = connection.close_reason().map_or(e, Into::into);
                connection.close(Close::Refused.into(), b"");
                return Err(e);
            }
        };
        drop(stranger);
        quic::trust_client(&connection);
        match self.find_or_start(&login, &connection) {
            Ok(commands) => {
                message::send(&mut channel.send, &ToClient::Accepted { proof }).await?;
                let lines = if let Open::Return { lines } = login.open { lines } else { 0 };
                self.relay(channel, commands, lines).await
            }
            Err(refusal) => {
                refuse(&mut channel, &refusal).await?;
                connection.close(Close::Done.into(), b"");
                Ok(())
            }
        }
    }

    /// Returns once the client has proved who it is, and which of its proofs did it.
    async fn log_in(&self, channel: &mut Channel) -> Result<(Login, u8)> {
        let address = channel.connection.remote_address();
        for _ in 0..MAX_ATTEMPTS {
            let mut challenge = [0; 32];
            aws_lc_rs::rand::fill(&mut challenge)?;
            message::send(&mut channel.send, &ToClient::Challenge(challenge)).await?;
            let login = loop {
                // Keystrokes that were sent along with a refused login are dropped.
                if let ToServer::Login(login) = message::receive(&mut channel.receive, MAX_BEFORE_LOGIN).await? {
                    break login;
                }
            };
            if login.proofs.len() > MAX_PROOFS {
                bail!("too many proofs");
            }
            if matches!(login.open, Open::Return { .. }) && lock(&self.sessions).get(&login.session).is_none_or(|s| s.commands.is_closed()) {
                refuse(channel, &ToClient::Gone).await?;
                bail!("came back to a session that is gone");
            }
            let statement = Statement::new(&channel.connection, &challenge, &self.host, &login.user).context("no handshake")?;
            if let Some((proof, key)) = self.check(&login, &statement) {
                eprintln!("{address}: {} logged in with {}", self.settings.user, key.fingerprint(HashAlg::Sha256));
                return Ok((login, proof));
            }
            eprintln!("{address}: refused {:?}", login.user.chars().take(64).collect::<String>());
        }
        bail!("no key was accepted")
    }

    /// The key that lets this client in, if any does.
    fn check(&self, login: &Login, statement: &Statement) -> Option<(u8, PublicKey)> {
        if login.user != self.settings.user {
            return None;
        }
        match login.open {
            Open::Start(_) => {
                let keys = (0..).zip(&login.proofs).filter_map(|(i, p)| Some((i, p.verify(Purpose::Login, statement)?)));
                keys.into_iter().find(|(_, key)| is_authorized(key, &self.settings.authorized_keys, &self.settings.account.home))
            }
            Open::Return { .. } => {
                let key = login.proofs.first()?.verify(Purpose::Return, statement)?;
                let sessions = lock(&self.sessions);
                sessions.get(&login.session).is_some_and(|s| s.return_key.key_data() == key.key_data()).then_some((0, key))
            }
        }
    }

    fn find_or_start(&self, login: &Login, connection: &Connection) -> Result<mpsc::Sender<Command>, ToClient> {
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, s| !s.commands.is_closed());
        if let Some(handle) = sessions.get(&login.session) {
            // Asking twice to start a session is how a client recovers from a connection that
            // died before our answer arrived. The keystrokes it sent already ran.
            let is_same = match &login.open {
                Open::Start(start) => proof::ed25519(start.return_key).key_data() == handle.return_key.key_data(),
                Open::Return { .. } => true, // checked at login
            };
            return if is_same { Ok(handle.commands.clone()) } else { Err(ToClient::Gone) };
        }
        let Open::Start(start) = &login.open else { return Err(ToClient::Gone) };
        if sessions.len() >= MAX_SESSIONS {
            return Err(ToClient::Failed(format!("the server already has {MAX_SESSIONS} sessions")));
        }
        let account = self.account_for(start, connection);
        let session = Session::start(&account, start).map_err(|e| {
            eprintln!("cannot start {}: {e}", account.shell.display());
            ToClient::Failed(format!("cannot start {}: {e}", account.shell.display()))
        })?;
        let (commands, inbox) = mpsc::channel(256);
        tokio::spawn(session.run(inbox));
        sessions.insert(login.session, Handle { return_key: proof::ed25519(start.return_key), commands: commands.clone() });
        Ok(commands)
    }

    /// The account, with what SSH also tells a session about its client.
    fn account_for(&self, start: &Start, connection: &Connection) -> Account {
        let mut account = self.settings.account.clone();
        let is_language = |name: &str| name == "LANG" || name.strip_prefix("LC_").is_some_and(|n| n.bytes().all(|b| b.is_ascii_uppercase()));
        let is_value = |value: &str| value.len() <= 64 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.@:".contains(&b));
        for (name, value) in start.language.iter().take(MAX_LANGUAGE).filter(|(n, v)| n.len() <= 32 && is_language(n) && is_value(v)) {
            account.environment.retain(|(n, _)| n != name);
            account.environment.push((name.clone(), value.clone()));
        }
        let client = connection.remote_address();
        let server = connection.local_ip().map_or("0.0.0.0".into(), |ip| ip.to_canonical().to_string());
        let value = format!("{} {} {server} 0", client.ip().to_canonical(), client.port());
        account.environment.push(("SSH_CONNECTION".into(), value));
        account
    }

    /// Passes messages between a client and its session until one of them leaves.
    async fn relay(&self, channel: Channel, session: mpsc::Sender<Command>, lines: u64) -> Result<()> {
        let Channel { connection, send, receive } = channel;
        let number = self.links.fetch_add(1, Ordering::Relaxed);
        let (messages, messages_out) = mpsc::channel(8);
        let (updates, updates_out) = mpsc::channel(64);
        let (scrollback, scrollback_out) = mpsc::channel(4);
        let link = Link { number, lines, round_trip: connection.rtt(), messages, updates, scrollback };
        if session.send(Command::Attach(link)).await.is_err() {
            connection.close(Close::Done.into(), b"");
            return Ok(());
        }
        let end = tokio::select! {
            end = read_messages(receive, number, &session) => end,
            end = read_confirmations(&connection, number, &session) => end,
            end = send_updates(&connection, updates_out) => end,
            end = send_scrollback(&connection, scrollback_out) => end,
            // The session has let go of us: it is over, or another connection took our place.
            end = send_messages(send, messages_out) => end.map(|()| connection.close(Close::Done.into(), b"")),
        };
        let command = match connection.close_reason() {
            Some(ConnectionError::ApplicationClosed(close)) if close.error_code == Close::Done.into() => Command::Message(number, ToServer::Close),
            _ => Command::Detach(number),
        };
        let _ = session.send(command).await;
        let reason = connection.close_reason();
        connection.close(Close::Confused.into(), b"");
        // Losing a connection is normal; anything else is worth a line in the log.
        if reason.is_some() { Ok(()) } else { end }
    }
}

/// Sends the last message of a connection, and waits a moment until it has arrived.
async fn refuse(channel: &mut Channel, why: &ToClient) -> Result<()> {
    message::send(&mut channel.send, why).await?;
    channel.send.finish()?;
    let _ = tokio::time::timeout(Duration::from_secs(5), channel.send.stopped()).await;
    Ok(())
}

async fn read_messages(mut receive: RecvStream, number: u64, session: &mpsc::Sender<Command>) -> Result<()> {
    loop {
        let message = message::receive(&mut receive, MAX_MESSAGE).await?;
        session.send(Command::Message(number, message)).await?;
    }
}

async fn read_confirmations(connection: &Connection, number: u64, session: &mpsc::Sender<Command>) -> Result<()> {
    loop {
        let screen = message::decode(&connection.read_datagram().await?)?;
        session.send(Command::Confirm(number, screen, connection.rtt())).await?;
    }
}

async fn send_messages(mut send: SendStream, mut messages: mpsc::Receiver<ToClient>) -> Result<()> {
    while let Some(message) = messages.recv().await {
        message::send(&mut send, &message).await?;
    }
    Ok(())
}

async fn send_scrollback(connection: &Connection, mut batches: mpsc::Receiver<Vec<u8>>) -> Result<()> {
    let mut stream = None;
    while let Some(batch) = batches.recv().await {
        if stream.is_none() {
            let new = connection.open_uni().await?;
            new.set_priority(-1)?; // never in the way of the screen
            stream = Some(new);
        }
        if let Some(stream) = &mut stream {
            stream.write_all(&[&(batch.len() as u32).to_be_bytes()[..], &batch].concat()).await?;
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
