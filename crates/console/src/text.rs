use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::Value;
use std::path::Path;

pub fn run(args: &[String], cwd: &Path, pipe: Option<String>, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let cmd = args[0].as_str();
    let mut args = &args[1..];
    let flag = if args.first().is_some_and(|s| s.starts_with('-') && s != "-") {
        let f = args[0].as_str();
        args = &args[1..];
        f
    } else {
        ""
    };
    let mut take = || -> Result<&str> {
        let (first, rest) = args.split_first().context("Missing argument")?;
        args = rest;
        Ok(first)
    };
    let pattern = if matches!(cmd, "grep" | "jq" | "sed" | "awk") { take()? } else { "" };
    let n: usize = if flag == "-n" && matches!(cmd, "head" | "tail") { take()?.parse()? } else { 10 };
    let (input, name) = match args {
        [] => (pipe.context("Supply a file or pipe input")?, ""),
        [file] if file == "-" => (pipe.context("Supply a file or pipe input")?, ""),
        [file] => (super::files::read(cwd, file)?, file.as_str()),
        _ => bail!("Supply one file or pipe input"),
    };
    let lines = input.lines();
    match (cmd, flag) {
        ("cat" | "less", "") => emit(&input),
        ("head" | "tail", "" | "-n") => {
            let skip = if cmd == "tail" { lines.clone().count().saturating_sub(n) } else { 0 };
            emit(&lines.skip(skip).take(n).collect::<Vec<_>>().join("\n"));
        }
        ("grep", "" | "-i" | "-v" | "-n" | "-F") => {
            let pattern = if flag == "-F" { regex::escape(pattern) } else { pattern.to_owned() };
            let regex = regex::RegexBuilder::new(&pattern).case_insensitive(flag == "-i").size_limit(1 << 20).build()?;
            for (i, line) in lines.enumerate() {
                if regex.is_match(line) != (flag == "-v") {
                    if flag == "-n" { emit(&format!("{}:{line}", i + 1)) } else { emit(line) }
                }
            }
        }
        ("sort", "" | "-r" | "-u") => {
            let mut list = lines.collect::<Vec<_>>();
            list.sort_unstable();
            if flag == "-r" {
                list.reverse();
            }
            if flag == "-u" {
                list.dedup();
            }
            emit(&list.join("\n"));
        }
        ("wc", "" | "-c" | "-w" | "-l") => {
            let counts = [input.matches('\n').count(), input.split_whitespace().count(), input.len()];
            let result = match flag {
                "-l" => counts[0].to_string(),
                "-w" => counts[1].to_string(),
                "-c" => counts[2].to_string(),
                _ => format!("{} {} {}", counts[0], counts[1], counts[2]),
            };
            emit(format!("{result} {name}").trim_end());
        }
        ("jq", "" | "-r" | "-c") => {
            let root: Value = serde_json::from_str(&input)?;
            let mut value = &root;
            let fields = pattern.strip_prefix('.').context("Use jq '.field'")?;
            let each = fields.ends_with("[]");
            for key in fields.trim_end_matches("[]").split('.').filter(|s| !s.is_empty()) {
                value = &value[key];
            }
            let mut show = |v: &Value| -> Result<()> {
                if flag == "-r"
                    && let Some(s) = v.as_str()
                {
                    emit(s);
                } else if flag == "-c" {
                    emit(&v.to_string());
                } else {
                    emit(&serde_json::to_string_pretty(v)?);
                }
                Ok(())
            };
            if each {
                for v in value.as_array().context("Expected an array")? {
                    show(v)?;
                }
            } else {
                show(value)?;
            }
        }
        ("awk", "") => {
            let re = Regex::new(r"^\{\s*print\s+\$(\d+)\s*\}$")?;
            let number: usize = re.captures(pattern).context("Use awk '{print $1}'")?[1].parse()?;
            for line in lines {
                emit(if number == 0 { line } else { line.split_whitespace().nth(number - 1).unwrap_or("") });
            }
        }
        ("sed", "") => {
            let parts = pattern.split('/').collect::<Vec<_>>();
            let ["s", from, to, how] = parts.as_slice() else { bail!("Use sed 's/old/new/g'") };
            ensure!(!from.is_empty() && matches!(*how, "" | "g"), "Use sed 's/old/new/g'");
            ensure!(input.len().saturating_add(input.matches(from).count().saturating_mul(to.len())) <= super::LIMIT, "Result too long");
            emit(&lines.map(|s| if how.is_empty() { s.replacen(from, to, 1) } else { s.replace(from, to) }).collect::<Vec<_>>().join("\n"));
        }
        _ => bail!("Unsupported option for {cmd}: {flag}"),
    }
    Ok(())
}
