//! yon: a remote terminal for slow and unreliable links.

mod command;
mod connect;
mod dashboard;
#[cfg(any(test, target_os = "android"))]
mod export;
mod files;
mod forward;
mod keys;
#[cfg(target_os = "android")]
mod local;
mod log;
mod network;
mod outbound;
#[cfg(any(test, target_os = "android"))]
mod phone;
#[cfg(any(test, target_os = "android"))]
mod protection;
mod stats;
mod style;
mod system;
mod target;
mod terminal;
mod ui;

use anyhow::{Result, bail};
use forward::Forward;
use std::io::IsTerminal;
use style::{Ink, Pen};
use target::{Options, Target};

const HELP: &str = "\
A remote terminal for slow and unreliable links.

Usage:
  yon [OPTIONS] [USER@]HOST [COMMAND...]
  yon stat [--json]         your sessions and tunnels, live
  yon --keys [HOST]         your keys, in the order yon tries them

Examples:
  yon myserver              a terminal
  yon myserver uptime       one command
  yon -t myserver htop      one command that needs a terminal
  yon -L 8080:localhost:80 myserver
                            port 8080 here leads to port 80 there

Connecting:
  -p, --port PORT           UDP port of yond, 444 unless set
  -l, --login USER          account on the server
  -i, --key FILE            use only this key

Commands:
  -t                        run it in a terminal
  -n                        give it no input

Tunnels and keys:
  -L [ADDRESS:]PORT:HOST:HOSTPORT
                            lead a port here to one the server can reach
  -N                        run nothing, for tunnels alone
  -A                        let programs on the server use your SSH agent

Showing:
      --no-predict          show only what the server has confirmed
      --stats               print a summary at the end
  -h, --help
  -V, --version

HOST can be a name from ~/.ssh/config. Settings are in SETTINGS.
Inside a session, Enter ~ . leaves at once.
Like ssh, yon ends with the status of COMMAND, or 255.";

enum Task {
    Terminal(Options, Vec<String>, ui::Options),
    Command(Options, Vec<String>, command::Options),
    Stat(stats::Format),
    Keys(Options),
    Print(String),
}

fn main() {
    system::prepare();
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{}", Pen::err().error(&format!("{e:#}")));
            255
        }
    };
    std::process::exit(code);
}

/// The Android app enrolls its own key. Only the public half leaves the app, unless the user exports it.
#[cfg(target_os = "android")]
fn device_key() -> Result<()> {
    use ssh_key::{LineEnding, PrivateKey, private::Ed25519Keypair};
    use std::io::Write;
    protection::clean_up(&system::home());
    let path = system::home().join("device_key");
    let key = if path.try_exists()? {
        PrivateKey::read_openssh_file(&path)?
    } else {
        let mut seed = [0; 32];
        aws_lc_rs::rand::fill(&mut seed).expect("the system has random numbers");
        let key = PrivateKey::new(Ed25519Keypair::from_seed(&seed).into(), "yon-android")?;
        let temp = path.with_extension("tmp");
        let mut file = system::private_file().write(true).create(true).truncate(true).open(&temp)?;
        file.write_all(key.to_openssh(LineEnding::LF)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(temp, path)?;
        key
    };
    println!("{}", key.public_key().to_openssh()?);
    Ok(())
}

fn run() -> Result<i32> {
    #[cfg(target_os = "android")]
    if std::env::args().nth(1).as_deref() == Some("--inspect-key") {
        use ssh_key::{Algorithm, HashAlg, PrivateKey};
        let path = std::env::args_os().nth(2).ok_or_else(|| anyhow::anyhow!("missing key file"))?;
        let key = PrivateKey::read_openssh_file(std::path::Path::new(&path))?;
        anyhow::ensure!(key.public_key().algorithm() == Algorithm::Ed25519, "expected Ed25519");
        println!("{}", key.public_key().fingerprint(HashAlg::Sha256));
        return Ok(0);
    }
    #[cfg(target_os = "android")]
    if std::env::args().nth(1).as_deref() == Some("--device-key") {
        device_key()?;
        return Ok(0);
    }
    #[cfg(target_os = "android")]
    if std::env::args().nth(1).as_deref() == Some("--key-protection") {
        let id = std::env::args().nth(2).ok_or_else(|| anyhow::anyhow!("Missing key"))?;
        println!("{}", export::command(&system::home(), &id, std::io::stdin().lock())?);
        return Ok(0);
    }
    // The passphrase comes through a pipe, because other processes can see arguments.
    #[cfg(target_os = "android")]
    if std::env::args().nth(1).as_deref() == Some("--export-device-key") {
        export::device_key(&system::home().join("device_key"), std::io::stdin().lock(), std::io::stdout().lock())?;
        return Ok(0);
    }
    #[cfg(target_os = "android")]
    if std::env::args().nth(1).as_deref() == Some("--local") {
        local::run()?;
        return Ok(0);
    }
    match task()? {
        Task::Print(text) => println!("{text}"),
        Task::Stat(format) => stats::show(format)?,
        Task::Keys(options) => println!("{}", keys::list(options, Pen::out())?),
        Task::Terminal(options, tunnels, ui) => return connect(options, &tunnels, |target, forward| ui::run(target, ui, forward)),
        Task::Command(options, tunnels, command) => return connect(options, &tunnels, |target, forward| command::run(target, command, forward)),
    }
    Ok(0)
}

fn connect<F: Future<Output = Result<i32>>>(options: Options, tunnels: &[String], run: impl FnOnce(Target, Forward) -> F) -> Result<i32> {
    let target = Target::find(options)?;
    let forward = Forward::open(&target, tunnels)?;
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let result = runtime.block_on(run(target, forward));
    runtime.shutdown_background(); // the keyboard thread may still be reading
    result
}

fn task() -> Result<Task> {
    use lexopt::prelude::*;
    let mut options = Options::default();
    let (mut predict, mut summary, mut format) = (true, false, stats::Format::Table);
    let (mut terminal, mut input, mut keys) = (false, true, false);
    let (mut tunnels, mut only_tunnels) = (Vec::new(), false);
    let (mut host, mut words) = (None::<String>, Vec::new());
    #[cfg(target_os = "android")]
    let mut explicit = false;
    let mut parser = lexopt::Parser::from_env();
    while let Some(arg) = parser.next()? {
        match arg {
            #[cfg(target_os = "android")]
            Long("profiles") => {
                phone::profiles(None, &mut options, false)?;
                return Ok(Task::Print("Use yon --profile 'Name' to connect.".into()));
            }
            #[cfg(target_os = "android")]
            Long("profile") if host.is_none() => {
                explicit = true;
                host = Some(parser.value()?.string()?);
            }
            Short('p') | Long("port") => options.port = Some(parser.value()?.parse()?),
            Short('l') | Long("login") => options.user = Some(parser.value()?.string()?),
            Short('i') | Long("key") => options.key = Some(parser.value()?.into()),
            Long("keys") => keys = true,
            Long("no-predict") => predict = false,
            Long("stats") => summary = true,
            Long("json") => format = stats::Format::Json,
            Short('v') | Long("verbose") => format = stats::Format::Detailed,
            Short('L') => tunnels.push(parser.value()?.string()?),
            Short('N') => only_tunnels = true,
            Short('A') => options.forward_agent = true,
            Short('t') => terminal = true,
            Short('n') => input = false,
            Short('h') | Long("help") => return Ok(Task::Print(Pen::out().help(&HELP.replace("SETTINGS", &target::config_path().display().to_string())))),
            Short('V') | Long("version") => return Ok(Task::Print(format!("{} {}", Pen::out().paint(Ink::Strong, "yon"), env!("CARGO_PKG_VERSION")))),
            Value(value) if host.is_none() => host = Some(value.string()?),
            // The rest is the command, with its own options.
            Value(word) => {
                words.push(word.string()?);
                for word in parser.raw_args()? {
                    words.push(word.string()?);
                }
            }
            _ => return Err(arg.unexpected().into()),
        }
    }
    #[cfg(target_os = "android")]
    let resolved = match host.as_deref() {
        Some("stat") if !explicit => false,
        Some(name) => phone::profiles(Some(name), &mut options, explicit)?,
        None => false,
    };
    #[cfg(not(target_os = "android"))]
    let resolved = false;
    match host.as_deref() {
        None if keys => Ok(Task::Keys(options)),
        None => Ok(Task::Print(Pen::out().help(&HELP.replace("SETTINGS", &target::config_path().display().to_string())))),
        Some("stat") if !resolved => Ok(Task::Stat(format)),
        Some(host) => {
            // The last @, because user names can contain one.
            if !resolved {
                match host.rsplit_once('@') {
                    Some((user, host)) => (options.user, options.host) = (Some(user.into()), host.into()),
                    None => options.host = host.into(),
                }
            }
            if keys {
                return Ok(Task::Keys(options));
            }
            // Joined by spaces, as SSH does: the remote shell takes it apart again.
            let command = Some(words.join(" ")).filter(|c| !c.is_empty());
            if only_tunnels && (tunnels.is_empty() || terminal || command.is_some()) {
                bail!("-N runs nothing, so give it at least one -L, and no command");
            }
            if !only_tunnels && (terminal || command.is_none() && std::io::stdin().is_terminal()) {
                Ok(Task::Terminal(options, tunnels, ui::Options { command, predict, summary }))
            } else {
                Ok(Task::Command(options, tunnels, command::Options { command, input: input && !only_tunnels, only_tunnels, summary }))
            }
        }
    }
}
