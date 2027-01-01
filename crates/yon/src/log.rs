//! Keeps input until it has arrived.

use std::collections::VecDeque;
use yon_wire::message::{MAX_INPUT, ToServer};

/// Most input sent along with a login, which the server may not accept.
const EARLY: usize = 4 * MAX_INPUT;

/// Everything typed that the server has not confirmed. Resent on a new connection.
#[derive(Default)]
pub struct Log {
    /// Position of the first byte.
    pub start: u64,
    pub bytes: VecDeque<u8>,
    /// Position up to which the current connection got it.
    sent: u64,
    /// How much more the current connection may get.
    allowance: usize,
}

impl Log {
    pub fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
    pub fn confirm(&mut self, seen: u64) {
        let count = seen.saturating_sub(self.start).min(self.bytes.len() as u64);
        self.bytes.drain(..count as usize);
        self.start += count;
        self.sent = self.sent.max(self.start);
    }
    /// There is a new connection, and it still has to log in.
    pub fn restart(&mut self) {
        (self.sent, self.allowance) = (self.start, EARLY);
    }
    /// The connection is logged in.
    pub fn ready(&mut self) {
        self.allowance = usize::MAX;
    }
    pub fn is_sent(&self) -> bool {
        self.sent == self.end()
    }
    /// Whether the current connection should get something now.
    pub fn has_unsent(&self) -> bool {
        !self.is_sent() && self.allowance > 0
    }
    /// The next piece that the current connection should get now.
    pub fn next_unsent(&mut self) -> Option<ToServer> {
        let skip = (self.sent - self.start) as usize;
        let count = (self.bytes.len() - skip).min(self.allowance).min(MAX_INPUT);
        if count == 0 {
            return None;
        }
        let at = self.sent;
        self.sent += count as u64;
        if self.allowance != usize::MAX {
            self.allowance -= count;
        }
        Some(ToServer::Input { at, bytes: self.bytes.range(skip..skip + count).copied().collect() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_connection_gets_what_was_not_confirmed_and_not_all_at_once() {
        let sizes = |log: &mut Log| {
            let inputs = std::iter::from_fn(|| log.next_unsent()).map(|m| if let ToServer::Input { at, bytes } = m { (at, bytes.len()) } else { (0, 0) });
            inputs.collect::<Vec<_>>()
        };
        let mut log = Log::default();
        log.bytes.extend(vec![b'x'; MAX_INPUT + 5]);
        assert_eq!(sizes(&mut log), [], "no connection yet");
        log.confirm(3);
        log.confirm(2); // an older screen
        assert_eq!((log.start, log.end()), (3, MAX_INPUT as u64 + 5));
        log.restart();
        assert_eq!(sizes(&mut log), [(3, MAX_INPUT), (3 + MAX_INPUT as u64, 2)]);
        assert_eq!(sizes(&mut log), [], "nothing twice");
        log.bytes.extend(vec![b'x'; EARLY]);
        assert_eq!(sizes(&mut log).iter().map(|(_, n)| n).sum::<usize>(), EARLY - MAX_INPUT - 2, "no more before the login");
        assert!(!log.is_sent());
        log.ready();
        assert_eq!(sizes(&mut log), [(EARLY as u64 + 3, MAX_INPUT), ((EARLY + MAX_INPUT) as u64 + 3, 2)]);
        assert!(log.is_sent());
        log.confirm(u64::MAX);
        assert!(log.is_sent() && log.bytes.is_empty());
    }
}
