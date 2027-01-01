//! Which keys may log in: OpenSSH's `authorized_keys` files, read strictly.

#[cfg(windows)]
use crate::system::{Sid as Uid, check_owner};
use crate::system::{local_time, universal_time};
#[cfg(unix)]
use nix::unistd::Uid;
use ssh_key::{HashAlg, PublicKey};
use std::fs::OpenOptions;
use std::io::{Error, Read, Result};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use yon_local::{Ports, log};

/// Options about what yon does not have.
const HARMLESS: [&str; 6] = ["no-user-rc", "no-x11-forwarding", "permitlisten", "tunnel", "user-rc", "x11-forwarding"];
const MAX_FILE: u64 = 1 << 20;

/// What a key that may log in is allowed to do.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Allowed {
    /// Always run this, whatever the client asks for.
    pub command: Option<String>,
    /// Whether it may have a terminal.
    pub terminal: bool,
    /// Where its tunnels may lead.
    pub ports: Ports,
    /// Whether its sessions may use the user's SSH agent.
    pub agent: bool,
}

/// What this key may do according to the first of the files that lets it in. Call it with the
/// rights of the account: a file it cannot read does not count.
pub fn find(key: &PublicKey, files: &[PathBuf], home: &Path, owner: &Uid, client: IpAddr) -> Option<Allowed> {
    files.iter().find_map(|file| match read_checked(file, home, owner) {
        Ok(text) => text.lines().find_map(|line| allows(line, key, client)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            log(&format!("not using {}: {e}", file.display()));
            None
        }
    })
}

fn allows(line: &str, key: &PublicKey, client: IpAddr) -> Option<Allowed> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (options, listed) = match line.parse::<PublicKey>() {
        Ok(listed) => (Vec::new(), listed),
        Err(_) => {
            let (options, rest) = split_options(line);
            (options, rest.trim_start().parse().ok()?)
        }
    };
    if listed.key_data() != key.key_data() {
        return None;
    }
    match read_options(&options, client) {
        Ok(allowed) => Some(allowed),
        Err(why) => {
            log(&format!("key {} refused: {why:?}", key.fingerprint(HashAlg::Sha256)));
            None
        }
    }
}

/// Ignoring a restriction would turn a backup key into a full shell, so an unknown one refuses.
fn read_options(options: &[&str], client: IpAddr) -> std::result::Result<Allowed, String> {
    let mut allowed = Allowed { command: None, terminal: true, ports: Ports::All, agent: true };
    let (mut may_tunnel, mut places) = (true, Vec::new());
    for option in options {
        let (name, value) = option.split_once('=').map_or((*option, None), |(n, v)| (n, Some(v)));
        let value = match value.map(|v| v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).ok_or(v)) {
            Some(Err(_)) => return Err(format!("the value of {name} has no quotes")),
            value => value.and_then(std::result::Result::ok).map(|v| v.replace("\\\"", "\"")),
        };
        match (name.to_ascii_lowercase().as_str(), value) {
            ("restrict", None) => (allowed.terminal, allowed.agent, may_tunnel) = (false, false, false),
            ("no-pty", None) => allowed.terminal = false,
            ("pty", None) => allowed.terminal = true,
            ("no-agent-forwarding", None) => allowed.agent = false,
            ("agent-forwarding", None) => allowed.agent = true,
            ("no-port-forwarding", None) => may_tunnel = false,
            ("port-forwarding", None) => may_tunnel = true,
            ("permitopen", Some(place)) => places.push(read_place(&place).ok_or_else(|| format!("cannot read permitopen {place}"))?),
            ("command", Some(command)) if allowed.command.is_none() => allowed.command = Some(command),
            ("from", Some(list)) => {
                if !is_from(&list, client)? {
                    return Err(format!("it may not be used from {client}"));
                }
            }
            ("expiry-time", Some(time)) => {
                let end = read_time(&time).ok_or_else(|| format!("cannot read expiry-time {time}"))?;
                if SystemTime::now().duration_since(UNIX_EPOCH).is_ok_and(|now| now.as_secs() as i64 >= end) {
                    return Err("it has expired".into());
                }
            }
            (name, _) if HARMLESS.contains(&name) => {}
            _ => return Err(format!("yon does not support its option {name}")),
        }
    }
    if !may_tunnel {
        allowed.ports = Ports::None;
    } else if !places.is_empty() {
        allowed.ports = Ports::Only(places);
    }
    Ok(allowed)
}

/// `HOST:PORT`, where the port can be `*`. An address of IPv6 is in brackets.
fn read_place(text: &str) -> Option<(String, Option<u16>)> {
    let (host, port) = text.rsplit_once(':')?;
    let is_v6 = host.starts_with('[') && host.ends_with(']');
    let host = if is_v6 { &host[1..host.len() - 1] } else { host };
    let port = if port == "*" { None } else { Some(port.parse().ok().filter(|p| *p > 0)?) };
    (!host.is_empty() && (is_v6 || !host.contains(':'))).then(|| (host.into(), port))
}

/// OpenSSH's `from`: addresses, networks and patterns; one with `!` in front forbids. Host names
/// are not looked up, so they never match, and forbidding one cannot be done.
fn is_from(list: &str, client: IpAddr) -> std::result::Result<bool, String> {
    let mut matched = false;
    for item in list.split(',').map(str::trim) {
        let (forbids, pattern) = item.strip_prefix('!').map_or((false, item), |p| (true, p));
        let is_address = !pattern.is_empty() && pattern.bytes().all(|b| b"0123456789.*?/".contains(&b))
            || pattern.contains(':') && pattern.bytes().all(|b| b.is_ascii_hexdigit() || b":.*?/".contains(&b));
        let literal = pattern.parse::<IpAddr>().ok().map(|ip| ip.to_canonical());
        // An address of IPv6 can be written in many ways, so a pattern may miss some.
        let is_exact = literal.is_some() || pattern.contains('/') || !pattern.contains(':');
        if forbids && !(is_address && is_exact) {
            return Err(format!("yon cannot forbid {pattern}; use an address or a network"));
        }
        let is_match = match pattern.split_once('/') {
            Some((network, length)) => {
                let network = network.parse().ok().zip(length.parse().ok());
                let (network, length) = network.ok_or_else(|| format!("cannot read the network {pattern}"))?;
                is_in_network(client, network, length).ok_or_else(|| format!("cannot read the network {pattern}"))?
            }
            None if literal.is_some() => literal == Some(client),
            None => is_address && fits(pattern.as_bytes(), client.to_string().as_bytes()),
        };
        if is_match && forbids {
            return Ok(false);
        }
        matched |= is_match;
    }
    Ok(matched)
}

fn is_in_network(address: IpAddr, network: IpAddr, length: u32) -> Option<bool> {
    let bits = |ip: IpAddr| match ip {
        IpAddr::V4(ip) => (u128::from(ip.to_bits()) << 96, 32),
        IpAddr::V6(ip) => (ip.to_bits(), 128),
    };
    // Addresses of IPv4 can be written as IPv6.
    let (network, length) = match network.to_canonical() {
        IpAddr::V4(v4) if network.is_ipv6() => (IpAddr::V4(v4), length.checked_sub(96)?),
        _ => (network, length),
    };
    let ((address, size), (network, network_size)) = (bits(address), bits(network));
    let mask = if length == 0 { 0 } else { u128::MAX << 128u32.checked_sub(length)? };
    (length <= network_size && network & !mask == 0).then_some(size == network_size && address & mask == network)
}

/// `*` stands for anything, `?` for one character.
fn fits(pattern: &[u8], text: &[u8]) -> bool {
    // Which beginnings of the text the pattern so far can stand for.
    let mut ends = vec![false; text.len() + 1];
    ends[0] = true;
    for p in pattern {
        if *p == b'*' {
            let first = ends.iter().position(|e| *e).unwrap_or(ends.len());
            ends[first..].fill(true);
        } else {
            for i in (0..text.len()).rev() {
                ends[i + 1] = ends[i] && (*p == b'?' || p.eq_ignore_ascii_case(&text[i]));
            }
            ends[0] = false;
        }
    }
    ends[text.len()]
}

/// `YYYYMMDD[HHMM[SS]]`, in local time unless a `Z` follows.
fn read_time(text: &str) -> Option<i64> {
    let digits = text.strip_suffix('Z').unwrap_or(text);
    let to_seconds = if digits == text { local_time } else { universal_time };
    if !matches!(digits.len(), 8 | 12 | 14) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let part = |range: std::ops::Range<usize>| digits.get(range).map_or(Some(0), |d| d.parse().ok());
    let (month, day, hour, minute, second) = (part(4..6)?, part(6..8)?, part(8..10)?, part(10..12)?, part(12..14)?);
    let year = part(0..4)?;
    let days = match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    let is_real = (1..=days).contains(&day) && hour < 24 && minute < 60 && second < 60;
    if is_real { to_seconds(year, month, day, hour, minute, second) } else { None }
}

/// Splits `option,option="a, b" rest`. As in OpenSSH, commas and spaces inside quotes do not
/// count, nor do quotes after a backslash.
fn split_options(line: &str) -> (Vec<&str>, &str) {
    let (mut options, mut from, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (i, c) in line.char_indices() {
        match c {
            '"' if !escaped => quoted = !quoted,
            ',' if !quoted => {
                options.push(&line[from..i]);
                from = i + 1;
            }
            ' ' | '\t' if !quoted => {
                options.push(&line[from..i]);
                return (options, &line[i..]);
            }
            _ => {}
        }
        escaped = c == '\\' && !escaped;
    }
    (options, "")
}

/// Reads a file only if nobody else could have written it. As in OpenSSH, what is above the home
/// directory is the administrator's business.
fn read_checked(path: &Path, home: &Path, owner: &Uid) -> Result<String> {
    let (path, home) = (path.canonicalize()?, home.canonicalize()?);
    for parent in path.ancestors().skip(1) {
        check_owner(parent, owner)?;
        if parent == home {
            break;
        }
    }
    let mut options = OpenOptions::new();
    // Opening a pipe would otherwise wait for someone to write to it.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.read(true).open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(Error::other("not a normal file, or too large"));
    }
    #[cfg(unix)]
    check_meta(&meta, &path, owner)?;
    #[cfg(windows)]
    check_owner(&path, owner)?;
    let mut text = Vec::new();
    file.take(MAX_FILE).read_to_end(&mut text)?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

#[cfg(unix)]
fn check_owner(path: &Path, owner: &Uid) -> Result<()> {
    check_meta(&path.metadata()?, path, owner)
}

#[cfg(unix)]
fn check_meta(meta: &std::fs::Metadata, path: &Path, owner: &Uid) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let trusted = meta.uid() == 0 || meta.uid() == owner.as_raw();
    let others_write = meta.mode() & 0o022 != 0;
    // In a directory with the sticky bit, such as /tmp, others cannot replace our files.
    if trusted && (!others_write || meta.is_dir() && meta.mode() & 0o1000 != 0) {
        return Ok(());
    }
    Err(Error::other(format!("others can write to {}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILM+rvN+ot98qgEN796jTiQfZfG1KaT0PtFDJ/XFSqti";
    const OTHER: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

    #[test]
    fn quoted_commands_preserve_restrictions() {
        let key = KEY.parse().unwrap();
        let client = "10.1.2.3".parse().unwrap();
        for first in ["", " ", ",", "x", "日本語", "a\"b", "no-pty"] {
            for second in ["", ",pty", " -n", "\"quoted\"", " ,agent-forwarding", "\t"] {
                let command = format!("{first}{second}");
                let quoted = command.replace('"', "\\\"");
                let line = format!("restrict,command=\"{quoted}\" {KEY}");
                let allowed = allows(&line, &key, client).unwrap();
                assert_eq!(allowed.command, Some(command));
                assert!(!allowed.terminal && !allowed.agent && allowed.ports == Ports::None);
            }
        }
    }

    #[test]
    fn restrictions_are_never_ignored() {
        let (key, client): (PublicKey, IpAddr) = (KEY.parse().unwrap(), "10.1.2.3".parse().unwrap());
        let all = Allowed { command: None, terminal: true, ports: Ports::All, agent: true };
        let free = Some(all.clone());
        let plain = Some(Allowed { terminal: false, ..all.clone() });
        let none = Allowed { command: None, terminal: false, ports: Ports::None, agent: false };
        let only = |command: &str, terminal| Some(Allowed { command: Some(command.into()), terminal, ..all.clone() });
        let to = |places: &[(&str, Option<u16>)]| Ports::Only(places.iter().map(|(h, p)| ((*h).into(), *p)).collect());
        for (line, expected) in [
            (KEY.to_owned(), free.clone()),
            (format!("{KEY} me@laptop"), free.clone()),
            (format!("  {KEY}"), free.clone()),
            (format!("no-port-forwarding,no-X11-forwarding {KEY}"), Some(Allowed { ports: Ports::None, ..all.clone() })),
            (format!("no-agent-forwarding {KEY}"), Some(Allowed { agent: false, ..all.clone() })),
            (format!("restrict,agent-forwarding {KEY}"), Some(Allowed { agent: true, ..none.clone() })),
            (format!("restrict,port-forwarding,permitopen=\"db:5432\" {KEY}"), Some(Allowed { ports: to(&[("db", Some(5432))]), ..none.clone() })),
            (format!("restrict,permitopen=\"db:5432\" {KEY}"), Some(none.clone())),
            (format!("permitopen=\"[::1]:80\",permitopen=\"*:*\" {KEY}"), Some(Allowed { ports: to(&[("::1", Some(80)), ("*", None)]), ..all.clone() })),
            (format!("permitopen=\"::1:80\" {KEY}"), None),
            (format!("permitopen=\"80\" {KEY}"), None),
            (format!("permitopen=\"db:0\" {KEY}"), None),
            (format!("permitopen {KEY}"), None),
            (format!("# {KEY}"), None),
            (OTHER.to_owned(), None),
            (format!("command=\"backup\" {KEY}"), only("backup", true)),
            (format!("command=\"say \\\"a, b\\\" c\",no-pty {KEY}"), only("say \"a, b\" c", false)),
            (format!("command=\"a\",command=\"b\" {KEY}"), None),
            (format!("command=backup {KEY}"), None),
            (format!("command {KEY}"), None),
            (format!("no-pty {KEY}"), plain.clone()),
            (format!("restrict {KEY}"), Some(none.clone())),
            (format!("restrict,pty {KEY}"), Some(Allowed { terminal: true, ..none })),
            (format!("from=\"10.0.0.0/8\" {KEY}"), free.clone()),
            (format!("from=\"192.168.0.0/16,10.1.2.*\" {KEY}"), free.clone()),
            (format!("from=\"10.0.0.0/8,!10.1.2.3\" {KEY}"), None),
            (format!("from=\"10.0.0.0/8,!bad.example.org\" {KEY}"), None),
            (format!("from=\"*.example.org\" {KEY}"), None),
            (format!("from=\"192.168.0.0/16\" {KEY}"), None),
            (format!("from=\"10.1.2.3/8\" {KEY}"), None),
            (format!("from=\"10.0.0.0/99\" {KEY}"), None),
            (format!("from=\"::/0\" {KEY}"), None),
            (format!("from=\"*,!::ffff:10.1.2.3\" {KEY}"), None),
            (format!("from=\"*,!::ffff:10.0.0.0/104\" {KEY}"), None),
            (format!("from=\"*,!2001:0db8::*\" {KEY}"), None),
            (format!("from=\"*,!2001:0db8::1\" {KEY}"), free.clone()),
            (format!("no-pty,pty {KEY}"), free.clone()), // as OpenSSH does it: the last one counts
            (format!("from=\"\" {KEY}"), None),
            (format!("expiry-time=\"20200101\" {KEY}"), None),
            (format!("expiry-time=\"20990101\" {KEY}"), free.clone()),
            (format!("expiry-time=\"209901011200Z\" {KEY}"), free.clone()),
            (format!("expiry-time=\"soon\" {KEY}"), None),
            (format!("expiry-time=\"20991301\" {KEY}"), None),
            (format!("cert-authority {KEY}"), None),
            (format!("environment=\"A=b\" {KEY}"), None),
            (format!("no-port-forwarding,invented-tomorrow {KEY}"), None),
            (format!("command=\"echo , {KEY}\" {OTHER}"), None),
            (format!("command=\"say \\\" {KEY}\" {OTHER}"), None),
            (format!(",{KEY}"), None),
        ] {
            assert_eq!(allows(&line, &key, client), expected, "{line}");
        }
    }

    #[test]
    fn an_address_is_forbidden_however_it_is_written() {
        let client = "2001:db8::1".parse().unwrap();
        for list in ["*,!2001:0db8::1", "2001:db8::/32,!2001:db8:0:0::1", "*,!2001:DB8::/64"] {
            assert_eq!(is_from(list, client), Ok(false), "{list}");
        }
        assert_eq!(is_from("2001:0DB8::1", client), Ok(true));
    }

    #[test]
    fn patterns_stand_for_text() {
        for (pattern, text, expected) in
            [("*", "", true), ("10.*", "10.1", true), ("1?.1", "10.1", true), ("*.1", "10.12", false), ("10", "10.1", false), ("*0*", "10.1", true)]
        {
            assert_eq!(fits(pattern.as_bytes(), text.as_bytes()), expected, "{pattern} {text}");
        }
    }

    #[test]
    fn times_are_read_as_openssh_does() {
        assert_eq!(read_time("20000101Z"), Some(946_684_800));
        assert_eq!(read_time("20000101000102Z"), Some(946_684_862));
        assert!(read_time("20000101").is_some_and(|t| (t - 946_684_800).abs() <= 14 * 3600));
        assert!(read_time("20000229Z").is_some());
        for invalid in ["2000", "21000229Z", "20250431", "20260229010101Z", "20260100"] {
            assert_eq!(read_time(invalid), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_others_can_write_is_not_used() {
        use nix::unistd::geteuid;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("yond-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |path: &Path, mode: u32| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(&dir, 0o700);
        let file = dir.join("authorized_keys");
        std::fs::write(&file, format!("{OTHER}\n{KEY} me\n")).unwrap();
        let key: PublicKey = KEY.parse().unwrap();
        let find = |file: &Path, home: &Path| super::find(&key, &[file.into()], home, &geteuid(), "10.1.2.3".parse().unwrap()).is_some();
        let allowed = || find(&file, Path::new("/"));
        mode(&file, 0o600);
        assert!(allowed());
        mode(&file, 0o620);
        assert!(!allowed(), "group can write the file");
        mode(&file, 0o644);
        mode(&dir, 0o777);
        assert!(!allowed(), "others can write the directory");
        assert!(!find(&file, &dir), "the home directory itself counts");
        mode(&dir, 0o700);
        assert!(find(&file, &dir));
        assert!(!find(&dir.join("missing"), &dir));
        nix::unistd::mkfifo(&dir.join("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert!(!find(&dir.join("pipe"), &dir), "and does not wait");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
