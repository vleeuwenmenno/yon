//! The user's SSH keys: files, and those an SSH agent holds.

use crate::files;
use crate::style::{Ink, Pen};
use crate::system;
use crate::target::{Options, Target};
use anyhow::{Context, Result, bail};
use ssh_key::{Algorithm, EcdsaCurve, HashAlg, PrivateKey, PublicKey, Signature};
use std::collections::VecDeque;
use std::fs::{File, Metadata};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use yon_wire::message::MAX_PROOFS;
use yon_wire::proof::{Proof, Purpose, Statement};

/// Longest answer of an agent.
const MAX_ANSWER: usize = 256 << 10;
/// A security key may be waiting for a touch.
const AGENT_PATIENCE: Duration = Duration::from_secs(60);

/// Message numbers of the agent protocol.
const LIST: u8 = 11;
const LISTED: u8 = 12;
const SIGN: u8 = 13;
const SIGNED: u8 = 14;

#[derive(Clone)]
enum Source {
    Agent(PathBuf),
    File(PathBuf, Box<PrivateKey>),
    /// A file with a passphrase.
    Locked(PathBuf, Box<PrivateKey>),
}

/// A key that might be accepted.
#[derive(Clone)]
pub struct Key {
    public: PublicKey,
    /// The comment in the file or the agent: often an address, or the key's name in a password manager.
    name: String,
    source: Source,
}

impl Key {
    pub fn fingerprint(&self) -> String {
        self.public.fingerprint(HashAlg::Sha256).to_string()
    }

    /// The file to unlock with a passphrase before this key can sign.
    pub fn locked(&self) -> Option<&Path> {
        if let Source::Locked(path, _) = &self.source { Some(path) } else { None }
    }

    /// Whether the passphrase was right.
    pub fn unlock(&mut self, passphrase: &str) -> bool {
        let Source::Locked(path, key) = &self.source else { return true };
        let Ok(key) = key.decrypt(passphrase) else { return false };
        self.source = Source::File(path.clone(), Box::new(key));
        true
    }

    /// Signs. This may take long: an agent can be waiting for the user.
    pub fn prove(&self, statement: &Statement) -> Result<Proof> {
        match &self.source {
            Source::Agent(socket) => {
                let data = Proof::for_agent(Purpose::Login, statement)?;
                let signature = agent_sign(socket, &self.public, &data)?;
                Ok(Proof::from_agent(&self.public, Purpose::Login, signature)?)
            }
            Source::File(_, key) => Ok(Proof::sign(key, Purpose::Login, statement)?),
            Source::Locked(path, _) => bail!("{} is locked", path.display()),
        }
    }

    /// Where it is and what it asks of the user.
    fn place(&self) -> String {
        let place = match &self.source {
            Source::Agent(_) => "in the SSH agent".into(),
            Source::File(path, _) => path.display().to_string(),
            Source::Locked(path, _) => format!("{}, asks for its passphrase", path.display()),
        };
        if self.public.algorithm() == Algorithm::SkEd25519 { place + ", must be touched" } else { place }
    }

    /// The user has to do something for each signature.
    fn needs_user(&self) -> bool {
        self.locked().is_some() || self.public.algorithm() == Algorithm::SkEd25519
    }
}

/// The kind of key in the words people know.
fn kind(key: &PublicKey) -> &'static str {
    match key.algorithm() {
        Algorithm::Ed25519 => "Ed25519",
        Algorithm::SkEd25519 => "Ed25519-SK",
        _ => "ECDSA",
    }
}

/// Keys to try, best first.
pub struct Keys {
    keys: VecDeque<Key>,
    /// The first key worked last time.
    sure: bool,
    /// Why some keys are not there.
    pub problems: Vec<String>,
}

impl Keys {
    /// Reads files and asks the agent.
    pub fn find(target: &Target, last: Option<&str>) -> Self {
        let mut problems = Vec::new();
        let mut wanted = Vec::new();
        let mut files = Vec::new();
        for path in &target.key_files {
            let public = PublicKey::read_openssh_file(&PathBuf::from(format!("{}.pub", path.display()))).ok();
            match read(path) {
                Ok((metadata, text)) => match PrivateKey::from_openssh(&text) {
                    Ok(key) => {
                        let public = key.public_key().clone();
                        let locked = key.is_encrypted();
                        // An agent may hold it too, and that is still fine.
                        wanted.push(public.clone());
                        if let Err(e) = files::check_access(&metadata, true) {
                            problems.push(format!("{}: {e}", path.display()));
                            continue;
                        }
                        let name = printable(key.comment());
                        let source = if locked { Source::Locked } else { Source::File }(path.clone(), Box::new(key));
                        files.push(Key { public, name, source });
                    }
                    // The configured key may be the public half of one in the agent.
                    Err(e) => match PublicKey::from_openssh(&String::from_utf8_lossy(&text)) {
                        Ok(public) => wanted.push(public),
                        Err(_) => problems.push(format!("{}: {e}", path.display())),
                    },
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => wanted.extend(public),
                Err(e) => problems.push(format!("{}: {e}", path.display())),
            }
        }
        let held = match &target.agent {
            Some(socket) => agent_list(socket).unwrap_or_else(|e| {
                problems.push(format!("SSH agent: {e:#}"));
                Vec::new()
            }),
            None => Vec::new(),
        };
        let agent = |public: &PublicKey| {
            let source = Source::Agent(target.agent.clone()?);
            Some(Key { public: public.clone(), name: printable(public.comment()), source })
        };
        let is_wanted = |key: &PublicKey| wanted.iter().any(|w| w.key_data() == key.key_data());
        let mut keys: Vec<Key> = held.iter().filter(|k| is_wanted(k)).filter_map(agent).collect();
        keys.extend(files.into_iter().filter(|f| !held.iter().any(|h| h.key_data() == f.public.key_data())));
        let others = held.iter().filter(|k| !is_wanted(k));
        if !target.only_these {
            keys.extend(others.filter_map(agent));
        } else if let count @ 1.. = others.count() {
            problems.push(format!("keys in the SSH agent that the settings leave out: {count}"));
        }
        keys.retain(|key| {
            // RUSTSEC-2026-0387. P-256 signatures must come from an external agent.
            if matches!(key.public.algorithm(), Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 }) && !matches!(key.source, Source::Agent(_)) {
                problems.push(format!("{}: use an SSH agent for P-256 keys, or an Ed25519 key", key.fingerprint()));
                return false;
            }
            // `sk-ecdsa` keys wait for a fix in the ssh-key library, which writes their signatures
            // down wrongly.
            let supported = matches!(key.public.algorithm(), Algorithm::Ed25519 | Algorithm::SkEd25519 | Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 });
            if !supported {
                problems.push(format!("yon does not support {} keys: {} {}", key.public.algorithm(), key.fingerprint(), key.name));
            }
            supported
        });
        // Keys that need the user come last, unless one of them worked last time.
        keys.sort_by_key(|key| (Some(key.fingerprint().as_str()) != last, key.needs_user()));
        let sure = keys.first().is_some_and(|key| Some(key.fingerprint().as_str()) == last);
        Self { keys: keys.into(), sure, problems }
    }

    /// Two lines for each key, so that it fits a narrow terminal too.
    fn describe(&self, pen: Pen) -> String {
        let mut text = String::new();
        if self.keys.is_empty() {
            text += &format!("  {}\n", pen.paint(Ink::Bad, "There are none that yon can use."));
        }
        let width = self.keys.iter().map(|k| k.name.chars().count()).max().unwrap_or(0);
        for (n, key) in self.keys.iter().enumerate() {
            let last = if n == 0 && self.sure { pen.paint(Ink::Good, "✓ worked last time") } else { String::new() };
            let name = pen.paint(Ink::Strong, format!("{:<width$}", if key.name.is_empty() { "(no name)" } else { &key.name }));
            text += format!("  {}  {name}  {last}", pen.paint(Ink::Accent, n + 1)).trim_end();
            text +=
                &format!("\n     {} {}\n", pen.paint(Ink::Name, kind(&key.public)), pen.paint(Ink::Quiet, format!("{} · {}", key.fingerprint(), key.place())));
        }
        if !self.problems.is_empty() {
            text += &format!("\n{}\n", pen.paint(Ink::Warning, "NOT USED"));
        }
        for problem in &self.problems {
            text += &format!("  {problem}\n");
        }
        text.trim_end().into()
    }

    /// The keys to offer next: several at once, because each refusal costs a round trip. A key
    /// that worked last time, or that needs the user, goes alone.
    pub fn next_batch(&mut self) -> Vec<Key> {
        let mut batch: Vec<Key> = self.keys.pop_front().into_iter().collect();
        if !std::mem::take(&mut self.sure) && batch.iter().all(|k| !k.needs_user()) {
            while batch.len() < MAX_PROOFS
                && let Some(key) = self.keys.pop_front_if(|k| !k.needs_user())
            {
                batch.push(key);
            }
        }
        batch
    }
}

/// What `yon --keys` prints. Without a host, the keys for one that no setting mentions.
pub fn list(mut options: Options, pen: Pen) -> Result<String> {
    let any = options.host.is_empty();
    if any {
        options.host = "host.invalid".into();
    }
    let target = Target::find(options)?;
    let last = files::last_key(&target.known_as());
    let whose = if any { "for any host; name one to see its own".into() } else { format!("for {}@{}", target.user, target.name) };
    let home = system::home().display().to_string();
    let agent = target.agent.as_ref().map_or("none".into(), |a| a.display().to_string().replacen(&home, "~", usize::from(!home.is_empty())));
    let (title, agent) = (pen.paint(Ink::Title, "KEYS"), format!("SSH agent  {agent}"));
    Ok(format!("\n{title} {}\n{}\n\n{}\n", pen.paint(Ink::Strong, whose), pen.paint(Ink::Quiet, agent), Keys::find(&target, last.as_deref()).describe(pen)))
}

fn read(path: &Path) -> std::io::Result<(Metadata, Vec<u8>)> {
    let (mut file, mut text) = (File::open(path)?, Vec::new());
    file.read_to_end(&mut text)?;
    Ok((file.metadata()?, text))
}

/// Without characters that could do something to a terminal.
fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn agent_list(socket: &Path) -> Result<Vec<PublicKey>> {
    let answer = ask_agent(socket, LIST, &[])?;
    let mut rest = answer.strip_prefix(&[LISTED]).context("refused")?;
    let count = take_u32(&mut rest)?;
    let mut keys = Vec::new();
    for _ in 0..count.min(1000) {
        let key = take_string(&mut rest)?;
        let comment = String::from_utf8_lossy(take_string(&mut rest)?).into_owned();
        // Certificates and unknown kinds are skipped.
        keys.extend(PublicKey::from_bytes(key).map(|mut key| {
            key.set_comment(comment);
            key
        }));
    }
    Ok(keys)
}

fn agent_sign(socket: &Path, key: &PublicKey, data: &[u8]) -> Result<Signature> {
    let mut request = Vec::new();
    for part in [&key.to_bytes()?[..], data] {
        request.extend((part.len() as u32).to_be_bytes());
        request.extend(part);
    }
    request.extend([0; 4]); // no flags
    let answer = ask_agent(socket, SIGN, &request)?;
    let mut rest = answer.strip_prefix(&[SIGNED]).context("the SSH agent did not sign")?;
    Ok(Signature::try_from(take_string(&mut rest)?)?)
}

/// One question and its answer: a length, a number for the kind, and the contents.
fn ask_agent(socket: &Path, kind: u8, contents: &[u8]) -> Result<Vec<u8>> {
    let mut agent = system::open_agent(socket, AGENT_PATIENCE).with_context(|| socket.display().to_string())?;
    let length = (contents.len() as u32 + 1).to_be_bytes();
    agent.write_all(&[&length, &[kind][..], contents].concat())?;
    let mut length = [0; 4];
    agent.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_ANSWER {
        bail!("answer too long");
    }
    let mut answer = vec![0; length];
    agent.read_exact(&mut answer)?;
    Ok(answer)
}

fn take_u32(rest: &mut &[u8]) -> Result<u32> {
    let (number, tail) = rest.split_first_chunk().context("answer cut off")?;
    *rest = tail;
    Ok(u32::from_be_bytes(*number))
}
fn take_string<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8]> {
    let length = take_u32(rest)? as usize;
    let (string, tail) = rest.split_at_checked(length).context("answer cut off")?;
    *rest = tail;
    Ok(string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_key::private::Ed25519Keypair;

    fn target(dir: &Path, files: &[&str]) -> Target {
        Target {
            name: "far".into(),
            address: "far".into(),
            port: 444,
            user: "me".into(),
            key_files: files.iter().map(|f| dir.join(f)).collect(),
            only_these: false,
            agent: None,
            forward_agent: false,
        }
    }

    fn write(path: &Path, key: &PrivateKey) {
        let mut file = system::private_file().write(true).create(true).truncate(true).open(path).unwrap();
        file.write_all(key.to_openssh(ssh_key::LineEnding::LF).unwrap().as_bytes()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_keys_that_others_can_use_are_refused_but_public_ones_are_not() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("yon-open-keys-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[1; 32]));
        write(&dir.join("key"), &key);
        std::fs::write(dir.join("public"), key.public_key().to_openssh().unwrap()).unwrap();
        let allow = |name: &str, mode| std::fs::set_permissions(dir.join(name), PermissionsExt::from_mode(mode)).unwrap();
        for (mode, good) in [(0o600, true), (0o400, true), (0o640, false), (0o604, false), (0o620, false)] {
            allow("key", mode);
            let mut keys = Keys::find(&target(&dir, &["key"]), None);
            assert_eq!((keys.next_batch().len(), keys.problems.len()), if good { (1, 0) } else { (0, 1) }, "{mode:o}: {:?}", keys.problems);
        }

        // An agent that holds this key, for both ways to name it.
        let socket = dir.join("agent");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let blob = key.public_key().to_bytes().unwrap();
        let agent = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut client, _) = listener.accept().unwrap();
                client.read_exact(&mut [0; 5]).unwrap();
                let answer = [&[LISTED, 0, 0, 0, 1][..], &(blob.len() as u32).to_be_bytes(), &blob, &[0; 4]].concat();
                client.write_all(&[&(answer.len() as u32).to_be_bytes()[..], &answer].concat()).unwrap();
            }
        });
        allow("public", 0o666);
        for (name, problems) in [("public", 0), ("key", 1)] {
            let mut keys = Keys::find(&Target { agent: Some(socket.clone()), only_these: true, ..target(&dir, &[name]) }, None);
            let batch = keys.next_batch();
            assert!(batch.len() == 1 && matches!(batch[0].source, Source::Agent(_)), "{name}");
            assert_eq!(keys.problems.len(), problems, "{name}: {:?}", keys.problems);
        }
        agent.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn p256_files_are_never_offered_for_signing() {
        let dir = std::env::temp_dir().join(format!("yon-p256-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let algorithm = Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 };
        let key = PrivateKey::random(&mut ssh_key::rand_core::OsRng, algorithm).unwrap();
        let locked = key.encrypt(&mut ssh_key::rand_core::OsRng, "secret").unwrap();
        for key in [key, locked] {
            write(&dir.join("key"), &key);
            let mut keys = Keys::find(&target(&dir, &["key"]), None);
            assert!(keys.next_batch().is_empty());
            assert!(keys.problems.iter().any(|message| message.contains("SSH agent for P-256")));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_key_of_last_time_goes_first_and_locked_keys_last() {
        let dir = std::env::temp_dir().join(format!("yon-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut prints = Vec::new();
        for n in 0..5u8 {
            let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&[n; 32]));
            prints.push(key.fingerprint(HashAlg::Sha256).to_string());
            if n == 0 {
                key = key.encrypt(&mut ssh_key::rand_core::OsRng, "secret").unwrap();
            }
            write(&dir.join(n.to_string()), &key);
        }
        let target = target(&dir, &["0", "missing", "1", "2", "3", "4"]);
        let batches = |last: Option<&str>| {
            let mut keys = Keys::find(&target, last);
            assert!(keys.problems.is_empty(), "{:?}", keys.problems);
            let batches = std::iter::from_fn(|| Some(keys.next_batch()).filter(|b| !b.is_empty()));
            batches.map(|b| b.iter().map(|k| prints.iter().position(|p| *p == k.fingerprint()).unwrap()).collect()).collect::<Vec<Vec<_>>>()
        };
        assert_eq!(batches(None), [vec![1, 2, 3], vec![4], vec![0]]);
        assert_eq!(batches(Some(&prints[3])), [vec![3], vec![1, 2, 4], vec![0]]);
        assert_eq!(batches(Some(&prints[0])), [vec![0], vec![1, 2, 3], vec![4]]);

        let mut locked = Keys::find(&target, Some(&prints[0])).next_batch().remove(0);
        assert!(locked.locked().is_some() && !locked.unlock("wrong") && locked.unlock("secret") && locked.locked().is_none());

        let at = |n: usize| dir.join(n.to_string()).display().to_string();
        let text = Keys::find(&target, Some(&prints[3])).describe(Pen::plain());
        let lines: Vec<_> = text.lines().collect();
        assert!(lines.len() == 10 && lines[0].ends_with("worked last time") && lines[1].contains(&prints[3]) && lines[1].contains(&at(3)), "{text}");
        assert!(lines[9].contains(&prints[0]) && lines[9].contains(&format!("{}, asks for its passphrase", at(0))), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
