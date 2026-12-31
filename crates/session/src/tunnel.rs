//! Tunnels to where this user can reach, and the way back to the user's SSH agent.

use std::fs::DirBuilder;
use std::io::Result;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWriteExt, Interest, copy, copy_bidirectional, sink};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use yon_local::{Ports, receive_file, send_file};
use yon_wire::message::{self, MAX_TUNNEL, Tunnel, TunnelAnswer};

/// The socket on which files are passed to and from the network process, while there is one.
pub type Door = Option<Arc<UnixStream>>;

/// Time for the first message, and for a refusal to be read.
const WORDS: Duration = Duration::from_secs(5);
/// Time for the other end of a tunnel to answer.
const ANSWER: Duration = Duration::from_secs(20);
/// A program that asks for the agent waits this long for a client that is on its way back.
const COMING_BACK: Duration = Duration::from_secs(10);

/// Makes an ordinary socket of a file we were given.
pub fn socket(file: OwnedFd) -> Result<UnixStream> {
    let socket = std::os::unix::net::UnixStream::from(file);
    socket.set_nonblocking(true)?;
    UnixStream::from_std(socket)
}

/// Opens a tunnel for each file that comes through the door. Never ends by itself: when the door
/// closes, the client's last message may still be waiting to be read.
pub async fn open(door: &UnixStream, ports: &Arc<Ports>) -> ! {
    let mut tunnels = JoinSet::new();
    while let Ok(file) = door.async_io(Interest::READABLE, || receive_file(door)).await {
        while tunnels.try_join_next().is_some() {}
        if let Ok(client) = socket(file) {
            tunnels.spawn(tunnel(client, ports.clone()));
        }
    }
    std::future::pending().await
}

async fn tunnel(mut client: UnixStream, ports: Arc<Ports>) -> Result<()> {
    let wanted: Tunnel = tokio::time::timeout(WORDS, message::receive(&mut client, MAX_TUNNEL)).await??;
    match connect(&wanted, &ports).await {
        Ok(mut there) => {
            message::send(&mut client, &TunnelAnswer::Ok(())).await?;
            copy_bidirectional(&mut client, &mut there).await?;
        }
        Err(why) => {
            message::send(&mut client, &TunnelAnswer::Err(why)).await?;
            client.shutdown().await?;
            // Closing with something unread would throw away what we just said.
            let _ = tokio::time::timeout(WORDS, copy(&mut client, &mut sink())).await;
        }
    }
    Ok(())
}

/// Connects as this user, so that the machine's rules for this user hold.
async fn connect(wanted: &Tunnel, ports: &Ports) -> std::result::Result<TcpStream, String> {
    let Tunnel { host, port } = wanted;
    if !ports.allow(host, *port) {
        return Err("tunnels to there are not allowed for this key, or on this server".into());
    }
    match tokio::time::timeout(ANSWER, TcpStream::connect((host.as_str(), *port))).await {
        Ok(Ok(there)) => {
            let _ = there.set_nodelay(true);
            Ok(there)
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("no answer".into()),
    }
}

/// The socket where programs find the user's SSH agent. Its directory is removed when dropped.
pub struct Agent {
    dir: PathBuf,
    listener: UnixListener,
}

impl Agent {
    /// Makes the socket, and tells programs about it.
    pub fn offer(environment: &mut Vec<(String, String)>) -> Result<Self> {
        let runtime = environment.iter().find(|(name, _)| name == "XDG_RUNTIME_DIR").map(|(_, dir)| Path::new(dir)).filter(|d| d.is_dir());
        let mut name = [0; 8];
        getrandom::fill(&mut name)?;
        let dir = runtime.unwrap_or(Path::new("/tmp")).join(format!("yon-agent-{:016x}", u64::from_ne_bytes(name)));
        // Fails if it is there already, so it is ours, and nobody else can enter.
        DirBuilder::new().mode(0o700).create(&dir)?;
        let path = dir.join("socket");
        let agent = Self { listener: UnixListener::bind(&path)?, dir };
        environment.retain(|(name, _)| name != "SSH_AUTH_SOCK");
        environment.push(("SSH_AUTH_SOCK".into(), path.to_string_lossy().into_owned()));
        Ok(agent)
    }
}
impl Drop for Agent {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Passes each program that wants to talk to the agent through the door. The client decides what
/// it may ask.
pub async fn lend(agent: Option<&Agent>, door: watch::Receiver<Door>) {
    let Some(agent) = agent else { return std::future::pending().await };
    let mut waiting = JoinSet::new();
    loop {
        let Ok((program, _)) = agent.listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await; // too many open files
            continue;
        };
        while waiting.try_join_next().is_some() {}
        let mut door = door.clone();
        waiting.spawn(tokio::time::timeout(COMING_BACK, async move {
            let door = door.wait_for(Option::is_some).await.ok()?.clone()?;
            door.async_io(Interest::WRITABLE, || send_file(&*door, &program)).await.ok()
        }));
    }
}
