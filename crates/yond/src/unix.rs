//! How the network process reaches the others on Linux: each passes on open connections.

use crate::server::Logins;
use anyhow::{Context, Result};
use rustix::net::{AddressFamily, SocketFlags, SocketType, sockopt};
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::OwnedFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncWriteExt, Interest};
use tokio::net::UnixStream;
use tokio::signal::unix::{SignalKind, signal};
use yon_local::{LOGIN_SOCKET, ToSession, helper, receive_file, send_file};
use yon_wire::message;
use yon_wire::quic::Close;

/// A login process.
pub type Decider = UnixStream;
/// What a session and we say to each other.
pub type FromSession = tokio::net::unix::OwnedReadHalf;
pub type IntoSession = tokio::net::unix::OwnedWriteHalf;
/// A tunnel, or a program that wants the user's agent.
pub type Stream = UnixStream;

impl Logins {
    /// A new login process, to decide about one connection.
    pub async fn ask(&self) -> Result<Decider> {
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

/// Tells a login process that it can stop, and waits until it has.
pub async fn dismiss(mut decider: Decider) {
    let _ = decider.shutdown().await;
    let _ = tokio::io::copy(&mut decider, &mut tokio::io::sink()).await;
}

fn stream(file: OwnedFd) -> std::io::Result<UnixStream> {
    let socket = std::os::unix::net::UnixStream::from(file);
    socket.set_nonblocking(true)?;
    UnixStream::from_std(socket)
}

/// The way to a session.
pub struct Route(UnixStream);

impl Route {
    /// The login process sends it after its answer.
    pub async fn receive(decider: &mut Decider) -> Result<Self> {
        let session = decider.async_io(Interest::READABLE, || receive_file(&*decider)).await.context("no way to the session")?;
        Ok(Self(stream(session)?))
    }

    /// Greets the session.
    pub async fn attach(self, attach: &ToSession) -> Result<(FromSession, IntoSession, Door)> {
        let mut session = self.0;
        message::send(&mut session, attach).await?;
        let (door, far) = UnixStream::pair()?;
        session.async_io(Interest::WRITABLE, || send_file(&session, &far)).await?;
        let (from, into) = session.into_split();
        Ok((from, into, Door(door)))
    }
}

/// Where tunnels and the user's agent go through. Errors mean that the session is over.
pub struct Door(UnixStream);

impl Door {
    /// Gives the session one end of a new tunnel.
    pub async fn open_tunnel(&self) -> std::io::Result<Stream> {
        let (near, far) = UnixStream::pair()?;
        self.0.async_io(Interest::WRITABLE, || send_file(&self.0, &far)).await?;
        Ok(near)
    }

    /// Waits for a program that wants the agent.
    pub async fn next_agent_user(&self) -> std::io::Result<Stream> {
        loop {
            let program = self.0.async_io(Interest::READABLE, || receive_file(&self.0)).await?;
            // The user may have changed the session, so it can be anything.
            if let Ok(program) = stream(program) {
                return Ok(program);
            }
        }
    }
}

/// Waits until we should stop, and tells why.
pub async fn stop() -> Result<Close> {
    let mut stop = signal(SignalKind::terminate())?;
    let mut machine_stops = signal(SignalKind::user_defined1())?; // see yond.service
    // Sessions run in processes of their own. Tell clients to come back to them, unless the
    // machine takes the sessions down too.
    let why = tokio::select! {
        biased;
        _ = machine_stops.recv() => Close::Stopping,
        _ = stop.recv() => Close::Restarting,
        _ = tokio::signal::ctrl_c() => Close::Restarting,
    };
    // Both can come at the same moment, and then this one counts.
    let machine_stops = tokio::time::timeout(Duration::from_millis(1), machine_stops.recv()).await.is_ok();
    Ok(if machine_stops { Close::Stopping } else { why })
}

/// A socket on an address that may not exist yet: a VPN can come up later than this service.
pub async fn bind(address: SocketAddr, all: &[SocketAddr]) -> Result<UdpSocket> {
    let family = if address.is_ipv6() { AddressFamily::INET6 } else { AddressFamily::INET };
    let socket = rustix::net::socket_with(family, SocketType::DGRAM, SocketFlags::CLOEXEC, None)?;
    if address.is_ipv6() {
        sockopt::set_ipv6_v6only(&socket, all.iter().any(SocketAddr::is_ipv4))?;
        sockopt::set_ipv6_freebind(&socket, true)?;
    } else {
        sockopt::set_ip_freebind(&socket, true)?;
    }
    rustix::net::bind(&socket, &address)?;
    Ok(socket.into())
}

/// Linux keeps the socket when an address goes away and comes back.
pub async fn keep_bound(_: quinn::Endpoint, _: SocketAddr) {}

/// Tells systemd how we are doing, if it asked.
pub fn tell_starter(state: &str) {
    let Some(name) = std::env::var_os("NOTIFY_SOCKET") else { return };
    let address = match name.as_bytes().strip_prefix(b"@") {
        Some(name) => std::os::unix::net::SocketAddr::from_abstract_name(name),
        None => std::os::unix::net::SocketAddr::from_pathname(&name),
    };
    let _ = address.and_then(|a| UnixDatagram::unbound()?.send_to_addr(state.as_bytes(), &a));
}

pub fn state_dir() -> Result<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let home = || std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state"));
    let dir = state.or_else(home).context("HOME is not set")?.join("yon");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    Ok(dir)
}

pub fn user() -> Option<String> {
    std::env::var("USER").ok()
}

/// Whether a file is ours, and others have no access.
pub fn is_private(path: &Path) -> std::io::Result<bool> {
    // The kernel puts our user on sockets that we make.
    let us = sockopt::socket_peercred(UnixDatagram::pair()?.0)?.uid.as_raw();
    Ok(is_private_to(us, &std::fs::metadata(path)?))
}
fn is_private_to(user: u32, file: &std::fs::Metadata) -> bool {
    file.uid() == user && file.mode() & 0o077 == 0
}

/// Options for a file that others can read, or not.
pub fn file_options(is_private: bool) -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.mode(if is_private { 0o600 } else { 0o644 });
    options
}

/// The directory of the system service's settings and host key.
pub fn system_dir() -> PathBuf {
    "/etc/yon".into()
}
/// systemd reads the key for us, because we may not.
pub fn key_dir() -> Result<PathBuf> {
    Ok(std::env::var_os("CREDENTIALS_DIRECTORY").context("systemd starts this; see --help for --user")?.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_file_of_another_user_is_not_ours() {
        let path = std::env::temp_dir().join(format!("yond-private-{}", std::process::id()));
        file_options(true).write(true).create_new(true).open(&path).unwrap();
        let file = std::fs::metadata(&path).unwrap();
        assert!(is_private(&path).unwrap() && is_private_to(file.uid(), &file));
        assert!(!is_private_to(file.uid() + 1, &file));
        std::fs::remove_file(path).unwrap();
    }
}
