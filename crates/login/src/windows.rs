//! What this process needs from Windows, apart from acting as others (`rights.rs`) and being a
//! service (`service.rs`). The only other unsafe code of this crate for Windows is here.
#![allow(unsafe_code)]

use crate::rights::{self, Profile, Rights};
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::ffi::{OsStr, c_void};
use std::io::{Error, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, LocalFree, SYSTEMTIME};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, INFINITE, OpenProcessToken, WaitForSingleObject};
use windows_sys::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
use yon_local::way::Way;
use yon_local::{MAX_LOGIN, Settings, Setup, environment_block, helper, log, receive, send};

/// The program gets no console: the session visits that of the program it runs.
const DETACHED_PROCESS: u32 = 0x8;
/// It does not end together with what started us, if that allows it.
const BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
/// Time for a session to say where it is.
const STARTING: Duration = Duration::from_secs(30);
/// From winnt.h: writing contents or attributes, deleting, or changing who may do so.
const WRITE_RIGHTS: u32 = 0x2 | 0x4 | 0x10 | 0x40 | 0x100 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x4000_0000;
/// In a list of rights: this one is only for what will be made in a directory.
const INHERIT_ONLY: u8 = 0x8;
const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;
/// The system itself, the administrators, and the owner of the file, who is checked separately.
const TRUSTED: [&str; 3] = ["S-1-5-18", "S-1-5-32-544", "S-1-3-4"];

/// An account of this machine.
#[derive(Debug)]
pub struct Account {
    pub name: String,
    /// Its number in the words of Windows.
    pub uid: Sid,
    pub home: PathBuf,
    pub shell: PathBuf,
    /// What it may do. Without it, this is the account that runs us.
    pub rights: Option<Rights>,
    /// The user's part of the registry, once a session needs it.
    profile: RefCell<Option<Profile>>,
}

/// Names an account.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Sid(pub String);

impl Account {
    /// Finds an account that someone has signed in to before.
    pub fn find(name: &str) -> Result<Option<Self>> {
        let Some(uid) = rights::look_up(name, true)? else { return Ok(None) };
        let Some(home) = rights::home(&uid) else { return Ok(None) };
        match Rights::of(name) {
            Ok(rights) => Ok(Some(Self { name: name.into(), uid, home, shell: shell(), rights: Some(rights), profile: RefCell::default() })),
            Err(e) => {
                log(&format!("no way to {name:?}: {e:#}"));
                Ok(None)
            }
        }
    }

    /// From now on it has no more rights than the programs that its user starts.
    pub fn give_up_administrator(&mut self) -> Result<()> {
        self.rights = self.rights.take().map(|rights| rights.without_administrator(&self.uid)).transpose()?;
        Ok(())
    }

    pub fn is_administrator(&self) -> Result<bool> {
        self.rights.as_ref().map_or(Ok(false), Rights::is_administrator)
    }

    pub fn own() -> Result<Self> {
        Ok(Self {
            name: std::env::var("USERNAME").context("USERNAME is not set")?,
            uid: own_sid().context("cannot tell who runs this")?,
            home: std::env::home_dir().context("there is no home directory")?,
            shell: shell(),
            rights: None,
            profile: RefCell::default(),
        })
    }

    /// Names of accounts do not depend on capitals here.
    pub fn is_called(&self, name: &str) -> bool {
        self.name.to_lowercase() == name.to_lowercase()
    }

    /// Why the settings do not let this account in.
    pub fn refusal(&self, settings: &Settings) -> Result<Option<String>> {
        let Some(rights) = &self.rights else { return Ok(None) };
        // The first account of every machine, which Windows itself keeps closed.
        if self.uid.0.starts_with("S-1-5-21-") && self.uid.0.ends_with("-500") && !settings.root_login {
            return Ok(Some("the built-in administrator may not log in".into()));
        }
        if settings.allow_users.is_empty() && settings.allow_groups.is_empty() || settings.allow_users.iter().any(|name| self.is_called(name)) {
            return Ok(None);
        }
        for group in &settings.allow_groups {
            if let Some(group) = rights::look_up(group, false)?
                && rights.is_in(&group)?
            {
                return Ok(None);
            }
        }
        Ok(Some("the settings do not allow this account".into()))
    }

    pub fn with_its_rights<T>(&self, act: impl FnOnce() -> T) -> Result<T> {
        match &self.rights {
            Some(rights) => rights.act(act),
            None => Ok(act()),
        }
    }
}

/// The newest PowerShell that is installed. `YON_SHELL` names another one.
fn shell() -> PathBuf {
    if let Some(shell) = std::env::var_os("YON_SHELL") {
        return shell.into();
    }
    let paths = std::env::var_os("PATH").unwrap_or_default();
    let newer = std::env::split_paths(&paths).map(|dir| dir.join("pwsh.exe")).find(|file| file.is_file());
    let system = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from);
    newer.unwrap_or_else(|| system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
}

/// The network process at the other end of our standard input and output.
pub struct Socket {
    limit: Option<Deadline>,
}

impl Socket {
    /// Reading from a pipe cannot be limited, so this process ends if all of it takes longer.
    pub fn of_start(patience: Duration) -> Result<Self> {
        Ok(Self { limit: Some(deadline(patience)) })
    }
    pub fn no_more_reading(&mut self) {
        self.limit = None;
    }
}
impl Read for Socket {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        std::io::stdin().read(buffer)
    }
}
impl Write for Socket {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut out = std::io::stdout();
        let count = out.write(bytes)?;
        out.flush()?;
        Ok(count)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stdout().flush()
    }
}

/// Ends this process if it is not dropped in time.
pub struct Deadline(Arc<AtomicBool>);

pub fn deadline(time: Duration) -> Deadline {
    let is_over = Arc::new(AtomicBool::new(false));
    let watched = is_over.clone();
    std::thread::spawn(move || {
        std::thread::sleep(time);
        if !watched.load(Ordering::SeqCst) {
            std::process::exit(1);
        }
    });
    Deadline(is_over)
}
impl Drop for Deadline {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A session that runs, and the user's part of the registry for as long as it does.
pub struct Running {
    process: OwnedHandle,
    _profile: Option<Profile>,
}

impl Running {
    pub fn wait(&self) -> Result<()> {
        // SAFETY: the handle is open during the call.
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), INFINITE) };
        Ok(())
    }
}

/// Starts a session. It tells where it listens.
pub fn start_session(account: &Account, setup: &Setup) -> Result<(Running, Way)> {
    let program = helper("yon-session")?;
    let (input, mut to_session) = std::io::pipe()?;
    let (mut from_session, output) = std::io::pipe()?;
    let running = match &account.rights {
        Some(rights) => {
            let environment = environment_block(setup.environment.iter());
            Running { process: rights.start(&program, &environment, &account.home, input, output)?, _profile: account.profile.take() }
        }
        None => {
            let mut command = Command::new(program);
            command.stdin(input).stdout(output).stderr(Stdio::null());
            let child = command.creation_flags(DETACHED_PROCESS | BREAKAWAY_FROM_JOB).spawn();
            let child = child.or_else(|_| command.creation_flags(DETACHED_PROCESS).spawn()).context("cannot start yon-session")?;
            Running { process: child.into(), _profile: None }
        }
    };
    let mut secret = [0; 32];
    getrandom::fill(&mut secret)?;
    let starting = deadline(STARTING);
    send(&mut to_session, &(setup, secret))?;
    let port = receive(&mut from_session, MAX_LOGIN).context("yon-session does not start")?;
    drop(starting);
    Ok((running, Way { port, secret }))
}

/// Whether nobody but this account, the administrators and the system can change a file or
/// directory.
pub fn check_owner(path: &Path, account: &Sid) -> std::io::Result<()> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut owner, mut list, mut descriptor): (PSID, *mut ACL, *mut c_void) = (null_mut(), null_mut(), null_mut());
    // SAFETY: the name ends in zero, and the results go to variables of ours. `owner` and `list`
    // point into `descriptor`, which is freed after their last use.
    unsafe {
        let wanted = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let status =
            GetNamedSecurityInfoW(wide.as_ptr(), SE_FILE_OBJECT, wanted, &raw mut owner, null_mut(), &raw mut list, null_mut(), (&raw mut descriptor).cast());
        if status != 0 {
            return Err(Error::from_raw_os_error(status as i32));
        }
        let result = check_rights(owner, list, account);
        LocalFree(descriptor);
        result.map_err(|why| Error::other(format!("{why} {}", path.display())))
    }
}

/// # Safety
/// Both must be valid, or null.
unsafe fn check_rights(owner: PSID, list: *const ACL, account: &Sid) -> std::result::Result<(), String> {
    let is_trusted = |sid: &str| sid == account.0 || TRUSTED.contains(&sid);
    // SAFETY: the caller promises that the owner is valid.
    let owner = unsafe { sid_text(owner) }.ok_or("cannot tell who owns")?;
    if !is_trusted(&owner) {
        return Err(format!("{owner} owns"));
    }
    if list.is_null() {
        return Err("everyone can write to".into()); // no list means no limits
    }
    // SAFETY: the caller promises that the list is valid, and `GetAce` finds the entries in it.
    // Each begins with a header that tells its kind.
    unsafe {
        for n in 0..u32::from((*list).AceCount) {
            let mut entry: *mut c_void = null_mut();
            if GetAce(list, n, &raw mut entry) == 0 {
                return Err("cannot read the rights of".into());
            }
            let header = *entry.cast::<ACE_HEADER>();
            if header.AceFlags & INHERIT_ONLY != 0 || header.AceType == ACCESS_DENIED {
                continue;
            }
            if header.AceType != ACCESS_ALLOWED {
                return Err("there are unusual rights on".into());
            }
            let allowed = entry.cast::<ACCESS_ALLOWED_ACE>();
            let who = sid_text((&raw mut (*allowed).SidStart).cast()).ok_or("cannot read the rights of")?;
            if (*allowed).Mask & WRITE_RIGHTS != 0 && !is_trusted(&who) {
                return Err(format!("{who} can write to"));
            }
        }
    }
    Ok(())
}

/// # Safety
/// The SID must be valid, or null.
pub unsafe fn sid_text(sid: PSID) -> Option<String> {
    if sid.is_null() {
        return None;
    }
    let mut text: *mut u16 = null_mut();
    // SAFETY: the caller promises that the SID is valid. The text ends in zero, is ours, and freed
    // once.
    unsafe {
        if ConvertSidToStringSidW(sid, &raw mut text) == 0 {
            return None;
        }
        let length = (0..).take_while(|n| *text.add(*n) != 0).count();
        let result = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Some(result)
    }
}

fn own_sid() -> Option<Sid> {
    let mut token: HANDLE = null_mut();
    // In words, so that it is aligned for the structure at its start.
    let mut space = [0usize; 32];
    let mut length = 0;
    // SAFETY: `space` has as many bytes as we say. The SID in the result points into it.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) == 0 {
            return None;
        }
        let is_known = GetTokenInformation(token, TokenUser, space.as_mut_ptr().cast(), size_of_val(&space) as u32, &raw mut length) != 0;
        CloseHandle(token);
        let user = space.as_ptr().cast::<TOKEN_USER>();
        is_known.then(|| sid_text((*user).User.Sid)).flatten().map(Sid)
    }
}

/// Time since the machine started, including sleep.
pub fn uptime() -> Duration {
    // SAFETY: it only returns a number.
    Duration::from_millis(unsafe { GetTickCount64() })
}

fn moment(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> Option<SYSTEMTIME> {
    let number = |n: i32| u16::try_from(n).ok();
    Some(SYSTEMTIME {
        wYear: number(year)?,
        wMonth: number(month)?,
        wDayOfWeek: 0,
        wDay: number(day)?,
        wHour: number(hour)?,
        wMinute: number(minute)?,
        wSecond: number(second)?,
        wMilliseconds: 0,
    })
}

fn seconds(moment: &SYSTEMTIME) -> Option<i64> {
    let mut time = FILETIME::default();
    // SAFETY: both structures are ours.
    let is_real = unsafe { SystemTimeToFileTime(moment, &raw mut time) } != 0;
    // In units of 100 ns since 1601.
    let ticks = i64::from(time.dwHighDateTime) << 32 | i64::from(time.dwLowDateTime);
    is_real.then_some(ticks / 10_000_000 - 11_644_473_600)
}

/// Seconds since 1970 at this moment on the local clock, if there is such a moment.
pub fn local_time(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> Option<i64> {
    let (local, mut universal) = (moment(year, month, day, hour, minute, second)?, SYSTEMTIME::default());
    // SAFETY: both structures are ours. Without a time zone, it takes that of this machine.
    let is_real = unsafe { TzSpecificLocalTimeToSystemTime(null(), &raw const local, &raw mut universal) } != 0;
    is_real.then(|| seconds(&universal)).flatten()
}

/// The same in UTC.
pub fn universal_time(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> Option<i64> {
    seconds(&moment(year, month, day, hour, minute, second)?)
}

/// The environment that a session starts with.
pub fn environment(account: &Account) -> Result<Vec<(String, String)>> {
    if let Some(rights) = &account.rights {
        // Without this, Windows gives the environment of a user who does not exist yet.
        *account.profile.borrow_mut() = Some(rights.load_profile(&account.name)?);
        return rights.environment();
    }
    let own = |name: &OsStr| name.to_str().map(str::to_owned);
    Ok(std::env::vars_os().filter_map(|(name, value)| Some((own(&name)?, own(&value)?))).collect())
}

/// A process that claimed a session may have exited before publishing its address.
/// Access denied or a reused process ID is not evidence that the owner is gone.
pub fn starter_exited(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
    // SAFETY: the handle is either null or owned by us until CloseHandle below.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32);
        }
        let exited = WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
        CloseHandle(handle);
        exited
    }
}
