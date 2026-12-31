//! Acting as another account of this machine without its password, which only the system itself
//! may do. Windows calls this "service for user". Unsafe code for that is only here.
#![allow(unsafe_code)]

use crate::system::Sid;
use anyhow::{Context, Result, bail, ensure};
use std::ffi::{OsStr, OsString, c_void};
use std::io::{Error, PipeReader, PipeWriter};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, LUID, LocalFree, SetHandleInformation};
use windows_sys::Win32::Security::Authentication::Identity::{
    KERB_LOGON_SUBMIT_TYPE, LSA_STRING, LSA_UNICODE_STRING, LsaDeregisterLogonProcess, LsaFreeReturnBuffer, LsaLogonUser, LsaLookupAuthenticationPackage,
    LsaNtStatusToWinError, LsaRegisterLogonProcess, MSV1_0_S4U_LOGON, SECURITY_LOGON_TYPE,
};
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SDDL_REVISION_1};
use windows_sys::Win32::Security::{
    ACL, CheckTokenMembership, CreateRestrictedToken, DuplicateTokenEx, GetLengthSid, GetSecurityDescriptorDacl, ImpersonateLoggedOnUser, LUA_TOKEN,
    LookupAccountNameW, PSECURITY_DESCRIPTOR, PSID, QUOTA_LIMITS, RevertToSelf, SID_AND_ATTRIBUTES, SID_NAME_USE, SecurityImpersonation, SetTokenInformation,
    SidTypeUser, TOKEN_ALL_ACCESS, TOKEN_DEFAULT_DACL, TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TOKEN_SOURCE, TokenDefaultDacl, TokenImpersonation,
    TokenIntegrityLevel, TokenOwner, TokenPrimary,
};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute,
};
use windows_sys::Win32::UI::Shell::{LoadUserProfileW, PROFILEINFOW, UnloadUserProfile};

/// `MsV1_0S4ULogon` and `Network` from ntsecapi.h.
const LOG_ON_FOR_USER: KERB_LOGON_SUBMIT_TYPE = 12;
const NETWORK: SECURITY_LOGON_TYPE = SECURITY_LOGON_TYPE::Network;
/// `PI_NOUI` from userenv.h: nobody is there to read a message.
const NO_MESSAGES: u32 = 1;
/// The group of administrators, and the level at which ordinary programs run.
const ADMINISTRATORS: &str = "S-1-5-32-544";
const MEDIUM_LEVEL: &str = "S-1-16-8192";
/// `SE_GROUP_INTEGRITY` from winnt.h.
const IS_LEVEL: u32 = 0x20;

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn done(result: i32) -> std::io::Result<()> {
    if result == 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

/// Finds a user, or with `is_user` false a group, of this machine.
pub fn look_up(name: &str, is_user: bool) -> Result<Option<Sid>> {
    if name.is_empty() || name.contains(['\\', '/', '@', '\0']) {
        return Ok(None); // accounts of a domain are not supported
    }
    let full = if is_user { format!("{}\\{name}", std::env::var("COMPUTERNAME").context("COMPUTERNAME is not set")?) } else { name.to_owned() };
    let full = wide(full);
    let (mut sid, mut domain) = ([0usize; 16], [0u16; 256]);
    let (mut sid_size, mut domain_size, mut kind): (u32, u32, SID_NAME_USE) = (size_of_val(&sid) as u32, domain.len() as u32, 0);
    // SAFETY: the name ends in zero, and the buffers are as large as we say.
    let found = unsafe {
        LookupAccountNameW(null(), full.as_ptr(), sid.as_mut_ptr().cast(), &raw mut sid_size, domain.as_mut_ptr(), &raw mut domain_size, &raw mut kind)
    } != 0;
    if !found || is_user && kind != SidTypeUser {
        return Ok(None);
    }
    // SAFETY: Windows has just written a valid SID there.
    Ok(unsafe { crate::system::sid_text(sid.as_mut_ptr().cast()) }.map(Sid))
}

/// Finds an account of any kind by its full name.
pub fn look_up_any(name: &str) -> Option<Sid> {
    let name = wide(name);
    let (mut sid, mut domain) = ([0usize; 16], [0u16; 256]);
    let (mut sid_size, mut domain_size, mut kind): (u32, u32, SID_NAME_USE) = (size_of_val(&sid) as u32, domain.len() as u32, 0);
    // SAFETY: the name ends in zero, and the buffers are as large as we say. If it is found, there
    // is a valid SID.
    unsafe {
        let found =
            LookupAccountNameW(null(), name.as_ptr(), sid.as_mut_ptr().cast(), &raw mut sid_size, domain.as_mut_ptr(), &raw mut domain_size, &raw mut kind);
        (found != 0).then(|| crate::system::sid_text(sid.as_mut_ptr().cast())).flatten().map(Sid)
    }
}

/// The user's folder, if they have ever signed in.
pub fn home(account: &Sid) -> Option<PathBuf> {
    let key = wide(format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{}", account.0));
    let name = wide("ProfileImagePath");
    let mut buffer = [0u16; 1024];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: the names end in zero, and the buffer is as large as we say. The text in it then
    // ends in zero too.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    let text = OsString::from_wide(&buffer[..buffer.iter().position(|unit| *unit == 0)?]);
    (status == 0 && !text.is_empty()).then(|| text.into())
}

/// The rights of an account.
#[derive(Debug)]
pub struct Rights(OwnedHandle);

/// Closes the connection to the part of Windows that knows the accounts.
struct Lsa(HANDLE);
impl Drop for Lsa {
    fn drop(&mut self) {
        // SAFETY: we opened it, and close it once.
        unsafe { LsaDeregisterLogonProcess(self.0) };
    }
}

fn lsa_text(text: &'static str) -> LSA_STRING {
    LSA_STRING { Length: text.len() as u16, MaximumLength: text.len() as u16, Buffer: text.as_ptr().cast_mut() }
}

fn check(what: &str, status: i32) -> Result<()> {
    // SAFETY: it only translates a number.
    let why = || Error::from_raw_os_error(unsafe { LsaNtStatusToWinError(status) } as i32);
    if status < 0 { bail!("{what}: {}", why()) } else { Ok(()) }
}

impl Rights {
    /// All rights of a user of this machine. Windows refuses accounts that are blocked or expired.
    pub fn of(name: &str) -> Result<Self> {
        let mut lsa: HANDLE = null_mut();
        let (our_name, package_name) = (lsa_text("yon"), lsa_text("MICROSOFT_AUTHENTICATION_PACKAGE_V1_0"));
        let (mut mode, mut package) = (0, 0);
        // SAFETY: the texts live for ever, and the results go to variables of ours.
        check("asking Windows about accounts", unsafe { LsaRegisterLogonProcess(&raw const our_name, &raw mut lsa, &raw mut mode) })?;
        let lsa = Lsa(lsa);
        // SAFETY: as above.
        check("the authentication package", unsafe { LsaLookupAuthenticationPackage(lsa.0, &raw const package_name, &raw mut package) })?;

        // The texts have to be in the same piece of memory as the structure.
        let (user, domain): (Vec<u16>, Vec<u16>) = (name.encode_utf16().collect(), ".".encode_utf16().collect());
        ensure!(user.len() < 256, "a name that is too long");
        let head = size_of::<MSV1_0_S4U_LOGON>();
        let size = head + 2 * (user.len() + domain.len());
        let mut space = vec![0usize; size.div_ceil(size_of::<usize>())];
        let start = space.as_mut_ptr().cast::<u8>();
        let mut source = TOKEN_SOURCE::default();
        for (to, from) in source.SourceName.iter_mut().zip(b"yon") {
            *to = *from as _;
        }
        let (mut profile, mut profile_size, mut session, mut token, mut quotas, mut why) =
            (null_mut::<c_void>(), 0, LUID::default(), null_mut::<c_void>() as HANDLE, QUOTA_LIMITS::default(), 0);
        // SAFETY: `space` is large enough for the structure and both texts after it, is aligned for
        // it, and stays in place during the call. The results go to variables of ours, except
        // `profile`, which we give back.
        let status = unsafe {
            let texts = start.add(head).cast::<u16>();
            let place = |at: usize, text: &[u16]| {
                let to = texts.add(at);
                to.copy_from_nonoverlapping(text.as_ptr(), text.len());
                let length = (2 * text.len()) as u16;
                LSA_UNICODE_STRING { Length: length, MaximumLength: length, Buffer: to }
            };
            start.cast::<MSV1_0_S4U_LOGON>().write(MSV1_0_S4U_LOGON {
                MessageType: LOG_ON_FOR_USER as _,
                Flags: 0,
                UserPrincipalName: place(0, &user),
                DomainName: place(user.len(), &domain),
            });
            let status = LsaLogonUser(
                lsa.0,
                &raw const our_name,
                NETWORK,
                package,
                start.cast(),
                size as u32,
                null(),
                &raw const source,
                &raw mut profile,
                &raw mut profile_size,
                &raw mut session,
                &raw mut token,
                &raw mut quotas,
                &raw mut why,
            );
            if !profile.is_null() {
                LsaFreeReturnBuffer(profile);
            }
            status
        };
        check("Windows does not let this account in", status)?;
        // SAFETY: the token is ours now, and closed once.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        Ok(Self(copy(&token, TokenPrimary)?))
    }

    /// The same without the rights of an administrator, as programs have them that a user starts.
    pub fn without_administrator(self, user: &Sid) -> Result<Self> {
        let mut token: HANDLE = null_mut();
        // SAFETY: there are no lists, and the result goes to a variable of ours.
        done(unsafe { CreateRestrictedToken(self.0.as_raw_handle(), LUA_TOKEN, 0, null(), 0, null(), 0, null(), &raw mut token) })
            .context("giving up the rights of an administrator")?;
        // SAFETY: the token is ours now, and closed once.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let level = PlainSid::new(MEDIUM_LEVEL)?;
        let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: level.0, Attributes: IS_LEVEL } };
        // SAFETY: the structure and the SID it points to are valid during the call.
        done(unsafe {
            let size = size_of_val(&label) as u32 + GetLengthSid(level.0);
            SetTokenInformation(token.as_raw_handle(), TokenIntegrityLevel, (&raw const label).cast(), size)
        })
        .context("giving up the level of an administrator")?;
        // What an administrator makes belongs to all of them, and these rights could not even reach
        // the programs they start. So from now on, it belongs to the user.
        let owner = PlainSid::new(&user.0)?;
        let text = wide(format!("D:(A;;GA;;;SY)(A;;GA;;;{})", user.0));
        let (mut descriptor, mut list, mut is_there, mut is_default): (PSECURITY_DESCRIPTOR, *mut ACL, i32, i32) = (null_mut(), null_mut(), 0, 0);
        // SAFETY: the text ends in zero, and the results go to variables of ours. The list is a part
        // of the descriptor, which is given back after its last use.
        unsafe {
            done(ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &raw mut descriptor, null_mut()))?;
            let set = |kind, value: *const c_void, size: usize| done(SetTokenInformation(token.as_raw_handle(), kind, value, size as u32));
            let to_owner = TOKEN_OWNER { Owner: owner.0 };
            let result = set(TokenOwner, (&raw const to_owner).cast(), size_of::<TOKEN_OWNER>())
                .and_then(|()| done(GetSecurityDescriptorDacl(descriptor, &raw mut is_there, &raw mut list, &raw mut is_default)))
                .and_then(|()| {
                    let default = TOKEN_DEFAULT_DACL { DefaultDacl: list };
                    set(TokenDefaultDacl, (&raw const default).cast(), size_of::<TOKEN_DEFAULT_DACL>())
                });
            LocalFree(descriptor);
            result.context("giving to the user what the user makes")?;
        }
        let rights = Self(token);
        ensure!(!rights.is_in(&Sid(ADMINISTRATORS.into()))?, "Windows did not take away the rights of an administrator");
        Ok(rights)
    }

    pub fn is_administrator(&self) -> Result<bool> {
        self.is_in(&Sid(ADMINISTRATORS.into()))
    }

    /// Whether these are the rights of a member of a group.
    pub fn is_in(&self, group: &Sid) -> Result<bool> {
        let (group, mut is_member) = (PlainSid::new(&group.0)?, 0);
        let token = copy(&self.0, TokenImpersonation)?;
        // SAFETY: the token and the SID are valid during the call.
        done(unsafe { CheckTokenMembership(token.as_raw_handle(), group.0, &raw mut is_member) }).context("looking at groups")?;
        Ok(is_member != 0)
    }

    /// Does something with these rights instead of our own.
    pub fn act<T>(&self, act: impl FnOnce() -> T) -> Result<T> {
        // SAFETY: the token is valid.
        done(unsafe { ImpersonateLoggedOnUser(self.0.as_raw_handle()) }).context("acting as another account")?;
        let result = act();
        // Whoever cannot get back its own rights must not go on.
        // SAFETY: it takes nothing.
        if unsafe { RevertToSelf() } == 0 {
            std::process::abort();
        }
        Ok(result)
    }

    /// What programs of this user find in their environment.
    pub fn environment(&self) -> Result<Vec<(String, String)>> {
        let mut block: *mut c_void = null_mut();
        // SAFETY: the token is valid, and the result goes to a variable of ours.
        done(unsafe { CreateEnvironmentBlock(&raw mut block, self.0.as_raw_handle(), 0) }).context("the environment of this account")?;
        let mut environment = Vec::new();
        // SAFETY: the block is a list of texts that each end in zero, and then an empty one. It is
        // given back once.
        unsafe {
            let mut at = block.cast::<u16>();
            while *at != 0 {
                let length = (0..).take_while(|n| *at.add(*n) != 0).count();
                let line = String::from_utf16_lossy(std::slice::from_raw_parts(at, length));
                // Some names begin with `=`: how Windows remembers the directory of each drive.
                if let Some((name, value)) = line.split_once('=').filter(|(name, _)| !name.is_empty()) {
                    environment.push((name.to_owned(), value.to_owned()));
                }
                at = at.add(length + 1);
            }
            DestroyEnvironmentBlock(block);
        }
        Ok(environment)
    }

    /// Makes the user's part of the registry available, until dropped.
    pub fn load_profile(&self, name: &str) -> Result<Profile> {
        let mut name = wide(name);
        let mut info = PROFILEINFOW { dwSize: size_of::<PROFILEINFOW>() as u32, dwFlags: NO_MESSAGES, lpUserName: name.as_mut_ptr(), ..Default::default() };
        // SAFETY: the token is valid, and the name ends in zero.
        done(unsafe { LoadUserProfileW(self.0.as_raw_handle(), &raw mut info) }).context("loading the profile of this account")?;
        Ok(Profile { token: copy(&self.0, TokenPrimary)?, profile: info.hProfile as _ })
    }

    /// Starts a program with these rights, and with these as its standard input and output. It gets
    /// nothing else from us.
    pub fn start(&self, program: &Path, environment: &[u16], home: &Path, input: PipeReader, output: PipeWriter) -> Result<OwnedHandle> {
        let mut command = wide(format!("\"{}\"", program.display()));
        let program = wide(program);
        let home = wide(if home.is_dir() { home } else { Path::new(r"C:\") });
        // Empty, not missing: then it gets a place of its own for windows instead of ours, which it
        // may not enter.
        let mut desktop = [0u16];
        let handles = [input.as_raw_handle(), output.as_raw_handle()];
        let mut length = 0;
        // SAFETY: this only asks for the length.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &raw mut length) };
        let mut space = vec![0usize; length.div_ceil(size_of::<usize>())];
        let list = space.as_mut_ptr().cast::<c_void>();
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: `space` is as long as asked for, and stays in place until the list is deleted, as
        // do the handles it names. All texts end in zero, and the environment in two.
        let started = unsafe {
            for handle in handles {
                done(SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT))?;
            }
            done(InitializeProcThreadAttributeList(list, 1, 0, &raw mut length))?;
            let mut startup = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.lpDesktop = desktop.as_mut_ptr();
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = handles[0];
            startup.StartupInfo.hStdOutput = handles[1];
            let result = done(UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(&handles),
                null_mut(),
                null(),
            ))
            .and_then(|()| {
                done(CreateProcessAsUserW(
                    self.0.as_raw_handle(),
                    program.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | DETACHED_PROCESS,
                    environment.as_ptr().cast(),
                    home.as_ptr(),
                    (&raw const startup).cast(),
                    &raw mut process,
                ))
            });
            DeleteProcThreadAttributeList(list);
            result
        };
        started.context("cannot start yon-session")?;
        // SAFETY: both are ours now, and closed once.
        let (process, _thread) = unsafe { (OwnedHandle::from_raw_handle(process.hProcess), OwnedHandle::from_raw_handle(process.hThread)) };
        Ok(process)
    }
}

/// A copy with all it takes to start programs, or to act.
fn copy(token: &OwnedHandle, kind: i32) -> Result<OwnedHandle> {
    let mut new: HANDLE = null_mut();
    // SAFETY: the token is valid, and the result goes to a variable of ours.
    done(unsafe { DuplicateTokenEx(token.as_raw_handle(), TOKEN_ALL_ACCESS, null(), SecurityImpersonation, kind, &raw mut new) }).context("copying rights")?;
    // SAFETY: the new token is ours, and closed once.
    Ok(unsafe { OwnedHandle::from_raw_handle(new) })
}

/// The user's part of the registry, unloaded when dropped.
#[derive(Debug)]
pub struct Profile {
    token: OwnedHandle,
    profile: HANDLE,
}
impl Drop for Profile {
    fn drop(&mut self) {
        // SAFETY: both come from loading it, and it is unloaded once.
        unsafe { UnloadUserProfile(self.token.as_raw_handle(), self.profile as _) };
    }
}

/// A SID as Windows wants it.
struct PlainSid(PSID);
impl PlainSid {
    fn new(text: &str) -> Result<Self> {
        let (text, mut sid) = (wide(text), null_mut());
        // SAFETY: the text ends in zero, and the result goes to a variable of ours.
        done(unsafe { ConvertStringSidToSidW(text.as_ptr(), &raw mut sid) }).context("not a SID")?;
        Ok(Self(sid))
    }
}
impl Drop for PlainSid {
    fn drop(&mut self) {
        // SAFETY: we got it from Windows, and give it back once.
        unsafe { LocalFree(self.0) };
    }
}
