//! Tunnels to ports that the server can reach, and lending the user's SSH agent to it.

use crate::connect::{Event, clean};
use crate::style::{Ink, Pen};
use crate::system::{self, AsyncAgent};
use crate::target::Target;
use anyhow::{Context, Result, bail, ensure};
use quinn::{Connection, RecvStream, SendStream};
use std::io::{Error, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use yon_wire::message::{self, MAX_TUNNEL, MAX_TUNNELS, Tunnel, TunnelAnswer};
use yon_wire::quic::{Passed, join};

/// A program that uses a tunnel waits this long for a lost connection to come back.
const COMING_BACK: Duration = Duration::from_secs(30);
/// Longest message to or from an agent.
const MAX_AGENT: usize = 256 << 10;
/// Of the agent protocol: a wish for the list of keys, one for a signature, and a refusal.
const LIST: u8 = 11;
const SIGN: u8 = 13;
const FAILURE: u8 = 5;

/// What the user sees of all tunnels.
#[derive(Default)]
pub struct Numbers {
    /// One for each `-L`.
    pub ports: Vec<Port>,
    /// Tunnels that the server has not answered yet.
    pub waiting: AtomicUsize,
}

/// A port here that leads somewhere, and what went through it.
#[derive(Default)]
pub struct Port {
    /// As the user gave it: with an address if there was one.
    pub name: String,
    pub number: u16,
    pub to: String,
    pub passed: Passed,
    /// Connections through it at the moment, and all there have been.
    pub open: AtomicU64,
    pub opened: AtomicU64,
}

/// One `-L`.
#[derive(Debug, PartialEq, Eq)]
struct Rule {
    name: String,
    listen: Vec<SocketAddr>,
    to: Tunnel,
}

/// What to pass on. The ports are open from the start, so that a port in use is an error at once.
#[derive(Default)]
pub struct Forward {
    listeners: Vec<(std::net::TcpListener, usize, Tunnel)>,
    /// The agent to lend.
    pub agent: Option<PathBuf>,
    pub numbers: Arc<Numbers>,
}

impl Forward {
    pub fn open(target: &Target, rules: &[String]) -> Result<Self> {
        let (mut listeners, mut ports) = (Vec::new(), Vec::new());
        for text in rules {
            let rule = Rule::parse(text).with_context(|| format!("-L {text}"))?;
            for (n, address) in rule.listen.iter().enumerate() {
                match std::net::TcpListener::bind(address).and_then(|l| l.set_nonblocking(true).map(|()| l)) {
                    Ok(listener) => listeners.push((listener, ports.len(), rule.to.clone())),
                    // The second is the same place in IPv6, which not every machine has.
                    Err(e) if n > 0 && e.kind() != ErrorKind::AddrInUse => {}
                    Err(e) => return Err(e).with_context(|| format!("cannot listen on {address}")),
                }
            }
            ports.push(Port { number: rule.listen[0].port(), to: format!("{}:{}", rule.to.host, rule.to.port), name: rule.name, ..Port::default() });
        }
        let agent = target.agent.clone().filter(|_| target.forward_agent);
        ensure!(agent.is_some() || !target.forward_agent, "there is no SSH agent here to forward: SSH_AUTH_SOCK is not set");
        Ok(Self { listeners, agent, numbers: Arc::new(Numbers { ports, ..Numbers::default() }) })
    }

    /// Tells where the tunnels are.
    pub fn describe(&self, pen: Pen) -> String {
        let width = self.numbers.ports.iter().map(|p| p.name.len()).max().unwrap_or(0);
        let mut text = String::new();
        for port in &self.numbers.ports {
            let name = format!("{:<width$}", port.name);
            text += &format!("  port {} {} {}\n", pen.paint(Ink::Name, name), pen.paint(Ink::Quiet, "→"), pen.paint(Ink::Strong, &port.to));
        }
        text + &pen.paint(Ink::Quiet, "  Ctrl-C closes, yon stat shows the traffic")
    }

    /// Serves the ports, over whatever connection there is at the moment, until dropped.
    pub fn start(&mut self, connection: &watch::Sender<Option<Connection>>, events: &mpsc::Sender<Event>) -> Result<JoinSet<()>> {
        let mut tasks = JoinSet::new();
        let slots = Arc::new(Semaphore::new(MAX_TUNNELS as usize));
        for (listener, port, to) in self.listeners.drain(..) {
            let listener = TcpListener::from_std(listener)?;
            tasks.spawn(listen(listener, port, to, connection.subscribe(), self.numbers.clone(), events.clone(), slots.clone()));
        }
        Ok(tasks)
    }
}

impl Rule {
    /// `[ADDRESS:]PORT:HOST:HOSTPORT` as in SSH, or only `PORT` for the same port of the server.
    fn parse(text: &str) -> Result<Self> {
        let parts = split(text);
        let (address, port, host, host_port) = match parts[..] {
            [port] => (None, port, "localhost", port),
            [port, host, host_port] => (None, port, host, host_port),
            [address, port, host, host_port] => (Some(address), port, host, host_port),
            _ => bail!("use [ADDRESS:]PORT:HOST:HOSTPORT, with brackets around an address of IPv6"),
        };
        let number = |port: &str| port.parse::<u16>().ok().filter(|p| *p > 0).with_context(|| format!("{port:?} is not a port"));
        let (port, host_port) = (number(port)?, number(host_port)?);
        ensure!(!host.is_empty() && host.len() < 256, "the host is missing or too long");
        let ips: Vec<IpAddr> = match address {
            None | Some("localhost") => vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()],
            Some("" | "*") => vec![Ipv4Addr::UNSPECIFIED.into(), Ipv6Addr::UNSPECIFIED.into()],
            Some(ip) => vec![ip.parse().with_context(|| format!("{ip:?} is not an address of this machine"))?],
        };
        let name = address.map_or(port.to_string(), |a| format!("{a}:{port}"));
        Ok(Self { name, listen: ips.into_iter().map(|ip| (ip, port).into()).collect(), to: Tunnel { host: host.into(), port: host_port } })
    }
}

/// Splits at colons outside brackets, and removes the brackets.
fn split(text: &str) -> Vec<&str> {
    let (mut parts, mut from, mut inside) = (Vec::new(), 0, false);
    for (i, c) in text.char_indices().chain([(text.len(), ':')]) {
        match c {
            '[' => inside = true,
            ']' => inside = false,
            ':' if !inside || i == text.len() => {
                let part = &text[from..i];
                parts.push(part.strip_prefix('[').and_then(|p| p.strip_suffix(']')).unwrap_or(part));
                from = i + 1;
            }
            _ => {}
        }
    }
    parts
}

async fn listen(
    listener: TcpListener,
    port: usize,
    to: Tunnel,
    connection: watch::Receiver<Option<Connection>>,
    numbers: Arc<Numbers>,
    events: mpsc::Sender<Event>,
    slots: Arc<Semaphore>,
) {
    let mut tunnels = JoinSet::new();
    loop {
        let Ok((socket, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await; // too many open files, or the program left already
            continue;
        };
        // An idle listener must not reserve a place. At most one extra socket waits per listener.
        let Ok(slot) = slots.clone().acquire_owned().await else { return };
        while tunnels.try_join_next().is_some() {}
        let work = tunnel(socket, port, to.clone(), connection.clone(), numbers.clone(), events.clone());
        tunnels.spawn(async move {
            let _slot = slot;
            work.await
        });
    }
}

/// Counts a connection, until dropped.
struct Open<'a>(&'a AtomicU64);
impl<'a> Open<'a> {
    fn new(count: &'a AtomicU64) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count)
    }
}
impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Counts a tunnel without an answer, until dropped.
struct Waiting(Arc<Numbers>);
impl Waiting {
    fn new(numbers: &Arc<Numbers>) -> Self {
        numbers.waiting.fetch_add(1, Ordering::Relaxed);
        Self(numbers.clone())
    }
}
impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn tunnel(
    mut socket: TcpStream,
    port: usize,
    to: Tunnel,
    mut connection: watch::Receiver<Option<Connection>>,
    numbers: Arc<Numbers>,
    events: mpsc::Sender<Event>,
) {
    let _ = socket.set_nodelay(true);
    let port = &numbers.ports[port];
    let _open = Open::new(&port.open);
    port.opened.fetch_add(1, Ordering::Relaxed);
    let mut refusal = None;
    let result = async {
        let connection = tokio::time::timeout(COMING_BACK, connection.wait_for(Option::is_some)).await?.ok().and_then(|c| c.clone());
        let (mut send, receive) = connection.ok_or(ErrorKind::NotConnected)?.open_bi().await?;
        let waiting = Waiting::new(&numbers);
        message::send(&mut send, &to).await?;
        // What the program says goes along at once, which saves a round trip.
        join(&mut socket, (send, receive), &port.passed, async |receive| {
            let answer: TunnelAnswer = message::receive(receive, MAX_TUNNEL).await?;
            drop(waiting);
            answer.map_err(|why| Error::other(refusal.insert(why).clone()))
        })
        .await
    };
    let result: std::io::Result<()> = result.await;
    if result.is_err() {
        // Not a normal end: the program must not take half a file for a whole one.
        let _ = socket.set_zero_linger();
    }
    if let Some(why) = refusal {
        let _ = events.send(Event::Notice(format!("no tunnel to {}:{}: {}", to.host, to.port, clean(&why)))).await;
    }
}

/// Lets programs on the server use the agent, for as long as this connection lasts.
pub async fn lend(connection: Connection, agent: PathBuf, server: String, events: mpsc::Sender<Event>) {
    let mut users = JoinSet::new();
    while let Ok(stream) = connection.accept_bi().await {
        while users.try_join_next().is_some() {}
        users.spawn(serve(stream, agent.clone(), server.clone(), events.clone()));
    }
}

/// Passes on wishes for the list of keys and for signatures. A server gets no more than that: not
/// to add or remove keys, nor to lock the agent.
async fn serve((mut send, mut receive): (SendStream, RecvStream), path: PathBuf, server: String, events: mpsc::Sender<Event>) {
    let mut agent = None;
    while let Ok(wish) = message::receive_bytes(&mut receive, MAX_AGENT).await {
        let mut answer = vec![FAILURE];
        if matches!(wish.first(), Some(&(LIST | SIGN))) {
            if wish[0] == SIGN {
                let _ = events.send(Event::Notice(format!("{server} asks your SSH agent for a signature"))).await;
            }
            match ask(&mut agent, &path, &wish).await {
                Ok(given) => answer = given,
                Err(_) => agent = None,
            }
        }
        if send.write_all(&framed(&answer)).await.is_err() {
            return;
        }
    }
}

async fn ask(agent: &mut Option<AsyncAgent>, path: &Path, wish: &[u8]) -> std::io::Result<Vec<u8>> {
    let agent = match agent {
        Some(agent) => agent,
        None => agent.insert(system::open_agent_async(path).await?),
    };
    tokio::io::AsyncWriteExt::write_all(agent, &framed(wish)).await?;
    message::receive_bytes(agent, MAX_AGENT).await
}

fn framed(contents: &[u8]) -> Vec<u8> {
    [&(contents.len() as u32).to_be_bytes()[..], contents].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disconnected_tunnels_share_a_limit() {
        let slots = Arc::new(Semaphore::new(1));
        let (connection, _) = watch::channel(None);
        let (events, _) = mpsc::channel(1);
        let numbers = Arc::new(Numbers { ports: vec![Port::default()], ..Numbers::default() });
        let mut jobs = JoinSet::new();
        let mut sockets = Vec::new();
        for _ in 0..2 {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            sockets.push(TcpStream::connect(listener.local_addr().unwrap()).await.unwrap());
            jobs.spawn(listen(listener, 0, Rule::parse("8080").unwrap().to, connection.subscribe(), numbers.clone(), events.clone(), slots.clone()));
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while numbers.ports[0].open.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(slots.available_permits(), 0);
        assert_eq!(numbers.ports[0].open.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn rules_are_read_as_ssh_does() {
        let parse = |text: &str| Rule::parse(text).ok().map(|r| (r.listen.iter().map(ToString::to_string).collect::<Vec<_>>().join(" "), r.to.host, r.to.port));
        for (text, listen, host, port) in [
            ("8080:localhost:80", "127.0.0.1:8080 [::1]:8080", "localhost", 80),
            ("8080", "127.0.0.1:8080 [::1]:8080", "localhost", 8080),
            ("*:8080:db:5432", "0.0.0.0:8080 [::]:8080", "db", 5432),
            (":8080:db:5432", "0.0.0.0:8080 [::]:8080", "db", 5432),
            ("10.0.0.1:8080:[fd00::1]:80", "10.0.0.1:8080", "fd00::1", 80),
            ("[::1]:8080:db:80", "[::1]:8080", "db", 80),
        ] {
            assert_eq!(parse(text), Some((listen.into(), host.into(), port)), "{text}");
        }
        for wrong in ["", "x", "0", "8080:80", "8080::80", "8080:db:0", "8080:db:99999", "::1:8080:db:80", "here:8080:db:80", "8080:/run/socket", "a:b:c:d:e"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }
}
