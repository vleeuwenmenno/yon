//! The accounts of this machine.

use anyhow::{Context, Result};
use nix::unistd::{Gid, Group, Uid, User, geteuid, getgrouplist, getgroups, initgroups, setegid, seteuid, setgroups};
use std::ffi::CString;
use std::path::PathBuf;
use yon_local::Settings;

/// An account, as the system describes it.
#[derive(Debug)]
pub struct Account {
    pub name: String,
    pub uid: Uid,
    pub gid: Gid,
    pub home: PathBuf,
    pub shell: PathBuf,
}

impl From<User> for Account {
    fn from(user: User) -> Self {
        let shell = if user.shell.as_os_str().is_empty() { "/bin/sh".into() } else { user.shell };
        Self { name: user.name, uid: user.uid, gid: user.gid, home: user.dir, shell }
    }
}

impl Account {
    pub fn find(name: &str) -> Result<Option<Self>> {
        Ok(User::from_name(name).context("looking up an account")?.map(Self::from))
    }

    /// The account that runs this process, with the home directory it was given.
    pub fn own() -> Result<Self> {
        let mut own = Self::from(User::from_uid(geteuid())?.context("this account has no name")?);
        own.home = std::env::var_os("HOME").context("HOME is not set")?.into();
        Ok(own)
    }

    pub fn is_called(&self, name: &str) -> bool {
        self.name == name
    }

    /// Why the settings do not let this account in.
    pub fn refusal(&self, settings: &Settings) -> Result<Option<String>> {
        if self.uid.is_root() && !settings.root_login {
            return Ok(Some("root may not log in".into()));
        }
        if settings.allow_users.is_empty() && settings.allow_groups.is_empty() || settings.allow_users.contains(&self.name) {
            return Ok(None);
        }
        let groups = getgrouplist(&CString::new(self.name.as_str())?, self.gid).context("looking up groups")?;
        for allowed in &settings.allow_groups {
            if Group::from_name(allowed).context("looking up a group")?.is_some_and(|g| groups.contains(&g.gid)) {
                return Ok(None);
            }
        }
        Ok(Some("the settings do not allow this account".into()))
    }

    /// Gives this process the account's groups, for what it starts later.
    pub fn take_groups(&self) -> Result<()> {
        initgroups(&CString::new(self.name.as_str())?, self.gid).context("setting groups")
    }

    /// Does something with the rights of the account. Root could otherwise be led to read a file
    /// that the account itself cannot, through a link.
    pub fn with_its_rights<T>(&self, act: impl FnOnce() -> T) -> Result<T> {
        if geteuid() == self.uid {
            return Ok(act());
        }
        let groups = getgroups()?;
        self.take_groups()?;
        setegid(self.gid)?;
        seteuid(self.uid)?;
        let result = act();
        // Whoever cannot get back its own rights must not go on.
        let back = seteuid(Uid::from_raw(0)).and_then(|()| setegid(Gid::from_raw(0))).and_then(|()| setgroups(&groups));
        if back.is_err() {
            std::process::abort();
        }
        Ok(result)
    }
}
