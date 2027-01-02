//! Draws the session inside the user's own terminal: on the same screen, below what is already
//! there, with scrollback in the terminal's own history.

use crate::history::Batch;
use crate::predict::View;
use crate::screen::{Cell, Colour, Extra, Flags, Modes, Row, Screen, Style, blank_row, clamp_size, used};
use crate::update::Line;
use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::Arc;

/// Unchanged cells worth jumping over instead of drawing again.
const WORTH_A_JUMP: usize = 8;

/// Knows what is on the user's terminal, and writes only what differs.
pub struct Painter {
    cols: usize,
    /// What each row shows. `None` if it is the user's own text, or unknown.
    rows: Vec<Option<Row>>,
    /// The normal screen, while the separate full screen is shown.
    normal: Option<Vec<Option<Row>>>,
    modes: Modes,
    shape: u8,
    cursor: Option<(usize, usize)>,
    out: String,
    /// The first screen has arrived.
    started: bool,
    /// Number of the next line to add to the terminal's history, and lines received for it.
    next_line: u64,
    lines: VecDeque<(u64, Row)>,
    received: u64,
    /// Rows the terminal itself pushed into history when it shrank.
    pushed: VecDeque<(u64, Row)>,
}

impl Painter {
    /// Starts in a terminal of this size, of which nothing is known.
    pub fn new(cols: u16, rows: u16) -> Self {
        let (cols, rows) = clamp_size(cols, rows);
        Self {
            cols: cols.into(),
            rows: vec![None; rows.into()],
            normal: None,
            modes: Modes::SHOW_CURSOR,
            shape: 0,
            cursor: None,
            out: String::new(),
            started: false,
            next_line: 0,
            lines: VecDeque::new(),
            received: 0,
            pushed: VecDeque::new(),
        }
    }

    /// On a height change, the local terminal may move rows across the
    /// scrollback boundary on its own. Only the normal screen has history.
    pub fn measure_resize(&self, cols: u16, rows: u16) -> bool {
        self.started && self.normal.is_none() && self.cursor.is_some() && usize::from(cols) == self.cols && usize::from(rows) != self.rows.len()
    }

    /// Resize without a cursor report.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.resize_at(cols, rows, None);
    }

    /// The cursor report measures the actual shift, including terminals with
    /// less history than the number of new rows.
    pub fn resize_at(&mut self, cols: u16, rows: u16, position: Option<(u16, u16)>) {
        let (cols, rows) = clamp_size(cols, rows);
        let height = usize::from(rows);
        let mut pulled = 0;
        let mut cursor = None;
        if self.measure_resize(cols, rows)
            && let Some((y, x)) = self.cursor
            && let Some((row, col)) = position
            && usize::from(col) == x
            && row < rows
        {
            let row = usize::from(row);
            pulled = row.saturating_sub(y).min(height.saturating_sub(self.rows.len()));
            let pushed = y.saturating_sub(row).min(self.rows.len().saturating_sub(height));
            if pushed > 0 {
                self.pushed.clear();
                for (n, line) in self.rows.iter().take(pushed).enumerate() {
                    let Some(line) = line else { break };
                    self.pushed.push_back((self.next_line + n as u64, line.clone()));
                }
            }
            cursor = Some((row - pulled, x));
        }
        self.cols = cols.into();
        self.rows = vec![None; height];
        self.normal = self.normal.as_ref().map(|_| vec![None; height]);
        self.cursor = cursor;
        if let Some((y, x)) = cursor
            && pulled > 0
        {
            self.scroll(pulled);
            self.rows.fill(None);
            // Keep the prompt in place even before the next server frame.
            let _ = write!(self.out, "\x1b[{};{}H", y + 1, x + 1);
        }
    }

    /// Scrollback from the server.
    pub fn add_lines(&mut self, batch: &Batch) {
        if batch.skipped > 0 && batch.first > self.received.max(self.next_line) {
            let note = format!("--- {} lines skipped: more output than the link could carry ---", batch.skipped);
            let style = Style { flags: Flags::INVERSE, ..Style::default() };
            let row = note.chars().map(|c| Cell { c, style, extra: None }).chain(std::iter::repeat_with(Cell::default));
            self.lines.push_back((batch.first - 1, Arc::new(row.take(self.cols).collect())));
        }
        for (number, line) in (batch.first..).zip(&batch.lines) {
            if number >= self.received {
                self.lines.push_back((number, Line::to_row(line, self.cols as u16)));
                self.received = number + 1;
            }
        }
    }

    /// Number of the next line we need; tell the server.
    pub fn lines_received(&self) -> u64 {
        self.received.max(self.next_line)
    }

    /// Shows a screen: `view` is what to show, `screen` the server's version it was made from.
    /// `note` replaces the bottom row, to say that the connection is gone for example.
    pub fn paint(&mut self, screen: &Screen, view: &View, note: Option<&Note>) {
        let height = self.rows.len();
        if view.rows.len() != height || usize::from(screen.meta.cols) != self.cols {
            return; // resizing: wait for a screen that fits
        }
        self.switch(screen.meta.alt);
        if !screen.meta.alt {
            self.scroll_to(screen.meta.scrolled, screen.meta.kept);
        }
        if self.next_line >= screen.meta.scrolled {
            self.pushed.clear();
        }
        self.started = self.started || *screen != Screen::blank(screen.meta.cols, screen.meta.rows);
        let users = if screen.meta.alt { 0 } else { screen.meta.kept.saturating_sub(self.next_line.min(screen.meta.scrolled)) as usize };
        for y in users.min(height)..height {
            let annotated;
            let row = if let Some(note) = note.filter(|_| y == height - 1) {
                annotated = with_note(&view.rows[y], note);
                &annotated
            } else {
                &view.rows[y]
            };
            // While connecting, leave alone what may be below the cursor.
            if self.started || self.rows[y].is_some() || used(row) > 0 {
                self.draw_row(y, row);
            }
        }
        self.set_modes(screen.meta.modes, screen.meta.shape);
        let cursor = (view.cy.min(height - 1), view.cx.min(self.cols - 1));
        if !self.out.is_empty() || self.cursor != Some(cursor) {
            let _ = write!(self.out, "\x1b[0m\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1);
            self.cursor = Some(cursor);
        }
    }

    /// Rings the bell.
    pub fn bell(&mut self) {
        self.out.push('\x07');
    }

    /// Sets the window title.
    pub fn title(&mut self, title: &str) {
        let clean: String = title.chars().filter(|c| !c.is_control()).collect();
        let _ = write!(self.out, "\x1b]0;{clean}\x07");
    }

    /// Puts text in the user's clipboard. It must be base64.
    pub fn clipboard(&mut self, base64: &str) {
        if base64.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) {
            let _ = write!(self.out, "\x1b]52;c;{base64}\x07");
        }
    }

    /// Gives the terminal back as we found it, with the cursor below the session.
    pub fn leave(&mut self, screen: &Screen) {
        self.switch(false);
        self.set_modes(Modes::SHOW_CURSOR, 0);
        self.out.push_str("\x1b[0m");
        if self.started && !screen.meta.alt {
            let _ = write!(self.out, "\x1b[{};1H", screen.meta.cy + 1);
        }
        if !self.started || screen.meta.cx > 0 || screen.meta.alt {
            self.out.push_str("\r\n");
        }
    }

    /// What to write to the terminal. It appears in one go if the terminal supports that.
    pub fn take_output(&mut self) -> Option<String> {
        if self.out.is_empty() {
            return None;
        }
        let out = std::mem::take(&mut self.out);
        Some(format!("\x1b[?2026h{out}\x1b[?2026l"))
    }

    /// Moves lines into the terminal's history until `scrolled`, as far as we have received them.
    fn scroll_to(&mut self, scrolled: u64, kept: u64) {
        while self.next_line < scrolled {
            let mut batch = Vec::new();
            while batch.len() < self.rows.len() && self.next_line < scrolled {
                if self.next_line < kept {
                    batch.push(None); // the user's own line just scrolls away
                    self.next_line += 1;
                    continue;
                }
                let next_line = self.next_line;
                while self.lines.pop_front_if(|(n, _)| *n < next_line).is_some() {}
                let Some((number, row)) = self.lines.pop_front_if(|(n, _)| *n < scrolled) else { break };
                self.next_line = number + 1;
                if let Some((n, shown)) = self.pushed.pop_front() {
                    if n == number && shown == fitted(&row, self.cols) {
                        continue;
                    }
                    self.pushed.clear();
                }
                batch.push(Some(row));
            }
            if batch.is_empty() {
                break;
            }
            for (y, row) in batch.iter().enumerate() {
                if let Some(row) = row {
                    self.draw_row(y, &fitted(row, self.cols));
                }
            }
            self.scroll(batch.len());
        }
    }

    /// Scrolls the top rows into the terminal's history.
    fn scroll(&mut self, count: usize) {
        let height = self.rows.len();
        let _ = write!(self.out, "\x1b[0m\x1b[{height};1H");
        self.out.extend(std::iter::repeat_n('\n', count));
        self.rows.drain(..count);
        self.rows.resize(height, Some(blank_row(self.cols)));
    }

    fn switch(&mut self, alt: bool) {
        match (alt, self.normal.take()) {
            (true, None) => {
                self.out.push_str("\x1b[?1049h\x1b[0m\x1b[2J");
                let blank = vec![Some(blank_row(self.cols)); self.rows.len()];
                self.normal = Some(std::mem::replace(&mut self.rows, blank));
            }
            (false, Some(rows)) => {
                self.out.push_str("\x1b[?1049l");
                self.rows = rows;
            }
            (_, same) => self.normal = same,
        }
    }

    fn set_modes(&mut self, new: Modes, shape: u8) {
        let changed = Modes(new.0 ^ self.modes.0);
        let table = [
            (Modes::APP_CURSOR, "?1"),
            (Modes::MOUSE_CLICK, "?1000"),
            (Modes::MOUSE_DRAG, "?1002"),
            (Modes::MOUSE_MOTION, "?1003"),
            (Modes::MOUSE_UTF8, "?1005"),
            (Modes::MOUSE_SGR, "?1006"),
            (Modes::FOCUS, "?1004"),
            (Modes::BRACKETED_PASTE, "?2004"),
            (Modes::SHOW_CURSOR, "?25"),
        ];
        for (mode, number) in table.into_iter().filter(|(m, _)| changed.has(*m)) {
            let _ = write!(self.out, "\x1b[{number}{}", if new.has(mode) { 'h' } else { 'l' });
        }
        if changed.has(Modes::APP_KEYPAD) {
            self.out.push_str(if new.has(Modes::APP_KEYPAD) { "\x1b=" } else { "\x1b>" });
        }
        if shape != self.shape {
            let _ = write!(self.out, "\x1b[{shape} q");
        }
        (self.modes, self.shape) = (new, shape);
    }

    /// Makes row `y` show `new`.
    fn draw_row(&mut self, y: usize, new: &Row) {
        if self.rows[y].as_ref().is_some_and(|old| Arc::ptr_eq(old, new)) {
            return;
        }
        let old = self.rows[y].replace(new.clone());
        if old.is_none() {
            // Drawing over half a wide character, left by a resize, can damage what is next to it.
            let _ = write!(self.out, "\x1b[{};1H\x1b[0m\x1b[2K", y + 1);
        }
        let blank = Cell::default();
        let differs = |x: usize| *old.as_ref().and_then(|old| old.get(x)).unwrap_or(&blank) != new[x];
        let (Some(first), Some(last)) = ((0..new.len()).find(|&x| differs(x)), (0..new.len()).rfind(|&x| differs(x))) else { return };
        let filled = used(new);
        let stop = (last + 1).min(filled);
        let mut x = first.min(filled);
        x -= usize::from(x > 0 && x < filled && new[x].is_spacer());
        let _ = write!(self.out, "\x1b[{};{}H", y + 1, x + 1);
        let (mut style, mut link) = (None, None);
        while x < stop {
            let same = (x..stop).take_while(|&x| !differs(x)).count();
            if same > WORTH_A_JUMP {
                x += same;
                x -= usize::from(new[x].is_spacer());
                let _ = write!(self.out, "\x1b[{}G", x + 1);
            }
            let cell = &new[x];
            if style != Some(cell.style) {
                set_style(&mut self.out, cell.style);
                style = Some(cell.style);
            }
            let extra = cell.extra.as_deref();
            let wanted = extra.and_then(|e| e.link.as_deref());
            if link != wanted {
                let _ = write!(self.out, "\x1b]8;;{}\x1b\\", wanted.unwrap_or_default());
                link = wanted;
            }
            // A spacer without its wide character is what remains of one that was cut in half.
            self.out.push(cell.c);
            let columns = if cell.is_wide() && new.get(x + 1).is_some_and(Cell::is_spacer) { 2 } else { 1 };
            x += columns;
            let marks = extra.map_or("", |Extra { marks, .. }| marks.as_str());
            self.out.push_str(marks);
            // Terminals disagree about widths, so say where the next character goes.
            if (columns == 2 || !marks.is_empty()) && x < stop {
                let _ = write!(self.out, "\x1b[{}G", x + 1);
            }
        }
        if link.is_some() {
            self.out.push_str("\x1b]8;;\x1b\\");
        }
        if last >= filled {
            if filled > 0 && stop == filled && first < filled {
                let _ = write!(self.out, "\x1b[{}G", filled + 1);
            }
            self.out.push_str("\x1b[0m\x1b[K");
        }
    }
}

/// Something that is not part of the session, shown on the bottom row.
pub struct Note<'a> {
    /// A word on a coloured ground.
    pub badge: &'a str,
    /// One of the terminal's 16 colours. Without one, the note is shown inverse.
    pub colour: Option<u8>,
    /// The rest.
    pub text: &'a str,
}

fn with_note(row: &Row, note: &Note) -> Row {
    let mut row = (**row).clone();
    let plain = Style { flags: Flags::INVERSE, ..Style::default() };
    let (badge, text) = match note.colour {
        Some(colour) => (
            Style { fg: Colour::Indexed(0), bg: Colour::Indexed(colour), flags: Flags::BOLD, ..Style::default() },
            Style { fg: Colour::Indexed(252), bg: Colour::Indexed(236), ..Style::default() },
        ),
        None => (plain, plain),
    };
    let badge = format!(" {} ", note.badge).chars().map(|c| (c, badge)).collect::<Vec<_>>();
    let text = format!(" {} ", note.text).chars().map(|c| (c, text)).collect::<Vec<_>>();
    for (cell, (c, style)) in row.iter_mut().zip(badge.into_iter().chain(text)) {
        *cell = Cell { c, style, extra: None };
    }
    Arc::new(row)
}

fn fitted(row: &Row, cols: usize) -> Row {
    if row.len() == cols {
        return row.clone();
    }
    let mut row = (**row).clone();
    row.resize(cols, Cell::default());
    Arc::new(row)
}

fn set_style(out: &mut String, style: Style) {
    out.push_str("\x1b[0");
    let table = [
        (Flags::BOLD, "1"),
        (Flags::DIM, "2"),
        (Flags::ITALIC, "3"),
        (Flags::UNDERLINE, "4"),
        (Flags::INVERSE, "7"),
        (Flags::HIDDEN, "8"),
        (Flags::STRIKE, "9"),
        (Flags::DOUBLE_UNDERLINE, "4:2"),
        (Flags::CURLY_UNDERLINE, "4:3"),
        (Flags::DOTTED_UNDERLINE, "4:4"),
        (Flags::DASHED_UNDERLINE, "4:5"),
    ];
    for (_, code) in table.iter().filter(|(flag, _)| style.flags.has(*flag)) {
        let _ = write!(out, ";{code}");
    }
    for (colour, base) in [(style.fg, 30), (style.bg, 40)] {
        let _ = match colour {
            Colour::Default => Ok(()),
            Colour::Indexed(i @ 0..8) => write!(out, ";{}", base + i),
            Colour::Indexed(i @ 8..16) => write!(out, ";{}", base + 52 + i),
            Colour::Indexed(i) => write!(out, ";{};5;{i}", base + 8),
            Colour::Rgb(r, g, b) => write!(out, ";{};2;{r};{g};{b}", base + 8),
        };
    }
    // Written with colons, so a terminal that does not know it cannot take it for something else.
    let _ = match style.underline {
        Colour::Default => Ok(()),
        Colour::Indexed(i) => write!(out, ";58:5:{i}"),
        Colour::Rgb(r, g, b) => write!(out, ";58:2::{r}:{g}:{b}"),
    };
    out.push('m');
}
