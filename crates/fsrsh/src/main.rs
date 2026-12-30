//! fsrsh: a remote terminal for slow and unreliable links.

mod connect;
mod files;
mod keys;
mod stats;
mod target;
mod terminal;
mod ui;

use anyhow::{Result, bail};
use target::{Options, Target};

const HELP: &str = "\
A remote terminal for slow and unreliable links.

usage: fsrsh [OPTIONS] [USER@]HOST
       fsrsh stat [--json]           live numbers of running sessions

  -p, --port PORT    UDP port of fsrshd (444 unless set)
  -l, --login USER   account on the server
  -i, --key FILE     use only this key
      --no-predict   show only what the server has confirmed
      --stats        print a summary at the end

HOST can be a name from ~/.ssh/config. Settings are in ~/.config/fsrsh/config.toml.
Inside a session, Enter ~ . leaves at once.";

enum Task {
    Connect(Options, ui::Options),
    Stat { json: bool },
    Print(String),
}

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("fsrsh: {}", format!("{e:#}").replace('\r', ""));
            255
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32> {
    match task()? {
        Task::Print(text) => println!("{text}"),
        Task::Stat { json } => stats::show(json)?,
        Task::Connect(options, ui) => {
            let target = Target::find(options)?;
            let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
            let result = runtime.block_on(ui::run(target, ui));
            runtime.shutdown_background(); // the keyboard thread may still be reading
            return result;
        }
    }
    Ok(0)
}

fn task() -> Result<Task> {
    use lexopt::prelude::*;
    let mut options = Options::default();
    let mut ui = ui::Options { predict: true, summary: false };
    let (mut host, mut json) = (None::<String>, false);
    let mut parser = lexopt::Parser::from_env();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('p') | Long("port") => options.port = Some(parser.value()?.parse()?),
            Short('l') | Long("login") => options.user = Some(parser.value()?.string()?),
            Short('i') | Long("key") => options.key = Some(parser.value()?.into()),
            Long("no-predict") => ui.predict = false,
            Long("stats") => ui.summary = true,
            Long("json") => json = true,
            Short('h') | Long("help") => return Ok(Task::Print(HELP.into())),
            Short('V') | Long("version") => return Ok(Task::Print(format!("fsrsh {}", env!("CARGO_PKG_VERSION")))),
            Value(value) if host.is_none() => host = Some(value.string()?),
            Value(_) => bail!("single commands do not work yet; use ssh for them"),
            _ => return Err(arg.unexpected().into()),
        }
    }
    match host.as_deref() {
        None => Ok(Task::Print(HELP.into())),
        Some("stat") => Ok(Task::Stat { json }),
        Some(host) => {
            // The last @, because user names can contain one.
            match host.rsplit_once('@') {
                Some((user, host)) => (options.user, options.host) = (Some(user.into()), host.into()),
                None => options.host = host.into(),
            }
            Ok(Task::Connect(options, ui))
        }
    }
}
