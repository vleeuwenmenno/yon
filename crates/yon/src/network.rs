//! Notices that this machine moved to another network, or slept.

use rustix::io::{Errno, Result};
use rustix::net::{AddressFamily, RecvFlags, SocketType, recv};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

const TICK: Duration = Duration::from_secs(2);
/// If the clock moved this much more than we did, the machine slept.
const SLEPT: Duration = Duration::from_secs(5);

/// News about addresses and routes, of IPv4 and IPv6.
#[cfg(target_os = "linux")]
fn listen() -> Result<OwnedFd> {
    use rustix::net::netlink::SocketAddrNetlink;
    use rustix::net::{SocketFlags, bind, socket_with};
    const GROUPS: u32 = 0x10 | 0x40 | 0x100 | 0x400; // from linux/rtnetlink.h
    let socket = socket_with(AddressFamily::NETLINK, SocketType::DGRAM, SocketFlags::CLOEXEC, None)?;
    bind(&socket, &SocketAddrNetlink::new(0, GROUPS))?;
    Ok(socket)
}
#[cfg(target_os = "linux")]
fn matters(_: &[u8]) -> bool {
    true
}

/// The same for macOS, which tells everyone everything.
#[cfg(not(target_os = "linux"))]
fn listen() -> Result<OwnedFd> {
    let socket = rustix::net::socket(AddressFamily::ROUTE, SocketType::RAW, None)?;
    rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::CLOEXEC)?;
    Ok(socket)
}
/// An address that came or went, or a changed interface. From net/route.h.
#[cfg(not(target_os = "linux"))]
fn matters(news: &[u8]) -> bool {
    matches!(news.get(3), Some(0xc..=0xe))
}

/// The number changes whenever the network may be another one.
pub fn watch() -> watch::Receiver<u32> {
    let (sender, receiver) = watch::channel(0);
    let news = sender.clone();
    std::thread::spawn(move || {
        // Without this we would only notice later, by the silence.
        let Ok(socket) = listen() else { return };
        while !news.is_closed() {
            let mut buffer = [0; 64];
            match recv(&socket, &mut buffer, RecvFlags::empty()) {
                Ok((_, length)) if !matters(&buffer[..length.min(64)]) => {}
                // Having missed some is news too.
                Ok(_) | Err(Errno::NOBUFS) => news.send_modify(|n| *n += 1),
                Err(Errno::INTR) => {}
                Err(_) => return,
            }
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
