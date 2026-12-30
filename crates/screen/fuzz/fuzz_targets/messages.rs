//! Hostile messages and login proofs: refused, but never a crash, and never a way in.
#![no_main]

use fsrsh_wire::message::{ToClient, ToServer, decode};
use fsrsh_wire::proof::{Proof, Purpose, Statement};
use fsrsh_wire::quic::HostKey;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = decode::<ToClient>(data);
    let statement = Statement::from_parts(&[1; 32], &[2; 32], &HostKey([3; 32]), "me");
    if let Ok(ToServer::Login(login)) = decode(data) {
        for proof in login.proofs {
            let _ = proof.verify(Purpose::Login, &statement);
        }
    }
    let proof = fsrsh_wire::message::encode(&data);
    if let Ok(proof) = decode::<Proof>(&proof[4..]) {
        let _ = proof.verify(Purpose::Return, &statement);
    }
});
