//! Network commands for the local shells on Android and iPhone.
//! Each checks one destination the user named. None of them starts another program.
//! Text from the network is escaped, so a server cannot send control codes to the screen.
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// How long a blocked step can delay Ctrl-C.
const TICK: Duration = Duration::from_millis(100);
const LOOKUP: Duration = Duration::from_secs(15);
/// Between traceroute probes to one hop.
const PACE: Duration = Duration::from_millis(100);
const STOPPED: &str = "Stopped";
const TYPES: [(&str, u16); 12] =
    [("A", 1), ("NS", 2), ("CNAME", 5), ("SOA", 6), ("PTR", 12), ("MX", 15), ("TXT", 16), ("AAAA", 28), ("SRV", 33), ("SVCB", 64), ("HTTPS", 65), ("CAA", 257)];

const DIG: &str = "dig [@SERVER] NAME [TYPE] [+short]
dig -x ADDRESS [+short]
Types: A AAAA CAA CNAME HTTPS MX NS PTR SOA SRV SVCB TXT
Asks the phone's resolver, including its VPN, unless you name a server.";
const NSLOOKUP: &str = "nslookup [-type=TYPE] NAME|ADDRESS [SERVER]";
const PING: &str = "ping [-4|-6] [-c COUNT] [-i SECONDS] [-W SECONDS] [-s BYTES] [-t TTL] HOST
ping -T PORT HOST    time TCP connections instead of ICMP
Runs until Ctrl-C without -c.";
const TRACEROUTE: &str = "traceroute [-4|-6] [-m MAX_HOPS] [-q PROBES] [-w SECONDS] HOST
Sends ICMP echo and prints addresses, not names.";
const WHOIS: &str = "whois [-h SERVER] NAME|ADDRESS|ASnumber";
const NC: &str = "nc [-z] [-v] [-4|-6] [-w SECONDS] HOST PORT
Only checks whether one TCP port accepts a connection. It sends nothing.";
const IP: &str = "ip [-4|-6] addr [show] [dev NAME]";

/// Runs one command. `args` starts with its name. `emit` gets one line at a time, without a newline.
/// `ping` prints its summary and succeeds when cancelled. The others return an error.
pub fn run(args: &[String], cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some((&command, rest)) = args.split_first() else { bail!("No command") };
    ensure!(rest.len() <= 32 && rest.iter().all(|a| a.len() <= 1024), "Too many or too long arguments");
    type Command = fn(&[&str], &dyn Fn() -> bool, &mut dyn FnMut(&str)) -> Result<()>;
    let (usage, work): (&str, Command) = match command {
        "dig" => (DIG, dig),
        "nslookup" => (NSLOOKUP, nslookup),
        "ping" => (PING, ping),
        "traceroute" => (TRACEROUTE, traceroute),
        "whois" => (WHOIS, whois),
        "nc" => (NC, nc),
        "ip" => (IP, ip),
        _ => bail!("{}: not a network command", clean(command.as_bytes())),
    };
    if rest.is_empty() || rest.contains(&"--help") {
        usage.lines().for_each(emit);
        return Ok(());
    }
    work(rest, cancelled, emit).with_context(|| command.to_string()).map_err(|e| anyhow::anyhow!("{e:#}"))
}

/// Keeps printable text and escapes the rest like a DNS master file.
fn clean(bytes: &[u8]) -> String {
    let mut out = String::new();
    for part in bytes.utf8_chunks() {
        for c in part.valid().chars() {
            // Direction overrides can make a name look like another one.
            if c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}') {
                c.encode_utf8(&mut [0; 4]).bytes().for_each(|b| out += &format!("\\{b:03}"));
            } else {
                out.push(c);
            }
        }
        part.invalid().iter().for_each(|b| out += &format!("\\{b:03}"));
    }
    out
}

fn host(text: &str) -> Result<&str> {
    let plain = text.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_:%".contains(&b));
    ensure!(text.is_ascii(), "Use the xn-- form of an international name");
    ensure!(!text.is_empty() && text.len() <= 254 && plain && !text.starts_with('-'), "Invalid name or address");
    Ok(text)
}

fn number<T: std::str::FromStr + PartialOrd + std::fmt::Display>(option: &str, value: Option<&str>, low: T, high: T) -> Result<T> {
    let value = value.and_then(|v| v.parse::<T>().ok()).filter(|v| *v >= low && *v <= high);
    value.with_context(|| format!("{option} needs a number from {low} to {high}"))
}

fn port(text: &str) -> Result<u16> {
    number("PORT", Some(text), 1, 65535).context("Name one port")
}

type Options<'a> = Vec<(char, &'a str)>;

/// Splits `-c5` and `-c 5` alike. Options without a value are in `flags`.
fn options<'a>(args: &[&'a str], flags: &str, valued: &str) -> Result<(Options<'a>, Vec<&'a str>)> {
    let (mut found, mut plain, mut args) = (Vec::new(), Vec::new(), args.iter());
    while let Some(&arg) = args.next() {
        let Some(mut rest) = arg.strip_prefix('-').filter(|r| !r.is_empty()) else {
            plain.push(arg);
            continue;
        };
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            if flags.contains(c) {
                found.push((c, ""));
            } else if valued.contains(c) {
                let value = if rest.is_empty() { args.next().copied() } else { Some(rest) };
                found.push((c, value.with_context(|| format!("-{c} needs a value"))?));
                break;
            } else {
                bail!("Unknown option {}. Try --help.", clean(arg.as_bytes()));
            }
        }
    }
    Ok((found, plain))
}

/// Waits for blocking work without delaying Ctrl-C. Abandoned work ends at its own limit.
fn background<T: Send + 'static>(cancelled: &dyn Fn() -> bool, limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let (give, take) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("lookup".into()).spawn(move || give.send(work()))?;
    let end = Instant::now() + limit;
    loop {
        ensure!(!cancelled(), STOPPED);
        match take.recv_timeout(TICK) {
            Ok(value) => return Ok(value),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => ensure!(Instant::now() < end, "Timed out"),
            Err(_) => bail!("Worker failed"),
        }
    }
}

/// Uses the system's own lookup, so VPN, private DNS and search domains apply.
fn resolve(name: &str, port: u16, v6: Option<bool>, cancelled: &dyn Fn() -> bool) -> Result<Vec<SocketAddr>> {
    let query = (host(name)?.to_string(), port);
    let found = background(cancelled, LOOKUP, move || query.to_socket_addrs().map(Vec::from_iter))?;
    let mut found = found.with_context(|| format!("Cannot resolve {name}"))?;
    found.retain(|a| v6.is_none_or(|v6| a.is_ipv6() == v6));
    ensure!(!found.is_empty(), "{name} has no {}address", v6.map_or("", |v6| if v6 { "IPv6 " } else { "IPv4 " }));
    found.truncate(8);
    Ok(found)
}

fn connect(to: SocketAddr, limit: Duration, cancelled: &dyn Fn() -> bool) -> Result<std::io::Result<TcpStream>> {
    background(cancelled, limit + Duration::from_secs(1), move || TcpStream::connect_timeout(&to, limit))
}

fn family(found: &[(char, &str)]) -> Option<bool> {
    found.iter().rev().find(|o| o.0 == '4' || o.0 == '6').map(|o| o.0 == '6')
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.
}

/// A number that a remote party cannot predict. `RandomState` is seeded by the system.
fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

// ---- DNS ----

#[derive(Debug, PartialEq)]
struct Record {
    name: String,
    kind: u16,
    ttl: Option<u32>,
    data: String,
}

struct Answer {
    /// None when the system does not tell an empty answer from a missing name.
    status: Option<u8>,
    records: Vec<Record>,
    source: String,
}

fn kind_name(kind: u16) -> String {
    TYPES.iter().find(|t| t.1 == kind).map_or_else(|| format!("TYPE{kind}"), |t| t.0.into())
}

fn kind_number(name: &str) -> Option<u16> {
    TYPES.iter().find(|t| t.0.eq_ignore_ascii_case(name)).map(|t| t.1)
}

fn status_name(status: u8) -> String {
    let names = ["NOERROR", "FORMERR", "SERVFAIL", "NXDOMAIN", "NOTIMP", "REFUSED"];
    names.get(usize::from(status)).map_or_else(|| format!("RCODE{status}"), |n| n.to_string())
}

fn reverse(address: IpAddr) -> String {
    match address {
        IpAddr::V4(a) => {
            let [a, b, c, d] = a.octets();
            format!("{d}.{c}.{b}.{a}.in-addr.arpa")
        }
        IpAddr::V6(a) => a.octets().iter().rev().map(|b| format!("{:x}.{:x}.", b & 15, b >> 4)).collect::<String>() + "ip6.arpa",
    }
}

/// A query with recursion, and with EDNS when this program reads the UDP reply itself.
fn encode(id: u16, name: &str, kind: u16, edns: bool) -> Result<Vec<u8>> {
    let mut out = id.to_be_bytes().to_vec();
    out.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, u8::from(edns)]);
    let bare = name.strip_suffix('.').unwrap_or(name);
    for label in bare.split('.').filter(|_| !bare.is_empty()) {
        ensure!((1..=63).contains(&label.len()), "Invalid name");
        out.push(label.len() as u8);
        out.extend(label.as_bytes());
    }
    out.push(0);
    ensure!(out.len() <= 12 + 255, "Name too long");
    out.extend(kind.to_be_bytes());
    out.extend([0, 1]);
    if edns {
        out.extend([0, 0, 41, 4, 208, 0, 0, 0, 0, 0, 0]);
    }
    Ok(out)
}

/// A cursor over untrusted bytes. Every read checks the end.
struct Wire<'a> {
    all: &'a [u8],
    at: usize,
}

impl<'a> Wire<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let part = self.at.checked_add(count).and_then(|end| self.all.get(self.at..end)).context("Damaged DNS reply")?;
        self.at += count;
        Ok(part)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn short(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into()?))
    }
    fn long(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }
    fn text(&mut self) -> Result<&'a [u8]> {
        let count = self.byte()?;
        self.take(count.into())
    }
    fn name(&mut self) -> Result<String> {
        let (mut out, mut after, mut lowest, mut size) = (String::new(), None, self.at, 0);
        loop {
            let count = self.byte()?;
            match count {
                0 => break,
                1..=63 => {
                    size += usize::from(count) + 1;
                    ensure!(size <= 254, "Damaged DNS name");
                    for &b in self.take(count.into())? {
                        match b {
                            b'.' | b'\\' | b'"' | b';' | b'(' | b')' => out.extend(['\\', b as char]),
                            33..=126 => out.push(b as char),
                            _ => out += &format!("\\{b:03}"),
                        }
                    }
                    out.push('.');
                }
                192.. => {
                    let target = usize::from(count & 63) << 8 | usize::from(self.byte()?);
                    // Only jump backwards, so a loop cannot form.
                    ensure!(target < lowest, "Damaged DNS name");
                    after.get_or_insert(self.at);
                    (self.at, lowest) = (target, target);
                }
                _ => bail!("Damaged DNS name"),
            }
        }
        self.at = after.unwrap_or(self.at);
        Ok(if out.is_empty() { ".".into() } else { out })
    }
}

fn quoted(bytes: &[u8]) -> String {
    format!("\"{}\"", clean(bytes).replace('"', "\\\""))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Formats the record data at `at..end`. Names in it may point back into the whole message.
fn data(all: &[u8], at: usize, end: usize, kind: u16) -> Result<String> {
    let mut wire = Wire { all: all.get(..end).context("Damaged DNS reply")?, at };
    let text = match kind {
        1 => Ipv4Addr::from(<[u8; 4]>::try_from(wire.take(4)?)?).to_string(),
        28 => Ipv6Addr::from(<[u8; 16]>::try_from(wire.take(16)?)?).to_string(),
        2 | 5 | 12 => wire.name()?,
        15 => format!("{} {}", wire.short()?, wire.name()?),
        6 => {
            let mut out = format!("{} {}", wire.name()?, wire.name()?);
            for _ in 0..5 {
                out += &format!(" {}", wire.long()?);
            }
            out
        }
        16 => {
            let mut parts = Vec::new();
            while wire.at < end {
                parts.push(quoted(wire.text()?));
            }
            parts.join(" ")
        }
        33 => format!("{} {} {} {}", wire.short()?, wire.short()?, wire.short()?, wire.name()?),
        257 => {
            let (flags, tag) = (wire.byte()?, clean(wire.text()?));
            format!("{flags} {tag} {}", quoted(wire.take(end.saturating_sub(wire.at))?))
        }
        64 | 65 => {
            let mut out = format!("{} {}", wire.short()?, wire.name()?);
            while wire.at < end {
                let (key, size) = (wire.short()?, wire.short()?);
                out += &service(key, wire.take(size.into())?)?;
            }
            out
        }
        _ => {
            let bytes = wire.take(end.saturating_sub(at))?;
            format!("\\# {} {}", bytes.len(), hex(bytes))
        }
    };
    ensure!(wire.at == end, "Damaged DNS record");
    Ok(text)
}

fn service(key: u16, value: &[u8]) -> Result<String> {
    let list = |parts: Vec<String>| parts.join(",");
    Ok(match key {
        1 => {
            let (mut wire, mut names) = (Wire { all: value, at: 0 }, Vec::new());
            while wire.at < value.len() {
                names.push(clean(wire.text()?));
            }
            format!(" alpn=\"{}\"", list(names).replace('"', "\\\""))
        }
        2 if value.is_empty() => " no-default-alpn".into(),
        3 if value.len() == 2 => format!(" port={}", u16::from_be_bytes([value[0], value[1]])),
        4 if value.len().is_multiple_of(4) => {
            format!(" ipv4hint={}", list(value.as_chunks().0.iter().map(|a: &[u8; 4]| Ipv4Addr::from(*a).to_string()).collect()))
        }
        6 if value.len().is_multiple_of(16) => {
            let hosts = value.as_chunks().0.iter().map(|a: &[u8; 16]| Ipv6Addr::from(*a).to_string());
            format!(" ipv6hint={}", list(hosts.collect()))
        }
        _ => format!(" key{key}={}", hex(value)),
    })
}

/// Reads the status and answer section of a whole DNS message.
fn decode(all: &[u8]) -> Result<(u8, Vec<Record>)> {
    let mut wire = Wire { all, at: 2 };
    let flags = wire.short()?;
    ensure!(flags & 0x8000 != 0, "Not a DNS reply");
    let (questions, answers) = (wire.short()?, wire.short()?);
    wire.take(4)?;
    for _ in 0..questions {
        wire.name()?;
        wire.take(4)?;
    }
    let mut records = Vec::new();
    for _ in 0..answers {
        let (name, kind, _class, ttl, size) = (wire.name()?, wire.short()?, wire.short()?, wire.long()?, wire.short()?);
        let at = wire.at;
        wire.take(size.into())?;
        records.push(Record { name, kind, ttl: Some(ttl), data: data(all, at, wire.at, kind)? });
    }
    Ok(((flags & 15) as u8, records))
}

/// Asks a server the user named. The phone's own resolver is never sent here.
fn ask(server: SocketAddr, name: &str, kind: u16, cancelled: &dyn Fn() -> bool) -> Result<Answer> {
    let id = random() as u16;
    let query = encode(id, name, kind, true)?;
    let question = 12..query.len() - 11;
    let ours = |reply: &[u8]| {
        reply.get(..2) == Some(&id.to_be_bytes()[..])
            && reply.get(2).is_some_and(|b| b & 128 != 0)
            && reply.get(question.clone()).is_some_and(|q| q.eq_ignore_ascii_case(&query[question.clone()]))
    };
    let any: IpAddr = if server.is_ipv6() { Ipv6Addr::UNSPECIFIED.into() } else { Ipv4Addr::UNSPECIFIED.into() };
    let socket = UdpSocket::bind((any, 0))?;
    socket.connect(server)?;
    socket.set_read_timeout(Some(TICK))?;
    let mut buffer = vec![0; 65535];
    let source = format!("{server}, which you named");
    for _ in 0..3 {
        socket.send(&query)?;
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            ensure!(!cancelled(), STOPPED);
            let size = match socket.recv(&mut buffer) {
                Ok(size) => size,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => continue,
                Err(e) => return Err(e).with_context(|| format!("No DNS answer from {server}")),
            };
            let mut reply = buffer[..size].to_vec();
            if !ours(&reply) {
                continue;
            }
            if reply[2] & 2 != 0 {
                let mut stream = connect(server, Duration::from_secs(5), cancelled)??;
                stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                stream.write_all(&[&(query.len() as u16).to_be_bytes()[..], &query].concat())?;
                let end = Instant::now() + Duration::from_secs(5);
                let size = fill(&mut stream, 2, end, cancelled)?;
                ensure!(size.len() == 2, "{server} closed the connection");
                reply = fill(&mut stream, u16::from_be_bytes([size[0], size[1]]).into(), end, cancelled)?;
                ensure!(ours(&reply), "{server} sent an unrelated answer");
            }
            let (status, records) = decode(&reply)?;
            return Ok(Answer { status: Some(status), records, source });
        }
    }
    bail!("No answer from {server}")
}

/// Reads up to `limit` bytes, or to the end of the stream.
fn fill(stream: &mut TcpStream, limit: usize, end: Instant, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    stream.set_read_timeout(Some(TICK))?;
    let (mut out, mut buffer) = (Vec::new(), [0; 4096]);
    while out.len() < limit {
        ensure!(!cancelled(), STOPPED);
        ensure!(Instant::now() < end, "Timed out");
        let room = buffer.len().min(limit - out.len());
        match stream.read(&mut buffer[..room]) {
            Ok(0) => break,
            Ok(count) => out.extend(&buffer[..count]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(out)
}

fn lookup(server: Option<&str>, name: &str, kind: u16, cancelled: &dyn Fn() -> bool) -> Result<Answer> {
    if name != "." {
        host(name)?;
    }
    ensure!(!name.contains([':', '%']), "Use dig -x to look up an address");
    encode(0, name, kind, false)?; // Checks label lengths for every route.
    let Some(server) = server else {
        let error = match system::query(name, kind, cancelled) {
            Ok(answer) => return Ok(answer),
            Err(e) => e,
        };
        // Older Android hides its DNS servers from apps but still looks up addresses.
        if cancelled() || !(kind == 1 || kind == 28) {
            return Err(error);
        }
        let found = resolve(name, 0, Some(kind == 28), cancelled).map_err(|_| error)?;
        let records = found.iter().map(|a| Record { name: format!("{}.", name.trim_end_matches('.')), kind, ttl: None, data: a.ip().to_string() });
        return Ok(Answer { status: None, records: records.collect(), source: "the phone's address lookup, which hides TTLs".into() });
    };
    let server = resolve(server, 53, None, cancelled)?[0];
    ask(server, name, kind, cancelled)
}

fn dig(args: &[&str], cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let (mut server, mut name, mut kind, mut short, mut args) = (None, None, None, false, args.iter());
    while let Some(&arg) = args.next() {
        let known = kind_number(arg);
        if arg == "+short" {
            short = true;
        } else if let Some(address) = arg.strip_prefix('@') {
            ensure!(server.replace(address).is_none(), "Name one server");
        } else if arg == "-x" {
            let address: IpAddr = args.next().and_then(|a| a.parse().ok()).context("-x needs an IP address")?;
            ensure!(name.replace(reverse(address)).is_none(), "Name one host");
            kind = kind.or(Some(12));
        } else if arg == "-t" {
            kind = Some(args.next().and_then(|t| kind_number(t)).context("Unknown record type. Try dig --help.")?);
        } else if let Some(known) = known.filter(|_| name.is_some()) {
            kind = Some(known);
        } else {
            ensure!(!arg.starts_with(['-', '+']), "Unknown option {}. Try dig --help.", clean(arg.as_bytes()));
            ensure!(name.is_none(), "Unknown record type {}. Try dig --help.", clean(arg.as_bytes()));
            name = Some(arg.to_string());
        }
    }
    let (name, kind, start) = (name.context("Name a host")?, kind.unwrap_or(1), Instant::now());
    let answer = lookup(server, &name, kind, cancelled)?;
    let time = start.elapsed();
    if short {
        answer.records.iter().for_each(|r| emit(&r.data));
        return Ok(());
    }
    let status = answer.status.map_or_else(|| if answer.records.is_empty() { "no such name or record" } else { "NOERROR" }.into(), status_name);
    emit(&format!(";; status: {status}, ANSWER: {}", answer.records.len()));
    emit(&format!(";{}.  IN  {}", name.trim_end_matches('.'), kind_name(kind)));
    for r in &answer.records {
        let ttl = r.ttl.map_or("-".into(), |t| t.to_string());
        emit(&format!("{}  {ttl}  IN  {}  {}", r.name, kind_name(r.kind), r.data));
    }
    emit(&format!(";; Query time: {:.0} msec", ms(time)));
    emit(&format!(";; Answered by {}", answer.source));
    Ok(())
}

fn nslookup(args: &[&str], cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let (mut kind, mut plain) = (None, Vec::new());
    for arg in args {
        if let Some(name) = ["-type=", "-query=", "-q="].iter().find_map(|p| arg.strip_prefix(p)) {
            kind = Some(kind_number(name).context("Unknown record type")?);
        } else {
            ensure!(!arg.starts_with('-'), "Use {NSLOOKUP}");
            plain.push(*arg);
        }
    }
    ensure!((1..=2).contains(&plain.len()), "Use {NSLOOKUP}");
    let (name, kinds) = match (plain[0].parse::<IpAddr>(), kind) {
        (Ok(address), _) => (reverse(address), vec![12]),
        (_, Some(kind)) => (plain[0].to_string(), vec![kind]),
        _ => (plain[0].to_string(), vec![1, 28]),
    };
    let (mut lines, mut missing, mut source) = (Vec::new(), None, String::new());
    for kind in kinds {
        let answer = lookup(plain.get(1).copied(), &name, kind, cancelled)?;
        source = answer.source;
        missing = answer.status.filter(|s| *s != 0).or(missing);
        for r in answer.records {
            let line = match r.kind {
                1 | 28 => format!("Name:    {}\nAddress: {}", r.name, r.data),
                12 => format!("{}  name = {}", r.name, r.data),
                5 => format!("{}  canonical name = {}", r.name, r.data),
                _ => format!("{}  {} {}", r.name, kind_name(r.kind), r.data),
            };
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    emit(&format!("Server:  {source}"));
    lines.iter().flat_map(|l| l.lines()).for_each(&mut *emit);
    ensure!(!lines.is_empty(), "No answer for {}: {}", plain[0], missing.map_or("no such name or record".into(), status_name));
    Ok(())
}

// ---- ICMP ----

#[derive(Debug, PartialEq, Clone)]
enum Kind {
    Echo,
    Expired,
    Unreachable(String),
}

#[derive(Debug, PartialEq)]
struct Reply {
    from: Option<IpAddr>,
    seq: u16,
    ttl: Option<u32>,
    bytes: usize,
    kind: Kind,
}

fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = bytes.chunks(2).map(|p| u32::from(p[0]) << 8 | p.get(1).map_or(0, |b| u32::from(*b))).sum::<u32>();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn echo(v6: bool, id: u16, seq: u16, token: [u8; 8], size: usize) -> Vec<u8> {
    let mut out = vec![if v6 { 128 } else { 8 }, 0, 0, 0];
    out.extend(id.to_be_bytes());
    out.extend(seq.to_be_bytes());
    out.extend(token);
    out.extend((out.len()..8 + size).map(|i| i as u8));
    if !v6 {
        let sum = checksum(&out).to_be_bytes();
        out[2..4].copy_from_slice(&sum);
    }
    out
}

fn unreachable(v6: bool, kind: u8, code: u8) -> Option<Kind> {
    let why = match (v6, kind, code) {
        (false, 11, _) | (true, 3, _) => return Some(Kind::Expired),
        (false, 3, 0) | (true, 1, 0) => "Network unreachable",
        (false, 3, 1) | (true, 1, 3) => "Host unreachable",
        (false, 3, 3) | (true, 1, 4) => "Port unreachable",
        (false, 3, 4) | (true, 2, _) => "Packet too big",
        (false, 3, 9 | 10 | 13) | (true, 1, 1) => "Blocked by a filter",
        (false, 3, _) | (true, 1, _) => return Some(Kind::Unreachable(format!("Unreachable, code {code}"))),
        _ => return None,
    };
    Some(Kind::Unreachable(why.into()))
}

fn strip_ip(packet: &[u8]) -> Option<(&[u8], Option<u32>)> {
    // Apple leaves the IPv4 header in place. No ICMP message we accept starts with 4.
    if packet.first()? >> 4 != 4 {
        return Some((packet, None));
    }
    let size = usize::from(packet[0] & 15) * 4;
    Some((packet.get(size.max(20)..)?, Some((*packet.get(8)?).into())))
}

/// Reads one ICMP message. Other programs' traffic can arrive on Apple systems, so an echo must
/// carry our token and an error must quote our identifier. Linux filters by identifier itself.
fn parse(v6: bool, packet: &[u8], token: [u8; 8], id: u16, to: IpAddr) -> Option<Reply> {
    let (icmp, ttl) = if v6 { (packet, None) } else { strip_ip(packet)? };
    let head = icmp.get(..8)?;
    let seq = |h: &[u8]| Some(u16::from_be_bytes([*h.get(6)?, *h.get(7)?]));
    if head[0] == if v6 { 129 } else { 0 } {
        return (icmp.get(8..16)? == token).then_some(Reply { from: None, seq: seq(head)?, ttl, bytes: icmp.len(), kind: Kind::Echo });
    }
    let kind = unreachable(v6, head[0], head[1])?;
    let quoted = icmp.get(8..)?;
    let (target, inner): (IpAddr, _) = if v6 {
        (Ipv6Addr::from(<[u8; 16]>::try_from(quoted.get(24..40)?).ok()?).into(), quoted.get(40..)?)
    } else {
        (Ipv4Addr::from(<[u8; 4]>::try_from(quoted.get(16..20)?).ok()?).into(), strip_ip(quoted)?.0)
    };
    let request = if v6 { 128 } else { 8 };
    let ours = target == to && *inner.first()? == request && inner.get(4..6)? == id.to_be_bytes();
    ours.then_some(Reply { from: None, seq: seq(inner)?, ttl, bytes: icmp.len(), kind })
}

struct Echo {
    socket: system::Socket,
    to: SocketAddr,
    id: u16,
    token: [u8; 8],
}

impl Echo {
    fn open(to: SocketAddr) -> std::io::Result<Self> {
        Ok(Self { socket: system::Socket::open(to.is_ipv6())?, to, id: random() as u16, token: random().to_be_bytes() })
    }

    fn send(&self, seq: u16, size: usize) -> std::io::Result<()> {
        self.socket.send(&echo(self.to.is_ipv6(), self.id, seq, self.token, size), self.to)
    }

    /// Waits at most one tick, so callers can check for Ctrl-C.
    fn next(&self, until: Instant) -> std::io::Result<Option<Reply>> {
        self.socket.wait(until.saturating_duration_since(Instant::now()).min(TICK))?;
        // Junk from others must not keep us here.
        for _ in 0..64 {
            let Some(got) = self.socket.receive()? else { break };
            let reply = match got.error {
                // The system already matched this error to our socket and quotes our request.
                Some((kind, code)) => unreachable(self.to.is_ipv6(), kind, code).and_then(|kind| {
                    let seq = u16::from_be_bytes(got.data.get(6..8)?.try_into().ok()?);
                    Some(Reply { from: None, seq, ttl: None, bytes: 0, kind })
                }),
                None => parse(self.to.is_ipv6(), &got.data, self.token, self.id, self.to.ip()),
            };
            if let Some(reply) = reply {
                return Ok(Some(Reply { from: got.from, ttl: reply.ttl.or(got.ttl), ..reply }));
            }
        }
        Ok(None)
    }
}

#[derive(Default)]
struct Totals {
    sent: u64,
    times: Vec<f64>,
}

impl Totals {
    fn lines(&self, name: &str, what: &str, elapsed: Duration) -> Vec<String> {
        let got = self.times.len() as u64;
        let loss = if self.sent == 0 { 0. } else { (self.sent.saturating_sub(got)) as f64 * 100. / self.sent as f64 };
        let mut out = vec![
            format!("--- {name} {what} statistics ---"),
            format!("{} transmitted, {got} received, {loss:.0}% packet loss, time {:.0} ms", self.sent, ms(elapsed)),
        ];
        if got > 0 {
            let mean = self.times.iter().sum::<f64>() / got as f64;
            let spread = (self.times.iter().map(|t| (t - mean).powi(2)).sum::<f64>() / got as f64).sqrt();
            let (low, high) = self.times.iter().fold((f64::MAX, 0f64), |(l, h), t| (l.min(*t), h.max(*t)));
            out.push(format!("rtt min/avg/max/mdev = {low:.3}/{mean:.3}/{high:.3}/{spread:.3} ms"));
        }
        out
    }
}

fn ping(args: &[&str], cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let (found, plain) = options(args, "46n", "ciWstT")?;
    let (mut count, mut gap, mut wait, mut size, mut ttl, mut tcp) = (None, 1., 2., 56, None, None);
    for &(option, value) in &found {
        let value = Some(value);
        match option {
            'c' => count = Some(number("-c", value, 1, 1_000_000u64)?),
            'i' => gap = number("-i", value, 0.2, 3600.)?,
            'W' => wait = number("-W", value, 0.1, 60.)?,
            's' => size = number("-s", value, 8, 1472usize)?,
            't' => ttl = Some(number("-t", value, 1, 255u8)?),
            'T' => tcp = Some(number("-T", value, 1, 65535u16)?),
            _ => {}
        }
    }
    let [name] = plain[..] else { bail!("Name one host. Try ping --help.") };
    let to = resolve(name, 0, family(&found), cancelled)?[0];
    let (gap, wait) = (Duration::from_secs_f64(gap), Duration::from_secs_f64(wait));
    if let Some(port) = tcp {
        emit(&format!("TCP PING {name} ({}) port {port}. These are connection times, not ICMP.", to.ip()));
        return tcp_ping(name, SocketAddr::new(to.ip(), port), count, gap, wait, cancelled, emit);
    }
    let socket = match Echo::open(to) {
        Ok(socket) => socket,
        Err(e) if matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::Unsupported) || system::unsupported(&e) => {
            emit(&format!("This phone does not allow ICMP here ({e})."));
            emit(&format!("TCP FALLBACK to {name} ({}) port 443. These are connection times, not ICMP.", to.ip()));
            let mut to = to;
            to.set_port(443);
            return tcp_ping(name, to, count, gap, wait, cancelled, emit);
        }
        Err(e) => return Err(e).context("Cannot open an ICMP socket"),
    };
    if let Some(ttl) = ttl {
        socket.socket.set_ttl(to.is_ipv6(), ttl)?;
    }
    emit(&format!("PING {name} ({}) {size} data bytes", to.ip()));
    let (start, mut totals) = (Instant::now(), Totals::default());
    let (mut next, mut waiting) = (start, BTreeMap::<u64, Instant>::new());
    while !cancelled() {
        let now = Instant::now();
        let more = count.is_none_or(|c| totals.sent < c);
        if more && now >= next {
            let seq = totals.sent + 1;
            totals.sent = seq;
            match socket.send(seq as u16, size) {
                Ok(()) => drop(waiting.insert(seq, now)),
                Err(e) => emit(&format!("icmp_seq={seq} not sent: {e}")),
            }
            // After a suspension, continue from now instead of catching up in a burst.
            next = (next + gap).max(now + gap / 2);
        }
        while let Some(entry) = waiting.first_entry().filter(|e| now >= *e.get() + wait) {
            emit(&format!("No answer for icmp_seq={}", entry.key()));
            entry.remove();
        }
        let more = count.is_none_or(|c| totals.sent < c);
        if !more && waiting.is_empty() {
            break;
        }
        let expiry = waiting.first_key_value().map_or(now + TICK, |w| *w.1 + wait);
        let Some(reply) = socket.next(if more { expiry.min(next) } else { expiry })? else { continue };
        let now = Instant::now();
        // The sequence on the wire wraps. Take the newest match that is still waiting.
        let Some(seq) = waiting.keys().rev().copied().find(|s| *s as u16 == reply.seq) else { continue };
        let Some(sent) = waiting.remove(&seq) else { continue };
        let from = reply.from.unwrap_or(to.ip());
        match reply.kind {
            Kind::Echo => {
                let time = ms(now - sent);
                totals.times.push(time);
                let ttl = reply.ttl.map_or(String::new(), |t| format!(" ttl={t}"));
                emit(&format!("{} bytes from {from}: icmp_seq={seq}{ttl} time={time:.1} ms", reply.bytes));
            }
            Kind::Expired => emit(&format!("From {from}: icmp_seq={seq} Time to live exceeded")),
            Kind::Unreachable(why) => emit(&format!("From {from}: icmp_seq={seq} {why}")),
        }
    }
    totals.lines(name, "ping", start.elapsed()).iter().for_each(|l| emit(l));
    Ok(())
}

/// A refusal is also an answer from the host, so it counts and is labelled.
fn tcp_ping(
    name: &str,
    to: SocketAddr,
    count: Option<u64>,
    gap: Duration,
    wait: Duration,
    cancelled: &dyn Fn() -> bool,
    emit: &mut dyn FnMut(&str),
) -> Result<()> {
    let (start, mut totals) = (Instant::now(), Totals::default());
    while !cancelled() && count.is_none_or(|c| totals.sent < c) {
        let begin = Instant::now();
        // The clock runs inside the worker, so our polling does not add to the time.
        let result = background(cancelled, wait + Duration::from_secs(1), move || {
            let begin = Instant::now();
            (TcpStream::connect_timeout(&to, wait).map(drop), ms(begin.elapsed()))
        });
        if cancelled() {
            break;
        }
        totals.sent += 1;
        let seq = totals.sent;
        match result {
            Ok((Ok(()), time)) => {
                totals.times.push(time);
                emit(&format!("Connected to {to}: tcp_seq={seq} time={time:.1} ms"));
            }
            Ok((Err(e), time)) if e.kind() == ErrorKind::ConnectionRefused => {
                totals.times.push(time);
                emit(&format!("Refused by {to}: tcp_seq={seq} time={time:.1} ms"));
            }
            Ok((Err(e), _)) => emit(&format!("No connection to {to}: tcp_seq={seq} {e}")),
            Err(e) => emit(&format!("No connection to {to}: tcp_seq={seq} {e}")),
        }
        while !cancelled() && count.is_none_or(|c| totals.sent < c) && begin.elapsed() < gap {
            std::thread::sleep(TICK.min(gap.saturating_sub(begin.elapsed())));
        }
    }
    totals.lines(name, "TCP connection", start.elapsed()).iter().for_each(|l| emit(l));
    Ok(())
}

fn traceroute(args: &[&str], cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let (found, plain) = options(args, "46nI", "mqw")?;
    let (mut hops, mut probes, mut wait) = (30, 3, 2.);
    for &(option, value) in &found {
        let value = Some(value);
        match option {
            'm' => hops = number("-m", value, 1, 64u8)?,
            'q' => probes = number("-q", value, 1, 5usize)?,
            'w' => wait = number("-w", value, 0.1, 10.)?,
            _ => {}
        }
    }
    let [name] = plain[..] else { bail!("Name one host. Try traceroute --help.") };
    let to = resolve(name, 0, family(&found), cancelled)?[0];
    let socket = Echo::open(to).context("This phone does not allow ICMP here, and traceroute has no substitute")?;
    emit(&format!("traceroute to {name} ({}), {hops} hops max, ICMP echo", to.ip()));
    let mut seq = 0;
    for hop in 1..=hops {
        socket.socket.set_ttl(to.is_ipv6(), hop)?;
        let (first, mut sent, mut got) = (seq + 1, Vec::new(), BTreeMap::new());
        let wait = Duration::from_secs_f64(wait);
        // Routers limit how fast they answer, so a burst would look like loss.
        let (mut due, mut end) = (Instant::now(), Instant::now() + wait);
        while (sent.len() < probes || got.len() < sent.len()) && Instant::now() < end {
            ensure!(!cancelled(), STOPPED);
            if sent.len() < probes && Instant::now() >= due {
                seq += 1;
                sent.push(Instant::now());
                socket.send(seq, 32)?;
                (due, end) = (Instant::now() + PACE, Instant::now() + wait);
            }
            let until = if sent.len() < probes { due } else { end };
            let Some(reply) = socket.next(until)? else { continue };
            let Some(index) = reply.seq.checked_sub(first).map(usize::from).filter(|i| *i < sent.len()) else { continue };
            got.entry(index).or_insert((ms(sent[index].elapsed()), reply));
        }
        let (mut line, mut last) = (format!("{hop:2} "), None);
        for index in 0..sent.len() {
            let Some((time, reply)) = got.get(&index) else {
                line += " *";
                continue;
            };
            if last != Some(reply.from) {
                line += &format!(" {}", reply.from.map_or("unknown".into(), |a| a.to_string()));
                last = Some(reply.from);
            }
            line += &format!("  {time:.1} ms");
            if let Kind::Unreachable(why) = &reply.kind {
                line += &format!(" ({why})");
            }
        }
        emit(&line);
        if got.values().any(|(_, r)| r.kind != Kind::Expired) {
            return Ok(());
        }
    }
    emit(&format!("{name} did not answer within {hops} hops"));
    Ok(())
}

// ---- TCP ----

/// Finds the server a registry names. Its text is untrusted, so only a plain public name passes.
fn referral(text: &str, keys: &[&str]) -> Option<String> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        let value = value.trim().trim_start_matches("whois://").trim_end_matches('/').to_ascii_lowercase();
        let plain = value.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b));
        let public = value.contains('.') && value.ends_with(|c: char| c.is_ascii_alphabetic()) && !value.ends_with(".local");
        (keys.iter().any(|k| k.eq_ignore_ascii_case(key.trim())) && plain && public && host(&value).is_ok()).then_some(value)
    })
}

fn whois_ask(server: &str, query: &str, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let mut stream = None;
    for to in resolve(server, 43, None, cancelled)? {
        if let Ok(open) = connect(to, Duration::from_secs(5), cancelled)? {
            stream = Some(open);
            break;
        }
    }
    let mut stream = stream.with_context(|| format!("Cannot reach {server} on port 43"))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(format!("{query}\r\n").as_bytes())?;
    let bytes = fill(&mut stream, 256 * 1024, Instant::now() + Duration::from_secs(20), cancelled)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn whois(args: &[&str], cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let (found, plain) = options(args, "", "h")?;
    let [query] = plain[..] else { bail!("Use {WHOIS}") };
    let query = query.strip_suffix('.').unwrap_or(query);
    host(query)?;
    let mut show = |server: &str, text: &str| {
        emit(&format!("% From {server}, which received your query"));
        text.lines().for_each(|l| emit(&clean(l.replace('\t', "    ").as_bytes())));
    };
    if let Some((_, server)) = found.last() {
        show(server, &whois_ask(server, query, cancelled)?);
        return Ok(());
    }
    let root = "whois.iana.org";
    let text = whois_ask(root, query, cancelled)?;
    let Some(registry) = referral(&text, &["refer", "whois"]) else {
        show(root, &text);
        return Ok(());
    };
    // Verisign matches partial names unless told otherwise.
    let exact = if registry == "whois.verisign-grs.com" { format!("domain {query}") } else { query.to_string() };
    let text = whois_ask(&registry, &exact, cancelled)?;
    show(&registry, &text);
    if let Some(registrar) = referral(&text, &["Registrar WHOIS Server"]).filter(|r| *r != registry) {
        match whois_ask(&registrar, query, cancelled) {
            Ok(text) => show(&registrar, &text),
            Err(_) if !cancelled() => emit(&format!("% The registrar's server {registrar} did not answer")),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn nc(args: &[&str], cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let (found, plain) = options(args, "zv46n", "w")?;
    let wait = found.iter().rev().find(|o| o.0 == 'w').map_or(Ok(5.), |o| number("-w", Some(o.1), 0.1, 60.))?;
    let [name, text] = plain[..] else { bail!("Name one host and one port. Try nc --help.") };
    let (port, mut last) = (port(text)?, String::new());
    for to in resolve(name, port, family(&found), cancelled)? {
        let begin = Instant::now();
        match connect(to, Duration::from_secs_f64(wait), cancelled)? {
            Ok(_) => {
                emit(&format!("Connection to {name} ({}) port {port} [tcp] succeeded, {:.0} ms", to.ip(), ms(begin.elapsed())));
                return Ok(());
            }
            Err(e) => last = format!("{} port {port}: {e}", to.ip()),
        }
    }
    bail!("No connection. {last}")
}

fn ip(args: &[&str], _cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let (found, plain) = options(args, "46", "")?;
    let wanted = match plain[..] {
        ["a" | "addr" | "address"] | ["a" | "addr" | "address", "show"] => None,
        ["a" | "addr" | "address", "show", name] | ["a" | "addr" | "address", "show", "dev", name] => Some(name),
        _ => bail!("Use {IP}"),
    };
    let (mut current, mut shown) = (String::new(), false);
    let mut list = system::interfaces()?;
    list.sort_by(|a, b| (a.index, &a.name).cmp(&(b.index, &b.name)));
    for entry in list.iter().filter(|e| wanted.is_none_or(|w| w == e.name)) {
        if current != entry.name {
            current.clone_from(&entry.name);
            shown = true;
            emit(&format!("{}: {}: <{}>", entry.index, clean(entry.name.as_bytes()), entry.flags.join(",")));
        }
        if let Some((address, prefix)) = entry.address.filter(|a| family(&found).is_none_or(|v6| a.0.is_ipv6() == v6)) {
            emit(&format!("    {} {address}/{prefix}", if address.is_ipv6() { "inet6" } else { "inet" }));
        }
    }
    ensure!(shown, "No such interface");
    Ok(())
}

// ---- System calls ----

struct Interface {
    name: String,
    index: u32,
    flags: Vec<&'static str>,
    address: Option<(IpAddr, u32)>,
}

/// The only unsafe code. The standard library has no resolver, ICMP control data or interface list.
#[allow(unsafe_code)]
mod system {
    use super::*;
    use std::ffi::{CStr, c_int};
    #[cfg(any(target_os = "android", target_vendor = "apple"))]
    use std::ffi::{CString, c_char, c_void};
    use std::io;
    use std::mem::{size_of, size_of_val, zeroed};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::ptr;

    pub struct Socket(OwnedFd);

    pub struct Incoming {
        pub data: Vec<u8>,
        pub from: Option<IpAddr>,
        pub ttl: Option<u32>,
        /// ICMP type and code from the system's error queue.
        pub error: Option<(u8, u8)>,
    }

    pub fn unsupported(e: &io::Error) -> bool {
        matches!(e.raw_os_error(), Some(libc::EPROTONOSUPPORT | libc::EAFNOSUPPORT | libc::ESOCKTNOSUPPORT))
    }

    fn wait(fd: c_int, time: Duration) -> io::Result<bool> {
        let mut entry = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // Round up, or the last millisecond becomes a busy loop.
        let time = time.as_micros().div_ceil(1000).min(60_000) as c_int;
        // SAFETY: one initialized pollfd.
        match unsafe { libc::poll(&mut entry, 1, time) } {
            -1 => match io::Error::last_os_error() {
                e if e.kind() == ErrorKind::Interrupted => Ok(false),
                e => Err(e),
            },
            count => Ok(count > 0),
        }
    }

    /// # Safety
    /// `from` must be null or point to a complete socket address of its own family.
    unsafe fn address(from: *const libc::sockaddr) -> Option<IpAddr> {
        if from.is_null() {
            return None;
        }
        // SAFETY: promised by the caller. The reads allow any alignment.
        unsafe {
            match c_int::from((&raw const (*from).sa_family).read_unaligned()) {
                libc::AF_INET => Some(Ipv4Addr::from(from.cast::<libc::sockaddr_in>().read_unaligned().sin_addr.s_addr.to_ne_bytes()).into()),
                libc::AF_INET6 => Some(Ipv6Addr::from(from.cast::<libc::sockaddr_in6>().read_unaligned().sin6_addr.s6_addr).into()),
                _ => None,
            }
        }
    }

    impl Socket {
        pub fn open(v6: bool) -> io::Result<Self> {
            use rustix::net::{AddressFamily, SocketType, ipproto, socket};
            let (family, protocol) = if v6 { (AddressFamily::INET6, ipproto::ICMPV6) } else { (AddressFamily::INET, ipproto::ICMP) };
            let socket = Self(socket(family, SocketType::DGRAM, Some(protocol))?);
            rustix::io::fcntl_setfd(&socket.0, rustix::io::FdFlags::CLOEXEC)?;
            // Without these there is no TTL to print, which is not worth failing for.
            if v6 {
                let _ = socket.set(libc::IPPROTO_IPV6, libc::IPV6_RECVHOPLIMIT, 1);
            } else {
                let _ = socket.set(libc::IPPROTO_IP, libc::IP_RECVTTL, 1);
            }
            #[cfg(any(target_os = "android", target_os = "linux"))]
            if v6 {
                socket.set(libc::IPPROTO_IPV6, libc::IPV6_RECVERR, 1)?;
            } else {
                socket.set(libc::IPPROTO_IP, libc::IP_RECVERR, 1)?;
            }
            Ok(socket)
        }

        fn set(&self, level: c_int, name: c_int, value: c_int) -> io::Result<()> {
            // SAFETY: the option value is a live int of the given size.
            let result = unsafe { libc::setsockopt(self.0.as_raw_fd(), level, name, (&raw const value).cast(), size_of::<c_int>() as libc::socklen_t) };
            if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
        }

        pub fn set_ttl(&self, v6: bool, ttl: u8) -> io::Result<()> {
            let (level, name) = if v6 { (libc::IPPROTO_IPV6, libc::IPV6_UNICAST_HOPS) } else { (libc::IPPROTO_IP, libc::IP_TTL) };
            self.set(level, name, ttl.into())
        }

        pub fn send(&self, data: &[u8], to: SocketAddr) -> io::Result<()> {
            let mut result = Ok(0);
            // Linux reports an earlier ICMP error here once. The next call sends.
            for _ in 0..3 {
                result = rustix::net::sendto(&self.0, data, rustix::net::SendFlags::DONTWAIT, &to);
                if !matches!(result, Err(rustix::io::Errno::HOSTUNREACH | rustix::io::Errno::NETUNREACH | rustix::io::Errno::CONNREFUSED)) {
                    break;
                }
            }
            result.map(drop).map_err(Into::into)
        }

        pub fn wait(&self, time: Duration) -> io::Result<bool> {
            wait(self.0.as_raw_fd(), time)
        }

        pub fn receive(&self) -> io::Result<Option<Incoming>> {
            #[cfg(any(target_os = "android", target_os = "linux"))]
            if let Some(error) = self.read(libc::MSG_ERRQUEUE)? {
                return Ok(Some(error));
            }
            self.read(0)
        }

        fn read(&self, flags: c_int) -> io::Result<Option<Incoming>> {
            let mut data = vec![0u8; 2048];
            let mut control = [0u64; 64]; // Aligned for control headers.
            // SAFETY: zero is valid for these C structs. Every pointer and length below describes
            // a live local buffer. The CMSG walk stays inside the length the system returned.
            unsafe {
                let mut from: libc::sockaddr_storage = zeroed();
                let mut part = libc::iovec { iov_base: data.as_mut_ptr().cast(), iov_len: data.len() };
                let mut message: libc::msghdr = zeroed();
                message.msg_name = (&raw mut from).cast();
                message.msg_namelen = size_of_val(&from) as libc::socklen_t;
                message.msg_iov = &mut part;
                message.msg_iovlen = 1;
                message.msg_control = control.as_mut_ptr().cast();
                message.msg_controllen = size_of_val(&control) as _;
                let size = libc::recvmsg(self.0.as_raw_fd(), &mut message, flags | libc::MSG_DONTWAIT);
                if size < 0 {
                    let e = io::Error::last_os_error();
                    // The unreachable errors only announce what the error queue already told us.
                    return match e.raw_os_error() {
                        Some(libc::EAGAIN | libc::EINTR | libc::EHOSTUNREACH | libc::ENETUNREACH | libc::ECONNREFUSED | libc::EMSGSIZE | libc::EACCES) => {
                            Ok(None)
                        }
                        _ => Err(e),
                    };
                }
                data.truncate(size as usize);
                #[allow(unused_mut, reason = "only Linux has an error queue")]
                let mut got = Incoming { data, from: address((&raw const from).cast()), ttl: None, error: None };
                let mut header = libc::CMSG_FIRSTHDR(&message);
                while !header.is_null() {
                    let (level, kind, value) = ((*header).cmsg_level, (*header).cmsg_type, libc::CMSG_DATA(header));
                    let room = ((*header).cmsg_len as usize).saturating_sub(value as usize - header as usize);
                    #[cfg(any(target_os = "android", target_os = "linux"))]
                    if flags & libc::MSG_ERRQUEUE != 0 {
                        let errors = matches!((level, kind), (libc::IPPROTO_IP, libc::IP_RECVERR) | (libc::IPPROTO_IPV6, libc::IPV6_RECVERR));
                        let head = size_of::<libc::sock_extended_err>();
                        if errors && room >= head {
                            let error = value.cast::<libc::sock_extended_err>().read_unaligned();
                            let need = if level == libc::IPPROTO_IP { size_of::<libc::sockaddr_in>() } else { size_of::<libc::sockaddr_in6>() };
                            // 2 and 3 are ICMP and ICMPv6. Anything else came from this phone.
                            let remote = matches!(error.ee_origin, 2 | 3);
                            got.from = if remote && room >= head + need { address(value.add(head).cast()) } else { None };
                            got.error = Some(if remote { (error.ee_type, error.ee_code) } else { (255, 0) });
                        }
                        header = libc::CMSG_NXTHDR(&message, header);
                        continue;
                    }
                    #[cfg(any(target_os = "android", target_os = "linux"))]
                    let ttl4 = libc::IP_TTL;
                    #[cfg(not(any(target_os = "android", target_os = "linux")))]
                    let ttl4 = libc::IP_RECVTTL;
                    if (level, kind) == (libc::IPPROTO_IP, ttl4) || (level, kind) == (libc::IPPROTO_IPV6, libc::IPV6_HOPLIMIT) {
                        // Apple sends the IPv4 value as one byte.
                        got.ttl = if room >= 4 { u32::try_from(value.cast::<c_int>().read_unaligned()).ok() } else { (room > 0).then(|| (*value).into()) };
                    }
                    header = libc::CMSG_NXTHDR(&message, header);
                }
                Ok(Some(got))
            }
        }
    }

    pub fn interfaces() -> Result<Vec<Interface>> {
        let mut out = Vec::new();
        // SAFETY: the list stays valid until freeifaddrs, and every pointer is checked for null.
        unsafe {
            let mut list = ptr::null_mut();
            if libc::getifaddrs(&mut list) != 0 {
                return Err(io::Error::last_os_error()).context("The phone does not list its interfaces");
            }
            let mut at = list;
            while let Some(entry) = at.as_ref() {
                at = entry.ifa_next;
                let bits = entry.ifa_flags as c_int;
                let names = [
                    (libc::IFF_UP, "UP"),
                    (libc::IFF_LOOPBACK, "LOOPBACK"),
                    (libc::IFF_POINTOPOINT, "POINTOPOINT"),
                    (libc::IFF_RUNNING, "RUNNING"),
                    (libc::IFF_MULTICAST, "MULTICAST"),
                ];
                let prefix = match address(entry.ifa_addr) {
                    // The mask can lack its own family on Apple systems, so read it as the address's.
                    Some(IpAddr::V4(_)) if !entry.ifa_netmask.is_null() => {
                        entry.ifa_netmask.cast::<libc::sockaddr_in>().read_unaligned().sin_addr.s_addr.count_ones()
                    }
                    Some(IpAddr::V6(_)) if !entry.ifa_netmask.is_null() => {
                        entry.ifa_netmask.cast::<libc::sockaddr_in6>().read_unaligned().sin6_addr.s6_addr.iter().map(|b| b.count_ones()).sum()
                    }
                    Some(IpAddr::V4(_)) => 32,
                    _ => 128,
                };
                out.push(Interface {
                    name: CStr::from_ptr(entry.ifa_name).to_string_lossy().into_owned(),
                    index: libc::if_nametoindex(entry.ifa_name),
                    flags: names.iter().filter(|n| bits & n.0 != 0).map(|n| n.1).collect(),
                    address: address(entry.ifa_addr).map(|a| (a, prefix)),
                });
            }
            libc::freeifaddrs(list);
        }
        Ok(out)
    }

    /// The resolver API from Android 10 follows the VPN and private DNS. Older versions use the C library.
    #[cfg(target_os = "android")]
    pub fn query(name: &str, kind: u16, cancelled: &dyn Fn() -> bool) -> Result<Answer> {
        type Query = unsafe extern "C" fn(u64, *const c_char, c_int, c_int, u32) -> c_int;
        type Finish = unsafe extern "C" fn(c_int, *mut c_int, *mut u8, usize) -> c_int;
        type Cancel = unsafe extern "C" fn(c_int);
        // SAFETY: the signatures match android/multinetwork.h. The library stays loaded.
        let found = unsafe {
            let library = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
            let find = |name: &CStr| if library.is_null() { ptr::null_mut() } else { libc::dlsym(library, name.as_ptr()) };
            (
                std::mem::transmute::<*mut c_void, Option<Query>>(find(c"android_res_nquery")),
                std::mem::transmute::<*mut c_void, Option<Finish>>(find(c"android_res_nresult")),
                std::mem::transmute::<*mut c_void, Option<Cancel>>(find(c"android_res_cancel")),
            )
        };
        let (Some(query), Some(finish), Some(cancel)) = found else { return library(name, kind, cancelled) };
        let text = CString::new(name)?;
        // SAFETY: a terminated name. Network 0 is the app's current default, including a VPN.
        let fd = unsafe { query(0, text.as_ptr(), 1, kind.into(), 0) };
        if fd < 0 {
            return Err(io::Error::from_raw_os_error(-fd)).context("Android could not start the lookup");
        }
        let end = Instant::now() + LOOKUP;
        loop {
            let stop = if cancelled() {
                Some(anyhow::anyhow!(STOPPED))
            } else if Instant::now() >= end {
                Some(anyhow::anyhow!("The lookup timed out"))
            } else {
                match wait(fd, TICK) {
                    Ok(true) => break,
                    Ok(false) => None,
                    Err(e) => Some(e.into()),
                }
            };
            if let Some(stop) = stop {
                // SAFETY: an open query, closed once here.
                unsafe { cancel(fd) };
                return Err(stop);
            }
        }
        let (mut status, mut reply) = (0, vec![0u8; 65535]);
        // SAFETY: a live buffer with its length. This call closes the query.
        let size = unsafe { finish(fd, &mut status, reply.as_mut_ptr(), reply.len()) };
        if size < 0 {
            return Err(io::Error::from_raw_os_error(-size)).context("Android's resolver failed");
        }
        reply.truncate(size as usize);
        let source = "Android's resolver, including VPN and private DNS".to_string();
        if reply.is_empty() && status != 0 {
            return Ok(Answer { status: Some(status as u8), records: Vec::new(), source });
        }
        let (status, records) = decode(&reply)?;
        Ok(Answer { status: Some(status), records, source })
    }

    #[cfg(target_os = "linux")]
    pub fn query(name: &str, kind: u16, cancelled: &dyn Fn() -> bool) -> Result<Answer> {
        library(name, kind, cancelled)
    }

    #[cfg(any(target_os = "android", target_os = "linux"))]
    fn library(name: &str, kind: u16, cancelled: &dyn Fn() -> bool) -> Result<Answer> {
        #[link(name = "resolv")]
        #[cfg(target_os = "linux")]
        unsafe extern "C" {}
        unsafe extern "C" {
            #[cfg_attr(target_os = "android", link_name = "__res_send")]
            fn res_send(query: *const u8, size: c_int, answer: *mut u8, room: c_int) -> c_int;
        }
        let query = encode(random() as u16, name, kind, false)?;
        let reply = background(cancelled, LOOKUP, move || {
            let mut reply = vec![0u8; 65535];
            // SAFETY: both buffers are live and their lengths are given.
            let size = unsafe { res_send(query.as_ptr(), query.len() as c_int, reply.as_mut_ptr(), reply.len() as c_int) };
            reply.truncate(usize::try_from(size).unwrap_or(0));
            reply
        })?;
        ensure!(!reply.is_empty(), "The phone's resolver did not answer");
        let (status, records) = decode(&reply)?;
        Ok(Answer { status: Some(status), records, source: "the system's resolver".into() })
    }

    /// The resolver service follows VPN, split DNS and encrypted DNS. The C resolver does not.
    #[cfg(target_vendor = "apple")]
    pub fn query(name: &str, kind: u16, cancelled: &dyn Fn() -> bool) -> Result<Answer> {
        type Service = *mut c_void;
        type Callback = unsafe extern "C" fn(Service, u32, u32, i32, *const c_char, u16, u16, u16, *const c_void, u32, *mut c_void);
        unsafe extern "C" {
            fn DNSServiceQueryRecord(
                service: *mut Service,
                flags: u32,
                interface: u32,
                name: *const c_char,
                kind: u16,
                class: u16,
                callback: Callback,
                context: *mut c_void,
            ) -> i32;
            fn DNSServiceRefSockFD(service: Service) -> c_int;
            fn DNSServiceProcessResult(service: Service) -> i32;
            fn DNSServiceRefDeallocate(service: Service);
        }
        // From dns_sd.h.
        const MORE: u32 = 0x1;
        const ADD: u32 = 0x2;
        const INTERMEDIATES: u32 = 0x1000;
        const TIMEOUT: u32 = 0x10000;

        struct Found {
            kind: u16,
            error: i32,
            done: bool,
            records: Vec<(String, u16, u32, Vec<u8>)>,
        }
        struct Guard(Service);
        impl Drop for Guard {
            fn drop(&mut self) {
                // SAFETY: the service came from a successful query and is freed once.
                unsafe { DNSServiceRefDeallocate(self.0) }
            }
        }
        unsafe extern "C" fn collect(
            _: Service,
            flags: u32,
            _: u32,
            error: i32,
            name: *const c_char,
            kind: u16,
            _: u16,
            size: u16,
            bytes: *const c_void,
            ttl: u32,
            context: *mut c_void,
        ) {
            // SAFETY: the context is the Found below, used by nobody else during this call. The
            // service passes a terminated name and `size` readable bytes.
            unsafe {
                let found = &mut *context.cast::<Found>();
                if error != 0 {
                    found.error = error;
                    found.done = true;
                    return;
                }
                if flags & ADD != 0 && !name.is_null() && (!bytes.is_null() || size == 0) && found.records.len() < 512 {
                    let data = if size == 0 { &[][..] } else { std::slice::from_raw_parts(bytes.cast::<u8>(), size.into()) };
                    found.records.push((clean(CStr::from_ptr(name).to_bytes()), kind, ttl, data.to_vec()));
                }
                // An alias arrives before the record it leads to.
                found.done |= kind == found.kind && flags & MORE == 0;
            }
        }

        let text = CString::new(format!("{}.", name.trim_end_matches('.')))?;
        let found = Box::into_raw(Box::new(Found { kind, error: 0, done: false, records: Vec::new() }));
        // SAFETY: turned back into the box below, after the service is gone.
        let result = (|| unsafe {
            let mut service = ptr::null_mut();
            let error = DNSServiceQueryRecord(&mut service, INTERMEDIATES | TIMEOUT, 0, text.as_ptr(), kind, 1, collect, found.cast());
            ensure!(error == 0, "The phone's resolver refused the lookup (error {error})");
            let guard = Guard(service);
            let end = Instant::now() + LOOKUP;
            loop {
                if (*found).done {
                    break;
                }
                ensure!(!cancelled(), STOPPED);
                ensure!(Instant::now() < end, "The lookup timed out");
                if wait(DNSServiceRefSockFD(guard.0), TICK)? {
                    let error = DNSServiceProcessResult(guard.0);
                    ensure!(error == 0, "The phone's resolver failed (error {error})");
                }
            }
            Ok(())
        })();
        // SAFETY: created by Box::into_raw above. The guard has ended the callbacks.
        let found = unsafe { Box::from_raw(found) };
        result?;
        let status = match found.error {
            0 => Some(0),
            -65554 | -65538 => None, // No such record or name. The service does not say which.
            -65568 => bail!("The lookup timed out"),
            -65570 => bail!("iOS does not allow this lookup. Check Local Network in Settings."),
            error => bail!("The phone's resolver failed (error {error})"),
        };
        let records =
            found.records.into_iter().map(|(name, kind, ttl, bytes)| Ok(Record { name, kind, ttl: Some(ttl), data: data(&bytes, 0, bytes.len(), kind)? }));
        Ok(Answer { status, records: records.collect::<Result<_>>()?, source: "the iPhone's resolver, including VPN and encrypted DNS".into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(line: &str) -> (Result<()>, Vec<String>) {
        let (args, mut out) = (line.split(' ').map(String::from).collect::<Vec<_>>(), Vec::new());
        let result = run(&args, &|| false, &mut |l| out.push(l.into()));
        (result, out)
    }

    /// example.com CNAME www.example.com, then an address, both with compressed names.
    fn message() -> Vec<u8> {
        let mut m = encode(7, "example.com", 1, false).unwrap();
        (m[2], m[7]) = (0x81, 2);
        m.extend([192, 12, 0, 5, 0, 1, 0, 0, 1, 44, 0, 6, 3, b'w', b'w', b'w', 192, 12]);
        m.extend([192, 41, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1]);
        m
    }

    #[test]
    fn dns_replies_are_read_and_escaped() {
        let (status, records) = decode(&message()).unwrap();
        assert_eq!(status, 0);
        assert_eq!(records[0], Record { name: "example.com.".into(), kind: 5, ttl: Some(300), data: "www.example.com.".into() });
        assert_eq!(records[1], Record { name: "www.example.com.".into(), kind: 1, ttl: Some(60), data: "192.0.2.1".into() });
        let text = |kind, bytes: &[u8]| data(bytes, 0, bytes.len(), kind);
        assert_eq!(text(16, b"\x05\x1b[2Ja\x02\"b").unwrap(), r#""\027[2Ja" "\"b""#);
        assert_eq!(text(15, b"\0\x0a\x02mx\0").unwrap(), "10 mx.");
        assert_eq!(text(257, b"\0\x05issueca.test").unwrap(), r#"0 issue "ca.test""#);
        assert_eq!(text(65, b"\0\x01\0\0\x01\0\x03\x02h3\0\x03\0\x02\x01\xbb").unwrap(), r#"1 . alpn="h3" port=443"#);
        assert_eq!(text(99, b"\x01\xff").unwrap(), r"\# 2 01ff");
        assert!(text(1, b"\x01").is_err());
        assert!(text(1, b"\x01\x02\x03\x04\x05").is_err());
        assert!(text(5, b"\xc0\x00").is_err(), "a name that points at itself");
        assert_eq!(clean("\u{202e}a\u{9b}".as_bytes()), r"\226\128\174a\194\155");
    }

    #[test]
    fn damaged_packets_never_panic() {
        let (good, token, to) = (message(), [9; 8], IpAddr::from([192, 0, 2, 1]));
        let pings = [echo(false, 1, 2, token, 56), [vec![0x45; 20], vec![11; 60]].concat()];
        let mut seed = 1u32;
        for round in 0..200_000 {
            let mut bytes = if round % 3 == 0 { good.clone() } else { pings[round % 2].clone() };
            for _ in 0..1 + round % 6 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = (seed >> 8) as usize % bytes.len();
                bytes[at] = (seed >> 24) as u8;
            }
            bytes.truncate(seed as usize % (bytes.len() + 1));
            let _ = decode(&bytes);
            for v6 in [false, true] {
                let _ = parse(v6, &bytes, token, 1, to);
            }
            for (_, kind) in TYPES {
                let _ = data(&bytes, 0, bytes.len(), kind);
            }
        }
    }

    #[test]
    fn icmp_must_be_ours() {
        let (token, to) = ([1, 2, 3, 4, 5, 6, 7, 8], IpAddr::from([192, 0, 2, 1]));
        let request = echo(false, 77, 5, token, 56);
        assert_eq!((request.len(), checksum(&request)), (64, 0));
        assert_eq!(parse(false, &request, token, 77, to), None, "our own request");
        let mut reply = request.clone();
        reply[0] = 0;
        let header = |to: [u8; 4]| [&[0x45, 0, 0, 0, 0, 0, 0, 0, 57, 1, 0, 0, 10, 0, 0, 1][..], &to].concat();
        let expected = |ttl, kind, bytes| Some(Reply { from: None, seq: 5, ttl, bytes, kind });
        assert_eq!(parse(false, &reply, token, 0, to), expected(None, Kind::Echo, 64));
        assert_eq!(parse(false, &[header([10, 0, 0, 1]), reply.clone()].concat(), token, 0, to), expected(Some(57), Kind::Echo, 64));
        assert_eq!(parse(false, &reply, [0; 8], 77, to), None, "another program's reply");
        // A router quotes only the first eight bytes of the request.
        let error = |code: [u8; 2], to| [&code[..], &[0; 6], &header(to), &request[..8]].concat();
        assert_eq!(parse(false, &error([11, 0], [192, 0, 2, 1]), token, 77, to), expected(None, Kind::Expired, 36));
        assert_eq!(parse(false, &error([3, 1], [192, 0, 2, 1]), token, 77, to), expected(None, Kind::Unreachable("Host unreachable".into()), 36));
        assert_eq!(parse(false, &error([11, 0], [192, 0, 2, 9]), token, 77, to), None);
        assert_eq!(parse(false, &error([11, 0], [192, 0, 2, 1]), token, 78, to), None);
        let six = echo(true, 77, 5, token, 56);
        let far: Ipv6Addr = "2001:db8::1".parse().unwrap();
        let quoted = [&[3, 0, 0, 0, 0, 0, 0, 0][..], &[0; 24], &far.octets(), &six[..8]].concat();
        assert_eq!(parse(true, &quoted, token, 77, far.into()), expected(None, Kind::Expired, 56));
    }

    #[test]
    fn arguments_are_checked_before_any_network_use() {
        for line in [
            "sh -c ls",
            "ping",
            "nc h 1-100",
            "nc h 1 2",
            "nc h 0",
            "ping -c 0 h",
            "ping -i 0.01 h",
            "ping a b",
            "ping -f h",
            "dig h BOGUS",
            "dig +trace h",
            "dig a;b",
            "dig -x name",
            "whois a\r\nb",
            "whois --bad h",
            "traceroute -m 200 h",
            "ip link",
            "nslookup -type=BOGUS h",
        ] {
            let (result, out) = call(line);
            // Without arguments a command explains itself.
            assert!(if line == "ping" { result.is_ok() && !out.is_empty() } else { result.is_err() }, "{line}");
        }
        for name in ["dig", "nslookup", "ping", "traceroute", "whois", "nc", "ip"] {
            assert!(call(&format!("{name} --help")).1[0].starts_with(name));
        }
        assert_eq!(options(&["-c5", "-i", "2", "-4n", "h"], "4n", "ci").unwrap(), (vec![('c', "5"), ('i', "2"), ('4', ""), ('n', "")], vec!["h"]));
        assert_eq!(reverse([192, 0, 2, 1].into()), "1.2.0.192.in-addr.arpa");
        assert!(reverse("2001:db8::1".parse().unwrap()).starts_with("1.0.0.0."));
    }

    #[test]
    fn referrals_are_plain_public_names() {
        let find = |text: &str| referral(text, &["refer", "Registrar WHOIS Server"]);
        assert_eq!(find("% x\nrefer:        whois.example.com\n").as_deref(), Some("whois.example.com"));
        assert_eq!(find("   Registrar WHOIS Server: whois://Whois.Example.net/").as_deref(), Some("whois.example.net"));
        for bad in ["refer: 127.0.0.1", "refer: localhost", "refer: router.local", "refer: a.b:22", "refer: a b.com", "refer:", "refer: ::1"] {
            assert_eq!(find(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_named_dns_server_must_answer_this_question() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = server.local_addr().unwrap();
        let work = std::thread::spawn(move || {
            let mut buffer = [0; 512];
            let (_, from) = server.recv_from(&mut buffer).unwrap();
            let mut reply = message();
            reply[..2].copy_from_slice(&[!buffer[0], buffer[1]]);
            reply[3] = 3;
            server.send_to(&reply, from).unwrap();
            reply[..2].copy_from_slice(&buffer[..2]);
            reply[3] = 0;
            server.send_to(&reply, from).unwrap();
        });
        let answer = ask(to, "Example.com", 1, &|| false).unwrap();
        work.join().unwrap();
        assert_eq!((answer.status, answer.records.len()), (Some(0), 2));
    }

    #[test]
    fn nc_reports_open_and_closed_ports() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (result, out) = call(&format!("nc -zv -w 2 127.0.0.1 {port}"));
        assert!(result.is_ok() && out[0].contains("succeeded"), "{out:?}");
        let (_, out) = call(&format!("ping -T {port} -c 2 -i 0.2 127.0.0.1"));
        assert!(out[0].contains("not ICMP") && out[4].starts_with("2 transmitted, 2 received, 0%"), "{out:?}");
        drop(listener);
        assert!(call(&format!("nc 127.0.0.1 {port}")).0.is_err());
    }

    #[test]
    fn ping_counts_and_stops() {
        // Some build machines forbid ICMP sockets. The fallback then has its own summary.
        let (result, out) = call("ping -c 2 -i 0.2 127.0.0.1");
        result.unwrap();
        if out[0].starts_with("PING") {
            assert!(out[1].starts_with("64 bytes from 127.0.0.1: icmp_seq=1 ttl="), "{out:?}");
            assert_eq!(out.len(), 6, "{out:?}");
        }
        let (start, mut out) = (Instant::now(), Vec::new());
        run(&["ping".into(), "127.0.0.1".into()], &|| start.elapsed() > Duration::from_millis(300), &mut |l| out.push(l.to_string())).unwrap();
        assert!(start.elapsed() < Duration::from_secs(2) && out.iter().any(|l| l.contains("statistics")), "{out:?}");
        assert!(call("ip addr").1.iter().any(|l| l.contains("127.0.0.1/8")));
    }
}
