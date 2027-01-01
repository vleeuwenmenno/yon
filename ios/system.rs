//! App sandbox paths. No SSH agent or access to a desktop user's environment.
use std::fs::{DirBuilder, OpenOptions};
use std::io::{ErrorKind, Result};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}
pub fn config_dir() -> PathBuf {
    home().join("Library/Application Support/yon")
}
pub use config_dir as state_dir;
pub fn make_private_dir(dir: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}
pub fn private_file() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.mode(0o600);
    o
}
pub fn user() -> Option<String> {
    None
}
pub fn default_agent() -> Option<PathBuf> {
    None
}
pub type AsyncAgent = tokio::net::UnixStream;
pub fn open_agent(path: &Path, patience: std::time::Duration) -> Result<std::os::unix::net::UnixStream> {
    let agent = std::os::unix::net::UnixStream::connect(path)?;
    agent.set_read_timeout(Some(patience))?;
    Ok(agent)
}
pub async fn open_agent_async(path: &Path) -> Result<AsyncAgent> {
    AsyncAgent::connect(path).await
}

// The connection still detects stalls and sleep without a routing socket.
pub struct NetworkNews;
impl NetworkNews {
    pub fn listen() -> Result<Self> {
        Err(ErrorKind::Unsupported.into())
    }
    pub fn wait(&mut self) -> Result<()> {
        Err(ErrorKind::Unsupported.into())
    }
}
