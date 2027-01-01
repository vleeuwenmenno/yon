//! The yon server: the process that faces the network.

mod server;
#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

use anyhow::{Context, Result, bail, ensure};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::Ed25519KeyPair;
use server::{Logins, Server};
use std::io::{ErrorKind, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use yon_local::{Settings, address, log};
use yon_wire::proof::HostKey;
use yon_wire::quic::{self, Close};

/// Used without root, which port 444 needs.
const USER_PORT: u16 = 4440;
/// Time to tell clients that the server stops.
const GOODBYE: Duration = Duration::from_secs(1);
#[cfg(unix)]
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

#[cfg(windows)]
const HELP: &str = "\
The yon server.

usage: yond --install --listen ADDRESS[:PORT]...
       yond --uninstall
       yond --allow-administrator KEY
       yond --user --listen ADDRESS[:PORT]... [--authorized-keys FILE]...

  --install                 make it a service of this machine, for all its accounts, or update
                            that. Run it as administrator
  --uninstall               remove the service, but not its settings and keys
  --allow-administrator KEY let this public key in with all rights of an administrator. A key in a
                            user's own folder gives ordinary rights, also to administrators
  --user                    serve only the account that starts it, until it is stopped
  --listen ADDRESS[:PORT]   where to listen; the port is 444 for the service, or else 4440. Name
                            both the IPv4 and IPv6 address if this machine has both. An update keeps
                            the addresses in the settings, and refuses others
  --authorized-keys FILE    who may log in, besides .ssh\\authorized_keys in the user's folder

Sessions get PowerShell. Until yon has been reviewed, listen on a private network only, such as
a VPN.";

enum Task {
    System,
    User {
        listen: Vec<SocketAddr>,
        authorized_keys: Vec<PathBuf>,
    },
    MakeHostKey,
    /// Windows starts us as a service.
    #[cfg(windows)]
    Service,
    Print(String),
}

fn main() {
    if let Err(e) = run() {
        log(&format!("yond: {e:#}"));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    perform(task()?)
}

fn perform(task: Task) -> Result<()> {
    match task {
        Task::Print(text) => println!("{text}"),
        #[cfg(windows)]
        Task::Service => return system::run_service(),
        Task::MakeHostKey => {
            let (_, host) = quic::server(&host_key(&system::system_dir())?)?;
            log(&format!("host key {}", host.fingerprint()));
        }
        Task::System => {
            let settings = Settings::read(&Settings::file())?;
            let listen = settings.addresses()?;
            ensure!(!listen.is_empty(), "say where to listen in {}", Settings::file().display());
            let key = std::fs::read(system::key_dir()?.join("host_key")).context("host key")?;
            serve("all accounts", &key, &listen, Logins::System)?;
        }
        Task::User { listen, authorized_keys } => {
            let dir = system::state_dir()?;
            let key = host_key(&dir)?;
            let mut arguments = vec!["--user".into(), "--host-key".into(), dir.join("host_key.pub").into()];
            for file in authorized_keys {
                arguments.extend(["--authorized-keys".into(), std::path::absolute(file)?.into()]);
            }
            serve(&system::user().unwrap_or_else(|| "one account".into()), &key, &listen, Logins::Own(arguments))?;
        }
    }
    Ok(())
}

fn serve(whom: &str, key: &[u8], listen: &[SocketAddr], logins: Logins) -> Result<()> {
    let (config, host) = quic::server(key)?;
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(async {
        let server = Server::new(logins);
        let mut endpoints = Vec::new();
        let start = async {
            for address in listen {
                let socket = system::bind(*address, listen).await.with_context(|| format!("cannot listen on {address}"))?;
                let endpoint = quinn::Endpoint::new(quic::endpoint(key)?, Some(config.clone()), socket, Arc::new(quinn::TokioRuntime))?;
                log(&format!("serving {whom} on UDP {}, key {}", endpoint.local_addr()?, host.fingerprint()));
                tokio::spawn(server.clone().serve(endpoint.clone()));
                tokio::spawn(system::keep_bound(endpoint.clone(), *address));
                endpoints.push(endpoint);
            }
            system::tell_starter("READY=1");
            Ok(())
        };
        let why = until_stopped(start, system::stop()).await?;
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

/// Starts, and waits until we should stop. That can come first: on Windows, starting takes until a
/// VPN is there.
async fn until_stopped(start: impl Future<Output = Result<()>>, stop: impl Future<Output = Result<Close>>) -> Result<Close> {
    tokio::pin!(stop);
    tokio::select! {
        biased;
        why = &mut stop => why,
        started = start => {
            started?;
            stop.await
        }
    }
}

fn task() -> Result<Task> {
    use lexopt::prelude::*;
    let (mut user, mut listen, mut authorized_keys) = (false, Vec::new(), Vec::new());
    #[cfg(windows)]
    let (mut install, mut to_install) = (false, vec!["--install".to_owned()]);
    let mut parser = lexopt::Parser::from_env();
    while let Some(arg) = parser.next()? {
        match arg {
            Long("user") => user = true,
            #[cfg(windows)]
            Long("service") => return Ok(Task::Service),
            #[cfg(windows)]
            Long("install") => install = true,
            #[cfg(windows)]
            Long("allow-administrator") => {
                let key = parser.value()?.string()?;
                return Ok(Task::Print(system::installer(&["--allow-administrator".into(), key], "This key now gives all rights of an administrator.")?));
            }
            #[cfg(windows)]
            Long("uninstall") => {
                return Ok(Task::Print(system::installer(&["--uninstall".into()], "The yon server is removed. Its settings and keys are still there.")?));
            }
            Long("listen") => {
                let given = parser.value()?.string()?;
                listen.push(address(&given, USER_PORT)?);
                #[cfg(windows)]
                to_install.push(given);
            }
            Long("authorized-keys") => authorized_keys.push(parser.value()?.into()),
            Long("make-host-key") => return Ok(Task::MakeHostKey),
            Short('h') | Long("help") => return Ok(Task::Print(HELP.into())),
            Short('V') | Long("version") => return Ok(Task::Print(format!("yond {}", env!("CARGO_PKG_VERSION")))),
            _ => return Err(arg.unexpected().into()),
        }
    }
    #[cfg(windows)]
    if install {
        return Ok(Task::Print(system::installer(&to_install, &format!("The yon server runs. Its settings are in {}", Settings::file().display()))?));
    }
    match (user, listen.is_empty()) {
        (true, false) => Ok(Task::User { listen, authorized_keys }),
        (true, true) => bail!("say where to listen with --listen; see --help"),
        (false, true) if authorized_keys.is_empty() => Ok(Task::System),
        (false, _) => bail!("the system service has its settings in {}; see --help", Settings::file().display()),
    }
}

/// The server's identity, made the first time. The public half is next to it, for the login
/// process and for `ssh-keygen -l`.
fn host_key(dir: &Path) -> Result<Vec<u8>> {
    let path = dir.join("host_key");
    let context = || format!("host key {}", path.display());
    let key = match std::fs::read(&path) {
        Ok(key) => {
            if !system::is_private(&path)? {
                bail!("{}: others can read it; it must be private", context());
            }
            key
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())?.as_ref().to_vec();
            write_whole(&path, &key, true).with_context(context)?;
            key
        }
        Err(e) => return Err(e).with_context(context),
    };
    let (_, host): (_, HostKey) = quic::server(&key).with_context(context)?;
    write_whole(&dir.join("host_key.pub"), format!("{}\n", host.to_openssh()).as_bytes(), false).with_context(context)?;
    Ok(key)
}

/// Writes a file so that it is complete, or not there at all.
fn write_whole(path: &Path, contents: &[u8], is_private: bool) -> std::io::Result<()> {
    let new = path.with_extension(format!("new-{}", std::process::id()));
    let mut file = system::file_options(is_private).write(true).create_new(true).open(&new)?;
    file.write_all(contents)?;
    file.sync_all()?;
    std::fs::rename(&new, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{pending, ready};
    use tokio::sync::oneshot;

    /// Longer than any of this takes.
    const LONG: Duration = Duration::from_secs(10);

    #[tokio::test]
    async fn it_stops_while_it_waits_for_an_address() {
        let (tell, told) = oneshot::channel();
        let (waits, is_waiting) = oneshot::channel();
        let start = async {
            let _ = waits.send(());
            pending().await
        };
        let server = tokio::spawn(until_stopped(start, async { Ok(told.await?) }));
        is_waiting.await.unwrap();
        tell.send(Close::Stopping).unwrap();
        let why = tokio::time::timeout(LONG, server).await.expect("it does not stop").unwrap().unwrap();
        assert!(matches!(why, Close::Stopping));
    }

    #[tokio::test]
    async fn it_runs_until_it_is_told_to_stop() {
        let (tell, told) = oneshot::channel();
        let (starts, has_started) = oneshot::channel();
        let start = async {
            let _ = starts.send(());
            Ok(())
        };
        let server = tokio::spawn(until_stopped(start, async { Ok(told.await?) }));
        has_started.await.unwrap();
        tokio::task::yield_now().await;
        assert!(!server.is_finished());
        tell.send(Close::Restarting).unwrap();
        let why = tokio::time::timeout(LONG, server).await.expect("it does not stop").unwrap().unwrap();
        assert!(matches!(why, Close::Restarting));
        assert!(until_stopped(ready(Err(anyhow::anyhow!("no such port"))), pending()).await.is_err(), "a start that fails");
    }
}
