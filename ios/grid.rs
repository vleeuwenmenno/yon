//! Runs of cells with the same colours. Keep wide glyphs at known column positions.
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use yon_screen::{Colour, Flags, Modes, Screen};

fn rgb(colour: Colour, default: u32) -> u32 {
    match colour {
        Colour::Default => default,
        Colour::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        Colour::Indexed(i @ 0..=15) => [
            0x232332, 0xff7987, 0x93d998, 0xf4cb83, 0x86afff, 0xc0a1ff, 0x83dbe8, 0xd4d3df, 0x78798b, 0xff9aab, 0xb7ecab, 0xffdfa1, 0xadcaff, 0xdbc0ff,
            0xaceefa, 0xffffff,
        ][i as usize],
        Colour::Indexed(i @ 232..) => u32::from(8 + (i - 232) * 10) * 0x10101,
        Colour::Indexed(i) => {
            let v = i - 16;
            let step = |i: u8| [0, 95, 135, 175, 215, 255][i as usize];
            u32::from_be_bytes([0, step(v / 36), step(v / 6 % 6), step(v % 6)])
        }
    }
}

#[derive(Serialize)]
struct Run {
    x: usize,
    y: usize,
    width: usize,
    text: String,
    fg: u32,
    bg: u32,
    bold: bool,
}

fn draw_row(y: usize, row: &[yon_screen::Cell], runs: &mut Vec<Run>) {
    let mut x = 0;
    while x < row.len() {
        let cell = &row[x];
        if cell.is_spacer() {
            x += 1;
            continue;
        }
        let style = cell.style;
        let flags = style.flags;
        let mut fg = rgb(style.fg, 0xf1effa);
        let mut bg = rgb(style.bg, 0x121119);
        if flags.has(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let start = x;
        let mut text = String::new();
        while x < row.len() && row[x].style == style {
            let c = &row[x];
            let width = if c.is_wide() { 2 } else { 1 };
            if flags.has(Flags::HIDDEN) {
                text.push_str(if width == 2 { "  " } else { " " });
            } else {
                text.push(c.c);
                if let Some(extra) = &c.extra {
                    text.push_str(&extra.marks);
                }
            }
            x += width;
            if width == 2 {
                break;
            }
        }
        runs.push(Run { x: start, y, width: x - start, text, fg, bg, bold: flags.has(Flags::BOLD) });
    }
}

#[derive(Serialize)]
pub struct Past {
    number: u64,
    runs: Vec<Run>,
    cost: usize,
}

#[derive(Default)]
pub struct Scrollback {
    next: u64,
    pending: VecDeque<Past>,
    cost: usize,
}

impl Scrollback {
    pub fn add(&mut self, batch: &yon_screen::Batch) -> u64 {
        for (number, line) in (batch.first..).zip(&batch.lines) {
            if number < self.next {
                continue;
            }
            let row = line.to_row(yon_screen::MAX_COLS);
            let end = row.iter().rposition(|cell| *cell != yon_screen::Cell::default()).map_or(0, |i| i + 1);
            let mut runs = Vec::new();
            draw_row(0, &row[..end], &mut runs);
            let cost = runs.iter().map(|r| r.text.len() + 96).sum::<usize>() + 32;
            self.pending.push_back(Past { number, runs, cost });
            self.next = number + 1;
            self.cost += cost;
            while self.cost > 1 << 20 || self.pending.len() > 4000 {
                self.cost -= self.pending.pop_front().unwrap().cost;
            }
        }
        self.next = self.next.max(batch.first);
        self.next
    }

    pub fn take(&mut self) -> VecDeque<Past> {
        self.cost = 0;
        std::mem::take(&mut self.pending)
    }
}

pub fn render(screen: &Screen) -> Value {
    let m = &screen.meta;
    let mut runs = Vec::new();
    for (y, row) in screen.rows.iter().enumerate() {
        draw_row(y, row, &mut runs);
    }
    json!({"scrolled":m.scrolled,"alternate":m.alt,"cols":m.cols,"rows":m.rows,"cx":m.cx,"cy":m.cy,"cursor":m.modes.has(Modes::SHOW_CURSOR),"app_cursor":m.modes.has(Modes::APP_CURSOR),"runs":runs})
}

#[test]
fn keep_wide_cells_and_hide_concealed_text() {
    let mut t = yon_screen::Terminal::new(20, 2, 0);
    t.write("界a\x1b[8msecret".as_bytes());
    let s = t.screen(yon_screen::Program { seen: 0, echo: true, keys: false, shell: false });
    let view = render(&s);
    assert_eq!(view["runs"][0]["width"], 2);
    assert_eq!(view["runs"][1]["x"], 2);
    assert!(!view.to_string().contains("secret"));
}

#[test]
fn scrollback_survives_resize_and_replayed_batches() {
    let mut terminal = yon_screen::Terminal::new(20, 4, 0);
    terminal.write("one\r\n界\r\n\x1b[8msecret\x1b[0m\r\nfour".as_bytes());
    terminal.resize(20, 2);
    terminal.resize(20, 4);
    terminal.write(b"\r\n5\r\n6\r\n7");
    let batch = terminal.history().from(0, 100).unwrap();
    let mut history = Scrollback::default();
    let end = history.add(&batch);
    assert_eq!(history.add(&batch), end);
    let rows = history.take();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].runs[0].text, "one");
    assert_eq!(rows[1].runs[0].width, 2);
    assert!(!json!(rows).to_string().contains("secret"));
    assert_eq!(history.add(&batch), end);
    assert!(history.take().is_empty());
}
