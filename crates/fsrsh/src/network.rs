//! Notices that this machine moved to another network, or slept.

use rustix::net::netlink::SocketAddrNetlink;
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, recv, socket_with};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

/// Kinds of news: addresses and routes, of IPv4 and IPv6. From `linux/rtnetlink.h`.
const GROUPS: u32 = 0x10 | 0x40 | 0x100 | 0x400;
const TICK: Duration = Duration::from_secs(2);
/// If the clock moved this much more than we did, the machine slept.
const SLEPT: Duration = Duration::from_secs(5);

/// The number changes whenever the network may be another one.
pub fn watch() -> watch::Receiver<u32> {
    let (sender, receiver) = watch::channel(0);
    let news = sender.clone();
    std::thread::spawn(move || {
        // Without this we would only notice later, by the silence.
        let Ok(socket) = socket_with(AddressFamily::NETLINK, SocketType::DGRAM, SocketFlags::CLOEXEC, None) else { return };
        if bind(&socket, &SocketAddrNetlink::new(0, GROUPS)).is_err() {
            return;
        }
        // What the news is does not matter. Having missed some, which is an error, is news too.
        while !news.is_closed() {
            if recv(&socket, &mut [0; 64], RecvFlags::empty()).is_err_and(|e| e != rustix::io::Errno::NOBUFS && e != rustix::io::Errno::INTR) {
                return;
            }
            news.send_modify(|n| *n += 1);
        }
    });
    tokio::spawn(async move {
        loop {
            let clock = (Instant::now(), SystemTime::now());
            tokio::time::sleep(TICK).await;
            if clock.1.elapsed().unwrap_or_default().saturating_sub(clock.0.elapsed()) > SLEPT {
                sender.send_modify(|n| *n += 1);
            }
            if sender.is_closed() {
                return;
            }
        }
    });
    receiver
}
