//! `curl`, `wget` and `fast` for the local console on both phones. They are small versions of the real tools, not ports.
//! They read no files, settings, cookies, proxies or saved logins. They write only new files with plain names, directly in the
//! directory the caller passes. That must be a directory for downloads, never the one that holds keys and host trust.
//!
//! `fast` downloads from Cloudflare. Netflix offers no public FAST.com API: its endpoint needs a token taken from the site's script.
use anyhow::{Context, Result, anyhow, bail, ensure};
use attohttpc::header::{
    ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, CONTENT_LENGTH, CONTENT_TYPE, HeaderName, HeaderValue, LOCATION, RANGE, REFERER, USER_AGENT,
};
use attohttpc::{Method, ProxySettings, RequestBuilder, Response, StatusCode};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::{Duration, Instant};

const SCREEN_LIMIT: u64 = 1 << 20;
const FILE_LIMIT: u64 = 100 << 20;
const CHUNK: usize = 16384;
const FAST: &str = "https://speed.cloudflare.com/__down";
const FAST_PROBE: u64 = 200_000;
const FAST_MAX: u64 = 25_000_000;

const CURL_HELP: &str = "\
Usage: curl [options] URL
  -o FILE           Save as a new file (- for screen)
  -O                Save under the name in the URL
  -L                Follow redirects
  --max-redirs N    Up to N redirects (default 10)
  -I                Headers only (HEAD)
  -i                Show headers and body
  -f                Fail on HTTP 400 and above
  -s, -S            Hide the saved message
  -X METHOD         Request method
  -H 'Name: value'  Add a header
  -d DATA           POST form data (also --data-raw)
  --json DATA       POST JSON
  -A TEXT           User agent
  -e URL            Referer
  -r RANGE          Byte range, such as 0-99
  -m SECONDS        Total time limit (default 300)
  --connect-timeout SECONDS  (default 15)
  -w FORMAT         %{http_code} %{size_download}
                    %{time_total} %{url_effective}
                    %{content_type}
  --compressed      Accepted; asks for plain data
Limits: 1 MiB on screen, 100 MiB in a file.
No file uploads, -k, -u or cookie jar.
";

const WGET_HELP: &str = "\
Usage: wget [options] URL
  -O FILE           Save as a new file (- for screen)
  -q                Quiet
  -nv               Only the saved message
  -nc               Skip if the file is there
  -S                Show response headers
  --spider          Check the URL, save nothing
  --header='Name: value'
  --post-data=DATA  POST form data
  --method=METHOD   Request method
  --body-data=DATA  Body for --method
  -U TEXT           User agent
  --referer=URL     Referer
  -T SECONDS        Connect and read limit
  --max-redirect=N  (default 20)
An existing name gets .1, .2 and so on.
Limits: 1 MiB on screen, 100 MiB in a file, 1 hour.
";

const FAST_HELP: &str = "\
Usage: fast [--json]
A quick download test against Cloudflare, not Netflix.
FAST.com has no public API, so results can differ.
Uses up to 25.2 MB plus overhead. One connection, so
it can understate fast links. speedtest also measures
upload and latency.
";

/// Runs one command. `args[0]` is `curl`, `wget` or `fast`. `emit` receives pieces of text with their own newlines, and a piece
/// can end mid-line. Everything emitted or returned as an error is safe to print. `cancelled` is polled about 20 times a second.
pub fn run(args: &[String], cwd: &Path, cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let (command, rest) = args.split_first().context("No command")?;
    let result = match command.as_str() {
        "curl" => curl(rest, cwd, cancelled, emit),
        "wget" => wget(rest, cwd, cancelled, emit),
        "fast" => fast(rest, FAST, cancelled, emit),
        _ => Err(anyhow!("Unknown command {command}")),
    };
    // A server or URL can put escape sequences in an error too.
    result.map_err(|e| anyhow!("{}", clean(&format!("{command}: {e:#}"))))
}

/// Removes everything that could move the cursor, drive the terminal or reorder text. Drops CR, so CRLF becomes LF.
fn clean(text: &str) -> String {
    let unsafe_char = |c: char| {
        (c.is_control() && c != '\n' && c != '\t') || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    text.chars().filter(|c| *c != '\r').map(|c| if unsafe_char(c) { '\u{fffd}' } else { c }).collect()
}

/// Turns network chunks into text. A character split between two chunks stays whole.
#[derive(Default)]
struct Text(Vec<u8>);

impl Text {
    fn push(&mut self, data: &[u8]) -> String {
        self.0.extend_from_slice(data);
        let mut text = String::new();
        loop {
            match std::str::from_utf8(&self.0) {
                Ok(valid) => {
                    text.push_str(valid);
                    self.0.clear();
                    break;
                }
                Err(e) => {
                    let end = e.valid_up_to();
                    text.push_str(&String::from_utf8_lossy(&self.0[..end]));
                    let Some(bad) = e.error_len() else {
                        self.0.drain(..end);
                        break;
                    };
                    text.push('\u{fffd}');
                    self.0.drain(..end + bad);
                }
            }
        }
        clean(&text)
    }
}

/// Short name or NUL, long name, whether it takes a value.
type Flag = (char, &'static str, bool);

/// Splits arguments into long names and values. The name of a positional argument is empty.
fn parse(args: &[String], flags: &[Flag]) -> Result<Vec<(&'static str, String)>> {
    let mut found = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            found.extend(args.by_ref().map(|a| ("", a.clone())));
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = long.split_once('=').map_or((long, None), |(n, v)| (n, Some(v.to_owned())));
            let (_, name, takes) = flags.iter().find(|f| f.1 == name).with_context(|| format!("Unsupported option --{name}. Try --help."))?;
            ensure!(*takes || value.is_none(), "--{name} takes no value");
            let value = if *takes { value.or_else(|| args.next().cloned()).with_context(|| format!("--{name} needs a value"))? } else { String::new() };
            found.push((*name, value));
        } else if let Some(mut short) = arg.strip_prefix('-').filter(|s| !s.is_empty()) {
            while let Some(c) = short.chars().next() {
                short = &short[c.len_utf8()..];
                let (_, name, takes) = flags.iter().find(|f| f.0 == c && c != '\0').with_context(|| format!("Unsupported option -{c}. Try --help."))?;
                let mut value = String::new();
                if *takes {
                    value = if short.is_empty() { args.next().cloned().with_context(|| format!("-{c} needs a value"))? } else { short.to_owned() };
                    short = "";
                }
                found.push((*name, value));
            }
        } else {
            found.push(("", arg.clone()));
        }
    }
    Ok(found)
}

fn seconds(text: &str) -> Result<Duration> {
    let value: f64 = text.parse().ok().filter(|s| (0.1..=3600.).contains(s)).context("Use a time from 0.1 to 3600 seconds")?;
    Ok(Duration::from_secs_f64(value))
}

fn redirects(text: &str) -> Result<u32> {
    text.parse().ok().filter(|n| *n <= 50).context("Use 0 to 50 redirects")
}

fn method(text: &str) -> Result<Method> {
    ensure!(!text.is_empty() && text.len() <= 20 && text.bytes().all(|b| b.is_ascii_uppercase()), "Use a method such as GET, POST, PUT or DELETE");
    Ok(Method::from_bytes(text.as_bytes())?)
}

fn header(text: &str) -> Result<(HeaderName, HeaderValue)> {
    let (name, value) = text.split_once(':').context("Write a header as 'Name: value'")?;
    let name = HeaderName::from_bytes(name.trim().as_bytes()).ok().context("Invalid header name")?;
    let managed = ["host", "connection", "content-length", "transfer-encoding", "expect", "te", "upgrade"];
    ensure!(!managed.contains(&name.as_str()), "The {name} header is set automatically");
    Ok((name, HeaderValue::from_str(value.trim()).ok().context("Invalid header value")?))
}

fn value(text: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(text).ok().context("Invalid header value")
}

/// Accepts only a visible name that stays in the working directory.
fn simple_name(name: &str) -> Result<&str> {
    let simple = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['.', '-', ' '])
        && !name.contains(['/', '\\', ':', '\n', '\t', '\r'])
        && clean(name) == name;
    ensure!(simple, "Use a simple file name without folders or a leading dot");
    Ok(name)
}

#[derive(Clone)]
struct Request {
    url: String,
    method: Method,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: Option<Vec<u8>>,
    redirects: Option<u32>,
    connect: Duration,
    read: Duration,
    total: Duration,
}

impl Request {
    fn new(url: &str) -> Result<Self> {
        let url = if url.contains("://") { url.to_owned() } else { format!("http://{url}") };
        let request = Self {
            url,
            method: Method::GET,
            headers: vec![(USER_AGENT, HeaderValue::from_static("yon")), (ACCEPT_ENCODING, HeaderValue::from_static("identity"))],
            body: None,
            redirects: None,
            connect: Duration::from_secs(15),
            read: Duration::from_secs(30),
            total: Duration::from_secs(300),
        };
        request.builder()?;
        Ok(request)
    }

    fn set(&mut self, name: HeaderName, value: HeaderValue) {
        self.headers.retain(|h| h.0 != name);
        self.headers.push((name, value));
    }

    fn builder(&self) -> Result<RequestBuilder> {
        let mut builder = RequestBuilder::try_new(self.method.clone(), &self.url).context("Invalid URL")?;
        let inspect = builder.inspect();
        let url = inspect.url();
        ensure!(matches!(url.scheme(), "http" | "https") && url.host_str().is_some(), "Only http and https URLs are supported");
        ensure!(url.username().is_empty() && url.password().is_none(), "Logins in URLs are not supported");
        Ok(builder)
    }

    fn file_name(&self) -> Result<String> {
        let mut builder = self.builder()?;
        Ok(builder.inspect().url().path_segments().and_then(|mut s| s.next_back()).unwrap_or_default().to_owned())
    }

    fn send(&self, deadline: Instant) -> Result<Response> {
        let left = deadline.checked_duration_since(Instant::now()).context("Timed out")?;
        let mut builder = self
            .builder()?
            .follow_redirects(false)
            .proxy_settings(ProxySettings::builder().build())
            .connect_timeout(self.connect.min(left))
            .read_timeout(self.read)
            .timeout(left);
        for (name, value) in &self.headers {
            builder = builder.try_header_append(name, value)?;
        }
        Ok(match &self.body {
            Some(body) => builder.bytes(body).send()?,
            None => builder.send()?,
        })
    }

    /// Prepares the next hop, or returns false when this response is the last one.
    fn redirect(&mut self, response: &Response) -> Result<bool> {
        let status = response.status().as_u16();
        let Some(location) = response.headers().get(LOCATION).filter(|_| matches!(status, 301 | 302 | 303 | 307 | 308)) else { return Ok(false) };
        let (old, location) = (response.url(), String::from_utf8_lossy(location.as_bytes()));
        let new = old.join(&location).ok().context("Invalid redirect")?;
        ensure!(old.scheme() != "https" || new.scheme() == "https", "Refused a redirect from https to {}", new.scheme());
        if (matches!(status, 301 | 302) && self.method == Method::POST) || (status == 303 && self.method != Method::HEAD) {
            self.method = Method::GET;
            self.body = None;
            self.headers.retain(|h| h.0 != CONTENT_TYPE);
        }
        // Any other header can hold a login, so it stays with the host it was meant for.
        if old.origin() != new.origin() {
            self.headers.retain(|h| [ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, CONTENT_TYPE, RANGE, USER_AGENT].contains(&h.0));
        }
        self.url = new.to_string();
        self.builder()?;
        Ok(true)
    }
}

struct Head {
    status: StatusCode,
    text: String,
    length: Option<u64>,
    kind: String,
    url: String,
    last: bool,
}

enum Event {
    Head(Head),
    Data(Vec<u8>),
    End,
}

/// Runs on its own thread, so a slow lookup or read never delays Ctrl-C. It stops when the receiver is gone or at a time limit.
fn exchange(mut request: Request, deadline: Instant, events: &SyncSender<Result<Event>>) -> Result<()> {
    let mut hops = 0;
    loop {
        let mut response = request.send(deadline)?;
        let sent = request.method.clone();
        let more = request.redirects.is_some() && request.redirect(&response)?;
        let status = response.status();
        let mut text = format!("HTTP {status}\n");
        for (name, value) in response.headers() {
            text += &format!("{name}: {}\n", String::from_utf8_lossy(value.as_bytes()));
        }
        let find = |name| response.headers().get(name).map(|v: &HeaderValue| String::from_utf8_lossy(v.as_bytes()).into_owned());
        let empty = sent == Method::HEAD || matches!(status.as_u16(), 204 | 304);
        let length = find(CONTENT_LENGTH).and_then(|v| v.parse().ok()).filter(|_| !empty);
        let head = Head { status, text: clean(&text), length, kind: find(CONTENT_TYPE).unwrap_or_default(), url: response.url().to_string(), last: !more };
        if events.send(Ok(Event::Head(head))).is_err() {
            return Ok(());
        }
        if more {
            hops += 1;
            ensure!(Some(hops) <= request.redirects, "Too many redirects");
            continue;
        }
        let mut total = 0;
        loop {
            let mut data = vec![0; CHUNK];
            let count = if empty { 0 } else { response.read(&mut data)? };
            if count == 0 {
                break;
            }
            total += count as u64;
            data.truncate(count);
            if events.send(Ok(Event::Data(data))).is_err() {
                return Ok(());
            }
        }
        ensure!(length.is_none_or(|l| l == total), "The connection closed early");
        let _ = events.send(Ok(Event::End));
        return Ok(());
    }
}

struct Transfer<'a> {
    events: Receiver<Result<Event>>,
    deadline: Instant,
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> Transfer<'a> {
    fn start(request: &Request, cancelled: &'a dyn Fn() -> bool) -> Result<Self> {
        let (sender, events) = sync_channel(4);
        let (request, deadline) = (request.clone(), Instant::now() + request.total);
        std::thread::Builder::new().name("http".into()).spawn(move || {
            if let Err(e) = exchange(request, deadline, &sender) {
                let _ = sender.send(Err(e));
            }
        })?;
        Ok(Self { events, deadline, cancelled })
    }

    fn next(&self) -> Result<Event> {
        loop {
            ensure!(!(self.cancelled)(), "Stopped");
            ensure!(Instant::now() < self.deadline, "Timed out");
            match self.events.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => return event,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("The transfer ended unexpectedly"),
            }
        }
    }
}

enum Output {
    Screen,
    Discard,
    /// An exact new name.
    File(String),
    /// A new name, with a number added when it is taken.
    Numbered(String),
}

impl Output {
    fn named(name: &str) -> Result<Self> {
        Ok(match name {
            "-" => Self::Screen,
            "/dev/null" => Self::Discard,
            _ => Self::File(simple_name(name)?.to_owned()),
        })
    }
}

/// A new file that disappears again unless the transfer completes.
struct Download {
    file: File,
    path: PathBuf,
    name: String,
    complete: bool,
}

impl Download {
    /// Never follows a link or replaces a file: `create_new` fails when anything has the name.
    fn create(cwd: &Path, name: &str, numbered: bool) -> Result<Self> {
        for n in 0..if numbered { 100 } else { 1 } {
            let name = if n == 0 { name.to_owned() } else { format!("{name}.{n}") };
            let path = cwd.join(&name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok(Self { file, path, name, complete: false }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e).with_context(|| format!("Cannot create {name}")),
            }
        }
        bail!("{name} already exists")
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        if !self.complete {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

struct Options {
    output: Output,
    headers: bool,
    body: bool,
    fail: bool,
    saved: bool,
    format: String,
}

fn transfer(request: &Request, options: &Options, cwd: &Path, cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    if let Output::File(name) = &options.output {
        ensure!(cwd.join(name).symlink_metadata().is_err(), "{name} already exists");
    }
    let start = Instant::now();
    let events = Transfer::start(request, cancelled)?;
    let head = loop {
        let Event::Head(head) = events.next()? else { bail!("Unexpected data") };
        if options.headers {
            emit(&format!("{}\n", head.text));
        }
        if head.last {
            break head;
        }
    };
    ensure!(!options.fail || head.status.as_u16() < 400, "HTTP {}", head.status);
    let limit = if matches!(options.output, Output::Screen) { SCREEN_LIMIT } else { FILE_LIMIT };
    let mut download = None;
    if options.body {
        ensure!(limit == SCREEN_LIMIT || head.length.is_none_or(|l| l <= limit), "The file is over the {} MiB limit", limit >> 20);
        download = match &options.output {
            Output::File(name) => Some(Download::create(cwd, name, false)?),
            Output::Numbered(name) => Some(Download::create(cwd, name, true)?),
            _ => None,
        };
    }
    let (mut text, mut total) = (Text::default(), 0);
    loop {
        let event = if options.body { events.next()? } else { Event::End };
        let Event::Data(mut data) = event else { break };
        let over = total + data.len() as u64 > limit;
        if over {
            data.truncate((limit - total) as usize);
        }
        total += data.len() as u64;
        if let Some(download) = &mut download {
            download.file.write_all(&data).with_context(|| format!("Cannot write {}", download.name))?;
        } else if matches!(options.output, Output::Screen) {
            ensure!(!data.contains(&0), "This is binary data. Save it to a file instead.");
            emit(&text.push(&data));
        }
        ensure!(!over, "Stopped at the {} MiB limit", limit >> 20);
    }
    if !text.0.is_empty() {
        emit("\u{fffd}");
    }
    if let Some(download) = &mut download {
        download.complete = true;
        if options.saved {
            emit(&format!("Saved {} ({total} bytes)\n", download.name));
        }
    }
    if !options.format.is_empty() {
        let values = [
            ("\\n", "\n".to_owned()),
            ("\\t", "\t".to_owned()),
            ("%{http_code}", head.status.as_u16().to_string()),
            ("%{response_code}", head.status.as_u16().to_string()),
            ("%{size_download}", total.to_string()),
            ("%{time_total}", format!("{:.6}", start.elapsed().as_secs_f64())),
            ("%{content_type}", head.kind),
            ("%{url_effective}", head.url),
        ];
        emit(&clean(&values.iter().fold(options.format.clone(), |text, (name, value)| text.replace(name, value))));
    }
    Ok(())
}

fn one_url(options: &[(&'static str, String)]) -> Result<Request> {
    let mut urls = options.iter().filter(|o| matches!(o.0, "" | "url"));
    let url = urls.next().context("No URL. Try --help.")?;
    ensure!(urls.next().is_none(), "Use one URL at a time");
    Request::new(&url.1)
}

fn curl(args: &[String], cwd: &Path, cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    const FLAGS: &[Flag] = &[
        ('h', "help", false),
        ('o', "output", true),
        ('O', "remote-name", false),
        ('L', "location", false),
        ('\0', "max-redirs", true),
        ('I', "head", false),
        ('i', "include", false),
        ('f', "fail", false),
        ('s', "silent", false),
        ('S', "show-error", false),
        ('X', "request", true),
        ('H', "header", true),
        ('d', "data", true),
        ('\0', "data-raw", true),
        ('\0', "json", true),
        ('A', "user-agent", true),
        ('e', "referer", true),
        ('r', "range", true),
        ('m', "max-time", true),
        ('\0', "connect-timeout", true),
        ('w', "write-out", true),
        ('\0', "compressed", false),
        ('\0', "url", true),
    ];
    let found = parse(args, FLAGS)?;
    if found.iter().any(|o| o.0 == "help") {
        emit(CURL_HELP);
        return Ok(());
    }
    let mut request = one_url(&found)?;
    let mut options = Options { output: Output::Screen, headers: false, body: true, fail: false, saved: true, format: String::new() };
    let (mut follow, mut hops, mut explicit, mut data, mut kind) = (false, 10, None, None::<String>, "application/x-www-form-urlencoded");
    let mut headers = Vec::new();
    for (name, text) in &found {
        match *name {
            "output" => options.output = Output::named(text)?,
            "remote-name" => {
                let name = request.file_name()?;
                options.output = Output::File(simple_name(&name).context("The URL has no usable file name. Use -o FILE")?.to_owned());
            }
            "location" => follow = true,
            "max-redirs" => hops = redirects(text)?,
            "head" => (options.headers, options.body) = (true, false),
            "include" => options.headers = true,
            "fail" => options.fail = true,
            "silent" => options.saved = false,
            "request" => explicit = Some(method(text)?),
            "header" => headers.push(header(text)?),
            "data" | "data-raw" | "json" => {
                ensure!(
                    *name == "data-raw" || !text.starts_with('@'),
                    "Reading data from a file is not supported. Use --data-raw for text that starts with @."
                );
                let separator = if *name == "json" { "" } else { "&" };
                data = Some(data.map_or_else(|| text.clone(), |d| d + separator + text));
                if *name == "json" {
                    kind = "application/json";
                }
            }
            "user-agent" => request.set(USER_AGENT, value(text)?),
            "referer" => request.set(REFERER, value(text)?),
            "range" => request.set(RANGE, value(&format!("bytes={text}"))?),
            "max-time" => request.total = seconds(text)?,
            "connect-timeout" => request.connect = seconds(text)?,
            "write-out" => options.format.clone_from(text),
            _ => {}
        }
    }
    ensure!(options.body || data.is_none(), "Use -I or -d, not both");
    request.method = explicit.unwrap_or(match (options.body, &data) {
        (false, _) => Method::HEAD,
        (_, Some(_)) => Method::POST,
        _ => Method::GET,
    });
    if data.is_some() {
        request.set(CONTENT_TYPE, HeaderValue::from_static(kind));
        if kind == "application/json" {
            request.set(ACCEPT, HeaderValue::from_static(kind));
        }
    }
    add_headers(&mut request, headers);
    request.body = data.map(String::into_bytes);
    request.redirects = follow.then_some(hops);
    transfer(&request, &options, cwd, cancelled, emit)
}

/// The user's headers replace the built-in ones. The same name given twice is sent twice.
fn add_headers(request: &mut Request, headers: Vec<(HeaderName, HeaderValue)>) {
    request.headers.retain(|h| !headers.iter().any(|new| new.0 == h.0));
    request.headers.extend(headers);
}

fn wget(args: &[String], cwd: &Path, cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    const FLAGS: &[Flag] = &[
        ('h', "help", false),
        ('O', "output-document", true),
        ('q', "quiet", false),
        ('\0', "no-verbose", false),
        ('\0', "no-clobber", false),
        ('S', "server-response", false),
        ('\0', "spider", false),
        ('\0', "header", true),
        ('\0', "post-data", true),
        ('\0', "method", true),
        ('\0', "body-data", true),
        ('U', "user-agent", true),
        ('\0', "referer", true),
        ('T', "timeout", true),
        ('\0', "max-redirect", true),
    ];
    // wget has two-letter short options.
    let args: Vec<_> = args
        .iter()
        .map(|a| match a.as_str() {
            "-nv" => "--no-verbose".into(),
            "-nc" => "--no-clobber".into(),
            _ => a.clone(),
        })
        .collect();
    let found = parse(&args, FLAGS)?;
    let has = |name| found.iter().any(|o| o.0 == name);
    if has("help") {
        emit(WGET_HELP);
        return Ok(());
    }
    let mut request = one_url(&found)?;
    let (quiet, spider) = (has("quiet"), has("spider"));
    let mut options = Options { output: Output::Discard, headers: has("server-response"), body: !spider, fail: true, saved: !quiet, format: String::new() };
    let (mut explicit, mut headers, mut named, mut hops) = (None, Vec::new(), false, 20);
    request.total = Duration::from_secs(3600);
    for (name, text) in &found {
        match *name {
            "output-document" => (options.output, named) = (Output::named(text)?, true),
            "header" => headers.push(header(text)?),
            "post-data" | "body-data" => {
                ensure!(request.body.is_none(), "Use one --post-data or --body-data");
                request.body = Some(text.clone().into_bytes());
                request.set(CONTENT_TYPE, HeaderValue::from_static("application/x-www-form-urlencoded"));
            }
            "method" => explicit = Some(method(text)?),
            "user-agent" => request.set(USER_AGENT, value(text)?),
            "referer" => request.set(REFERER, value(text)?),
            "timeout" => (request.connect, request.read) = (seconds(text)?, seconds(text)?),
            "max-redirect" => hops = redirects(text)?,
            _ => {}
        }
    }
    ensure!(!has("body-data") || explicit.is_some(), "--body-data needs --method");
    request.method = explicit.unwrap_or(match (spider, &request.body) {
        (_, Some(_)) => Method::POST,
        (true, _) => Method::HEAD,
        _ => Method::GET,
    });
    add_headers(&mut request, headers);
    request.redirects = Some(hops);
    if !named && !spider {
        let name = request.file_name()?;
        let name = if name.is_empty() { "index.html".into() } else { name };
        options.output = Output::Numbered(simple_name(&name).context("The URL has no usable file name. Use -O FILE")?.to_owned());
    }
    if let (true, Output::File(name) | Output::Numbered(name)) = (has("no-clobber"), &options.output)
        && cwd.join(name).symlink_metadata().is_ok()
    {
        if !quiet {
            emit(&format!("{name} is already there. Nothing downloaded.\n"));
        }
        return Ok(());
    }
    let chatty = !quiet && !has("no-verbose") && !matches!(options.output, Output::Screen);
    if chatty {
        emit(&clean(&format!("{} {}\n", request.method, request.url)));
    }
    transfer(&request, &options, cwd, cancelled, emit)?;
    if chatty && spider {
        emit("The URL is there.\n");
    }
    Ok(())
}

/// Downloads `bytes` and returns the speed in Mbps. The clock starts at the response headers, after TLS.
fn measure(endpoint: &str, bytes: u64, cancelled: &dyn Fn() -> bool) -> Result<f64> {
    let mut request = Request::new(&format!("{endpoint}?bytes={bytes}"))?;
    request.total = Duration::from_secs(30);
    let events = Transfer::start(&request, cancelled)?;
    let Event::Head(head) = events.next()? else { bail!("Unexpected data") };
    ensure!(head.status.is_success(), "The test server answered HTTP {}", head.status);
    let (start, mut total) = (Instant::now(), 0);
    while let Event::Data(data) = events.next()? {
        total += data.len() as u64;
        ensure!(total <= bytes, "The test server sent too much data");
    }
    ensure!(total == bytes, "The test server sent {total} of {bytes} bytes");
    Ok(bytes as f64 * 8e-6 / start.elapsed().as_secs_f64().max(1e-6))
}

fn fast(args: &[String], endpoint: &str, cancelled: &dyn Fn() -> bool, emit: &mut dyn FnMut(&str)) -> Result<()> {
    let found = parse(args, &[('h', "help", false), ('\0', "json", false)])?;
    ensure!(found.iter().all(|o| !o.0.is_empty()), "Usage: fast [--json]");
    if found.iter().any(|o| o.0 == "help") {
        emit(FAST_HELP);
        return Ok(());
    }
    let json = !found.is_empty();
    if !json {
        emit("Cloudflare download test (not FAST.com) · up to 25.2 MB\n");
    }
    let probe = measure(endpoint, FAST_PROBE, cancelled).context("Probe failed")?;
    // About five seconds at the speed of the probe.
    let bytes = ((probe * 625_000.) as u64).clamp(FAST_PROBE, FAST_MAX);
    if !json {
        emit(&format!("Downloading {:.1} MB\n", bytes as f64 / 1e6));
    }
    let mbps = measure(endpoint, bytes, cancelled).context("Download failed")?;
    if json {
        let (speed, used) = ((mbps * 100.).round() / 100., bytes + FAST_PROBE);
        let result = serde_json::json!({ "server": "Cloudflare", "downloadSpeed": speed, "downloadUnit": "Mbps", "downloadedBytes": used });
        emit(&format!("{result}\n"));
    } else {
        emit(&format!("Download {mbps:.2} Mbps\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread::JoinHandle;

    /// Answers one connection per reply on loopback and returns the requests it saw. ADDRESS in a reply becomes its own address.
    fn serve(replies: Vec<Vec<u8>>) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let answer = |reply: Vec<u8>| {
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                let (mut request, mut length) = (String::new(), 0);
                while !request.ends_with("\r\n\r\n") {
                    let start = request.len();
                    assert!(stream.read_line(&mut request).unwrap() > 0);
                    if let Some(n) = request[start..].to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                let _ = stream.get_mut().write_all(&reply);
                request + &String::from_utf8(body).unwrap()
            };
            replies.into_iter().map(answer).collect()
        });
        (address, server)
    }

    fn ok(body: &[u8]) -> Vec<u8> {
        [format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes(), body].concat()
    }

    fn redirect(status: u16, location: &str) -> Vec<u8> {
        format!("HTTP/1.1 {status} Moved\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n").into_bytes()
    }

    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!("yon-http-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn files(&self) -> usize {
            std::fs::read_dir(&self.0).unwrap().count()
        }
        fn run(&self, args: &[&str]) -> (Result<()>, String) {
            let (args, mut out) = (args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), String::new());
            (run(&args, &self.0, &|| false, &mut |s| out += s), out)
        }
        fn fails(&self, args: &[&str]) -> String {
            self.run(args).0.expect_err(&args.join(" ")).to_string()
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn text_is_safe_and_survives_chunk_borders() {
        assert_eq!(clean("a\u{1b}[2J\r\nb\u{9b}\u{202e}\tc"), "a\u{fffd}[2J\nb\u{fffd}\u{fffd}\tc");
        let mut text = Text::default();
        assert_eq!(text.push(b"h\xc3") + &text.push(b"\xa9\xff!"), "hé\u{fffd}!");
        let f = Folder::new();
        let (address, server) = serve(vec![b"HTTP/1.1 200 OK\r\nX-Evil: \xc2\x9b0m\xe2\x80\xae\r\n\r\n\x1b[31mred".to_vec()]);
        let (result, out) = f.run(&["curl", "-i", &address]);
        result.unwrap();
        assert!(out.contains("x-evil") && out.ends_with("\u{fffd}[31mred") && !out.contains(['\u{1b}', '\u{9b}', '\u{202e}']), "{out:?}");
        server.join().unwrap();
        assert!(!f.fails(&["curl", "--\u{1b}[2J"]).contains('\u{1b}'));
    }

    #[test]
    fn curl_sends_data_headers_and_reports_codes() {
        let f = Folder::new();
        let missing = b"HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\ngone".to_vec();
        let (address, server) = serve(vec![ok(b"yes"), ok(b"{}"), ok(b""), missing.clone(), missing]);
        let (result, out) = f.run(&["curl", "-sSd", "a=1", "-d", "b=2", "-HX-Test: 1", "-w", "\\n%{http_code} %{size_download}", &address]);
        result.unwrap();
        assert_eq!(out, "yes\n200 3");
        f.run(&["curl", "--json", "{\"a\":1}", "-X", "PUT", &address]).0.unwrap();
        assert!(f.run(&["curl", "-I", &address]).1.starts_with("HTTP 200 OK\n"));
        assert_eq!(f.run(&["curl", &address]).1, "gone");
        assert!(f.fails(&["curl", "-f", &address]).contains("404"));
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("POST / ") && seen[0].contains("x-test: 1\r\n") && seen[0].ends_with("\r\n\r\na=1&b=2"), "{}", seen[0]);
        assert!(seen[1].starts_with("PUT / ") && seen[1].contains("content-type: application/json\r\n"), "{}", seen[1]);
        assert!(seen[2].starts_with("HEAD / "));
    }

    #[test]
    fn redirects_keep_private_headers_on_their_host() {
        let f = Folder::new();
        let (other, second) = serve(vec![ok(b"done")]);
        let (address, first) = serve(vec![redirect(302, "/next"), redirect(307, &format!("http://{other}/end"))]);
        let (result, out) = f.run(&["curl", "-L", "-d", "x", "-H", "Authorization: secret", "-H", "X-Key: secret", &address]);
        result.unwrap();
        assert_eq!(out, "done");
        let (first, second) = (first.join().unwrap(), second.join().unwrap());
        assert!(first[1].starts_with("GET /next ") && first[1].contains("secret") && !first[1].contains("content-type"));
        assert!(second[0].starts_with("GET /end ") && !second[0].contains("secret"));
        let (address, server) = serve(vec![redirect(302, "/"), redirect(302, "/"), redirect(302, "file:///etc/passwd")]);
        assert!(f.fails(&["curl", "-L", "--max-redirs", "1", &address]).contains("Too many"));
        assert!(f.fails(&["curl", "-L", &address]).contains("Only http"));
        server.join().unwrap();
    }

    #[test]
    fn files_are_new_simple_and_complete() {
        let f = Folder::new();
        let (address, server) = serve(vec![ok(b"one"), ok(b"two"), ok(b"\0three"), ok(b"\0"), b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\ncut".to_vec()]);
        let url = format!("{address}/dir/a.txt?q=1");
        assert!(f.run(&["wget", &url]).1.ends_with("Saved a.txt (3 bytes)\n"));
        assert_eq!(f.run(&["wget", "-nv", &url]).1, "Saved a.txt.1 (3 bytes)\n");
        assert_eq!(f.run(&["curl", "-so", "b", &url]).1, "");
        assert_eq!(std::fs::read(f.0.join("b")).unwrap(), b"\0three");
        assert!(f.fails(&["wget", "-qO-", &url]).contains("binary"));
        assert!(f.fails(&["curl", "-o", "cut", &url]).contains("closed early"));
        server.join().unwrap();
        assert_eq!(f.files(), 3);
        // None of these reach the network.
        assert!(f.fails(&["curl", "-O", &url]).contains("already exists"));
        assert!(f.run(&["wget", "-nc", &url]).1.contains("already there"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(f.0.join("target"), f.0.join("link")).unwrap();
            assert!(f.fails(&["curl", "-o", "link", &url]).contains("already exists"));
            assert!(Download::create(&f.0, "link", false).is_err() && !f.0.join("target").exists());
        }
        for name in ["../x", "a/b", "/tmp/x", ".profile", "..", "", "a\\b", "a\nb"] {
            assert!(f.fails(&["curl", "-o", name, &url]).contains("simple file name"), "{name}");
        }
    }

    #[test]
    fn size_limits_hold() {
        let f = Folder::new();
        let big = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", FILE_LIMIT + 1).into_bytes();
        let (address, server) = serve(vec![ok(&vec![b'x'; SCREEN_LIMIT as usize + 1]), big]);
        let (result, out) = f.run(&["curl", &address]);
        assert!(result.unwrap_err().to_string().contains("1 MiB") && out.len() as u64 == SCREEN_LIMIT);
        assert!(f.fails(&["curl", "-o", "big", &address]).contains("100 MiB"));
        server.join().unwrap();
        assert_eq!(f.files(), 0);
    }

    #[test]
    fn rejects_files_logins_and_unknown_options() {
        let f = Folder::new();
        for args in [
            &["curl", "-d", "@/etc/passwd", "localhost"][..],
            &["curl", "-k", "localhost"],
            &["curl", "-u", "a:b", "localhost"],
            &["curl", "http://a:b@localhost"],
            &["curl", "file:///etc/passwd"],
            &["curl", "-H", "Host: x", "localhost"],
            &["curl", "-H", "A: b\r\nC: d\u{1}", "localhost"],
            &["curl", "-m", "NaN", "localhost"],
            &["curl", "a", "b"],
            &["curl"],
            &["wget", "-i", "list"],
            &["fast", "now"],
            &["other"],
        ] {
            f.fails(args);
        }
        for command in ["curl", "wget", "fast"] {
            let (result, out) = f.run(&[command, "--help"]);
            assert!(result.is_ok() && out.starts_with(&format!("Usage: {command}")));
        }
    }

    #[test]
    fn stops_while_the_server_is_silent() {
        let f = Folder::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = listener.local_addr().unwrap().to_string();
        let start = Instant::now();
        let args = ["curl", "-o", "x", &url].map(String::from);
        let stopped = run(&args, &f.0, &|| start.elapsed() > Duration::from_millis(100), &mut |_| {});
        assert!(stopped.unwrap_err().to_string().contains("Stopped"));
        assert!(!f.fails(&["curl", "-m", "0.2", &url]).is_empty());
        assert!(start.elapsed() < Duration::from_secs(3) && f.files() == 0);
    }

    #[test]
    fn fast_measures_a_probe_and_one_download() {
        // Loopback always reaches the largest size.
        let (address, server) = serve(vec![ok(&vec![0; FAST_PROBE as usize]), ok(&vec![0; FAST_MAX as usize])]);
        let mut out = String::new();
        fast(&["--json".into()], &address, &|| false, &mut |s| out += s).unwrap();
        let result: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(result["server"] == "Cloudflare" && result["downloadSpeed"].as_f64().unwrap() > 0., "{out}");
        assert!(server.join().unwrap()[1].starts_with("GET /?bytes=25000000 "));
    }
}
