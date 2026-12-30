//! Tries to get into a real server on this machine, in ways that should and should not work.
#![allow(missing_docs)]

use fsrsh_screen::{Receiver, Screen};
use fsrsh_wire::message::{self, Login, MAX_BEFORE_LOGIN, MAX_MESSAGE, Open, SessionId, Start, ToClient, ToServer};
use fsrsh_wire::proof::{Proof, Purpose, Statement};
use fsrsh_wire::quic::{self, Close, HostKey, SERVER_NAME};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use ssh_key::PrivateKey;
use ssh_key::private::Ed25519Keypair;
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(20);

struct Server {
    process: Child,
    home: PathBuf,
    address: SocketAddr,
    user: String,
}

impl Server {
    /// A server that lets in the keys with these seeds.
    fn start(name: &str, seeds: &[u8]) -> Self {
        let home = std::env::temp_dir().join(format!("fsrshd-{name}-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        let keys: String = seeds.iter().map(|s| key(*s).public_key().to_openssh().unwrap() + "\n").collect();
        std::fs::write(home.join(".ssh/authorized_keys"), keys).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_fsrshd"));
        command.args(["--user", "--listen", "127.0.0.1:0"]).env("HOME", &home).env_remove("XDG_STATE_HOME");
        let mut process = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(process.stderr.take().unwrap()).lines();
        // serving USER on UDP ADDRESS, key SHA256:...
        let first = lines.next().unwrap().unwrap();
        let words: Vec<&str> = first.split([' ', ',']).collect();
        let (user, address) = (words[1].to_owned(), words[4].parse().unwrap());
        std::thread::spawn(move || lines.map_while(Result::ok).for_each(|l| eprintln!("server: {l}")));
        Self { process, home, address, user }
    }

    async fn connect(&self) -> Client {
        let endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let connection = endpoint.connect_with(quic::client().unwrap(), self.address, SERVER_NAME).unwrap().await.unwrap();
        let (send, receive) = connection.accept_bi().await.unwrap();
        let mut client = Client { host: HostKey::of_peer(&connection).unwrap(), connection, send, receive, challenge: [0; 32] };
        let ToClient::Challenge(challenge) = client.next().await else { panic!("no challenge") };
        client.challenge = challenge;
        client
    }

    fn login(&self, session: SessionId, proof: Proof, open: Open) -> Login {
        Login { user: self.user.clone(), session, proofs: vec![proof], open }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

struct Client {
    connection: Connection,
    send: SendStream,
    receive: RecvStream,
    host: HostKey,
    challenge: [u8; 32],
}

impl Client {
    fn statement(&self, user: &str) -> Statement {
        Statement::new(&self.connection, &self.challenge, &self.host, user).unwrap()
    }
    fn prove(&self, seed: u8, purpose: Purpose, user: &str) -> Proof {
        Proof::sign(&key(seed), purpose, &self.statement(user)).unwrap()
    }
    async fn say(&mut self, message: &ToServer) {
        message::send(&mut self.send, message).await.unwrap();
    }
    async fn next(&mut self) -> ToClient {
        self.try_next().await.unwrap()
    }
    async fn try_next(&mut self) -> std::io::Result<ToClient> {
        tokio::time::timeout(PATIENCE, message::receive(&mut self.receive, MAX_MESSAGE)).await.expect("no answer")
    }
    async fn log_in(&mut self, login: Login) -> ToClient {
        self.say(&ToServer::Login(login)).await;
        self.next().await
    }

    /// Follows the screen until `done`, confirming everything.
    async fn watch(&mut self, done: impl Fn(&Screen) -> bool) {
        let mut receiver = Receiver::new();
        tokio::time::timeout(PATIENCE, async {
            loop {
                let update = tokio::select! {
                    packet = self.connection.read_datagram() => packet.unwrap().to_vec(),
                    stream = self.connection.accept_uni() => {
                        let mut stream = stream.unwrap();
                        if !message::receive_bytes(&mut stream, MAX_MESSAGE).await.unwrap().is_empty() { continue }
                        stream.read_to_end(MAX_MESSAGE).await.unwrap()
                    }
                };
                let new = receiver.receive(&update).unwrap();
                self.connection.send_datagram(message::encode(&receiver.confirmation())[4..].to_vec().into()).unwrap();
                if new.is_some_and(|s| done(&s)) {
                    return;
                }
            }
        })
        .await
        .expect("the screen never showed it");
    }
}

fn key(seed: u8) -> PrivateKey {
    Ed25519Keypair::from_seed(&[seed; 32]).into()
}
fn start(return_seed: u8) -> Open {
    let return_key = key(return_seed).public_key().key_data().ed25519().unwrap().0;
    Open::Start(Start { return_key, cols: 80, rows: 24, cursor_row: 0, language: vec![] })
}
fn input(at: usize, text: &str) -> ToServer {
    ToServer::Input { at: at as u64, bytes: text.into() }
}
fn is_refused(answer: &ToClient) -> bool {
    matches!(answer, ToClient::Challenge(_))
}

#[tokio::test(flavor = "multi_thread")]
async fn keystrokes_run_once_whatever_happens_to_the_connection() {
    let server = Server::start("once", &[1]);
    let (first, second) = (" printf a >> ran\r", " printf b >> ran\r");
    let ran = || std::fs::read_to_string(server.home.join("ran")).unwrap_or_default();

    // The first connection dies without us hearing that the session started.
    let mut client = server.connect().await;
    let login = server.login([7; 16], client.prove(1, Purpose::Login, &server.user), start(2));
    client.say(&ToServer::Login(login)).await;
    client.say(&input(0, first)).await;
    while ran() != "a" {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    client.connection.close(Close::Replaced.into(), b"");

    // Asking again gets the same session. It skips what it has, and takes what is new.
    let mut client = server.connect().await;
    let login = server.login([7; 16], client.prove(1, Purpose::Login, &server.user), start(2));
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { proof: 0 }));
    client.say(&input(0, &format!("{first}{second}"))).await;
    client.watch(|s| s.meta.seen == (first.len() + second.len()) as u64).await;
    client.connection.close(Close::Replaced.into(), b"");

    // Returning needs only the key that was made for this session.
    let mut client = server.connect().await;
    let login = server.login([7; 16], client.prove(2, Purpose::Return, &server.user), Open::Return { lines: 0 });
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
    client.say(&input(first.len(), second)).await;
    let done = first.len() + second.len();
    client.say(&input(done, " exit 3\r")).await;
    client.watch(|s| s.meta.seen > 0).await;
    loop {
        match client.next().await {
            ToClient::Exit(code) => break assert_eq!(code, 3),
            _ => continue,
        }
    }
    assert_eq!(ran(), "ab");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wrong_key_or_name_or_connection_is_refused() {
    let server = Server::start("wrong", &[1]);
    let me = &server.user;

    let mut client = server.connect().await;
    let stranger = server.login([1; 16], client.prove(9, Purpose::Login, me), start(2));
    assert!(is_refused(&client.log_in(stranger).await), "an unknown key");

    let mut client = server.connect().await;
    let mut other_user = server.login([1; 16], client.prove(1, Purpose::Login, "root2"), start(2));
    other_user.user = "root2".into();
    assert!(is_refused(&client.log_in(other_user).await), "another account");

    let mut client = server.connect().await;
    let other_name = server.login([1; 16], client.prove(1, Purpose::Login, "root2"), start(2));
    assert!(is_refused(&client.log_in(other_name).await), "a proof for another account");

    let (first, mut second) = (server.connect().await, server.connect().await);
    let stolen = server.login([1; 16], first.prove(1, Purpose::Login, me), start(2));
    assert!(is_refused(&second.log_in(stolen.clone()).await), "a proof made for another connection");

    // The same connection, but the challenge has been used.
    let mut client = server.connect().await;
    let old = server.login([1; 16], client.prove(1, Purpose::Login, me), start(2));
    let wrong = server.login([1; 16], client.prove(9, Purpose::Login, me), start(2));
    assert!(is_refused(&client.log_in(wrong).await));
    assert!(is_refused(&client.log_in(old.clone()).await), "a proof of an earlier challenge");
    client.say(&ToServer::Login(old)).await;
    assert!(client.try_next().await.is_err(), "three attempts are enough");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_belongs_to_the_client_that_started_it() {
    let server = Server::start("mine", &[1, 5]);
    let me = &server.user;
    let mut owner = server.connect().await;
    let login = server.login([3; 16], owner.prove(1, Purpose::Login, me), start(2));
    assert!(matches!(owner.log_in(login).await, ToClient::Accepted { .. }));

    for (seed, purpose, what) in
        [(1, Purpose::Return, "the user's key"), (6, Purpose::Return, "another key"), (2, Purpose::Login, "a proof for something else")]
    {
        let mut thief = server.connect().await;
        let login = server.login([3; 16], thief.prove(seed, purpose, me), Open::Return { lines: 0 });
        assert!(is_refused(&thief.log_in(login).await), "{what}");
    }
    let mut thief = server.connect().await;
    let login = server.login([3; 16], thief.prove(5, Purpose::Login, me), start(6));
    assert!(matches!(thief.log_in(login).await, ToClient::Gone), "the same number, another return key");
    let mut lost = server.connect().await;
    let login = server.login([4; 16], lost.prove(2, Purpose::Return, me), Open::Return { lines: 0 });
    assert!(matches!(lost.log_in(login).await, ToClient::Gone), "no such session");

    // The owner noticed nothing.
    owner.say(&input(0, "x")).await;
    owner.watch(|s| s.meta.seen == 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_get_little() {
    let server = Server::start("little", &[1]);
    let mut client = server.connect().await;
    // More than fits before login. The server hangs up without reading it.
    let long = ToServer::Input { at: 0, bytes: vec![0; MAX_BEFORE_LOGIN + 1] };
    let _ = tokio::time::timeout(Duration::from_secs(2), message::send(&mut client.send, &long)).await;
    assert!(client.try_next().await.is_err());

    // Eight connections may wait to log in; the ninth is sent away until one leaves.
    let mut waiting = Vec::new();
    for _ in 0..8 {
        waiting.push(server.connect().await);
    }
    let endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let ninth = endpoint.connect_with(quic::client().unwrap(), server.address, SERVER_NAME).unwrap().await;
    assert!(ninth.is_err());
    drop(waiting.pop());
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.connect().await;
}

/// A client that only knows the key exchange of yesterday.
#[tokio::test(flavor = "multi_thread")]
async fn there_is_no_connection_without_post_quantum() {
    use rustls::crypto::aws_lc_rs as crypto;
    let server = Server::start("quantum", &[1]);
    for (groups, works) in [(vec![crypto::kx_group::X25519], false), (vec![crypto::kx_group::X25519, crypto::kx_group::X25519MLKEM768], true)] {
        let provider = Arc::new(rustls::crypto::CryptoProvider { kx_groups: groups, ..crypto::default_provider() });
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Anyone))
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"fsrsh/1".to_vec()];
        let config = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap()));
        let endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let result = endpoint.connect_with(config, server.address, SERVER_NAME).unwrap().await;
        assert_eq!(result.is_ok(), works, "{:?}", result.err());
    }
}

#[derive(Debug)]
struct Anyone;
impl rustls::client::danger::ServerCertVerifier for Anyone {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        unreachable!("TLS 1.3 only")
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![rustls::SignatureScheme::ED25519]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
