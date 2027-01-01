//! Tries to get into a real server on this machine, in ways that should and should not work.
#![allow(missing_docs)]

use quinn::{Connection, Endpoint, RecvStream, SendStream};
use ssh_key::PrivateKey;
use ssh_key::private::Ed25519Keypair;
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use yon_screen::{Receiver, Screen};
use yon_wire::message::{self, Login, MAX_BEFORE_LOGIN, MAX_MESSAGE, Open, Positions, SessionId, Size, Start, ToClient, ToServer, Tunnel, TunnelAnswer};
use yon_wire::proof::{HostKey, Proof, Purpose, Statement};
use yon_wire::quic::{self, Close, SERVER_NAME};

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
        let keys: Vec<String> = seeds.iter().map(|s| public(*s)).collect();
        Self::with_keys(name, &keys.join("\n"))
    }

    fn with_keys(name: &str, keys: &str) -> Self {
        let home = std::env::temp_dir().join(format!("yond-{name}-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        // Where new directories are open to the group, the keys in them would rightly not count.
        for dir in [&home, &home.join(".ssh")] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let file = home.join(".ssh/authorized_keys");
        std::fs::write(&file, keys).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let (process, user, address) = Self::run(&home, "127.0.0.1:0");
        Self { process, home, address, user }
    }

    fn run(home: &Path, listen: &str) -> (Child, String, SocketAddr) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_yond"));
        command.args(["--user", "--listen", listen]).env("HOME", home).env("XDG_RUNTIME_DIR", home).env_remove("XDG_STATE_HOME");
        let mut process = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(process.stderr.take().unwrap()).lines();
        // serving USER on UDP ADDRESS, key SHA256:...
        let first = lines.next().unwrap().unwrap();
        let words: Vec<&str> = first.split([' ', ',']).collect();
        let (user, address) = (words[1].to_owned(), words[4].parse().unwrap());
        std::thread::spawn(move || lines.map_while(Result::ok).for_each(|l| eprintln!("server: {l}")));
        (process, user, address)
    }

    /// Stops the server, politely or not, and starts another in its place.
    fn restart(&mut self, signal: &str) {
        Command::new("kill").args([signal, &self.process.id().to_string()]).status().unwrap();
        self.process.wait().unwrap();
        self.process = Self::run(&self.home, &self.address.to_string()).0;
    }

    fn sessions(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.home.join("yond")).into_iter().flatten().map(|e| e.unwrap().path()).filter(|p| p.is_dir()).collect()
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
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        for session in self.sessions() {
            if let Ok(login) = std::fs::read_to_string(session.join("pid")) {
                let _ = Command::new("pkill").args(["-P", &login]).status();
            }
        }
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
    /// A login with a proof by this key.
    fn login(&self, user: &str, session: SessionId, (seed, purpose): (u8, Purpose), open: Open) -> Login {
        let statement = Statement::new(&self.challenge, &quic::unique(&self.connection).unwrap(), &self.host, user, &session, &open);
        Login { user: user.into(), session, proofs: vec![Proof::sign(&key(seed), purpose, &statement).unwrap()], open }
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

    /// The normal output of a command, and its status.
    async fn output(&mut self) -> (String, i32) {
        let mut output = Vec::new();
        loop {
            match self.next().await {
                ToClient::Output { bytes, .. } => output.extend(bytes),
                ToClient::Exit(code) => return (String::from_utf8(output).unwrap(), code),
                other => panic!("{other:?}"),
            }
        }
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
const RETURN: Open = Open::Return { lines: 0, output: Positions { out: 0, err: 0 } };

fn public(seed: u8) -> String {
    key(seed).public_key().to_openssh().unwrap()
}
fn return_key(seed: u8) -> [u8; 32] {
    key(seed).public_key().key_data().ed25519().unwrap().0
}
fn start(return_seed: u8) -> Open {
    let terminal = Some(Size { cols: 80, rows: 24, cursor_row: 0 });
    Open::Start(Start {
        return_key: return_key(return_seed),
        terminal,
        command: None,
        asked_before: None,
        forward_agent: false,
        only_tunnels: false,
        language: vec![],
    })
}
fn run(return_seed: u8, command: &str) -> Open {
    Open::Start(Start {
        return_key: return_key(return_seed),
        terminal: None,
        command: Some(command.into()),
        asked_before: None,
        forward_agent: false,
        only_tunnels: false,
        language: vec![],
    })
}
/// Waits, but not for ever.
async fn until(done: impl Fn() -> bool) {
    let wait = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(PATIENCE, wait).await.expect("it never happened");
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
    let login = client.login(&server.user, [7; 16], (1, Purpose::Login), start(2));
    client.say(&ToServer::Login(login)).await;
    client.say(&input(0, first)).await;
    until(|| ran() == "a").await;
    client.connection.close(Close::Replaced.into(), b"");

    // Asking again gets the same session. It skips what it has, and takes what is new.
    let mut client = server.connect().await;
    let login = client.login(&server.user, [7; 16], (1, Purpose::Login), start(2));
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { proof: 0 }));
    client.say(&input(0, &format!("{first}{second}"))).await;
    client.watch(|s| s.meta.seen == (first.len() + second.len()) as u64).await;
    client.connection.close(Close::Replaced.into(), b"");

    // Returning needs only the key that was made for this session.
    let mut client = server.connect().await;
    let login = client.login(&server.user, [7; 16], (2, Purpose::Return), RETURN);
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
async fn sessions_survive_the_server() {
    let mut server = Server::start("survive", &[1]);
    let mut client = server.connect().await;
    let login = client.login(&server.user, [7; 16], (1, Purpose::Login), start(2));
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
    client.say(&input(0, " cd .ssh\r")).await;
    client.watch(|s| s.meta.seen == 9).await;
    let mut typed = 9;
    for signal in ["-TERM", "-KILL"] {
        server.restart(signal);
        if signal == "-TERM" {
            let closed = client.connection.closed().await;
            assert!(closed.to_string().contains(&(Close::Restarting as u32).to_string()), "{closed}");
        }
        client = server.connect().await;
        let login = client.login(&server.user, [7; 16], (2, Purpose::Return), RETURN);
        assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
        let line = format!(" pwd >> ../{}\r", signal.trim_start_matches('-'));
        client.say(&input(typed, &line)).await;
        typed += line.len();
        client.watch(|s| s.meta.seen == typed as u64).await;
        let pwd = std::fs::read_to_string(server.home.join(&signal[1..])).unwrap();
        assert!(pwd.trim().ends_with(".ssh"), "the same shell: {pwd}");
    }
    assert_eq!(server.sessions().len(), 1);
    client.say(&ToServer::Close).await;
    until(|| server.sessions().is_empty()).await;
}

/// The login process that started a session is killed, so nobody cleans up after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_outlives_its_login_process_and_leaves_nothing_behind() {
    let server = Server::start("orphan", &[1]);
    let mut client = server.connect().await;
    let login = client.login(&server.user, [7; 16], (1, Purpose::Login), start(2));
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
    let dir = server.sessions().pop().unwrap();
    let helper = std::fs::read_to_string(dir.join("pid")).unwrap();
    let children = Command::new("pgrep").args(["-P", &helper]).output().unwrap().stdout;
    let session = String::from_utf8(children).unwrap().trim().to_owned();
    let is_alive = |pid: &str| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "));
    let kill = |pid: &str| assert!(Command::new("kill").args(["-KILL", pid]).status().unwrap().success());
    kill(&helper);
    until(|| !is_alive(&helper)).await;

    // Others that start do not touch it, and its client can come back.
    for number in [8, 9] {
        let mut other = server.connect().await;
        let login = other.login(&server.user, [number; 16], (1, Purpose::Login), run(3, "true"));
        assert!(matches!(other.log_in(login).await, ToClient::Accepted { .. }));
        assert_eq!(other.output().await.1, 0);
        other.connection.close(Close::Done.into(), b"");
        until(|| server.sessions() == [dir.clone()]).await;
        client.connection.close(Close::Replaced.into(), b"");
        client = server.connect().await;
        let login = client.login(&server.user, [7; 16], (2, Purpose::Return), RETURN);
        assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
    }

    kill(&session);
    until(|| !is_alive(&session)).await;
    assert!(dir.exists());
    let mut other = server.connect().await;
    let login = other.login(&server.user, [10; 16], (1, Purpose::Login), run(3, "true"));
    assert!(matches!(other.log_in(login).await, ToClient::Accepted { .. }));
    assert!(!dir.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restricted_key_does_what_it_may_and_no_more() {
    let keys =
        format!("command=\"echo only this; echo $SSH_ORIGINAL_COMMAND\",restrict {}\nfrom=\"10.0.0.0/8\" {}\nno-pty {}", public(1), public(3), public(4));
    let server = Server::with_keys("restricted", &keys);
    let me = &server.user;
    for (number, seed, open, expected) in
        [(1, 1, run(2, "rm -rf x"), Some("only this\nrm -rf x\n")), (2, 1, start(2), None), (3, 4, run(2, "echo free"), Some("free\n")), (4, 4, start(2), None)]
    {
        let mut client = server.connect().await;
        let login = client.login(me, [number; 16], (seed, Purpose::Login), open);
        match (client.log_in(login).await, expected) {
            (ToClient::Accepted { .. }, Some(expected)) => assert_eq!(client.output().await, (expected.into(), 0)),
            (ToClient::Failed(why), None) => assert!(why.contains("terminal"), "{why}"),
            (answer, _) => panic!("{number}: {answer:?}"),
        }
    }
    let mut client = server.connect().await;
    let elsewhere = client.login(me, [5; 16], (3, Purpose::Login), run(2, "true"));
    assert!(is_refused(&client.log_in(elsewhere).await), "from another network than it may");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_leads_where_the_key_may_go() {
    let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = echo.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = echo.accept().await {
            tokio::spawn(async move {
                let (mut read, mut write) = socket.split();
                tokio::io::copy(&mut read, &mut write).await
            });
        }
    });
    let keys = format!(
        "{}\nrestrict {}\nrestrict,port-forwarding,permitopen=\"127.0.0.1:{port}\" {}\ncommand=\"echo no\",permitopen=\"127.0.0.1:1\" {}",
        public(1),
        public(3),
        public(4),
        public(5)
    );
    let server = Server::with_keys("tunnel", &keys);
    let only_tunnels = || match run(2, "") {
        Open::Start(start) => Open::Start(Start { command: None, only_tunnels: true, ..start }),
        other => other,
    };
    for (seed, may_start, may_connect) in [(1, true, true), (3, false, false), (4, true, true), (5, true, false)] {
        let mut client = server.connect().await;
        let login = client.login(&server.user, [seed; 16], (seed, Purpose::Login), only_tunnels());
        match client.log_in(login).await {
            ToClient::Accepted { .. } => assert!(may_start, "{seed}"),
            ToClient::Failed(why) => {
                assert!(!may_start && why.contains("not allowed"), "{seed}: {why}");
                continue;
            }
            other => panic!("{seed}: {other:?}"),
        }
        // More than all windows, both ways at once, and an end that only half closes.
        let data: Vec<u8> = (0..5_000_000u32).map(|n| ((n * 7) >> 3) as u8).collect();
        let (mut send, mut receive) = tokio::time::timeout(PATIENCE, client.connection.open_bi()).await.expect("room for a tunnel").unwrap();
        message::send(&mut send, &Tunnel { host: "127.0.0.1".into(), port }).await.unwrap();
        let answer: TunnelAnswer = tokio::time::timeout(PATIENCE, message::receive(&mut receive, 1024)).await.unwrap().unwrap();
        assert_eq!(answer.is_ok(), may_connect, "{seed}: {answer:?}");
        if may_connect {
            let sent = data.clone();
            let sending = tokio::spawn(async move {
                send.write_all(&sent).await.unwrap();
                send.finish().unwrap();
            });
            let back = tokio::time::timeout(PATIENCE, receive.read_to_end(10_000_000)).await.unwrap().unwrap();
            assert!(back == data, "{seed}: {} of {} bytes, or others", back.len(), data.len());
            sending.await.unwrap();
            // A port where nobody listens, and the session is still there after that.
            let (mut send, mut receive) = client.connection.open_bi().await.unwrap();
            message::send(&mut send, &Tunnel { host: "127.0.0.1".into(), port: 1 }).await.unwrap();
            let answer: TunnelAnswer = message::receive(&mut receive, 1024).await.unwrap();
            assert!(answer.is_err(), "{seed}");
        }
        assert_eq!(server.sessions().len(), 1);
        client.say(&ToServer::Close).await;
        until(|| server.sessions().is_empty()).await;
    }
}

/// Without a login there are no tunnels, and a client that did not offer its agent is not asked.
#[tokio::test(flavor = "multi_thread")]
async fn the_agent_is_lent_only_if_offered_and_allowed() {
    let server = Server::with_keys("agent", &format!("{}\nno-agent-forwarding {}", public(1), public(3)));
    let ask = "import socket,os\ns=socket.socket(socket.AF_UNIX);s.connect(os.environ['SSH_AUTH_SOCK']);s.sendall(b'\\0\\0\\0\\1\\x0b');print(s.recv(9))";
    let command = format!("test -S \"$SSH_AUTH_SOCK\" && stat -c %a \"$(dirname $SSH_AUTH_SOCK)\" && python3 -c \"{ask}\" || echo none");
    for (seed, offered, expected) in [(1, true, "700\nb'hello'\n"), (1, false, "none\n"), (3, true, "none\n")] {
        let mut client = server.connect().await;
        let stranger = tokio::time::timeout(Duration::from_millis(200), client.connection.open_bi()).await;
        assert!(stranger.is_err(), "a tunnel before the login");
        let Open::Start(start) = run(2, &command) else { unreachable!() };
        let login =
            client.login(&server.user, [seed + u8::from(offered) * 8; 16], (seed, Purpose::Login), Open::Start(Start { forward_agent: offered, ..start }));
        quic::lend_agent(&client.connection);
        assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
        let connection = client.connection.clone();
        let lend = tokio::spawn(async move {
            let (mut send, mut receive) = connection.accept_bi().await.unwrap();
            let mut wish = [0; 5];
            receive.read_exact(&mut wish).await.unwrap();
            assert_eq!(wish, [0, 0, 0, 1, 11]);
            send.write_all(b"hello").await.unwrap();
            let _ = receive.read_to_end(9).await;
        });
        assert_eq!(client.output().await, (expected.into(), 0), "{seed} {offered}");
        lend.abort();
    }
    let left = || std::fs::read_dir(&server.home).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("yon-agent"));
    until(|| !left()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_continues_where_it_was() {
    let server = Server::start("command", &[1]);
    let me = &server.user;
    let mut client = server.connect().await;
    // More than may wait, so it stops until we have confirmed some.
    let command = "head -c 9000000 /dev/zero | tr '\\0' x; cat; echo oops >&2; exit 9";
    let login = client.login(me, [7; 16], (1, Purpose::Login), run(2, command));
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
    let mut got = 0;
    while got < 3_000_000 {
        if let ToClient::Output { at, bytes, .. } = client.next().await {
            assert_eq!(at, got);
            got += bytes.len() as u64;
        }
    }
    client.connection.close(Close::Replaced.into(), b"");

    let mut client = server.connect().await;
    let output = Positions { out: got, err: 0 };
    let login = client.login(me, [7; 16], (2, Purpose::Return), Open::Return { lines: 0, output });
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
    client.say(&input(0, "\0\r\n~.")).await;
    client.say(&ToServer::InputEnd(5)).await;
    let (mut tail, mut errors) = (Vec::new(), Vec::new());
    loop {
        match client.next().await {
            ToClient::Output { err: true, bytes, .. } => errors.extend(bytes),
            ToClient::Output { at, bytes, .. } => {
                assert_eq!(at, got, "nothing twice, nothing missing");
                got += bytes.len() as u64;
                tail = bytes;
                client.say(&ToServer::HaveOutput(Positions { out: got, err: 0 })).await;
            }
            ToClient::Exit(code) => break assert_eq!(code, 9),
            other => assert_eq!(other, ToClient::HaveInput(5)),
        }
    }
    assert_eq!(got, 9_000_005);
    assert!(tail.ends_with(b"\0\r\n~."), "bytes stay as they are");
    assert_eq!(errors, b"oops\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exit_that_got_lost_is_told_again() {
    let server = Server::start("exit", &[1]);
    let me = &server.user;
    for (number, open) in [(1, run(2, "exit 7")), (2, start(2))] {
        let mut client = server.connect().await;
        let login = client.login(me, [number; 16], (1, Purpose::Login), open);
        assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
        if number == 2 {
            client.say(&input(0, " exit 7\r")).await;
        }
        for _ in 0..2 {
            while client.next().await != ToClient::Exit(7) {}
            client.connection.close(Close::Replaced.into(), b"");
            client = server.connect().await;
            let login = client.login(me, [number; 16], (2, Purpose::Return), RETURN);
            assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_never_runs_twice() {
    let server = Server::start("twice", &[1]);
    let ask = |asked_before| match run(2, "echo ran >> ran") {
        Open::Start(start) => Open::Start(Start { asked_before, ..start }),
        other => other,
    };
    for (number, asked_before, starts) in [(7, None, true), (7, Some(1), false), (8, Some(1), true), (9, Some(7200), false), (10, Some(u32::MAX), false)] {
        let mut client = server.connect().await;
        let login = client.login(&server.user, [number; 16], (1, Purpose::Login), ask(asked_before));
        match client.log_in(login).await {
            ToClient::Accepted { .. } => assert!(starts, "{number} {asked_before:?}"),
            ToClient::Gone => assert!(!starts, "{number} {asked_before:?}"),
            other => panic!("{other:?}"),
        }
        if starts {
            assert_eq!(client.output().await.1, 0);
            client.connection.close(Close::Done.into(), b"");
            until(|| server.sessions().is_empty()).await;
        }
    }
    assert_eq!(std::fs::read_to_string(server.home.join("ran")).unwrap(), "ran\nran\n");
}

/// What a client that leaves means for a command.
#[tokio::test(flavor = "multi_thread")]
async fn leaving_ends_a_command() {
    let server = Server::start("leaving", &[1]);
    let mut client = server.connect().await;
    let login = client.login(&server.user, [7; 16], (1, Purpose::Login), run(2, "trap 'echo hup > hup; exit' HUP; echo ready; sleep 100 & wait"));
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
    assert!(matches!(client.next().await, ToClient::Output { .. }));
    client.connection.close(Close::Done.into(), b"");
    until(|| server.home.join("hup").exists()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wrong_key_or_name_or_connection_is_refused() {
    let server = Server::start("wrong", &[1]);
    let me = &server.user;

    let mut client = server.connect().await;
    let stranger = client.login(me, [1; 16], (9, Purpose::Login), start(2));
    assert!(is_refused(&client.log_in(stranger).await), "an unknown key");

    let mut client = server.connect().await;
    let mut other_user = client.login("root2", [1; 16], (1, Purpose::Login), start(2));
    other_user.user = "root2".into();
    assert!(is_refused(&client.log_in(other_user).await), "another account");

    let mut client = server.connect().await;
    let mut other_name = client.login("root2", [1; 16], (1, Purpose::Login), start(2));
    other_name.user = me.clone();
    assert!(is_refused(&client.log_in(other_name).await), "a proof for another account");

    // What a network process in the wrong hands might try.
    let mut client = server.connect().await;
    let mut other_command = client.login(me, [1; 16], (1, Purpose::Login), run(2, "true"));
    other_command.open = run(2, "echo gotcha > gotcha");
    assert!(is_refused(&client.log_in(other_command).await), "another command than was signed");

    let (first, mut second) = (server.connect().await, server.connect().await);
    let stolen = first.login(me, [1; 16], (1, Purpose::Login), start(2));
    assert!(is_refused(&second.log_in(stolen.clone()).await), "a proof made for another connection");

    // The same connection, but the challenge has been used.
    let mut client = server.connect().await;
    let old = client.login(me, [1; 16], (1, Purpose::Login), start(2));
    let wrong = client.login(me, [1; 16], (9, Purpose::Login), start(2));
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
    let login = owner.login(me, [3; 16], (1, Purpose::Login), start(2));
    assert!(matches!(owner.log_in(login).await, ToClient::Accepted { .. }));

    for (seed, purpose, what) in
        [(1, Purpose::Return, "the user's key"), (6, Purpose::Return, "another key"), (2, Purpose::Login, "a proof for something else")]
    {
        let mut thief = server.connect().await;
        let login = thief.login(me, [3; 16], (seed, purpose), RETURN);
        assert!(is_refused(&thief.log_in(login).await), "{what}");
    }
    let mut thief = server.connect().await;
    let login = thief.login(me, [3; 16], (5, Purpose::Login), start(6));
    assert!(matches!(thief.log_in(login).await, ToClient::Gone), "the same number, another return key");
    let mut lost = server.connect().await;
    let login = lost.login(me, [4; 16], (2, Purpose::Return), RETURN);
    assert!(matches!(lost.log_in(login).await, ToClient::Gone), "no such session");

    // The owner noticed nothing.
    owner.say(&input(0, "x")).await;
    owner.watch(|s| s.meta.seen == 1).await;
}

/// Two clients that pick the same number at the same moment.
#[tokio::test(flavor = "multi_thread")]
async fn a_race_has_one_winner() {
    let server = Arc::new(Server::start("race", &[1]));
    for round in 0..10 {
        let mut clients = Vec::new();
        for return_seed in 20..26 {
            clients.push((return_seed, server.connect().await));
        }
        let start = Arc::new(tokio::sync::Barrier::new(clients.len()));
        let mut answers = tokio::task::JoinSet::new();
        for (return_seed, mut client) in clients {
            let (server, start) = (server.clone(), start.clone());
            answers.spawn(async move {
                let login = client.login(&server.user, [round; 16], (1, Purpose::Login), run(return_seed, "sleep 1"));
                start.wait().await;
                let answer = client.log_in(login).await;
                client.connection.close(Close::Done.into(), b"");
                answer
            });
        }
        let answers = answers.join_all().await;
        assert_eq!(answers.iter().filter(|a| matches!(a, ToClient::Accepted { .. })).count(), 1, "{answers:?}");
        assert!(answers.iter().all(|a| matches!(a, ToClient::Accepted { .. } | ToClient::Gone)), "{answers:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A session that its user has changed, and a client that does not read.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_cannot_fill_the_servers_memory() {
    use yon_local::{FromSession, send};
    let server = Server::start("memory", &[1]);
    let memory = || {
        let status = std::fs::read_to_string(format!("/proc/{}/status", server.process.id())).unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse::<usize>().unwrap() / 1024
    };
    // Our own process poses as the session: the network process trusts the directory.
    let dir = server.home.join("yond").join("0b".repeat(16));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(dir.parent().unwrap(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(dir.join("socket")).unwrap();
    let hex: String = return_key(2).iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(dir.join("owner"), format!("{hex} {}", server.user)).unwrap();

    let mut client = server.connect().await;
    let login = client.login(&server.user, [0x0b; 16], (2, Purpose::Return), RETURN);
    assert!(matches!(client.log_in(login).await, ToClient::Accepted { .. }));
    let before = memory();
    let writing = tokio::task::spawn_blocking(move || {
        let mut session = listener.accept().unwrap().0;
        for _ in 0..64 {
            send(&mut session, &FromSession::Update(vec![7; 4 << 20])).unwrap();
        }
        send(&mut session, &FromSession::Message(ToClient::Bell)).unwrap();
        session
    });
    assert!(matches!(client.next().await, ToClient::Bell), "dropped updates do not disturb the rest");
    let grown = memory().saturating_sub(before);
    assert!(grown < 80, "grew by {grown} MB");
    drop(writing.await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_get_little() {
    let server = Server::start("little", &[1]);
    let mut client = server.connect().await;
    // More than fits before login. The server hangs up without reading it.
    let long = ToServer::Input { at: 0, bytes: vec![0; MAX_BEFORE_LOGIN + 1] };
    let _ = tokio::time::timeout(Duration::from_secs(2), message::send(&mut client.send, &long)).await;
    assert!(client.try_next().await.is_err());

    // Many small messages are no way around that.
    let mut client = server.connect().await;
    let small = input(0, &"x".repeat(1000));
    let flood = async { while message::send(&mut client.send, &small).await.is_ok() {} };
    tokio::time::timeout(Duration::from_secs(5), flood).await.expect("the server hangs up");

    // A client that asks for a session that is not there, and then stops answering, still counts.
    let mut waiting = Vec::new();
    for _ in 0..8 {
        waiting.push(server.connect().await);
    }
    for client in &mut waiting {
        let login = client.login(&server.user, [9; 16], (2, Purpose::Return), RETURN);
        assert!(matches!(client.log_in(login).await, ToClient::Gone));
    }
    drop(waiting);
    tokio::time::sleep(Duration::from_millis(500)).await;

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
        tls.alpn_protocols = vec![b"yon/3".to_vec()];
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
