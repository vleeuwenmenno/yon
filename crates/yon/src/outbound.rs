//! What a connection still has to send. Its queue is short: while that is full, input waits in the
//! [`Log`], and of everything else only the newest is kept.

use crate::log::Log;
use tokio::sync::mpsc;
use yon_wire::message::{Login, Positions, ToServer};

/// Messages that may wait for one connection.
pub const QUEUE: usize = 8;

/// What is owed to the current connection, besides input. A new connection starts with a new one.
#[derive(Default)]
pub struct Outbox {
    /// Goes before everything else.
    pub login: Option<Login>,
    /// Columns and rows of the terminal.
    pub size: Option<(u16, u16)>,
    /// Scrollback that arrived.
    pub lines: Option<u64>,
    /// Output that was written.
    pub output: Option<Positions>,
    pub how_much: bool,
    /// The server was told where the input ends.
    pub end_told: bool,
}

impl Outbox {
    /// The next message. `ended` says that there will be no more input.
    pub fn next(&mut self, log: &mut Log, ended: bool) -> Option<ToServer> {
        let message = (self.login.take().map(ToServer::Login))
            .or_else(|| self.size.take().map(|(cols, rows)| ToServer::Resize { cols, rows }))
            .or_else(|| self.lines.take().map(ToServer::HaveLines))
            .or_else(|| self.output.take().map(ToServer::HaveOutput))
            .or_else(|| std::mem::take(&mut self.how_much).then_some(ToServer::HowMuch))
            .or_else(|| log.next_unsent());
        message.or_else(|| {
            let is_due = ended && !self.end_told && log.is_sent();
            self.end_told |= is_due;
            is_due.then(|| ToServer::InputEnd(log.end()))
        })
    }

    /// Queues as much as there is room for. Returns the queue if more has to wait; see [`room`].
    pub fn send(&mut self, log: &mut Log, ended: bool, to_server: &mpsc::Sender<ToServer>) -> Option<mpsc::Sender<ToServer>> {
        loop {
            let Ok(room) = to_server.try_reserve() else {
                return self.owes(log, ended).then(|| to_server.clone());
            };
            room.send(self.next(log, ended)?);
        }
    }

    fn owes(&self, log: &Log, ended: bool) -> bool {
        let control = self.login.is_some() || self.size.is_some() || self.lines.is_some() || self.output.is_some() || self.how_much;
        control || log.has_unsent() || ended && !self.end_told && log.is_sent()
    }
}

/// Waits until a full queue has room. For ever if nothing is waiting, or the connection is gone:
/// another one will come.
pub async fn room(full: Option<mpsc::Sender<ToServer>>) {
    match full {
        Some(queue) if queue.reserve().await.is_ok() => {}
        _ => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yon_wire::message::MAX_INPUT;

    #[test]
    fn a_full_queue_holds_input_back_without_losing_it() {
        let (to_server, mut queued) = mpsc::channel(2);
        let (mut outbox, mut log) = (Outbox::default(), Log::default());
        log.restart();
        log.ready();
        let typed: Vec<u8> = (0..4 * MAX_INPUT).map(|i| i as u8).collect();
        for key in &typed[..2] {
            log.bytes.push_back(*key);
            assert!(outbox.send(&mut log, false, &to_server).is_none());
        }
        // Keys and sizes that come while there is no room.
        for (i, part) in typed[2..].chunks(100).enumerate() {
            log.bytes.extend(part);
            outbox.size = Some((80, i as u16));
            assert!(outbox.send(&mut log, true, &to_server).is_some());
        }
        let (mut arrived, mut sizes, mut ends) = (Vec::new(), Vec::new(), Vec::new());
        loop {
            while let Ok(message) = queued.try_recv() {
                match message {
                    ToServer::Input { at, bytes } => {
                        assert_eq!(at, arrived.len() as u64);
                        arrived.extend(bytes);
                    }
                    ToServer::Resize { rows, .. } => sizes.push(rows),
                    ToServer::InputEnd(at) => ends.push((at, arrived.len() as u64)),
                    _ => panic!("not sent"),
                }
            }
            if outbox.send(&mut log, true, &to_server).is_none() && queued.is_empty() {
                break;
            }
        }
        assert_eq!(arrived, typed);
        assert_eq!(sizes.len(), 1, "only the newest size");
        assert_eq!(ends, [(typed.len() as u64, typed.len() as u64)], "once, after everything");
    }

    #[tokio::test]
    async fn waiting_for_room_ends_only_when_there_is_some() {
        let (to_server, mut queued) = mpsc::channel(1);
        to_server.try_send(ToServer::HowMuch).ok().unwrap();
        let wait = tokio::spawn(room(Some(to_server.clone())));
        tokio::task::yield_now().await;
        assert!(!wait.is_finished());
        queued.recv().await;
        wait.await.unwrap();
        drop(queued);
        let gone = tokio::time::timeout(std::time::Duration::from_millis(10), room(Some(to_server)));
        assert!(gone.await.is_err(), "a lost connection must not keep anyone busy");
    }
}
