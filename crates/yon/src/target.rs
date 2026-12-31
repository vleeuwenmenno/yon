//! Where to connect: what `ssh` would do with the same name, plus our own settings.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const DEFAULT_PORT: u16 = 444;

/// Options from the command line.
#[derive(Default)]
pub struct Options {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub key: Option<PathBuf>,
    pub forward_agent: bool,
}

/// Everything known about the server before connecting.
#[derive(Debug)]
pub struct Target {
    /// What the user typed.
    pub name: String,
    pub address: String,
    pub port: u16,
    pub user: String,
    /// Key files to try, in order. They need not exist.
    pub key_files: Vec<PathBuf>,
    /// Try only `key_files`, also in the agent.
    pub only_these: bool,
    pub agent: Option<PathBuf>,
    /// Lend the agent to the server.
    pub forward_agent: bool,
}

/// `~/.config/yon/config.toml`. A typo is an error, not a setting that silently does nothing.
#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
struct Config {
    port: Option<u16>,
    #[serde(default)]
    hosts: HashMap<String, Host>,
}
#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
struct Host {
    address: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    key: Option<String>,
    #[serde(default)]
    forward_agent: bool,
}

impl Target {
    pub fn find(options: Options) -> Result<Self> {
        let mut config = read_config()?;
        let ours = config.hosts.remove(&options.host).unwrap_or_default();
        let user = options.user.or(ours.user);
        let mut target = match ask_ssh(&options.host, user.as_deref())? {
            Some(answer) => Self::from_ssh(&options.host, &answer, ours.address.is_none())?,
            None => Self {
                address: options.host.clone(),
                user: std::env::var("USER").context("USER is not set")?,
                key_files: ["id_ed25519", "id_ecdsa"].map(|f| home().join(".ssh").join(f)).into(),
                only_these: false,
                agent: std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from),
                forward_agent: false,
                name: options.host.clone(),
                port: DEFAULT_PORT,
            },
        };
        target.port = options.port.or(ours.port).or(config.port).unwrap_or(DEFAULT_PORT);
        target.address = ours.address.unwrap_or(target.address);
        target.user = user.unwrap_or(target.user);
        target.forward_agent = options.forward_agent || ours.forward_agent;
        if let Some(key) = options.key.or(ours.key.map(|k| expand(&k))) {
            (target.key_files, target.only_these) = (vec![key], true);
        }
        Ok(target)
    }

    /// Reads the output of `ssh -G`.
    fn from_ssh(name: &str, answer: &str, needs_address: bool) -> Result<Self> {
        let all = |key: &'static str| answer.lines().filter_map(move |l| l.split_once(' ').filter(|(k, _)| *k == key).map(|(_, v)| v));
        let one = |key: &'static str| all(key).next();
        for key in ["proxyjump", "proxycommand"] {
            if let Some(proxy) = one(key).filter(|v| needs_address && *v != "none" && !is_netbird(v)) {
                bail!(
                    "SSH reaches {name} through another machine ({key} {proxy}), which yon cannot do; use ssh, or set its address in {}",
                    config_path().display()
                );
            }
        }
        let agent = match one("identityagent") {
            None | Some("SSH_AUTH_SOCK") => std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from),
            Some("none") => None,
            Some(path) => match path.strip_prefix('$') {
                Some(variable) => std::env::var_os(variable.trim_matches(['{', '}'])).map(PathBuf::from),
                None => Some(expand(path)),
            },
        };
        Ok(Self {
            name: name.into(),
            address: one("hostname").context("ssh -G gave no host name")?.into(),
            port: DEFAULT_PORT,
            user: one("user").context("ssh -G gave no user")?.into(),
            key_files: all("identityfile").map(expand).collect(),
            only_these: one("identitiesonly") == Some("yes"),
            agent: agent.filter(|p| !p.as_os_str().is_empty()),
            forward_agent: false,
        })
    }

    /// The name under which the server's key is remembered.
    pub fn known_as(&self) -> String {
        format!("[{}]:{}", self.address.to_lowercase(), self.port)
    }
}

/// The NetBird app adds this to SSH's settings, to log in without keys. It is no detour: machines
/// in NetBird reach each other directly.
fn is_netbird(proxy: &str) -> bool {
    let (program, _) = proxy.split_once(" ssh proxy ").unwrap_or_default();
    program.rsplit(['/', '\\']).next().is_some_and(|name| matches!(name.trim_matches('"'), "netbird" | "netbird.exe"))
}

/// `None` if there is no `ssh` on this machine.
fn ask_ssh(host: &str, user: Option<&str>) -> Result<Option<String>> {
    let mut command = Command::new("ssh");
    if let Some(user) = user {
        command.args(["-l", user]);
    }
    let output = match command.args(["-G", "--", host]).stdin(Stdio::null()).output() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        output => output.context("cannot run ssh -G")?,
    };
    if !output.status.success() {
        bail!("ssh does not accept this: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()))
}

fn read_config() -> Result<Config> {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).with_context(|| path.display().to_string()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}
pub fn config_dir() -> PathBuf {
    base_dir("XDG_CONFIG_HOME", ".config")
}
pub fn state_dir() -> PathBuf {
    base_dir("XDG_STATE_HOME", ".local/state")
}
fn base_dir(variable: &str, default: &str) -> PathBuf {
    let dir = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
    dir.unwrap_or_else(|| home().join(default)).join("yon")
}
fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}
fn expand(path: &str) -> PathBuf {
    path.strip_prefix("~/").map_or_else(|| Path::new(path).into(), |rest| home().join(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "host far\nuser me\nhostname far.example\nport 22\nidentitiesonly yes\nidentityfile /keys/a\nidentityfile /keys/b\nidentityagent none\nproxyjump none\n";

    #[test]
    fn uses_what_ssh_says() {
        let target = Target::from_ssh("far", ANSWER, true).unwrap();
        assert_eq!((target.address.as_str(), target.user.as_str(), target.port), ("far.example", "me", DEFAULT_PORT), "SSH's port is not ours");
        assert_eq!(target.key_files, ["/keys/a", "/keys/b"].map(PathBuf::from));
        assert!(target.only_these && target.agent.is_none());
        assert_eq!(target.known_as(), "[far.example]:444");
    }

    #[test]
    fn a_detour_is_refused_unless_the_address_is_set() {
        let answer = ANSWER.replace("proxyjump none", "proxyjump gate");
        assert!(Target::from_ssh("far", &answer, true).is_err_and(|e| e.to_string().contains("gate")));
        assert!(Target::from_ssh("far", &answer, false).is_ok());
        for (proxy, is_ok) in [
            ("/Applications/NetBird.app/Contents/MacOS/netbird ssh proxy %h %p", true),
            ("netbird ssh proxy %h %p", true),
            ("ssh -W %h:%p gate", false),
            ("/opt/not-netbird ssh proxy %h %p", false),
            ("nc -x gate %h %p # netbird", false),
        ] {
            let answer = format!("{ANSWER}proxycommand {proxy}\n");
            assert_eq!(Target::from_ssh("far", &answer, true).is_ok(), is_ok, "{proxy}");
        }
    }

    #[test]
    fn a_typo_in_the_settings_is_an_error() {
        let config: Config = toml::from_str("port = 4440\n[hosts.far]\naddress = \"10.0.0.1\"\n").unwrap();
        assert_eq!((config.port, config.hosts["far"].address.as_deref()), (Some(4440), Some("10.0.0.1")));
        assert!(toml::from_str::<Config>("prot = 4440").is_err());
        assert!(toml::from_str::<Config>("[hosts.far]\naddres = \"x\"").is_err());
    }
}
