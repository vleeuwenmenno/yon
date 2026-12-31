//! A program in a console of its own, on Windows. The only unsafe code of this crate for Windows
//! is here.

use crossterm_winapi::{ConsoleMode, Handle};
use std::cell::Cell;
use std::ffi::c_void;
use std::io::{Error, Read, Result, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, watch};
use windows_sys::Win32::System::Console::{
    AttachConsole, COORD, ClosePseudoConsole, CreatePseudoConsole, FreeConsole, GetConsoleProcessList, HPCON, ResizePseudoConsole, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

/// Of the console's input, from consoleapi.h.
const LINE_INPUT: u32 = 0x2;
const ECHO_INPUT: u32 = 0x4;
/// The program gets no console, not even a hidden window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Most keys given at once.
const PIECE: usize = 4096;
/// Asking a console how it stands takes a moment, so an answer holds this long.
const FRESH: Duration = Duration::from_millis(8);

/// The account a session runs in.
#[derive(Clone, Debug)]
pub struct Account {
    /// Its shell.
    pub shell: PathBuf,
    /// Where it starts.
    pub home: PathBuf,
    /// The whole environment, except what describes the terminal.
    pub environment: Vec<(String, String)>,
}

/// How a console stands: whether typed text is shown, whether the program reads key by key, and
/// whether the shell is alone in it.
type State = (bool, bool, bool);

pub(crate) struct Pty {
    keys: mpsc::Sender<Vec<u8>>,
    /// Output, and what did not fit last time.
    output: Mutex<(mpsc::Receiver<Vec<u8>>, Vec<u8>)>,
    leader: u32,
    state: Cell<Option<(Instant, State)>>,
    /// Last, because closing it waits until its output is read or no longer wanted.
    console: PseudoConsole,
}

/// Closing it ends every program in it.
struct PseudoConsole(HPCON);

impl Drop for PseudoConsole {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let console = self.0;
        // It waits until its last output is read, which happens on another thread.
        // SAFETY: we made it, and close it once.
        std::thread::spawn(move || unsafe { ClosePseudoConsole(console) }).join().ok();
    }
}

/// A program we started, and how it ended.
pub(crate) struct Child(watch::Receiver<Option<u32>>);

impl Child {
    pub async fn wait(&mut self) -> Result<ExitStatus> {
        let code = self.0.wait_for(Option::is_some).await.map_err(Error::other)?.unwrap_or(255);
        Ok(ExitStatus::from_raw(code))
    }
}

/// The arguments with which a shell runs one command, or starts for a person.
fn arguments(account: &Account, run: Option<&str>) -> Vec<String> {
    let name = account.shell.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
    let list = |list: &[&str]| list.iter().map(|text| (*text).to_owned()).collect();
    match (name.as_str(), run) {
        // Its output would otherwise be in the old character set of this machine.
        ("powershell" | "pwsh", Some(run)) => list(&["-NoLogo", "-Command", &format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8;{run}")]),
        ("powershell" | "pwsh", None) => list(&["-NoLogo"]),
        ("cmd", Some(run)) => list(&["/c", run]),
        (_, Some(run)) => list(&["-c", run]),
        (_, None) => Vec::new(),
    }
}

/// Starts the shell or a command without a console.
pub(crate) fn start_plain(account: &Account, run: Option<&str>) -> Result<tokio::process::Child> {
    let mut command = Command::new(&account.shell);
    command.args(arguments(account, run)).env_clear().envs(account.environment.iter().map(|(k, v)| (k, v)));
    command.current_dir(if account.home.is_dir() { account.home.as_path() } else { r"C:\".as_ref() });
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
    command.spawn()
}

/// Ends a program that was started without a console, and what it started: the user left. Windows
/// has no hangup.
pub(crate) fn hang_up(leader: Option<u32>) {
    if let Some(leader) = leader {
        let mut command = std::process::Command::new("taskkill");
        command.args(["/T", "/F", "/PID", &leader.to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let _ = std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW).status();
    }
}

/// Every console draws from its first row, so what is on the user's screen goes to the history.
pub(crate) fn before_start(rows: u16) -> String {
    format!("{}\x1b[H", "\r\n".repeat(usize::from(rows)))
}

impl Pty {
    /// Starts the account's shell, or a command in it.
    #[allow(unsafe_code)]
    pub fn start(account: &Account, run: Option<&str>, cols: u16, rows: u16) -> Result<(Self, Child)> {
        let (keys_out, mut keys_in) = std::io::pipe()?;
        let (mut screen_out, screen_in) = std::io::pipe()?;
        let mut console: HPCON = 0;
        // SAFETY: both handles are open during the call, and the console makes copies of them.
        let failed = unsafe { CreatePseudoConsole(size(cols, rows), keys_out.as_raw_handle(), screen_in.as_raw_handle(), 0, &raw mut console) };
        if failed < 0 {
            return Err(Error::from_raw_os_error(failed));
        }
        let console = PseudoConsole(console);
        // Programs inherit whether Ctrl-C is ignored, and whoever started us may have done so.
        // SAFETY: without a function of ours, this only says not to ignore it.
        unsafe { SetConsoleCtrlHandler(None, 0) };
        let command = quoted(&account.shell.to_string_lossy(), &arguments(account, run));
        let (process, leader) = spawn(account, &command, &console)?;
        drop((keys_out, screen_in));

        let (send, output) = mpsc::channel(4);
        std::thread::spawn(move || {
            let mut buffer = vec![0; 1 << 16];
            // Reads until the console is closed, also when nobody wants it any more.
            while let Ok(read @ 1..) = screen_out.read(&mut buffer) {
                let _ = send.blocking_send(buffer[..read].to_vec());
            }
        });
        let (keys, mut waiting) = mpsc::channel::<Vec<u8>>(1);
        std::thread::spawn(move || {
            while let Some(bytes) = waiting.blocking_recv() {
                if keys_in.write_all(&bytes).is_err() {
                    return;
                }
            }
        });
        let (ended, child) = watch::channel(None);
        std::thread::spawn(move || ended.send_replace(Some(wait_for(&process))));
        // Ctrl-C goes to all who look at a console, and we do so now and then. Programs that are
        // started before this do not inherit it.
        // SAFETY: without a function of ours, this only says to ignore Ctrl-C.
        unsafe { SetConsoleCtrlHandler(None, 1) };
        Ok((Self { console, keys, output: Mutex::new((output, Vec::new())), leader, state: Cell::new(None) }, Child(child)))
    }

    /// Output of the program. Nothing means that there will be no more.
    pub async fn read(&self, buffer: &mut [u8]) -> usize {
        let mut output = self.output.lock().await;
        if output.1.is_empty() {
            let Some(more) = output.0.recv().await else { return 0 };
            output.1 = more;
        }
        let count = output.1.len().min(buffer.len());
        buffer[..count].copy_from_slice(&output.1[..count]);
        output.1.drain(..count);
        count
    }

    /// Waits until the program may accept input, and offers it. Returns how much was taken.
    pub async fn write(&self, bytes: &[u8]) -> usize {
        let Ok(place) = self.keys.reserve().await else { return bytes.len() }; // nobody will ever read it
        let count = bytes.len().min(PIECE);
        place.send(bytes[..count].to_vec());
        count
    }

    /// Answers a question of the program. If it does not read, the answer is dropped.
    pub fn reply(&self, bytes: &[u8]) {
        let _ = self.keys.try_send(bytes.to_vec());
    }

    #[allow(unsafe_code)]
    pub fn resize(&self, cols: u16, rows: u16) {
        // SAFETY: the console is open as long as we are.
        unsafe { ResizePseudoConsole(self.console.0, size(cols, rows)) };
    }

    /// Whether typed text is shown, and whether the program reads key by key instead of by line.
    pub fn echo_and_keys(&self) -> (bool, bool) {
        let (echo, keys, _) = self.state();
        (echo, keys)
    }

    /// Whether a shell is in the foreground.
    pub fn shell_in_front(&self) -> bool {
        self.state().2
    }

    fn state(&self) -> State {
        if let Some((at, state)) = self.state.get()
            && at.elapsed() < FRESH
        {
            return state;
        }
        // If we cannot know, assume that what is typed is not shown: it could be a password.
        let state = look(self.leader).unwrap_or((false, false, false));
        self.state.set(Some((Instant::now(), state)));
        state
    }
}

/// Visits the console of a program to see how it stands.
#[allow(unsafe_code)]
fn look(leader: u32) -> Option<State> {
    // SAFETY: we have no console of our own that this could take away.
    if unsafe { AttachConsole(leader) } == 0 {
        return None;
    }
    let mode = Handle::current_in_handle().and_then(|input| ConsoleMode::from(input).mode());
    let mut all = [0; 8];
    // SAFETY: the list has room for as many as we say.
    let count = unsafe { GetConsoleProcessList(all.as_mut_ptr(), all.len() as u32) };
    // SAFETY: takes back what we did above.
    unsafe { FreeConsole() };
    let mode = mode.ok()?;
    let by_line = mode & LINE_INPUT != 0;
    // A program that reads key by key does its own echo.
    Some((!by_line || mode & ECHO_INPUT != 0, !by_line, count == 2))
}

fn size(cols: u16, rows: u16) -> COORD {
    COORD { X: cols.min(i16::MAX as u16) as i16, Y: rows.min(i16::MAX as u16) as i16 }
}

/// Starts a program in this console.
#[allow(unsafe_code)]
fn spawn(account: &Account, command: &str, console: &PseudoConsole) -> Result<(OwnedHandle, u32)> {
    let mut command: Vec<u16> = command.encode_utf16().chain([0]).collect();
    let home = if account.home.is_dir() { account.home.as_os_str() } else { r"C:\".as_ref() };
    let home: Vec<u16> = home.encode_wide().chain([0]).collect();
    let extra = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")].map(|(k, v)| (k.to_owned(), v.to_owned()));
    let environment = yon_local::environment_block(account.environment.iter().filter(|(name, _)| name != "TERM" && name != "COLORTERM").chain(&extra));

    let mut length = 0;
    // SAFETY: this only asks for the length.
    unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &raw mut length) };
    // In words, so that it is aligned for anything.
    let mut space = vec![0usize; length.div_ceil(size_of::<usize>())];
    let list = space.as_mut_ptr().cast::<c_void>();
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: `space` is as long as asked for, and stays in place until the list is deleted. The
    // console is open. Without `STARTF_USESTDHANDLES` the program would get our input and output
    // instead of the console. All strings end in zero, and the environment in two.
    let started = unsafe {
        if InitializeProcThreadAttributeList(list, 1, 0, &raw mut length) == 0 {
            return Err(Error::last_os_error());
        }
        let mut startup = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        let is_set = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            console.0 as *const c_void,
            size_of::<HPCON>(),
            null_mut(),
            null(),
        );
        let started = is_set != 0
            && CreateProcessW(
                null(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                environment.as_ptr().cast(),
                home.as_ptr(),
                (&raw const startup).cast(),
                &raw mut process,
            ) != 0;
        let result = if started { Ok(()) } else { Err(Error::last_os_error()) };
        DeleteProcThreadAttributeList(list);
        result
    };
    started?;
    // SAFETY: both are ours now, and closed once.
    let (process_handle, _thread) = unsafe { (OwnedHandle::from_raw_handle(process.hProcess), OwnedHandle::from_raw_handle(process.hThread)) };
    Ok((process_handle, process.dwProcessId))
}

/// Waits until a program ends, and tells how.
#[allow(unsafe_code)]
fn wait_for(process: &OwnedHandle) -> u32 {
    let mut code = 255;
    // SAFETY: the handle is open during both calls.
    unsafe {
        WaitForSingleObject(process.as_raw_handle(), INFINITE);
        GetExitCodeProcess(process.as_raw_handle(), &raw mut code);
    }
    code
}

/// One command line, from which programs take apart these arguments again.
fn quoted(program: &str, arguments: &[String]) -> String {
    let mut line = format!("\"{program}\"");
    for argument in arguments {
        line.push(' ');
        if !argument.is_empty() && !argument.contains([' ', '\t', '"', '\n']) {
            line.push_str(argument);
            continue;
        }
        // Backslashes count only before a quote.
        line.push('"');
        let mut slashes = 0;
        for c in argument.chars() {
            if c == '\\' {
                slashes += 1;
            } else {
                let count = if c == '"' { 2 * slashes + 1 } else { slashes };
                line.extend(std::iter::repeat_n('\\', count));
                line.push(c);
                slashes = 0;
            }
        }
        line.extend(std::iter::repeat_n('\\', 2 * slashes));
        line.push('"');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_the_command_line() {
        let line = |list: &[&str]| quoted(r"C:\a b\p.exe", &list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
        assert_eq!(line(&["-c", "x"]), r#""C:\a b\p.exe" -c x"#);
        assert_eq!(line(&["say \"hi\"", r"a\b c\", ""]), r#""C:\a b\p.exe" "say \"hi\"" "a\b c\\" """#);
        assert_eq!(line(&[r#"\""#]), r#""C:\a b\p.exe" "\\\"""#);
    }
}
