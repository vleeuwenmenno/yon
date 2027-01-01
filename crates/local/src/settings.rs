use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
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

    /// Checks that the server listens somewhere, and if `wanted` has any addresses, on exactly
    /// those. An installer does not change settings that are there, and must not hide that.
    pub fn check_listen(&self, wanted: &[SocketAddr]) -> Result<()> {
        let set = |list: &[SocketAddr]| list.iter().copied().collect::<BTreeSet<_>>();
        let shown = |list: &BTreeSet<SocketAddr>| list.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
        let (ours, wanted) = (set(&self.addresses()?), set(wanted));
        if !wanted.is_empty() && wanted != ours {
            let ours = if ours.is_empty() { "nowhere".into() } else { shown(&ours) };
            bail!("they say to listen on {ours}, and --listen says {}; change \"listen\" there, and leave out --listen", shown(&wanted));
        }
        ensure!(!ours.is_empty(), "they do not say where to listen; set \"listen\" there");
        Ok(())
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

    #[test]
    fn another_address_to_listen_on_is_an_error() {
        let check = |listen: &str, wanted: &[&str]| {
            let wanted: Vec<_> = wanted.iter().map(|a| address(a, PORT).unwrap()).collect();
            Settings::parse(listen).unwrap().check_listen(&wanted).map_err(|e| e.to_string())
        };
        let two = "listen = [\"10.0.0.1\", \"[fd00::1]:4440\"]";
        for same in [&[][..], &["10.0.0.1:444", "[fd00::1]:4440"], &["[fd00::1]:4440", "10.0.0.1", "10.0.0.1"]] {
            assert_eq!(check(two, same), Ok(()), "{same:?}");
        }
        for other in [&["10.0.0.1"][..], &["10.0.0.1", "fd00::1"], &["10.0.0.1", "[fd00::1]:4440", "10.0.0.2"], &["0.0.0.0"]] {
            assert!(check(two, other).is_err(), "{other:?}");
        }
        let why = check("listen = [\"0.0.0.0\"]", &["10.0.0.1"]).unwrap_err();
        assert!(why.contains("0.0.0.0:444") && why.contains("10.0.0.1:444"), "{why}");
        assert!(check("", &[]).is_err() && check("", &["10.0.0.1"]).is_err());
    }
}
