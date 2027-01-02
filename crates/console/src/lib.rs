//! Commands shared by the two mobile consoles. No shell expansion or host process execution.
#![cfg(unix)]
mod files;
mod job;
pub use job::Job;
mod mobile_http;
mod mobile_net;
mod speed;
mod text;

use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

pub const PROMPT: &str = "phone ❯ ";
pub const HELP: &str = "\
yon \"My laptop\"     yon --profiles     yon user@host
dig   nslookup   ping   traceroute   ip   nc   whois
curl   wget   speedtest   fast   fastfetch
pwd   ls   cat   touch   cp   mv   rm   less
echo   tee   grep   sed   awk   jq   head   tail   wc   sort
tar   gzip   gunzip   clear   help   exit
Tab completes commands and profiles. Ctrl-C stops.";
pub const WELCOME: &str = "Local shell";
const LIMIT: usize = 1 << 20;
const COMMANDS: &str = "yon dig nslookup ping traceroute ip nc whois curl wget speedtest fast fastfetch pwd ls cat touch cp mv rm less echo tee grep sed awk jq head tail wc sort tar gzip gunzip clear help exit";

pub fn complete(input: &str, names: &[String]) -> Vec<String> {
    let mut list: Vec<_> = if let Some(prefix) = input.strip_prefix("yon ") {
        let prefix = prefix.trim_start_matches(['\'', '"']).to_lowercase();
        names
            .iter()
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control) && s.to_lowercase().starts_with(&prefix))
            .map(|s| format!("yon {}", shell_words::quote(s)))
            .collect()
    } else {
        COMMANDS.split_whitespace().filter(|cmd| cmd.starts_with(input)).map(str::to_owned).collect()
    };
    list.sort();
    list.dedup();
    list
}

pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

// Only unquoted pipes separate stages. Never interpret substitutions or redirects.
fn stages(input: &str) -> Result<Vec<Vec<String>>> {
    ensure!(input.len() <= 512 && !input.chars().any(char::is_control), "Invalid command line");
    let mut result = Vec::new();
    let mut quote = None;
    let mut escape = false;
    let mut start = 0;
    for (i, c) in input.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if c == '\\' && quote != Some('\'') {
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            if q == c {
                quote = None;
            }
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if c == '|' {
            ensure!(result.len() < 7, "Use at most eight commands");
            result.push(shell_words::split(&input[start..i])?);
            start = i + 1;
        }
    }
    result.push(shell_words::split(&input[start..])?);
    ensure!(result.iter().all(|args| !args.is_empty()), "Expected a command");
    Ok(result)
}

pub fn destination(input: &str) -> Result<String> {
    let parts = stages(input)?;
    ensure!(parts.len() == 1, "Cannot pipe a connection");
    let args = &parts[0];
    match &args[1..] {
        [] => Ok("--profiles".into()),
        [name] if !name.starts_with('-') || name == "--profiles" => Ok(name.clone()),
        [flag, name] if flag == "--profile" => Ok(name.clone()),
        _ => bail!("Use yon \"Profile name\", yon --profiles or yon user@host"),
    }
}

pub fn run(input: &str, cwd: &Path, device: &str, cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let parts = stages(input)?;
    let mut pipe: Option<String> = None;
    for (i, args) in parts.iter().enumerate() {
        ensure!(!cancelled(), "Stopped");
        let last = i + 1 == parts.len();
        let mut buffer = String::new();
        let mut overflow = false;
        let mut write = |s: &str| {
            if cancelled() {
                return;
            }
            if last {
                emit(&clean(s));
            } else if buffer.len() + s.len() < LIMIT {
                buffer.push_str(s);
                if !s.ends_with('\n') {
                    buffer.push('\n');
                }
            } else {
                overflow = true;
            }
        };
        let cmd = args[0].as_str();
        match cmd {
            "help" => write(HELP),
            "speedtest" if i == 0 && last => {
                ensure!(args.len() == 1 || args[1..] == ["--help"], "Usage: speedtest");
                write(speed::TITLE);
                if args.len() == 1 {
                    let mut values = Vec::new();
                    for _ in 0..speed::STEPS {
                        write(&speed::step(&mut values, cancelled)?);
                    }
                    write(&speed::summary(&values));
                }
            }
            "tee" => {
                ensure!(args.len() == 2, "Usage: COMMAND | tee FILE");
                let input = pipe.take().context("Supply pipe input")?;
                files::save(cwd, &args[1], &input)?;
                write(&input);
            }
            "echo" => write(&args[1..].join(" ")),
            "fastfetch" => {
                write(&format!("  >_   yon  {}\n  ───────────────────\n{device}\n  Shell      yon\n  Terminal   yon mobile", env!("CARGO_PKG_VERSION")))
            }
            "curl" | "wget" | "fast" if i == 0 => {
                let mut output = String::new();
                let result = mobile_http::run(args, cwd, cancelled, &mut |part| {
                    output.push_str(part);
                    if let Some(end) = output.rfind('\n') {
                        write(&output[..=end]);
                        output.drain(..=end);
                    }
                });
                if !output.is_empty() {
                    write(&output);
                }
                result?;
            }
            "dig" | "ping" | "traceroute" | "ip" | "nslookup" | "nc" | "whois" if i == 0 => {
                ensure!(last || cmd != "ping" || args.iter().any(|s| s == "-c"), "Use ping -c COUNT in a pipeline");
                mobile_net::run(args, cancelled, &mut write)?;
            }
            "pwd" | "ls" | "touch" | "mv" | "cp" | "rm" | "gzip" | "gunzip" | "tar" if i == 0 => files::run(args, cwd, &mut write)?,
            "cat" | "less" | "grep" | "awk" | "jq" | "sed" | "wc" | "head" | "tail" | "sort" => text::run(args, cwd, pipe.take(), &mut write)?,
            _ => bail!("{cmd}: unavailable here. Type help for commands."),
        }
        ensure!(!overflow, "Pipeline exceeds 1 MiB");
        pipe = Some(buffer);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_stay_data() {
        for name in ["Menno’s laptop", "a'b $HOME | echo hi", "desk"] {
            let input = complete("yon ", &[name.into()]).pop().unwrap();
            assert_eq!(destination(&input).unwrap(), name);
        }
        assert!(destination("yon foo | cat").is_err());
    }
    #[test]
    fn filters_and_quotes() {
        let mut output = String::new();
        run(r#"echo '{"x":"a|b"}' | jq -r .x | sed 's/b/c/' | grep c"#, Path::new("."), "", &|| false, &mut |s| output.push_str(s)).unwrap();
        assert_eq!(output.trim(), "a|c");
        assert_eq!(clean("ok\x1b\x07\r"), "ok");
    }
}
