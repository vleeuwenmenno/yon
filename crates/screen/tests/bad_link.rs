//! Whatever a program prints and however bad the link, the user ends up with the right screen
//! and the right scrollback.

mod common;
use common::{Random, Session};
use yon_screen::{Program, Terminal};

/// Output a program might produce, including nonsense.
fn some_output(random: &mut Random) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..random.below(12) {
        let (a, b) = (random.below(30), random.below(90));
        let piece = match random.below(26) {
            0..6 => format!("line {a} of some text\r\n"),
            6 => "日本語 wide\r\n".into(),
            7 => "e\u{301}a 👩\u{200d}💻 \u{1f1ef}\u{1f1f5} x".into(),
            8 => format!("\x1b[{a};{b}H"),
            9 => format!("\x1b[{};{}m", 30 + a % 8, b % 10),
            10 => format!("\x1b[38;2;{a};{b};7;48;5;{b}mrgb\x1b[4:3;58:2::{a}:{b}:9mcurly"),
            11 => "\x1b[0m".into(),
            12 => format!("\x1b[{}J", a % 3),
            13 => format!("\x1b[{}K", a % 3),
            14 => format!("\x1b[{a};{b}r"),
            15 => format!("\x1b[{}L\x1b[{}P", a % 5, b % 9),
            16 => "\x1b[?1049h".into(),
            17 => "\x1b[?1049l".into(),
            18 => format!("\x1b]8;;https://example.com/{a}\x1b\\link\x1b]8;;\x1b\\"),
            19 => "\t\x08\x1bM".into(),
            20 => format!("\x1b[?{}{}", random.pick(&[1, 25, 1000, 1002, 1006, 2004]), random.pick(&['h', 'l'])),
            21 => format!("\x1b[{}S\x1b[{}T", a % 4, b % 4),
            22 => "x".repeat(b + 40),
            23 => "\r\n".repeat(a),
            24 => format!("\x1b[{}@\x1b[{}X", a % 7, b % 7),
            _ => (0..a).map(|_| random.below(256) as u8 as char).filter(|c| *c != '\u{1b}').collect(),
        };
        out.extend(piece.into_bytes());
    }
    out
}

/// More with `SEEDS=100000`.
fn seeds(default: u64) -> u64 {
    std::env::var("SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(default)
}

#[test]
fn random_programs_on_random_links() {
    for seed in 1..=seeds(300) {
        let mut random = Random(seed * 7919);
        let (cols, rows) = (random.below(90) as u16 + 10, random.below(30) as u16 + 4);
        let loss = random.pick(&[0, 5, 30, 60]);
        let mut session = Session::new(cols, rows, random.below(40) as u16, loss, seed);
        for _ in 0..60 {
            let output = some_output(&mut random);
            session.server.write(&output);
            for _ in 0..random.below(4) {
                session.step();
            }
        }
        // End a half-finished sequence of random bytes, and the frame it may have begun.
        session.server.write(b"\x18\x1b\\");
        session.server.stop_waiting();
        session.settle();
        session.assert_same(&format!("seed {seed}, {loss}% loss"));
        if !session.received.meta.alt {
            let (local, sent) = (&session.local_lines, &session.sent_lines);
            let (mine, rest) = local.split_at(local.len() - sent.len());
            assert_eq!(rest, sent, "seed {seed}: scrollback");
            assert!(mine.iter().enumerate().all(|(i, l)| *l == format!("mine {i}")), "seed {seed}: the user's own lines");
        }
    }
}

#[test]
fn scrollback_is_complete_and_in_order() {
    for (seed, loss) in [(1, 0), (2, 20), (3, 60)] {
        let mut session = Session::new(60, 12, 7, loss, seed);
        for i in 0..2000 {
            session.server.write(format!("line {i}\r\n").as_bytes());
            if i % 7 == 0 {
                session.step();
            }
        }
        session.settle();
        session.assert_same("after 2000 lines");
        let wanted: Vec<String> = (0..7).map(|i| format!("mine {i}")).chain((0..1989).map(|i| format!("line {i}"))).collect();
        assert_eq!(session.local_lines, wanted, "{loss}% loss");
    }
}

#[test]
fn too_much_output_is_cut_and_says_so() {
    let mut session = Session::new(60, 12, 0, 0, 1);
    for i in 0..30_000 {
        session.server.write(format!("{i}\r\n").as_bytes());
    }
    session.settle();
    let lines = &session.local_lines;
    assert!(lines[lines.len() - 10_001].starts_with("--- 19989 lines skipped"));
    assert_eq!(lines[lines.len() - 1], "29988");
}

#[test]
fn resizing_ends_with_the_right_screen() {
    for seed in 1..=seeds(60) {
        let mut random = Random(seed * 104_729);
        let mut session = Session::new(80, 24, 3, 20, seed);
        for _ in 0..30 {
            session.server.write(&some_output(&mut random));
            if random.percent(20) {
                session.resize(random.below(100) as u16 + 2, random.below(40) as u16 + 2);
            }
            session.step();
        }
        session.server.write(b"\x18\x1b\\");
        session.server.stop_waiting();
        // The user's terminal moves its own text when resized, so compare after a full repaint.
        session.server.write(b"\x1b[?1049h\x1b[r\x1b[0m\x1b[H\x1b[2Jfresh");
        session.settle();
        session.assert_same(&format!("seed {seed}"));
    }
}

/// Real programs, if they were recorded with `poc/run.sh record`. The recordings are private.
#[test]
fn recorded_programs() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../poc/out/rec");
    let Ok(files) = std::fs::read_dir(dir) else { return };
    for file in files.flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|e| e == "json")) {
        let recording: Recording = serde_json::from_slice(&std::fs::read(&file).expect("readable")).expect("a recording");
        for loss in [0, 10, 50] {
            let mut session = Session::new(recording.cols, recording.rows, 5, loss, 11);
            let mut plain = Terminal::new(recording.cols, recording.rows, 5);
            let (mut passed, mut checks) = (0.0, 0);
            for (at, output) in &recording.ev {
                while passed < *at {
                    session.step();
                    passed += 0.01;
                }
                let output = decode_base64(output);
                session.server.write(&output);
                plain.write(&output);
                if checks < 20 && *at > recording.secs * f64::from(checks) / 20.0 && session.server.drawing_until().is_none() {
                    checks += 1;
                    session.settle();
                    session.assert_same(&format!("{} at {at:.1} s, {loss}% loss", file.display()));
                }
            }
            session.settle();
            session.assert_same(&format!("{}, {loss}% loss", file.display()));
            let program = Program { seen: 0, echo: true, keys: false, shell: true };
            assert_eq!(plain.screen(program).rows, session.received.rows);
            println!("{}, {loss}% loss: {} updates", file.file_name().unwrap_or_default().display(), session.updates);
        }
    }
}

#[derive(serde::Deserialize)]
struct Recording {
    cols: u16,
    rows: u16,
    secs: f64,
    ev: Vec<(f64, String)>,
}

fn decode_base64(text: &str) -> Vec<u8> {
    let value = |b: u8| match b {
        b'A'..=b'Z' => b - b'A',
        b'a'..=b'z' => b - b'a' + 26,
        b'0'..=b'9' => b - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let (mut out, mut bits, mut count) = (Vec::new(), 0u32, 0);
    for b in text.bytes().filter(|b| *b != b'=') {
        bits = bits << 6 | u32::from(value(b));
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

/// Streaming text, a spinner, a fixed prompt and synchronized redraws on a satellite link.
#[test]
fn streaming_tui() {
    for loss in [0, 5, 20] {
        let mut costs = Vec::new();
        for seed in 0..seeds(5).min(100) {
            let mut s = Session::new(100, 30, 0, loss, 117 + 2 * seed);
            s.rtt = std::time::Duration::from_millis(600);
            s.server.write(b"\x1b[?1049h\x1b[?2004h");
            s.settle();
            for n in 0..120 {
                if n == 60 {
                    s.resize(86, 26);
                }
                let spinner = ["⠋", "⠙", "⠹", "⠸"][n % 4];
                let line = format!(
                    "\x1b[?2026h\x1b[H\x1b[36m{spinner} working {n:03}\x1b[0m\x1b[{};1H  {:03} │ file_{}.rs  +{} -{}   日本語 e\u{301}\x1b[K\x1b[24;1H❯ prompt \x1b[?2026l",
                    2 + n % 20,
                    n,
                    n,
                    n + 1,
                    n / 2
                );
                for part in line.as_bytes().chunks(7) {
                    s.server.write(part);
                }
                for _ in 0..10 {
                    s.step();
                }
            }
            let last = s.now;
            s.settle();
            s.assert_same("streamed response");
            costs.push((s.payload, (s.now - last).as_millis(), s.updates));
            s.server.write(b"\x1b[?2004l\x1b[?1049l");
            s.settle();
            s.assert_same("returned to shell");
        }
        println!("{loss}% loss: {costs:?}");
    }
}

#[test]
fn a_key_does_not_wait_behind_a_full_window_of_redraws() {
    let mut s = Session::new(80, 24, 0, 0, 31);
    s.rtt = std::time::Duration::from_millis(600);
    s.settle();
    for _ in 0..10 {
        s.server.write(b"x");
        s.step();
    }
    let full = s.updates;
    s.server.write(b"a");
    s.program.seen = 1;
    s.step();
    assert_eq!(s.updates, full + 1);
    s.server.write(b"b");
    s.program.seen = 2;
    s.step();
    assert_eq!(s.updates, full + 1);
    for _ in 0..29 {
        s.step();
    }
    assert_eq!(s.received.meta.seen, 1);
    s.settle();
    s.assert_same("after typing into an animation");
}

/// A TUI can change several mouse modes on entry, hide the cursor, draw a
/// partial frame, and leave before the next screen is acknowledged.
#[test]
fn leaving_during_a_synchronized_redraw_restores_the_shell() {
    let mut s = Session::new(90, 24, 0, 0, 17);
    s.rtt = std::time::Duration::from_millis(600);
    s.server.write(b"shell> ");
    s.settle();
    let shell = s.received.clone();
    s.server.write(b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1004h\x1b[?1006h\x1b[?25l\x1b[?2004h");
    s.settle();
    s.assert_same("entered TUI");
    s.server.write(b"\x1b[?2026h\x1b[2Jstreaming");
    assert!(s.server.drawing_until().is_some());
    s.server.write(b" response\x1b[?2026l");
    assert!(s.server.drawing_until().is_none());
    s.step();
    s.server.write(b"\x1b[?2004l\x1b[?1006l\x1b[?1004l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?25h\x1b[?1049l");
    s.settle();
    s.assert_same("after TUI");
    assert_eq!(s.received.rows, shell.rows);
    assert_eq!(s.received.meta.modes, shell.meta.modes);
}
