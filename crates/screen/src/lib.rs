//! The terminal screen yon keeps on both ends of a connection.
//!
//! On the server, [`Terminal`] turns a program's output into a [`Screen`], and [`Sender`] sends
//! the difference from the last screen the client confirmed. On the client, [`Receiver`] rebuilds
//! the screen, [`Predictor`] adds keystrokes the server has not answered yet, and [`Painter`]
//! draws the result in the user's own terminal.
//!
//! Nothing here touches the network, files or the clock; time is always passed in.

mod codec;
mod history;
mod paint;
mod predict;
mod screen;
mod sync;
mod terminal;
mod update;

pub use codec::DecodeError;
pub use history::{Batch, History};
pub use paint::{Note, Painter};
pub use predict::{Counters, Predictor, View};
pub use screen::{Cell, Colour, Extra, Flags, MAX_COLS, MAX_ROWS, Meta, Modes, Row, Screen, Style};
pub use sync::{Receiver, Sender};
pub use terminal::{Event, Program, Terminal};
pub use update::{Line, Update};
