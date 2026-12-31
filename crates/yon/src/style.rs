//! How yon's own words look. Colours are the 16 that the user's theme defines, so they fit any
//! background. Nothing is coloured in a file or a pipe, or if `NO_COLOR` is set.

use std::fmt::Display;
use std::io::IsTerminal;

/// What a piece of text is, which decides its colour.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    /// The name of what follows, on a coloured ground.
    Title,
    Warning,
    Error,
    Heading,
    /// Names, and what can be typed.
    Name,
    Accent,
    Good,
    Bad,
    Strong,
    /// Less important.
    Quiet,
}

/// Writes in colour, or not.
#[derive(Clone, Copy)]
pub struct Pen(bool);

fn wants_colour() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) && std::env::var_os("TERM").is_none_or(|t| t != "dumb")
}

impl Pen {
    pub fn out() -> Self {
        Self(wants_colour() && std::io::stdout().is_terminal())
    }
    pub fn err() -> Self {
        Self(wants_colour() && std::io::stderr().is_terminal())
    }
    /// For what certainly goes to a terminal.
    pub fn terminal() -> Self {
        Self(wants_colour())
    }
    #[cfg(test)]
    pub fn plain() -> Self {
        Self(false)
    }
    pub fn has_colour(self) -> bool {
        self.0
    }

    pub fn paint(self, ink: Ink, text: impl Display) -> String {
        let code = match ink {
            Ink::Title => "1;30;45",
            Ink::Warning => "1;30;43",
            Ink::Error => "1;30;41",
            Ink::Heading => "1;35",
            Ink::Name => "36",
            Ink::Accent => "35",
            Ink::Good => "32",
            Ink::Bad => "31",
            Ink::Strong => "1",
            Ink::Quiet => "2",
        };
        let is_badge = matches!(ink, Ink::Title | Ink::Warning | Ink::Error);
        match (self.0, is_badge) {
            (true, true) => format!("\x1b[{code}m {text} \x1b[0m"),
            (true, false) => format!("\x1b[{code}m{text}\x1b[0m"),
            (false, _) => text.to_string(),
        }
    }

    /// An error for people; in a file it starts with our name, as other programs do it.
    pub fn error(self, text: &str) -> String {
        let text = text.replace('\r', "");
        if !self.0 {
            return format!("yon: {text}");
        }
        let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
        let mut out = format!("\n{} {first}\n", self.paint(Ink::Error, "ERROR"));
        for line in rest.lines() {
            out += &format!("        {}\n", line.trim());
        }
        out
    }

    /// Colours a text in the form of our help: what we are, and then `Title:` with lines of what to
    /// type, at least two spaces, and what it does. Further lines of that are far to the right.
    pub fn help(self, text: &str) -> String {
        if !self.0 {
            return text.into();
        }
        let mut out = format!("\n{} ", self.paint(Ink::Title, "yon"));
        for line in text.lines() {
            let trimmed = line.trim_start();
            let indent = &line[..line.len() - trimmed.len()];
            out += &if indent.is_empty() {
                line.strip_suffix(':').map_or(line.to_owned(), |title| self.paint(Ink::Heading, title.to_uppercase()))
            } else if indent.len() > 20 {
                line.into()
            } else {
                let (typed, does) = trimmed.split_at(trimmed.find("  ").unwrap_or(trimmed.len()));
                format!("{indent}{}{does}", self.typed(typed))
            };
            out.push('\n');
        }
        out
    }

    /// Something to type, with placeholders in another colour.
    fn typed(self, text: &str) -> String {
        let ink = |word: &str| {
            let is_placeholder = word.chars().any(char::is_uppercase) && !word.starts_with('-') && word.chars().all(|c| !c.is_lowercase());
            if is_placeholder { Ink::Accent } else { Ink::Name }
        };
        text.split(' ').map(|word| if word.is_empty() { String::new() } else { self.paint(ink(word), word) }).collect::<Vec<_>>().join(" ")
    }
}

/// Frames of something that turns.
pub fn spinner(milliseconds: u128) -> char {
    const FRAMES: [char; 8] = ['⣾', '⣽', '⣻', '⢿', '⡿', '⣟', '⣯', '⣷'];
    FRAMES[(milliseconds / 100 % 8) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_colour_there_are_no_codes() {
        let help = "Usage:\n  yon HOST  connects\n";
        assert_eq!(Pen(false).help(help), help);
        assert_eq!(Pen(false).error("a\r\nb"), "yon: a\nb");
        let coloured = Pen(true).help(help);
        assert!(coloured.contains("\x1b[36myon\x1b[0m \x1b[35mHOST\x1b[0m  connects"), "{coloured:?}");
        assert!(coloured.contains("\x1b[1;35mUSAGE\x1b[0m\n"), "{coloured:?}");
    }
}
