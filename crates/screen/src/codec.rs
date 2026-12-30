//! Messages as bytes. Each is compressed on its own: sharing history between messages would let
//! an attacker who controls part of the text guess the rest (see docs/research.md).

use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use serde::{Serialize, de::DeserializeOwned};
use std::io::{Read, Write};

/// Most a message may grow to when decompressed.
const MAX_SIZE: u64 = 4 << 20;
const PLAIN: u8 = 0;
const DEFLATE: u8 = 1;

/// The other side sent something that makes no sense.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeError(pub(crate) &'static str);
impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid screen data: {}", self.0)
    }
}
impl std::error::Error for DecodeError {}

pub(crate) fn encode<T: Serialize>(message: &T) -> Vec<u8> {
    let plain = postcard::to_extend(message, vec![PLAIN]).expect("memory is the only thing that can run out");
    let mut packed = DeflateEncoder::new(vec![DEFLATE], Compression::best());
    packed.write_all(&plain[1..]).expect("writing to memory");
    let packed = packed.finish().expect("writing to memory");
    if packed.len() < plain.len() { packed } else { plain }
}

pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, DecodeError> {
    let parse = |b: &[u8]| match postcard::take_from_bytes(b) {
        Ok((message, [])) => Ok(message),
        Ok(_) => Err(DecodeError("bytes left over")),
        Err(_) => Err(DecodeError("cannot be parsed")),
    };
    match bytes.split_first() {
        Some((&PLAIN, body)) if body.len() as u64 <= MAX_SIZE => parse(body),
        Some((&DEFLATE, body)) => {
            let mut plain = Vec::new();
            DeflateDecoder::new(body).take(MAX_SIZE + 1).read_to_end(&mut plain).map_err(|_| DecodeError("cannot be decompressed"))?;
            if plain.len() as u64 > MAX_SIZE { Err(DecodeError("too large")) } else { parse(&plain) }
        }
        _ => Err(DecodeError("unknown kind")),
    }
}
