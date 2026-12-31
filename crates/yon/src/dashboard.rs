//! `yon stat` in a terminal: every session, live.

use crate::stats::{Kind, Stats, bytes, sample, time};
use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, HighlightSpacing, Padding, Paragraph, Row, Sparkline, Table, TableState};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

const ACCENT: Color = Color::Magenta;
const DOWN: Color = Color::Cyan;
const UP: Color = Color::Magenta;
/// Below this width, tables have fewer columns, and cards go below each other if there is room.
const WIDE: u16 = 96;
/// Rows of a card, with its border.
const CARD: u16 = 8;

struct Dashboard {
    sessions: Vec<(String, Stats)>,
    /// The session that is shown in full.
    chosen: Option<String>,
}

pub fn run(dir: PathBuf) -> Result<()> {
    let (send, news) = mpsc::channel();
    std::thread::spawn(move || {
        while send.send(sample(&dir)).is_ok() {
            std::thread::sleep(Duration::from_secs(1));
        }
    });
    let mut terminal = ratatui::try_init()?;
    let mut dashboard = Dashboard { sessions: Vec::new(), chosen: None };
    let result = loop {
        while let Ok(sessions) = news.try_recv() {
            dashboard.sessions = sessions;
        }
        if let Err(e) = terminal.draw(|frame| dashboard.draw(frame)) {
            break Err(e.into());
        }
        match event::poll(Duration::from_millis(100)).and_then(|ready| if ready { event::read().map(Some) } else { Ok(None) }) {
            Ok(Some(Event::Key(key))) if key.is_press() => match key.code {
                KeyCode::Char('q') | KeyCode::Esc => break Ok(()),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break Ok(()),
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => dashboard.choose(1),
                KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => dashboard.choose(-1),
                _ => {}
            },
            Ok(_) => {}
            Err(e) => break Err(e.into()),
        }
    };
    ratatui::restore();
    result
}

impl Dashboard {
    fn position(&self) -> usize {
        self.sessions.iter().position(|(id, _)| Some(id) == self.chosen.as_ref()).unwrap_or(0)
    }

    fn choose(&mut self, step: isize) {
        let count = self.sessions.len().max(1) as isize;
        let next = (self.position() as isize + step).rem_euclid(count) as usize;
        self.chosen = self.sessions.get(next).map(|(id, _)| id.clone());
    }

    fn draw(&self, frame: &mut Frame) {
        let list = (self.sessions.len() as u16 + 3).min(frame.area().height / 3).max(4);
        let gap = u16::from(frame.area().height > 24);
        let [header, _, list, rest, footer] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(gap), Constraint::Length(list), Constraint::Min(0), Constraint::Length(1)])
                .areas(frame.area());
        let count = match self.sessions.len() {
            1 => "1 session".into(),
            n => format!("{n} sessions"),
        };
        frame.render_widget(Line::from(vec![" yon stat ".bold().fg(Color::Black).bg(ACCENT), "  ".into(), count.dim()]), header);
        let key = |key: &'static str, does: &'static str| [key.fg(ACCENT), " ".into(), does.dim(), "   ".into()];
        let keys = [key(" ↑↓", "choose a session"), key("q", "leave")];
        frame.render_widget(Line::from(keys.concat()), footer);

        let Some((_, chosen)) = self.sessions.get(self.position()) else {
            let text = vec![
                Line::from("No sessions".bold()),
                Line::default(),
                Line::from(vec!["Start one with ".dim(), "yon HOST".fg(DOWN), ", and it shows up here.".dim()]),
            ];
            let [_, middle, _] = Layout::vertical([Constraint::Fill(1), Constraint::Length(3), Constraint::Fill(1)]).areas(list.union(rest));
            return frame.render_widget(Paragraph::new(text).centered(), middle);
        };
        self.draw_list(frame, list);
        draw_session(frame, rest, chosen);
    }

    fn draw_list(&self, frame: &mut Frame, area: Rect) {
        let head = ["", "server", "for", "↓ now", "↑ now", "total", "round trip", "lost"];
        let right = |text: String| Cell::from(Line::from(text).right_aligned());
        let rows = self.sessions.iter().map(|(_, s)| {
            Row::new([
                Cell::from(if s.connected { "●".fg(Color::Green) } else { "●".fg(Color::Red) }),
                Cell::from(s.host.clone().bold()),
                Cell::from(kind(s.kind).dim()),
                right(format!("{}/s", bytes(s.received_per_second))).fg(DOWN),
                right(format!("{}/s", bytes(s.sent_per_second))).fg(UP),
                right(bytes((s.sent + s.received) as f64)),
                right(format!("{:.0} ms", s.round_trip_ms)),
                right(format!("{:.1} %", lost(s))).fg(if lost(s) >= 2.0 { Color::Yellow } else { Color::Reset }),
            ])
        });
        let head = head.iter().enumerate().map(|(n, name)| if n > 2 { right((*name).into()) } else { Cell::from(*name) });
        let sizes = |w| if w == 9 { Constraint::Min(w) } else { Constraint::Length(w) };
        let widths = [1, 20, 9, 12, 12, 10, 10, 7].map(sizes);
        let table = Table::new(rows, widths)
            .header(Row::new(head).dim())
            .highlight_symbol(Line::from("▌".fg(ACCENT)))
            .highlight_spacing(HighlightSpacing::Always)
            .block(panel("sessions"));
        frame.render_stateful_widget(table, area, &mut TableState::new().with_selected((self.sessions.len() > 1).then(|| self.position())));
    }
}

fn draw_session(frame: &mut Frame, area: Rect, s: &Stats) {
    let cards = [connection_card(s), kind_card(s), data_card(s)];
    let tunnels = if s.tunnels.is_empty() { 0 } else { s.tunnels.len() as u16 + 3 };
    let is_wide = area.width >= WIDE || area.height < 1 + tunnels + 3 * CARD;
    let cards_height = if is_wide { CARD } else { CARD * 3 };
    let left = area.height.saturating_sub(1 + tunnels + cards_height);
    let charts = if left >= 4 { left } else { 0 };
    let [title, charts, tunnels, cards_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(charts), Constraint::Length(tunnels), Constraint::Length(cards_height)]).areas(area);

    let state =
        if s.connected { format!("connected for {}", time(s.connected_seconds)).fg(Color::Green) } else { "no connection, trying".fg(Color::Red).bold() };
    frame.render_widget(Line::from(vec![" ".into(), s.host.clone().bold(), "  ".into(), s.address.clone().dim(), "  ".into(), state]), title);

    let [down, up] = Layout::horizontal([Constraint::Fill(1); 2]).areas(charts);
    draw_chart(frame, down, "↓ down", DOWN, &s.received_history, s.received_per_second);
    draw_chart(frame, up, "↑ up", UP, &s.sent_history, s.sent_per_second);
    if !s.tunnels.is_empty() {
        draw_tunnels(frame, tunnels, s);
    }
    let direction = if is_wide { Direction::Horizontal } else { Direction::Vertical };
    let places = Layout::new(direction, [Constraint::Fill(1); 3]).split(cards_area);
    for ((name, lines), place) in cards.into_iter().zip(places.iter()) {
        let block = panel(name);
        let width = usize::from(block.inner(*place).width);
        let lines: Vec<_> = lines.into_iter().map(|line| fitted(line, width)).collect();
        frame.render_widget(Paragraph::new(lines).block(block), *place);
    }
}

/// The last minute, newest at the right.
fn draw_chart(frame: &mut Frame, area: Rect, name: &str, colour: Color, history: &[u64], now: f64) {
    let most = history.iter().copied().max().unwrap_or(0);
    let title = Line::from(vec![format!(" {name} ").fg(colour).bold(), format!("{}/s now · {}/s peak ", bytes(now), bytes(most as f64)).dim()]);
    let block = Block::bordered().border_type(BorderType::Rounded).border_style(Style::new().dim()).title(title);
    let width = usize::from(block.inner(area).width);
    // Each column stands for a part of the minute, and shows the most of it.
    let second = |x: usize| (60 * x / width.max(1)).min(60);
    let at = |second: usize| (second + history.len()).checked_sub(60).map_or(0, |i| history.get(i).copied().unwrap_or(0));
    let bars: Vec<u64> = (0..width).map(|x| (second(x)..second(x + 1).max(second(x) + 1)).map(at).max().unwrap_or(0)).collect();
    frame.render_widget(Sparkline::default().data(bars).max(most.max(1)).style(colour).block(block), area);
}

fn draw_tunnels(frame: &mut Frame, area: Rect, s: &Stats) {
    let right = |text: String| Cell::from(Line::from(text).right_aligned());
    let is_wide = area.width >= WIDE;
    // Name, width, and whether a narrow terminal has it too.
    let columns = [
        ("port here", 10, true),
        ("leads to", 0, true),
        ("open", 4, true),
        ("so far", 6, false),
        ("↓ now", 10, true),
        ("↓ total", 8, false),
        ("↑ now", 10, true),
        ("↑ total", 8, false),
    ];
    let is_shown = |n: usize| is_wide || columns[n].2;
    let choose = |cells: [Cell<'static>; 8]| Row::new(cells.into_iter().enumerate().filter(|(n, _)| is_shown(*n)).map(|(_, cell)| cell));
    let mut heads = columns.iter().enumerate().map(|(n, (name, ..))| if n > 1 { right((*name).into()) } else { Cell::from(*name) });
    let head = choose(std::array::from_fn(|_| heads.next().unwrap_or_default()));
    let rows = s.tunnels.iter().map(|t| {
        choose([
            Cell::from(t.port.clone().bold()),
            Cell::from(Line::from(vec!["→ ".dim(), t.to.clone().into()])),
            right(t.open.to_string()).fg(if t.open > 0 { Color::Green } else { Color::Reset }),
            right(t.opened.to_string()),
            right(format!("{}/s", bytes(t.received_per_second))).fg(DOWN),
            right(bytes(t.received as f64)),
            right(format!("{}/s", bytes(t.sent_per_second))).fg(UP),
            right(bytes(t.sent as f64)),
        ])
    });
    let widths = columns
        .iter()
        .enumerate()
        .filter(|(n, _)| is_shown(*n))
        .map(|(_, (_, width, _))| if *width == 0 { Constraint::Min(12) } else { Constraint::Length(*width) });
    frame.render_widget(Table::new(rows, widths.collect::<Vec<_>>()).header(head.dim()).block(panel("tunnels")), area);
}

type Card = (&'static str, Vec<Line<'static>>);

/// A name and its value.
fn fact(name: &'static str, value: impl Into<Span<'static>>, more: String) -> Line<'static> {
    Line::from(vec![format!("{name:<13}").dim(), value.into(), more.dim()])
}

/// Leaves out the remark at the end, and then the space after the name, rather than half a word.
fn fitted(mut line: Line<'static>, width: usize) -> Line<'static> {
    if line.width() > width && line.spans.len() > 2 {
        line.spans.pop();
    }
    if line.width() > width
        && let [name, _] = &mut line.spans[..]
    {
        name.content = format!("{} ", name.content.trim_end()).into();
    }
    line
}

fn connection_card(s: &Stats) -> Card {
    let trip = if s.round_trip_ms > 300.0 { Color::Yellow } else { Color::Green };
    let lines = vec![
        fact("round trip", format!("{:.0} ms", s.round_trip_ms).fg(trip).bold(), format!("  {:.0} to {:.0} so far", s.round_trip_min_ms, s.round_trip_max_ms)),
        fact(
            "lost",
            format!("{:.1} %", lost(s)).fg(if lost(s) >= 2.0 { Color::Yellow } else { Color::Green }).bold(),
            format!("  {} of {} packets", s.lost_packets, s.packets),
        ),
        fact("reconnected", s.connections.saturating_sub(1).to_string().bold(), " times".into()),
        fact("session", time(s.seconds).bold(), " old".into()),
        fact("encryption", "post-quantum".fg(Color::Green), String::new()),
    ];
    ("connection", lines)
}

fn kind_card(s: &Stats) -> Card {
    match s.kind {
        Kind::Terminal => {
            let waiting = if s.waiting_ms > 3000 { Color::Red } else { Color::Reset };
            let lines = vec![
                fact("keys shown", format!("after {:.0} ms", s.key_ms).fg(Color::Green).bold(), format!("  95 % within {:.0}", s.key_p95_ms)),
                fact("waiting", format!("{:.1} s", s.waiting_ms as f64 / 1000.0).fg(waiting).bold(), "  the oldest key".into()),
                fact("guessed", s.guessed.to_string().bold(), format!("  {} wrong", s.guessed_wrong)),
                fact("updates", s.screens.to_string().bold(), String::new()),
                fact("first screen", format!("{:.2} s", s.first_screen_ms / 1000.0).bold(), String::new()),
            ];
            ("typing", lines)
        }
        Kind::Command => (
            "command",
            vec![fact("output", bytes(s.output_bytes as f64).bold(), String::new()), fact("input", bytes(s.input_bytes as f64).bold(), String::new())],
        ),
        Kind::Tunnels => {
            let sum = |count: fn(&crate::stats::TunnelStats) -> u64| s.tunnels.iter().map(count).sum::<u64>().to_string();
            (
                "tunnels only",
                vec![
                    fact("ports", s.tunnels.len().to_string().bold(), String::new()),
                    fact("open now", sum(|t| t.open).bold(), String::new()),
                    fact("so far", sum(|t| t.opened).bold(), String::new()),
                ],
            )
        }
    }
}

/// What all those bytes were, as one bar and in numbers.
fn data_card(s: &Stats) -> Card {
    const BAR: usize = 22; // fits a card in a terminal of 80 columns
    let total = s.sent + s.received;
    let contents = [
        ("screens", s.screen_bytes + s.history_bytes, Color::Cyan),
        ("typed", s.typed, Color::Yellow),
        ("in and out", s.input_bytes + s.output_bytes, Color::Cyan),
        ("tunnels", s.tunnels_sent + s.tunnels_received, Color::Blue),
    ];
    let packaging = total.saturating_sub(contents.iter().map(|(_, size, _)| size).sum());
    let parts: Vec<_> = contents.into_iter().filter(|(_, size, _)| *size > 0).chain([("packaging", packaging, Color::DarkGray)]).collect();
    let (mut bar, mut sum, mut drawn) = (Vec::new(), 0, 0);
    for (_, size, colour) in &parts {
        sum += size;
        let end = (sum * BAR as u64 / total.max(1)) as usize;
        bar.push("█".repeat(end.saturating_sub(drawn)).fg(*colour));
        drawn = end.max(drawn);
    }
    let mut lines = vec![fact("total", bytes(total as f64).bold(), format!("  ø {}/s", bytes(total as f64 / s.seconds.max(1) as f64))), Line::from(bar)];
    for (name, size, colour) in &parts {
        lines.push(Line::from(vec![
            "■ ".fg(*colour),
            format!("{name:<10}").dim(),
            bytes(*size as f64).into(),
            format!("  {:.0} %", 100.0 * *size as f64 / total.max(1) as f64).dim(),
        ]));
    }
    if let Some(printed) = s.printed.filter(|p| *p > total) {
        lines[0] = fact("total", bytes(total as f64).bold(), format!("  of {} shown", bytes(printed as f64)));
    }
    ("data", lines)
}

fn panel(name: &'static str) -> Block<'static> {
    let title = Line::from(format!(" {name} ").fg(ACCENT).bold());
    Block::bordered().border_type(BorderType::Rounded).border_style(Style::new().dim()).padding(Padding::horizontal(1)).title(title)
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Terminal => "terminal",
        Kind::Command => "command",
        Kind::Tunnels => "tunnels",
    }
}

fn lost(s: &Stats) -> f64 {
    100.0 * s.lost_packets as f64 / s.packets.max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::TunnelStats;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn show(dashboard: &Dashboard, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| dashboard.draw(frame)).unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn it_fits_every_size() {
        let tunnel = TunnelStats { port: "8081".into(), to: "db:80".into(), open: 2, opened: 9, received: 2_000_000, ..TunnelStats::default() };
        let terminal = Stats { host: "far".into(), connected: true, received: 3000, sent: 1000, received_history: vec![0, 5, 10], ..Stats::default() };
        let tunnels = Stats { host: "near".into(), kind: Kind::Tunnels, tunnels: vec![tunnel], ..Stats::default() };
        let mut dashboard = Dashboard { sessions: vec![("1".into(), terminal), ("2".into(), tunnels)], chosen: None };
        let text = show(&dashboard, 120, 40);
        assert!(text.contains("keys shown") && text.contains("4.0 KB") && !text.contains("leads to"), "{text}");
        dashboard.choose(1);
        let text = show(&dashboard, 120, 40);
        assert!(text.contains("db:80") && text.contains("no connection"), "{text}");
        dashboard.choose(1);
        assert_eq!(dashboard.position(), 0, "after the last comes the first");
        let short = Dashboard { sessions: vec![("1".into(), Stats { received_history: vec![0, 900, 0, 0, 0], ..Stats::default() })], chosen: None };
        for width in 60..130 {
            let text = show(&short, width, 40);
            assert!(text.contains('█'), "a peak is never left out: {width}\n{text}");
        }
        for (width, height) in [(1, 1), (20, 5), (40, 12), (80, 24), (95, 60), (300, 100)] {
            show(&dashboard, width, height);
        }
        dashboard.sessions.clear();
        assert!(show(&dashboard, 60, 20).contains("No sessions"));
    }
}
