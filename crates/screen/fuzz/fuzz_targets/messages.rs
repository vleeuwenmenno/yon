//! Hostile messages and login proofs: refused, but never a crash, and never a way in.
#![no_main]

use fsrsh_local::{Answer, FromSession, Request, ToSession};
use fsrsh_wire::message::{Open, Positions, ToClient, ToServer, decode};
use fsrsh_wire::proof::{HostKey, Proof, Purpose, Statement};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = decode::<ToClient>(data);
    // Between the processes of a server.
    let _ = (decode::<Request>(data).is_ok(), decode::<Answer>(data).is_ok());
    let _ = (decode::<ToSession>(data).is_ok(), decode::<FromSession>(data).is_ok());
    let statement = Statement::new(&[1; 32], &[2; 32], &HostKey([3; 32]), "me", &[4; 16], &Open::Return { lines: 0, output: Positions::default() });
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
