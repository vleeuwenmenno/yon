//! QUIC with a post-quantum key exchange, and servers known by their key alone.

use crate::message::MAX_BEFORE_LOGIN;
use crate::proof::HostKey;
use aws_lc_rs::hkdf;
use aws_lc_rs::hmac;
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Connection, IdleTimeout, TransportConfig, VarInt};
use quinn_proto::{HashedConnectionIdGenerator, RandomConnectionIdGenerator};
use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, aws_lc_rs as crypto, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::AlwaysResolvesServerRawPublicKeys;
use rustls::sign::CertifiedKey;
use rustls::{DigitallySignedStruct, Error, SignatureScheme};
use std::sync::Arc;
use std::time::Duration;

/// Name of this version of the protocol.
const PROTOCOL: &[u8] = b"yon/1";
/// Sent instead of the real name, which anyone on the way could read.
pub const SERVER_NAME: &str = "yon";
/// Routers forget a quiet UDP connection after 30 seconds or more.
const KEEP_ALIVE: Duration = Duration::from_secs(25);
/// Two keep-alives missed.
const GIVE_UP: Duration = Duration::from_secs(60);
/// What a client that has not logged in may send before the server has read it.
const WINDOW_BEFORE_LOGIN: u32 = MAX_BEFORE_LOGIN as u32;
const WINDOW: u32 = 4 << 20;
/// Updates too large for a packet, each on a stream of its own, and one stream of scrollback.
const STREAMS_TO_CLIENT: u32 = 100;
/// Start of an Ed25519 public key in the format TLS uses.
const SPKI_PREFIX: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

/// How a connection ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Close {
    /// The session is over.
    Done = 0,
    /// The client continues on another connection.
    Replaced = 1,
    /// Login failed or took too long.
    Refused = 2,
    /// The other side broke the protocol.
    Confused = 3,
    /// The server stops, but sessions go on. Come back.
    Restarting = 4,
}

impl From<Close> for VarInt {
    fn from(close: Close) -> Self {
        Self::from_u32(close as u32)
    }
}

impl HostKey {
    /// The key the server on the other side has just proved to have.
    pub fn of_peer(connection: &Connection) -> Option<Self> {
        let identity = connection.peer_identity()?.downcast::<Vec<CertificateDer<'static>>>().ok()?;
        Self::from_spki(identity.first()?)
    }

    fn from_spki(spki: &[u8]) -> Option<Self> {
        spki.strip_prefix(&SPKI_PREFIX)?.try_into().ok().map(Self)
    }
}

/// A value both ends of a connection know, and nobody else. Only after the handshake.
pub fn unique(connection: &Connection) -> Option<[u8; 32]> {
    let mut unique = [0; 32];
    connection.export_keying_material(&mut unique, b"yon login 1", b"").ok()?;
    Some(unique)
}

/// Post-quantum or nothing.
fn provider() -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider { kx_groups: vec![crypto::kx_group::X25519MLKEM768], ..crypto::default_provider() })
}

fn transport() -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport
        .max_idle_timeout(Some(IdleTimeout::try_from(GIVE_UP).expect("fits")))
        // Probing for larger packets costs more than it brings for small updates.
        .mtu_discovery_config(None)
        .max_concurrent_bidi_streams(VarInt::from_u32(0))
        .max_concurrent_uni_streams(VarInt::from_u32(0));
    transport
}

/// Settings of a server with this key, in PKCS#8 format.
pub fn server(key: &[u8]) -> Result<(quinn::ServerConfig, HostKey), Error> {
    let key = crypto::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(key))?;
    let spki = key.public_key().ok_or(Error::General("the host key has no public half".into()))?;
    let host = HostKey::from_spki(&spki).ok_or(Error::General("the host key is not an Ed25519 key".into()))?;
    let certified = CertifiedKey::new(vec![CertificateDer::from(spki.to_vec())], key);
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(Arc::new(certified))));
    tls.alpn_protocols = vec![PROTOCOL.to_vec()];
    tls.send_tls13_tickets = 0;
    tls.max_early_data_size = 0;
    let quic = QuicServerConfig::try_from(tls).map_err(|e| Error::General(e.to_string()))?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(quic));
    let mut transport = transport();
    transport
        .receive_window(VarInt::from_u32(WINDOW_BEFORE_LOGIN))
        .stream_receive_window(VarInt::from_u32(WINDOW))
        .datagram_receive_buffer_size(Some(WINDOW_BEFORE_LOGIN as usize));
    config.transport_config(Arc::new(transport));
    Ok((config, host))
}

/// Settings of the server's sockets. After a crash, the next server can tell old clients at once
/// that their connections are gone, because it derives the same secret from the host key.
pub fn endpoint(key: &[u8]) -> Result<quinn::EndpointConfig, Error> {
    let failed = |_| Error::General("deriving a key".into());
    let secret = hkdf::Salt::new(hkdf::HKDF_SHA256, b"yon reset 1").extract(key);
    let derive = |name: &[u8]| -> Result<[u8; 32], aws_lc_rs::error::Unspecified> {
        let mut bytes = [0; 32];
        secret.expand(&[name], hkdf::HKDF_SHA256)?.fill(&mut bytes)?;
        Ok(bytes)
    };
    let (reset, ids) = (derive(b"stateless reset").map_err(failed)?, derive(b"connection ids").map_err(failed)?);
    let mut config = quinn::EndpointConfig::new(Arc::new(hmac::Key::new(hmac::HMAC_SHA256, &reset)));
    // It answers only to connection numbers that it could have given out itself.
    let ids = u64::from_le_bytes(*ids.first_chunk().expect("8 of 32 bytes"));
    config.cid_generator(move || Box::new(HashedConnectionIdGenerator::from_key(ids)));
    Ok(config)
}

/// Call once a client has logged in: it may now send more.
pub fn trust_client(connection: &Connection) {
    connection.set_receive_window(VarInt::from_u32(WINDOW));
}

/// The server may wait this long before it acknowledges a packet. By then it often has something
/// to send anyway, so the acknowledgement travels for free.
const ACKNOWLEDGE: Duration = Duration::from_millis(150);

/// A client's socket, for one connection.
pub fn client_endpoint(from: std::net::SocketAddr) -> std::io::Result<quinn::Endpoint> {
    let mut config = quinn::EndpointConfig::default();
    // With one connection on a socket, packets need no number to tell connections apart.
    config.cid_generator(|| Box::new(RandomConnectionIdGenerator::new(0)));
    let socket = std::net::UdpSocket::bind(from)?;
    quinn::Endpoint::new(config, None, socket, Arc::new(quinn::TokioRuntime))
}

/// Settings of a client. It connects to any server; check [`HostKey::of_peer`] before sending.
pub fn client() -> Result<quinn::ClientConfig, Error> {
    let provider = provider();
    let verifier = AnyEd25519(provider.signature_verification_algorithms);
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    tls.alpn_protocols = vec![PROTOCOL.to_vec()];
    tls.resumption = Resumption::disabled();
    let quic = QuicClientConfig::try_from(tls).map_err(|e| Error::General(e.to_string()))?;
    let mut config = quinn::ClientConfig::new(Arc::new(quic));
    let mut acknowledge = quinn::AckFrequencyConfig::default();
    acknowledge.ack_eliciting_threshold(VarInt::from_u32(8)).max_ack_delay(Some(ACKNOWLEDGE));
    let mut transport = transport();
    transport
        .ack_frequency_config(Some(acknowledge))
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(STREAMS_TO_CLIENT));
    config.transport_config(Arc::new(transport));
    Ok(config)
}

/// Checks that the server has the key it shows. Whether it is the right key is checked after the
/// handshake, because that may take a question to the user.
#[derive(Debug)]
struct AnyEd25519(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AnyEd25519 {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        HostKey::from_spki(key).map(|_| ServerCertVerified::assertion()).ok_or(Error::General("the server's key is not an Ed25519 key".into()))
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 only".into()))
    }

    fn verify_tls13_signature(&self, message: &[u8], key: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature_with_raw_key(message, &SubjectPublicKeyInfoDer::from(key.as_ref()), signed, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
