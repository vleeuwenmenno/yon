//! Android's PTY adapter for the mobile command interpreter.
use crate::terminal::{self, write};
use anyhow::Result;
use std::{env, io::Write, os::unix::net::UnixStream, time::Duration};
use unicode_width::UnicodeWidthStr;
use yon_console::{HELP, Job, PROMPT, clean};

#[derive(serde::Deserialize)]
struct Profile {
    name: String,
    host: String,
    user: String,
    port: String,
    #[serde(default)]
    archived: bool,
}
fn profiles() -> Result<Vec<Profile>> {
    let mut list: Vec<Profile> = serde_json::from_slice(&std::fs::read(env::var("YON_PROFILES")?)?)?;
    list.retain(|p| !p.archived);
    Ok(list)
}
fn print(text: &str) {
    write(&clean(text).replace('\n', "\r\n"));
}
#[derive(Default)]
struct Editor {
    text: String,
    at: usize,
    history: Vec<String>,
    index: usize,
    draft: String,
    paste: bool,
    esc: Vec<u8>,
    utf: Vec<u8>,
    job: Job,
    busy: bool,
    showing: bool,
}
impl Editor {
    fn set(&mut self, s: String) {
        self.at = s.len();
        self.text = s;
    }
    fn draw(&self) {
        let max = usize::from(terminal::size().0).saturating_sub(PROMPT.width() + 1);
        let mut left = &self.text[..self.at];
        while left.width() > max {
            left = &left[left.chars().next().unwrap().len_utf8()..];
        }
        let mut right = &self.text[self.at..];
        while left.width() + right.width() > max {
            right = &right[..right.char_indices().next_back().unwrap().0];
        }
        write(&format!("\r\x1b[2K\x1b[38;5;147m{PROMPT}\x1b[0m{left}{right}\r\x1b[{}C", PROMPT.width() + left.width()));
    }
    fn submit(&mut self) -> Result<bool> {
        write("\r\n");
        let text = std::mem::take(&mut self.text);
        self.at = 0;
        let line = text.trim();
        if line.is_empty() {
            return Ok(false);
        }
        if self.history.last().is_none_or(|s| s != line) {
            self.history.push(line.into());
            if self.history.len() > 100 {
                self.history.remove(0);
            }
        }
        self.index = self.history.len();
        self.draft.clear();
        match line.split_whitespace().next().unwrap() {
            "exit" => return Ok(true),
            "clear" => write("\x1b[2J\x1b[H"),
            "yon" => {
                let name = yon_console::destination(line)?;
                if name == "--profiles" {
                    let list = profiles()?;
                    if list.is_empty() {
                        print("No saved profiles\n");
                    }
                    for p in list {
                        print(&format!("{}  {}@{}:{}\n", p.name, p.user, p.host, p.port));
                    }
                } else {
                    anyhow::ensure!(!name.is_empty(), "Choose a profile");
                    UnixStream::connect(env::var("YON_LOCAL")?)?.write_all(name.as_bytes())?;
                }
            }
            _ => {
                self.job.start(line.into(), env::var("HOME")?.into(), env::var("YON_DEVICE")?)?;
                self.busy = true;
            }
        }
        Ok(false)
    }
    fn restore(&mut self) {
        if self.showing {
            write("\x1b[0m\x1b[?25h\x1b[?1049l");
            self.showing = false;
        }
    }
    fn dashboard(&mut self, frame: &str) {
        if !self.showing {
            write("\x1b[?1049h\x1b[?25l");
            self.showing = true;
        }
        let mut output = String::from("\x1b[H");
        let (cols, rows) = terminal::size();
        let mut lines: Vec<_> = frame.lines().collect();
        if lines.len() > rows as usize {
            lines.retain(|line| !line.is_empty());
            let first = lines
                .iter()
                .position(|line| line.ends_with("Mbps live") || line.starts_with("Up to ") || line.starts_with("IDLE LATENCY") || line.starts_with("Resolving"))
                .unwrap_or(0);
            lines.rotate_left(first);
        }
        for (i, line) in lines.into_iter().take(rows as usize).enumerate() {
            let line: String = line.chars().take(usize::from(cols.saturating_sub(1))).collect();
            if i > 0 {
                output.push_str("\r\n");
            }
            let color = if i == 0 {
                147
            } else if line.contains("Mbps") || line.starts_with('━') {
                84
            } else {
                252
            };
            output.push_str(&format!("\x1b[38;5;{color}m{}\x1b[K", clean(&line)));
        }
        output.push_str("\x1b[0m\x1b[J");
        write(&output);
    }
    fn key(&mut self, mut b: u8) -> Result<bool> {
        if b == 3 {
            self.restore();
            self.job.cancel();
            self.busy = false;
            self.esc.clear();
            self.utf.clear();
            self.paste = false;
            self.set(String::new());
            self.index = self.history.len();
            write("^C\r\n");
            return Ok(false);
        }
        if !self.esc.is_empty() {
            self.esc.push(b);
            if self.esc.len() == 2 && matches!(b, b'[' | b'O') || self.esc.len() < 20 && (b.is_ascii_digit() || b == b';') {
                return Ok(false);
            }
            let seq = std::mem::take(&mut self.esc);
            b = match &seq[1..] {
                b"[200~" => {
                    self.paste = true;
                    return Ok(false);
                }
                b"[201~" => {
                    self.paste = false;
                    return Ok(false);
                }
                _ if self.paste => return Ok(false),
                b"[A" | b"OA" => 16,
                b"[B" | b"OB" => 14,
                b"[C" | b"OC" => 6,
                b"[D" | b"OD" => 2,
                b"[H" | b"OH" | b"[1~" => 1,
                b"[F" | b"OF" | b"[4~" => 5,
                b"[3~" => 0,
                _ => return Ok(false),
            };
        } else if b == 27 {
            self.esc.push(b);
            return Ok(false);
        }
        if self.busy {
            return Ok(false);
        }
        if self.paste && b.is_ascii_control() {
            if matches!(b, 9 | 10 | 13) { b = b' ' } else { return Ok(false) }
        }
        if b.is_ascii() {
            self.utf.clear();
        }
        let prev = self.text[..self.at].char_indices().next_back().map_or(0, |(i, _)| i);
        match b {
            13 | 10 => return self.submit(),
            4 if self.text.is_empty() => return Ok(true),
            4 | 0 if self.at < self.text.len() => {
                self.text.remove(self.at);
            }
            1 => self.at = 0,
            5 => self.at = self.text.len(),
            2 => self.at = prev,
            6 => self.at += self.text[self.at..].chars().next().map_or(0, char::len_utf8),
            8 | 127 => {
                self.text.drain(prev..self.at);
                self.at = prev;
            }
            21 => {
                self.text.drain(..self.at);
                self.at = 0;
            }
            11 => self.text.truncate(self.at),
            23 => {
                let start = self.text[..self.at].trim_end().rfind(' ').map_or(0, |i| i + 1);
                self.text.drain(start..self.at);
                self.at = start;
            }
            12 => write("\x1b[2J\x1b[H"),
            16 if self.index > 0 => {
                if self.index == self.history.len() {
                    self.draft = self.text.clone();
                }
                self.index -= 1;
                self.set(self.history[self.index].clone());
            }
            14 if self.index < self.history.len() => {
                self.index += 1;
                self.set(self.history.get(self.index).unwrap_or(&self.draft).clone());
            }
            9 => {
                let names = profiles()?.into_iter().map(|p| p.name).collect::<Vec<_>>();
                let choices = yon_console::complete(&self.text, &names);
                match &choices[..] {
                    [] => {}
                    [one] => self.set(one.clone()),
                    _ => print(&format!("\n{}\n", choices.join("  "))),
                }
            }
            32.. => {
                self.utf.push(b);
                match std::str::from_utf8(&self.utf) {
                    Ok(s) => {
                        if !s.chars().any(char::is_control) && self.text.len() + s.len() <= 512 {
                            self.text.insert_str(self.at, s);
                            self.at += s.len();
                        }
                        self.utf.clear();
                    }
                    Err(e) if e.error_len().is_some() => self.utf.clear(),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(false)
    }
}

pub fn run() -> Result<()> {
    let _mode = terminal::raw_mode()?;
    let mut keyboard = terminal::keyboard();
    write("\x1b[?2004h");
    print(&format!("{}\n{HELP}\n", yon_console::WELCOME));
    let mut editor = Editor::default();
    editor.draw();
    loop {
        let keys = if editor.busy {
            let (out, done) = editor.job.poll();
            if done || !out.is_empty() {
                editor.restore();
            } else if let Some(frame) = editor.job.dashboard() {
                editor.dashboard(&frame);
            }
            print(&out);
            if done {
                editor.busy = false;
                editor.draw();
                continue;
            }
            match keyboard.try_recv() {
                Ok(keys) => keys,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(16));
                    continue;
                }
                Err(_) => break,
            }
        } else if let Some(keys) = keyboard.blocking_recv() {
            keys
        } else {
            break;
        };
        for b in keys {
            match editor.key(b) {
                Ok(true) => {
                    write("\x1b[?2004l");
                    return Ok(());
                }
                Err(e) => print(&format!("{e}\n")),
                _ => {}
            }
        }
        if !editor.busy {
            editor.draw();
        }
    }
    Ok(())
}
