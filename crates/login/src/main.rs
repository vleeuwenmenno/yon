//! Decides about one connection to `yond`: who is there, and what they may do. Then it starts
//! their session, or connects them to the one they had, and stays until the session it started
//! has ended.
//!
//! It runs as root, one process for each connection. The network process at the other end of its
//! standard input is not trusted: it cannot name a user without a proof that this process checks.

mod account;
mod keys;
mod sessions;
mod system;

use account::Account;
use anyhow::{Context, Result, ensure};
use keys::Allowed;
use nix::unistd::{alarm, geteuid};
use sessions::{Claim, Owner, REMEMBERED, Sessions};
use ssh_key::HashAlg;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use yon_local::{Answer, MAX_LOGIN, Ports, Request, Settings, Setup, helper, log, receive, send, send_file};
use yon_wire::message::{MAX_ATTEMPTS, MAX_PROOFS, Open, SessionId, Start};
use yon_wire::proof::{self, HostKey, Purpose, Statement};

/// A little more than the network process gives a client.
const PATIENCE: Duration = Duration::from_secs(130);
/// Time for reading a user's files. The user can make them slow on purpose.
const READING: u32 = 10;
/// Since the client said how long ago it first asked, it may have waited for a passphrase or touch.
const SIGNING: Duration = PATIENCE;
const MAX_LANGUAGE: usize = 32;

/// What this server serves.
struct Server {
    settings: Settings,
    host: HostKey,
    sessions: Sessions,
    /// Set if it serves this account only, without root.
    own: Option<Account>,
}

/// A client that has proved who it is.
struct Guest {
    account: Account,
    allowed: Allowed,
    proof: u8,
}

fn main() {
    if let Err(e) = run() {
        // It can contain what a client sent, so it is escaped, or it could forge lines.
        log(&format!("{:?}", format!("{e:#}")));
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut socket = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    socket.set_read_timeout(Some(PATIENCE)).context("started by hand? yond starts this program")?;
    let server = Server::find()?;
    for _ in 0..MAX_ATTEMPTS {
        let mut challenge = [0; 32];
        getrandom::fill(&mut challenge)?;
        send(&mut socket, &Answer::Challenge(challenge))?;
        let request: Request = match receive(&mut socket, MAX_LOGIN) {
            Err(e) if matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::WouldBlock) => return Ok(()), // the client left
            request => request?,
        };
        let login = &request.login;
        ensure!(login.proofs.len() <= MAX_PROOFS, "too many proofs");
        let statement = Statement::new(&challenge, &request.unique, &server.host, &login.user, &login.session, &login.open);
        let done = match &login.open {
            Open::Return { .. } => server.return_to(&mut socket, &request, &statement)?,
            Open::Start(start) => match server.check(&request, &statement)? {
                Some(guest) => {
                    server.start(&mut socket, &request, start, guest)?;
                    true
                }
                None => false,
            },
        };
        if done {
            return Ok(());
        }
        log(&format!("{}: refused {:?}", request.client, login.user.chars().take(64).collect::<String>()));
    }
    Ok(())
}

impl Server {
    fn find() -> Result<Self> {
        use lexopt::prelude::*;
        let (mut user, mut settings, mut host) = (false, Settings::default(), PathBuf::from("/etc/yon/host_key.pub"));
        let mut parser = lexopt::Parser::from_env();
        while let Some(arg) = parser.next()? {
            match arg {
                Long("user") => user = true,
                Long("authorized-keys") if user => settings.authorized_keys.push(parser.value()?.into()),
                Long("host-key") if user => host = parser.value()?.into(),
                _ => return Err(arg.unexpected().into()),
            }
        }
        let (own, sessions) = if user {
            settings.root_login = true;
            // Ctrl-C, or stopping the server, must not end sessions.
            let _ = nix::unistd::setsid();
            let own = Account::own()?;
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("yond"));
            let dir = runtime.unwrap_or_else(|| own.home.join(".local/state/yon/sessions"));
            (Some(own), dir)
        } else {
            ensure!(geteuid().is_root(), "the system service must run as root");
            settings = Settings::read(Path::new(Settings::FILE))?;
            (None, "/run/yon/sessions".into())
        };
        let text = std::fs::read_to_string(&host).with_context(|| host.display().to_string())?;
        let host = HostKey::from_openssh(&text).with_context(|| format!("{} is not an Ed25519 key", host.display()))?;
        Ok(Self { settings, host, sessions: Sessions::open(sessions)?, own })
    }

    /// Back to a session. False if the proof is no good.
    fn return_to(&self, socket: &mut UnixStream, request: &Request, statement: &Statement) -> Result<bool> {
        let login = &request.login;
        let Some(owner) = self.sessions.owner(&login.session) else {
            send(socket, &Answer::Gone)?;
            return Ok(true);
        };
        let key = login.proofs.first().and_then(|p| p.verify(Purpose::Return, statement));
        if owner.user != login.user || !key.is_some_and(|k| *k.key_data() == *proof::ed25519(owner.return_key).key_data()) {
            return Ok(false);
        }
        self.connect(socket, request, 0)?;
        Ok(true)
    }

    /// Passes on a connection to a session that exists.
    fn connect(&self, socket: &mut UnixStream, request: &Request, proof: u8) -> Result<()> {
        match self.sessions.connect(&request.login.session)? {
            Some(session) => {
                log(&format!("{}: {} is back", request.client, request.login.user));
                accept(socket, proof, &session)
            }
            None => Ok(send(socket, &Answer::Gone)?),
        }
    }

    /// Who this is, if one of the proofs lets them in.
    fn check(&self, request: &Request, statement: &Statement) -> Result<Option<Guest>> {
        let login = &request.login;
        let keys: Vec<_> = (0u8..).zip(&login.proofs).filter_map(|(i, p)| Some((i, p.verify(Purpose::Login, statement)?))).collect();
        let account = match &self.own {
            Some(own) => Account::own().map(Some)?.filter(|_| own.name == login.user),
            None => Account::find(&login.user)?,
        };
        let Some(account) = account.filter(|_| !keys.is_empty()) else { return Ok(None) };
        if let Some(why) = account.refusal(&self.settings)? {
            log(&format!("{}: refused {}: {why}", request.client, account.name));
            return Ok(None);
        }
        let place = |file: &PathBuf| account.home.join(file.to_string_lossy().replace("%u", &account.name));
        let files: Vec<PathBuf> = self.settings.authorized_keys.iter().map(place).collect();
        let client = request.client.ip().to_canonical();
        alarm::set(READING); // ends this process
        let found = account
            .with_its_rights(|| keys.iter().find_map(|(proof, key)| Some((*proof, key, keys::find(key, &files, &account.home, account.uid, client)?))))?;
        alarm::cancel();
        Ok(found.map(|(proof, key, allowed)| {
            log(&format!("{}: {} logged in with {}", request.client, account.name, key.fingerprint(HashAlg::Sha256)));
            Guest { account, allowed, proof }
        }))
    }

    fn too_many(&self, account: &Account) -> String {
        format!("{} already has {} sessions", account.name, self.settings.sessions_per_user)
    }

    /// Whether a session that is not there may have been: it ended, or we cannot know, because the
    /// machine started since the client first asked, or that is too long ago.
    fn may_have_run(&self, session: &SessionId, ago: u32) -> bool {
        let ago = Duration::from_secs(ago.into()) + SIGNING;
        self.sessions.owner(session).is_none() && (self.sessions.may_have_ended(session) || ago > REMEMBERED || system::uptime() < ago)
    }

    /// Starts a session and waits until it ends.
    fn start(&self, socket: &mut UnixStream, request: &Request, start: &Start, guest: Guest) -> Result<()> {
        let Guest { account, allowed, proof } = guest;
        let session = &request.login.session;
        let owner = Owner { user: account.name.clone(), return_key: start.return_key };
        // Asking twice to start a session is how a client recovers from a connection that died
        // before our answer arrived. What it typed already ran.
        if start.asked_before.is_some_and(|ago| self.may_have_run(session, ago)) {
            log(&format!("{}: not starting a session for {} that may have run before", request.client, account.name));
            return Ok(send(socket, &Answer::Gone)?);
        }
        if let Some(known) = self.sessions.owner(session) {
            return if known == owner { self.connect(socket, request, proof) } else { Ok(send(socket, &Answer::Gone)?) };
        }
        let ports = if self.settings.port_forwarding { allowed.ports } else { Ports::None };
        let mut refusal = None;
        if start.terminal.is_some() && !allowed.terminal {
            refusal = Some("this key may not have a terminal; give a command".into());
        } else if start.only_tunnels && ports == Ports::None {
            refusal = Some("tunnels are not allowed for this key, or on this server".into());
        } else if self.sessions.count(&account.name) >= self.settings.sessions_per_user.into() {
            refusal = Some(self.too_many(&account));
        }
        if let Some(why) = refusal {
            return Ok(send(socket, &Answer::Failed(why))?);
        }

        // From here on, PAM's rules hold. It moves this process, and what it starts, into a
        // systemd session, and closes that when `pam` is dropped.
        let (mut pam, mut environment, mut greeting) = (None, basic_environment(&account), String::new());
        if self.own.is_none() {
            let opened = system::Pam::start(&account.name, &request.client.ip().to_canonical().to_string()).and_then(|mut pam| {
                pam.check_account()?;
                account.take_groups().map_err(|e| format!("{e:#}"))?;
                let variables = pam.open()?;
                Ok((pam, variables))
            });
            match opened {
                Ok((opened, variables)) => {
                    variables.into_iter().for_each(|(n, v)| set(&mut environment, &n, v));
                    greeting = opened.take_messages();
                    pam = Some(opened);
                }
                Err(why) => {
                    log(&format!("{}: no session for {}: {why:?}", request.client, account.name));
                    return Ok(send(socket, &Answer::Failed(why))?);
                }
            }
        }
        let (place, listener, mut first) = match self.sessions.claim(session, &owner, self.settings.sessions_per_user.into())? {
            Claim::Made(place, listener, first) => (place, listener, first),
            // Someone else was faster. Most likely it is the same client, asking twice.
            Claim::Exists if self.sessions.owner(session) == Some(owner) => return self.connect(socket, request, proof),
            Claim::Exists => return Ok(send(socket, &Answer::Gone)?),
            Claim::Full => return Ok(send(socket, &Answer::Failed(self.too_many(&account)))?),
        };

        let mut start = start.clone();
        if start.forward_agent && !(allowed.agent && self.settings.agent_forwarding) {
            start.forward_agent = false;
            greeting += "yon: your SSH agent stays out of reach: that is not allowed for this key, or on this server\n";
        }
        add_language(&mut environment, &start.language);
        add_connection(&mut environment, request.client, request.server);
        if let Some(command) = allowed.command.filter(|_| !start.only_tunnels)
            && let Some(original) = start.command.replace(command)
        {
            set(&mut environment, "SSH_ORIGINAL_COMMAND", original);
        }
        let abandoned = u64::from(self.settings.abandoned_days) * 24 * 3600;
        let setup = Setup { shell: account.shell.clone(), home: account.home.clone(), environment, start, greeting, ports, abandoned };

        let mut command = Command::new(helper("yon-session")?);
        command.env_clear().current_dir("/").stdin(OwnedFd::from(listener.try_clone()?)).stdout(Stdio::null());
        if self.own.is_none() {
            command.stderr(Stdio::null()); // or users could write to the log in our name
        }
        system::run_as(&mut command, account.uid, account.gid);
        let mut child = command.spawn().context("cannot start yon-session")?;
        // systemd ends a session by asking all its processes to stop. Ours goes last, to clean up.
        system::ignore_requests_to_stop();
        if let Err(e) = send(&mut first, &setup).map_err(Into::into).and_then(|()| accept(socket, proof, &first)) {
            // The session runs, and the client can still return to it.
            log(&format!("{}: lost while logging in: {e:#}", request.client));
        }
        // The session must notice when the network process is gone, and that process when the
        // session is.
        drop((first, listener));
        child.wait()?;
        drop(pam);
        drop(place);
        Ok(())
    }
}

fn accept(socket: &mut UnixStream, proof: u8, session: &UnixStream) -> Result<()> {
    send(socket, &Answer::Accepted(proof))?;
    Ok(send_file(socket, session)?)
}

/// What a session's environment starts with.
fn basic_environment(account: &Account) -> Vec<(String, String)> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut environment = vec![
        ("HOME".into(), text(&account.home)),
        ("LOGNAME".into(), account.name.clone()),
        ("PATH".into(), "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into()),
        ("SHELL".into(), text(&account.shell)),
        ("USER".into(), account.name.clone()),
    ];
    // Without root there is no PAM, so the session finds the user's own services through us.
    if !geteuid().is_root() {
        let ours = ["DBUS_SESSION_BUS_ADDRESS", "LANG", "XDG_RUNTIME_DIR"];
        environment.extend(ours.iter().filter_map(|n| Some(((*n).into(), std::env::var(n).ok()?))));
    }
    environment
}

fn set(environment: &mut Vec<(String, String)>, name: &str, value: String) {
    environment.retain(|(n, _)| n != name);
    environment.push((name.into(), value));
}

/// Adds the client's language as far as this machine has it, and nothing else the client might try
/// to slip in.
fn add_language(environment: &mut Vec<(String, String)>, language: &[(String, String)]) {
    let is_name = |name: &str| name == "LANG" || name.strip_prefix("LC_").is_some_and(|n| n.bytes().all(|b| b.is_ascii_uppercase()));
    let is_value = |value: &str| (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.@:".contains(&b));
    for (name, value) in language.iter().take(MAX_LANGUAGE).filter(|(n, v)| n.len() <= 32 && is_name(n) && is_value(v) && system::has_language(v)) {
        set(environment, name, value.clone());
    }
    // The screen we keep is in UTF-8, so programs should know.
    if !environment.iter().any(|(n, _)| ["LANG", "LC_ALL", "LC_CTYPE"].contains(&n.as_str())) {
        let ours = std::fs::read_to_string("/etc/locale.conf").unwrap_or_default();
        let ours = ours.lines().find_map(|l| l.strip_prefix("LANG=")).map(|v| v.trim_matches(['"', '\'']));
        let ours = ours.filter(|v| is_value(v) && system::has_language(v)).unwrap_or("C.UTF-8");
        set(environment, "LANG", ours.into());
    }
}

/// What SSH tells programs about the connection.
fn add_connection(environment: &mut Vec<(String, String)>, client: SocketAddr, server: SocketAddr) {
    let (from, to) = (client.ip().to_canonical(), server.ip().to_canonical());
    set(environment, "SSH_CLIENT", format!("{from} {} {}", client.port(), server.port()));
    set(environment, "SSH_CONNECTION", format!("{from} {} {to} {}", client.port(), server.port()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_that_is_not_here_is_left_out() {
        let given = |list: &[(&str, &str)], ours: &[(&str, &str)]| {
            let own = |list: &[(&str, &str)]| list.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect::<Vec<_>>();
            let mut environment = own(ours);
            add_language(&mut environment, &own(list));
            environment.into_iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join(" ")
        };
        let ours = [("LANG", "C.UTF-8")];
        // What macOS sends, and a language nobody has.
        assert_eq!(given(&[("LC_CTYPE", "UTF-8"), ("LANG", "xx_XX.UTF-8")], &ours), "LANG=C.UTF-8");
        assert_eq!(given(&[("LANG", "../../x"), ("LC_X=Y", "C"), ("PATH", "C")], &ours), "LANG=C.UTF-8");
        assert_eq!(given(&[("LC_ALL", "")], &ours), "LANG=C.UTF-8");
        assert_eq!(given(&[("LC_TIME", "POSIX")], &ours), "LANG=C.UTF-8 LC_TIME=POSIX");
        assert!(given(&[("LANG", "xx_XX.UTF-8")], &[]).to_lowercase().contains("utf"), "never without UTF-8");
    }
}
