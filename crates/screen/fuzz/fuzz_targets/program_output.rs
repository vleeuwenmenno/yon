//! A hostile program: any output must give a screen that survives the trip to the client.
#![no_main]

use yon_screen::{Program, Receiver, Sender, Terminal};
use libfuzzer_sys::fuzz_target;
use std::time::{Duration, Instant};

fuzz_target!(|data: &[u8]| {
    let [cols, rows, cursor, output @ ..] = data else { return };
    let mut terminal = Terminal::new((*cols).into(), (*rows / 4).into(), (*cursor).into());
    let (mut sender, mut receiver, now) = (Sender::new(), Receiver::new(), Instant::now());
    for part in output.chunks(64) {
        if let [0xff, cols, rows, ..] = part {
            terminal.resize((*cols).into(), (*rows / 4).into());
        }
        terminal.write(part);
        let screen = terminal.screen(Program { seen: 0, echo: true, keys: false, shell: true });
        let Some(update) = sender.next(&screen, Duration::ZERO, now) else { continue };
        let received = receiver.receive(&update).expect("we refuse our own update").expect("it is new");
        assert_eq!(*received, *screen);
        sender.confirm(receiver.confirmation(), now);
    }
    if let Some(batch) = terminal.history().from(0, usize::MAX) {
        batch.lines.iter().for_each(|line| line.check().expect("we refuse our own line"));
    }
});
