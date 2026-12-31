//! How the processes of a server on Windows reach a session: a port on this machine, and a secret.
//!
//! Linux passes open connections from one process to another instead. Here, both ends first prove
//! that they know the secret, without telling it: a port can belong to someone else by now.

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::Ipv4Addr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Time for the other side to prove itself.
const PATIENCE: Duration = Duration::from_secs(5);
/// Looking whether a session is still there may not take longer.
const LOOK: Duration = Duration::from_millis(500);

/// The way to a session.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Way {
    /// On 127.0.0.1.
    pub port: u16,
    /// Known only to the processes of this server.
    pub secret: [u8; 32],
}

/// What a connection to a session is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Purpose {
    /// Only to see whether it is there.
    Look = 0,
    /// A client, with its messages.
    Client = 1,
    /// One tunnel.
    Tunnel = 2,
    /// Waits until a program there wants the user's SSH agent. Then the session sends one byte,
    /// and after that everything belongs to the program.
    Agent = 3,
}

type Nonce = [u8; 32];

/// What proves knowledge of the secret: for one side, one purpose and this connection only.
fn proof(secret: &[u8; 32], side: &[u8], nonces: [&Nonce; 2], purpose: u8) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("any length will do");
    for part in [&b"yon way 1"[..], side, nonces[0], nonces[1], &[purpose]] {
        mac.update(part);
    }
    mac
}

fn nonce() -> Result<Nonce> {
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce)?;
    Ok(nonce)
}

fn stranger() -> Error {
    Error::new(ErrorKind::PermissionDenied, "that is not our session")
}

/// Connects to a session.
pub async fn connect(way: &Way, purpose: Purpose) -> Result<TcpStream> {
    tokio::time::timeout(PATIENCE, async {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, way.port)).await?;
        stream.set_nodelay(true)?;
        let ours = nonce()?;
        stream.write_all(&[&ours[..], &[purpose as u8]].concat()).await?;
        let (mut theirs, mut shown) = ([0; 32], [0; 32]);
        stream.read_exact(&mut theirs).await?;
        stream.read_exact(&mut shown).await?;
        proof(&way.secret, b"session", [&ours, &theirs], purpose as u8).verify_slice(&shown).map_err(|_| stranger())?;
        stream.write_all(&proof(&way.secret, b"server", [&ours, &theirs], purpose as u8).finalize().into_bytes()).await?;
        Ok(stream)
    })
    .await?
}

/// Lets in a connection that knows the secret, and tells what it is for.
pub async fn welcome(mut stream: TcpStream, secret: &[u8; 32]) -> Result<(TcpStream, Purpose)> {
    tokio::time::timeout(PATIENCE, async {
        stream.set_nodelay(true)?;
        let (mut theirs, mut shown) = ([0; 32], [0; 32]);
        stream.read_exact(&mut theirs).await?;
        let purpose = stream.read_u8().await?;
        let ours = nonce()?;
        let answer = proof(secret, b"session", [&theirs, &ours], purpose).finalize().into_bytes();
        stream.write_all(&[&ours[..], &answer].concat()).await?;
        stream.read_exact(&mut shown).await?;
        proof(secret, b"server", [&theirs, &ours], purpose).verify_slice(&shown).map_err(|_| stranger())?;
        let purpose = [Purpose::Look, Purpose::Client, Purpose::Tunnel, Purpose::Agent].into_iter().find(|p| *p as u8 == purpose);
        Ok((stream, purpose.ok_or(ErrorKind::InvalidData)?))
    })
    .await?
}

/// Whether the session is there. Waits for the answer.
pub fn is_there(way: &Way) -> bool {
    let look = || -> Result<()> {
        let mut stream = std::net::TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, way.port).into(), LOOK)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        let ours = nonce()?;
        stream.write_all(&[&ours[..], &[Purpose::Look as u8]].concat())?;
        let (mut theirs, mut shown) = ([0; 32], [0; 32]);
        stream.read_exact(&mut theirs)?;
        stream.read_exact(&mut shown)?;
        proof(&way.secret, b"session", [&ours, &theirs], Purpose::Look as u8).verify_slice(&shown).map_err(|_| stranger())
    };
    look().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test(flavor = "multi_thread")]
    async fn both_ends_must_know_the_secret() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let way = Way { port: listener.local_addr().unwrap().port(), secret: [7; 32] };
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..4 {
                seen.push(welcome(listener.accept().await.unwrap().0, &[7; 32]).await.ok().map(|(_, purpose)| purpose));
            }
            seen
        });
        let mut good = connect(&way, Purpose::Tunnel).await.unwrap();
        assert!(connect(&Way { secret: [8; 32], ..way.clone() }, Purpose::Client).await.is_err(), "a session that does not know it");
        // Sending back what the session says does not help.
        let mut liar = TcpStream::connect(("127.0.0.1", way.port)).await.unwrap();
        liar.write_all(&[1; 33]).await.unwrap();
        let mut answer = [0; 64];
        liar.read_exact(&mut answer).await.unwrap();
        liar.write_all(&answer[32..]).await.unwrap();
        assert_eq!(liar.read(&mut answer).await.unwrap_or(0), 0);
        let from = way.clone();
        assert!(tokio::task::spawn_blocking(move || is_there(&from)).await.unwrap());
        assert_eq!(server.await.unwrap(), [Some(Purpose::Tunnel), None, None, None]);
        assert_eq!(good.read(&mut answer).await.unwrap_or(0), 0, "dropped by the other side");
    }
}
