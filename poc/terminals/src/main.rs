//! Throwaway experiment. Feeds raw terminal output to two emulator libraries and compares every cell.
//! usage: terminals FILE...   (raw PTY bytes; size read from FILE.size, "COLS ROWS"). Writes FILE.alacritty and FILE.ghostty screens.
use alacritty_terminal::{Term, event::VoidListener, grid::Dimensions, index::{Column, Line}, term::{Config, cell::Flags}, vte::ansi::{Color, NamedColor, Processor}};
use libghostty_vt::terminal::{Options, Point, PointCoordinate, Terminal};
use libghostty_vt::{screen::CellContentTag, style::{StyleColor, Underline}};
use std::time::Instant;
const HIST: usize = 10_000;
struct Size(usize, usize);
impl Dimensions for Size { fn total_lines(&self) -> usize { self.1 } fn screen_lines(&self) -> usize { self.1 } fn columns(&self) -> usize { self.0 } }

fn color(c: Color) -> String {
    match c { Color::Named(NamedColor::Foreground | NamedColor::Background) => "default".into(), Color::Named(n) => format!("{}", n as usize), Color::Indexed(i) => i.to_string(), Color::Spec(r) => format!("{:02x}{:02x}{:02x}", r.r, r.g, r.b) }
}
fn ghost(c: StyleColor) -> String {
    match c { StyleColor::None => "default".into(), StyleColor::Palette(i) => i.0.to_string(), StyleColor::Rgb(r) => format!("{:02x}{:02x}{:02x}", r.r, r.g, r.b) }
}
#[allow(non_snake_case)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("{:<12}{:>9}{:>16}{:>16}{:>14}{:>14}{:>18}", "recording", "KB", "alacritty MB/s", "ghostty MB/s", "text differs", "style differs", "scrollback a/g");
    for f in std::env::args().skip(1) {
        let b = std::fs::read(&f)?;
        let size = std::fs::read_to_string(format!("{f}.size"))?; let mut size = size.split_whitespace().map(|n| n.parse::<usize>().unwrap());
        let (W, H) = (size.next().unwrap(), size.next().unwrap());
        let mut a = Term::new(Config { scrolling_history: HIST, ..Default::default() }, &Size(W, H), VoidListener);
        let mut p: Processor = Processor::new();
        let mut g = Terminal::new(Options { cols: W as u16, rows: H as u16, max_scrollback: HIST })?;
        let (mut ta, mut tg, mut differ, mut seen) = (0.0, 0.0, 0, vec![]);
        let (mut sa, mut sg) = (vec![], vec![]); let mut looks = vec![];
        // Compare at up to 200 points, never inside an unfinished synchronized frame.
        let (on, off) = (b"\x1b[?2026h", b"\x1b[?2026l");
        let (mut cuts, mut open) = (vec![0], false);
        let step = b.len() / 200;
        for i in 0..b.len() {
            if b[i..].starts_with(on) { open = true } else if b[..i + 1].ends_with(off) { open = false }
            if !open && i + 1 - cuts[cuts.len() - 1] > step { cuts.push(i + 1) }
        }
        cuts.push(b.len());
        let mut styles = 0;
        for part in cuts.windows(2).map(|c| &b[c[0]..c[1]]) {
            let t = Instant::now(); p.advance(&mut a, part); ta += t.elapsed().as_secs_f64();
            let t = Instant::now(); g.vt_write(part); tg += t.elapsed().as_secs_f64();
            (sa, sg) = (vec![], vec![]);
            for y in 0..H {
                let (mut la, mut lg) = (vec![], vec![]);
                for x in 0..W {
                    let c = &a.grid()[Line(y as i32)][Column(x)];
                    let mut s = if c.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) { String::new() } else { c.c.to_string() };
                    if let Some(z) = c.zerowidth() { s.extend(z) }
                    la.push(s);
                    let r = g.grid_ref(Point::Active(PointCoordinate { x: x as u16, y: y as u32 }))?;
                    let t = r.style()?;
                    let look_a = (color(c.fg), color(c.bg), [Flags::BOLD, Flags::ITALIC, Flags::DIM, Flags::INVERSE, Flags::HIDDEN, Flags::STRIKEOUT].map(|f| c.flags.contains(f)), c.flags.intersects(Flags::ALL_UNDERLINES));
                    // Ghostty stores blank cells with only a background colour separately from styles.
                    let cell = r.cell()?;
                    let bg = match cell.content_tag()? { CellContentTag::BgColorPalette => Some(StyleColor::Palette(cell.bg_color_palette()?)), CellContentTag::BgColorRgb => Some(StyleColor::Rgb(cell.bg_color_rgb()?)), _ => None };
                    let look_g = (ghost(t.fg_color), ghost(bg.unwrap_or(t.bg_color)), [t.bold, t.italic, t.faint, t.inverse, t.invisible, t.strikethrough], t.underline != Underline::None);
                    if look_a != look_g { styles += 1; if looks.len() < 4 { looks.push(format!("({y},{x}) {:?} {look_a:?} vs {look_g:?}", c.c)) } }
                    let mut buf = ['\0'; 32]; let n = r.graphemes(&mut buf)?;
                    let spacer = matches!(r.cell()?.wide()?, libghostty_vt::screen::CellWide::SpacerTail | libghostty_vt::screen::CellWide::SpacerHead);
                    lg.push(if spacer { String::new() } else if n == 0 { " ".into() } else { buf[..n].iter().collect() });
                }
                for x in 0..W { if la[x] != lg[x] { differ += 1; if seen.len() < 6 { seen.push(format!("({y},{x}) {:?} vs {:?}", la[x], lg[x])) } } }
                sa.push(la.concat().trim_end().to_string()); sg.push(lg.concat().trim_end().to_string());
            }
        }
        std::fs::write(format!("{f}.alacritty"), sa.join("\n"))?; std::fs::write(format!("{f}.ghostty"), sg.join("\n"))?;
        let mb = b.len() as f64 / 1e6; let name = f.rsplit('/').next().unwrap();
        println!("{name:<12}{:>9.0}{:>16.0}{:>16.0}{differ:>14}{styles:>14}{:>18}", mb * 1e3, mb / ta, mb / tg, format!("{}/{}", a.grid().history_size(), g.scrollback_rows()?));
        for s in looks { println!("      style, alacritty vs ghostty at {s}") }
        for s in seen { println!("      alacritty vs ghostty at {s}") }
    }
    Ok(())
}
