//! QUIC with post-quantum key exchange only. SSH hands over the server's certificate and the client's public key.
use anyhow::{Context, Result, bail};
use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, UnparsedPublicKey};
use quinn::{Connection, Endpoint, IdleTimeout, RecvStream, SendStream, TransportConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs as lc};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, sync::Arc, time::Duration};

use crate::screen::{Line, pack, unpack};

#[derive(Serialize, Deserialize, Debug)]
pub enum ToServer { Hello { lines: u64 }, Input { at: u64, bytes: Vec<u8> }, Resize { cols: u16, rows: u16 }, HaveLines(u64) }
#[derive(Serialize, Deserialize, Debug)]
pub enum ToClient {
    /// Keystroke bytes the server already has.
    Welcome { got: u64 },
    /// Lines that scrolled off, the first one numbered `at`; `skipped` were dropped before it.
    Lines { at: u64, skipped: u64, lines: Vec<Line>, cols: u16 },
    Title(String), Bell, Clip(String), Exit(i32),
}

const LABEL: &[u8] = b"fsrsh-demo login";
fn provider() -> Arc<CryptoProvider> { Arc::new(CryptoProvider { kx_groups: vec![lc::kx_group::X25519MLKEM768], ..lc::default_provider() }) }
fn transport() -> Arc<TransportConfig> {
    let mut t = TransportConfig::default();
    t.max_idle_timeout(Some(IdleTimeout::try_from(Duration::from_secs(60)).unwrap())).keep_alive_interval(Some(Duration::from_secs(20))).mtu_discovery_config(None);
    Arc::new(t)
}

#[derive(Debug)]
struct Pinned(CertificateDer<'static>, Arc<CryptoProvider>);
impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, c: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if *c == self.0 { Ok(ServerCertVerified::assertion()) } else { Err(rustls::Error::General("not the server SSH vouched for".into())) }
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { Err(rustls::Error::General("TLS 1.3 only".into())) }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { rustls::crypto::verify_tls13_signature(m, c, d, &self.1.signature_verification_algorithms) }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.1.signature_verification_algorithms.supported_schemes() }
}

pub fn listen(ip: std::net::IpAddr, ports: std::ops::RangeInclusive<u16>) -> Result<(Endpoint, Vec<u8>)> {
    let k = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)?;
    let cert = rcgen::CertificateParams::new(vec!["fsrsh".into()])?.self_signed(&k)?.der().clone();
    let mut tls = rustls::ServerConfig::builder_with_provider(provider()).with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth().with_single_cert(vec![cert.clone()], PrivateKeyDer::try_from(k.serialize_der()).map_err(anyhow::Error::msg)?)?;
    tls.alpn_protocols = vec![b"fsrsh-demo".to_vec()];
    let mut sc = quinn::ServerConfig::with_crypto(Arc::new(quinn::crypto::rustls::QuicServerConfig::try_from(tls)?));
    sc.transport_config(transport());
    for p in ports { if let Ok(ep) = Endpoint::server(sc.clone(), SocketAddr::new(ip, p)) { return Ok((ep, cert.to_vec())) } }
    bail!("no free UDP port")
}
fn transcript(conn: &Connection, nonce: &[u8]) -> Result<Vec<u8>> {
    let mut x = [0u8; 32];
    conn.export_keying_material(&mut x, LABEL, b"").map_err(|_| anyhow::anyhow!("exporter"))?;
    Ok([LABEL, nonce, &x].concat())
}
/// Accepts a connection and returns it only once the client has proved its key.
pub async fn accept(inc: quinn::Incoming, allowed: &[u8]) -> Result<(Connection, SendStream, RecvStream)> {
    let mut c = inc.accept()?;
    c.handshake_data().await?; // the whole two-packet ClientHello: see docs/research.md
    let Ok((conn, _)) = c.into_0rtt() else { bail!("no early server data") };
    let mut nonce = [0u8; 32]; aws_lc_rs::rand::fill(&mut nonce)?;
    let mut u = conn.open_uni().await?; u.write_all(&nonce).await?; u.finish()?;
    let (tx, mut rx) = conn.accept_bi().await?;
    let mut sig = [0u8; 64]; rx.read_exact(&mut sig).await?;
    if UnparsedPublicKey::new(&ED25519, allowed).verify(&transcript(&conn, &nonce)?, &sig).is_err() { conn.close(1u8.into(), b"denied"); bail!("bad proof") }
    Ok((conn, tx, rx))
}
pub fn endpoint(cert: Vec<u8>, v6: bool) -> Result<Endpoint> {
    let p = provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(p.clone()).with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous().with_custom_certificate_verifier(Arc::new(Pinned(cert.into(), p))).with_no_client_auth();
    tls.alpn_protocols = vec![b"fsrsh-demo".to_vec()];
    let mut cc = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
    cc.transport_config(transport());
    let mut ep = Endpoint::client(if v6 { "[::]:0" } else { "0.0.0.0:0" }.parse()?)?;
    ep.set_default_client_config(cc);
    Ok(ep)
}
pub async fn dial(ep: &Endpoint, addr: SocketAddr, key: &Ed25519KeyPair) -> Result<(Connection, SendStream, RecvStream)> {
    let conn = ep.connect(addr, "fsrsh")?.await.context("handshake")?;
    let nonce = conn.accept_uni().await?.read_to_end(32).await?;
    let (mut tx, rx) = conn.open_bi().await?;
    tx.write_all(key.sign(&transcript(&conn, &nonce)?).as_ref()).await?;
    Ok((conn, tx, rx))
}
pub async fn send<T: Serialize>(tx: &mut SendStream, m: &T) -> Result<()> {
    let b = pack(m); let mut v = (b.len() as u32).to_be_bytes().to_vec(); v.extend(b);
    tx.write_all(&v).await?; Ok(())
}
pub async fn recv<T: for<'a> Deserialize<'a>>(rx: &mut RecvStream) -> Result<T> {
    let mut n = [0u8; 4]; rx.read_exact(&mut n).await?;
    let n = u32::from_be_bytes(n) as usize; if n > 4 << 20 { bail!("message too long") }
    let mut b = vec![0; n]; rx.read_exact(&mut b).await?; unpack(&b)
}
