//! A hostile server: no update may crash the client or put a terminal command on its screen.
#![no_main]

use yon_screen::{Batch, Painter, Predictor, Receiver, Screen};
use libfuzzer_sys::fuzz_target;
use std::sync::Arc;
use std::time::Instant;

fuzz_target!(|data: &[u8]| {
    let (mut receiver, mut predictor, now) = (Receiver::new(), Predictor::new(true), Instant::now());
    let mut screen = Arc::new(Screen::blank(80, 24));
    let mut painter = Painter::new(80, 24);
    let mut rest = data;
    while let [len, tail @ ..] = rest {
        let (message, next) = tail.split_at(usize::from(*len).min(tail.len()));
        rest = next;
        // Uncompressed, so the fuzzer can see through it.
        let message = [&[0], message].concat();
        predictor.typed(&[b'a', *len], now);
        if let Ok(batch) = Batch::decode(&message) {
            painter.add_lines(&batch);
        }
        let Ok(Some(new)) = receiver.receive(&message) else { continue };
        predictor.confirmed(&screen, &new);
        if (new.meta.cols, new.meta.rows) != (screen.meta.cols, screen.meta.rows) {
            painter.resize(new.meta.cols, new.meta.rows);
        }
        screen = new;
        for row in &screen.rows {
            assert_eq!(row.len(), usize::from(screen.meta.cols));
            assert!(row.iter().all(|cell| !cell.c.is_control()));
        }
        let view = predictor.view(&screen, now);
        painter.paint(&screen, &view, Some(&yon_screen::Note { badge: "note", colour: Some(3), text: "text" }));
        painter.take_output();
    }
});
