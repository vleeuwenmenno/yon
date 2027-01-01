//! Typing is instant and never shows a password.

mod common;
use common::{Session, show};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const PROMPT: &str = "me@far ~> ";

/// A program behind the screen, as far as typing is concerned.
trait Fake {
    fn start(&self) -> String;
    fn key(&mut self, key: u8, session: &mut Session) -> String;
}

/// A shell that echoes, completes names and suggests an earlier command. Like a real one it reads
/// key by key. So do some of the questions: what they show for each letter is in `mask`.
#[derive(Default)]
struct Shell {
    line: String,
    asking: bool,
    mask: &'static str,
    dir: &'static str,
}
impl Fake for Shell {
    fn start(&self) -> String {
        format!("\r\n{}", PROMPT.replace('~', if self.dir.is_empty() { "~" } else { self.dir }))
    }
    fn key(&mut self, key: u8, session: &mut Session) -> String {
        match key {
            b'\r' if self.asking => {
                self.asking = false;
                (session.program.echo, session.program.keys, session.program.shell) = (true, true, true);
                format!("\r\n{}", self.start())
            }
            _ if self.asking => self.mask.into(),
            b'\r' => {
                let line = std::mem::take(&mut self.line);
                if line.starts_with("sudo") || line.starts_with("./ask") {
                    self.asking = true;
                    (session.program.echo, session.program.shell) = (false, false);
                    return "\r\nPassword: ".into();
                }
                // By a program, or by a script in the shell itself.
                if line.starts_with("./raw") {
                    self.asking = true;
                    session.program.shell = line.ends_with("shell");
                    if line.contains("prefix") {
                        return format!("\r\n{PROMPT}Password: ");
                    }
                    return "\r\nPassword: ".into();
                }
                if line.starts_with("cd") {
                    self.dir = "/somewhere/else";
                }
                let output = if line.starts_with("print") { "\r\nsome\r\noutput" } else { "" };
                format!("\x1b[K{output}\r\n{}", self.start())
            }
            b'\t' => {
                self.line.push_str("pleted ");
                "pleted ".into()
            }
            0x7f => {
                self.line.pop();
                "\x08 \x08".into()
            }
            _ => {
                self.line.push(key.into());
                let rest = "suggested".strip_prefix(self.line.as_str()).unwrap_or_default();
                let back = if rest.is_empty() { String::new() } else { format!("\x1b[{}D", rest.len()) };
                format!("{}\x1b[K\x1b[90m{rest}\x1b[0m{back}", key as char)
            }
        }
    }
}

/// An editor with a title and a status bar.
struct Editor;
impl Fake for Editor {
    fn start(&self) -> String {
        "\x1b[?1049h\x1b[H\x1b[7mEDITOR\x1b[0m\x1b[24;1H\x1b[7mstatus\x1b[0m\x1b[2;1Hone\r\ntwo\r\nthree\x1b[2;4H".into()
    }
    fn key(&mut self, key: u8, _: &mut Session) -> String {
        match key {
            b'\r' => "\x1b7\x1b[2;23r\x1b8\x1b[K\r\n\x1b[L\x1b7\x1b[r\x1b8".into(),
            _ => format!("\x1b[@{}", key as char),
        }
    }
}

/// A form that asks for a name, and then for a password that it shows as asterisks.
struct Form {
    alt: bool,
    on_password: bool,
}
impl Fake for Form {
    fn start(&self) -> String {
        format!("{}\x1b[2J\x1b[HName: ", if self.alt { "\x1b[?1049h" } else { "" })
    }
    fn key(&mut self, key: u8, _: &mut Session) -> String {
        match key {
            b'\r' | b'\t' => {
                self.on_password = true;
                "\r\nPassword: ".into()
            }
            _ if self.on_password => "*".into(),
            _ => (key as char).into(),
        }
    }
}

/// Types into a fake program over the simulated link.
struct Typist<F> {
    session: Session,
    fake: F,
    keys: VecDeque<(Instant, Vec<u8>)>,
    /// Text that must never be on the user's screen.
    secret: Option<&'static str>,
}

impl<F: Fake> Typist<F> {
    fn new(fake: F, loss: usize) -> Self {
        let mut session = Session::new(80, 24, 3, loss, 42);
        (session.program.shell, session.program.keys) = (true, true);
        session.server.write(fake.start().as_bytes());
        session.settle();
        Self { session, fake, keys: VecDeque::new(), secret: None }
    }

    fn wait(&mut self, time: Duration) {
        let end = self.session.now + time;
        while self.session.now < end {
            while let Some((_, bytes)) = self.keys.pop_front_if(|(at, _)| *at <= self.session.now) {
                for byte in bytes {
                    let output = self.fake.key(byte, &mut self.session);
                    self.session.program.seen += 1;
                    self.session.server.write(output.as_bytes());
                }
            }
            self.session.step();
            if let Some(secret) = self.secret {
                assert!(!self.sees(secret), "the password is on the screen");
            }
        }
    }

    fn press(&mut self, bytes: &[u8]) {
        self.session.predictor.typed(bytes, self.session.now);
        self.keys.push_back((self.session.now + Duration::from_millis(50), bytes.to_vec()));
        self.session.show();
    }

    fn sees(&mut self, text: &str) -> bool {
        let text = text.trim_end();
        let screen = self.session.local.screen(self.session.program);
        screen.rows.iter().any(|row| show(row).contains(text))
    }

    /// The first letter is not guessed, because its program may hide it.
    fn types_first(&mut self, letter: &str) {
        self.press(letter.as_bytes());
        assert!(!self.sees(letter), "`{letter}` was guessed");
        self.wait(Duration::from_secs(1));
        assert!(self.sees(letter));
    }

    /// The prompt is learned from the first command, once its letters are confirmed.
    fn see_prompt(&mut self) {
        self.types_first("q");
        self.types_instantly("quit");
        self.wait(Duration::from_secs(1));
        self.press(b"\r");
        self.wait(Duration::from_secs(1));
    }

    /// Types a password that must not show up.
    fn types_secret(&mut self) {
        self.secret = Some("xq");
        for key in ["x", "q", "z", "\r"] {
            self.press(key.as_bytes());
            self.wait(Duration::from_millis(30));
        }
        self.wait(Duration::from_secs(1));
        self.secret = None;
    }

    /// Types at 20 ms per key and expects each letter at once.
    fn types_instantly(&mut self, text: &str) {
        for i in 1..=text.len() {
            self.press(&text.as_bytes()[i - 1..i]);
            assert!(self.sees(&text[..i]), "`{}` is not shown at once", &text[..i]);
            self.wait(Duration::from_millis(20));
        }
    }

    fn finish(&mut self) {
        self.wait(Duration::from_secs(1));
        self.session.settle();
        self.session.assert_same("after typing");
    }
}

#[test]
fn commands_in_a_row() {
    for loss in [0, 10, 40] {
        let mut t = Typist::new(Shell::default(), loss);
        t.see_prompt();
        for word in ["first", "second", "third", "fourth", "fifth"] {
            t.types_instantly(word);
            t.press(b"\r");
        }
        t.finish();
        assert_eq!(t.session.predictor.counters().wrong, 0);
        assert_eq!(t.session.predictor.counters().moved, 0);
    }
}

#[test]
fn past_commands_that_print() {
    let mut t = Typist::new(Shell::default(), 0);
    t.see_prompt();
    for word in ["print one", "print two", "print three"] {
        t.types_instantly(word);
        t.press(b"\r");
    }
    t.finish();
}

#[test]
fn enter_moves_the_cursor_at_once() {
    let mut t = Typist::new(Shell::default(), 0);
    t.see_prompt();
    t.types_instantly("abc");
    let program = t.session.program;
    let before = t.session.local.screen(program).meta.cy;
    t.press(b"\r");
    let after = t.session.local.screen(program).meta;
    assert_eq!((after.cy, after.cx), (before + 1, 0));
    t.finish();
}

#[test]
fn home_keeps_the_rest_of_the_command() {
    let mut t = Typist::new(Shell::default(), 0);
    t.see_prompt();
    t.types_instantly("echo hello");
    t.wait(Duration::from_secs(1));
    let home = b"\x1b[H";
    t.session.predictor.typed(home, t.session.now);
    t.session.program.seen += home.len() as u64;
    t.session.server.write(b"\x1b[10D");
    t.wait(Duration::from_secs(1));
    t.press(b"sudo ");
    assert!(t.sees("sudo echo hello"));
}

#[test]
fn after_tab() {
    let mut t = Typist::new(Shell::default(), 0);
    t.see_prompt();
    t.types_instantly("com");
    t.press(b"\t");
    t.wait(Duration::from_millis(150));
    assert!(t.sees("completed"));
    t.types_instantly("more");
    t.press(b"\x7f\x7f");
    assert!(t.sees("completed mo") && !t.sees("completed mor"));
    t.finish();
}

#[test]
fn suggestion_is_accepted_at_once() {
    let mut t = Typist::new(Shell::default(), 0);
    t.see_prompt();
    t.types_instantly("sugg");
    t.wait(Duration::from_millis(200));
    assert!(t.sees("suggested"));
    let program = t.session.program;
    let before = t.session.local.screen(program).meta.cx;
    t.session.predictor.typed(b"\x1b[C", t.session.now);
    t.session.show();
    assert_eq!(t.session.local.screen(program).meta.cx, before + 5);
}

#[test]
fn new_lines_in_an_editor() {
    let mut t = Typist::new(Editor, 0);
    t.session.program.shell = false;
    t.press(b"a");
    t.wait(Duration::from_millis(200));
    t.press(b"\r");
    t.wait(Duration::from_millis(200));
    for word in ["alpha", "beta", "gamma"] {
        t.types_instantly(word);
        t.press(b"\r");
        assert!(t.sees("status") && t.sees("three") && t.sees("one"));
    }
    t.finish();
    assert_eq!(t.session.predictor.counters().wrong, 0);
}

#[test]
fn passwords_are_never_shown() {
    // Typed at the prompt, and typed ahead before the question arrived.
    for wait in [500, 0] {
        for command in ["sudo ls", "sudo -k; ls"] {
            let mut t = Typist::new(Shell::default(), 10);
            t.see_prompt();
            t.types_instantly(command);
            t.press(b"\r");
            t.wait(Duration::from_millis(wait));
            t.types_secret();
            t.types_instantly("visible again");
            t.finish();
        }
    }
}

#[test]
fn hidden_input_of_an_unknown_command_is_not_shown() {
    for command in ["./ask", "./raw", "./raw in the shell", "./raw prefix shell"] {
        // Masks that could pass for the letter that was typed are in the next test.
        for mask in ["", "*"] {
            let mut t = Typist::new(Shell { mask, ..Shell::default() }, 0);
            t.see_prompt();
            t.types_instantly(command);
            t.press(b"\r");
            t.wait(Duration::from_millis(300));
            t.types_secret();
            t.types_instantly("visible again");
            t.finish();
        }
    }
}

#[test]
fn a_space_or_an_asterisk_does_not_prove_that_letters_are_shown() {
    for (mask, first) in [("", " "), (" ", " "), ("*", "*")] {
        let mut t = Typist::new(Shell { mask, ..Shell::default() }, 0);
        t.see_prompt();
        t.types_instantly("./raw");
        t.press(b"\r");
        t.wait(Duration::from_millis(300));
        t.press(first.as_bytes());
        t.wait(Duration::from_millis(300));
        t.types_secret();
        t.finish();
    }
}

#[test]
fn the_next_field_may_hide_what_the_first_one_shows() {
    for (alt, key) in [(true, b"\t"), (true, b"\r"), (false, b"\t"), (false, b"\r")] {
        let mut t = Typist::new(Form { alt, on_password: false }, 0);
        t.session.program.shell = false;
        t.types_first("b");
        t.types_instantly("bob");
        t.press(key);
        t.wait(Duration::from_millis(300));
        t.types_secret();
        t.finish();
    }
}

#[test]
fn after_cd_the_prompt_is_recognised() {
    let mut t = Typist::new(Shell::default(), 0);
    t.see_prompt();
    t.types_instantly("cd");
    t.press(b"\r");
    t.wait(Duration::from_millis(300));
    t.types_instantly("instant");
    t.finish();
}

#[test]
fn without_prediction_nothing_is_guessed() {
    let mut t = Typist::new(Shell::default(), 0);
    t.session.predictor = yon_screen::Predictor::new(false);
    t.press(b"q");
    assert!(!t.sees("q"));
    t.wait(Duration::from_millis(200));
    assert!(t.sees("q"));
    assert!(t.session.predictor.delays().all(|d| d >= common::ROUND_TRIP));
}
