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
       yond --make-host-key    make /etc/yon/host_key, or check the one that is there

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
/// process and for `ssh-keygen -l`. Clients refuse a server whose key changed, so that takes
/// someone who removes both halves: if one does not fit the other, we do not guess which is right.
fn host_key(dir: &Path) -> Result<Vec<u8>> {
    let (path, public) = (dir.join("host_key"), dir.join("host_key.pub"));
    let context = || format!("host key {}", path.display());
    let known = match std::fs::read_to_string(&public) {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        text => Some(text.with_context(|| public.display().to_string())?),
    };
    let key = match std::fs::read(&path) {
        Ok(key) => {
            ensure!(system::is_private(&path)?, "{}: it must belong to the account that starts yond, without access for others", context());
            key
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            ensure!(known.is_none(), "{} is gone: restore it, or remove {} too for a new key", context(), public.display());
            let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())?.as_ref().to_vec();
            write_new(&path, &key, true).with_context(context)?;
            key
        }
        Err(e) => return Err(e).with_context(context),
    };
    let (_, host): (_, HostKey) = quic::server(&key).with_context(context)?;
    match known {
        Some(known) => ensure!(
            HostKey::from_openssh(&known) == Some(host),
            "{} does not belong to {}: restore the right one, or remove the public one if the private one is right",
            context(),
            public.display()
        ),
        None => write_new(&public, format!("{}\n", host.to_openssh()).as_bytes(), false).with_context(|| public.display().to_string())?,
    }
    Ok(key)
}

/// Makes a file that is complete, or not there at all. Never replaces one.
fn write_new(path: &Path, contents: &[u8], is_private: bool) -> std::io::Result<()> {
    let new = path.with_extension(format!("new-{}", std::process::id()));
    let mut file = system::file_options(is_private).write(true).create_new(true).open(&new)?;
    // Linking publishes the complete file only if another process didn't get there first.
    let made = file.write_all(contents).and_then(|()| file.sync_all()).and_then(|()| std::fs::hard_link(&new, path));
    drop(file);
    std::fs::remove_file(&new)?;
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{pending, ready};
    use tokio::sync::oneshot;

    /// Longer than any of this takes.
    const LONG: Duration = Duration::from_secs(10);

    /// An empty directory.
    fn directory(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yond-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn the_host_key_is_never_replaced() {
        let (dir, other) = (directory("key"), directory("other-key"));
        let (path, public) = (dir.join("host_key"), dir.join("host_key.pub"));
        let key = host_key(&dir).unwrap();
        let text = std::fs::read(&public).unwrap();
        assert_eq!(host_key(&dir).unwrap(), key);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "nothing else is left");
        assert_eq!(write_new(&path, b"x", true).unwrap_err().kind(), ErrorKind::AlreadyExists);

        std::fs::remove_file(&public).unwrap();
        assert_eq!(host_key(&dir).unwrap(), key);
        assert_eq!(std::fs::read(&public).unwrap(), text, "the public half is made again");

        host_key(&other).unwrap();
        let wrong = std::fs::read(other.join("host_key.pub")).unwrap();
        for wrong in [&wrong[..], b"", b"\xff"] {
            std::fs::write(&public, wrong).unwrap();
            assert!(host_key(&dir).is_err(), "another public half");
            assert_eq!((std::fs::read(&path).unwrap(), &std::fs::read(&public).unwrap()[..]), (key.clone(), wrong));
        }

        std::fs::write(&public, &text).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(host_key(&dir).is_err(), "only the public half was restored");
        assert!(!path.exists() && std::fs::read(&public).unwrap() == text);
        for dir in [dir, other] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_host_key_that_others_can_use_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = directory("open-key");
        let key = host_key(&dir).unwrap();
        for (mode, good) in [(0o400, true), (0o640, false), (0o604, false), (0o620, false), (0o600, true)] {
            std::fs::set_permissions(dir.join("host_key"), PermissionsExt::from_mode(mode)).unwrap();
            assert_eq!(host_key(&dir).ok(), good.then(|| key.clone()), "{mode:o}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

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
