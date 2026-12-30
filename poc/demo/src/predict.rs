//! Replay prediction: take the newest confirmed screen and replay every keystroke it does not contain yet.
use crate::screen::{Cell, DIM, Row, SPACER, Screen, Style, WIDE, used};
use std::{collections::{HashMap, VecDeque}, sync::Arc, time::Instant};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key { Char(char), Back, Left, Right, Enter, Neutral, /// Moves somewhere we cannot foresee; true if a shell then has the cursor at the end of the line.
    Jump(bool), Other }
#[derive(Clone, Copy, Debug)]
struct Token { end: u64, key: Key, at: Instant }

/// The line being typed, as far as we know it from our own keystrokes.
#[derive(Clone, Copy, Debug)]
struct Edit { len: usize, pos: usize, known: bool }
const FRESH: Edit = Edit { len: 0, pos: 0, known: true };
impl Edit {
    fn key(&mut self, k: Key) {
        match k {
            Key::Char(_) => { self.len += 1; self.pos += 1 }
            Key::Back if self.pos > 0 => { self.len -= 1; self.pos -= 1 }
            Key::Left if self.pos > 0 => self.pos -= 1,
            Key::Right if self.pos < self.len => self.pos += 1,
            Key::Enter => *self = FRESH,
            Key::Neutral => {}
            Key::Back | Key::Left | Key::Right | Key::Jump(_) | Key::Other => self.known = false,
        }
    }
}
/// How Enter behaves in the current full-screen editor, learned by watching it.
#[derive(Clone, Copy, Debug)]
struct Break { indent: bool, edge: usize, floor: usize } // floor: last row of the text area
fn indent(r: &[Cell]) -> usize { r.iter().position(|c| !c.blank()).unwrap_or(0) }
/// Text runs until a gap of two spaces; beyond it is something else, like a right-hand prompt.
fn run_end(r: &[Cell], x: usize) -> usize { let w = r.len(); (x..w).find(|&i| (i..w.min(i + 2)).all(|j| r[j].c == ' ')).unwrap_or(w) }
/// What the shell's prompt looks like, learned from earlier ones: fish and others use several rows.
struct Prompt { rows: Vec<Row>, x: usize }

pub struct Predictor {
    keys: VecDeque<Token>, pub end: u64, esc: Vec<u8>, utf: Vec<u8>, paste: bool,
    line: Edit,                       // state of the line at the confirmed screen
    loose: Option<bool>,              // the line changed in a way we did not foresee: read it off the screen. true: cursor at its end
    brk: Option<Break>,
    prompt: Option<Prompt>, height: Option<usize>, first_height: Option<usize>, last_line: Option<u64>, line_no: u64, seen_no: u64,
    confident: bool, guarded: bool, text: String, pub off: bool,
    first: HashMap<u64, (u64, usize)>, // where each predicted letter was first shown
    pub delays: Vec<f32>, pub jumped: usize, pub wrong: usize, pub judged: usize, waiting: VecDeque<(u64, Instant)>,
}
/// Commands that may ask for a password. Until the prompt is back, nothing typed after them is guessed.
fn asks(line: &str) -> bool { ["sudo", "passwd", "ssh", "su ", "login", "doas", "gpg", "read -s", "mysql", "psql", "vault"].iter().any(|w| line.contains(w)) }
pub struct View { pub rows: Vec<Row>, pub cy: usize, pub cx: usize }

impl Predictor {
    pub fn new(off: bool) -> Self {
        Predictor { keys: VecDeque::new(), end: 0, esc: vec![], utf: vec![], paste: false, line: FRESH, loose: None, brk: None, prompt: None, height: None, first_height: None, last_line: None, line_no: 0, seen_no: u64::MAX, confident: true, guarded: false, text: String::new(), off,
            first: HashMap::new(), delays: vec![], jumped: 0, wrong: 0, judged: 0, waiting: VecDeque::new() }
    }
    fn push(&mut self, key: Key) {
        let at = Instant::now(); self.keys.push_back(Token { end: self.end, key, at });
        if matches!(key, Key::Char(_)) { self.waiting.push_back((self.end, at)) }
    }
    pub fn typed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.end += 1;
            if !self.esc.is_empty() {
                self.esc.push(b);
                let done = match self.esc.get(1) { Some(b'[') => self.esc.len() > 2 && (0x40..=0x7e).contains(&b), Some(b'O') => self.esc.len() > 2, _ => true };
                if done || self.esc.len() > 64 {
                    let k = match &self.esc[..] {
                        b"\x1b[D" | b"\x1bOD" => Key::Left, b"\x1b[C" | b"\x1bOC" => Key::Right,
                        b"\x1b[A" | b"\x1bOA" | b"\x1b[B" | b"\x1bOB" | b"\x1b[F" | b"\x1bOF" | b"\x1b[4~" => Key::Jump(true),
                        b"\x1b[H" | b"\x1bOH" | b"\x1b[1~" | b"\x1b[3~" | b"\x1b[5~" | b"\x1b[6~" | b"\x1b[1;5C" | b"\x1b[1;5D" => Key::Jump(false),
                        b"\x1b[200~" => { self.paste = true; Key::Neutral } b"\x1b[201~" => { self.paste = false; Key::Neutral }
                        b"\x1b[I" | b"\x1b[O" => Key::Neutral, [0x1b, b'[', b'<', ..] => Key::Neutral, // focus and mouse
                        _ => Key::Other };
                    self.esc.clear(); self.push(k);
                }
                continue;
            }
            match b {
                0x1b => self.esc.push(b),
                b'\r' => self.push(if self.paste { Key::Other } else { Key::Enter }),
                0x7f => self.push(Key::Back),
                b'\t' | 0x05 | 0x0b | 0x0e | 0x10 => self.push(Key::Jump(true)), // Tab, and Ctrl-E K N P
                0..0x20 => self.push(Key::Other),
                _ => { self.utf.push(b);
                    match std::str::from_utf8(&self.utf) { Ok(s) => { let c = s.chars().next().unwrap(); self.utf.clear(); self.push(if c.width().unwrap_or(0) > 0 { Key::Char(c) } else { Key::Other }) } Err(e) if e.error_len().is_some() => { self.utf.clear(); self.push(Key::Other) } _ => {} } }
            }
        }
    }
    /// An escape key on its own never gets a second byte: call when input pauses.
    pub fn pause(&mut self) { if !self.esc.is_empty() { self.esc.clear(); self.push(Key::Other) } }

    /// The row starts with the prompt we know.
    fn at_prompt(&self, s: &Screen) -> Option<usize> {
        let p = self.prompt.as_ref()?; let (last, row) = (p.rows.last()?, s.rows.get(s.m.cy as usize)?);
        (s.m.cx as usize >= p.x && (0..p.x).all(|i| row.get(i).map(|c| c.c) == last.get(i).map(|c| c.c))).then_some(p.x)
    }
    /// The line being edited: from our keystrokes if we know them all, otherwise from the screen.
    fn line(&self, s: &Screen) -> Edit {
        let at_end = match self.loose { _ if s.m.alt => false, None => return self.line, Some(e) => e };
        let (Some(r), x) = (s.rows.get(s.m.cy as usize), s.m.cx as usize) else { return self.line };
        let pos = if s.m.alt { x } else if s.m.shell { self.at_prompt(s).map_or(0, |p| x - p) } else { 0 };
        Edit { pos, len: if at_end { pos } else { pos + run_end(r, x).saturating_sub(x) }, known: true }
    }

    /// Replays unconfirmed keys on `s`. Returns the screen to show and where each letter went.
    fn replay(&self, s: &Screen, upto: u64) -> (View, Vec<(u64, u64, usize, char)>, bool) {
        let mut v = View { rows: s.rows.clone(), cy: s.m.cy as usize, cx: s.m.cx as usize };
        let (mut line, mut at, w, mut up, mut entered) = (self.line(s), vec![], s.m.cols as usize, 0u64, false);
        if !s.m.echo || w == 0 || v.cy >= v.rows.len() { return (v, at, entered) }
        let keys: Vec<&Token> = self.keys.iter().filter(|t| t.end > s.m.ack && t.end <= upto).collect();
        for (i, t) in keys.iter().enumerate() {
            match t.key {
                Key::Neutral => {}
                Key::Char(c) => {
                    let cw = c.width().unwrap_or(1); if v.cx + cw >= w { break } // wrapping is the program's business
                    let r = Arc::make_mut(&mut v.rows[v.cy]); let x = v.cx;
                    let style = if line.pos > 0 && x > 0 && !r[x - 1].blank() { let mut s = r[x - 1].s; s.fl &= !(WIDE | SPACER | DIM); s } else { Style::default() };
                    let end = run_end(r, x);
                    if line.pos == line.len { if r[x].c != c { for cell in &mut r[x..end] { *cell = Cell::default() } } } // at the end: what follows is a suggestion
                    else if end + cw <= w { r[x..end + cw].rotate_right(cw) }
                    let fl = if cw == 2 { WIDE } else { 0 };
                    r[x] = Cell { c, z: None, s: Style { fl: style.fl | fl, ..style } };
                    if cw == 2 { r[x + 1] = Cell { c: ' ', z: None, s: Style { fl: style.fl | SPACER, ..style } } }
                    at.push((t.end, s.m.scrolled + up + v.cy as u64, x, c)); v.cx += cw;
                }
                Key::Back if line.pos > 0 && v.cx > 0 => {
                    let r = Arc::make_mut(&mut v.rows[v.cy]); let cw = if r[v.cx - 1].s.fl & SPACER != 0 && v.cx > 1 { 2 } else { 1 }; let x = v.cx - cw;
                    if line.pos == line.len { for c in &mut r[x..] { *c = Cell::default() } }
                    else { let end = run_end(r, v.cx); r[x..end].rotate_left(cw); for c in &mut r[end - cw..end] { *c = Cell::default() } }
                    v.cx = x;
                }
                Key::Left if line.pos > 0 && v.cx > 0 => v.cx -= if v.rows[v.cy][v.cx - 1].s.fl & SPACER != 0 { 2 } else { 1 },
                Key::Right if line.pos < line.len => v.cx += if v.rows[v.cy][v.cx].s.fl & WIDE != 0 { 2 } else { 1 },
                // At the end of the line, with text after the cursor: that is the shell's suggestion, and this key accepts it.
                Key::Right if s.m.shell && !s.m.alt && !v.rows[v.cy][v.cx].blank() => {
                    let end = run_end(&v.rows[v.cy], v.cx); if end + 1 >= w { break }
                    let n = end - v.cx; line.len += n; line.pos += n; v.cx = end; continue;
                }
                Key::Enter if s.m.alt => {
                    let Some(b) = self.brk else { break }; if v.cy >= b.floor || b.floor >= v.rows.len() { break }
                    let x = if b.indent { indent(&v.rows[v.cy]) } else { b.edge }; let from = v.cx;
                    let mut new = vec![Cell::default(); w]; let rest = Arc::make_mut(&mut v.rows[v.cy]);
                    let n = used(rest).saturating_sub(from); if x + n >= w { break }
                    for i in 0..n { new[x + i] = std::mem::take(&mut rest[from + i]) }
                    v.rows.remove(b.floor); v.rows.insert(v.cy + 1, Arc::new(new));
                    v.cy += 1; v.cx = x; line = Edit { pos: x, len: x + n, known: true }; continue;
                }
                Key::Enter => {
                    entered = true;
                    let text: String = v.rows[v.cy].iter().map(|c| c.c).collect();
                    let secret = asks(&text);
                    let more = keys[i + 1..].iter().any(|t| matches!(t.key, Key::Char(_)));
                    if !s.m.shell { break }
                    let (Some(p), Some(h), false, true) = (&self.prompt, self.height.or(self.first_height), secret, more) else {
                        // Only show that Enter was taken: the cursor goes to the next line, where the output will start.
                        if v.rows.get(v.cy + 1).is_some_and(|r| used(r) > 0) { break }
                        if line.pos == line.len { let x = v.cx; let r = Arc::make_mut(&mut v.rows[v.cy]); let end = run_end(r, x); for c in &mut r[x..end] { *c = Cell::default() } }
                        if v.cy + 1 == v.rows.len() { v.rows.remove(0); v.rows.push(Arc::new(vec![Cell::default(); w])) } else { v.cy += 1 }
                        v.cx = 0; break
                    };
                    for k in 0..h {
                        v.cy += 1;
                        if v.cy == v.rows.len() { v.rows.remove(0); v.rows.push(Arc::new(vec![Cell::default(); w])); v.cy -= 1; up += 1 }
                        let above = h - 1 - k;
                        let mut r = if above < p.rows.len() { (*p.rows[p.rows.len() - 1 - above]).clone() } else { vec![] };
                        r.resize(w, Cell::default()); for c in &mut r { if !c.blank() { c.s.fl |= DIM } } // faint until confirmed
                        v.rows[v.cy] = Arc::new(r);
                    }
                    v.cx = p.x;
                }
                _ => break, // anything we cannot foresee: wait for the server
            }
            line.key(t.key);
            if !line.known { break }
        }
        (v, at, entered)
    }

    /// A new confirmed screen arrived.
    pub fn confirm(&mut self, old: &Screen, new: &Screen) {
        if old.m.alt != new.m.alt { self.confident = !new.m.alt; self.brk = None; self.loose = None }
        self.learn_break(old, new);
        // Would we have guessed this screen? Then the program echoes, and guessing is worth it.
        if new.m.ack > old.m.ack && !self.off {
            let (_, at, entered) = self.replay(old, new.m.ack);
            let ok = |&(_, y, x, c): &(u64, u64, usize, char)| y.checked_sub(new.m.scrolled).and_then(|y| new.rows.get(y as usize)).and_then(|r| r.get(x)).is_some_and(|k| k.c == c);
            if !entered && let Some(last) = at.last() { self.confident = ok(last) }
            for a in &at { if self.first.contains_key(&a.0) { self.judged += 1; if !entered && !ok(a) { self.wrong += 1 } } }
        }
        while self.keys.front().is_some_and(|t| t.end <= new.m.ack) {
            let k = self.keys.pop_front().unwrap(); self.first.remove(&k.end);
            match k.key {
                Key::Char(c) => self.text.push(c),
                Key::Enter => {
                    self.line_no += 1;
                    let near = old.rows.iter().take(old.m.cy as usize + 1).rev().take(2).any(|r| asks(&r.iter().map(|c| c.c).collect::<String>()));
                    self.guarded = asks(&self.text) || near; self.text.clear();
                }
                _ => {}
            }
            if k.key == Key::Other && new.m.alt { self.confident = false } // vim may have left insert mode
            match k.key {
                Key::Enter => { self.line = FRESH; self.loose = None }
                Key::Jump(end) => self.loose = Some(end),
                Key::Left if self.loose.is_some() => self.loose = Some(false),
                _ if self.loose.is_some() => {}
                k => { self.line.key(k); if !self.line.known { self.loose = Some(k == Key::Right) } }
            }
        }
        if self.guarded && new.m.shell && new.m.echo && let Some(p) = &self.prompt && let Some(last) = p.rows.last() {
            let row = &new.rows[(new.m.cy as usize).min(new.rows.len() - 1)];
            if p.x > 0 && new.m.cx as usize == p.x && (0..p.x).all(|i| row.get(i).map(|c| c.c) == last.get(i).map(|c| c.c)) { self.guarded = false }
        }
        // Learn the prompt from a line whose first letters are confirmed where we expect them.
        let (y, x, l) = (new.m.cy as usize, new.m.cx as usize, self.line);
        if new.m.shell && !new.m.alt && self.loose.is_none() && l.known && l.pos == l.len && l.len > 0 && x >= l.len && self.seen_no != self.line_no && self.confident {
            let abs = new.m.scrolled + y as u64;
            if let Some(p) = self.last_line && abs > p { let d = (abs - p) as usize; if d < 12 { self.height = Some(self.height.map_or(d, |h| h.min(d))) } }
            self.last_line = Some(abs); self.seen_no = self.line_no;
            // Until two prompts are known, guess the height: the rows directly above that belong to the same block.
            if self.height.is_none() {
                let mine = new.m.keep.saturating_sub(new.m.scrolled) as usize;
                let up = (mine..y).rev().take_while(|&r| used(&new.rows[r]) > 0).count();
                self.first_height = Some(if up <= 2 { up + 1 + (y > mine + up && used(&new.rows[y - up - 1]) == 0) as usize } else { 1 });
            }
            let h = self.height.or(self.first_height).unwrap_or(1).min(y + 1); let px = x - l.len;
            let mut rows: Vec<Row> = new.rows[y + 1 - h..=y].to_vec();
            if let Some(r) = rows.last_mut() { let u = used(r); for c in &mut Arc::make_mut(r)[px.min(u)..] { *c = Cell::default() } }
            self.prompt = Some(Prompt { rows, x: px });
        }
    }

    /// Watches what one Enter does in an editor: where the cursor lands and which rows move down.
    fn learn_break(&mut self, old: &Screen, new: &Screen) {
        if !(old.m.alt && new.m.alt) || old.rows.len() != new.rows.len() { return }
        let mut keys = self.keys.iter().filter(|t| t.end <= new.m.ack && t.key != Key::Neutral).map(|t| t.key).skip_while(|k| matches!(k, Key::Char(_) | Key::Back));
        if keys.next() != Some(Key::Enter) { return }
        let mut after = 0; for k in keys { let Key::Char(c) = k else { return }; after += c.width().unwrap_or(1) }
        let (y, x) = (old.m.cy as usize, (new.m.cx as usize).checked_sub(after));
        let (Some(x), true) = (x, new.m.cy as usize == y + 1) else { self.brk = None; return };
        let floor = (y + 2..new.rows.len()).take_while(|&r| new.rows[r] == old.rows[r - 1]).last();
        let ind = indent(&old.rows[y]);
        self.brk = floor.map(|floor| Break { indent: x > 0 && x == ind, edge: x, floor });
    }

    pub fn view(&mut self, s: &Screen) -> View {
        if self.off || self.guarded || !self.confident { let v = View { rows: s.rows.clone(), cy: s.m.cy as usize, cx: s.m.cx as usize }; self.time(s.m.ack, &[]); return v }
        let (v, at, _) = self.replay(s, u64::MAX);
        for &(k, y, x, _) in &at { match self.first.get(&k) { Some(p) if *p != (y, x) => { self.jumped += 1; self.first.insert(k, (y, x)); } None => { self.first.insert(k, (y, x)); } _ => {} } }
        let shown: Vec<u64> = at.iter().map(|a| a.0).collect(); self.time(s.m.ack, &shown); v
    }
    /// Notes how long each letter took to appear, guessed or confirmed.
    fn time(&mut self, ack: u64, shown: &[u64]) {
        let d = &mut self.delays;
        self.waiting.retain(|(k, t)| { let seen = *k <= ack || shown.contains(k); if seen { d.push(t.elapsed().as_secs_f32() * 1e3) } !seen });
    }
    pub fn oldest(&self) -> Option<Instant> { self.keys.front().map(|t| t.at) }
}
