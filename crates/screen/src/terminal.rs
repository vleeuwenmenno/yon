//! The server's terminal: programs draw into it, and it is never shown.

use crate::history::History;
use crate::screen::{Cell, Colour, Extra, Flags, Meta, Modes, Row, Screen, Style, clamp_size, used};
use crate::update::{Line, MAX_MARKS, is_base, is_link};
use alacritty_terminal::Term;
use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line as GridLine};
use alacritty_terminal::term::{Config, TermMode, cell::Cell as TermCell, cell::Flags as TermFlags};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor};
use std::sync::{Arc, mpsc};
use std::time::Instant;

/// Scrollback kept for a client that is slow or away.
const KEEP_LINES: usize = 10_000;
/// Output is handled in pieces, and scrolled-off lines are taken out in between. A normal line
/// takes at least one byte, so a piece cannot push out more lines than the emulator holds.
const PIECE: usize = 4096;
/// Replies to questions such as "where is the cursor?" that may wait for the program.
const MAX_REPLY: usize = 1 << 16;
const MAX_TITLE: usize = 1024;
const MAX_CLIPBOARD: usize = 1 << 19;

/// Something a program did besides drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Bytes to write back to the program, in answer to its question.
    Reply(Vec<u8>),
    /// A new window title; empty to reset it.
    Title(String),
    /// The bell.
    Bell,
    /// Text for the user's clipboard.
    Clipboard(String),
}

/// What the session knows about the program behind the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    /// Bytes of input the program has answered.
    pub seen: u64,
    /// It may show what is typed.
    pub echo: bool,
    /// It reads key by key, so we cannot know whether it shows them.
    pub keys: bool,
    /// It is a shell.
    pub shell: bool,
}

struct Listener(mpsc::Sender<TermEvent>);
impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.send(event);
    }
}
struct Size {
    cols: usize,
    rows: usize,
}
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// A terminal without a display.
pub struct Terminal {
    term: Term<Listener>,
    parser: Processor,
    events: mpsc::Receiver<TermEvent>,
    scrolled: u64,
    kept: u64,
    history: History,
    last: Arc<Screen>,
    changed: bool,
}

impl Terminal {
    /// A terminal of the given size whose cursor starts on `cursor_row`. The rows above belong to
    /// the user, whose terminal the session continues in.
    pub fn new(cols: u16, rows: u16, cursor_row: u16) -> Self {
        let (cols, rows) = clamp_size(cols, rows);
        let cursor_row = cursor_row.min(rows - 1);
        let (tx, events) = mpsc::channel();
        let config = Config { scrolling_history: 10 * PIECE, ..Config::default() };
        let mut term = Term::new(config, &Size { cols: cols.into(), rows: rows.into() }, Listener(tx));
        let mut parser = Processor::new();
        parser.advance(&mut term, format!("\x1b[{};1H", cursor_row + 1).as_bytes());
        Self {
            term,
            parser,
            events,
            scrolled: 0,
            kept: cursor_row.into(),
            history: History::new(KEEP_LINES),
            last: Arc::new(Screen::blank(cols, rows)),
            changed: true,
        }
    }

    /// Handles output of the program.
    pub fn write(&mut self, output: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        for piece in output.chunks(PIECE) {
            self.parser.advance(&mut self.term, piece);
            self.take_scrolled();
            self.take_events(&mut events);
        }
        self.changed = true;
        events
    }

    /// Changes the size.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = clamp_size(cols, rows);
        if (self.term.columns(), self.term.screen_lines()) == (cols.into(), rows.into()) {
            return;
        }
        self.term.resize(Size { cols: cols.into(), rows: rows.into() });
        self.take_scrolled();
        // Rows moved, so we no longer know which ones were the user's.
        self.kept = self.kept.min(self.scrolled);
        self.changed = true;
    }

    /// The program is halfway a screen it wants to show in one go, at the latest at this moment.
    pub fn drawing_until(&self) -> Option<Instant> {
        if self.parser.sync_bytes_count() == 0 { None } else { self.parser.sync_timeout().sync_timeout() }
    }

    /// Shows a half-drawn screen anyway, because the program took too long.
    pub fn stop_waiting(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        self.parser.stop_sync(&mut self.term);
        self.take_scrolled();
        self.take_events(&mut events);
        self.changed = true;
        events
    }

    /// Lines that scrolled off the top.
    pub fn history(&mut self) -> &mut History {
        &mut self.history
    }

    /// The screen as it is now. Rows that did not change are shared with the previous one.
    pub fn screen(&mut self, program: Program) -> Arc<Screen> {
        let (mode, cursor, style) = (*self.term.mode(), self.term.grid().cursor.point, self.term.cursor_style());
        let shape = match style.shape {
            CursorShape::Underline => 4,
            CursorShape::Beam => 6,
            _ => 2,
        };
        let (cols, rows) = (self.term.columns() as u16, self.term.screen_lines() as u16);
        let mut meta = Meta {
            seen: program.seen,
            scrolled: self.scrolled,
            kept: self.kept,
            cols,
            rows,
            cy: cursor.line.0.clamp(0, i32::from(rows) - 1) as u16,
            cx: cursor.column.0.min(usize::from(cols) - 1) as u16,
            shape: shape - u8::from(style.blinking),
            modes: if program.keys { modes(mode).with(Modes::READS_KEYS) } else { modes(mode) },
            alt: mode.contains(TermMode::ALT_SCREEN),
            echo: program.echo,
            shell: program.shell,
        };
        let lines = if self.changed { self.read_rows(rows) } else { self.last.rows.clone() };
        // A program that moves into the user's part of the screen owns it from then on.
        let users = self.kept.saturating_sub(self.scrolled) as usize;
        if !meta.alt && users > 0 && (usize::from(meta.cy) < users || lines.iter().take(users).any(|r| used(r) > 0)) {
            self.kept = self.scrolled;
            meta.kept = self.kept;
        }
        self.changed = false;
        if self.last.meta != meta || self.last.rows != lines {
            self.last = Arc::new(Screen { meta, rows: lines });
        }
        self.last.clone()
    }

    fn read_rows(&self, rows: u16) -> Vec<Row> {
        let read = |y: u16| {
            let row = self.read_row(y.into());
            match self.last.rows.get(usize::from(y)) {
                Some(old) if **old == row => old.clone(),
                _ => Arc::new(row),
            }
        };
        (0..rows).map(read).collect()
    }

    fn read_row(&self, y: i32) -> Vec<Cell> {
        let row = &self.term.grid()[GridLine(y)];
        let mut cells: Vec<Cell> = (0..self.term.columns()).map(|x| cell(&row[Column(x)])).collect();
        mend_halves(&mut cells);
        cells
    }

    /// Moves lines that scrolled off from the emulator to our numbered history.
    fn take_scrolled(&mut self) {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let count = self.term.grid().history_size();
        for above in (1..=count as i32).rev() {
            if self.scrolled >= self.kept {
                let row = self.read_row(-above);
                self.history.push(self.scrolled, Line::whole(&row[..used(&row)]));
            }
            self.scrolled += 1;
        }
        if count > 0 {
            self.term.grid_mut().clear_history();
        }
    }

    /// Collects events, keeping only the last title and clipboard, so a program cannot flood us.
    fn take_events(&self, events: &mut Vec<Event>) {
        for event in self.events.try_iter() {
            let event = match event {
                TermEvent::PtyWrite(text) => Event::Reply(text.into_bytes()),
                TermEvent::TextAreaSizeRequest(format) => {
                    let size = WindowSize { num_lines: self.term.screen_lines() as u16, num_cols: self.term.columns() as u16, cell_width: 8, cell_height: 16 };
                    Event::Reply(format(size).into_bytes())
                }
                TermEvent::Title(title) => Event::Title(title.chars().filter(|c| !c.is_control()).take(MAX_TITLE).collect()),
                TermEvent::ResetTitle => Event::Title(String::new()),
                TermEvent::Bell => Event::Bell,
                TermEvent::ClipboardStore(_, text) if text.len() <= MAX_CLIPBOARD => Event::Clipboard(text),
                _ => continue,
            };
            let same_kind = events.iter_mut().find(|e| std::mem::discriminant(*e) == std::mem::discriminant(&event));
            match (same_kind, event) {
                (Some(Event::Reply(old)), Event::Reply(new)) => {
                    if old.len() + new.len() <= MAX_REPLY {
                        old.extend(new);
                    }
                }
                (Some(old), new) => *old = new,
                (None, new) => events.push(new),
            }
        }
    }
}

/// A wide character that was half overwritten becomes a space, so both halves always go together.
fn mend_halves(cells: &mut [Cell]) {
    let mut x = 0;
    while x < cells.len() {
        if cells[x].is_wide() && cells.get(x + 1).is_some_and(Cell::is_spacer) {
            x += 2;
            continue;
        }
        if cells[x].is_wide() || cells[x].is_spacer() {
            let style = cells[x].style;
            cells[x] = Cell { c: ' ', style: Style { flags: style.flags.without(Flags::WIDE.with(Flags::SPACER)), ..style }, extra: None };
        }
        x += 1;
    }
}

fn cell(cell: &TermCell) -> Cell {
    let c = if cell.c == '\t' || cell.c == '\0' { ' ' } else { cell.c };
    let mut marks: String = cell.zerowidth().unwrap_or_default().iter().filter(|c| !c.is_control()).collect();
    if marks.len() > MAX_MARKS {
        marks.clear();
    }
    let link = cell.hyperlink().map(|l| l.uri().to_owned()).filter(|l| is_link(l)).map(Arc::from);
    let extra = (!marks.is_empty() || link.is_some()).then(|| Arc::new(Extra { marks, link }));
    let style = Style { fg: colour(cell.fg), bg: colour(cell.bg), underline: cell.underline_color().map_or(Colour::Default, colour), flags: flags(cell.flags) };
    Cell { c: if is_base(c) { c } else { '\u{fffd}' }, style, extra }
}

fn colour(colour: Color) -> Colour {
    match colour {
        Color::Named(n) if (n as usize) <= NamedColor::BrightWhite as usize => Colour::Indexed(n as u8),
        Color::Named(_) => Colour::Default,
        Color::Indexed(i) => Colour::Indexed(i),
        Color::Spec(rgb) => Colour::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

fn flags(from: TermFlags) -> Flags {
    let table = [
        (TermFlags::INVERSE, Flags::INVERSE),
        (TermFlags::BOLD, Flags::BOLD),
        (TermFlags::ITALIC, Flags::ITALIC),
        (TermFlags::DIM, Flags::DIM),
        (TermFlags::HIDDEN, Flags::HIDDEN),
        (TermFlags::STRIKEOUT, Flags::STRIKE),
        (TermFlags::UNDERLINE, Flags::UNDERLINE),
        (TermFlags::DOUBLE_UNDERLINE, Flags::DOUBLE_UNDERLINE),
        (TermFlags::UNDERCURL, Flags::CURLY_UNDERLINE),
        (TermFlags::DOTTED_UNDERLINE, Flags::DOTTED_UNDERLINE),
        (TermFlags::DASHED_UNDERLINE, Flags::DASHED_UNDERLINE),
        (TermFlags::WIDE_CHAR, Flags::WIDE),
        (TermFlags::WIDE_CHAR_SPACER, Flags::SPACER),
    ];
    table.iter().filter(|(f, _)| from.contains(*f)).fold(Flags::default(), |all, (_, f)| all.with(*f))
}

fn modes(from: TermMode) -> Modes {
    let table = [
        (TermMode::SHOW_CURSOR, Modes::SHOW_CURSOR),
        (TermMode::APP_CURSOR, Modes::APP_CURSOR),
        (TermMode::APP_KEYPAD, Modes::APP_KEYPAD),
        (TermMode::MOUSE_REPORT_CLICK, Modes::MOUSE_CLICK),
        (TermMode::MOUSE_DRAG, Modes::MOUSE_DRAG),
        (TermMode::MOUSE_MOTION, Modes::MOUSE_MOTION),
        (TermMode::UTF8_MOUSE, Modes::MOUSE_UTF8),
        (TermMode::SGR_MOUSE, Modes::MOUSE_SGR),
        (TermMode::FOCUS_IN_OUT, Modes::FOCUS),
        (TermMode::BRACKETED_PASTE, Modes::BRACKETED_PASTE),
    ];
    table.iter().filter(|(m, _)| from.contains(*m)).fold(Modes::default(), |all, (_, m)| all.with(*m))
}
