//! Offline device checks for the two Rust libraries used by the iPhone app.
use yon_screen::{Program, Terminal};

/// Check that a cursor movement overwrites the expected cell.
// SAFETY: This library is the sole definition of this symbol in the app.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn yon_screen_check() -> bool {
    let mut term = Terminal::new(40, 4, 0);
    term.write(b"y_n\x1b[2Do");
    let screen = term.screen(Program { seen: 0, echo: true, keys: false, shell: false });
    screen.rows[0].iter().take(3).map(|cell| cell.c).eq("yon".chars())
}

/// Check that the client configuration can be built without opening a socket.
// SAFETY: This library is the sole definition of this symbol in the app.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn yon_quic_check() -> bool {
    yon_wire::quic::client().is_ok()
}

#[test]
fn offline_checks() {
    assert!(yon_screen_check());
    assert!(yon_quic_check());
}
