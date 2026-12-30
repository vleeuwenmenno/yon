//! Proving that a client has a key, on this connection and no other.
//!
//! A proof is an OpenSSH `SSHSIG` signature with a namespace of our own, so it can never pass as
//! an SSH login, nor the reverse.

use crate::quic::HostKey;
use quinn::Connection;
use serde::{Deserialize, Serialize};
use ssh_encoding::{Decode, Encode};
use ssh_key::public::{Ed25519PublicKey, KeyData};
use ssh_key::{HashAlg, PrivateKey, PublicKey, Signature, SshSig};

const EXPORT_LABEL: &[u8] = b"fsrsh login 1";
/// Hash inside the signature.
const HASH: HashAlg = HashAlg::Sha512;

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
            Self::Login => "fsrsh-login-1",
            Self::Return => "fsrsh-return-1",
        }
    }
}

/// Exactly what is signed: it ties the proof to one challenge, connection, server and user.
#[derive(Clone)]
pub struct Statement(Vec<u8>);

impl Statement {
    /// Only after the handshake, or the connection has no secret to export yet.
    pub fn new(connection: &Connection, challenge: &[u8; 32], host: &HostKey, user: &str) -> Option<Self> {
        let mut unique = [0; 32];
        connection.export_keying_material(&mut unique, EXPORT_LABEL, b"").ok()?;
        Some(Self::from_parts(challenge, &unique, host, user))
    }

    /// The same, from a value the connection exported.
    pub fn from_parts(challenge: &[u8; 32], unique: &[u8; 32], host: &HostKey, user: &str) -> Self {
        // Everything but the last part has a fixed length, so two statements cannot look the same.
        Self([challenge, unique, &host.hash()[..], user.as_bytes()].concat())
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
    use ssh_key::private::Ed25519Keypair;

    #[test]
    fn a_proof_is_good_for_one_thing_only() {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        let host = HostKey([1; 32]);
        let good = Statement::from_parts(&[2; 32], &[3; 32], &host, "me");
        let proof = Proof::sign(&key, Purpose::Login, &good).unwrap();
        assert_eq!(proof.verify(Purpose::Login, &good).as_ref(), Some(key.public_key()));
        assert!(proof.verify(Purpose::Return, &good).is_none(), "another purpose");
        for (what, other) in [
            ("challenge", Statement::from_parts(&[9; 32], &[3; 32], &host, "me")),
            ("connection", Statement::from_parts(&[2; 32], &[9; 32], &host, "me")),
            ("server", Statement::from_parts(&[2; 32], &[3; 32], &HostKey([9; 32]), "me")),
            ("user", Statement::from_parts(&[2; 32], &[3; 32], &host, "root")),
        ] {
            assert!(proof.verify(Purpose::Login, &other).is_none(), "another {what}");
        }
        for i in 0..proof.0.len() {
            let mut bent = proof.clone();
            bent.0[i] ^= 1;
            assert!(bent.verify(Purpose::Login, &good).is_none(), "byte {i} changed");
        }
    }

    #[test]
    fn an_ssh_signature_is_not_a_proof() {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        let statement = Statement::from_parts(&[2; 32], &[3; 32], &HostKey([1; 32]), "me");
        // What `ssh-keygen -Y sign` makes for files, git commits and so on.
        for namespace in ["file", "git", "fsrsh-login-2"] {
            let other = Proof::pack(&key.sign(namespace, HASH, &statement.0).unwrap()).unwrap();
            assert!(other.verify(Purpose::Login, &statement).is_none(), "{namespace}");
        }
    }
}
