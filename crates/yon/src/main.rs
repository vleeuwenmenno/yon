//! yon: a remote terminal for slow and unreliable links.

mod command;
mod connect;
mod files;
mod forward;
mod keys;
mod log;
mod network;
mod stats;
mod target;
mod terminal;
mod ui;

use anyhow::{Result, bail};
use forward::Forward;
use std::io::IsTerminal;
use target::{Options, Target};

const HELP: &str = "\
A remote terminal for slow and unreliable links.

usage: yon [OPTIONS] [USER@]HOST [COMMAND...]
       yon stat [-v|--json]        live numbers of running sessions; -v shows much more
       yon --keys [HOST]           your keys, in the order yon tries them

  -p, --port PORT    UDP port of yond (444 unless set)
  -l, --login USER   account on the server
  -i, --key FILE     use only this key
  -t                 run COMMAND in a terminal, for programs such as htop
  -n                 give COMMAND no input
  -L [ADDRESS:]PORT:HOST:HOSTPORT
                     lead a port here to one that the server can reach
  -N                 run nothing, for tunnels alone
  -A                 let programs on the server use your SSH agent
      --no-predict   show only what the server has confirmed
      --stats        print a summary at the end

HOST can be a name from ~/.ssh/config. Settings are in ~/.config/yon/config.toml.
Inside a session, Enter ~ . leaves at once. Like ssh, yon ends with the status of COMMAND, or 255.";

enum Task {
    Terminal(Options, Vec<String>, ui::Options),
    Command(Options, Vec<String>, command::Options),
    Stat(stats::Format),
    Keys(Options),
    Print(String),
}

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("yon: {}", format!("{e:#}").replace('\r', ""));
            255
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32> {
    match task()? {
        Task::Print(text) => println!("{text}"),
        Task::Stat(format) => stats::show(format)?,
        Task::Keys(options) => println!("{}", keys::list(options)?),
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
    let mut parser = lexopt::Parser::from_env();
    while let Some(arg) = parser.next()? {
        match arg {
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
            Short('h') | Long("help") => return Ok(Task::Print(HELP.into())),
            Short('V') | Long("version") => return Ok(Task::Print(format!("yon {}", env!("CARGO_PKG_VERSION")))),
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
    match host.as_deref() {
        None if keys => Ok(Task::Keys(options)),
        None => Ok(Task::Print(HELP.into())),
        Some("stat") => Ok(Task::Stat(format)),
        Some(host) => {
            // The last @, because user names can contain one.
            match host.rsplit_once('@') {
                Some((user, host)) => (options.user, options.host) = (Some(user.into()), host.into()),
                None => options.host = host.into(),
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
