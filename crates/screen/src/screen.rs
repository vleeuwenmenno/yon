//! Cells, rows and screens.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Widest screen we accept.
pub const MAX_COLS: u16 = 1000;
/// Tallest screen we accept.
pub const MAX_ROWS: u16 = 500;

/// A colour as the program chose it.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub enum Colour {
    /// The terminal's own foreground or background.
    #[default]
    Default,
    /// An entry in the terminal's palette.
    Indexed(u8),
    /// An exact colour.
    Rgb(u8, u8, u8),
}

/// A set of bits describing how a cell looks.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub struct Flags(pub u16);

/// A set of bits describing modes of the terminal. The user's terminal follows all but the last.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub struct Modes(pub u16);

macro_rules! bits {
    ($set:ident: $($(#[$doc:meta])* $name:ident = $bit:expr;)*) => {
        #[allow(missing_docs)]
        impl $set {
            $($(#[$doc])* pub const $name: Self = Self(1 << $bit);)*
            /// Whether any bit of `other` is set.
            pub const fn has(self, other: Self) -> bool { self.0 & other.0 != 0 }
            /// Both sets together.
            pub const fn with(self, other: Self) -> Self { Self(self.0 | other.0) }
            /// This set without `other`.
            pub const fn without(self, other: Self) -> Self { Self(self.0 & !other.0) }
        }
    };
}
bits! { Flags:
    INVERSE = 0;
    BOLD = 1;
    ITALIC = 2;
    DIM = 3;
    HIDDEN = 4;
    STRIKE = 5;
    UNDERLINE = 6;
    DOUBLE_UNDERLINE = 7;
    CURLY_UNDERLINE = 8;
    DOTTED_UNDERLINE = 9;
    DASHED_UNDERLINE = 10;
    /// The first of two columns.
    WIDE = 11;
    /// The second column of a wide character.
    SPACER = 12;
}
bits! { Modes:
    SHOW_CURSOR = 0;
    APP_CURSOR = 1;
    APP_KEYPAD = 2;
    MOUSE_CLICK = 3;
    MOUSE_DRAG = 4;
    MOUSE_MOTION = 5;
    MOUSE_UTF8 = 6;
    MOUSE_SGR = 7;
    FOCUS = 8;
    BRACKETED_PASTE = 9;
    /// The program reads key by key, so only the program knows whether it shows them.
    READS_KEYS = 10;
}

/// How a cell looks.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub struct Style {
    /// Text colour.
    pub fg: Colour,
    /// Background colour.
    pub bg: Colour,
    /// Underline colour; the default follows the text.
    pub underline: Colour,
    /// Bold, inverse and so on.
    pub flags: Flags,
}

/// Rare additions to a cell.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Extra {
    /// Combining marks and joined emoji that belong to the character.
    pub marks: String,
    /// Address the text links to.
    pub link: Option<Arc<str>>,
}

/// One column of one row.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cell {
    /// The character; a space if empty.
    pub c: char,
    /// How it looks.
    pub style: Style,
    /// Marks and links, if any.
    pub extra: Option<Arc<Extra>>,
}

impl Default for Cell {
    fn default() -> Self {
        Self { c: ' ', style: Style::default(), extra: None }
    }
}

impl Cell {
    /// Nothing to see here.
    pub fn is_blank(&self) -> bool {
        *self == Self::default()
    }
    /// The second column of a wide character.
    pub fn is_spacer(&self) -> bool {
        self.style.flags.has(Flags::SPACER)
    }
    /// The first column of a wide character.
    pub fn is_wide(&self) -> bool {
        self.style.flags.has(Flags::WIDE)
    }
}

/// A row, shared between the screens in which it is the same.
pub type Row = Arc<Vec<Cell>>;

/// A row of empty cells.
pub(crate) fn blank_row(cols: usize) -> Row {
    Arc::new(vec![Cell::default(); cols])
}
/// Columns up to the last one that is not empty.
pub(crate) fn used(row: &[Cell]) -> usize {
    row.iter().rposition(|c| !c.is_blank()).map_or(0, |i| i + 1)
}

/// Everything about a screen besides its cells.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize, Deserialize)]
pub struct Meta {
    /// Bytes of keyboard input whose effect this screen shows.
    pub seen: u64,
    /// Lines that have scrolled off the top since the session began.
    pub scrolled: u64,
    /// Lines before this one belong to the user's own terminal. They scroll, but are never drawn over.
    pub kept: u64,
    /// Width.
    pub cols: u16,
    /// Height.
    pub rows: u16,
    /// Cursor row.
    pub cy: u16,
    /// Cursor column.
    pub cx: u16,
    /// Cursor shape, as in the `DECSCUSR` sequence.
    pub shape: u8,
    /// Its modes.
    pub modes: Modes,
    /// The program uses the separate full screen.
    pub alt: bool,
    /// Typed text may be shown; false if it is certainly hidden. See also [`Modes::READS_KEYS`].
    pub echo: bool,
    /// A shell is in the foreground, not a program it started.
    pub shell: bool,
}

/// One moment of a terminal.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Screen {
    /// Size, cursor and modes.
    pub meta: Meta,
    /// `meta.rows` rows of `meta.cols` cells.
    pub rows: Vec<Row>,
}

impl Screen {
    /// An empty screen. The size is brought within the limits.
    pub fn blank(cols: u16, rows: u16) -> Self {
        let (cols, rows) = clamp_size(cols, rows);
        let meta = Meta { cols, rows, modes: Modes::SHOW_CURSOR, echo: true, ..Meta::default() };
        Self { meta, rows: vec![blank_row(cols.into()); rows.into()] }
    }
}

/// Brings a size within what we support.
pub(crate) fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(2, MAX_COLS), rows.clamp(2, MAX_ROWS))
}
