//! What an fsrsh client and server say to each other. See docs/protocol.md.
//!
//! `quic` sets up connections that are post-quantum or not made at all, [`message`] defines
//! what is sent over them, and [`proof`] how a client proves its key.

pub mod message;
pub mod proof;
#[cfg(feature = "quic")]
pub mod quic;
