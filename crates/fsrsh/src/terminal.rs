//! The user's own terminal: raw mode, size, keyboard, and where the cursor is.

use anyhow::{Context, Result};
use rustix::stdio::{stdin, stdout};
use rustix::termios::{LocalModes, OptionalActions, Termios, isatty, tcgetattr, tcgetwinsize, tcsetattr};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;
use tokio::sync::mpsc;

/// A terminal answers at once, unless it is itself far away.
const CURSOR_PATIENCE: Duration = Duration::from_millis(1500);

/// Every key goes to us, until dropped.
pub struct RawMode(Termios);

impl RawMode {
    pub fn start() -> Result<Self> {
        anyhow::ensure!(isatty(stdin()) && isatty(stdout()), "this needs a terminal for both input and output");
        let old = tcgetattr(stdin()).context("cannot control the terminal")?;
        let mut raw = old.clone();
        raw.make_raw();
        tcsetattr(stdin(), OptionalActions::Drain, &raw)?;
        Ok(Self(old))
    }
}
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = tcsetattr(stdin(), OptionalActions::Drain, &self.0);
    }
}

/// Columns and rows.
pub fn size() -> (u16, u16) {
    match tcgetwinsize(stdout()) {
        Ok(size) if size.ws_col > 0 && size.ws_row > 0 => (size.ws_col, size.ws_row),
        _ => (80, 24),
    }
}

pub fn write(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

/// A question on the user's terminal, even if our input and output go elsewhere. Dropping it
/// leaves the terminal as it was.
pub struct Prompt {
    terminal: File,
    old: Termios,
}

impl Prompt {
    pub fn start(question: &str, hidden: bool) -> Result<Self> {
        let mut terminal = File::options().read(true).write(true).open("/dev/tty").context("no terminal")?;
        terminal.write_all(question.replace("\r\n", "\n").as_bytes())?;
        let old = tcgetattr(&terminal)?;
        if hidden {
            let mut quiet = old.clone();
            quiet.local_modes.remove(LocalModes::ECHO);
            quiet.local_modes.insert(LocalModes::ECHONL);
            tcsetattr(&terminal, OptionalActions::Flush, &quiet)?;
        }
        Ok(Self { terminal, old })
    }

    /// Waits for a line. On a thread of its own, so that waiting can be given up.
    pub async fn answer(&mut self) -> Result<String> {
        let terminal = self.terminal.try_clone()?;
        let read = tokio::task::spawn_blocking(move || {
            let mut answer = String::new();
            BufReader::new(terminal).read_line(&mut answer).map(|count| (count, answer))
        });
        let (count, answer) = read.await??;
        anyhow::ensure!(count > 0, "no answer");
        Ok(answer.trim_end_matches(['\r', '\n']).to_owned())
    }
}
impl Drop for Prompt {
    fn drop(&mut self) {
        let _ = tcsetattr(&self.terminal, OptionalActions::Now, &self.old);
    }
}

/// Reads the keyboard from now on, on a thread of its own. Closes when the terminal is gone.
pub fn keyboard() -> mpsc::UnboundedReceiver<Vec<u8>> {
    let (send, receive) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        loop {
            match std::io::stdin().lock().read(&mut buffer) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Ok(count @ 1..) if send.send(buffer[..count].to_vec()).is_ok() => {}
                _ => return,
            }
        }
    });
    receive
}

/// The row the cursor is on, moving to an empty row if needed. What was typed in the meantime is
/// added to `typed`.
pub async fn cursor_row(keyboard: &mut mpsc::UnboundedReceiver<Vec<u8>>, typed: &mut Vec<u8>) -> u16 {
    write("\x1b[6n");
    let mut bytes = Vec::new();
    let answer = tokio::time::timeout(CURSOR_PATIENCE, async {
        while let Some(more) = keyboard.recv().await {
            bytes.extend(more);
            if let Some(report) = take_report(&mut bytes) {
                return Some(report);
            }
        }
        None
    });
    let answer = answer.await.ok().flatten();
    typed.append(&mut bytes);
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

/// Finds and removes the answer `ESC [ row ; column R`, counted from 1. Returns it counted from 0.
fn take_report(bytes: &mut Vec<u8>) -> Option<(u16, u16)> {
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
}

impl Escape {
    pub fn new() -> Self {
        Self { line_start: true, held: false }
    }

    /// What to pass on, and whether to leave.
    pub fn filter(&mut self, bytes: Vec<u8>) -> (Vec<u8>, bool) {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        for byte in bytes {
            if std::mem::take(&mut self.held) {
                match byte {
                    b'.' => return (out, true),
                    b'~' => {}
                    _ => out.push(b'~'),
                }
            } else if byte == b'~' && self.line_start {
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
    fn finds_the_cursor_between_keystrokes() {
        let mut bytes = b"ls\x1b[A\x1b[12;1R\r".to_vec();
        assert_eq!(take_report(&mut bytes), Some((11, 0)));
        assert_eq!(bytes, b"ls\x1b[A\r");
        assert_eq!(take_report(&mut bytes), None);
        assert_eq!(take_report(&mut b"\x1b[12;".to_vec()), None, "not complete yet");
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
