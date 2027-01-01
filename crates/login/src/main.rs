//! Decides about one connection to `yond`: who is there, and what they may do. Then it starts
//! their session, or connects them to the one they had, and stays until the session it started
//! has ended.
//!
//! It runs as root, one process for each connection. The network process at the other end of its
//! standard input is not trusted: it cannot name a user without a proof that this process checks.

#[cfg(unix)]
mod account;
mod keys;
#[cfg(windows)]
mod rights;
#[cfg(windows)]
mod service;
mod sessions;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
#[cfg(unix)]
mod system;

#[cfg(unix)]
use account::Account;
use anyhow::{Context, Result, ensure};
use keys::Allowed;
use sessions::{Claim, Owner, Route, Sessions};
use ssh_key::HashAlg;
use std::io::ErrorKind;
use std::net::SocketAddr;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
#[cfg(windows)]
use system::Account;
use system::{Socket, deadline};
use yon_local::{Answer, MAX_LOGIN, Ports, Request, Settings, Setup, log, receive, send};
use yon_wire::message::{MAX_ATTEMPTS, MAX_PROOFS, Open, Start};
use yon_wire::proof::{self, HostKey, Purpose, Statement};

/// A little more than the network process gives a client.
const PATIENCE: Duration = Duration::from_secs(130);
/// Time for reading a user's files. The user can make them slow on purpose.
const READING: Duration = Duration::from_secs(10);
/// Since the client said how long ago it first asked, it may have waited for a passphrase or touch.
const SIGNING: Duration = PATIENCE;
#[cfg(unix)]
const MAX_LANGUAGE: usize = 32;
/// Sessions of all users together. On Linux each keeps a login process, and systemd limits those:
/// see yond-login.socket, which has room for more, so that clients can still come back.
const MAX_SESSIONS: usize = if cfg!(unix) { 512 } else { usize::MAX };

/// What this server serves.
struct Server {
    settings: Settings,
    host: HostKey,
    sessions: Sessions,
    /// Set if it serves this account only, without root.
    own: Option<Account>,
    /// When this process started, in time since the machine did.
    began: Duration,
}

/// A client that has proved who it is.
struct Guest {
    account: Account,
    allowed: Allowed,
    proof: u8,
}

fn main() {
    #[cfg(windows)]
    if let Some(result) = other_task() {
        if let Err(e) = result {
            eprintln!("yond: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = run() {
        // It can contain what a client sent, so it is escaped, or it could forge lines.
        log(&format!("{:?}", format!("{e:#}")));
        std::process::exit(1);
    }
}

/// On Windows this program is also the login service itself, and what installs it.
#[cfg(windows)]
fn other_task() -> Option<Result<()>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first()?.as_str() {
        "--service" => Some(service::run()),
        "--uninstall" => Some(service::uninstall()),
        "--allow-administrator" => Some(service::allow_administrator(&arguments[1..].join(" "))),
        "--install" => Some(arguments[1..].iter().map(|a| yon_local::address(a, 444)).collect::<Result<Vec<_>>>().and_then(|listen| service::install(&listen))),
        _ => None,
    }
}

fn run() -> Result<()> {
    let mut socket = Socket::of_start(PATIENCE)?;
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
                    socket.no_more_reading(); // from here on, it stays as long as the session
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
        let began = system::uptime();
        let (mut user, mut settings, mut host) = (false, Settings::default(), Settings::file().with_file_name("host_key.pub"));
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
            #[cfg(unix)]
            let _ = nix::unistd::setsid();
            let own = Account::own()?;
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|_| cfg!(unix)).map(|d| PathBuf::from(d).join("yond"));
            let state = std::env::var_os("LOCALAPPDATA").filter(|_| cfg!(windows)).map(|d| PathBuf::from(d).join(r"yon\sessions"));
            let dir = runtime.or(state).unwrap_or_else(|| own.home.join(".local/state/yon/sessions"));
            (Some(own), dir)
        } else {
            #[cfg(unix)]
            ensure!(nix::unistd::geteuid().is_root(), "the system service must run as root");
            settings = Settings::read(&Settings::file())?;
            #[cfg(unix)]
            let sessions = PathBuf::from("/run/yon/sessions");
            #[cfg(windows)]
            let sessions = {
                let _ = yon_local::log_to(&yon_local::system_dir().join(r"log\login.log"));
                yon_local::system_dir().join("sessions")
            };
            (None, sessions)
        };
        let text = std::fs::read_to_string(&host).with_context(|| host.display().to_string())?;
        let host = HostKey::from_openssh(&text).with_context(|| format!("{} is not an Ed25519 key", host.display()))?;
        Ok(Self { settings, host, sessions: Sessions::open(sessions)?, own, began })
    }

    /// Back to a session. False if the proof is no good.
    fn return_to(&self, socket: &mut Socket, request: &Request, statement: &Statement) -> Result<bool> {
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
    fn connect(&self, socket: &mut Socket, request: &Request, proof: u8) -> Result<()> {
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
            Some(own) => Account::own().map(Some)?.filter(|_| own.is_called(&login.user)),
            None if keys.is_empty() => None,
            None => Account::find(&login.user)?,
        };
        #[cfg_attr(unix, allow(unused_mut))]
        let Some(mut account) = account.filter(|_| !keys.is_empty()) else { return Ok(None) };
        if let Some(why) = account.refusal(&self.settings)? {
            log(&format!("{}: refused {}: {why}", request.client, account.name));
            return Ok(None);
        }
        let place = |file: &PathBuf| account.home.join(file.to_string_lossy().replace("%u", &account.name));
        let files: Vec<PathBuf> = self.settings.authorized_keys.iter().map(place).collect();
        let client = request.client.ip().to_canonical();
        // These give the rights of an administrator, and those in a user's own file do not.
        #[cfg(windows)]
        if account.is_administrator()? {
            let (file, dir, system) = ([service::administrator_keys()], yon_local::system_dir(), system::Sid("S-1-5-18".into()));
            if let Some((proof, key, allowed)) = keys.iter().find_map(|(proof, key)| Some((*proof, key, keys::find(key, &file, &dir, &system, client)?))) {
                log(&format!("{}: accepted {} for administrator {}", request.client, key.fingerprint(HashAlg::Sha256), account.name));
                return Ok(Some(Guest { account, allowed, proof }));
            }
            account.give_up_administrator()?;
        }
        let reading = deadline(READING);
        let found = account
            .with_its_rights(|| keys.iter().find_map(|(proof, key)| Some((*proof, key, keys::find(key, &files, &account.home, &account.uid, client)?))))?;
        drop(reading);
        Ok(found.map(|(proof, key, allowed)| {
            log(&format!("{}: accepted {} for {}", request.client, key.fingerprint(HashAlg::Sha256), account.name));
            Guest { account, allowed, proof }
        }))
    }

    fn too_many(&self, account: &Account) -> String {
        format!("{} already has {} sessions", account.name, self.settings.sessions_per_user)
    }

    /// Starts a session and waits until it ends.
    fn start(&self, socket: &mut Socket, request: &Request, start: &Start, guest: Guest) -> Result<()> {
        let Guest { account, allowed, proof } = guest;
        let session = &request.login.session;
        let owner = Owner { user: account.name.clone(), return_key: start.return_key };
        // Asking twice to start a session is how a client recovers from a connection that died
        // before our answer arrived. What it typed already ran. We cannot know if the machine
        // started since it first asked, or that is too long ago.
        let since = match start.asked_before {
            Some(ago) => system::uptime().checked_sub(Duration::from_secs(ago.into()) + SIGNING),
            None => Some(self.began),
        };
        let may_have_run = |socket: &mut Socket| {
            log(&format!("{}: not starting a session for {} that may have run before", request.client, account.name));
            Ok(send(socket, &Answer::Gone)?)
        };
        if self.sessions.owner(session).is_none() && self.sessions.may_have_ended(session, since) {
            return may_have_run(socket);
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
        } else if self.sessions.count(&account.name)? >= self.settings.sessions_per_user.into() {
            refusal = Some(self.too_many(&account));
        }
        if let Some(why) = refusal {
            return Ok(send(socket, &Answer::Failed(why))?);
        }

        // From here on, PAM's rules hold. It moves this process, and what it starts, into a
        // systemd session, and closes that when `pam` is dropped.
        #[cfg(unix)]
        let mut pam = None;
        #[cfg_attr(windows, allow(unused_mut))]
        let (mut environment, mut greeting) = (basic_environment(&account)?, String::new());
        #[cfg(unix)]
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
        let most_in_all = if self.own.is_none() { MAX_SESSIONS } else { usize::MAX };
        let (place, begun) = match self.sessions.claim(session, &owner, since, self.settings.sessions_per_user.into(), most_in_all)? {
            Claim::Made(place, begun) => (place, begun),
            // Someone else was faster. Most likely it is the same client, asking twice.
            Claim::Exists if self.sessions.owner(session) == Some(owner) => return self.connect(socket, request, proof),
            Claim::Exists => return Ok(send(socket, &Answer::Gone)?),
            // Or even that one has ended, while PAM kept us.
            Claim::Ended => return may_have_run(socket),
            Claim::Full => return Ok(send(socket, &Answer::Failed(self.too_many(&account)))?),
            Claim::HistoryFull => return Ok(send(socket, &Answer::Failed("the server cannot record more ended sessions yet; try again later".into()))?),
            Claim::FullForAll => return Ok(send(socket, &Answer::Failed(format!("the server already has {MAX_SESSIONS} sessions")))?),
        };

        let mut start = start.clone();
        if start.forward_agent && !(allowed.agent && self.settings.agent_forwarding) {
            start.forward_agent = false;
            greeting += "yon: your SSH agent stays out of reach: that is not allowed for this key, or on this server\n";
        }
        // Windows does not tell programs their language in this way.
        #[cfg(unix)]
        add_language(&mut environment, &start.language);
        add_connection(&mut environment, request.client, request.server);
        if let Some(command) = allowed.command.filter(|_| !start.only_tunnels)
            && let Some(original) = start.command.replace(command)
        {
            set(&mut environment, "SSH_ORIGINAL_COMMAND", original);
        }
        let abandoned = u64::from(self.settings.abandoned_days) * 24 * 3600;
        let setup = Setup { shell: account.shell.clone(), home: account.home.clone(), environment, start, greeting, ports, abandoned };

        #[cfg(unix)]
        let mut child =
            system::start_session(&account, self.own.is_none(), begun, &setup, |first| self.introduce(socket, request, &account.name, proof, first))?;
        #[cfg(windows)]
        let child = {
            let sessions::Begun = begun;
            let (child, way) = system::start_session(&account, &setup)?;
            place.lead_to(&way)?;
            self.introduce(socket, request, &account.name, proof, &way);
            child
        };
        child.wait()?;
        #[cfg(unix)]
        drop(pam);
        drop(place);
        Ok(())
    }

    /// Tells the network process how to reach the session that has just started.
    fn introduce(&self, socket: &mut Socket, request: &Request, user: &str, proof: u8, session: &Route) {
        log(&format!("{}: started a session for {user}", request.client));
        if let Err(e) = accept(socket, proof, session) {
            // The session runs, and the client can still return to it.
            log(&format!("{}: lost while logging in: {e:#}", request.client));
        }
    }
}

fn accept(socket: &mut Socket, proof: u8, session: &Route) -> Result<()> {
    send(socket, &Answer::Accepted(proof))?;
    #[cfg(unix)]
    yon_local::send_file(socket, session)?;
    #[cfg(windows)]
    send(socket, session)?;
    Ok(())
}

/// What a session's environment starts with.
#[cfg(windows)]
fn basic_environment(account: &Account) -> Result<Vec<(String, String)>> {
    system::environment(account)
}
#[cfg(unix)]
fn basic_environment(account: &Account) -> Result<Vec<(String, String)>> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut environment = vec![
        ("HOME".into(), text(&account.home)),
        ("LOGNAME".into(), account.name.clone()),
        ("PATH".into(), "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into()),
        ("SHELL".into(), text(&account.shell)),
        ("USER".into(), account.name.clone()),
    ];
    // Without root there is no PAM, so the session finds the user's own services through us.
    if !nix::unistd::geteuid().is_root() {
        let ours = ["DBUS_SESSION_BUS_ADDRESS", "LANG", "XDG_RUNTIME_DIR"];
        environment.extend(ours.iter().filter_map(|n| Some(((*n).into(), std::env::var(n).ok()?))));
    }
    Ok(environment)
}

fn set(environment: &mut Vec<(String, String)>, name: &str, value: String) {
    environment.retain(|(n, _)| n != name);
    environment.push((name.into(), value));
}

/// Adds the client's language as far as this machine has it, and nothing else the client might try
/// to slip in.
#[cfg(unix)]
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// 64 clients may wait to log in, and as many that a stopped network process left behind.
    #[test]
    fn systemd_leaves_room_to_come_back_when_all_sessions_are_taken() {
        let socket = include_str!("../../../packaging/systemd/yond-login.socket");
        let most: usize = socket.lines().find_map(|l| l.strip_prefix("MaxConnections=")).unwrap().parse().unwrap();
        assert_eq!(most, MAX_SESSIONS + 2 * 64);
    }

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
