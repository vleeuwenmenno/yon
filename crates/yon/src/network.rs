//! Notices that this machine moved to another network, or slept.

use crate::system::NetworkNews;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

const TICK: Duration = Duration::from_secs(2);
/// If the clock moved this much more than we did, or we woke this much too late, the machine
/// slept. Which of the two it is depends on the system.
const SLEPT: Duration = Duration::from_secs(5);

/// The number changes whenever the network may be another one.
pub fn watch() -> watch::Receiver<u32> {
    let (sender, receiver) = watch::channel(0);
    let news = sender.clone();
    std::thread::spawn(move || {
        // Without this we would only notice later, by the silence.
        let Ok(mut changes) = NetworkNews::listen() else { return };
        while !news.is_closed() && changes.wait().is_ok() {
            news.send_modify(|n| *n += 1);
        }
    });
    tokio::spawn(async move {
        loop {
            let clock = (Instant::now(), SystemTime::now());
            tokio::time::sleep(TICK).await;
            let (awake, passed) = (clock.0.elapsed(), clock.1.elapsed().unwrap_or_default());
            if passed.saturating_sub(awake) > SLEPT || awake > TICK + SLEPT {
                sender.send_modify(|n| *n += 1);
            }
            if sender.is_closed() {
                return;
            }
        }
    });
    receiver
}
