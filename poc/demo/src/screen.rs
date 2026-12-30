//! The screen both sides agree on, and the difference between two of them.
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const WIDE: u16 = 1 << 5;
pub const SPACER: u16 = 1 << 6;
pub const DIM: u16 = 1 << 7;
pub const INVERSE: u16 = 1;

/// Colours: 0 default, 1<<24|index, 2<<24|rgb. Flags: alacritty's cell flags.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub struct Style { pub fg: u32, pub bg: u32, pub fl: u16 }
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cell { pub c: char, pub z: Option<Box<str>>, pub s: Style }
impl Default for Cell { fn default() -> Self { Cell { c: ' ', z: None, s: Style::default() } } }
impl Cell { pub fn blank(&self) -> bool { *self == Cell::default() } }
pub type Row = Arc<Vec<Cell>>;
pub fn used(r: &[Cell]) -> usize { r.iter().rposition(|c| !c.blank()).map_or(0, |i| i + 1) }

/// Cells of one style next to each other. Marks (accents, joined emoji) travel separately.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Run { pub x: u16, pub s: Style, pub t: Text }
#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Text { Str(String), Rep(char, u16) }
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Line { pub runs: Vec<Run>, pub marks: Vec<(u16, String)> }

pub fn encode(old: Option<&[Cell]>, new: &[Cell]) -> Line {
    let (mut l, mut x, blank) = (Line::default(), 0, Cell::default());
    let same = |x: usize| new[x] == *old.map_or(&blank, |o| o.get(x).unwrap_or(&blank));
    while x < new.len() {
        if same(x) { x += 1; continue }
        let (a, s, mut t) = (x, new[x].s, String::new());
        while x < new.len() && new[x].s == s && !same(x) {
            t.push(new[x].c);
            if let Some(z) = &new[x].z { l.marks.push((x as u16, z.to_string())) }
            x += 1;
        }
        let first = new[a].c;
        let t = if x - a > 3 && t.chars().all(|c| c == first) { Text::Rep(first, (x - a) as u16) } else { Text::Str(t) };
        l.runs.push(Run { x: a as u16, s, t });
    }
    l
}
pub fn apply(row: &mut Vec<Cell>, l: &Line) {
    let mut put = |x: usize, c: char, s: Style| if let Some(cell) = row.get_mut(x) { *cell = Cell { c, z: None, s } };
    for r in &l.runs {
        match &r.t {
            Text::Str(t) => t.chars().enumerate().for_each(|(i, c)| put(r.x as usize + i, c, r.s)),
            Text::Rep(c, n) => (0..*n as usize).for_each(|i| put(r.x as usize + i, *c, r.s)),
        }
    }
    for (x, z) in &l.marks { if let Some(c) = row.get_mut(*x as usize) { c.z = Some(z.as_str().into()) } }
}

/// Everything about the screen besides its cells.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub struct Meta {
    /// Keystroke bytes this screen already contains.
    pub ack: u64,
    /// Lines that have scrolled off the top of the main screen since the start.
    pub scrolled: u64,
    /// Lines before this one belong to the user's own terminal: never drawn over, only scrolled.
    pub keep: u64,
    pub cols: u16, pub rows: u16, pub cy: u16, pub cx: u16,
    pub modes: u32, pub shape: u8,
    pub alt: bool,
    /// The program shows what is typed: false for password prompts.
    pub echo: bool,
    /// The shell itself is in the foreground, not a program it started.
    pub shell: bool,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Screen { pub m: Meta, pub rows: Vec<Row> }
impl Screen {
    pub fn blank(cols: u16, rows: u16) -> Self {
        let r: Row = Arc::new(vec![Cell::default(); cols as usize]);
        Screen { m: Meta { cols, rows, ..Default::default() }, rows: vec![r; rows as usize] }
    }
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Frame { pub id: u64, pub base: u64, pub m: Meta, pub lines: Vec<(u16, Line)> }

/// The screen `new` could most cheaply be drawn from: `old`, scrolled as far as it has moved since.
fn start(old: &Screen, m: &Meta) -> Screen {
    if old.m.cols != m.cols || old.m.rows != m.rows || old.m.alt != m.alt { return Screen::blank(m.cols, m.rows) }
    let mut s = old.clone();
    let n = if m.alt { 0 } else { (m.scrolled.saturating_sub(old.m.scrolled) as usize).min(s.rows.len()) };
    if n > 0 { s.rows.drain(..n); let b = Arc::new(vec![Cell::default(); m.cols as usize]); s.rows.resize(m.rows as usize, b) }
    s
}
pub fn diff(id: u64, base: u64, old: Option<&Screen>, new: &Screen) -> Frame {
    let s = old.map_or_else(|| Screen::blank(new.m.cols, new.m.rows), |o| start(o, &new.m));
    let lines = new.rows.iter().zip(&s.rows).enumerate().filter(|(_, (n, o))| !Arc::ptr_eq(n, o) && n != o).map(|(y, (n, o))| (y as u16, encode(Some(o), n))).collect();
    Frame { id, base, m: new.m, lines }
}
pub fn patch(old: Option<&Screen>, f: &Frame) -> Screen {
    let mut s = old.map_or_else(|| Screen::blank(f.m.cols, f.m.rows), |o| start(o, &f.m));
    for (y, l) in &f.lines { if let Some(r) = s.rows.get_mut(*y as usize) { apply(Arc::make_mut(r), l) } }
    s.m = f.m; s
}

pub fn pack<T: Serialize>(v: &T) -> Vec<u8> {
    use std::io::Write;
    let raw = postcard::to_stdvec(v).expect("serialise");
    let mut z = flate2::write::DeflateEncoder::new(vec![1], flate2::Compression::best()); // one update at a time: no shared history
    let _ = z.write_all(&raw); let z = z.finish().expect("deflate");
    if z.len() < raw.len() + 1 { z } else { [&[0], raw.as_slice()].concat() }
}
pub fn unpack<T: for<'a> Deserialize<'a>>(b: &[u8]) -> anyhow::Result<T> {
    use std::io::Read;
    let (tag, body) = b.split_first().ok_or_else(|| anyhow::anyhow!("empty"))?;
    if *tag == 0 { return Ok(postcard::from_bytes(body)?) }
    let mut v = vec![]; flate2::read::DeflateDecoder::new(body).take(32 << 20).read_to_end(&mut v)?;
    Ok(postcard::from_bytes(&v)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diff_then_patch_gives_the_new_screen() {
        let mut n = 7u64; let mut rnd = move |m: u64| { n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (n >> 33) % m };
        let mut old = Screen::blank(40, 12);
        for i in 0..3000 {
            let mut new = old.clone(); new.m.scrolled += rnd(3) * rnd(2) * rnd(7); new.m.ack = i; new.m.alt = rnd(9) == 0;
            for _ in 0..rnd(30) {
                let (y, x) = (rnd(12) as usize, rnd(40) as usize); let r = Arc::make_mut(&mut new.rows[y]);
                r[x] = Cell { c: ['a', ' ', 'é', '日', '─'][rnd(5) as usize], z: (rnd(9) == 0).then(|| "\u{301}".into()), s: Style { fg: rnd(3) as u32, bg: 0, fl: rnd(2) as u16 } };
            }
            let f: Frame = unpack(&pack(&diff(2, 1, Some(&old), &new))).unwrap();
            assert!(patch(Some(&old), &f) == new); old = new;
        }
    }
}
