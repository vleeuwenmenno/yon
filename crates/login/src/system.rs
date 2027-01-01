//! PAM, and what else needs C libraries. The only unsafe code of this crate is here.
#![allow(unsafe_code)]

use nix::unistd::{Gid, Uid, getresgid, getresuid, setresgid, setresuid, setsid};
use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::Result;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::ptr::{null, null_mut};
use std::time::Duration;
use yon_local::{Setup, helper, send};

use crate::account::Account;
use crate::sessions::Begun;

const SUCCESS: c_int = 0;
const BUFFER_ERROR: c_int = 5;
const NEW_PASSWORD_NEEDED: c_int = 12;
const CONVERSATION_ERROR: c_int = 19;
const TTY: c_int = 3;
const REMOTE_HOST: c_int = 4;
const ESTABLISH_CREDENTIALS: c_int = 2;
const DELETE_CREDENTIALS: c_int = 4;
const ERROR_MESSAGE: c_int = 3;
const TEXT_INFO: c_int = 4;

#[repr(C)]
struct Message {
    style: c_int,
    text: *const c_char,
}
#[repr(C)]
struct Response {
    text: *mut c_char,
    code: c_int,
}
#[repr(C)]
struct Conversation {
    answer: extern "C" fn(c_int, *mut *const Message, *mut *mut Response, *mut c_void) -> c_int,
    data: *mut c_void,
}

#[link(name = "pam")]
unsafe extern "C" {
    fn pam_start(service: *const c_char, user: *const c_char, conversation: *const Conversation, handle: *mut *mut c_void) -> c_int;
    fn pam_end(handle: *mut c_void, status: c_int) -> c_int;
    fn pam_set_item(handle: *mut c_void, item: c_int, value: *const c_void) -> c_int;
    fn pam_acct_mgmt(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_setcred(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_open_session(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_close_session(handle: *mut c_void, flags: c_int) -> c_int;
    fn pam_getenvlist(handle: *mut c_void) -> *mut *mut c_char;
    fn pam_strerror(handle: *mut c_void, status: c_int) -> *const c_char;
}

/// The system's rules for accounts and sessions. Dropping it closes the session.
pub struct Pam {
    handle: *mut c_void,
    status: c_int,
    is_open: bool,
    has_credentials: bool,
    /// PAM keeps a pointer to this, and through it to `said`.
    _conversation: Box<Conversation>,
    said: Box<RefCell<String>>,
}

impl Pam {
    /// Prepares for this user, coming from this address.
    pub fn start(user: &str, client: &str) -> std::result::Result<Self, String> {
        let said = Box::new(RefCell::new(String::new()));
        let conversation = Box::new(Conversation { answer: listen, data: (&raw const *said).cast_mut().cast() });
        let (user, client) = (text(user)?, text(client)?);
        let mut handle = null_mut();
        // SAFETY: the strings and `handle` are valid during the call. `conversation` and what it
        // points to are boxed, so they stay in place, and live until `drop` has ended PAM.
        let status = unsafe { pam_start(c"yon".as_ptr(), user.as_ptr(), &raw const *conversation, &raw mut handle) };
        if status != SUCCESS || handle.is_null() {
            return Err("PAM does not start".into());
        }
        let mut pam = Self { handle, status, is_open: false, has_credentials: false, _conversation: conversation, said };
        // Some modules want a terminal. This name is the one that they know from SSH.
        for (item, value) in [(TTY, c"ssh"), (REMOTE_HOST, client.as_c_str())] {
            // SAFETY: the handle is valid until `drop`; PAM copies the string.
            pam.status = unsafe { pam_set_item(pam.handle, item, value.as_ptr().cast()) };
            pam.check()?;
        }
        Ok(pam)
    }

    /// Whether the account may be used now.
    pub fn check_account(&mut self) -> std::result::Result<(), String> {
        // SAFETY: the handle is valid until `drop`.
        self.status = unsafe { pam_acct_mgmt(self.handle, 0) };
        if self.status == NEW_PASSWORD_NEEDED {
            return Err("the password of this account has expired; change it another way first".into());
        }
        self.check()
    }

    /// Opens a session. Returns the environment it should get.
    pub fn open(&mut self) -> std::result::Result<Vec<(String, String)>, String> {
        // SAFETY: the handle is valid until `drop`. Failing to set credentials is normal without a
        // password, and ignored, as OpenSSH does.
        self.status = unsafe {
            self.has_credentials = pam_setcred(self.handle, ESTABLISH_CREDENTIALS) == SUCCESS;
            pam_open_session(self.handle, 0)
        };
        self.check()?;
        self.is_open = true;
        // SAFETY: the handle is valid until `drop`.
        let list = unsafe { pam_getenvlist(self.handle) };
        let mut variables = Vec::new();
        if !list.is_null() {
            // SAFETY: PAM returns an array of C strings that ends with a null pointer. Both the
            // strings and the array come from malloc and are ours to free.
            unsafe {
                let mut next = list;
                while !(*next).is_null() {
                    variables.extend(CStr::from_ptr(*next).to_str().ok().and_then(|v| v.split_once('=')).map(|(n, v)| (n.to_owned(), v.to_owned())));
                    libc::free((*next).cast());
                    next = next.add(1);
                }
                libc::free(list.cast());
            }
        }
        Ok(variables)
    }

    /// What PAM wanted to tell the user so far.
    pub fn take_messages(&self) -> String {
        self.said.take()
    }

    fn check(&self) -> std::result::Result<(), String> {
        if self.status == SUCCESS {
            return Ok(());
        }
        // SAFETY: PAM returns a static string, or null.
        let why = unsafe {
            let why = pam_strerror(self.handle, self.status);
            if why.is_null() { "PAM refuses".into() } else { CStr::from_ptr(why).to_string_lossy() }
        };
        let said = self.take_messages();
        Err(if said.is_empty() { why.into_owned() } else { format!("{why}: {}", said.trim()) })
    }
}

impl Drop for Pam {
    fn drop(&mut self) {
        // SAFETY: the handle is valid, and not used after this. What it points to is dropped later.
        unsafe {
            if self.is_open {
                self.status = pam_close_session(self.handle, 0);
            }
            if (self.has_credentials || self.is_open) && pam_setcred(self.handle, DELETE_CREDENTIALS) != SUCCESS {
                yon_local::log("PAM could not delete login credentials");
            }
            pam_end(self.handle, self.status);
        }
    }
}

/// PAM calls this to talk to the user. We note what it says, and never answer a question: a key
/// has already shown who it is.
extern "C" fn listen(count: c_int, messages: *mut *const Message, responses: *mut *mut Response, data: *mut c_void) -> c_int {
    let Ok(size) = usize::try_from(count) else { return CONVERSATION_ERROR };
    if messages.is_null() || responses.is_null() || size == 0 {
        return CONVERSATION_ERROR;
    }
    // SAFETY: PAM passes `count` pointers to messages with C strings, and the `data` it got from
    // `Pam::start`, which lives as long as PAM runs. It frees the responses, so they must come
    // from malloc; zeroed, they are empty.
    unsafe {
        let said = &*data.cast::<RefCell<String>>();
        for i in 0..size {
            let message = *messages.add(i);
            if message.is_null() || !matches!((*message).style, ERROR_MESSAGE | TEXT_INFO) {
                return CONVERSATION_ERROR;
            }
            if !(*message).text.is_null() {
                let mut said = said.borrow_mut();
                said.push_str(&CStr::from_ptr((*message).text).to_string_lossy());
                said.push('\n');
            }
        }
        let empty = libc::calloc(size, size_of::<Response>());
        if empty.is_null() {
            return BUFFER_ERROR;
        }
        *responses = empty.cast();
    }
    SUCCESS
}

fn text(text: &str) -> std::result::Result<CString, String> {
    CString::new(text).map_err(|_| "a name contains a zero byte".into())
}

/// Makes the program run as this user, in a process session of its own, with no way back.
pub fn run_as(command: &mut Command, uid: Uid, gid: Gid) {
    let switch = move || -> Result<()> {
        setsid()?;
        setresgid(gid, gid, gid)?;
        setresuid(uid, uid, uid)?;
        let (users, groups) = (getresuid()?, getresgid()?);
        let is_done = [users.real, users.effective, users.saved] == [uid; 3] && [groups.real, groups.effective, groups.saved] == [gid; 3];
        if !is_done || !uid.is_root() && setresuid(Uid::from_raw(0), Uid::from_raw(0), Uid::from_raw(0)).is_ok() {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    };
    // SAFETY: between fork and exec only async-signal-safe calls are allowed. The closure makes
    // system calls and does not allocate, lock or panic.
    unsafe { command.pre_exec(switch) };
}

/// From now on, this process ends only by itself or by force. Programs it started before are not
/// affected.
pub fn ignore_requests_to_stop() {
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: ignoring a signal installs no code of ours.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
}

/// Time since the machine started, including sleep.
pub fn uptime() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the call only writes to the structure, which is ours. If it fails, that stays zero.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &raw mut time) };
    Duration::from_secs(time.tv_sec.try_into().unwrap_or(0))
}

/// Seconds since 1970 at this moment on the local clock, if there is such a moment.
pub fn local_time(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> Option<i64> {
    let mut parts = libc::tm {
        tm_sec: second,
        tm_min: minute,
        tm_hour: hour,
        tm_mday: day,
        tm_mon: month - 1,
        tm_year: year - 1900,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: -1,
        tm_gmtoff: 0,
        tm_zone: null(),
    };
    // SAFETY: `mktime` reads and corrects the structure, which is ours.
    let time = unsafe { libc::mktime(&raw mut parts) };
    (time != -1).then_some(time)
}

/// The same in UTC.
pub fn universal_time(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> Option<i64> {
    // SAFETY: a structure of numbers and a pointer may be all zeros. `timegm` reads and corrects
    // it, and it is ours.
    let time = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        (parts.tm_sec, parts.tm_min, parts.tm_hour) = (second, minute, hour);
        (parts.tm_mday, parts.tm_mon, parts.tm_year) = (day, month - 1, year - 1900);
        libc::timegm(&raw mut parts)
    };
    (time != -1).then_some(time)
}

/// Whether this machine has a language setting. A program that gets one it does not know falls
/// back to plain ASCII, and shows other characters as numbers.
pub fn has_language(name: &str) -> bool {
    let Ok(name) = CString::new(name) else { return false };
    // SAFETY: a name that ends in a zero byte, and no locale to start from. What comes back is
    // ours, and freed once.
    unsafe {
        let language = libc::newlocale(libc::LC_ALL_MASK, name.as_ptr(), null_mut());
        if !language.is_null() {
            libc::freelocale(language);
        }
        !language.is_null()
    }
}

/// The network process at the other end of our standard input.
pub struct Socket(UnixStream);

impl Socket {
    /// Reading ends with an error after this time.
    pub fn of_start(patience: Duration) -> anyhow::Result<Self> {
        let socket = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
        anyhow::Context::context(socket.set_read_timeout(Some(patience)), "started by hand? yond starts this program")?;
        Ok(Self(socket))
    }
    /// Its limit is for reading only, so there is nothing to do.
    pub fn no_more_reading(&mut self) {}
}
impl std::io::Read for Socket {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        self.0.read(buffer)
    }
}
impl std::io::Write for Socket {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> Result<()> {
        self.0.flush()
    }
}
impl AsFd for Socket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Ends this process if it is not dropped in time.
pub struct Deadline;

pub fn deadline(time: Duration) -> Deadline {
    nix::unistd::alarm::set(time.as_secs() as u32);
    Deadline
}
impl Drop for Deadline {
    fn drop(&mut self) {
        nix::unistd::alarm::cancel();
    }
}

/// Starts a session with the rights of the account, and introduces it to whoever asked for it.
pub fn start_session(
    account: &Account,
    is_other: bool,
    (listener, mut first): Begun,
    setup: &Setup,
    introduce: impl FnOnce(&UnixStream),
) -> anyhow::Result<Child> {
    let mut command = Command::new(helper("yon-session")?);
    command.env_clear().current_dir("/").stdin(OwnedFd::from(listener.try_clone()?)).stdout(Stdio::null());
    if is_other {
        command.stderr(Stdio::null()); // or users could write to the log in our name
    }
    run_as(&mut command, account.uid, account.gid);
    let child = anyhow::Context::context(command.spawn(), "cannot start yon-session")?;
    // systemd ends a session by asking all its processes to stop. Ours goes last, to clean up.
    ignore_requests_to_stop();
    // Without this, the session ends by itself.
    if send(&mut first, setup).is_ok() {
        introduce(&first);
    }
    // The session must notice when the network process is gone, and that process when the session
    // is: `listener` and `first` close here.
    Ok(child)
}
