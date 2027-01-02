//! One terminal per app. Swift owns the view, Rust owns the connection and keys.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "../crates/yon/src/connect.rs"]
mod connect;
#[allow(dead_code)]
#[path = "../crates/yon/src/files.rs"]
mod files;
#[allow(dead_code)]
#[path = "../crates/yon/src/forward.rs"]
mod forward;
mod grid;
#[allow(dead_code)]
#[path = "../crates/yon/src/keys.rs"]
mod keys;
#[allow(dead_code)]
#[path = "../crates/yon/src/log.rs"]
mod log;
#[allow(dead_code)]
#[path = "../crates/yon/src/network.rs"]
mod network;
#[allow(dead_code)]
#[path = "../crates/yon/src/outbound.rs"]
mod outbound;
#[path = "../crates/yon/src/protection.rs"]
mod protection;
#[allow(dead_code)]
#[path = "../crates/yon/src/style.rs"]
mod style;
mod system;
#[allow(dead_code)]
#[path = "../crates/yon/src/target.rs"]
mod target;

use anyhow::{Context, Result, bail, ensure};
use connect::{Event, Link, Pulse, Wanted};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use target::Target;
use tokio::sync::{mpsc, oneshot, watch};
use yon_screen::{Receiver, Screen};
use yon_wire::message::{MAX_WAITING_INPUT, Open, Size, ToClient};

fn key() -> Result<String> {
    use ssh_key::{LineEnding, PrivateKey, private::Ed25519Keypair};
    let dir = system::config_dir();
    ensure!(dir.is_absolute(), "Missing app home");
    system::make_private_dir(&dir)?;
    files::check_access(&dir.metadata()?, true)?;
    protection::clean_up(&dir);
    let path = dir.join("device_key");
    if !path.try_exists()? {
        let mut seed = [0; 32];
        aws_lc_rs::rand::fill(&mut seed).map_err(|_| anyhow::anyhow!("No system randomness"))?;
        let key = PrivateKey::new(Ed25519Keypair::from_seed(&seed).into(), "yon-ios")?;
        let tmp = path.with_extension("tmp");
        let mut file = system::private_file().write(true).truncate(true).create(true).open(&tmp)?;
        file.write_all(key.to_openssh(LineEnding::LF)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(tmp, &path)?;
    }
    files::check_access(&path.metadata()?, true)?;
    Ok(PrivateKey::read_openssh_file(&path)?.public_key().to_openssh()?)
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Request {
    Key,
    Protection { id: String },
    VerifyKey { id: String, current: String },
    Protect { id: String, current: String, new: String },
    Import { id: String, text: String },
    Remove { id: String },
    Unlock { passphrase: String },
    Console { action: String, line: Option<String>, names: Option<Vec<String>>, device: Option<String> },
    Connect { host: String, user: String, port: u16, cols: u16, rows: u16, identity: Option<String>, tunnel: Option<Tunnel> },
    Poll,
    Trust { accept: bool },
    Input { text: String },
    WatchSecret { active: bool },
    Secret { text: String, frame: u64, anyway: bool },
    Resize { cols: u16, rows: u16 },
    Close,
}
#[derive(Default)]
struct View {
    status: String,
    hidden: bool,
    ready: bool,
    ended: bool,
    question: Option<(String, oneshot::Sender<String>)>,
    screen: Option<Arc<Screen>>,
    history: grid::Scrollback,
    frame: u64,
    context: Option<(bool, u16, Vec<yon_screen::Row>)>,
    concealed: bool,
    watching: bool,
    settled: bool,
    inserted: bool,
    heard: Option<Instant>,
}

impl View {
    // Match Android: an unrelated redraw above the prompt should not close Secret.
    fn observe(&mut self, screen: &Screen, settled: bool) {
        let m = &screen.meta;
        let y = usize::from(m.cy).min(screen.rows.len() - 1);
        let context = (m.alt, m.cx, screen.rows[y.saturating_sub(1)..=y].to_vec());
        let concealed = !m.echo && !m.modes.has(yon_screen::Modes::READS_KEYS);
        if self.context.as_ref() != Some(&context) || self.concealed != concealed {
            self.frame += 1;
            self.context = Some(context);
        }
        self.concealed = concealed;
        self.settled = settled;
        if m.echo {
            self.inserted = false;
        }
    }
    fn prompt(&self) -> Option<u64> {
        (self.ready && !self.ended && self.question.is_none() && self.settled && !self.inserted).then_some(self.frame)
    }
    fn fresh(&self) -> bool {
        self.heard.is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    }
}
struct Session {
    view: Arc<Mutex<View>>,
    input: mpsc::Sender<Request>,
}

fn size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(2, yon_screen::MAX_COLS), rows.clamp(2, yon_screen::MAX_ROWS))
}

#[derive(Deserialize)]
struct Tunnel {
    phone: u16,
    host: String,
    server: u16,
}

fn key_path(id: &str) -> Result<std::path::PathBuf> {
    if id == "device_key" { Ok(system::config_dir().join("device_key")) } else { imported(id) }
}

fn imported(id: &str) -> Result<std::path::PathBuf> {
    ensure!(id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'), "Invalid key identifier");
    Ok(system::config_dir().join(format!("identity-{id}")))
}

thread_local! {
    static CONSOLE: RefCell<yon_console::Job> = RefCell::default();
}

fn console(action: &str, line: String, names: Vec<String>, device: String) -> Result<Value> {
    CONSOLE.with_borrow_mut(|job| match action {
        "welcome" => Ok(json!({"status":yon_console::HELP})),
        "complete" => Ok(json!({"choices":yon_console::complete(&line,&names)})),
        "destination" => Ok(json!({"status":yon_console::destination(&line)?})),
        "start" => {
            let dir = system::config_dir().join("console");
            system::make_private_dir(&dir)?;
            job.start(line, dir, device)?;
            Ok(json!({}))
        }
        "poll" => {
            let (output, done) = job.poll();
            Ok(json!({"status":output,"ended":done,"dashboard":job.dashboard()}))
        }
        "cancel" => {
            job.cancel();
            Ok(json!({}))
        }
        _ => bail!("Unknown console action"),
    })
}

fn call(session: &mut Option<Session>, request: Request) -> Result<Value> {
    match request {
        Request::Protection { id } => return Ok(json!({"encrypted":protection::encrypted(&key_path(&id)?)?})),
        Request::VerifyKey { id, current } => protection::verify(&key_path(&id)?, &zeroize::Zeroizing::new(current))?,
        Request::Protect { id, current, new } => protection::change(&key_path(&id)?, &zeroize::Zeroizing::new(current), &zeroize::Zeroizing::new(new))?,
        Request::Key => return Ok(json!({"key":key()?})),
        Request::Console { action, line, names, device } => {
            return console(&action, line.unwrap_or_default(), names.unwrap_or_default(), device.unwrap_or_default());
        }
        Request::Import { id, text } => {
            ensure!(text.len() <= 65536, "Key too large");
            let private = ssh_key::PrivateKey::from_openssh(&text).context("Choose an OpenSSH private key")?;
            ensure!(private.public_key().algorithm() == ssh_key::Algorithm::Ed25519, "Expected an Ed25519 key");
            let path = imported(&id)?;
            let mut file = system::private_file().create_new(true).write(true).open(&path)?;
            if let Err(e) = file.write_all(text.as_bytes()).and_then(|_| file.sync_all()) {
                let _ = std::fs::remove_file(path);
                return Err(e.into());
            }
            return Ok(json!({"key":private.public_key().fingerprint(ssh_key::HashAlg::Sha256).to_string()}));
        }
        Request::Remove { id } => {
            let path = imported(&id)?;
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            let _ = std::fs::remove_file(path.with_extension("changing"));
        }
        Request::Close => *session = None,
        Request::Connect { host, user, port, cols, rows, identity, tunnel } => {
            ensure!(
                !host.is_empty() && host.len() <= 255 && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b)) && port != 0,
                "Invalid address or port"
            );
            ensure!(!user.is_empty() && user.len() <= 256 && !user.chars().any(|c| c.is_control() || c.is_whitespace()), "Invalid user");
            let path = match identity.as_deref() {
                Some("device_key") | None => {
                    key()?;
                    system::config_dir().join("device_key")
                }
                Some(id) => imported(id)?,
            };
            ensure!(path.is_file(), "Select a key in the profile");
            let mut rules = Vec::new();
            if let Some(t) = tunnel {
                ensure!(
                    t.phone != 0 && t.server != 0 && !t.host.is_empty() && t.host.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                    "Invalid tunnel"
                );
                rules.push(format!("127.0.0.1:{}:{}:{}", t.phone, t.host, t.server));
            }
            let target = Target { name: host.clone(), address: host, port, user, key_files: vec![path], only_these: true, agent: None, forward_agent: false };
            let (input, commands) = mpsc::channel(64);
            let view = Arc::new(Mutex::new(View { status: "Connecting".into(), ..Default::default() }));
            let shared = view.clone();
            std::thread::Builder::new().spawn(move || {
                let result = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|rt| rt.block_on(run(target, rules, size(cols, rows), commands, &shared)));
                let mut v = shared.lock().unwrap();
                v.status = match result {
                    Ok(()) => "Disconnected".into(),
                    Err(e) => plain(&format!("{e:#}")),
                };
                v.question = None;
                v.ready = false;
                v.ended = true;
            })?;
            *session = Some(Session { view, input });
        }
        other => {
            let s = session.as_ref().context("No session")?;
            let mut v = s.view.lock().unwrap();
            match other {
                Request::Poll => {
                    let screen = v.screen.take();
                    let history = v.history.take();
                    let mut reply = json!({"prompt":v.prompt(),"concealed":v.concealed,"fresh":v.fresh(),"status":v.status,"hidden":v.hidden,"ready":v.ready,"ended":v.ended,"question":v.question.as_ref().map(|q|&q.0)});
                    drop(v);
                    if !history.is_empty() {
                        reply["history"] = json!(history);
                    }
                    reply["screen"] = screen.as_deref().map(grid::render).unwrap_or_default();
                    return Ok(reply);
                }
                Request::Unlock { passphrase } => {
                    ensure!(v.hidden, "No passphrase needed");
                    let (_, answer) = v.question.take().context("Question expired")?;
                    answer.send(passphrase).map_err(|_| anyhow::anyhow!("Question expired"))?;
                }
                Request::Trust { accept } => {
                    ensure!(!v.hidden, "A passphrase is needed");
                    let (_, answer) = v.question.take().context("No pending question")?;
                    answer.send(if accept { "yes" } else { "no" }.into()).map_err(|_| anyhow::anyhow!("Question expired"))?;
                }
                Request::WatchSecret { active } => v.watching = active,
                Request::Secret { text, frame, anyway } => {
                    ensure!(v.concealed || anyway, "Confirm visible input first");
                    ensure!(v.prompt() == Some(frame) && v.fresh(), "The prompt changed or the connection is stale");
                    ensure!(!text.is_empty() && text.len() <= 4096 && !text.chars().any(char::is_control), "Enter a single password without controls");
                    s.input.try_send(Request::Secret { text, frame, anyway }).map_err(|_| anyhow::anyhow!("Input queue full or closed"))?;
                    v.inserted = true;
                }
                Request::Input { ref text } => {
                    ensure!(v.ready && v.question.is_none(), "Terminal is not ready");
                    ensure!(text.len() <= 16384, "Paste up to 16 KiB at once");
                    let reset = text.contains(['\r', '\n', '\x03']);
                    s.input.try_send(other).map_err(|_| anyhow::anyhow!("Input queue full or closed"))?;
                    v.frame += 1;
                    v.settled = false;
                    v.concealed = false;
                    if reset {
                        v.inserted = false;
                    }
                }
                Request::Resize { .. } => s.input.try_send(other).map_err(|_| anyhow::anyhow!("Resize queue full or closed"))?,
                _ => unreachable!(),
            }
        }
    }
    Ok(json!({}))
}

// Remove the CLI's colour escapes from native alerts.
fn plain(s: &str) -> String {
    let mut chars = s.chars();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            chars.by_ref().find(|&c| c == 'm');
        } else if c == '\n' || !c.is_control() {
            text.push(c);
        }
    }
    text
}

async fn run(target: Target, rules: Vec<String>, mut dimensions: (u16, u16), mut input: mpsc::Receiver<Request>, view: &Mutex<View>) -> Result<()> {
    let wanted = Wanted { terminal: true, command: None, only_tunnels: false, forward: forward::Forward::open(&target, &rules)? };
    let (send, mut events) = mpsc::channel(32);
    let (stall, stalled) = watch::channel(0);
    let connector = tokio::spawn(connect::keep_connected(target, wanted, send, stalled));
    let mut link: Option<(u64, Link)> = None;
    let mut log = log::Log::default();
    let mut out = outbound::Outbox::default();
    let mut receiver = Receiver::new();
    let mut lines = 0;
    let mut pulse = Pulse::new();
    let mut received = None;
    let mut last = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let done = loop {
        let current = link.as_ref().map(|l| l.0);
        let full = link.as_ref().and_then(|l| out.send(&mut log, false, &l.1.to_server));
        enum Action {
            Room,
            Tick,
            Input(Option<Request>),
            Event(Option<Event>),
        }
        let action = tokio::select! {
            _ = outbound::room(full) => Action::Room,
            _ = tick.tick() => Action::Tick,
            cmd = input.recv() => Action::Input(cmd),
            event = events.recv() => Action::Event(event),
        };
        match action {
            Action::Room => {}
            Action::Tick => {
                let watching = view.lock().unwrap().watching;
                let silence = pulse.silence(link.as_ref().map(|l| &l.1), watching || !log.bytes.is_empty());
                if let Some((number, active)) = &link {
                    let count = (*number, active.connection.stats().udp_rx.datagrams);
                    if received != Some(count) {
                        received = Some(count);
                        view.lock().unwrap().heard = Some(Instant::now());
                    }
                }
                if current.is_some() && silence > Duration::from_secs(4) && last.elapsed() > Duration::from_secs(5) {
                    last = Instant::now();
                    stall.send_modify(|n| *n += 1);
                }
            }
            Action::Input(cmd) => match cmd {
                None => break false,
                Some(Request::Secret { text, frame, anyway }) => {
                    let mut v = view.lock().unwrap();
                    if v.ready && v.question.is_none() && !v.ended && (v.concealed || anyway) && v.frame == frame && log.bytes.is_empty() && v.fresh() {
                        log.bytes.extend(text.bytes());
                    } else {
                        v.status = "Prompt changed. Password was not inserted.".into();
                    }
                }
                Some(Request::Input { text }) => {
                    ensure!(log.bytes.len() + text.len() <= MAX_WAITING_INPUT, "Too much unconfirmed input");
                    log.bytes.extend(text.bytes());
                }
                Some(Request::Resize { cols, rows }) => {
                    dimensions = size(cols, rows);
                    out.size = Some(dimensions);
                }
                _ => unreachable!(),
            },
            Action::Event(event) => match event.context("Connection ended")? {
                Event::Status(text) | Event::Notice(text) => view.lock().unwrap().status = plain(&text),
                Event::Ask { question, hidden, answer } => {
                    let mut v = view.lock().unwrap();
                    v.hidden = hidden;
                    v.question = Some((plain(&question), answer));
                }
                Event::Prepare(reply) => {
                    let _ = reply.send(Size { cols: dimensions.0, rows: dimensions.1, cursor_row: 0 });
                }
                Event::Up { number, mut login, link: new } => {
                    if let Open::Return { lines: n, .. } = &mut login.open {
                        *n = lines;
                    }
                    out = outbound::Outbox { login: Some(login), size: Some(dimensions), ..Default::default() };
                    link = Some((number, new));
                    log.restart();
                    receiver = Receiver::new();
                }
                Event::Ready => {
                    log.ready();
                    let mut v = view.lock().unwrap();
                    v.ready = true;
                    v.status = "Connected".into();
                }
                Event::Down(n, _) if current == Some(n) => {
                    link = None;
                    let mut v = view.lock().unwrap();
                    v.ready = false;
                    v.settled = false;
                    v.heard = None;
                    v.concealed = false;
                    v.frame += 1;
                    v.status = "Reconnecting".into();
                }
                Event::Update(n, bytes) if current == Some(n) => {
                    if let Some(frame) = receiver.receive(&bytes)? {
                        log.confirm(frame.meta.seen);
                        let mut v = view.lock().unwrap();
                        v.observe(&frame, log.bytes.is_empty());
                        v.heard = Some(Instant::now());
                        v.screen = Some(frame);
                    }
                    let ack = yon_wire::message::encode(&receiver.confirmation());
                    if let Some((_, l)) = &link {
                        let _ = l.connection.send_datagram(ack[4..].to_vec().into());
                    }
                }
                Event::Lines(n, batch, _) if current == Some(n) => {
                    lines = view.lock().unwrap().history.add(&batch);
                    out.lines = Some(lines);
                }
                Event::Message(n, ToClient::Exit(_)) if current == Some(n) => break true,
                Event::Message(n, ToClient::Failed(why)) if current == Some(n) => bail!("{}", connect::clean(&why)),
                Event::Failed(e) => return Err(e),
                _ => {}
            },
        }
    };
    events.close();
    let rest = std::iter::from_fn(|| out.next(&mut log, false));
    connect::say_goodbye(connector, link.as_ref().map(|l| &l.1), done, rest).await;
    Ok(())
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    tab: String,
    #[serde(flatten)]
    request: Request,
}

#[derive(Default)]
struct Client {
    tabs: std::collections::HashMap<String, Session>,
    out: CString,
}

impl Client {
    fn dispatch(&mut self, envelope: Envelope) -> Result<Value> {
        let Envelope { tab, request } = envelope;
        if matches!(request, Request::Connect { .. }) {
            ensure!(!self.tabs.contains_key(&tab), "Already connected");
            ensure!(self.tabs.len() < 8, "Close a tab first");
        }
        let mut session = self.tabs.remove(&tab);
        let result = call(&mut session, request);
        if let Some(session) = session {
            self.tabs.insert(tab, session);
        }
        result
    }
}

thread_local! {
 static CLIENT:RefCell<Client>=RefCell::new(Client::default());
}

/// Dispatch a request on the UI thread. The response lives until its next call.
///
/// # Safety
/// The caller supplies a valid nul-terminated string and never frees the response.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn yon_call(request: *const c_char) -> *const c_char {
    CLIENT.with_borrow_mut(|client| {
        // SAFETY: Swift passes a string within withCString's lifetime.
        let bytes = unsafe { CStr::from_ptr(request) }.to_bytes();
        let result = serde_json::from_slice(bytes).map_err(anyhow::Error::from).and_then(|r| client.dispatch(r));
        let value = result.unwrap_or_else(|e| json!({"error":format!("{e:#}")}));
        client.out = CString::new(value.to_string()).expect("JSON escapes NUL");
        client.out.as_ptr()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tabs_keep_input_and_close_separate() {
        let mut client = Client::default();
        let mut receivers = Vec::new();
        for n in 0..8 {
            let (input, rx) = mpsc::channel(2);
            receivers.push(rx);
            let view = Arc::new(Mutex::new(View { ready: true, ..Default::default() }));
            client.tabs.insert(n.to_string(), Session { view, input });
        }
        let mut send = |r| client.dispatch(serde_json::from_value(r).unwrap());
        assert!(
            send(json!({"tab":"9","op":"connect","host":"localhost","user":"demo","port":444,"cols":80,"rows":24}))
                .unwrap_err()
                .to_string()
                .contains("Close a tab")
        );
        send(json!({"tab":"2","op":"input","text":"hello"})).unwrap();
        assert!(matches!(receivers[2].try_recv(), Ok(Request::Input {text}) if text == "hello"));
        send(json!({"tab":"2","op":"close"})).unwrap();
        assert!(receivers[2].is_closed());
        assert!(send(json!({"tab":"2","op":"input","text":"late"})).is_err());
        assert!(send(json!({"tab":"0","op":"poll"})).is_ok());
        assert!(!receivers[0].is_closed() && receivers[0].is_empty());
    }
    #[test]
    fn secret_tracks_the_prompt_not_a_clock_elsewhere() {
        let mut v = View { ready: true, ..Default::default() };
        let mut screen = Screen::blank(80, 24);
        screen.meta.cy = 12;
        v.observe(&screen, true);
        let original = v.prompt().unwrap();
        Arc::make_mut(&mut screen.rows[0])[0].c = '1';
        v.observe(&screen, true);
        assert_eq!(v.prompt(), Some(original));
        Arc::make_mut(&mut screen.rows[11])[0].c = '?';
        v.observe(&screen, true);
        assert_ne!(v.prompt(), Some(original));
        let changed = v.prompt();
        screen.meta.echo = false;
        v.observe(&screen, true);
        assert_ne!(v.prompt(), changed);
    }
    #[test]
    fn visible_secret_needs_separate_confirmation_on_same_live_frame() {
        let (input, mut rx) = mpsc::channel(2);
        let view = Arc::new(Mutex::new(View { ready: true, settled: true, frame: 7, heard: Some(Instant::now()), ..Default::default() }));
        let mut session = Some(Session { view: view.clone(), input });
        let mut send = |frame, anyway| call(&mut session, Request::Secret { text: "sample".into(), frame, anyway });
        assert!(send(7, false).is_err());
        assert!(send(6, true).is_err());
        view.lock().unwrap().heard = None;
        assert!(send(7, true).is_err());
        view.lock().unwrap().heard = Some(Instant::now());
        send(7, true).unwrap();
        assert!(send(7, true).is_err());
        assert!(matches!(rx.try_recv(),Ok(Request::Secret{anyway:true,text,..}) if text=="sample"));
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn sudo_needs_the_current_hidden_prompt_and_never_submits() {
        let (input, mut rx) = mpsc::channel(2);
        let view = Arc::new(Mutex::new(View { ready: true, settled: true, frame: 2, heard: Some(Instant::now()), ..Default::default() }));
        let mut session = Some(Session { view: view.clone(), input });
        let send = |session: &mut Option<Session>, frame, text: &str| call(session, Request::Secret { frame, text: text.into(), anyway: false });
        assert!(send(&mut session, 2, "test").is_err());
        view.lock().unwrap().concealed = true;
        assert!(send(&mut session, 1, "test").is_err());
        assert!(send(&mut session, 2, "test\r").is_err());
        view.lock().unwrap().heard = Some(Instant::now() - Duration::from_secs(6));
        assert!(send(&mut session, 2, "test").is_err());
        view.lock().unwrap().heard = Some(Instant::now());
        send(&mut session, 2, "test").unwrap();
        assert!(send(&mut session, 2, "test").is_err());
        assert!(matches!(rx.try_recv(), Ok(Request::Secret { text, .. }) if text == "test"));
        assert!(rx.try_recv().is_err());
    }
}
