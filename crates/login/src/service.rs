//! The login service of Windows. It starts a process for each connection of the network process,
//! as systemd does on Linux, and makes the pipe on which that connects.
#![allow(unsafe_code)]

use crate::rights;
use crate::system::{Sid, check_owner};
use anyhow::{Context, Result, bail, ensure};
use std::ffi::{OsString, c_void};
use std::io::{Error, Write};
use std::net::SocketAddr;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use windows_service::service::{
    ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
    ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES};
use yon_local::{LOGIN_SOCKET, Settings, log, log_to, system_dir};

const NETWORK: &str = "yond";
const LOGIN: &str = "yond-login";
/// The account that Windows makes for the network service. It has no rights of its own.
const NETWORK_ACCOUNT: &str = r"NT SERVICE\yond";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Time for a service to stop.
const STOPPING: Duration = Duration::from_secs(20);
const PROGRAMS: [&str; 4] = ["yon.exe", "yond.exe", "yond-login.exe", "yon-session.exe"];

/// Keys that give the rights of an administrator. Those in a user's own file do not: any program
/// of that user could add one there, and so make itself administrator.
pub fn administrator_keys() -> PathBuf {
    system_dir().join("administrators_authorized_keys")
}

windows_service::define_windows_service!(service_main, serve);

/// Hands this process to Windows, which then calls `serve`.
pub fn run() -> Result<()> {
    windows_service::service_dispatcher::start(LOGIN, service_main).context("Windows starts this; see yond --help")
}

fn serve(_: Vec<OsString>) {
    let status = |state, accepted| ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accepted,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    };
    let _ = log_to(&system_dir().join(r"log\login.log"));
    let (stop, stopped) = std::sync::mpsc::channel();
    let control = service_control_handler::register(LOGIN, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    });
    let Ok(control) = control else { return };
    let _ = control.set_service_status(status(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN));
    std::thread::spawn(|| {
        if let Err(e) = accept() {
            log(&format!("yond-login: {e:#}"));
            std::process::exit(1); // Windows starts it again
        }
    });
    let _ = stopped.recv();
    // Processes that serve a session go on.
    let _ = control.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty()));
}

/// Who may talk to us: the system, and the network service, which may not make such a pipe itself.
fn who_may() -> Result<Vec<u16>> {
    let network = rights::look_up_any(NETWORK_ACCOUNT).context("the network service is not installed")?;
    Ok(format!("D:P(A;;GA;;;SY)(A;;0x12019b;;;{})\0", network.0).encode_utf16().collect())
}

fn accept() -> Result<()> {
    let text = who_may()?;
    let mut descriptor: *mut c_void = null_mut();
    // SAFETY: the text ends in zero, and the result goes to a variable of ours. It is given back at
    // the end.
    let made = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, (&raw mut descriptor).cast(), null_mut()) };
    ensure!(made != 0, "the rights of the pipe: {}", Error::last_os_error());
    let result = accept_with(descriptor);
    // SAFETY: as above.
    unsafe { LocalFree(descriptor) };
    result
}

fn accept_with(descriptor: *mut c_void) -> Result<()> {
    let name: Vec<u16> = LOGIN_SOCKET.encode_utf16().chain([0]).collect();
    let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
    let program = std::env::current_exe()?;
    loop {
        // Login processes of running sessions may still have some of these. The name is one that only
        // administrators and the system can use, so whoever made them is trusted.
        // SAFETY: the name ends in zero, and the attributes are valid during the call.
        let pipe = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                1 << 16,
                1 << 16,
                0,
                &raw const attributes,
            )
        };
        ensure!(pipe != INVALID_HANDLE_VALUE, "cannot make {LOGIN_SOCKET}: {}", Error::last_os_error());
        // SAFETY: the pipe is ours, and closed once.
        let pipe = unsafe { OwnedHandle::from_raw_handle(pipe) };
        // SAFETY: the pipe is open. It waits until someone connects.
        let is_there = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) } != 0 || {
            Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32)
        };
        if !is_there {
            continue;
        }
        let start = || -> Result<()> {
            let mut command = Command::new(&program);
            command.stdin(Stdio::from(pipe.try_clone()?)).stdout(Stdio::from(pipe)).creation_flags(CREATE_NO_WINDOW);
            command.stderr(yon_local::log_file()?).spawn()?;
            Ok(())
        };
        if let Err(e) = start() {
            log(&format!("cannot start a login process: {e:#}"));
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn tool(program: &str, arguments: &[&str]) -> Result<()> {
    let output = Command::new(program).args(arguments).creation_flags(CREATE_NO_WINDOW).output().with_context(|| format!("cannot run {program}"))?;
    let said = [output.stdout, output.stderr].concat();
    ensure!(output.status.success(), "{program} {}: {}", arguments.join(" "), String::from_utf8_lossy(&said).trim());
    Ok(())
}

/// Gives something and all in it to the administrators as a group. It may belong to the one who
/// runs this, and an owner can always change who may write to it. So any program of that user could,
/// without being asked to act as administrator.
fn own(path: &Path) -> Result<()> {
    tool("icacls.exe", &[&path.display().to_string(), "/setowner", "*S-1-5-32-544", "/T", "/C", "/Q"])
}

/// Lets a key in with all rights of an administrator.
pub fn allow_administrator(key: &str) -> Result<()> {
    let key: ssh_key::PublicKey = key.parse().context("that is not a public key in the form of OpenSSH")?;
    let file = administrator_keys();
    ensure!(system_dir().join("yond.toml").exists(), "install the service first");
    let mut text = match std::fs::read_to_string(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        text => text.context("run this in a window that was started as administrator")?,
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text += &format!("{}\n", key.to_openssh()?);
    std::fs::write(&file, text).context("run this in a window that was started as administrator")?;
    own(&file)
}

/// Installs both services, or updates them. Settings and keys that are there stay, so `listen` must
/// then be empty or the same.
pub fn install(listen: &[SocketAddr]) -> Result<()> {
    let from = std::env::current_exe()?.parent().context("where is this program?")?.to_owned();
    let programs = PathBuf::from(std::env::var_os("ProgramFiles").context("ProgramFiles is not set")?).join("yon");
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)
        .context("run this in a window that was started as administrator")?;
    let dir = system_dir();
    let settings = Settings::file();
    // Every user can make directories in there, so one that is there before us may be a trap.
    let is_update = manager.open_service(NETWORK, ServiceAccess::QUERY_STATUS).is_ok();
    if dir.exists() && !is_update {
        check_owner(&dir, &Sid("S-1-5-18".into())).context("not trusting what is there; remove it, and install again")?;
    }
    // All that can be wrong with them has to show before anything stops.
    if settings.exists() {
        Settings::read(&settings)?.check_listen(listen).with_context(|| format!("settings in {}", settings.display()))?;
    } else {
        ensure!(!listen.is_empty(), "say where to listen with --listen");
    }
    stop_all(&manager)?;

    // Where no user can change them, because the system runs them.
    std::fs::create_dir_all(&programs)?;
    if from != programs {
        for name in PROGRAMS {
            let place = programs.join(name);
            // One that still serves a session cannot be replaced, but renamed.
            let _ = std::fs::remove_file(place.with_extension("old"));
            if place.exists() && std::fs::remove_file(&place).is_err() {
                std::fs::rename(&place, place.with_extension("old")).with_context(|| format!("cannot replace {}", place.display()))?;
            }
            std::fs::copy(from.join(name), &place).with_context(|| format!("cannot copy {name}"))?;
        }
    }
    own(&programs)?;
    let service = |name: &str, shown: &str, description: &str, account: Option<&str>, arguments: &[&str], needs: &[&str]| -> Result<()> {
        let info = ServiceInfo {
            name: name.into(),
            display_name: shown.into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: programs.join(format!("{name}.exe")),
            launch_arguments: arguments.iter().map(Into::into).collect(),
            dependencies: needs.iter().map(|name| windows_service::service::ServiceDependency::Service((*name).into())).collect(),
            account_name: account.map(Into::into),
            account_password: None,
        };
        let access = ServiceAccess::CHANGE_CONFIG | ServiceAccess::START;
        let service = match manager.open_service(name, access) {
            Ok(service) => {
                service.change_config(&info)?;
                service
            }
            Err(_) => manager.create_service(&info, access).with_context(|| format!("cannot make the service {name}"))?,
        };
        service.set_description(description)?;
        tool("sc.exe", &["failure", name, "reset=", "60", "actions=", "restart/1000/restart/5000/restart/10000"])
    };
    service(LOGIN, "yon login", "Checks SSH keys and starts yon terminal sessions under the requested Windows account.", None, &["--service"], &[])?;
    service(
        NETWORK,
        "yon server",
        "Accepts encrypted remote terminal connections and reconnects yon clients to running sessions.",
        Some(NETWORK_ACCOUNT),
        &["--service"],
        &[LOGIN],
    )?;

    // First nobody but the system and the administrators, and then what the network service needs.
    std::fs::create_dir_all(&dir)?;
    own(&dir)?;
    let text = |path: &Path| path.display().to_string();
    tool("icacls.exe", &[&text(&dir), "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", &format!("{NETWORK_ACCOUNT}:RX")])?;
    for name in ["log", "sessions"] {
        std::fs::create_dir_all(dir.join(name))?;
    }
    tool("icacls.exe", &[&text(&dir.join("log")), "/grant:r", &format!("{NETWORK_ACCOUNT}:(OI)(CI)M")])?;
    let made = Command::new(programs.join("yond.exe")).arg("--make-host-key").creation_flags(CREATE_NO_WINDOW).output()?;
    ensure!(made.status.success(), "making a host key: {}", String::from_utf8_lossy(&made.stderr).trim());
    if !settings.exists() {
        let list: Vec<_> = listen.iter().map(|address| format!("{:?}", address.to_string())).collect();
        let mut file = std::fs::File::create(&settings)?;
        write!(file, "{}\n# Where to listen.\nlisten = [{}]\n", include_str!("../../../packaging/yond.toml").trim_end(), list.join(", "))?;
    }
    for file in [&settings, &dir.join("host_key"), &dir.join("host_key.pub")] {
        tool("icacls.exe", &[&text(file), "/grant:r", &format!("{NETWORK_ACCOUNT}:R")])?;
    }
    own(&dir)?; // and what was made since
    let rule = "name=yon server";
    let _ = tool("netsh.exe", &["advfirewall", "firewall", "delete", "rule", rule]);
    for address in Settings::read(&settings)?.addresses()? {
        let (port, ip, program) =
            (format!("localport={}", address.port()), format!("localip={}", address.ip()), format!("program={}", text(&programs.join("yond.exe"))));
        let mut arguments = vec!["advfirewall", "firewall", "add", "rule", rule, "dir=in", "action=allow", "protocol=UDP", &port, &program];
        if !address.ip().is_unspecified() {
            arguments.push(&ip);
        }
        tool("netsh.exe", &arguments)?;
    }
    for name in [LOGIN, NETWORK] {
        manager.open_service(name, ServiceAccess::START)?.start::<&str>(&[]).with_context(|| format!("cannot start {name}"))?;
    }
    Ok(())
}

/// Stops both services, if they are there. Sessions go on.
fn stop_all(manager: &ServiceManager) -> Result<()> {
    for name in [NETWORK, LOGIN] {
        let Ok(service) = manager.open_service(name, ServiceAccess::STOP | ServiceAccess::QUERY_STATUS) else { continue };
        let _ = service.stop();
        let end = Instant::now() + STOPPING;
        while service.query_status()?.current_state != ServiceState::Stopped {
            if Instant::now() > end {
                bail!("{name} does not stop");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(())
}

/// Removes both services and the hole in the firewall. Settings and keys stay.
pub fn uninstall() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).context("cannot reach the services")?;
    stop_all(&manager)?;
    for name in [NETWORK, LOGIN] {
        if let Ok(service) = manager.open_service(name, ServiceAccess::DELETE) {
            service.delete().with_context(|| format!("cannot remove {name}"))?;
        }
    }
    let _ = tool("netsh.exe", &["advfirewall", "firewall", "delete", "rule", "name=yon server"]);
    Ok(())
}
