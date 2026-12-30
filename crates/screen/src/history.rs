//! Scrollback on its way to the client.

use crate::codec::{self, DecodeError};
use crate::update::{Line, MAX_COUNT};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Lines that scrolled off the screen, numbered from the start of the session. Holds the newest
/// `limit` lines; older ones are dropped, and [`Batch::skipped`] says how many were missed.
#[derive(Debug)]
pub struct History {
    first: u64,
    lines: VecDeque<Line>,
    limit: usize,
}

/// Consecutive lines for the client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    /// Number of the first line in `lines`.
    pub first: u64,
    /// Lines missing before it.
    pub skipped: u64,
    /// The lines.
    pub lines: Vec<Line>,
}

impl Batch {
    /// As bytes for the network.
    pub fn encode(&self) -> Vec<u8> {
        codec::encode(self)
    }

    /// Reads bytes from the network, trusting nothing in them.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let batch: Self = codec::decode(bytes)?;
        if batch.first > MAX_COUNT || batch.skipped > batch.first {
            return Err(DecodeError("impossible line number"));
        }
        batch.lines.iter().try_for_each(Line::check)?;
        Ok(batch)
    }
}

impl History {
    pub(crate) fn new(limit: usize) -> Self {
        Self { first: 0, lines: VecDeque::new(), limit }
    }

    pub(crate) fn push(&mut self, number: u64, line: Line) {
        if self.lines.is_empty() || number != self.end() {
            self.lines.clear();
            self.first = number;
        }
        self.lines.push_back(line);
        if self.lines.len() > self.limit {
            self.lines.pop_front();
            self.first += 1;
        }
    }

    /// Number the next line will get.
    pub fn end(&self) -> u64 {
        self.first + self.lines.len() as u64
    }

    /// At most `max` lines from number `from` on, or `None` if there are none yet.
    pub fn from(&self, from: u64, max: usize) -> Option<Batch> {
        if self.lines.is_empty() || from >= self.end() {
            return None;
        }
        let first = from.max(self.first);
        let lines = self.lines.iter().skip((first - self.first) as usize).take(max).cloned().collect();
        Some(Batch { first, skipped: first - from, lines })
    }

    /// Forgets lines before `number`: the client has them.
    pub fn confirm(&mut self, number: u64) {
        while self.first < number && self.lines.pop_front().is_some() {
            self.first += 1;
        }
    }
}
