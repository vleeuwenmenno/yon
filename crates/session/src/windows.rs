//! How clients, tunnels and the user's SSH agent come to a session on Windows: each through a
//! connection of its own, which has to know the session's secret.

use crate::{LAST_WORDS, serve, tunnel::tunnel};
use std::convert::Infallible;
use std::io::{Result, Write};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, copy_bidirectional};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use yon_local::way::{Purpose, welcome};
use yon_local::{FromSession, MAX_FRAME, Setup, receive, send};
use yon_session::{Account, Session};
use yon_wire::message::{self, ToClient};

/// A program that asks for the agent waits this long for a client that is on its way back.
const COMING_BACK: Duration = Duration::from_secs(10);
/// Connections that have not proved yet that they know the secret.
const MAX_STRANGERS: usize = 64;

/// The connection that waits for a program that wants the agent.
type Idle = watch::Sender<Option<Arc<Mutex<Option<TcpStream>>>>>;

pub async fn run() -> Result<()> {
    let (mut setup, secret): (Setup, [u8; 32]) = receive(&mut std::io::stdin().lock(), MAX_FRAME)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut starter = std::io::stdout().lock();
    send(&mut starter, &listener.local_addr()?.port())?;
    starter.flush()?;
    drop(starter);
    let mut newcomers = accept(listener, secret);

    let agent = setup.start.forward_agent.then(|| Agent::offer(&mut setup.environment)).and_then(Result::ok);
    let account = Account { shell: setup.shell, home: setup.home, environment: setup.environment };
    let session = match Session::start(&account, &setup.start, &setup.greeting, Duration::from_secs(setup.abandoned)) {
        Ok(session) => session,
        Err(e) => {
            let why = ToClient::Failed(format!("cannot start {}: {e}", account.shell.display()));
            while let Ok(Some((mut client, purpose))) = tokio::time::timeout(LAST_WORDS, newcomers.recv()).await {
                if purpose == Purpose::Client {
                    message::send(&mut client, &FromSession::Message(why)).await?;
                    client.shutdown().await?;
                    let _ = tokio::time::timeout(LAST_WORDS, tokio::io::copy(&mut client, &mut tokio::io::sink())).await;
                    break;
                }
            }
            return Ok(());
        }
    };
    let (commands, inbox) = mpsc::channel(256);
    let mut clients = JoinSet::new();
    let ports = Arc::new(setup.ports);
    let idle: Idle = watch::channel(None).0;
    let serve_all = async {
        let mut number = 0;
        while let Some((mut stream, purpose)) = newcomers.recv().await {
            while clients.try_join_next().is_some() {}
            match purpose {
                Purpose::Look => {}
                Purpose::Client => {
                    number += 1;
                    let commands = commands.clone();
                    clients.spawn(async move {
                        let Ok(attach) = message::receive(&mut stream, MAX_FRAME).await else { return };
                        serve(number, attach, stream.into_split(), commands, std::future::pending::<Infallible>()).await;
                    });
                }
                Purpose::Tunnel => {
                    let ports = ports.clone();
                    // They end with the network process, whose end of them closes.
                    clients.spawn(async move { drop(tunnel(stream, ports).await) });
                }
                Purpose::Agent => drop(idle.send_replace(Some(Arc::new(Mutex::new(Some(stream)))))),
            }
        }
    };
    tokio::select! {
        () = session.run(inbox) => {}
        () = serve_all => {}
        () = lend(agent, &idle) => {}
    }
    drop(commands);
    let _ = tokio::time::timeout(LAST_WORDS, async { while clients.join_next().await.is_some() {} }).await;
    Ok(())
}

/// Lets in whoever knows the secret. Others cannot keep them waiting.
fn accept(listener: TcpListener, secret: [u8; 32]) -> mpsc::Receiver<(TcpStream, Purpose)> {
    let (send, newcomers) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut strangers = JoinSet::new();
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            while strangers.try_join_next().is_some() {}
            if strangers.len() >= MAX_STRANGERS {
                continue;
            }
            let send = send.clone();
            strangers.spawn(async move {
                if let Ok(newcomer) = welcome(stream, &secret).await {
                    let _ = send.send(newcomer).await;
                }
            });
        }
    });
    newcomers
}

/// The named pipe where programs find the user's SSH agent. Others on this machine can see that it
/// is there, but not write to it, and so not ask anything.
struct Agent {
    name: String,
    next: NamedPipeServer,
}

impl Agent {
    /// Makes the pipe, and tells programs about it.
    fn offer(environment: &mut Vec<(String, String)>) -> Result<Self> {
        let mut number = [0; 16];
        getrandom::fill(&mut number)?;
        let name = format!(r"\\.\pipe\yon-agent-{:032x}", u128::from_ne_bytes(number));
        let next = ServerOptions::new().first_pipe_instance(true).create(&name)?;
        environment.retain(|(name, _)| !name.eq_ignore_ascii_case("SSH_AUTH_SOCK"));
        environment.push(("SSH_AUTH_SOCK".into(), name.clone()));
        Ok(Self { name, next })
    }
}

/// Connects each program that wants to talk to the agent with the client, which decides what it may
/// ask.
async fn lend(agent: Option<Agent>, idle: &Idle) {
    let Some(mut agent) = agent else { return std::future::pending().await };
    let mut users = JoinSet::new();
    loop {
        if agent.next.connect().await.is_err() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let Ok(next) = ServerOptions::new().create(&agent.name) else { return std::future::pending().await };
        let mut program = std::mem::replace(&mut agent.next, next);
        while users.try_join_next().is_some() {}
        let mut idle = idle.subscribe();
        users.spawn(async move {
            let take = async {
                loop {
                    let place = idle.wait_for(Option::is_some).await.ok()?.clone()?;
                    let stream = place.lock().unwrap_or_else(PoisonError::into_inner).take();
                    if let Some(mut stream) = stream
                        && stream.write_all(&[1]).await.is_ok()
                    {
                        return Some(stream);
                    }
                    // Taken by another program. The network process soon makes the next one.
                    idle.changed().await.ok()?;
                }
            };
            if let Ok(Some(mut client)) = tokio::time::timeout(COMING_BACK, take).await {
                let _ = copy_bidirectional(&mut program, &mut client).await;
            }
        });
    }
}
