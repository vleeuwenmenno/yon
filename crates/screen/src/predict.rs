//! Instant typing: shows keystrokes before the server has answered them.
//!
//! Every screen says which keystrokes it contains. We take the newest one and replay the rest on
//! top. Each new screen starts from the truth again, so a wrong guess never lasts.
//!
//! Safety first: nothing is guessed when the program hides what is typed, and nothing typed after
//! a command that may ask for a password is guessed until the prompt is back. A program that reads
//! key by key does not tell which it does, so it has to show a letter before we guess any.

use crate::screen::{Cell, Flags, Modes, Row, Screen, Style, blank_row, used};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

/// Commands that may ask for a password.
const ASKS_PASSWORD: [&str; 14] = ["sudo", "passwd", "ssh", "su ", "login", "doas", "gpg", "read -s", "mysql", "psql", "vault", "pass ", "cryptsetup", "kinit"];
/// Tallest prompt we recognise.
const MAX_PROMPT: usize = 12;
/// Letters whose delay is remembered.
const MAX_DELAYS: usize = 1000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Char(char),
    Backspace,
    Left,
    Right,
    Enter,
    /// Changes nothing on the screen, such as a focus report.
    Nothing,
    /// Moves the cursor somewhere we cannot foresee. True if a shell then has it at the end of
    /// the line, as after Tab.
    Jump(bool),
    /// Anything else.
    Unknown,
}

struct Pressed {
    /// Position in the input after this key.
    end: u64,
    key: Key,
    at: Instant,
}

/// The line being typed: its length and the cursor's place in it.
#[derive(Clone, Copy, Debug, Default)]
struct Edit {
    len: usize,
    pos: usize,
}

impl Edit {
    /// Follows a key. False if we no longer know the line.
    fn follow(&mut self, key: Key) -> bool {
        match key {
            Key::Char(_) => (self.len, self.pos) = (self.len + 1, self.pos + 1),
            Key::Backspace if self.pos > 0 => (self.len, self.pos) = (self.len - 1, self.pos - 1),
            Key::Left if self.pos > 0 => self.pos -= 1,
            Key::Right if self.pos < self.len => self.pos += 1,
            Key::Enter => *self = Self::default(),
            Key::Nothing => {}
            _ => return false,
        }
        true
    }
    fn at_end(self) -> bool {
        self.pos == self.len
    }
}

/// How we know the line.
#[derive(Clone, Copy, Debug)]
enum Known {
    /// From every key since Enter.
    Typed(Edit),
    /// We lost track, so read it off the screen. True if the cursor is at its end.
    OnScreen(bool),
}

/// The shell's prompt, learned from earlier ones. It can be several rows high.
struct Prompt {
    rows: Vec<Row>,
    /// Where typing starts on the last row.
    x: usize,
}

/// What Enter does in the current full-screen editor, learned by watching it once.
#[derive(Clone, Copy)]
struct LineBreak {
    indents: bool,
    left: usize,
    /// Last row of the text; a status bar may follow.
    bottom: usize,
}

/// A letter we guessed.
struct Guess {
    end: u64,
    /// Row, counted from the start of the session.
    line: u64,
    x: usize,
    c: char,
}

/// What unanswered keys would do to a screen.
struct Replay {
    view: View,
    /// The letters placed.
    guesses: Vec<Guess>,
    /// Went past Enter in a shell.
    past_enter: bool,
    /// Every key did something we understand.
    followed: bool,
}

/// The screen to show.
pub struct View {
    /// Its rows.
    pub rows: Vec<Row>,
    /// Cursor row.
    pub cy: usize,
    /// Cursor column.
    pub cx: usize,
}

impl View {
    /// The screen as the server sent it.
    pub fn exact(screen: &Screen) -> Self {
        Self { rows: screen.rows.clone(), cy: screen.meta.cy.into(), cx: screen.meta.cx.into() }
    }
    /// Moves to the next row, scrolling at the bottom. Returns how many lines scrolled off.
    fn next_row(&mut self) -> u64 {
        if self.cy + 1 < self.rows.len() {
            self.cy += 1;
            return 0;
        }
        let row = blank_row(self.rows[0].len());
        self.rows.remove(0);
        self.rows.push(row);
        1
    }
}

/// How well prediction does. Numbers only, never content.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Counters {
    /// Letters guessed and since confirmed.
    pub guessed: u64,
    /// Of those, letters that turned out to be different.
    pub wrong: u64,
    /// Guessed letters that moved to another place.
    pub moved: u64,
}

/// The client's guesses about what the server will show.
pub struct Predictor {
    enabled: bool,
    input: KeyParser,
    /// Keys the server has not answered.
    keys: VecDeque<Pressed>,
    known: Known,
    /// What is typed here is shown: by the kernel, by a shell at its prompt, or by a program that
    /// did so for the last letter.
    trusted: bool,
    /// A password question may be coming.
    guarded: bool,
    /// Letters confirmed since the last Enter.
    typed: String,
    prompt: Option<Prompt>,
    /// Rows from one prompt to the next, measured, and a first guess until then.
    height: Option<usize>,
    first_height: usize,
    /// Row of the last prompt, and how many times Enter was pressed; learned once per prompt.
    last_prompt: Option<u64>,
    enters: u64,
    learned_at: Option<u64>,
    line_break: Option<LineBreak>,
    shown: HashMap<u64, (u64, usize)>,
    unseen: VecDeque<(u64, Instant)>,
    delays: VecDeque<Duration>,
    counters: Counters,
}

impl Predictor {
    /// If not `enabled`, only measures.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            input: KeyParser::default(),
            keys: VecDeque::new(),
            known: Known::Typed(Edit::default()),
            trusted: true,
            guarded: false,
            typed: String::new(),
            prompt: None,
            height: None,
            first_height: 1,
            last_prompt: None,
            enters: 0,
            learned_at: None,
            line_break: None,
            shown: HashMap::new(),
            unseen: VecDeque::new(),
            delays: VecDeque::new(),
            counters: Counters::default(),
        }
    }

    /// Bytes from the keyboard, in the order in which they are sent.
    pub fn typed(&mut self, bytes: &[u8], now: Instant) {
        for &byte in bytes {
            let key = self.input.byte(byte);
            self.press(key, now);
        }
    }

    /// No input followed: a lone Escape was the Escape key, not the start of a sequence.
    pub fn paused(&mut self, now: Instant) {
        let key = self.input.pause();
        self.press(key, now);
    }

    fn press(&mut self, key: Option<Key>, at: Instant) {
        let Some(key) = key else { return };
        let end = self.input.position;
        self.keys.push_back(Pressed { end, key, at });
        if matches!(key, Key::Char(_)) {
            self.unseen.push_back((end, at));
        }
    }

    /// Since when the server owes us an answer.
    pub fn waiting_since(&self) -> Option<Instant> {
        self.keys.front().map(|k| k.at)
    }

    /// How well it goes.
    pub fn counters(&self) -> Counters {
        self.counters
    }

    /// Time from key press to letter on the screen, for recent letters.
    pub fn delays(&self) -> impl Iterator<Item = Duration> + '_ {
        self.delays.iter().copied()
    }

    /// The server sent `new`, where we had `old`. Checks our guesses and learns from it.
    pub fn confirmed(&mut self, old: &Screen, new: &Screen) {
        if old.meta.alt != new.meta.alt {
            self.line_break = None;
            self.known = Known::Typed(Edit::default());
        }
        if self.enabled {
            if new.meta.seen > old.meta.seen {
                self.learn_line_break(old, new);
            }
            self.judge(old, new);
        }
        self.take_answered(old, new);
        // A fixed-length answer may have ended without Enter. Do not learn it as part of the prompt.
        if new.meta.shell && new.meta.echo && !new.meta.alt && self.prompt_on(new).is_some_and(|x| x > 0 && x == usize::from(new.meta.cx)) {
            self.guarded = false;
            if used(&new.rows[usize::from(new.meta.cy)]) <= usize::from(new.meta.cx) {
                self.known = Known::Typed(Edit::default());
                self.typed.clear();
            }
        } else {
            self.learn_prompt(new);
        }
    }

    /// Would we have guessed this screen? Then the program shows what is typed.
    fn judge(&mut self, old: &Screen, new: &Screen) {
        let Replay { view, guesses, past_enter, followed } = self.replay(old, new.meta.seen);
        let is_right = |g: &Guess| {
            let y = g.line.checked_sub(new.meta.scrolled).and_then(|y| usize::try_from(y).ok());
            y.and_then(|y| new.rows.get(y)).and_then(|r| r.get(g.x)).is_some_and(|cell| cell.c == g.c)
        };
        let program = |s: &Screen| (s.meta.alt, s.meta.shell, s.meta.echo, s.meta.modes.has(Modes::READS_KEYS));
        let line = new.meta.scrolled + u64::from(new.meta.cy);
        let went_on = !followed || guesses.last().is_some_and(|g| g.line != line) || program(old) != program(new);
        self.trusted = match guesses.last() {
            // Another question may be open now, one that hides the answer.
            _ if went_on => self.is_shown_at_first(new),
            Some(last) if !is_right(last) => false,
            _ if view.cx != usize::from(new.meta.cx) || view.cy != usize::from(new.meta.cy) => self.is_shown_at_first(new),
            // A space or an asterisk may stand for a hidden letter.
            Some(last) if last.c.is_alphanumeric() => true,
            _ => self.trusted,
        };
        for guess in guesses.iter().filter(|g| self.shown.contains_key(&g.end)) {
            self.counters.guessed += 1;
            self.counters.wrong += u64::from(!past_enter && !is_right(guess));
        }
    }

    /// Whether what is typed will be shown, before this program has shown any.
    fn is_shown_at_first(&self, screen: &Screen) -> bool {
        !screen.meta.alt && (!screen.meta.modes.has(Modes::READS_KEYS) || self.at_prompt(screen))
    }

    /// Whether a shell waits at the prompt we know, or at one that starts and ends the same, as
    /// after `cd`.
    fn at_prompt(&self, screen: &Screen) -> bool {
        if !screen.meta.shell || screen.meta.alt {
            return false;
        }
        if let Some(x) = self.prompt_on(screen) {
            let cursor = usize::from(screen.meta.cx);
            if x == 0 || x == cursor {
                return x > 0;
            }
            // A prompt followed by a question is not an empty prompt. A completion or
            // confirmed typeahead can also put the cursor beyond it.
            let last = self.keys.iter().rev().find(|k| k.end <= screen.meta.seen);
            return match last.map(|k| k.key) {
                Some(Key::Jump(true)) => self.trusted,
                Some(Key::Char(c)) if c.is_alphanumeric() => screen.rows[usize::from(screen.meta.cy)].get(cursor - 1).is_some_and(|cell| cell.c == c),
                _ => false,
            };
        }
        let known = self.prompt.as_ref().and_then(|p| p.rows.last()?.get(..p.x));
        let now = screen.rows.get(usize::from(screen.meta.cy)).and_then(|row| row.get(..usize::from(screen.meta.cx)));
        let (Some(known), Some(now)) = (known, now) else { return false };
        let same = |a: &[Cell], b: &[Cell]| a.iter().map(|c| c.c).eq(b.iter().map(|c| c.c));
        known.len().min(now.len()) >= 6 && same(&known[..4], &now[..4]) && same(&known[known.len() - 2..], &now[now.len() - 2..])
    }

    /// Removes answered keys, following the line they typed.
    fn take_answered(&mut self, old: &Screen, new: &Screen) {
        while self.keys.front().is_some_and(|k| k.end <= new.meta.seen) {
            let Some(Pressed { end, key, .. }) = self.keys.pop_front() else { break };
            self.shown.remove(&end);
            match key {
                Key::Char(c) => self.typed.push(c),
                Key::Enter => {
                    self.enters += 1;
                    let cy = usize::from(old.meta.cy);
                    let on_screen = old.rows.iter().take(cy + 1).rev().take(2).any(|row| may_ask_password(&text(row)));
                    self.guarded = may_ask_password(&self.typed) || on_screen;
                    self.typed.clear();
                }
                _ => {}
            }
            self.known = match (self.known, key) {
                (_, Key::Enter) => Known::Typed(Edit::default()),
                (_, Key::Jump(at_end)) => Known::OnScreen(at_end),
                (Known::OnScreen(_), Key::Left) => Known::OnScreen(false),
                (Known::OnScreen(at_end), _) => Known::OnScreen(at_end),
                (Known::Typed(mut edit), key) => {
                    if edit.follow(key) {
                        Known::Typed(edit)
                    } else {
                        Known::OnScreen(key == Key::Right)
                    }
                }
            };
        }
    }

    /// Where typing starts, if the cursor's row begins with the prompt we know.
    fn prompt_on(&self, screen: &Screen) -> Option<usize> {
        let prompt = self.prompt.as_ref()?;
        let (last, row) = (prompt.rows.last()?, screen.rows.get(usize::from(screen.meta.cy))?);
        let same = (0..prompt.x).all(|x| row.get(x).map(|c| c.c) == last.get(x).map(|c| c.c));
        (same && usize::from(screen.meta.cx) >= prompt.x).then_some(prompt.x)
    }

    /// Learns the prompt from a line of which we typed every letter.
    fn learn_prompt(&mut self, new: &Screen) {
        let (y, x) = (usize::from(new.meta.cy), usize::from(new.meta.cx));
        let Known::Typed(edit) = self.known else { return };
        if !new.meta.shell
            || new.meta.alt
            || !new.meta.echo
            || !self.trusted
            || self.learned_at == Some(self.enters)
            || !edit.at_end()
            || edit.len == 0
            || x < edit.len
        {
            return;
        }
        let line = new.meta.scrolled + y as u64;
        if let Some(rows) = self.last_prompt.and_then(|last| line.checked_sub(last)).filter(|n| (1..MAX_PROMPT as u64).contains(n)) {
            self.height = Some(self.height.map_or(rows as usize, |h| h.min(rows as usize)));
        }
        self.last_prompt = Some(line);
        self.learned_at = Some(self.enters);
        if self.height.is_none() {
            // Until we have seen two prompts: rows directly above, without a gap, belong to it.
            let ours = new.meta.kept.saturating_sub(new.meta.scrolled) as usize;
            let above = (ours..y).rev().take_while(|&y| used(&new.rows[y]) > 0).count();
            let gap = y > ours + above && used(&new.rows[y - above - 1]) == 0;
            self.first_height = if above <= 2 { above + 1 + usize::from(gap) } else { 1 };
        }
        let height = self.height.unwrap_or(self.first_height).min(y + 1);
        let start = x - edit.len;
        let mut rows = new.rows[y + 1 - height..=y].to_vec();
        if let Some(last) = rows.last_mut() {
            clear(&mut Arc::make_mut(last)[start..]);
        }
        self.prompt = Some(Prompt { rows, x: start });
    }

    /// Watches one Enter in an editor: where the cursor lands, and which rows move down.
    fn learn_line_break(&mut self, old: &Screen, new: &Screen) {
        if !(old.meta.alt && new.meta.alt) || old.rows.len() != new.rows.len() {
            return;
        }
        let answered = self.keys.iter().take_while(|k| k.end <= new.meta.seen).map(|k| k.key);
        let mut keys = answered.filter(|k| *k != Key::Nothing).skip_while(|k| matches!(k, Key::Char(_) | Key::Backspace));
        if keys.next() != Some(Key::Enter) {
            return;
        }
        let mut after = 0;
        for key in keys {
            let Key::Char(c) = key else { return };
            after += c.width().unwrap_or(1);
        }
        let y = usize::from(old.meta.cy);
        self.line_break = usize::from(new.meta.cx).checked_sub(after).filter(|_| usize::from(new.meta.cy) == y + 1).and_then(|left| {
            // A label before the cursor makes it a question, not a new line. Line numbers are fine.
            let is_margin = |cell: &Cell| cell.c.is_ascii_digit() || " |│".contains(cell.c);
            new.rows[y + 1].iter().take(left).all(is_margin).then_some(())?;
            let bottom = (y + 2..new.rows.len()).take_while(|&y| new.rows[y] == old.rows[y - 1]).last()?;
            Some(LineBreak { indents: left > 0 && left == indent(&old.rows[y]), left, bottom })
        });
    }

    /// The line on `screen`.
    fn edit(&self, screen: &Screen) -> Edit {
        let m = &screen.meta;
        let at_end = match self.known {
            _ if m.alt => false, // editors open existing text
            Known::Typed(edit) => return edit,
            Known::OnScreen(at_end) => at_end,
        };
        let Some(row) = screen.rows.get(usize::from(m.cy)) else { return Edit::default() };
        let x = usize::from(m.cx);
        let pos = if m.alt { x } else { self.prompt_on(screen).filter(|_| m.shell).map_or(0, |start| x - start) };
        Edit { pos, len: if at_end { pos } else { pos + text_end(row, x) - x } }
    }

    /// Replays unanswered keys up to input position `until` on `screen`.
    fn replay(&self, screen: &Screen, until: u64) -> Replay {
        let (m, mut view, mut guesses) = (&screen.meta, View::exact(screen), Vec::new());
        let width = usize::from(m.cols);
        if !m.echo || view.cy >= view.rows.len() || view.cx >= width {
            return Replay { view, guesses, past_enter: false, followed: false };
        }
        let (mut edit, mut scrolled, mut past_enter) = (self.edit(screen), m.scrolled, false);
        let keys: Vec<&Pressed> = self.keys.iter().filter(|k| k.end > m.seen && k.end <= until).collect();
        let mut next = keys.iter().enumerate();
        let followed = loop {
            let Some((i, pressed)) = next.next() else { break !past_enter };
            let at_end = edit.at_end();
            match pressed.key {
                Key::Char(c) => {
                    let (x, size) = (view.cx, c.width().unwrap_or(1));
                    // Wrapping is up to the program.
                    if x + size >= width {
                        break false;
                    }
                    place(&mut Arc::make_mut(&mut view.rows[view.cy])[..], x, c, size, edit);
                    guesses.push(Guess { end: pressed.end, line: scrolled + view.cy as u64, x, c });
                    view.cx += size;
                }
                Key::Backspace if edit.pos > 0 && view.cx > 0 => {
                    let row = Arc::make_mut(&mut view.rows[view.cy]);
                    let to = view.cx;
                    let from = to - if row[to - 1].is_spacer() && to > 1 { 2 } else { 1 };
                    if at_end {
                        clear(&mut row[from..]);
                    } else {
                        let end = text_end(row, to);
                        row[from..end].rotate_left(to - from);
                        clear(&mut row[end - (to - from)..end]);
                    }
                    view.cx = from;
                }
                Key::Left if edit.pos > 0 && view.cx > 0 => {
                    let wide = view.rows[view.cy][view.cx - 1].is_spacer() && view.cx > 1;
                    view.cx -= if wide { 2 } else { 1 };
                }
                Key::Right if !at_end => {
                    let step = if view.rows[view.cy][view.cx].is_wide() { 2 } else { 1 };
                    if view.cx + step >= width {
                        break false;
                    }
                    view.cx += step;
                }
                // Text after the end of the line is the shell's suggestion. This key accepts it.
                Key::Right if m.shell && !m.alt && !view.rows[view.cy][view.cx].is_blank() => {
                    let end = text_end(&view.rows[view.cy], view.cx);
                    if end + 1 >= width {
                        break false;
                    }
                    let added = end - view.cx;
                    edit = Edit { len: edit.len + added, pos: edit.pos + added };
                    view.cx = end;
                    continue;
                }
                Key::Enter if m.alt => match self.break_line(&mut view) {
                    Some(after) => {
                        edit = after;
                        continue;
                    }
                    None => break false,
                },
                Key::Enter if m.shell => {
                    past_enter = true;
                    let is_secret = may_ask_password(&text(&view.rows[view.cy]));
                    let types_on = keys[i + 1..].iter().any(|k| matches!(k.key, Key::Char(_)));
                    match self.prompt.as_ref().filter(|_| types_on && !is_secret) {
                        Some(prompt) => scrolled += self.next_prompt(&mut view, prompt),
                        None => {
                            show_enter(&mut view, at_end);
                            break false;
                        }
                    }
                }
                Key::Nothing => {}
                _ => break false,
            }
            if !edit.follow(pressed.key) {
                break false;
            }
        };
        Replay { view, guesses, past_enter, followed }
    }

    /// Draws the next prompt, faint until confirmed. Returns how many lines scrolled off.
    fn next_prompt(&self, view: &mut View, prompt: &Prompt) -> u64 {
        let (height, width) = (self.height.unwrap_or(self.first_height), view.rows[0].len());
        let mut scrolled = 0;
        for above in (0..height).rev() {
            scrolled += view.next_row();
            let mut row = prompt.rows.iter().rev().nth(above).map_or_else(Vec::new, |r| (**r).clone());
            row.resize(width, Cell::default());
            for cell in row.iter_mut().filter(|c| !c.is_blank()) {
                cell.style.flags = cell.style.flags.with(Flags::DIM);
            }
            view.rows[view.cy] = Arc::new(row);
        }
        view.cx = prompt.x.min(width - 1);
        scrolled
    }

    /// Enter in an editor.
    fn break_line(&self, view: &mut View) -> Option<Edit> {
        let rule = self.line_break.filter(|b| view.cy < b.bottom && b.bottom < view.rows.len())?;
        let (width, from) = (view.rows[0].len(), view.cx);
        let row = &view.rows[view.cy];
        let left = if rule.indents { indent(row) } else { rule.left };
        let rest = used(row).saturating_sub(from);
        if left + rest >= width {
            return None;
        }
        let mut below = vec![Cell::default(); width];
        for (to, cell) in below[left..].iter_mut().zip(&mut Arc::make_mut(&mut view.rows[view.cy])[from..from + rest]) {
            *to = std::mem::take(cell);
        }
        view.rows.remove(rule.bottom);
        view.rows.insert(view.cy + 1, Arc::new(below));
        (view.cy, view.cx) = (view.cy + 1, left);
        Some(Edit { pos: left, len: left + rest })
    }

    /// The screen to show now.
    pub fn view(&mut self, screen: &Screen, now: Instant) -> View {
        let guess = self.enabled && self.trusted && !self.guarded;
        let (view, guesses) = if guess {
            let Replay { view, guesses, .. } = self.replay(screen, u64::MAX);
            (view, guesses)
        } else {
            (View::exact(screen), Vec::new())
        };
        for g in &guesses {
            let place = (g.line, g.x);
            if self.shown.insert(g.end, place).is_some_and(|before| before != place) {
                self.counters.moved += 1;
            }
        }
        // Letters appear in order, so everything up to the last one shown has been seen.
        let shown = guesses.last().map_or(0, |g| g.end).max(screen.meta.seen);
        while let Some((_, at)) = self.unseen.pop_front_if(|(end, _)| *end <= shown) {
            self.delays.push_back(now.saturating_duration_since(at));
            if self.delays.len() > MAX_DELAYS {
                self.delays.pop_front();
            }
        }
        view
    }
}

/// Puts a letter in a row, moving what follows if we are in the middle of the line.
fn place(row: &mut [Cell], x: usize, c: char, size: usize, edit: Edit) {
    let before = x.checked_sub(1).map(|i| &row[i]).filter(|cell| edit.pos > 0 && !cell.is_blank());
    let mut style = before.map_or_else(Style::default, |cell| cell.style);
    style.flags = style.flags.without(Flags::WIDE.with(Flags::SPACER).with(Flags::DIM));
    let end = text_end(row, x);
    if !edit.at_end() {
        if end + size <= row.len() {
            row[x..end + size].rotate_right(size);
        }
    } else if row[x].c != c {
        clear(&mut row[x..end]); // a suggestion that no longer fits
    }
    let with = |flag| Style { flags: style.flags.with(flag), ..style };
    row[x] = Cell { c, style: if size == 2 { with(Flags::WIDE) } else { style }, extra: None };
    if size == 2 {
        row[x + 1] = Cell { c: ' ', style: with(Flags::SPACER), extra: None };
    }
}

/// Enter was taken: the cursor goes to the next line, where the output will start.
fn show_enter(view: &mut View, at_end: bool) {
    if view.rows.get(view.cy + 1).is_some_and(|row| used(row) > 0) {
        return; // a menu, or something else we do not understand
    }
    if at_end {
        let row = Arc::make_mut(&mut view.rows[view.cy]);
        let end = text_end(row, view.cx);
        clear(&mut row[view.cx..end]);
    }
    view.next_row();
    view.cx = 0;
}

fn clear(cells: &mut [Cell]) {
    cells.fill(Cell::default());
}
fn text(row: &[Cell]) -> String {
    row.iter().map(|cell| cell.c).collect()
}
fn may_ask_password(line: &str) -> bool {
    ASKS_PASSWORD.iter().any(|word| line.contains(word))
}
fn indent(row: &[Cell]) -> usize {
    row.iter().position(|c| !c.is_blank()).unwrap_or(0)
}
/// Text runs until a gap of two spaces. What follows is something else, like a right-hand prompt.
fn text_end(row: &[Cell], x: usize) -> usize {
    let width = row.len();
    (x..width).find(|&i| row[i..width.min(i + 2)].iter().all(|c| c.c == ' ')).unwrap_or(width)
}

/// Splits keyboard input into keys.
#[derive(Default)]
struct KeyParser {
    /// Bytes seen so far.
    position: u64,
    sequence: Vec<u8>,
    letter: Vec<u8>,
    pasting: bool,
}

impl KeyParser {
    fn byte(&mut self, byte: u8) -> Option<Key> {
        self.position += 1;
        if !self.sequence.is_empty() {
            self.sequence.push(byte);
            let done = match self.sequence[1] {
                b'[' => self.sequence.len() > 2 && (0x40..=0x7e).contains(&byte),
                b'O' => self.sequence.len() > 2,
                _ => true,
            };
            return (done || self.sequence.len() > 64).then(|| self.end_sequence());
        }
        match byte {
            0x1b => {
                self.sequence.push(byte);
                None
            }
            b'\r' if !self.pasting => Some(Key::Enter),
            0x7f => Some(Key::Backspace),
            // Tab, and Ctrl-E, K, N and P.
            b'\t' | 0x05 | 0x0b | 0x0e | 0x10 if !self.pasting => Some(Key::Jump(true)),
            0..0x20 => Some(Key::Unknown),
            _ => self.letter(byte),
        }
    }

    fn letter(&mut self, byte: u8) -> Option<Key> {
        self.letter.push(byte);
        let key = match std::str::from_utf8(&self.letter) {
            Ok(text) => text.chars().next().filter(|c| c.width().is_some_and(|w| w > 0)).map_or(Key::Unknown, Key::Char),
            Err(e) if e.error_len().is_none() => return None,
            Err(_) => Key::Unknown,
        };
        self.letter.clear();
        Some(key)
    }

    fn end_sequence(&mut self) -> Key {
        let key = match self.sequence.as_slice() {
            b"\x1b[D" | b"\x1bOD" => Key::Left,
            b"\x1b[C" | b"\x1bOC" => Key::Right,
            // Up, Down, End.
            b"\x1b[A" | b"\x1bOA" | b"\x1b[B" | b"\x1bOB" | b"\x1b[F" | b"\x1bOF" | b"\x1b[4~" => Key::Jump(true),
            // Home, Delete, Page Up, Page Down, Ctrl-Right, Ctrl-Left.
            b"\x1b[H" | b"\x1bOH" | b"\x1b[1~" | b"\x1b[3~" | b"\x1b[5~" | b"\x1b[6~" | b"\x1b[1;5C" | b"\x1b[1;5D" => Key::Jump(false),
            b"\x1b[200~" => {
                self.pasting = true;
                Key::Nothing
            }
            b"\x1b[201~" => {
                self.pasting = false;
                Key::Nothing
            }
            // Focus and mouse reports.
            b"\x1b[I" | b"\x1b[O" | [0x1b, b'[', b'<', ..] => Key::Nothing,
            _ => Key::Unknown,
        };
        self.sequence.clear();
        key
    }

    fn pause(&mut self) -> Option<Key> {
        let waiting = !self.sequence.is_empty();
        self.sequence.clear();
        waiting.then_some(Key::Unknown)
    }
}
