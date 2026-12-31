//! The yon server: the process that faces the network.

mod server;

use anyhow::{Context, Result, bail, ensure};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::Ed25519KeyPair;
use rustix::net::{AddressFamily, SocketFlags, SocketType, sockopt};
use server::{Logins, Server};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::net::{SocketAddr, UdpSocket};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};
use yon_local::{Settings, address, log};
use yon_wire::proof::HostKey;
use yon_wire::quic::{self, Close};

/// Used without root, which port 444 needs.
const USER_PORT: u16 = 4440;
/// The directory of the system service's settings and host key.
const SYSTEM: &str = "/etc/yon";
/// Time to tell clients that the server stops.
const GOODBYE: Duration = Duration::from_secs(1);
const HELP: &str = "\
The yon server.

usage: yond                    the system service, for all accounts; systemd starts it
       yond --user --listen ADDRESS[:PORT]... [--authorized-keys FILE]...
       yond --make-host-key    make /etc/yon/host_key, unless it exists

  --user                    serve only the account that starts it, without root
  --listen ADDRESS[:PORT]   where to listen; the port is 4440 unless given. Name both the IPv4
                            and IPv6 address if a server has both
  --authorized-keys FILE    who may log in, besides ~/.ssh/authorized_keys

The settings of the system service are in /etc/yon/yond.toml. Until yon has been reviewed,
listen on a private network only, such as a VPN.";

enum Task {
    System,
    User { listen: Vec<SocketAddr>, authorized_keys: Vec<PathBuf> },
    MakeHostKey,
    Print(String),
}

fn main() {
    if let Err(e) = run() {
        log(&format!("yond: {e:#}"));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match task()? {
        Task::Print(text) => println!("{text}"),
        Task::MakeHostKey => {
            let (_, host) = quic::server(&host_key(Path::new(SYSTEM))?)?;
            log(&format!("host key {}", host.fingerprint()));
        }
        Task::System => {
            let settings = Settings::read(Path::new(Settings::FILE))?;
            let listen = settings.addresses()?;
            ensure!(!listen.is_empty(), "say where to listen in {}", Settings::FILE);
            // systemd reads the key for us, because we may not.
            let dir = std::env::var_os("CREDENTIALS_DIRECTORY").context("systemd starts this; see --help for --user")?;
            let key = std::fs::read(Path::new(&dir).join("host_key")).context("host key")?;
            serve("all accounts", &key, &listen, Logins::System)?;
        }
        Task::User { listen, authorized_keys } => {
            let dir = state_dir()?;
            let key = host_key(&dir)?;
            let mut arguments = vec!["--user".into(), "--host-key".into(), dir.join("host_key.pub").into()];
            for file in authorized_keys {
                arguments.extend(["--authorized-keys".into(), std::path::absolute(file)?.into()]);
            }
            serve(&std::env::var("USER").unwrap_or_else(|_| "one account".into()), &key, &listen, Logins::Own(arguments))?;
        }
    }
    Ok(())
}

fn serve(whom: &str, key: &[u8], listen: &[SocketAddr], logins: Logins) -> Result<()> {
    let (config, host) = quic::server(key)?;
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(async {
        let server = Server::new(logins);
        let mut endpoints = Vec::new();
        for address in listen {
            let socket = bind(*address, listen).with_context(|| format!("cannot listen on {address}"))?;
            let endpoint = quinn::Endpoint::new(quic::endpoint(key)?, Some(config.clone()), socket, Arc::new(quinn::TokioRuntime))?;
            log(&format!("serving {whom} on UDP {}, key {}", endpoint.local_addr()?, host.fingerprint()));
            tokio::spawn(server.clone().serve(endpoint.clone()));
            endpoints.push(endpoint);
        }
        tell_systemd("READY=1");
        let mut stop = signal(SignalKind::terminate())?;
        let mut machine_stops = signal(SignalKind::user_defined1())?; // see yond.service
        // Sessions run in processes of their own. Tell clients to come back to them, unless the
        // machine takes the sessions down too.
        let mut why = tokio::select! {
            biased;
            _ = machine_stops.recv() => Close::Stopping,
            _ = stop.recv() => Close::Restarting,
            _ = tokio::signal::ctrl_c() => Close::Restarting,
        };
        // Both can come at the same moment, and then this one counts.
        if tokio::time::timeout(Duration::from_millis(1), machine_stops.recv()).await.is_ok() {
            why = Close::Stopping;
        }
        for endpoint in &endpoints {
            endpoint.close(why.into(), b"");
        }
        let _ = tokio::time::timeout(GOODBYE, async {
            for endpoint in &endpoints {
                endpoint.wait_idle().await;
            }
        })
        .await;
        Ok(())
    })
}

/// A socket on an address that may not exist yet: a VPN can come up later than this service.
fn bind(address: SocketAddr, all: &[SocketAddr]) -> Result<UdpSocket> {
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

/// Tells systemd how we are doing, if it asked.
fn tell_systemd(state: &str) {
    let Some(name) = std::env::var_os("NOTIFY_SOCKET") else { return };
    let address = match name.as_bytes().strip_prefix(b"@") {
        Some(name) => std::os::unix::net::SocketAddr::from_abstract_name(name),
        None => std::os::unix::net::SocketAddr::from_pathname(&name),
    };
    let _ = address.and_then(|a| UnixDatagram::unbound()?.send_to_addr(state.as_bytes(), &a));
}

fn task() -> Result<Task> {
    use lexopt::prelude::*;
    let (mut user, mut listen, mut authorized_keys) = (false, Vec::new(), Vec::new());
    let mut parser = lexopt::Parser::from_env();
    while let Some(arg) = parser.next()? {
        match arg {
            Long("user") => user = true,
            Long("listen") => listen.push(parser.value()?.parse_with(|a| address(a, USER_PORT))?),
            Long("authorized-keys") => authorized_keys.push(parser.value()?.into()),
            Long("make-host-key") => return Ok(Task::MakeHostKey),
            Short('h') | Long("help") => return Ok(Task::Print(HELP.into())),
            Short('V') | Long("version") => return Ok(Task::Print(format!("yond {}", env!("CARGO_PKG_VERSION")))),
            _ => return Err(arg.unexpected().into()),
        }
    }
    match (user, listen.is_empty()) {
        (true, false) => Ok(Task::User { listen, authorized_keys }),
        (true, true) => bail!("say where to listen with --listen; see --help"),
        (false, true) if authorized_keys.is_empty() => Ok(Task::System),
        (false, _) => bail!("the system service has its settings in {}; see --help", Settings::FILE),
    }
}

fn state_dir() -> Result<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let home = || std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state"));
    let dir = state.or_else(home).context("HOME is not set")?.join("yon");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    Ok(dir)
}

/// The server's identity, made the first time. The public half is next to it, for the login
/// process and for `ssh-keygen -l`.
fn host_key(dir: &Path) -> Result<Vec<u8>> {
    let path = dir.join("host_key");
    let context = || format!("host key {}", path.display());
    let key = match std::fs::read(&path) {
        Ok(key) => {
            if std::fs::metadata(&path)?.permissions().mode() & 0o077 != 0 {
                bail!("{}: others can read it; it must be private", context());
            }
            key
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())?.as_ref().to_vec();
            write_whole(&path, &key, 0o600).with_context(context)?;
            key
        }
        Err(e) => return Err(e).with_context(context),
    };
    let (_, host): (_, HostKey) = quic::server(&key).with_context(context)?;
    write_whole(&dir.join("host_key.pub"), format!("{}\n", host.to_openssh()).as_bytes(), 0o644).with_context(context)?;
    Ok(key)
}

/// Writes a file so that it is complete, or not there at all.
fn write_whole(path: &Path, contents: &[u8], mode: u32) -> std::io::Result<()> {
    let new = path.with_extension(format!("new-{}", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&new)?;
    file.write_all(contents)?;
    file.sync_all()?;
    std::fs::rename(&new, path)
}
