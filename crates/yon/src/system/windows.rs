//! Windows 10 and later.

use anyhow::{Context, Result};
use crossterm_winapi::{Console, ConsoleMode, Handle, InputRecord, KeyEventRecord};
use std::fs::OpenOptions;
use std::io::{Error, ErrorKind, IsTerminal, Write};
use std::net::{IpAddr, TcpStream, UdpSocket};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};
use tokio::net::TcpListener;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::signal::windows;

// Modes of the console's input, from consoleapi.h.
const PROCESSED_INPUT: u32 = 0x1;
const LINE_INPUT: u32 = 0x2;
const ECHO_INPUT: u32 = 0x4;
const MOUSE_INPUT: u32 = 0x10;
const VT_INPUT: u32 = 0x200;
// And of its output.
const PROCESSED_OUTPUT: u32 = 0x1;
const VT_OUTPUT: u32 = 0x4;
const NO_AUTO_RETURN: u32 = 0x8;
/// The Alt key. What was typed as a number while it was down comes when it goes up.
const VK_MENU: u16 = 0x12;
/// All named pipes.
const PIPES: &str = r"\\.\pipe\";
/// The agent of Windows, whose place 1Password and others take.
const AGENT: &str = r"\\.\pipe\openssh-ssh-agent";
/// Of a named pipe: all its places are taken at the moment.
const PIPE_BUSY: i32 = 231;
/// From winbase.h: the other end learns who we are, but cannot act in our name.
const SECURITY_IDENTIFICATION: u32 = 0x1_0000;
/// How often to look at what Windows does not tell us.
const LOOK: Duration = Duration::from_millis(200);
const LOOK_AT_NETWORK: Duration = Duration::from_secs(1);

fn console_input() -> std::io::Result<ConsoleMode> {
    Ok(ConsoleMode::from(Handle::current_in_handle()?))
}
fn console_output() -> std::io::Result<ConsoleMode> {
    Ok(ConsoleMode::from(Handle::current_out_handle()?))
}

/// Teaches older consoles colours.
pub fn prepare() {
    if (std::io::stdout().is_terminal() || std::io::stderr().is_terminal())
        && let Ok(output) = console_output()
        && let Ok(mode) = output.mode()
    {
        let _ = output.set_mode(mode | PROCESSED_OUTPUT | VT_OUTPUT);
    }
}

/// Every key goes to us, until dropped.
pub struct RawMode {
    input: u32,
    output: u32,
}

impl RawMode {
    pub fn start() -> Result<Self> {
        let (input, output) = (console_input()?, console_output()?);
        let old = Self { input: input.mode().context("cannot control the console")?, output: output.mode()? };
        input.set_mode(old.input & !(PROCESSED_INPUT | LINE_INPUT | ECHO_INPUT | MOUSE_INPUT) | VT_INPUT).context("this console is too old")?;
        output.set_mode(old.output | PROCESSED_OUTPUT | VT_OUTPUT | NO_AUTO_RETURN).context("this console is too old")?;
        Ok(old)
    }
}
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = console_input().and_then(|console| console.set_mode(self.input));
        let _ = console_output().and_then(|console| console.set_mode(self.output));
    }
}

/// Columns and rows of the terminal.
pub fn size() -> Option<(u16, u16)> {
    ratatui::crossterm::terminal::size().ok()
}

/// Reads the keyboard. Not through standard input: for that, Ctrl-Z would be the end.
#[derive(Default)]
pub struct Keyboard {
    /// Half a character.
    held: Vec<u16>,
}

impl Keyboard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Waits for keys. `None` once the terminal is gone.
    pub fn read(&mut self) -> Option<Vec<u8>> {
        let console = Console::from(Handle::current_in_handle().ok()?);
        loop {
            // Waits for one, and takes all there are.
            let first = console.read_single_input_event().ok()?;
            let more = console.read_console_input().unwrap_or_default();
            for record in std::iter::once(first).chain(more) {
                if let InputRecord::KeyEvent(key) = record {
                    self.press(&key);
                }
            }
            let text = self.take();
            if !text.is_empty() {
                return Some(text.into_bytes());
            }
        }
    }

    fn press(&mut self, key: &KeyEventRecord) {
        if key.u_char != 0 && (key.key_down || key.virtual_key_code == VK_MENU) {
            self.held.extend(std::iter::repeat_n(key.u_char, key.repeat_count.max(1).into()));
        } else if key.key_down && key.virtual_key_code == 0x32 && key.u_char == 0 && key.control_key_state.has_state(0x8 | 0x4) {
            self.held.push(0); // Ctrl-2 and Ctrl-Space
        }
    }

    /// All whole characters.
    fn take(&mut self) -> String {
        let is_half = self.held.last().is_some_and(|unit| (0xd800..0xdc00).contains(unit));
        let half = is_half.then(|| self.held.pop()).flatten();
        let text = String::from_utf16_lossy(&self.held);
        self.held.clear();
        self.held.extend(half);
        text
    }
}

/// A question on the user's console, even if our input and output go elsewhere. Dropping it
/// leaves the console as it was.
pub struct Prompt {
    _raw: RawMode,
    hidden: bool,
}

impl Prompt {
    pub fn start(question: &str, hidden: bool) -> Result<Self> {
        let raw = RawMode::start().context("no terminal")?;
        write_console(question)?;
        Ok(Self { _raw: raw, hidden })
    }

    /// Waits for a line. On a thread of its own, so that waiting can be given up.
    pub async fn answer(&mut self) -> Result<String> {
        let hidden = self.hidden;
        let read = tokio::task::spawn_blocking(move || {
            let (mut keyboard, mut answer) = (Keyboard::new(), String::new());
            loop {
                let keys = String::from_utf8_lossy(&keyboard.read().context("no answer")?).into_owned();
                for key in keys.chars() {
                    match key {
                        '\r' | '\n' => {
                            write_console("\r\n")?;
                            return Ok(answer);
                        }
                        '\x03' => anyhow::bail!("stopped"),
                        '\x08' | '\x7f' => {
                            if answer.pop().is_some() && !hidden {
                                write_console("\x08 \x08")?;
                            }
                        }
                        ' '.. => {
                            answer.push(key);
                            if !hidden {
                                write_console(key.encode_utf8(&mut [0; 4]))?;
                            }
                        }
                        _ => {}
                    }
                }
            }
        });
        read.await?
    }
}

/// Writes to the console, wherever our output goes.
fn write_console(text: &str) -> std::io::Result<()> {
    Console::from(Handle::current_out_handle()?).write_char_buffer(text.as_bytes())?;
    Ok(())
}

/// Writes what a command printed. A console takes only text, so what is no UTF-8 is replaced, and
/// a character of which half arrived waits in `held`.
pub fn write_out(out: &mut (impl Write + ?Sized), is_console: bool, held: &mut Vec<u8>, bytes: &[u8]) -> std::io::Result<()> {
    if !is_console {
        return out.write_all(bytes);
    }
    held.extend(bytes);
    let whole = match std::str::from_utf8(held) {
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => match held.utf8_chunks().last() {
            // The last piece may be the start of a character.
            Some(last) if std::str::from_utf8(last.invalid()).is_err_and(|e| e.error_len().is_none()) => held.len() - last.invalid().len(),
            _ => held.len(),
        },
        Ok(_) => held.len(),
    };
    let text = String::from_utf8_lossy(&held[..whole]).into_owned();
    held.drain(..whole);
    out.write_all(text.as_bytes())
}

/// Input that someone typed or a program wrote, as the server expects it: typed lines end in one
/// character there.
pub fn input(bytes: &[u8], is_typed: bool) -> Vec<u8> {
    bytes.iter().copied().filter(|b| !is_typed || *b != b'\r').collect()
}

/// Something that Windows, or a look now and then, tells us.
pub enum Signal {
    CtrlC(windows::CtrlC),
    /// The machine or the session of the user ends.
    Shutdown(windows::CtrlShutdown),
    /// The window was closed.
    Close(windows::CtrlClose),
    Size(Option<(u16, u16)>),
}

impl Signal {
    pub async fn recv(&mut self) -> Option<()> {
        match self {
            Self::CtrlC(signal) => signal.recv().await,
            Self::Shutdown(signal) => signal.recv().await,
            Self::Close(signal) => signal.recv().await,
            Self::Size(last) => loop {
                tokio::time::sleep(LOOK).await;
                let now = size();
                if now.is_some() && now != *last {
                    *last = now;
                    return Some(());
                }
            },
        }
    }
}

/// Ctrl-C.
pub fn interrupted() -> Result<Signal> {
    Ok(Signal::CtrlC(windows::ctrl_c()?))
}
pub fn terminated() -> Result<Signal> {
    Ok(Signal::Shutdown(windows::ctrl_shutdown()?))
}
/// The terminal is gone.
pub fn hung_up() -> Result<Signal> {
    Ok(Signal::Close(windows::ctrl_close()?))
}
/// The terminal has another size.
pub fn resized() -> Result<Signal> {
    Ok(Signal::Size(size()))
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}
pub fn user() -> Option<String> {
    std::env::var("USERNAME").ok()
}
/// Where settings go, and then what we remember. Windows lets only the user into these.
pub fn config_dir() -> PathBuf {
    base_dir("APPDATA", r"AppData\Roaming")
}
pub fn state_dir() -> PathBuf {
    base_dir("LOCALAPPDATA", r"AppData\Local")
}
fn base_dir(variable: &str, default: &str) -> PathBuf {
    let dir = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
    dir.unwrap_or_else(|| home().join(default)).join("yon")
}
pub fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}
pub fn private_file() -> OpenOptions {
    OpenOptions::new()
}

/// The SSH agent, for one question at a time.
pub type Agent = std::fs::File;
/// The same without waiting.
pub type AsyncAgent = NamedPipeClient;

/// Where the agent is, if the user did not say so.
pub fn default_agent() -> Option<PathBuf> {
    // Looking it up by name would take one of its places.
    let name = AGENT.trim_start_matches(PIPES);
    std::fs::read_dir(PIPES).ok()?.flatten().any(|pipe| pipe.file_name() == name).then(|| AGENT.into())
}
pub fn open_agent(path: &Path, patience: Duration) -> std::io::Result<Agent> {
    let end = std::time::Instant::now() + patience.min(Duration::from_secs(5));
    loop {
        match OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION).open(path) {
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) && std::time::Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
}
pub async fn open_agent_async(path: &Path) -> std::io::Result<AsyncAgent> {
    for _ in 0..100 {
        match ClientOptions::new().open(path) {
            Err(e) if e.raw_os_error() == Some(PIPE_BUSY) => tokio::time::sleep(Duration::from_millis(50)).await,
            result => return result,
        }
    }
    Err(ErrorKind::TimedOut.into())
}

/// Where running clients offer their numbers. Windows lets only the user in here.
pub fn offers_dir() -> Option<PathBuf> {
    Some(state_dir().join("running"))
}

/// Where other processes of this user can connect: a local port, and a file that only this user
/// can read, with the port and a secret to show there.
pub struct Listener {
    listener: TcpListener,
    secret: String,
}

impl Listener {
    pub fn bind(path: &Path) -> Option<Self> {
        make_private_dir(path.parent()?).ok()?;
        let mut secret = [0; 16];
        aws_lc_rs::rand::fill(&mut secret).ok()?;
        let secret = format!("{:032x}\n", u128::from_ne_bytes(secret));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
        listener.set_nonblocking(true).ok()?;
        std::fs::write(path, format!("{}\n{secret}", listener.local_addr().ok()?)).ok()?;
        Some(Self { listener: TcpListener::from_std(listener).ok()?, secret })
    }
    pub async fn accept(&self) -> std::io::Result<tokio::net::TcpStream> {
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            let mut shown = String::new();
            let limited = (&mut stream).take(self.secret.len() as u64);
            let mut read = tokio::io::BufReader::new(limited);
            if let Ok(Ok(_)) = tokio::time::timeout(LOOK, read.read_line(&mut shown)).await
                && aws_lc_rs::constant_time::verify_slices_are_equal(shown.as_bytes(), self.secret.as_bytes()).is_ok()
            {
                return Ok(stream);
            }
        }
    }
}

/// Connects to a [`Listener`].
pub fn connect(path: &Path, patience: Duration) -> std::io::Result<TcpStream> {
    let file = std::fs::read_to_string(path)?;
    let (address, secret) = file.split_once('\n').ok_or(ErrorKind::InvalidData)?;
    let address = address.parse().map_err(Error::other)?;
    let mut stream = TcpStream::connect_timeout(&address, patience)?;
    stream.set_read_timeout(Some(patience))?;
    stream.write_all(secret.as_bytes())?;
    Ok(stream)
}

/// Notices when this machine would reach the internet from another address.
pub struct NetworkNews([Option<IpAddr>; 2]);

impl NetworkNews {
    pub fn listen() -> std::io::Result<Self> {
        Ok(Self(Self::addresses()))
    }

    /// Nothing is sent: connecting a UDP socket only asks for the route.
    fn addresses() -> [Option<IpAddr>; 2] {
        [("0.0.0.0:0", "192.0.2.1:9"), ("[::]:0", "[2001:db8::1]:9")].map(|(from, to)| {
            let socket = UdpSocket::bind(from).ok()?;
            socket.connect(to).ok()?;
            Some(socket.local_addr().ok()?.ip())
        })
    }

    pub fn wait(&mut self) -> std::io::Result<()> {
        loop {
            std::thread::sleep(LOOK_AT_NETWORK);
            let now = Self::addresses();
            if std::mem::replace(&mut self.0, now) != now {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_come_whole() {
        let mut keyboard = Keyboard::default();
        let units: Vec<u16> = "a😀".encode_utf16().collect();
        keyboard.held.extend(&units[..2]);
        assert_eq!(keyboard.take(), "a");
        keyboard.held.push(units[2]);
        assert_eq!(keyboard.take(), "😀");
        assert!(keyboard.held.is_empty());
    }

    #[test]
    fn a_console_gets_only_text() {
        let write = |pieces: &[&[u8]]| {
            let (mut out, mut held) = (Vec::new(), Vec::new());
            pieces.iter().for_each(|piece| write_out(&mut out, true, &mut held, piece).unwrap());
            String::from_utf8(out).unwrap()
        };
        assert_eq!(write(&[b"a\xe2\x94", b"\x82b"]), "a│b");
        assert_eq!(write(&[b"\xffa\xe2", b"\x94\x82"]), "\u{fffd}a│");
        assert_eq!(write(&[b"a\xff", b"b"]), "a\u{fffd}b");
    }

    #[tokio::test]
    async fn only_who_knows_the_secret_gets_in() {
        let path = std::env::temp_dir().join(format!("yon-offer-{}", std::process::id())).join("1");
        let listener = Listener::bind(&path).unwrap();
        let address = std::fs::read_to_string(&path).unwrap().lines().next().unwrap().to_owned();
        let mut stranger = TcpStream::connect(address).unwrap();
        stranger.write_all(b"00000000000000000000000000000000\n").unwrap();
        let from = path.clone();
        let friend = std::thread::spawn(move || connect(&from, Duration::from_secs(5)).unwrap().local_addr().unwrap());
        let accepted = listener.accept().await.unwrap();
        assert_eq!(accepted.peer_addr().unwrap(), friend.join().unwrap());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
