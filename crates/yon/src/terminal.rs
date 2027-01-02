//! The user's own terminal: raw mode, size, keyboard, and where the cursor is.

use crate::system::{self, Keyboard};
use anyhow::Result;
use std::io::{IsTerminal, Write};
use std::time::Duration;
use tokio::sync::mpsc;
use yon_wire::message::MAX_WAITING_INPUT;

pub use crate::system::Prompt;

/// A terminal answers at once, unless it is itself far away.
const CURSOR_PATIENCE: Duration = Duration::from_millis(1500);
/// Keys that may wait for us: this many pieces of at most this size. Beyond that they stay with
/// the terminal, which makes whoever writes them wait.
const KEYS_AHEAD: usize = 16;
const KEYS: usize = 4 << 10;

/// Every key goes to us, until dropped.
pub fn raw_mode() -> Result<system::RawMode> {
    anyhow::ensure!(std::io::stdin().is_terminal() && std::io::stdout().is_terminal(), "this needs a terminal for both input and output");
    system::RawMode::start()
}

/// Columns and rows.
pub fn size() -> (u16, u16) {
    system::size().filter(|(cols, rows)| *cols > 0 && *rows > 0).unwrap_or((80, 24))
}

pub fn write(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

/// Reads the keyboard from now on, on a thread of its own. Closes when the terminal is gone.
pub fn keyboard() -> mpsc::Receiver<Vec<u8>> {
    let (send, receive) = mpsc::channel(KEYS_AHEAD);
    std::thread::spawn(move || {
        let mut keyboard = Keyboard::new();
        pass_keys(|| keyboard.read(), &send);
    });
    receive
}

/// Passes on what is typed, waiting while there is no room.
fn pass_keys(mut read: impl FnMut() -> Option<Vec<u8>>, send: &mpsc::Sender<Vec<u8>>) {
    while let Some(keys) = read() {
        for piece in keys.chunks(KEYS) {
            if send.blocking_send(piece.to_vec()).is_err() {
                return;
            }
        }
    }
}

/// The row the cursor is on, moving to an empty row if needed. What was typed in the meantime is
/// added to `typed`.
pub async fn cursor_row(keyboard: &mut mpsc::Receiver<Vec<u8>>, typed: &mut Vec<u8>) -> u16 {
    let answer = position(keyboard, typed, CURSOR_PATIENCE).await;
    let last = size().1 - 1;
    match answer {
        Some((row, 0)) => row.min(last),
        Some((row, _)) => {
            write("\r\n");
            (row + 1).min(last)
        }
        // It does not tell. The bottom row is certainly below everything.
        None => {
            write(&format!("\x1b[{};1H\r\n", last + 1));
            last
        }
    }
}

/// Ask without moving the cursor. Preserve any interleaved keystrokes.
pub async fn position(keyboard: &mut mpsc::Receiver<Vec<u8>>, typed: &mut Vec<u8>, patience: Duration) -> Option<(u16, u16)> {
    write("\x1b[6n");
    let mut bytes = Vec::new();
    let answer = tokio::time::timeout(patience, async {
        while let Some(more) = keyboard.recv().await {
            bytes.extend(more);
            if let Some(report) = take_report(&mut bytes) {
                return Some(report);
            }
            // The answer comes at once, unless something writes without end: do not keep all that.
            if bytes.len() > MAX_WAITING_INPUT / 4 {
                break;
            }
        }
        None
    });
    let answer = answer.await.ok().flatten();
    typed.append(&mut bytes);
    answer
}

/// Finds and removes the answer `ESC [ row ; column R`, counted from 1. Returns it counted from 0.
pub fn take_report(bytes: &mut Vec<u8>) -> Option<(u16, u16)> {
    for start in 0..bytes.len() {
        let Some(rest) = bytes[start..].strip_prefix(b"\x1b[") else { continue };
        let Some(end) = rest.iter().position(|b| !b.is_ascii_digit() && *b != b';').filter(|i| rest[*i] == b'R') else { continue };
        let Some((row, column)) = std::str::from_utf8(&rest[..end]).ok()?.split_once(';') else { continue };
        let (Ok(row), Ok(column)) = (row.parse::<u16>(), column.parse::<u16>()) else { continue };
        bytes.drain(start..start + 2 + end + 1);
        return Some((row.saturating_sub(1), column.saturating_sub(1)));
    }
    None
}

/// Notices `~.` at the start of a line, which leaves at once, as in SSH.
pub struct Escape {
    line_start: bool,
    held: bool,
    pasting: bool,
    matched: usize,
}

impl Escape {
    pub fn new() -> Self {
        Self { line_start: true, held: false, pasting: false, matched: 0 }
    }

    /// What to pass on, and whether to leave.
    pub fn filter(&mut self, bytes: Vec<u8>) -> (Vec<u8>, bool) {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        for byte in bytes {
            // Bracketed paste delimiters can straddle reads. Forward them unchanged.
            let marker = if self.pasting { b"\x1b[201~" } else { b"\x1b[200~" };
            if byte == marker[self.matched] {
                self.matched += 1;
                if self.matched == marker.len() {
                    self.pasting = !self.pasting;
                    self.matched = 0;
                }
            } else {
                self.matched = usize::from(byte == marker[0]);
            }
            if std::mem::take(&mut self.held) {
                match byte {
                    b'.' => return (out, true),
                    b'~' => {}
                    _ => out.push(b'~'),
                }
            } else if byte == b'~' && self.line_start && !self.pasting {
                self.held = true;
                continue;
            }
            out.push(byte);
            self.line_start = byte == b'\r';
        }
        (out, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_wait_for_room_and_all_arrive_in_order() {
        let (send, mut receive) = mpsc::channel(1);
        let typed: Vec<u8> = (0..3 * KEYS + 7).map(|i| i as u8).collect();
        let mut once = Some(typed.clone());
        let reader = std::thread::spawn(move || pass_keys(|| once.take(), &send));
        let mut arrived = Vec::new();
        while let Some(keys) = receive.blocking_recv() {
            assert!(keys.len() <= KEYS);
            arrived.extend(keys);
        }
        reader.join().unwrap();
        assert_eq!(arrived, typed);
    }

    #[test]
    fn finds_the_cursor_between_keystrokes() {
        let mut bytes = b"ls\x1b[A\x1b[12;1R\r".to_vec();
        assert_eq!(take_report(&mut bytes), Some((11, 0)));
        assert_eq!(bytes, b"ls\x1b[A\r");
        assert_eq!(take_report(&mut bytes), None);
        assert_eq!(take_report(&mut b"\x1b[12;".to_vec()), None, "not complete yet");
    }

    #[test]
    fn pasted_tildes_are_literal_even_across_reads() {
        let paste = b"\x1b[200~a\r~.\r~~\r\x1b[201~";
        for size in 1..=paste.len() {
            let mut escape = Escape::new();
            let mut sent = Vec::new();
            for chunk in paste.chunks(size) {
                let (bytes, leave) = escape.filter(chunk.to_vec());
                assert!(!leave);
                sent.extend(bytes);
            }
            assert_eq!(sent, paste);
            assert!(escape.filter(b"\r~.".to_vec()).1);
        }
    }

    #[test]
    fn tilde_dot_leaves_only_at_the_start_of_a_line() {
        let run = |chunks: &[&str]| {
            let (mut escape, mut out) = (Escape::new(), Vec::new());
            for chunk in chunks {
                let (bytes, leave) = escape.filter(chunk.as_bytes().to_vec());
                out.extend(bytes);
                if leave {
                    return (String::from_utf8(out).unwrap(), true);
                }
            }
            (String::from_utf8(out).unwrap(), false)
        };
        assert_eq!(run(&["~."]), ("".into(), true));
        assert_eq!(run(&["ls\r", "~", "."]), ("ls\r".into(), true));
        assert_eq!(run(&["ls ~", "."]), ("ls ~.".into(), false));
        assert_eq!(run(&["~/bin/x\r"]), ("~/bin/x\r".into(), false));
        assert_eq!(run(&["~", "~", "."]), ("~.".into(), false));
    }
}
