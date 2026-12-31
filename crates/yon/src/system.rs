//! What differs between systems: the terminal, signals, private files, and how to reach the SSH
//! agent and other yon processes. Both versions offer the same.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
