//! One session: owns the program, its PTY and its screen. Outlives any single connection.
use crate::{net::{self, ToClient, ToServer}, screen::{self, Cell, Line, Meta, Row, Screen, Style, encode, pack, used}};
use alacritty_terminal::{Term, event::{Event, EventListener, WindowSize}, grid::Dimensions, index::{self, Column}, term::{Config, TermMode, cell::Flags}, vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb}};
use anyhow::{Result, bail};
use quinn::Connection;
use std::{collections::VecDeque, ffi::CString, os::fd::{AsRawFd, FromRawFd, OwnedFd}, sync::{Arc, mpsc as smpsc}, time::{Duration, Instant}};
use tokio::{io::unix::AsyncFd, sync::mpsc};

const KEEP_LINES: usize = 10_000;       // scrollback held for the client
const LINES_AHEAD: u64 = 400;           // scrollback sent but not yet confirmed
const ECHO_WAIT: Duration = Duration::from_millis(50);
const ORPHAN: Duration = Duration::from_secs(3600); // a session nobody returns to ends after this
fn ms(n: u64) -> Duration { Duration::from_millis(n) }

struct Listener(smpsc::Sender<Event>);
impl EventListener for Listener { fn send_event(&self, e: Event) { let _ = self.0.send(e); } }
struct Size(usize, usize);
impl Dimensions for Size { fn total_lines(&self) -> usize { self.1 } fn screen_lines(&self) -> usize { self.1 } fn columns(&self) -> usize { self.0 } }

enum Msg { Conn(Connection, mpsc::Sender<ToClient>), From(usize, ToServer), Ack(usize, u64) }

fn colour(c: Color) -> u32 {
    match c {
        Color::Named(NamedColor::Foreground | NamedColor::Background) => 0,
        Color::Named(n) if (n as usize) < 16 => 1 << 24 | n as u32,
        Color::Named(_) => 0,
        Color::Indexed(i) => 1 << 24 | i as u32,
        Color::Spec(Rgb { r, g, b }) => 2 << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32,
    }
}
fn row(t: &Term<Listener>, y: i32) -> Vec<Cell> {
    let r = &t.grid()[index::Line(y)];
    (0..t.columns()).map(|x| {
        let c = &r[Column(x)];
        let mut fl = c.flags; fl.remove(Flags::WRAPLINE);
        if fl.contains(Flags::LEADING_WIDE_CHAR_SPACER) { fl.remove(Flags::LEADING_WIDE_CHAR_SPACER) }
        let ch = if c.c == '\t' || c.c == '\0' { ' ' } else { c.c };
        Cell { c: ch, z: c.zerowidth().filter(|z| !z.is_empty()).map(|z| z.iter().collect::<String>().into()), s: Style { fg: colour(c.fg), bg: colour(c.bg), fl: fl.bits() } }
    }).collect()
}

pub struct Args { pub key: Vec<u8>, pub ip: std::net::IpAddr, pub cols: u16, pub rows: u16, pub cursor: u16, pub cmd: Vec<String> }

struct Pty { fd: AsyncFd<OwnedFd>, pid: i32 }
fn spawn(a: &Args) -> Result<(OwnedFd, i32)> {
    let ws = libc::winsize { ws_row: a.rows, ws_col: a.cols, ws_xpixel: 0, ws_ypixel: 0 };
    let shell = std::env::var("SHELL").unwrap_or("/bin/sh".into());
    let base = shell.rsplit('/').next().unwrap_or("sh");
    let argv: Vec<CString> = if a.cmd.is_empty() { vec![CString::new(format!("-{base}"))?] } else { vec![CString::new(base)?, c"-c".into(), CString::new(a.cmd.join(" "))?] };
    let (path, mut ptrs) = (CString::new(shell.clone())?, argv.iter().map(|s| s.as_ptr()).collect::<Vec<_>>()); ptrs.push(std::ptr::null());
    unsafe {
        std::env::set_var("TERM", "xterm-256color"); std::env::set_var("COLORTERM", "truecolor"); // still single-threaded
        if let Some(h) = std::env::var_os("HOME") { let _ = std::env::set_current_dir(h); }
        let mut m = 0; let pid = libc::forkpty(&mut m, std::ptr::null_mut(), std::ptr::null(), &ws);
        if pid < 0 { bail!("forkpty: {}", std::io::Error::last_os_error()) }
        if pid == 0 { libc::signal(libc::SIGHUP, libc::SIG_DFL); libc::signal(libc::SIGPIPE, libc::SIG_DFL); libc::execv(path.as_ptr(), ptrs.as_ptr()); libc::_exit(127) }
        libc::fcntl(m, libc::F_SETFL, libc::fcntl(m, libc::F_GETFL) | libc::O_NONBLOCK); libc::fcntl(m, libc::F_SETFD, libc::FD_CLOEXEC);
        Ok((OwnedFd::from_raw_fd(m), pid))
    }
}
impl Pty {
    /// Whether a shell is in the foreground: the login shell, or one started from it.
    fn shell(&self) -> bool {
        let front = unsafe { libc::tcgetpgrp(self.fd.as_raw_fd()) }; if front == self.pid { return true }
        std::fs::read_to_string(format!("/proc/{front}/comm")).is_ok_and(|c| ["bash", "fish", "zsh", "sh", "dash", "ksh", "nu"].contains(&c.trim()))
    }
    /// (echo shown, program reads key by key, shell in the foreground)
    fn state(&self) -> (bool, bool, bool) {
        unsafe {
            let mut t: libc::termios = std::mem::zeroed(); libc::tcgetattr(self.fd.as_raw_fd(), &mut t);
            let line = t.c_lflag & libc::ICANON != 0;
            (!(line && t.c_lflag & libc::ECHO == 0), !line, self.shell())
        }
    }
    fn resize(&self, cols: u16, rows: u16) { let ws = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 }; unsafe { libc::ioctl(self.fd.as_raw_fd(), libc::TIOCSWINSZ, &ws); } }
}

pub fn run(a: Args) -> Result<()> {
    let (fd, pid) = spawn(&a)?;
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?.block_on(session(a, fd, pid))
}

struct Client { n: usize, conn: Connection, tx: mpsc::Sender<ToClient>, lines_sent: u64, lines_have: u64, ready: bool }
struct Sent { id: u64, s: Arc<Screen>, at: Instant }

async fn session(a: Args, fd: OwnedFd, pid: i32) -> Result<()> {
    let (ep, cert) = net::listen(a.ip, 47433..=47533)?;
    println!("FSRSH {} {}", ep.local_addr()?, crate::hex(&cert)); // the caller reads this one line
    { use std::io::Write; std::io::stdout().flush()?; }
    unsafe { let n = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR); libc::dup2(n, 1); libc::dup2(n, 2); } // lets ssh finish

    let (mtx, mut mrx) = mpsc::channel::<Msg>(256);
    tokio::spawn(async move {
        let mut n = 0;
        while let Some(inc) = ep.accept().await {
            n += 1; let (id, key, m) = (n, a.key.clone(), mtx.clone());
            tokio::spawn(async move {
                let (conn, mut tx, mut rx) = tokio::time::timeout(ms(20_000), net::accept(inc, &key)).await??;
                let (otx, mut orx) = mpsc::channel::<ToClient>(64);
                m.send(Msg::Conn(conn.clone(), otx)).await?;
                tokio::spawn(async move { while let Some(x) = orx.recv().await { if net::send(&mut tx, &x).await.is_err() { break } } });
                let (m2, c2) = (m.clone(), conn.clone());
                tokio::spawn(async move { while let Ok(d) = c2.read_datagram().await { if let Ok(b) = <[u8; 8]>::try_from(&d[..]) { let _ = m2.send(Msg::Ack(id, u64::from_be_bytes(b))).await; } } });
                while let Ok(x) = net::recv::<ToServer>(&mut rx).await { m.send(Msg::From(id, x)).await?; }
                anyhow::Ok(())
            });
        }
    });

    let (etx, erx) = smpsc::channel();
    let mut term = Term::new(Config { scrolling_history: 20_000, ..Default::default() }, &Size(a.cols as usize, a.rows as usize), Listener(etx));
    let mut vt: Processor = Processor::new();
    vt.advance(&mut term, format!("\x1b[{};1H", a.cursor + 1).as_bytes()); // start where the user's cursor is, like ssh
    let pty = Pty { fd: unsafe { AsyncFd::register(fd)? }, pid };
    let (mut scrolled, mut keep) = (0u64, a.cursor as u64);
    let mut hist: VecDeque<Line> = VecDeque::new(); let mut hist_at = keep; // number of the first line held
    let (mut got, mut written) = (0u64, VecDeque::<(u64, Instant)>::new());  // input bytes received; written to the program, when
    let (mut wpos, mut acked) = (0u64, 0u64);
    let mut pending: VecDeque<u8> = VecDeque::new();
    let (started, mut prompt_ready) = (Instant::now(), false);
    let mut cl: Option<Client> = None; let mut conns = 0;
    let mut sent: VecDeque<Sent> = VecDeque::new(); let mut base: Option<(u64, Arc<Screen>)> = None;
    let (mut next_id, mut win, mut best, mut cut) = (1u64, 4.0f64, f64::MAX, Instant::now());
    let mut cur = Arc::new(Screen::blank(a.cols, a.rows)); let mut dirty_at: Option<Instant> = Some(Instant::now());
    let mut exit: Option<(i32, Instant)> = None; let mut alone = Instant::now(); let mut exit_told = false; let (mut entered, mut last_out, mut held) = (None::<Instant>, Instant::now(), false);
    let mut buf = vec![0u8; 65536];

    loop {
        tokio::task::yield_now().await;
        let mut news = false;
        let busy = dirty_at.is_some() || acked < wpos || !pending.is_empty() || !sent.is_empty() || exit.is_some() || vt.sync_bytes_count() > 0 || entered.is_some();
        tokio::select! {
            biased;
            m = mrx.recv() => match m {
                Some(Msg::Conn(conn, tx)) => {
                    conns += 1;
                    if let Some(o) = cl.take() { o.conn.close(2u8.into(), b"replaced") }
                    cl = Some(Client { n: conns, conn, tx, lines_sent: 0, lines_have: 0, ready: false });
                }
                Some(Msg::From(n, x)) => if cl.as_ref().is_some_and(|c| c.n == n) { match x {
                    ToServer::Hello { lines } => if let Some(c) = &mut cl {
                        c.lines_sent = lines; c.lines_have = c.lines_sent; c.ready = true;
                        let _ = c.tx.try_send(ToClient::Welcome { got }); sent.clear(); base = None; win = 4.0; best = f64::MAX; dirty_at.get_or_insert(Instant::now());
                    },
                    ToServer::Input { at, bytes } => if at <= got && at + bytes.len() as u64 > got { let new = &bytes[(got - at) as usize..]; got += new.len() as u64; pending.extend(new) },
                    ToServer::Resize { cols, rows } => if cols > 1 && rows > 1 && (cols as usize, rows as usize) != (term.columns(), term.screen_lines()) {
                        term.resize(Size(cols as usize, rows as usize)); pty.resize(cols, rows); keep = keep.min(scrolled); news = true;
                    },
                    ToServer::HaveLines(n) => if let Some(c) = &mut cl { c.lines_have = c.lines_have.max(n) },
                } },
                Some(Msg::Ack(n, id)) => if cl.as_ref().is_some_and(|c| c.n == n) {
                    if let Some(i) = sent.iter().position(|s| s.id == id) {
                        let s = &sent[i]; let took = s.at.elapsed().as_secs_f64(); best = best.min(took);
                        if took < best + 0.1 { win = (win + 2.0 / win).min(64.0) } else if cut.elapsed().as_secs_f64() > took { win = (win / 2.0).max(1.0); cut = Instant::now() }
                        base = Some((id, s.s.clone())); sent.drain(..=i);
                    }
                },
                None => break,
            },
            r = pty.fd.readable(), if exit.is_none() => {
                let mut g = r?;
                match g.try_io(|f| { let n = unsafe { libc::read(f.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) }; if n < 0 { Err(std::io::Error::last_os_error()) } else { Ok(n as usize) } }) {
                    Ok(Ok(n)) if n > 0 => {
                        for part in buf[..n].chunks(8192) { vt.advance(&mut term, part); harvest(&mut term, &mut scrolled, keep, &mut hist, &mut hist_at) }
                        news = true;
                    }
                    Err(_) => {}
                    _ => { let mut st = 0; for _ in 0..100 { if unsafe { libc::waitpid(pid, &mut st, libc::WNOHANG) } == pid { break } tokio::time::sleep(ms(10)).await }
                        exit = Some((if libc::WIFEXITED(st) { libc::WEXITSTATUS(st) } else { 128 + libc::WTERMSIG(st) }, Instant::now())); news = true }
                }
            }
            _ = tokio::time::sleep(if busy { ms(2) } else { ms(500) }) => {}
        }
        // A program that never finishes its synchronized update is shown anyway.
        if vt.sync_bytes_count() > 0 && vt.sync_timeout().sync_timeout().is_some_and(|t| t <= Instant::now()) { vt.stop_sync(&mut term); harvest(&mut term, &mut scrolled, keep, &mut hist, &mut hist_at); news = true }
        while let Ok(e) = erx.try_recv() {
            let say = |m| if let Some(c) = &cl { let _ = c.tx.try_send(m); };
            match e {
                Event::PtyWrite(s) => { write(&pty, s.as_bytes()); }
                Event::TextAreaSizeRequest(f) => { write(&pty, f(WindowSize { num_lines: term.screen_lines() as u16, num_cols: term.columns() as u16, cell_width: 8, cell_height: 16 }).as_bytes()); }
                Event::Title(t) => say(ToClient::Title(t)), Event::Bell => say(ToClient::Bell), Event::ClipboardStore(_, t) => say(ToClient::Clip(t)),
                _ => {}
            }
        }
        let (echo, keywise, shell) = pty.state();
        // Text typed while connecting waits until the shell reads keys, or it would be shown twice.
        prompt_ready |= keywise || started.elapsed() > ms(1500);
        let before = wpos; // output read above can only answer keys written in earlier rounds
        if prompt_ready && !pending.is_empty() {
            let (n, now) = (write(&pty, pending.make_contiguous()), Instant::now());
            if n > 0 { if pending.iter().take(n).any(|b| *b == b'\r') { entered = Some(now) } pending.drain(..n); wpos += n as u64; written.push_back((wpos, now)) }
        }
        // Pair keys with the screen that shows them: once the program answered, or after a short wait.
        if news { last_out = Instant::now() }
        // After Enter, the line break comes first and the prompt a moment later. Show them together.
        let settling = entered.is_some_and(|e| e.elapsed() < ECHO_WAIT && last_out.elapsed() < ms(if shell { 15 } else { 5 }));
        if settling { held |= news; continue }
        let news = news | std::mem::take(&mut held); entered = None;
        if news && vt.sync_bytes_count() == 0 { acked = acked.max(before) }
        while written.front().is_some_and(|w| w.1.elapsed() > ECHO_WAIT) { acked = acked.max(written.pop_front().unwrap().0) }
        while written.front().is_some_and(|w| w.0 <= acked) { written.pop_front(); }

        if news || acked != cur.m.ack || echo != cur.m.echo || shell != cur.m.shell {
            let s = snapshot(&term, &cur, Meta { ack: acked, scrolled, keep, echo, shell, ..Default::default() }, &mut keep, news);
            if s != *cur { cur = Arc::new(s); dirty_at.get_or_insert(Instant::now()); }
        }
        let Some(c) = &mut cl else { if alone.elapsed() > ORPHAN { unsafe { libc::kill(-pid, libc::SIGHUP) }; break } if exit.is_some_and(|e| e.1.elapsed() > ms(30_000)) { break } continue };
        if c.conn.close_reason().is_some() { cl = None; alone = Instant::now(); sent.clear(); base = None; continue }
        if !c.ready { continue }

        // Scrollback, in order, only as fast as the client confirms it.
        while c.lines_sent < hist_at + hist.len() as u64 && c.lines_sent < c.lines_have + LINES_AHEAD {
            let at = c.lines_sent.max(hist_at); let skipped = at - c.lines_sent.max(keep).min(at); let i = (at - hist_at) as usize;
            let lines: Vec<Line> = hist.range(i..(i + 100).min(hist.len())).cloned().collect(); let n = lines.len() as u64;
            if c.tx.try_send(ToClient::Lines { at, skipped, lines, cols: cur.m.cols }).is_err() { break }
            c.lines_sent = at + n;
        }
        // Screens: always the newest, never more on their way than the link takes without a queue.
        let retry = c.conn.rtt() * 3 / 2 + ms(100);
        let lost = sent.back().is_some_and(|s| s.at.elapsed() > retry);
        let flying = sent.iter().filter(|s| s.at.elapsed() < retry).count();
        let shown = sent.back().map(|s| &s.s).or(base.as_ref().map(|b| &b.1));
        let due = shown.is_none_or(|s| **s != *cur);
        if !due && sent.is_empty() { dirty_at = None }
        if (due && dirty_at.is_none_or(|d| d.elapsed() >= ms(2)) && flying < win as usize) || lost {
            let id = next_id; next_id += 1;
            let f = screen::diff(id, base.as_ref().map_or(0, |b| b.0), base.as_ref().map(|b| &*b.1), &cur);
            let b = pack(&f);
            if c.conn.max_datagram_size().is_some_and(|m| b.len() <= m) { let _ = c.conn.send_datagram(b.into()); }
            else { let conn = c.conn.clone(); tokio::spawn(async move { let mut u = conn.open_uni().await?; u.set_priority(1)?; u.write_all(&b).await?; u.finish()?; anyhow::Ok(()) }); }
            sent.push_back(Sent { id, s: cur.clone(), at: Instant::now() }); if sent.len() > 200 { sent.pop_front(); }
            dirty_at = None;
        }
        if let Some((code, at)) = exit {
            let done = base.as_ref().is_some_and(|b| *b.1 == *cur) && (hist.is_empty() || c.lines_have >= hist_at + hist.len() as u64);
            if !exit_told && (done || at.elapsed() > ms(10_000)) { exit_told = c.tx.try_send(ToClient::Exit(code)).is_ok(); }
            if at.elapsed() > ms(30_000) { break }
        }
    }
    Ok(())
}
fn write(p: &Pty, b: &[u8]) -> usize { unsafe { libc::write(p.fd.as_raw_fd(), b.as_ptr().cast(), b.len()).max(0) as usize } }

/// Takes the lines that just scrolled off out of the emulator.
fn harvest(t: &mut Term<Listener>, scrolled: &mut u64, keep: u64, hist: &mut VecDeque<Line>, at: &mut u64) {
    if t.mode().contains(TermMode::ALT_SCREEN) { return }
    let n = t.grid().history_size(); if n == 0 { return }
    for i in (1..=n as i32).rev() {
        if *scrolled >= keep { if hist.is_empty() { *at = *scrolled } let r = row(t, -i); hist.push_back(encode(None, &r[..used(&r)])); if hist.len() > KEEP_LINES { hist.pop_front(); *at += 1 } }
        *scrolled += 1;
    }
    t.grid_mut().clear_history();
}
fn snapshot(t: &Term<Listener>, old: &Screen, mut m: Meta, keep: &mut u64, fresh: bool) -> Screen {
    let (md, st) = (*t.mode(), t.cursor_style()); let p = t.grid().cursor.point;
    m.alt = md.contains(TermMode::ALT_SCREEN); m.cols = t.columns() as u16; m.rows = t.screen_lines() as u16;
    m.cy = p.line.0.max(0) as u16; m.cx = p.column.0 as u16; m.modes = md.bits();
    m.shape = match st.shape { CursorShape::Block => 2, CursorShape::Underline => 4, CursorShape::Beam => 6, _ => 2 } - st.blinking as u8;
    if !fresh { m.keep = *keep; return Screen { m, rows: old.rows.clone() } }
    let rows: Vec<Row> = (0..m.rows as i32).map(|y| { let r = row(t, y); match old.rows.get(y as usize) { Some(o) if **o == r => o.clone(), _ => Arc::new(r) } }).collect();
    // The program moved into the part of the screen that was the user's: from now on it owns it.
    let mine = keep.saturating_sub(m.scrolled) as usize;
    if !m.alt && mine > 0 && ((m.cy as usize) < mine || rows.iter().take(mine).any(|r| used(r) > 0)) { *keep = m.scrolled }
    m.keep = *keep;
    Screen { m, rows }
}
