//! Gets a connection, logs in, and does it again when the connection is lost.

use crate::files::{self, Known};
use crate::forward::{self, Forward};
use crate::keys::Keys;
use crate::network;
use crate::outbound;
use crate::style::{Ink, Pen};
use crate::target::Target;
use anyhow::{Context, Result, anyhow, bail};
use quinn::{Connection, ConnectionError, RecvStream, SendStream};
use ssh_key::PrivateKey;
use ssh_key::private::Ed25519Keypair;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use yon_screen::Batch;
use yon_wire::message::{self, Login, MAX_ATTEMPTS, MAX_MESSAGE, Open, Positions, SessionId, Size, Start, ToClient, ToServer};
use yon_wire::proof::{HostKey, Proof, Purpose, Statement};
use yon_wire::quic::{self, Close, SERVER_NAME};

/// Another attempt starts after this time while earlier ones continue: soon if there are more
/// addresses to try, and otherwise in case the first packets were lost.
const NEXT_ADDRESS: Duration = Duration::from_millis(300);
const NEXT_ATTEMPT: Duration = Duration::from_secs(3);
/// Longest attempt; a slow link needs several seconds.
const ATTEMPT: Duration = Duration::from_secs(20);
/// When to give up on a server that never answered.
const FIRST_ANSWER: Duration = Duration::from_secs(20);
const LOOK_UP_AGAIN: Duration = Duration::from_secs(30);
/// Time for the server to answer after the handshake.
const ANSWER: Duration = Duration::from_secs(20);
/// Wait after a failure that came at once, such as a name that does not resolve.
const PAUSE: Duration = Duration::from_secs(1);
/// After news about the network, wait until it has settled. Then the server has to answer within
/// three round trips, and this much at least.
const SETTLE: Duration = Duration::from_millis(200);
const PROOF_OF_LIFE: Duration = Duration::from_millis(700);
/// Silence after which we ask for a sign of life.
const NUDGE: Duration = Duration::from_millis(1500);
/// Largest screen update.
const MAX_UPDATE: usize = 4 << 20;
/// TLS alert `no_application_protocol`, as QUIC reports it.
const OTHER_VERSION: u64 = 0x100 + 120;

/// What the user interface is told. Numbers tell connections apart.
pub enum Event {
    /// What we are waiting for.
    Status(String),
    Ask {
        question: String,
        hidden: bool,
        answer: oneshot::Sender<String>,
    },
    /// Where should the session start? Not asked if it needs no terminal.
    Prepare(oneshot::Sender<Size>),
    /// Connected. Send the login, and then everything typed that is not confirmed.
    Up {
        number: u64,
        login: Login,
        link: Link,
    },
    /// The server did not accept that login, and dropped what came with it. Another may follow.
    Refused,
    /// Logged in.
    Ready,
    /// The connection is gone; another is on its way. Whether the server said that it restarts.
    Down(u64, bool),
    /// Something the user may want to know. It changes nothing.
    Notice(String),
    Update(u64, Vec<u8>),
    /// Scrollback, and how many bytes it took.
    Lines(u64, Batch, u64),
    Message(u64, ToClient),
    /// It will not work.
    Failed(anyhow::Error),
}

/// A connection for the user interface to use.
#[derive(Clone)]
pub struct Link {
    pub connection: Connection,
    pub to_server: mpsc::Sender<ToServer>,
}

/// Notices that nothing at all arrives any more.
pub struct Pulse {
    packets: u64,
    heard: Instant,
}

impl Pulse {
    pub fn new() -> Self {
        Self { packets: 0, heard: Instant::now() }
    }

    /// How long nothing arrived while something should have. Call it now and then; it asks for a
    /// sign of life first.
    pub fn silence(&mut self, link: Option<&Link>, is_owed: bool) -> Duration {
        let packets = link.map_or(0, |l| l.connection.stats().udp_rx.datagrams);
        if packets != self.packets || !is_owed {
            *self = Self { packets, heard: Instant::now() };
        }
        let silence = self.heard.elapsed();
        if let Some(link) = link.filter(|_| silence > NUDGE) {
            nudge(&link.connection);
        }
        silence
    }
}

/// Sends something that has to be acknowledged, and means nothing.
fn nudge(connection: &Connection) {
    let _ = connection.send_datagram(message::encode(&0u64)[4..].to_vec().into());
}

/// What the session is for. The user's key signs this.
pub struct Wanted {
    pub terminal: bool,
    /// What to run instead of the login shell.
    pub command: Option<String>,
    /// Run nothing.
    pub only_tunnels: bool,
    pub forward: Forward,
}

/// Keeps the session connected until `events` closes. `stalled` changes when the server no
/// longer answers.
pub async fn keep_connected(target: Target, wanted: Wanted, events: mpsc::Sender<Event>, stalled: watch::Receiver<u32>) {
    let result = Connector::new(target, wanted, events.clone()).run(stalled).await;
    if let Err(e) = result {
        let _ = events.send(Event::Failed(e)).await;
    }
}

struct Connector {
    target: Target,
    wanted: Wanted,
    events: mpsc::Sender<Event>,
    session: SessionId,
    return_key: PrivateKey,
    size: Option<Size>,
    /// When a login that could start the session was first sent.
    asked: Option<Instant>,
    host: Option<HostKey>,
    keys: Option<Keys>,
    logged_in: bool,
    number: u64,
    /// Changes when we may be on another network.
    network: watch::Receiver<u32>,
}

/// A connection in use, and the tasks that read it.
struct Active {
    number: u64,
    connection: Connection,
    _tasks: JoinSet<()>,
}

impl Connector {
    fn new(target: Target, wanted: Wanted, events: mpsc::Sender<Event>) -> Self {
        let (mut session, mut seed) = ([0; 16], [0; 32]);
        aws_lc_rs::rand::fill(&mut session).expect("the system has random numbers");
        aws_lc_rs::rand::fill(&mut seed).expect("the system has random numbers");
        let return_key = Ed25519Keypair::from_seed(&seed).into();
        Self {
            target,
            wanted,
            events,
            session,
            return_key,
            size: None,
            asked: None,
            host: None,
            keys: None,
            logged_in: false,
            number: 0,
            network: network::watch(),
        }
    }

    async fn run(mut self, mut stalled: watch::Receiver<u32>) -> Result<()> {
        let mut active: Option<Active> = None;
        let usable = watch::channel(None).0;
        let _tunnels = self.wanted.forward.start(&usable, &self.events)?;
        loop {
            // While a stalled connection may still recover, the next one is already on its way.
            match self.connect().await {
                Ok(new) => {
                    usable.send_replace(Some(new.connection.clone()));
                    if let Some(old) = active.replace(new) {
                        old.connection.close(Close::Replaced.into(), b"");
                    }
                }
                Err(Failure::Final(e)) => return Err(e),
                Err(Failure::Temporary) => {
                    tokio::time::sleep(PAUSE).await;
                    continue;
                }
            }
            stalled.mark_unchanged();
            let Some(now) = &active else { continue };
            tokio::select! {
                why = now.connection.closed() => {
                    usable.send_replace(None);
                    if is_close(&why, Close::Stopping) {
                        return Err(anyhow!("{} is shutting down or restarting, which ends this session", self.target.name));
                    }
                    self.tell(Event::Down(now.number, is_close(&why, Close::Restarting))).await?;
                    active = None;
                }
                changed = stalled.changed() => changed?,
                () = silence_after_a_change(&now.connection, &mut self.network) => {}
            }
        }
    }

    async fn tell(&self, event: Event) -> Result<()> {
        self.events.send(event).await.map_err(|_| anyhow!("the user left"))
    }

    async fn ask(&self, question: String, hidden: bool) -> Result<String> {
        let (answer, wait) = oneshot::channel();
        self.tell(Event::Ask { question, hidden, answer }).await?;
        Ok(wait.await?)
    }

    async fn connect(&mut self) -> Result<Active, Failure> {
        let Target { address, port, .. } = &self.target;
        let connection = if self.host.is_none() {
            self.tell(Event::Status(format!("connecting to {address}"))).await?;
            let connection = tokio::time::timeout(FIRST_ANSWER, dial(address, *port, &mut self.network)).await;
            let blocked =
                || anyhow!("no answer from {address} on UDP port {port}. Is yond running there, and is the port open? If this network blocks UDP, use ssh");
            connection.map_err(|_| blocked())??
        } else {
            // It worked before, so any failure is the network's, such as a name server away. Look
            // the name up again now and then: we may be on another network.
            match tokio::time::timeout(LOOK_UP_AGAIN, dial(address, *port, &mut self.network)).await {
                Ok(Ok(connection)) => connection,
                _ => return Err(Failure::Temporary),
            }
        };
        self.check_host(&connection).await?;
        match self.log_in(&connection).await {
            Ok(active) => Ok(active),
            // A full login socket can close without a reply. Keep the return key until
            // the server actually answers the return request.
            Err(Failure::Temporary) if !self.logged_in && was_refused(&connection) => {
                Err(anyhow!("{} ended the login; the log of yond there tells why", self.target.name).into())
            }
            Err(Failure::Temporary) => {
                self.tell(Event::Down(self.number, false)).await?;
                connection.close(Close::Replaced.into(), b"");
                self.keys = None; // offer the same ones again
                Err(Failure::Temporary)
            }
            Err(e) => {
                connection.close(Close::Done.into(), b"");
                Err(e)
            }
        }
    }

    async fn check_host(&mut self, connection: &Connection) -> Result<()> {
        let key = HostKey::of_peer(connection).context("the server showed no key")?;
        if let Some(host) = &self.host {
            anyhow::ensure!(*host == key, "the server has another key than when this session started; not going on");
            return Ok(());
        }
        let (file, known_as) = (files::known_hosts(), self.target.known_as());
        let (name, print) = (&self.target.name, key.fingerprint());
        match files::check_host(&file, &known_as, &key)? {
            Known::Yes => {}
            Known::Changed => bail!(
                "THE KEY OF {name} HAS CHANGED\r\n\
                 Someone may be listening in, or the server was installed again.\r\n\
                 Its key is now {print}.\r\n\
                 If that is right, remove the line {known_as} from {}",
                file.display()
            ),
            // The app asks on its own screen. Only it sets this, and without its answer we stop.
            #[cfg(target_os = "android")]
            Known::No if let Some(app) = std::env::var_os("YON_HOST_CHECK") => {
                crate::phone::check_host(app.as_ref(), rustix::process::getppid(), &known_as, &print).await?;
                files::remember_host(&file, &known_as, &key)?;
            }
            Known::No => {
                let pen = Pen::terminal();
                let mut question = format!(
                    "{} {} is not known yet {}\r\n\r\n\
                     \x20 Its key is        {}\r\n\
                     \x20 Compare it with   {} on the server\r\n\r\n\
                     Is it the same, and do you want to go on? {} ",
                    pen.paint(Ink::Warning, "NEW SERVER"),
                    pen.paint(Ink::Strong, name),
                    pen.paint(Ink::Quiet, format!("({known_as})")),
                    pen.paint(Ink::Strong, &print),
                    pen.paint(Ink::Name, "ssh-keygen -lf /etc/yon/host_key.pub"),
                    pen.paint(Ink::Accent, "(yes/no)"),
                );
                loop {
                    match self.ask(question, false).await?.trim() {
                        "yes" => break,
                        "no" => bail!("not connected: the server's key was not accepted"),
                        _ => question = "Please type yes or no: ".into(),
                    }
                }
                files::remember_host(&file, &known_as, &key)?;
            }
        }
        self.host = Some(key);
        Ok(())
    }

    async fn log_in(&mut self, connection: &Connection) -> Result<Active, Failure> {
        self.number += 1;
        let number = self.number;
        let (send, mut receive) = in_time(connection.accept_bi()).await?;
        let mut challenge = next_challenge(&mut receive).await?;
        let (to_server, messages) = mpsc::channel(outbound::QUEUE);
        let mut tasks = JoinSet::new();
        tasks.spawn(send_messages(send, messages));
        let link = Link { connection: connection.clone(), to_server };
        let host = self.host.context("the host key comes first")?;
        for _ in 0..MAX_ATTEMPTS {
            let unique = quic::unique(connection).context("no handshake")?;
            // What is missing or not final is not signed. The user interface fills in what it has.
            let mut open = Open::Return { lines: 0, output: Positions::default() };
            if !self.logged_in {
                open = Open::Start(self.start()?);
            }
            let statement = Statement::new(&challenge, &unique, &host, &self.target.user, &self.session, &open);
            let (proofs, prints) = if self.logged_in {
                (vec![Proof::sign(&self.return_key, Purpose::Return, &statement).context("signing")?], Vec::new())
            } else {
                self.prove(&statement).await?
            };
            if let Open::Start(Start { terminal: Some(size), .. }) = &mut open {
                *size = self.size().await?;
            }
            let login = Login { user: self.target.user.clone(), session: self.session, proofs, open };
            self.tell(Event::Up { number, login, link: link.clone() }).await?;
            let asked_before = self.asked;
            self.asked.get_or_insert_with(Instant::now);
            match in_time(message::receive(&mut receive, MAX_MESSAGE)).await? {
                ToClient::Accepted { proof } => {
                    self.logged_in = true;
                    self.tell(Event::Ready).await?;
                    if let Some(print) = prints.get(usize::from(proof)) {
                        files::remember_key(&self.target.known_as(), print);
                    }
                    self.read_from(connection, receive, &mut tasks);
                    if let Some(agent) = &self.wanted.forward.agent {
                        quic::lend_agent(connection);
                        tasks.spawn(forward::lend(connection.clone(), agent.clone(), self.target.name.clone(), self.events.clone()));
                    }
                    return Ok(Active { number, connection: connection.clone(), _tasks: tasks });
                }
                ToClient::Challenge(_) if self.logged_in => return Err(anyhow!("the server no longer lets this session in").into()),
                ToClient::Challenge(next) => {
                    challenge = next;
                    // Only this attempt did nothing for certain; an earlier connection may have done more.
                    self.asked = asked_before;
                    if asked_before.is_none() {
                        self.tell(Event::Refused).await?;
                    }
                }
                ToClient::Gone if !self.logged_in => {
                    return Err(anyhow!("lost the connection while logging in, and the session is gone; what you started may or may not have run").into());
                }
                ToClient::Gone => {
                    return Err(anyhow!("the session no longer exists on {}: it was ended there, or was away too long", self.target.name).into());
                }
                ToClient::Failed(why) => return Err(anyhow!("{}: {}", self.target.name, clean(&why)).into()),
                _ => return Err(anyhow!("the server does not make sense").into()),
            }
        }
        Err(self.refused().into())
    }

    /// Signs with the next few keys. Also returns their fingerprints.
    async fn prove(&mut self, statement: &Statement) -> Result<(Vec<Proof>, Vec<String>)> {
        let mut keys = match self.keys.take() {
            Some(keys) => keys,
            None => {
                self.tell(Event::Status("asking for your keys".into())).await?;
                let last = files::last_key(&self.target.known_as());
                tokio::task::block_in_place(|| Keys::find(&self.target, last.as_deref()))
            }
        };
        let (mut proofs, mut prints) = (Vec::new(), Vec::new());
        while proofs.is_empty() {
            let batch = keys.next_batch();
            if batch.is_empty() {
                self.keys = Some(keys);
                return Err(self.refused());
            }
            for mut key in batch {
                if let Some(file) = key.locked().map(|f| f.display().to_string()) {
                    let mut question = format!("Passphrase of {file}: ");
                    for _attempt in 0..3 {
                        #[cfg(target_os = "android")]
                        let passphrase = if let Some(app) = std::env::var_os("YON_KEY_UNLOCK") {
                            crate::phone::unlock_key(app.as_ref(), rustix::process::getppid(), std::path::Path::new(&file), &key.fingerprint(), _attempt != 0)
                                .await?
                        } else {
                            zeroize::Zeroizing::new(self.ask(question, true).await?)
                        };
                        #[cfg(not(target_os = "android"))]
                        let passphrase = zeroize::Zeroizing::new(self.ask(question, true).await?);
                        if passphrase.is_empty() || tokio::task::block_in_place(|| key.unlock(&passphrase)) {
                            break;
                        }
                        question = format!("That was not it. Passphrase of {file}: ");
                    }
                    if key.locked().is_some() {
                        keys.problems.push(format!("{file} stays locked"));
                        continue;
                    }
                }
                self.tell(Event::Status(format!("signing with {}; if it is on a security key, touch it", key.fingerprint()))).await?;
                match tokio::task::block_in_place(|| key.prove(statement)) {
                    Ok(proof) => {
                        proofs.push(proof);
                        prints.push(key.fingerprint());
                    }
                    Err(e) => keys.problems.push(format!("{}: {e:#}", key.fingerprint())),
                }
            }
        }
        self.keys = Some(keys);
        self.tell(Event::Status("logging in".into())).await?;
        Ok((proofs, prints))
    }

    /// What to ask of the server, except for the size of the terminal.
    fn start(&self) -> Result<Start> {
        Ok(Start {
            return_key: self.return_key.public_key().key_data().ed25519().context("an Ed25519 key")?.0,
            terminal: self.wanted.terminal.then_some(Size { cols: 80, rows: 24, cursor_row: 0 }),
            command: self.wanted.command.clone(),
            asked_before: self.asked.map(|at| at.elapsed().as_secs() as u32),
            forward_agent: self.wanted.forward.agent.is_some(),
            only_tunnels: self.wanted.only_tunnels,
            language: std::env::vars().filter(|(name, _)| name == "LANG" || name.starts_with("LC_")).collect(),
        })
    }

    /// Size and place of the terminal, asked once: a second request for the same session must not
    /// differ from the first.
    async fn size(&mut self) -> Result<Size> {
        if let Some(size) = self.size {
            return Ok(size);
        }
        let (answer, wait) = oneshot::channel();
        self.tell(Event::Prepare(answer)).await?;
        let size = wait.await?;
        self.size = Some(size);
        Ok(size)
    }

    fn refused(&self) -> anyhow::Error {
        let mut why = format!("{} accepted none of your keys for user {}", self.target.name, self.target.user);
        for problem in self.keys.iter().flat_map(|k| &k.problems) {
            why += &format!("\r\n  {problem}");
        }
        anyhow!(why)
    }

    /// Passes on everything the server sends.
    fn read_from(&self, connection: &Connection, receive: RecvStream, tasks: &mut JoinSet<()>) {
        let number = self.number;
        let (events, link) = (self.events.clone(), connection.clone());
        tasks.spawn(async move {
            while let Ok(update) = link.read_datagram().await {
                if events.send(Event::Update(number, update.to_vec())).await.is_err() {
                    return;
                }
            }
        });
        let (events, link) = (self.events.clone(), connection.clone());
        tasks.spawn(async move {
            let mut streams = JoinSet::new();
            while let Ok(stream) = link.accept_uni().await {
                while streams.try_join_next().is_some() {}
                streams.spawn(read_stream(stream, number, events.clone()));
            }
        });
        let (events, link) = (self.events.clone(), connection.clone());
        tasks.spawn(async move {
            let mut receive = receive;
            while let Ok(message) = message::receive(&mut receive, MAX_MESSAGE).await {
                if events.send(Event::Message(number, message)).await.is_err() {
                    return;
                }
            }
            // Without this stream the connection is of no use.
            link.close(Close::Confused.into(), b"");
        });
    }
}

/// Why there is no connection.
enum Failure {
    /// Trying again may help.
    Temporary,
    Final(anyhow::Error),
}
impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::Final(e)
    }
}

/// The server hung up on purpose, so trying again would not help.
fn was_refused(connection: &Connection) -> bool {
    connection.close_reason().is_some_and(|why| is_close(&why, Close::Refused))
}

/// Whether the server closed the connection for this reason.
fn is_close(why: &ConnectionError, reason: Close) -> bool {
    matches!(why, ConnectionError::ApplicationClosed(close) if close.error_code == reason.into())
}

/// Losing the connection during login is no reason to give up.
async fn in_time<T, E>(answer: impl Future<Output = Result<T, E>>) -> Result<T, Failure> {
    match tokio::time::timeout(ANSWER, answer).await {
        Ok(Ok(value)) => Ok(value),
        _ => Err(Failure::Temporary),
    }
}

async fn next_challenge(receive: &mut RecvStream) -> Result<[u8; 32], Failure> {
    match in_time(message::receive(receive, MAX_MESSAGE)).await? {
        ToClient::Challenge(challenge) => Ok(challenge),
        _ => Err(anyhow!("the server does not make sense").into()),
    }
}

async fn send_messages(mut send: SendStream, mut messages: mpsc::Receiver<ToServer>) {
    while let Some(message) = messages.recv().await {
        if message::send(&mut send, &message).await.is_err() {
            return;
        }
    }
    // Keep the stream: dropping it would tell the server that something is wrong.
    std::future::pending().await
}

/// A stream is one large update after an empty message, or scrollback until the connection ends.
async fn read_stream(mut stream: RecvStream, number: u64, events: mpsc::Sender<Event>) {
    while let Ok(bytes) = message::receive_bytes(&mut stream, MAX_UPDATE).await {
        let event = if bytes.is_empty() {
            let Ok(update) = stream.read_to_end(MAX_UPDATE).await else { return };
            Event::Update(number, update)
        } else {
            let Ok(batch) = Batch::decode(&bytes) else { return };
            Event::Lines(number, batch, bytes.len() as u64)
        };
        if events.send(event).await.is_err() {
            return;
        }
    }
}

/// Waits until the network has changed and the connection does not survive that. Usually it does:
/// QUIC continues from the new address as soon as the server hears from it, so tell it at once.
async fn silence_after_a_change(connection: &Connection, network: &mut watch::Receiver<u32>) {
    let received = || connection.stats().udp_rx.datagrams;
    loop {
        if network.changed().await.is_err() {
            return std::future::pending().await;
        }
        tokio::time::sleep(SETTLE).await;
        network.mark_unchanged();
        let before = received();
        nudge(connection);
        tokio::time::sleep(PROOF_OF_LIFE.max(connection.rtt() * 3)).await;
        if received() == before {
            return;
        }
    }
}

/// Connects to whichever address answers first, trying until one does.
async fn dial(host: &str, port: u16, network: &mut watch::Receiver<u32>) -> Result<Connection> {
    let mut addresses: Vec<SocketAddr> =
        tokio::net::lookup_host((host.trim_matches(['[', ']']), port)).await.with_context(|| format!("cannot find {host}"))?.collect();
    // IPv6 and IPv4 in turn, starting with what the system prefers.
    let first_is_v6 = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let mut turns = [0, 0];
    addresses.sort_by_cached_key(|a| {
        let other = usize::from(a.is_ipv6() != first_is_v6);
        turns[other] += 1;
        (turns[other], other)
    });
    let config = quic::client()?;
    let mut attempts = JoinSet::new();
    let mut next = Instant::now();
    for tried in 0.. {
        let address = *addresses.get(tried % addresses.len().max(1)).with_context(|| format!("{host} has no address"))?;
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(next) => break,
                // Another network may do better than the one the last attempt used.
                Ok(()) = network.changed(), if tried > 0 => next = next.min(Instant::now() + SETTLE),
                Some(done) = attempts.join_next() => match done {
                    Ok(Ok(connection)) => return Ok(connection),
                    Ok(Err(e)) => match e {
                        ConnectionError::ConnectionClosed(close) if u64::from(close.error_code) == OTHER_VERSION =>
                            bail!("{host} runs a version of yond that this yon does not understand; update the older one"),
                        ConnectionError::TransportError(e) => bail!("{host} on UDP port {port} does not speak yon: {e}"),
                        _ => {} // the next attempt may do better
                    },
                    Err(e) => return Err(e.into()),
                },
            }
        }
        let any: SocketAddr = if address.is_ipv6() { (Ipv6Addr::UNSPECIFIED, 0).into() } else { (Ipv4Addr::UNSPECIFIED, 0).into() };
        // A new socket each time: a router may have forgotten, or blocked, the old one.
        match quic::client_endpoint(any).map(|e| (e.connect_with(config.clone(), address, SERVER_NAME), e)) {
            Ok((Ok(connecting), endpoint)) => {
                attempts.spawn(async move {
                    let result = tokio::time::timeout(ATTEMPT, connecting).await.unwrap_or(Err(ConnectionError::TimedOut));
                    drop(endpoint);
                    result
                });
            }
            Ok((Err(e), _)) if addresses.len() == 1 => bail!("cannot connect to {address}: {e}"),
            Err(e) if addresses.len() == 1 => bail!("cannot open a UDP socket: {e}"),
            _ => {}
        }
        next = Instant::now() + if tried + 1 < addresses.len() { NEXT_ADDRESS } else { NEXT_ATTEMPT };
    }
    unreachable!("tries for ever")
}

/// Text from the server, made safe for the terminal.
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(500).collect()
}

/// Most time spent telling the server that we leave.
const GOODBYE: Duration = Duration::from_secs(1);
/// Lets the last packets out of the door.
const DOOR: Duration = Duration::from_millis(20);

/// Leaves. The session on the server ends too, unless its program is `done` already; then the
/// `rest` of what it was owed goes first.
pub async fn say_goodbye(connector: tokio::task::JoinHandle<()>, link: Option<&Link>, done: bool, rest: impl Iterator<Item = ToServer>) {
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
    let _ = tokio::time::timeout(GOODBYE, async {
        for message in rest.chain([ToServer::Close]) {
            if link.to_server.send(message).await.is_err() {
                break;
            }
        }
        link.connection.closed().await
    })
    .await;
    link.connection.close(Close::Done.into(), b"");
    tokio::time::sleep(DOOR).await;
}
