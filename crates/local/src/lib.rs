//! What the processes of a server say to each other, and the settings they share.
//!
//! The network process has no rights. For each connection it asks a login process, which runs as
//! root, for a session, and gets a socket that leads to it.

mod settings;

pub use settings::{Ports, Settings, address};

use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, recvmsg, sendmsg};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{Error, ErrorKind, IoSlice, IoSliceMut, Read, Result, Write};
use std::mem::MaybeUninit;
use std::net::SocketAddr;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use yon_wire::message::{Login, Positions, Start, ToClient, ToServer, decode, encode};

/// Where the login service listens.
pub const LOGIN_SOCKET: &str = "/run/yon/login";
/// Longest message to and from a login process.
pub const MAX_LOGIN: usize = yon_wire::message::MAX_BEFORE_LOGIN + 1024;
/// Longest message to and from a session: a whole screen.
pub const MAX_FRAME: usize = 5 << 20;
/// Messages, and batches of scrollback, that a session may send before it hears that earlier
/// ones went out. The network process keeps no more than this.
pub const MESSAGES_AHEAD: usize = 8;
/// See [`MESSAGES_AHEAD`].
pub const LINES_AHEAD: usize = 4;

/// What a client wants, passed to the login process, which trusts none of it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// What the client sent.
    pub login: Login,
    /// The value that only the two ends of this connection know.
    pub unique: [u8; 32],
    /// The client's address.
    pub client: SocketAddr,
    /// The address the client connected to.
    pub server: SocketAddr,
}

/// The login process's side.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Answer {
    /// For the client to sign. A second one means that the login was refused.
    Challenge([u8; 32]),
    /// This proof was good. The next byte carries a socket that leads to the session.
    Accepted(u8),
    /// There is no such session.
    Gone,
    /// The account is right, but there will be no session.
    Failed(String),
}

/// The first message on the first connection to a session, from the login process.
#[derive(Clone, Serialize, Deserialize)]
pub struct Setup {
    /// The account's login shell.
    pub shell: PathBuf,
    /// Its home directory.
    pub home: PathBuf,
    /// The whole environment, except what describes the terminal.
    pub environment: Vec<(String, String)>,
    /// What the client asked for, within what its key allows.
    pub start: Start,
    /// Shown before the shell starts, such as the message of the day.
    pub greeting: String,
    /// Where its tunnels may lead.
    pub ports: Ports,
    /// Seconds after which the session ends if nobody returns.
    pub abandoned: u64,
}

/// To a session. The first message on each connection is [`Attach`](Self::Attach). The byte after
/// it carries a second socket, the door, on which both sides pass files to each other: to the
/// session one end of each new tunnel, and to the network process each program that wants to talk
/// to the user's SSH agent.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToSession {
    /// A client is there. It replaces any earlier one.
    Attach {
        /// First line of scrollback the client does not have.
        lines: u64,
        /// The output of a command that the client has.
        output: Positions,
        /// Round-trip time in microseconds.
        round_trip: u64,
    },
    /// From the client.
    Message(ToServer),
    /// The client has this screen.
    Confirm {
        /// Its number.
        screen: u64,
        /// Round-trip time in microseconds.
        round_trip: u64,
    },
    /// A message went out; there is room for another.
    MessageSent,
    /// The same for scrollback.
    LinesSent,
}

/// From a session.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromSession {
    /// Must arrive, in order.
    Message(ToClient),
    /// A screen update, which may get lost.
    Update(Vec<u8>),
    /// Scrollback. Must arrive, in order.
    Lines(Vec<u8>),
}

/// Sends a message and waits until it is on its way.
pub fn send<T: Serialize>(socket: &mut impl Write, message: &T) -> Result<()> {
    socket.write_all(&encode(message))
}

/// Receives a message, and waits for it.
pub fn receive<T: DeserializeOwned>(socket: &mut impl Read, max: usize) -> Result<T> {
    let mut length = [0; 4];
    socket.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > max {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    socket.read_exact(&mut bytes)?;
    decode(&bytes)
}

/// Passes an open file to another process, with one byte.
pub fn send_file(socket: impl AsFd, file: impl AsFd) -> Result<()> {
    let files = [file.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    control.push(SendAncillaryMessage::ScmRights(&files));
    sendmsg(socket, &[IoSlice::new(&[0])], &mut control, SendFlags::NOSIGNAL)?;
    Ok(())
}

/// Receives what [`send_file`] sent.
pub fn receive_file(socket: impl AsFd) -> Result<OwnedFd> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    recvmsg(socket, &mut [IoSliceMut::new(&mut [0])], &mut control, RecvFlags::CMSG_CLOEXEC)?;
    let files = control.drain().filter_map(|m| if let RecvAncillaryMessage::ScmRights(files) = m { Some(files) } else { None });
    files.flatten().next().ok_or(Error::new(ErrorKind::UnexpectedEof, "no file was passed"))
}

/// Finds one of our programs that is not for users: next to the running one, or where packages
/// put it.
pub fn helper(name: &str) -> Result<PathBuf> {
    let me = std::env::current_exe()?;
    let dir = me.parent().unwrap_or(Path::new("/"));
    let places = [dir.join(name), dir.join("../lib/yon").join(name)];
    places.into_iter().find(|p| p.is_file()).ok_or_else(|| Error::new(ErrorKind::NotFound, format!("{name} is not installed")))
}

/// Writes a line to the log. Losing the log is no reason to stop.
pub fn log(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn a_file_passes_through_a_socket() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        let (mut near, far) = UnixStream::pair().unwrap();
        send(&mut a, &Answer::Accepted(2)).unwrap();
        send_file(&a, &far).unwrap();
        drop(far);
        assert_eq!(receive::<Answer>(&mut b, 100).unwrap(), Answer::Accepted(2));
        let mut far = UnixStream::from(receive_file(&b).unwrap());
        near.write_all(b"hi").unwrap();
        let mut two = [0; 2];
        far.read_exact(&mut two).unwrap();
        assert_eq!(&two, b"hi");
        a.write_all(&[0]).unwrap();
        assert!(receive_file(&b).is_err(), "a byte without a file");
        drop(a);
        assert!(receive_file(&b).is_err(), "nothing");
    }
}
