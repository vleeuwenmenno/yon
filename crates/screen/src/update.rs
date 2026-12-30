//! The difference between two screens.

use crate::codec::{self, DecodeError};
use crate::screen::{Cell, Extra, MAX_COLS, MAX_ROWS, Meta, Row, Screen, Style, blank_row};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use unicode_width::UnicodeWidthChar;

/// Longest link address passed on.
pub(crate) const MAX_LINK: usize = 2048;
/// Most bytes of combining marks on one character.
pub(crate) const MAX_MARKS: usize = 64;

/// No session gets this far, and adding to it cannot overflow.
pub(crate) const MAX_COUNT: u64 = 1 << 62;

/// Neighbouring cells that look the same.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
struct Run {
    x: u16,
    style: Style,
    text: Text,
}
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
enum Text {
    Chars(String),
    Repeat(char, u16),
}

/// Changed parts of a row, or a whole row of scrollback.
#[derive(Clone, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub struct Line {
    runs: Vec<Run>,
    /// Column and combining marks.
    marks: Vec<(u16, String)>,
    /// First column, number of columns, address.
    links: Vec<(u16, u16, String)>,
}

impl Line {
    /// Describes a whole row.
    pub fn whole(row: &[Cell]) -> Self {
        Self::between(&[], row)
    }

    /// Describes how to turn `old` into `new`. Cells missing from `old` count as empty.
    fn between(old: &[Cell], new: &[Cell]) -> Self {
        let blank = Cell::default();
        let same = |x: usize| new[x] == *old.get(x).unwrap_or(&blank);
        let (mut line, mut x) = (Self::default(), 0);
        while x < new.len() {
            if same(x) {
                x += 1;
                continue;
            }
            let (from, style, mut text) = (x, new[x].style, String::new());
            while x < new.len() && new[x].style == style && !same(x) {
                text.push(new[x].c);
                line.add_extra(x as u16, new[x].extra.as_deref());
                x += 1;
            }
            let (first, len) = (new[from].c, x - from);
            let text = if len > 3 && text.chars().all(|c| c == first) { Text::Repeat(first, len as u16) } else { Text::Chars(text) };
            line.runs.push(Run { x: from as u16, style, text });
        }
        line
    }

    fn add_extra(&mut self, x: u16, extra: Option<&Extra>) {
        let Some(extra) = extra else { return };
        if !extra.marks.is_empty() {
            self.marks.push((x, extra.marks.clone()));
        }
        let Some(link) = &extra.link else { return };
        match self.links.last_mut() {
            Some((from, len, last)) if *from + *len == x && **last == **link => *len += 1,
            _ => self.links.push((x, 1, link.to_string())),
        }
    }

    /// Writes the changes into `row`. What does not fit in the row is left out.
    fn apply(&self, row: &mut [Cell]) {
        let mut put = |x: usize, c: char, style: Style| {
            if let Some(cell) = row.get_mut(x) {
                *cell = Cell { c, style, extra: None };
            }
        };
        for run in &self.runs {
            let x = usize::from(run.x);
            match &run.text {
                Text::Chars(text) => text.chars().enumerate().for_each(|(i, c)| put(x + i, c, run.style)),
                Text::Repeat(c, n) => (0..usize::from(*n)).for_each(|i| put(x + i, *c, run.style)),
            }
        }
        for (x, marks) in &self.marks {
            if let Some(cell) = row.get_mut(usize::from(*x)) {
                cell.extra = Some(Arc::new(Extra { marks: marks.clone(), link: None }));
            }
        }
        for (from, len, link) in &self.links {
            let (from, link): (usize, Arc<str>) = ((*from).into(), link.as_str().into());
            for cell in row.iter_mut().skip(from).take((*len).into()) {
                let marks = cell.extra.take().map(|e| e.marks.clone()).unwrap_or_default();
                cell.extra = Some(Arc::new(Extra { marks, link: Some(link.clone()) }));
            }
        }
    }

    /// The row this line describes, cut or filled to `cols`.
    pub fn to_row(&self, cols: u16) -> Row {
        let mut row = vec![Cell::default(); cols.into()];
        self.apply(&mut row);
        Arc::new(row)
    }

    /// Refuses anything that could carry a terminal command or does not fit on a screen.
    pub fn check(&self) -> Result<(), DecodeError> {
        let fits = |x: u16, len: usize| usize::from(x) + len <= usize::from(MAX_COLS);
        for run in &self.runs {
            let (len, clean) = match &run.text {
                Text::Chars(t) => (t.chars().count(), t.chars().all(is_base)),
                Text::Repeat(c, n) => ((*n).into(), is_base(*c)),
            };
            if !clean {
                return Err(DecodeError("control character"));
            }
            if !fits(run.x, len) {
                return Err(DecodeError("row too long"));
            }
        }
        if self.marks.iter().any(|(x, m)| !fits(*x, 1) || m.len() > MAX_MARKS || m.chars().any(char::is_control)) {
            return Err(DecodeError("marks"));
        }
        if self.links.iter().any(|(x, n, l)| !fits(*x, (*n).into()) || !is_link(l)) {
            return Err(DecodeError("link"));
        }
        Ok(())
    }
}

/// A character that can start a cell: visible or a space.
pub(crate) fn is_base(c: char) -> bool {
    c.width().is_some_and(|w| w > 0)
}
pub(crate) fn is_link(link: &str) -> bool {
    !link.is_empty() && link.len() <= MAX_LINK && !link.chars().any(char::is_control)
}

/// A step from one screen to a newer one.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Update {
    /// Number of the screen this leads to; the first is 1.
    pub id: u64,
    /// Number of the screen it builds on; 0 is an empty one.
    pub base: u64,
    /// The oldest screen a later update may build on.
    pub keep: u64,
    meta: Meta,
    lines: Vec<(u16, Line)>,
}

impl Update {
    /// How to get from `old` to `new`.
    pub fn between(id: u64, base: u64, old: Option<&Screen>, new: &Screen) -> Self {
        let from = starting_point(old, &new.meta);
        let changed = |(new, old): &(&Row, &Row)| !Arc::ptr_eq(new, old) && new != old;
        let lines = (0..).zip(new.rows.iter().zip(&from.rows)).filter(|(_, pair)| changed(pair)).map(|(y, (new, old))| (y, Line::between(old, new))).collect();
        Self { id, base, keep: base, meta: new.meta, lines }
    }

    /// The newer screen, given the one this update builds on.
    pub fn apply(&self, old: Option<&Screen>) -> Screen {
        let mut screen = starting_point(old, &self.meta);
        for (y, line) in &self.lines {
            if let Some(row) = screen.rows.get_mut(usize::from(*y)) {
                line.apply(&mut Arc::make_mut(row)[..]);
            }
        }
        screen.meta = self.meta;
        screen
    }

    /// As bytes for the network.
    pub fn encode(&self) -> Vec<u8> {
        codec::encode(self)
    }

    /// Reads bytes from the network, trusting nothing in them.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let update: Self = codec::decode(bytes)?;
        let m = &update.meta;
        if !(2..=MAX_COLS).contains(&m.cols) || !(2..=MAX_ROWS).contains(&m.rows) || m.cy >= m.rows || m.cx >= m.cols || m.shape > 6 {
            return Err(DecodeError("size, cursor or shape"));
        }
        // At most one screen of lines was the user's when the session began, and it never grows.
        // More would keep us scrolling for ever.
        if m.kept > MAX_ROWS.into() || m.scrolled > MAX_COUNT || m.seen > MAX_COUNT {
            return Err(DecodeError("counters"));
        }
        if update.id <= update.base || update.base < update.keep || update.lines.len() > usize::from(m.rows) {
            return Err(DecodeError("numbering"));
        }
        update.lines.iter().try_for_each(|(y, line)| if *y < m.rows { line.check() } else { Err(DecodeError("row number")) })?;
        Ok(update)
    }
}

/// The screen a change is described against: the old one, scrolled as far as it has moved since.
fn starting_point(old: Option<&Screen>, new: &Meta) -> Screen {
    let Some(old) = old.filter(|o| (o.meta.cols, o.meta.rows, o.meta.alt) == (new.cols, new.rows, new.alt)) else {
        return Screen::blank(new.cols, new.rows);
    };
    let mut screen = old.clone();
    let height = screen.rows.len();
    let moved = if new.alt { 0 } else { new.scrolled.saturating_sub(old.meta.scrolled).min(height as u64) as usize };
    if moved > 0 {
        screen.rows.drain(..moved);
        screen.rows.resize(height, blank_row(new.cols.into()));
    }
    screen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(change: impl FnOnce(&mut Update)) -> bool {
        let mut update = Update::between(1, 0, None, &Screen::blank(80, 24));
        assert!(Update::decode(&update.encode()).is_ok());
        change(&mut update);
        Update::decode(&update.encode()).is_err()
    }
    fn with_text(text: Text) -> impl FnOnce(&mut Update) {
        |u| u.lines.push((0, Line { runs: vec![Run { x: 0, style: Style::default(), text }], ..Line::default() }))
    }

    #[test]
    fn hostile_updates_are_refused() {
        assert!(!refused(with_text(Text::Chars("fine".into()))));
        assert!(refused(with_text(Text::Chars("\x1b[2J".into()))));
        assert!(refused(with_text(Text::Chars("\u{9b}2J".into()))));
        assert!(refused(with_text(Text::Repeat('\n', 3))));
        assert!(refused(with_text(Text::Repeat('x', u16::MAX))));
        assert!(refused(|u| u.lines.push((24, Line::default()))));
        assert!(refused(|u| u.lines.push((0, Line { links: vec![(0, 1, "x\x1b\\\x1b[2J".into())], ..Line::default() }))));
        assert!(refused(|u| u.lines.push((0, Line { marks: vec![(0, "\x07".into())], ..Line::default() }))));
        assert!(refused(|u| u.meta.kept = 1 << 40));
        assert!(refused(|u| u.meta.scrolled = u64::MAX));
        assert!(refused(|u| u.meta.cx = 80));
        assert!(refused(|u| u.meta.rows = u16::MAX));
        assert!(refused(|u| u.base = 1));
        assert!(refused(|u| u.keep = 1));
    }

    #[test]
    fn a_small_message_cannot_become_huge() {
        let bomb = codec::encode(&vec![0u8; 50 << 20]);
        assert!(bomb.len() < 1 << 20);
        assert_eq!(codec::decode::<Vec<u8>>(&bomb), Err(DecodeError("too large")));
    }
}
