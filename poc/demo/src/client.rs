//! Draws the session inside the user's own terminal, like ssh: same screen, same scrollback.
use crate::{net::{self, ToClient, ToServer}, predict::{Predictor, View}, screen::{self, Cell, Frame, INVERSE, Line, Row, SPACER, Screen, Style, WIDE, apply, used}};
use alacritty_terminal::term::TermMode as M;
use anyhow::{Context, Result, bail};
use aws_lc_rs::signature::Ed25519KeyPair;
use quinn::Connection;
use std::{collections::{BTreeMap, VecDeque}, fmt::Write as _, io::{Read, Write as _}, net::SocketAddr, sync::Arc, time::{Duration, Instant}};
use tokio::sync::mpsc;
fn ms(n: u64) -> Duration { Duration::from_millis(n) }

pub fn size() -> (u16, u16) { unsafe { let mut w: libc::winsize = std::mem::zeroed(); libc::ioctl(0, libc::TIOCGWINSZ, &mut w); (w.ws_col.max(2), w.ws_row.max(2)) } }
pub struct Raw(libc::termios);
impl Raw {
    pub fn on() -> Result<Self> { unsafe { let mut t: libc::termios = std::mem::zeroed(); if libc::tcgetattr(0, &mut t) != 0 { bail!("needs a terminal") } let old = t; libc::cfmakeraw(&mut t); libc::tcsetattr(0, libc::TCSADRAIN, &t); Ok(Raw(old)) } }
}
impl Drop for Raw { fn drop(&mut self) { unsafe { libc::tcsetattr(0, libc::TCSADRAIN, &self.0); } } }

/// What we know is on the real terminal. `None`: the user's own text, or unknown.
struct Tty { rows: Vec<Option<Row>>, main: Option<Vec<Option<Row>>>, cols: usize, alt: bool, modes: u32, shape: u8, cursor: (usize, usize), out: String, pub drawn: u64 }
fn style(o: &mut String, s: Style) {
    o.push_str("\x1b[0");
    for (bit, n) in [(1u16, "7"), (2, "1"), (4, "3"), (8, "4"), (1 << 7, "2"), (1 << 8, "8"), (1 << 9, "9"), (1 << 11, "4:2"), (1 << 12, "4:3"), (1 << 13, "4:4"), (1 << 14, "4:5")] { if s.fl & bit != 0 { let _ = write!(o, ";{n}"); } }
    for (c, base) in [(s.fg, 30), (s.bg, 40)] {
        let v = c & 0xffffff;
        let _ = match c >> 24 { 1 if v < 8 => write!(o, ";{}", base + v), 1 if v < 16 => write!(o, ";{}", base + 52 + v), 1 => write!(o, ";{};5;{v}", base + 8), 2 => write!(o, ";{};2;{};{};{}", base + 8, v >> 16, v >> 8 & 255, v & 255), _ => Ok(()) };
    }
    o.push('m');
}
impl Tty {
    fn new(cols: usize, rows: usize) -> Self { Tty { rows: vec![None; rows], main: None, cols, alt: false, modes: (M::SHOW_CURSOR | M::LINE_WRAP | M::ALTERNATE_SCROLL).bits(), shape: 0, cursor: (usize::MAX, 0), out: String::new(), drawn: 0 } }
    fn row(&mut self, y: usize, new: &Row) {
        if self.rows[y].as_ref().is_some_and(|o| Arc::ptr_eq(o, new) || o == new) { return }
        let old = self.rows[y].take(); let (n, blank) = (new.len(), Cell::default());
        let differs = |x: usize| old.as_ref().is_none_or(|o| o.get(x).unwrap_or(&blank) != &new[x]);
        let (Some(mut a), Some(b)) = ((0..n).find(|&x| differs(x)), (0..n).rfind(|&x| differs(x))) else { self.rows[y] = Some(new.clone()); return };
        while a > 0 && new[a].s.fl & SPACER != 0 { a -= 1 }
        let u = used(new); let stop = (b + 1).min(u);
        let _ = write!(self.out, "\x1b[{};{}H", y + 1, a.min(u) + 1);
        let (mut cur, mut x) = (None, a);
        while x < stop {
            let c = &new[x];
            if c.s.fl & SPACER != 0 { x += 1; continue }
            // Skip over long unchanged stretches.
            if x > a && !differs(x) { let same = (x..stop).take_while(|&i| !differs(i)).count(); if same > 8 { x += same; while new[x].s.fl & SPACER != 0 { x -= 1 } let _ = write!(self.out, "\x1b[{}G", x + 1); continue } }
            if cur != Some(c.s) { style(&mut self.out, c.s); cur = Some(c.s) }
            self.out.push(c.c); if let Some(z) = &c.z { self.out.push_str(z) }
            x += 1;
            if c.s.fl & WIDE != 0 || c.z.is_some() { let at = x + (c.s.fl & WIDE != 0) as usize; if at < n { let _ = write!(self.out, "\x1b[{}G", at + 1); } } // terminals disagree about widths
        }
        if b >= u { self.out.push_str("\x1b[0m\x1b[K") }
        self.rows[y] = Some(new.clone());
    }
    /// Scrolls the top `n` rows into the terminal's own scrollback.
    fn scroll(&mut self, n: usize) {
        let h = self.rows.len(); let _ = write!(self.out, "\x1b[0m\x1b[{h};1H"); for _ in 0..n { self.out.push('\n') }
        self.rows.drain(..n); let b: Row = Arc::new(vec![Cell::default(); self.cols]); self.rows.resize(h, Some(b));
    }
    fn alt(&mut self, on: bool) {
        if on == self.alt { return }
        self.alt = on; let h = self.rows.len();
        if on { self.out.push_str("\x1b[?1049h\x1b[0m\x1b[2J"); let b: Row = Arc::new(vec![Cell::default(); self.cols]); self.main = Some(std::mem::replace(&mut self.rows, vec![Some(b); h])) }
        else { self.out.push_str("\x1b[?1049l"); self.rows = self.main.take().unwrap_or(vec![None; h]) }
    }
    fn modes(&mut self, new: u32, shape: u8) {
        let ch = new ^ self.modes;
        for (m, n) in [(M::APP_CURSOR, "?1"), (M::MOUSE_REPORT_CLICK, "?1000"), (M::MOUSE_DRAG, "?1002"), (M::MOUSE_MOTION, "?1003"), (M::UTF8_MOUSE, "?1005"), (M::SGR_MOUSE, "?1006"), (M::FOCUS_IN_OUT, "?1004"), (M::BRACKETED_PASTE, "?2004"), (M::SHOW_CURSOR, "?25")] {
            if ch & m.bits() != 0 { let _ = write!(self.out, "\x1b[{n}{}", if new & m.bits() != 0 { 'h' } else { 'l' }); }
        }
        if ch & M::APP_KEYPAD.bits() != 0 { self.out.push_str(if new & M::APP_KEYPAD.bits() != 0 { "\x1b=" } else { "\x1b>" }) }
        if shape != self.shape { let _ = write!(self.out, "\x1b[{shape} q"); }
        self.modes = new; self.shape = shape;
    }
    fn flush(&mut self) {
        if self.out.is_empty() { return }
        let s = format!("\x1b[?2026h{}\x1b[?2026l", self.out); self.out.clear(); self.drawn += s.len() as u64;
        let mut o = std::io::stdout().lock(); let _ = o.write_all(s.as_bytes()); let _ = o.flush();
    }
}

/// Scrollback received but not yet in the terminal. `next`: number of the next line to put there.
struct Past { next: u64, have: u64, lines: VecDeque<(u64, Row)> }

pub struct Opts { pub ssh: Vec<String>, pub host: String, pub addr: Option<String>, pub cmd: Vec<String>, pub no_predict: bool }
enum Ev { Up(Connection, mpsc::UnboundedSender<ToServer>), Down, Frame(Vec<u8>), Say(ToClient) }

pub async fn run(o: Opts, key: Ed25519KeyPair, boot: tokio::task::JoinHandle<Result<(SocketAddr, Vec<u8>)>>, mut stdin: mpsc::UnboundedReceiver<Vec<u8>>, early: Vec<u8>, cursor: (u16, u16), t0: Instant) -> Result<i32> {
    let (mut cols, mut rows) = size(); let r0 = cursor.0.min(rows - 1);
    let mut tty = Tty::new(cols as usize, rows as usize);
    let mut now = Screen::blank(cols, rows); now.m.cy = r0; now.m.keep = r0 as u64; now.m.echo = true; now.m.modes = tty.modes;
    let mut p = Predictor::new(o.no_predict); let mut past = Past { next: 0, have: 0, lines: VecDeque::new() };
    let (mut log, mut log_at) = (Vec::<u8>::new(), 0u64); // every byte the session has not confirmed
    let (etx, mut erx) = mpsc::unbounded_channel::<Ev>(); let (stall_tx, stall_rx) = tokio::sync::watch::channel(0u32);
    let mut boot = Some(boot); let mut key = Some(key); let mut stall_rx = Some(stall_rx);
    let (mut link, mut states): (Option<(Connection, mpsc::UnboundedSender<ToServer>)>, _) = (None, BTreeMap::<u64, Screen>::new());
    let (mut last_id, mut ready, mut first_paint, mut stalls, mut stalled_at) = (0u64, false, None::<Duration>, 0u32, Instant::now());
    let (mut total, mut was) = ((0u64, 0u64), (0u64, 0u64)); let stat = Stat::new(&o.host); let mut told = (0u64, 0u64, Instant::now());
    let mut winch = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())?;
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?; let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    let mut tick = tokio::time::interval(ms(500)); let mut nl = true; let mut tilde = false; let mut early = Some(early).filter(|e| !e.is_empty());

    let code: Result<i32> = loop {
        let mut say = None;
        let input = tokio::select! {
            biased;
            b = async { match early.take() { Some(e) => Some(e), None => stdin.recv().await } } => match b { Some(b) => Some(b), None => break Ok(255) },
            r = async { boot.as_mut().unwrap().await }, if boot.is_some() => {
                boot = None;
                match r.context("start").and_then(|r| r) {
                    Ok((addr, cert)) => { tokio::spawn(connections(addr, cert, key.take().unwrap(), etx.clone(), stall_rx.take().unwrap())); }
                    Err(e) => break Err(e.context(if log.is_empty() { "could not start" } else { "could not start; what you typed was dropped, not run" })),
                }
                None
            }
            e = erx.recv() => { match e.unwrap() {
                Ev::Up(c, tx) => {
                    let _ = tx.send(ToServer::Hello { lines: past.have.max(past.next) });
                    states.clear(); link = Some((c, tx)); ready = false;
                }
                Ev::Down => { ready = false }
                Ev::Frame(b) => if let Ok(f) = screen::unpack::<Frame>(&b) {
                    if f.id > last_id && (f.base == 0 || states.contains_key(&f.base)) {
                        let s = screen::patch(states.get(&f.base), &f); last_id = f.id;
                        states.retain(|k, _| *k >= f.base); states.insert(f.id, s.clone());
                        if let Some((c, _)) = &link { let _ = c.send_datagram(f.id.to_be_bytes().to_vec().into()); }
                        if s.m.ack > log_at { let n = ((s.m.ack - log_at) as usize).min(log.len()); log.drain(..n); log_at = s.m.ack }
                        p.confirm(&now, &s); now = s; first_paint.get_or_insert(t0.elapsed());
                    } else if let Some((c, _)) = &link && f.id <= last_id { let _ = c.send_datagram(f.id.to_be_bytes().to_vec().into()); }
                },
                Ev::Say(ToClient::Welcome { got }) => {
                    if let Some((_, tx)) = &link { let _ = tx.send(ToServer::Resize { cols, rows }); if got >= log_at { let rest = &log[((got - log_at) as usize).min(log.len())..]; if !rest.is_empty() { let _ = tx.send(ToServer::Input { at: got, bytes: rest.to_vec() }); } } }
                    ready = true;
                }
                Ev::Say(ToClient::Lines { at, skipped, lines, cols: w }) => {
                    if skipped > 0 { let mut r = vec![Cell::default(); cols as usize]; for (c, t) in r.iter_mut().zip(format!("--- {skipped} lines skipped: more output than the link could carry ---").chars()) { c.c = t; c.s.fl = INVERSE } past.lines.push_back((at - 1, Arc::new(r))) }
                    for (i, l) in lines.iter().enumerate() { let n = at + i as u64; if n < past.have { continue } let mut r = vec![Cell::default(); (w as usize).max(cols as usize)]; apply(&mut r, l); r.truncate(cols as usize); past.lines.push_back((n, Arc::new(r))); past.have = n + 1 }
                    if let Some((_, tx)) = &link { let _ = tx.send(ToServer::HaveLines(past.have)); }
                }
                Ev::Say(ToClient::Exit(c)) => { say = Some(c) }
                Ev::Say(ToClient::Title(t)) => { let _ = write!(tty.out, "\x1b]0;{}\x07", t.chars().filter(|c| !c.is_control()).collect::<String>()); }
                Ev::Say(ToClient::Bell) => tty.out.push('\x07'),
                Ev::Say(ToClient::Clip(t)) => { let _ = write!(tty.out, "\x1b]52;c;{}\x07", crate::base64(t.as_bytes())); }
            } None }
            _ = winch.recv() => {
                (cols, rows) = size(); let alt = tty.alt; let (m, s) = (tty.modes, tty.shape); let main = tty.main.is_some();
                tty = Tty::new(cols as usize, rows as usize); tty.alt = alt; tty.modes = m; tty.shape = s; if main { tty.main = Some(vec![None; rows as usize]) }
                if let Some((_, tx)) = &link { let _ = tx.send(ToServer::Resize { cols, rows }); } None
            }
            _ = term.recv() => break Ok(143), _ = hup.recv() => break Ok(129),
            _ = tick.tick() => { p.pause(); None }
        };
        if let Some(mut b) = input {
            // Enter ~ . leaves at once, as in ssh.
            if b.len() == 1 && tilde && b[0] == b'.' { break Ok(255) }
            if b.len() == 1 && nl && b[0] == b'~' && !tilde { tilde = true; continue }
            if tilde { tilde = false; if b != b"~" { b.insert(0, b'~') } }
            nl = b.last() == Some(&b'\r');
            if log.len() + b.len() > 1 << 20 { tty.out.push('\x07'); tty.flush(); continue } // full: refuse visibly rather than lose
            let at = p.end; p.typed(&b); if b == b"\x1b" { p.pause() }
            log.extend(&b); if ready && let Some((_, tx)) = &link { let _ = tx.send(ToServer::Input { at, bytes: b }); }
        }
        // Take everything that is already waiting before drawing.
        if say.is_none() && !erx.is_empty() && input_idle(&tty) { continue }

        let late = p.oldest().map_or(Duration::ZERO, |t| t.elapsed());
        let note = if boot.is_some() || first_paint.is_none() { None } else if late > ms(3000) { Some(format!(" no answer for {} s; {} keystrokes waiting, none lost (Enter ~ . quits) ", late.as_secs(), log.len())) } else { None };
        if late > ms(4000) && ready | link.is_some() && stalled_at.elapsed() > ms(5000) { stalls += 1; stalled_at = Instant::now(); let _ = stall_tx.send(stalls); }
        draw(&mut tty, &now, &mut p, &mut past, note, first_paint.is_none());

        if let Some((c, _)) = &link { let s = c.stats(); let n = (s.udp_tx.bytes + 28 * s.udp_tx.datagrams, s.udp_rx.bytes + 28 * s.udp_rx.datagrams); if n.0 < was.0 || n.1 < was.1 { was = (0, 0) } total.0 += n.0 - was.0; total.1 += n.1 - was.1; was = n;
            if told.2.elapsed() > ms(900) { let dt = told.2.elapsed().as_secs_f64(); stat.write(total, ((total.0 - told.0) as f64 / dt, (total.1 - told.1) as f64 / dt), c, &p, late, tty.drawn); told = (total.0, total.1, Instant::now()) } }
        if let Some(c) = say { break Ok(c) }
    };
    // Leave the terminal as we found it, the cursor under the last output.
    past.next = past.next.max(now.m.keep.min(now.m.scrolled));
    tty.alt(false); tty.modes((M::SHOW_CURSOR | M::LINE_WRAP | M::ALTERNATE_SCROLL).bits(), 0);
    if first_paint.is_some() { let _ = write!(tty.out, "\x1b[0m\x1b[{};1H", now.m.cy + 1); if now.m.cx > 0 { tty.out.push_str("\r\n") } } else { tty.out.push_str("\x1b[0m\r\n") }
    tty.flush();
    if let Some((c, _)) = &link { c.close(0u8.into(), b"bye"); tokio::time::sleep(ms(50)).await }
    if std::env::var_os("FSRSH_QUIET").is_none() { summary(&p, total, first_paint, t0) }
    code
}
fn input_idle(t: &Tty) -> bool { t.out.len() < 1 << 16 }

fn draw(tty: &mut Tty, s: &Screen, p: &mut Predictor, past: &mut Past, note: Option<String>, connecting: bool) {
    let h = tty.rows.len();
    if s.rows.len() != h || s.m.cols as usize != tty.cols { p.view(s); if !tty.out.is_empty() { tty.flush() } return } // resizing: wait for the server
    tty.alt(s.m.alt);
    if !s.m.alt {
        while past.next < s.m.scrolled {
            // The user's own lines just scroll away. Ours are drawn first, if they are not already there.
            let mut batch: Vec<Option<Row>> = vec![];
            while batch.len() < h && past.next < s.m.scrolled {
                if past.next < s.m.keep { batch.push(None); past.next += 1 }
                else if past.lines.front().is_some_and(|l| l.0 < past.next) { past.lines.pop_front(); }
                else if let Some((n, r)) = past.lines.front().cloned() { if n >= s.m.scrolled { break } past.next = n + 1; past.lines.pop_front(); batch.push(Some(r)) }
                else { break }
            }
            if batch.is_empty() { break }
            for (y, r) in batch.iter().enumerate() { if let Some(r) = r { tty.row(y, r) } }
            tty.scroll(batch.len());
        }
    }
    let mut v: View = p.view(s);
    if let Some(n) = note { let r = Arc::make_mut(&mut v.rows[h - 1]); for (c, t) in r.iter_mut().zip(n.chars()) { *c = Cell { c: t, z: None, s: Style { fg: 0, bg: 0, fl: INVERSE } } } }
    let mine = if s.m.alt { 0 } else { s.m.keep.saturating_sub(past.next.min(s.m.scrolled)) as usize };
    for y in mine..h { if connecting && used(&v.rows[y]) == 0 && tty.rows[y].is_none() { continue } let r = v.rows[y].clone(); tty.row(y, &r) }
    tty.modes(s.m.modes, s.m.shape);
    let c = (v.cy.min(h - 1), v.cx.min(tty.cols - 1));
    if !tty.out.is_empty() || c != tty.cursor { let _ = write!(tty.out, "\x1b[0m\x1b[{};{}H", c.0 + 1, c.1 + 1); tty.cursor = c }
    tty.flush();
}

/// Keeps one connection alive for the session, dialling again when it dies or stalls.
async fn connections(addr: SocketAddr, cert: Vec<u8>, key: Ed25519KeyPair, ev: mpsc::UnboundedSender<Ev>, mut stall: tokio::sync::watch::Receiver<u32>) -> Result<()> {
    loop {
        let r = tokio::time::timeout(ms(6000), async { net::dial(&net::endpoint(cert.clone(), addr.is_ipv6())?, addr, &key).await }).await;
        let Ok(Ok((conn, mut tx, mut rx))) = r else { tokio::time::sleep(ms(300)).await; continue };
        let (otx, mut orx) = mpsc::unbounded_channel::<ToServer>(); let _ = ev.send(Ev::Up(conn.clone(), otx)); stall.mark_unchanged();
        tokio::spawn(async move { while let Some(m) = orx.recv().await { if net::send(&mut tx, &m).await.is_err() { break } } });
        let (e, c) = (ev.clone(), conn.clone()); tokio::spawn(async move { while let Ok(d) = c.read_datagram().await { let _ = e.send(Ev::Frame(d.to_vec())); } });
        let (e, c) = (ev.clone(), conn.clone()); tokio::spawn(async move { while let Ok(mut u) = c.accept_uni().await { let e = e.clone(); tokio::spawn(async move { if let Ok(b) = u.read_to_end(8 << 20).await { let _ = e.send(Ev::Frame(b)); } }); } });
        let e = ev.clone(); let say = async move { while let Ok(m) = net::recv::<ToClient>(&mut rx).await { let _ = e.send(Ev::Say(m)); } };
        tokio::select! { _ = say => {} _ = conn.closed() => {} _ = stall.changed() => {} }
        conn.close(3u8.into(), b"redial"); let _ = ev.send(Ev::Down);
    }
}

fn pct(v: &[f32], q: f32) -> f32 { let mut v = v.to_vec(); v.sort_by(f32::total_cmp); v.get(((v.len() as f32 * q) as usize).min(v.len().saturating_sub(1))).copied().unwrap_or(0.) }
fn summary(p: &Predictor, t: (u64, u64), first: Option<Duration>, t0: Instant) {
    let d = &p.delays;
    eprintln!("fsrsh demo: {:.0} s, first screen after {:.2} s, {:.1} KB sent, {:.1} KB received", t0.elapsed().as_secs_f32(), first.unwrap_or_default().as_secs_f32(), t.0 as f32 / 1024., t.1 as f32 / 1024.);
    if !d.is_empty() { eprintln!("letters: {}, key to screen {:.0} ms median, {:.0} ms p95; guessed {}, jumped {}, wrong {}", d.len(), pct(d, 0.5), pct(d, 0.95), p.judged, p.jumped, p.wrong) }
}
/// Numbers for `fsrsh-demo stat`: never any content.
struct Stat { path: Option<std::path::PathBuf>, host: String }
impl Stat {
    fn new(host: &str) -> Self {
        let path = std::env::var_os("XDG_RUNTIME_DIR").map(|d| std::path::Path::new(&d).join("fsrsh-demo")).filter(|d| std::fs::create_dir_all(d).is_ok()).map(|d| d.join(std::process::id().to_string()));
        Stat { path, host: host.into() }
    }
    fn write(&self, t: (u64, u64), rate: (f64, f64), c: &Connection, p: &Predictor, late: Duration, drawn: u64) {
        let Some(path) = &self.path else { return }; let s = c.stats().path; let d = &p.delays[p.delays.len().saturating_sub(200)..];
        let _ = std::fs::write(path, format!("{:<18} up {:>7.2} KB/s  down {:>7.2} KB/s  total {:>8.1} KB  rtt {:>4} ms  lost {:>4}  keys {:>3.0} ms  waiting {:>4.1} s  drawn {:>8.1} KB", self.host, rate.0 / 1024., rate.1 / 1024., (t.0 + t.1) as f64 / 1024., s.rtt.as_millis(), s.lost_packets, pct(d, 0.5), late.as_secs_f32(), drawn as f64 / 1024.));
    }
}
impl Drop for Stat { fn drop(&mut self) { if let Some(p) = &self.path { let _ = std::fs::remove_file(p); } } }

pub fn reader() -> mpsc::UnboundedReceiver<Vec<u8>> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || { let mut b = [0u8; 4096]; while let Ok(n @ 1..) = std::io::stdin().lock().read(&mut b) { if tx.send(b[..n].to_vec()).is_err() { break } } });
    rx
}
/// Asks the terminal where the cursor is. Anything typed meanwhile is handed back.
pub async fn cursor(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> ((u16, u16), Vec<u8>) {
    print!("\x1b[6n"); let _ = std::io::stdout().flush(); let mut b = vec![];
    let end = tokio::time::Instant::now() + ms(1500);
    while let Ok(Some(x)) = tokio::time::timeout_at(end, rx.recv()).await {
        b.extend(x);
        for a in 0..b.len() { if b[a..].starts_with(b"\x1b[") && let Some(e) = b[a..].iter().position(|c| *c == b'R') {
            let s = String::from_utf8_lossy(&b[a + 2..a + e]).to_string();
            if let Some((y, x)) = s.split_once(';') && let (Ok(y), Ok(x)) = (y.parse::<u16>(), x.parse::<u16>()) { b.drain(a..=a + e); return ((y.max(1) - 1, x.max(1) - 1), b) }
        } }
    }
    ((0, 0), b)
}
#[allow(dead_code)] fn _line(_: &Line) {}
