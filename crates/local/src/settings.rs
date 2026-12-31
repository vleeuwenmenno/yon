use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

/// Port of the system service. An ordinary user cannot take over a port this low.
const PORT: u16 = 444;

/// `/etc/yon/yond.toml`. An unknown setting is an error, so that a typo cannot weaken it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    listen: Vec<String>,
    /// If either of these is set, others cannot log in.
    pub allow_users: Vec<String>,
    /// See `allow_users`.
    pub allow_groups: Vec<String>,
    /// Whether root can log in.
    pub root_login: bool,
    /// Files with the keys that may log in: from the home directory, or absolute. `%u` stands for
    /// the user name.
    pub authorized_keys: Vec<PathBuf>,
    /// Whether tunnels may be made to ports that this machine can reach.
    pub port_forwarding: bool,
    /// Whether programs may use the SSH agent of users who offer it.
    pub agent_forwarding: bool,
    /// Sessions one user can have at a time.
    pub sessions_per_user: u16,
    /// Days after which a session ends if nobody returns.
    pub abandoned_days: u16,
}

/// Where tunnels may lead.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Ports {
    /// Nowhere.
    None,
    /// Anywhere.
    All,
    /// To these hosts, `*` for any, and ports, `None` for any. Names are not looked up.
    Only(Vec<(String, Option<u16>)>),
}

impl Ports {
    /// Whether a tunnel may lead there.
    pub fn allow(&self, host: &str, port: u16) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Only(list) => list.iter().any(|(h, p)| (h == "*" || h == host) && p.is_none_or(|p| p == port)),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            listen: Vec::new(),
            allow_users: Vec::new(),
            allow_groups: Vec::new(),
            root_login: false,
            authorized_keys: vec![".ssh/authorized_keys".into()],
            port_forwarding: true,
            agent_forwarding: true,
            sessions_per_user: 50,
            abandoned_days: 3,
        }
    }
}

impl Settings {
    /// Where the system service keeps them.
    pub fn file() -> std::path::PathBuf {
        #[cfg(unix)]
        return "/etc/yon/yond.toml".into();
        #[cfg(windows)]
        return crate::system_dir().join("yond.toml");
    }

    /// Reads and checks them.
    pub fn read(file: &Path) -> Result<Self> {
        let context = || format!("settings in {}", file.display());
        let text = std::fs::read_to_string(file).with_context(context)?;
        Self::parse(&text).with_context(context)
    }

    fn parse(text: &str) -> Result<Self> {
        let settings: Self = toml::from_str(text)?;
        settings.addresses()?;
        ensure!(settings.abandoned_days > 0, "abandoned_days must be at least 1");
        Ok(settings)
    }

    /// Where to listen.
    pub fn addresses(&self) -> Result<Vec<SocketAddr>> {
        self.listen.iter().map(|a| address(a, PORT)).collect()
    }
}

/// Reads `ADDRESS` or `ADDRESS:PORT`.
pub fn address(text: &str, port: u16) -> Result<SocketAddr> {
    text.parse().or_else(|_| {
        let ip = text.trim_matches(['[', ']']).parse::<IpAddr>().with_context(|| format!("{text:?} is not an IP address"))?;
        Ok(SocketAddr::new(ip, port))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typo_is_an_error() {
        let settings = Settings::parse("listen = [\"10.0.0.1\", \"[fd00::1]:4440\"]\nallow_users = [\"me\"]").unwrap();
        assert_eq!(settings.addresses().unwrap(), ["10.0.0.1:444".parse().unwrap(), "[fd00::1]:4440".parse().unwrap()]);
        assert!(!settings.root_login);
        for wrong in ["allow_user = [\"me\"]", "root_login = \"no\"", "listen = [\"example.org\"]", "abandoned_days = 0"] {
            assert!(Settings::parse(wrong).is_err(), "{wrong}");
        }
    }
}
