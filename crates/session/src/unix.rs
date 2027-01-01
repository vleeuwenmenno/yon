//! How clients, tunnels and the user's SSH agent come to a session on Linux: through sockets that
//! are passed on by the network process.

use crate::{LAST_WORDS, serve, tunnel::tunnel};
use std::convert::Infallible;
use std::fs::DirBuilder;
use std::io::Result;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWriteExt, Interest};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use yon_local::{FromSession, MAX_FRAME, Ports, Setup, receive_file, send_file};
use yon_session::{Account, Command, Session};
use yon_wire::message::{self, MAX_AGENT_USERS, ToClient};

/// The socket on which files are passed to and from the network process, while there is one.
type Door = Option<Arc<UnixStream>>;

/// A program that asks for the agent waits this long for a client that is on its way back.
const COMING_BACK: Duration = Duration::from_secs(10);

pub async fn run() -> Result<()> {
    let listener = std::os::unix::net::UnixListener::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    listener.set_nonblocking(true)?;
    let listener = UnixListener::from_std(listener)?;
    let (mut first, _) = listener.accept().await?;
    let mut setup: Setup = message::receive(&mut first, MAX_FRAME).await?;
    let agent = setup.start.forward_agent.then(|| Agent::offer(&mut setup.environment)).and_then(Result::ok);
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
    clients.spawn(attend(1, first, commands.clone(), ports.clone(), doors.clone()));
    let accept = async {
        for number in 2.. {
            let Ok((next, _)) = listener.accept().await else { return };
            clients.spawn(attend(number, next, commands.clone(), ports.clone(), doors.clone()));
            while clients.try_join_next().is_some() {}
        }
    };
    tokio::select! {
        () = session.run(inbox) => {}
        () = accept => {}
        () = lend(agent.as_ref(), door) => {}
    }
    drop(commands);
    let _ = tokio::time::timeout(LAST_WORDS, async { while clients.join_next().await.is_some() {} }).await;
    Ok(())
}

async fn attend(number: u64, mut socket: UnixStream, session: mpsc::Sender<Command>, ports: Arc<Ports>, doors: watch::Sender<Door>) {
    let Ok(attach) = message::receive(&mut socket, MAX_FRAME).await else { return };
    // Nothing has read ahead, so the next byte still has the file with it.
    let Ok(door) = socket.async_io(Interest::READABLE, || receive_file(&socket)).await else { return };
    let Ok(door) = self::socket(door).map(Arc::new) else { return };
    doors.send_replace(Some(door.clone()));
    serve(number, attach, socket.into_split(), session, open(&door, &ports)).await;
    // Unless a newer connection has taken its place.
    doors.send_if_modified(|now| now.take_if(|now| Arc::ptr_eq(now, &door)).is_some());
}

/// Makes an ordinary socket of a file we were given.
fn socket(file: OwnedFd) -> Result<UnixStream> {
    let socket = std::os::unix::net::UnixStream::from(file);
    socket.set_nonblocking(true)?;
    UnixStream::from_std(socket)
}

/// Opens a tunnel for each file that comes through the door. Never ends by itself: when the door
/// closes, the client's last message may still be waiting to be read.
async fn open(door: &UnixStream, ports: &Arc<Ports>) -> Infallible {
    let mut tunnels = JoinSet::new();
    while let Ok(file) = door.async_io(Interest::READABLE, || receive_file(door)).await {
        while tunnels.try_join_next().is_some() {}
        if let Ok(client) = socket(file) {
            tunnels.spawn(tunnel(client, ports.clone()));
        }
    }
    std::future::pending().await
}

/// The socket where programs find the user's SSH agent. Its directory is removed when dropped.
struct Agent {
    dir: PathBuf,
    listener: UnixListener,
}

impl Agent {
    /// Makes the socket, and tells programs about it.
    fn offer(environment: &mut Vec<(String, String)>) -> Result<Self> {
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
async fn lend(agent: Option<&Agent>, door: watch::Receiver<Door>) {
    let Some(agent) = agent else { return std::future::pending().await };
    let mut waiting = JoinSet::new();
    loop {
        let Ok((program, _)) = agent.listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await; // too many open files
            continue;
        };
        while waiting.try_join_next().is_some() {}
        if waiting.len() >= MAX_AGENT_USERS as usize {
            if door.borrow().is_none() {
                continue;
            }
            waiting.join_next().await;
        }
        let mut door = door.clone();
        waiting.spawn(tokio::time::timeout(COMING_BACK, async move {
            let door = door.wait_for(Option::is_some).await.ok()?.clone()?;
            door.async_io(Interest::WRITABLE, || send_file(&*door, &program)).await.ok()
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn only_eight_programs_can_wait_for_the_agent_to_return() {
        let agent = Agent::offer(&mut Vec::new()).unwrap();
        let (doors, door) = watch::channel(None);
        let check = async {
            let mut programs = Vec::new();
            for _ in 0..=MAX_AGENT_USERS {
                programs.push(UnixStream::connect(agent.dir.join("socket")).await.unwrap());
            }
            assert_eq!(programs.last_mut().unwrap().read(&mut [0]).await.unwrap(), 0);
            let (send, receive) = UnixStream::pair().unwrap();
            doors.send_replace(Some(Arc::new(send)));
            for _ in 0..MAX_AGENT_USERS {
                receive.async_io(Interest::READABLE, || receive_file(&receive)).await.unwrap();
            }
            // With a client attached, backpressure a burst instead of dropping it.
            let mut burst = Vec::new();
            for _ in 0..2 * MAX_AGENT_USERS {
                burst.push(std::os::unix::net::UnixStream::connect(agent.dir.join("socket")).unwrap());
            }
            for _ in 0..2 * MAX_AGENT_USERS {
                receive.async_io(Interest::READABLE, || receive_file(&receive)).await.unwrap();
            }
        };
        tokio::select! {
            () = lend(Some(&agent), door) => panic!("agent stopped"),
            done = tokio::time::timeout(Duration::from_secs(3), check) => done.unwrap(),
        }
    }
}
