//! Keeps input until it has arrived.

use fsrsh_wire::message::{MAX_INPUT, ToServer};
use std::collections::VecDeque;

/// Everything typed that the server has not confirmed. Resent on a new connection.
#[derive(Default)]
pub struct Log {
    /// Position of the first byte.
    pub start: u64,
    pub bytes: VecDeque<u8>,
}

impl Log {
    pub fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
    pub fn confirm(&mut self, seen: u64) {
        let count = seen.saturating_sub(self.start).min(self.bytes.len() as u64);
        self.bytes.drain(..count as usize);
        self.start += count;
    }
    /// The bytes from position `from` on, as messages.
    pub fn messages(&mut self, from: u64) -> Vec<ToServer> {
        let skip = (from.saturating_sub(self.start) as usize).min(self.bytes.len());
        let pieces = self.bytes.make_contiguous()[skip..].chunks(MAX_INPUT);
        let start = self.start + skip as u64;
        pieces.enumerate().map(|(i, piece)| ToServer::Input { at: start + (i * MAX_INPUT) as u64, bytes: piece.to_vec() }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_resends_only_what_was_not_seen() {
        let mut log = Log::default();
        log.bytes.extend(vec![b'x'; MAX_INPUT + 5]);
        log.confirm(3);
        log.confirm(2); // an older screen
        assert_eq!((log.start, log.end()), (3, MAX_INPUT as u64 + 5));
        let sizes = |messages: Vec<ToServer>| {
            messages.into_iter().map(|m| if let ToServer::Input { at, bytes } = m { (at, bytes.len()) } else { (0, 0) }).collect::<Vec<_>>()
        };
        assert_eq!(sizes(log.messages(3)), [(3, MAX_INPUT), (3 + MAX_INPUT as u64, 2)]);
        assert_eq!(sizes(log.messages(log.end() - 1)), [(MAX_INPUT as u64 + 4, 1)]);
        log.confirm(u64::MAX);
        assert_eq!((log.start, log.bytes.len()), (MAX_INPUT as u64 + 5, 0));
    }
}
