//! How the network process reaches the others on Windows: it connects to a session itself, and
//! shows that it knows its secret.

use crate::server::Logins;
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::OnceLock;
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::watch;
use windows_service::service::{ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use yon_local::way::{self, Purpose, Way};
use yon_local::{LOGIN_SOCKET, MAX_LOGIN, ToSession, helper, log};
use yon_wire::message;
use yon_wire::quic::Close;

/// Not ended by Ctrl-C in our window, nor by closing it.
const DETACHED_PROCESS: u32 = 0x8;
/// Of a named pipe: all its places are taken, or the service has just started.
const PIPE_BUSY: i32 = 231;
const NOT_FOUND: i32 = 2;
/// How often to look whether an address is there.
const LOOK: Duration = Duration::from_secs(3);

/// A login process.
pub enum Decider {
    /// Started by the login service.
    Service(NamedPipeClient),
    /// Started by us: its standard output and input.
    Own(ChildStdout, Option<ChildStdin>),
}

impl AsyncRead for Decider {
    fn poll_read(self: Pin<&mut Self>, context: &mut TaskContext<'_>, buffer: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Service(pipe) => Pin::new(pipe).poll_read(context, buffer),
            Self::Own(output, _) => Pin::new(output).poll_read(context, buffer),
        }
    }
}
impl AsyncWrite for Decider {
    fn poll_write(self: Pin<&mut Self>, context: &mut TaskContext<'_>, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Service(pipe) => Pin::new(pipe).poll_write(context, bytes),
            Self::Own(_, Some(input)) => Pin::new(input).poll_write(context, bytes),
            Self::Own(_, None) => Poll::Ready(Err(ErrorKind::BrokenPipe.into())),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, context: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Service(pipe) => Pin::new(pipe).poll_flush(context),
            Self::Own(_, Some(input)) => Pin::new(input).poll_flush(context),
            Self::Own(_, None) => Poll::Ready(Ok(())),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, context: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        self.poll_flush(context)
    }
}

/// Connects to the login service. All its pipes may be taken for a moment.
async fn open_pipe() -> std::io::Result<NamedPipeClient> {
    for _ in 0..200 {
        match ClientOptions::new().open(LOGIN_SOCKET) {
            Err(e) if matches!(e.raw_os_error(), Some(PIPE_BUSY | NOT_FOUND)) => tokio::time::sleep(Duration::from_millis(25)).await,
            result => return result,
        }
    }
    Err(ErrorKind::TimedOut.into())
}
/// What a session and we say to each other.
pub type FromSession = tokio::net::tcp::OwnedReadHalf;
pub type IntoSession = tokio::net::tcp::OwnedWriteHalf;
/// A tunnel, or a program that wants the user's agent.
pub type Stream = TcpStream;

impl Logins {
    /// A new login process, to decide about one connection.
    pub async fn ask(&self) -> Result<Decider> {
        let Self::Own(arguments) = self else { return Ok(Decider::Service(open_pipe().await.context(LOGIN_SOCKET)?)) };
        let mut command = tokio::process::Command::new(helper("yond-login")?);
        command.args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).creation_flags(DETACHED_PROCESS);
        let mut child = command.spawn().context("cannot start yond-login")?;
        let ends = child.stdout.take().zip(child.stdin.take()).context("no way to yond-login")?;
        Ok(Decider::Own(ends.0, Some(ends.1)))
    }
}

/// Tells a login process that it can stop, and waits until it has.
pub async fn dismiss(decider: Decider) {
    // Closing its input ends it. A pipe can only be closed as a whole.
    if let Decider::Own(mut output, input) = decider {
        drop(input);
        let _ = tokio::io::copy(&mut output, &mut tokio::io::sink()).await;
    }
}

/// The way to a session.
pub struct Route(Way);

impl Route {
    /// The login process sends it after its answer.
    pub async fn receive(decider: &mut Decider) -> Result<Self> {
        Ok(Self(message::receive(decider, MAX_LOGIN).await.context("no way to the session")?))
    }

    /// Greets the session.
    pub async fn attach(self, attach: &ToSession) -> Result<(FromSession, IntoSession, Door)> {
        let mut session = way::connect(&self.0, Purpose::Client).await.context("connecting to the session")?;
        message::send(&mut session, attach).await?;
        let (from, into) = session.into_split();
        Ok((from, into, Door(self.0)))
    }
}

/// Where tunnels and the user's agent go through. Errors mean that the session is over.
pub struct Door(Way);

impl Door {
    pub async fn open_tunnel(&self) -> std::io::Result<Stream> {
        way::connect(&self.0, Purpose::Tunnel).await
    }

    /// Waits for a program that wants the agent.
    pub async fn next_agent_user(&self) -> std::io::Result<Stream> {
        let mut waiting = way::connect(&self.0, Purpose::Agent).await?;
        waiting.read_u8().await?;
        Ok(waiting)
    }
}

/// Waits until we should stop, and tells why.
pub async fn stop() -> Result<Close> {
    let (mut shutdown, mut close, mut ctrl_break) =
        (tokio::signal::windows::ctrl_shutdown()?, tokio::signal::windows::ctrl_close()?, tokio::signal::windows::ctrl_break()?);
    // A service hears it in another way.
    let mut service = WHY.get_or_init(|| watch::channel(None).0).subscribe();
    let mut told = async || service.wait_for(Option::is_some).await.ok().and_then(|why| *why).unwrap_or(Close::Restarting);
    Ok(tokio::select! {
        biased;
        why = told() => why,
        _ = shutdown.recv() => Close::Stopping,
        _ = close.recv() => Close::Restarting,
        _ = ctrl_break.recv() => Close::Restarting,
        _ = tokio::signal::ctrl_c() => Close::Restarting,
    })
}

/// A socket on an address that may not exist yet: a VPN can come up later than this service.
pub async fn bind(address: SocketAddr, _: &[SocketAddr]) -> Result<UdpSocket> {
    let mut is_told = false;
    loop {
        match UdpSocket::bind(address) {
            Err(e) if e.kind() == ErrorKind::AddrNotAvailable => {
                if !std::mem::replace(&mut is_told, true) {
                    log(&format!("{address} is not there yet; waiting for it"));
                }
                tokio::time::sleep(LOOK).await;
            }
            result => return Ok(result?),
        }
    }
}

/// When an address goes away and comes back, as with a VPN, Windows does not give a socket its
/// address back.
pub async fn keep_bound(endpoint: quinn::Endpoint, address: SocketAddr) {
    let mut is_gone = false;
    loop {
        tokio::time::sleep(LOOK).await;
        // Port 0 is any that is free: this asks only about the address.
        let is_there = UdpSocket::bind((address.ip(), 0)).is_ok();
        if is_there && is_gone {
            let Ok(socket) = UdpSocket::bind(address) else { continue };
            let _ = endpoint.rebind(socket);
        }
        is_gone = !is_there;
    }
}

pub fn tell_starter(_: &str) {}

pub fn state_dir() -> Result<PathBuf> {
    let state = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|p| p.is_absolute());
    let dir = state.context("LOCALAPPDATA is not set")?.join("yon");
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    Ok(dir)
}

pub fn user() -> Option<String> {
    std::env::var("USERNAME").ok()
}

/// It is where Windows lets only the user in.
pub fn is_private(_: &Path) -> std::io::Result<bool> {
    Ok(true)
}

pub fn file_options(_: bool) -> std::fs::OpenOptions {
    std::fs::OpenOptions::new()
}

pub use yon_local::system_dir;

pub fn key_dir() -> Result<PathBuf> {
    Ok(system_dir())
}

/// Lets the login program, which has what it takes, install or remove the services.
pub fn installer(arguments: &[String], success: &str) -> Result<String> {
    let status = std::process::Command::new(helper("yond-login")?).args(arguments).status().context("cannot run yond-login")?;
    if !status.success() {
        std::process::exit(1); // it has told why
    }
    Ok(success.into())
}

const SERVICE: &str = "yond";
/// Set when Windows wants the service to stop, and why.
static WHY: OnceLock<watch::Sender<Option<Close>>> = OnceLock::new();

windows_service::define_windows_service!(service_main, serve_as_service);

/// Hands this process to Windows, which then calls `serve_as_service`.
pub fn run_service() -> Result<()> {
    windows_service::service_dispatcher::start(SERVICE, service_main).context("Windows starts this; see --help")
}

fn serve_as_service(_: Vec<OsString>) {
    let status = |state, accepted, code| ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accepted,
        exit_code: ServiceExitCode::Win32(code),
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    };
    let _ = yon_local::log_to(&system_dir().join(r"log\yond.log"));
    let why = WHY.get_or_init(|| watch::channel(None).0);
    let control = service_control_handler::register(SERVICE, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            why.send_replace(Some(if matches!(control, ServiceControl::Shutdown) { Close::Stopping } else { Close::Restarting }));
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    });
    let Ok(control) = control else { return };
    let _ = control.set_service_status(status(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN, 0));
    let result = crate::perform(crate::Task::System);
    if let Err(e) = &result {
        log(&format!("yond: {e:#}"));
    }
    let _ = control.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty(), result.is_err().into()));
}
