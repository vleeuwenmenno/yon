//! Proving that a client has a key, on this connection and no other.
//!
//! A proof is an OpenSSH `SSHSIG` signature with a namespace of our own, so it can never pass as
//! an SSH login, nor the reverse.

use crate::message::{Open, SessionId};
use serde::{Deserialize, Serialize};
use ssh_encoding::{Decode, Encode};
use ssh_key::public::{Ed25519PublicKey, KeyData};
use ssh_key::{Algorithm, HashAlg, PrivateKey, PublicKey, Signature, SshSig};

/// Hash inside the signature.
const HASH: HashAlg = HashAlg::Sha512;

/// The key a server is known by: a raw Ed25519 public key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HostKey(pub [u8; 32]);

impl HostKey {
    /// The key as in OpenSSH's files.
    pub fn to_openssh(&self) -> String {
        ed25519(self.0).to_openssh().expect("a valid key")
    }

    /// Reads what [`to_openssh`](Self::to_openssh) wrote.
    pub fn from_openssh(text: &str) -> Option<Self> {
        Some(Self(PublicKey::from_openssh(text).ok()?.key_data().ed25519()?.0))
    }

    /// Hash of the key as SSH computes it.
    fn hash(&self) -> [u8; 32] {
        ed25519(self.0).fingerprint(HashAlg::Sha256).sha256().expect("asked for SHA-256")
    }

    /// For people to compare: `SHA256:` and the hash.
    pub fn fingerprint(&self) -> String {
        ed25519(self.0).fingerprint(HashAlg::Sha256).to_string()
    }
}

/// What a proof is for. A proof for one purpose is worthless for another.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Purpose {
    /// Logging in with one of the user's keys.
    Login,
    /// Returning to a session with the key made for it.
    Return,
}

impl Purpose {
    fn namespace(self) -> &'static str {
        match self {
            Self::Login => "yon-login-1",
            Self::Return => "yon-return-1",
        }
    }
}

/// Exactly what is signed: it ties a proof to one challenge, connection and server, and to what
/// the user wants there.
#[derive(Clone)]
pub struct Statement(Vec<u8>);

impl Statement {
    /// `unique` is known only to the two ends of this connection. Of `open`, the size of the
    /// terminal, the language and how much the client already has are left out: they are not
    /// worth protecting, and not known yet.
    pub fn new(challenge: &[u8; 32], unique: &[u8; 32], host: &HostKey, user: &str, session: &SessionId, open: &Open) -> Self {
        let start = match open {
            Open::Start(start) => {
                Some((&start.return_key, start.terminal.is_some(), &start.command, start.asked_before, start.forward_agent, start.only_tunnels))
            }
            Open::Return { .. } => None,
        };
        let wanted = postcard::to_stdvec(&(user, session, start)).expect("memory is the only thing that can run out");
        Self([challenge, unique, &host.hash()[..], &wanted].concat())
    }
}

/// A signed statement, with the public key it was signed with.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proof(Vec<u8>);

impl Proof {
    /// Signs with a key we hold.
    pub fn sign(key: &PrivateKey, purpose: Purpose, statement: &Statement) -> ssh_key::Result<Self> {
        Self::pack(&key.sign(purpose.namespace(), HASH, &statement.0)?)
    }

    /// What an SSH agent must sign; give its answer to [`from_agent`](Self::from_agent).
    pub fn for_agent(purpose: Purpose, statement: &Statement) -> ssh_key::Result<Vec<u8>> {
        SshSig::signed_data(purpose.namespace(), HASH, &statement.0)
    }

    /// Makes a proof of an agent's signature.
    pub fn from_agent(key: &PublicKey, purpose: Purpose, signature: Signature) -> ssh_key::Result<Self> {
        Self::pack(&SshSig::new(key.key_data().clone(), purpose.namespace(), HASH, signature)?)
    }

    fn pack(signature: &SshSig) -> ssh_key::Result<Self> {
        let mut bytes = Vec::new();
        signature.encode(&mut bytes)?;
        Ok(Self(bytes))
    }

    /// The key it was signed with, if it is a proof of `statement` at all.
    pub fn verify(&self, purpose: Purpose, statement: &Statement) -> Option<PublicKey> {
        let signature = SshSig::decode(&mut &self.0[..]).ok()?;
        // The decoder is more forgiving than we want: there is one way to write a proof down.
        let again = SshSig::new(signature.public_key().clone(), signature.namespace(), signature.hash_alg(), signature.signature().clone()).ok()?;
        if !Self::pack(&again).is_ok_and(|p| p == *self) {
            return None;
        }
        // The library compares neither the kinds of key, nor whether a security key was touched.
        let kind = signature.public_key().algorithm();
        if signature.algorithm() != kind {
            return None;
        }
        let is_touched = |bytes: &[u8]| bytes.len() > 5 && bytes[bytes.len() - 5] & 1 == 1;
        if matches!(kind, Algorithm::SkEd25519 | Algorithm::SkEcdsaSha2NistP256) && !is_touched(signature.signature_bytes()) {
            return None;
        }
        let key = PublicKey::from(signature.public_key().clone());
        key.verify(purpose.namespace(), &statement.0, &signature).ok()?;
        Some(key)
    }
}

/// An Ed25519 public key as OpenSSH knows it.
pub fn ed25519(key: [u8; 32]) -> PublicKey {
    KeyData::Ed25519(Ed25519PublicKey(key)).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Positions, Size, Start};
    use ssh_key::private::Ed25519Keypair;

    fn start(command: &str, terminal: bool, return_key: u8) -> Open {
        let terminal = terminal.then_some(Size { cols: 80, rows: 24, cursor_row: 0 });
        Open::Start(Start {
            return_key: [return_key; 32],
            terminal,
            command: Some(command.into()),
            asked_before: None,
            forward_agent: false,
            only_tunnels: false,
            language: vec![],
        })
    }

    #[test]
    fn a_proof_is_good_for_one_thing_only() {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        let host = HostKey([1; 32]);
        let open = start("ls", false, 5);
        let mut again = open.clone();
        if let Open::Start(start) = &mut again {
            start.asked_before = Some(1);
        }
        let good = Statement::new(&[2; 32], &[3; 32], &host, "me", &[4; 16], &open);
        let proof = Proof::sign(&key, Purpose::Login, &good).unwrap();
        assert_eq!(proof.verify(Purpose::Login, &good).as_ref(), Some(key.public_key()));
        assert!(proof.verify(Purpose::Return, &good).is_none(), "another purpose");
        for (what, other) in [
            ("challenge", Statement::new(&[9; 32], &[3; 32], &host, "me", &[4; 16], &open)),
            ("connection", Statement::new(&[2; 32], &[9; 32], &host, "me", &[4; 16], &open)),
            ("server", Statement::new(&[2; 32], &[3; 32], &HostKey([9; 32]), "me", &[4; 16], &open)),
            ("user", Statement::new(&[2; 32], &[3; 32], &host, "root", &[4; 16], &open)),
            ("session", Statement::new(&[2; 32], &[3; 32], &host, "me", &[9; 16], &open)),
            ("command", Statement::new(&[2; 32], &[3; 32], &host, "me", &[4; 16], &start("rm", false, 5))),
            ("kind of session", Statement::new(&[2; 32], &[3; 32], &host, "me", &[4; 16], &start("ls", true, 5))),
            ("return key", Statement::new(&[2; 32], &[3; 32], &host, "me", &[4; 16], &start("ls", false, 9))),
            ("first time of asking", Statement::new(&[2; 32], &[3; 32], &host, "me", &[4; 16], &again)),
            ("request", Statement::new(&[2; 32], &[3; 32], &host, "me", &[4; 16], &Open::Return { lines: 0, output: Positions::default() })),
        ] {
            assert!(proof.verify(Purpose::Login, &other).is_none(), "another {what}");
        }
        for i in 0..proof.0.len() {
            let mut bent = proof.clone();
            bent.0[i] ^= 1;
            assert!(bent.verify(Purpose::Login, &good).is_none(), "byte {i} changed");
        }
    }

    /// A security key signs a hash of its application, its flags and counter, and a hash of the
    /// message.
    #[test]
    fn a_security_key_must_be_touched() {
        use sha2::{Digest, Sha256};
        use signature::Signer;
        let secret = Ed25519Keypair::from_seed(&[7; 32]);
        let public = KeyData::SkEd25519(ssh_key::public::SkEd25519::new(secret.public, "ssh:"));
        let statement = Statement::new(&[2; 32], &[3; 32], &HostKey([1; 32]), "me", &[4; 16], &start("ls", false, 5));
        let message = Proof::for_agent(Purpose::Login, &statement).unwrap();
        let sign = |flags: u8, kind: Algorithm| {
            let trailer = [flags, 0, 0, 0, 9];
            let signed = [&Sha256::digest("ssh:")[..], &trailer, &Sha256::digest(&message)].concat();
            let signature: Signature = secret.try_sign(&signed).unwrap();
            let signature = Signature::new(kind, [signature.as_bytes(), &trailer].concat()).unwrap();
            Proof::from_agent(&public.clone().into(), Purpose::Login, signature).unwrap()
        };
        assert!(sign(1, Algorithm::SkEd25519).verify(Purpose::Login, &statement).is_some(), "touched");
        assert!(sign(0, Algorithm::SkEd25519).verify(Purpose::Login, &statement).is_none(), "not touched");
        let odd = Algorithm::new("x@example.com").unwrap();
        assert!(sign(0, odd).verify(Purpose::Login, &statement).is_none(), "not touched, and hiding that");
    }

    #[test]
    fn an_ssh_signature_is_not_a_proof() {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        let statement = Statement::new(&[2; 32], &[3; 32], &HostKey([1; 32]), "me", &[4; 16], &start("ls", false, 5));
        // What `ssh-keygen -Y sign` makes for files, git commits and so on.
        for namespace in ["file", "git", "yon-login-2"] {
            let other = Proof::pack(&key.sign(namespace, HASH, &statement.0).unwrap()).unwrap();
            assert!(other.verify(Purpose::Login, &statement).is_none(), "{namespace}");
        }
    }
}
