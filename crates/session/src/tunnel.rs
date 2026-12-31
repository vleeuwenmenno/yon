//! Tunnels to where this user can reach.

use std::io::Result;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, copy, copy_bidirectional, sink};
use tokio::net::TcpStream;
use yon_local::Ports;
use yon_wire::message::{self, MAX_TUNNEL, Tunnel, TunnelAnswer};

/// Time for the first message, and for a refusal to be read.
const WORDS: Duration = Duration::from_secs(5);
/// Time for the other end of a tunnel to answer.
const ANSWER: Duration = Duration::from_secs(20);

/// Serves one tunnel: the client says where to, and then everything is passed on.
pub async fn tunnel(mut client: impl AsyncRead + AsyncWrite + Unpin, ports: Arc<Ports>) -> Result<()> {
    let wanted: Tunnel = tokio::time::timeout(WORDS, message::receive(&mut client, MAX_TUNNEL)).await??;
    match connect(&wanted, &ports).await {
        Ok(mut there) => {
            message::send(&mut client, &TunnelAnswer::Ok(())).await?;
            copy_bidirectional(&mut client, &mut there).await?;
        }
        Err(why) => {
            message::send(&mut client, &TunnelAnswer::Err(why)).await?;
            client.shutdown().await?;
            // Closing with something unread would throw away what we just said.
            let _ = tokio::time::timeout(WORDS, copy(&mut client, &mut sink())).await;
        }
    }
    Ok(())
}

/// Connects as this user, so that the machine's rules for this user hold.
async fn connect(wanted: &Tunnel, ports: &Ports) -> std::result::Result<TcpStream, String> {
    let Tunnel { host, port } = wanted;
    if !ports.allow(host, *port) {
        return Err("tunnels to there are not allowed for this key, or on this server".into());
    }
    match tokio::time::timeout(ANSWER, TcpStream::connect((host.as_str(), *port))).await {
        Ok(Ok(there)) => {
            let _ = there.set_nodelay(true);
            Ok(there)
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("no answer".into()),
    }
}
