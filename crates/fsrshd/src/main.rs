//! The fsrsh server.

mod keys;
mod server;

use anyhow::{Context, Result, bail};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::Ed25519KeyPair;
use fsrsh_session::Account;
use server::{Server, Settings};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Used without root, which port 444 needs.
const USER_PORT: u16 = 4440;
const HELP: &str = "\
The fsrsh server.

usage: fsrshd --user --listen ADDRESS[:PORT]... [--authorized-keys FILE]...

  --user                    serve only the account that starts it, without root
  --listen ADDRESS[:PORT]   where to listen; the port is 4440 unless given. Name both the IPv4
                            and IPv6 address if a server has both
  --authorized-keys FILE    who may log in, besides ~/.ssh/authorized_keys

The system service, for all accounts, does not exist yet. Until fsrsh has been reviewed, listen
on a private network only, such as a VPN.";

struct Options {
    listen: Vec<SocketAddr>,
    authorized_keys: Vec<PathBuf>,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("fsrshd: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let Some(options) = options()? else { return Ok(()) };
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let (config, host) = fsrsh_wire::quic::server(&host_key(&state_dir(&home)?)?)?;
    let user = user_name()?;
    let mut authorized_keys = vec![home.join(".ssh/authorized_keys")];
    authorized_keys.extend(options.authorized_keys);
    let settings = Settings { account: account(&user, home), user: user.clone(), authorized_keys };

    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(async {
        let server = Server::new(settings, host);
        for address in options.listen {
            let endpoint = quinn::Endpoint::server(config.clone(), address).with_context(|| format!("cannot listen on {address}"))?;
            eprintln!("serving {user} on UDP {}, key {}", endpoint.local_addr()?, host.fingerprint());
            tokio::spawn(server.clone().serve(endpoint));
        }
        let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            _ = stop.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        Ok(())
    })
}

fn options() -> Result<Option<Options>> {
    use lexopt::prelude::*;
    let (mut user, mut listen, mut authorized_keys) = (false, Vec::new(), Vec::new());
    let mut parser = lexopt::Parser::from_env();
    while let Some(arg) = parser.next()? {
        match arg {
            Long("user") => user = true,
            Long("listen") => listen.push(parser.value()?.parse_with(address)?),
            Long("authorized-keys") => authorized_keys.push(parser.value()?.into()),
            Short('h') | Long("help") => {
                println!("{HELP}");
                return Ok(None);
            }
            Short('V') | Long("version") => {
                println!("fsrshd {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            _ => return Err(arg.unexpected().into()),
        }
    }
    if !user {
        bail!("only --user works so far; see --help");
    }
    if listen.is_empty() {
        bail!("say where to listen with --listen; see --help");
    }
    Ok(Some(Options { listen, authorized_keys }))
}

fn address(text: &str) -> Result<SocketAddr> {
    text.parse().or_else(|_| Ok(SocketAddr::new(text.trim_matches(['[', ']']).parse::<IpAddr>().context("not an IP address")?, USER_PORT)))
}

fn state_dir(home: &Path) -> Result<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".local/state"));
    let dir = state.join("fsrsh");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    Ok(dir)
}

/// The server's identity, made the first time.
fn host_key(dir: &Path) -> Result<Vec<u8>> {
    let path = dir.join("host_key");
    let context = || format!("host key {}", path.display());
    match std::fs::read(&path) {
        Ok(key) => {
            if std::fs::metadata(&path)?.permissions().mode() & 0o077 != 0 {
                bail!("{}: others can read it; it must be private", context());
            }
            return Ok(key);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(context),
    }
    let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())?;
    // Complete, or not there at all.
    let new = dir.join(format!("host_key.{}", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new).with_context(context)?;
    file.write_all(key.as_ref())?;
    file.sync_all()?;
    std::fs::rename(&new, &path).with_context(context)?;
    Ok(key.as_ref().to_vec())
}

fn user_name() -> Result<String> {
    let id = rustix::process::geteuid().as_raw().to_string();
    let name = passwd(&id).map(|fields| fields[0].clone()).or_else(|| std::env::var("USER").ok());
    name.context("cannot tell which account this is")
}

/// Our line in `/etc/passwd`. Accounts kept elsewhere are described by the environment.
fn passwd(id: &str) -> Option<Vec<String>> {
    let text = std::fs::read_to_string("/etc/passwd").ok()?;
    let mut lines = text.lines().map(|l| l.split(':').map(str::to_owned).collect::<Vec<_>>());
    lines.find(|fields| fields.len() == 7 && fields[2] == id)
}

fn account(user: &str, home: PathBuf) -> Account {
    let id = rustix::process::geteuid().as_raw().to_string();
    let shell = passwd(&id).map(|fields| fields[6].clone()).filter(|s| !s.is_empty()).or_else(|| std::env::var("SHELL").ok());
    let shell = PathBuf::from(shell.unwrap_or_else(|| "/bin/sh".into()));
    let mut environment = vec![
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("LOGNAME".into(), user.into()),
        ("PATH".into(), "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into()),
        ("SHELL".into(), shell.to_string_lossy().into_owned()),
        ("USER".into(), user.into()),
    ];
    // Where the session finds the user's own services.
    for name in ["DBUS_SESSION_BUS_ADDRESS", "LANG", "XDG_RUNTIME_DIR"] {
        if let Ok(value) = std::env::var(name) {
            environment.push((name.into(), value));
        }
    }
    Account { shell, home, environment }
}
