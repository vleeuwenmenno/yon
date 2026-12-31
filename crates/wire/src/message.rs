//! Messages on the control stream. Each is a 4-byte length and its contents.

use crate::proof::Proof;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{Error, ErrorKind, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Longest message.
pub const MAX_MESSAGE: usize = 1 << 20;
/// Longest message a server reads before the client has logged in.
pub const MAX_BEFORE_LOGIN: usize = 64 << 10;
/// Most a client sends in one [`ToServer::Input`], so that it fits before login too.
pub const MAX_INPUT: usize = 8 << 10;
/// Keystrokes that may wait for a program: the client refuses more, and the server disconnects.
pub const MAX_WAITING_INPUT: usize = 1 << 20;
/// Output of a command, of each kind, that may wait for the client: beyond it, the command waits.
pub const MAX_WAITING_OUTPUT: usize = 4 << 20;
/// Most output in one [`ToClient::Output`].
pub const MAX_OUTPUT: usize = 32 << 10;
/// Most proofs in one login attempt.
pub const MAX_PROOFS: usize = 3;
/// Login attempts on one connection.
pub const MAX_ATTEMPTS: usize = 3;

/// Tunnels that a client may have open at once.
pub const MAX_TUNNELS: u32 = 64;
/// Programs on the server that may use the user's SSH agent at once.
pub const MAX_AGENT_USERS: u32 = 8;
/// Longest message about a tunnel.
pub const MAX_TUNNEL: usize = 1024;

/// Names a session. Chosen at random by the client, so it can safely ask twice for the same one.
pub type SessionId = [u8; 16];

/// From the client.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToServer {
    /// Must come before anything else counts.
    Login(Login),
    /// Bytes typed. `at` is their position in everything ever typed in this session; the server
    /// skips what it already has.
    Input {
        /// Position of the first byte.
        at: u64,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// There will be no more input after this position.
    InputEnd(u64),
    /// Output of a command that has been passed on: everything before these positions.
    HaveOutput(Positions),
    /// The user's terminal has a new size.
    Resize {
        /// Columns.
        cols: u16,
        /// Rows.
        rows: u16,
    },
    /// Every line of scrollback before this one has arrived.
    HaveLines(u64),
    /// The user is done; end the session.
    Close,
    /// Someone looks at the statistics and wants to know how much the program printed.
    HowMuch,
}

/// Who the client is and what it wants.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    /// Account on the server.
    pub user: String,
    /// The session to start or return to.
    pub session: SessionId,
    /// Proofs, at most [`MAX_PROOFS`]. When returning, one by the session's return key.
    pub proofs: Vec<Proof>,
    /// How to start.
    pub open: Open,
}

/// Starts a session or continues one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Open {
    /// Starts a session, or returns to it if this is the second time of asking.
    Start(Start),
    /// Returns to a session that was started before.
    Return {
        /// The first line of scrollback the client does not have.
        lines: u64,
        /// The output of a command that the client has.
        output: Positions,
    },
}

/// A place in the output of a command.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Positions {
    /// In the normal output.
    pub out: u64,
    /// In the error output.
    pub err: u64,
}

/// A new session.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    /// Public Ed25519 key, made for this session only, that proves later that the same client
    /// returns. The user's own key is then not needed: it may want to be touched.
    pub return_key: [u8; 32],
    /// The user's terminal. Without it, the output arrives as plain bytes.
    pub terminal: Option<Size>,
    /// What the login shell runs. Without it, the shell reads what is typed.
    pub command: Option<String>,
    /// Seconds since the client first asked for this session, if this is not the first time. The
    /// server then starts nothing unless it is sure that it did not before.
    pub asked_before: Option<u32>,
    /// Programs in the session may use the user's SSH agent.
    pub forward_agent: bool,
    /// Start no program: the session is there for its tunnels.
    pub only_tunnels: bool,
    /// Language settings: `LANG` and `LC_*`.
    pub language: Vec<(String, String)>,
}

/// The first message on a stream that the client opens: where the rest should go. The session
/// answers with a [`TunnelAnswer`], and then everything is passed on as it is.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Tunnel {
    /// A name or address, as the server knows it.
    pub host: String,
    /// TCP port.
    pub port: u16,
}

/// Whether the tunnel is there, or why not.
pub type TunnelAnswer = std::result::Result<(), String>;

/// A terminal as the session finds it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Size {
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
    /// Row of the cursor; what is above stays the user's.
    pub cursor_row: u16,
}

/// From the server.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ToClient {
    /// To be signed. A second one means that the login was refused, and may be tried again.
    Challenge([u8; 32]),
    /// The session is there.
    Accepted {
        /// Which of the proofs was good, so that the client starts with that key next time.
        proof: u8,
    },
    /// There is no such session, or not for you.
    Gone,
    /// Logged in, but the session cannot start.
    Failed(String),
    /// A new window title.
    Title(String),
    /// The bell.
    Bell,
    /// Text for the clipboard.
    Clipboard(String),
    /// Output of a command.
    Output {
        /// Error output.
        err: bool,
        /// Position of the first byte.
        at: u64,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// The command has taken all input before this position.
    HaveInput(u64),
    /// The program has ended with this status, and everything it showed has arrived.
    Exit(i32),
    /// Bytes that the program printed so far.
    Printed(u64),
}

/// A message ready to send.
pub fn encode<T: Serialize>(message: &T) -> Vec<u8> {
    let mut bytes = postcard::to_extend(message, vec![0; 4]).expect("memory is the only thing that can run out");
    let length = u32::try_from(bytes.len() - 4).expect("messages are far smaller");
    bytes[..4].copy_from_slice(&length.to_be_bytes());
    bytes
}

/// Reads bytes from the network, trusting nothing in them.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    match postcard::take_from_bytes(bytes) {
        Ok((message, [])) => Ok(message),
        _ => Err(invalid("a message that makes no sense")),
    }
}

/// Sends a message.
pub async fn send<T: Serialize>(stream: &mut (impl AsyncWrite + Unpin), message: &T) -> Result<()> {
    stream.write_all(&encode(message)).await
}

/// Receives the contents of a message of at most `max` bytes.
pub async fn receive_bytes(stream: &mut (impl AsyncRead + Unpin), max: usize) -> Result<Vec<u8>> {
    let length = stream.read_u32().await? as usize;
    if length > max {
        return Err(invalid("a message that is too long"));
    }
    let mut bytes = Vec::new();
    // Grows with what arrives, not with what is announced.
    stream.take(length as u64).read_to_end(&mut bytes).await?;
    if bytes.len() < length { Err(ErrorKind::UnexpectedEof.into()) } else { Ok(bytes) }
}

/// Receives a message of at most `max` bytes.
pub async fn receive<T: DeserializeOwned>(stream: &mut (impl AsyncRead + Unpin), max: usize) -> Result<T> {
    decode(&receive_bytes(stream, max).await?)
}

fn invalid(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("the other side sent {what}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn messages_survive_and_nonsense_does_not() {
        let input = ToServer::Input { at: 300, bytes: b"ls\r".to_vec() };
        let bytes = encode(&input);
        assert!(receive::<ToServer>(&mut &bytes[..], 100).await.is_ok_and(|m| m == input));
        assert!(receive::<ToServer>(&mut &bytes[..bytes.len() - 1], 100).await.is_err(), "cut off");
        assert!(receive::<ToServer>(&mut &bytes[..], 3).await.is_err(), "too long");
        assert!(receive::<ToServer>(&mut &b"\xff\xff\xff\xff"[..], MAX_MESSAGE).await.is_err());
        assert!(decode::<ToServer>(&[4, 0]).is_err(), "bytes left over");
        assert!(decode::<ToServer>(&[9]).is_err(), "unknown message");
    }
}
