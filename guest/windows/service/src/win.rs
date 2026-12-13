// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! Windows-specific parts: the VirtIO serial port, system information,
//! the clock, shutdown, and the service itself.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use perp_proto::ShutdownMode;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_NOT_ALL_ASSIGNED, ERROR_PIPE_CONNECTED, FILETIME,
    GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LUID, LocalFree,
    SYSTEMTIME,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows_sys::Win32::System::Shutdown::{
    InitiateShutdownW, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER,
    SHTDN_REASON_MINOR_OTHER, SHUTDOWN_POWEROFF, SHUTDOWN_RESTART,
};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNameDnsHostname, GetComputerNameExW, SetSystemTime,
};
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::Time::FileTimeToSystemTime;

use crate::log;
use crate::relay::Relay;
use crate::session::{self, Guest, GuestInfo, ShutdownError, StopSignal, Timing};

pub const SERVICE_NAME: &str = "PerpService";
pub const DISPLAY_NAME: &str = "Perpendiculars Guest Tools";
const DESCRIPTION: &str = "Connects Windows to Perpendiculars on the Mac: reports the Windows \
                           version, keeps the clock in step and shuts Windows down cleanly.";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `\\.\Global\org.perpendiculars.agent.0`
pub fn port_path() -> String {
    format!(r"\\.\Global\{}", crate::PORT_NAME)
}

// ---------------------------------------------------------------------------
// The port
// ---------------------------------------------------------------------------

struct Handle(HANDLE);
// SAFETY: a kernel handle may be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// The open agent port. Reads and writes use overlapped I/O, so one thread
/// can wait for the Mac while another writes to it.
#[derive(Clone)]
pub struct Port {
    handle: Arc<Handle>,
}

impl Port {
    /// Opens the agent port.
    pub fn open() -> io::Result<Self> {
        Self::open_path(&port_path())
    }

    /// Opens a device or pipe for overlapped reading and writing.
    pub fn open_path(path: &str) -> io::Result<Self> {
        let path = wide(path);
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle: Arc::new(Handle(h)),
        })
    }

    /// Splits the port into a reading and a writing half.
    pub fn split(self) -> io::Result<(PortHalf, PortHalf)> {
        Ok((self.half()?, self.half()?))
    }

    fn half(&self) -> io::Result<PortHalf> {
        // Manual-reset event, as overlapped I/O wants.
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(PortHalf {
            port: self.handle.clone(),
            event: Handle(event),
        })
    }

    /// Ends any read or write in progress (used when the service stops).
    pub fn cancel(&self) {
        unsafe { CancelIoEx(self.handle.0, null()) };
    }

    /// Creates the pipe the per-user agent connects to. Only SYSTEM,
    /// administrators and interactive users may open it, and only one
    /// instance exists, so no other program can take the name first.
    fn agent_pipe() -> io::Result<Self> {
        // SYSTEM and Administrators: all access; interactive users: read and write.
        let sddl = wide("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)");
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let name = wide(crate::relay::AGENT_PIPE);
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                0,
                &sa,
            )
        };
        let err = io::Error::last_os_error();
        unsafe { LocalFree(sd as _) };
        if h == INVALID_HANDLE_VALUE {
            return Err(err);
        }
        Ok(Self {
            handle: Arc::new(Handle(h)),
        })
    }

    /// Waits for a client to open the pipe.
    fn wait_for_client(&self) -> io::Result<()> {
        let half = self.half()?;
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = half.event.0;
        if unsafe { ConnectNamedPipe(self.handle.0, &mut ov) } == 0 {
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => return Ok(()),
                ERROR_IO_PENDING => {}
                e => return Err(io::Error::from_raw_os_error(e as i32)),
            }
            let mut n = 0u32;
            if unsafe { GetOverlappedResult(self.handle.0, &ov, &mut n, 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// Accepts the per-user agent, one connection at a time, until `stop`.
fn serve_agent_pipe(relay: &Relay, stop: &StopSignal, current: &Mutex<Option<Port>>) {
    let mut last_error = String::new();
    while !stop.is_stopped() {
        let pipe = match Port::agent_pipe() {
            Ok(p) => p,
            Err(e) => {
                let text = e.to_string();
                if text != last_error {
                    log::info(&format!("cannot create the agent pipe: {text}"));
                    last_error = text;
                }
                if stop.sleep(Duration::from_secs(5)) {
                    break;
                }
                continue;
            }
        };
        *current.lock().unwrap_or_else(|e| e.into_inner()) = Some(pipe.clone());
        if stop.is_stopped() {
            break;
        }
        if pipe.wait_for_client().is_ok()
            && let Ok((reader, writer)) = pipe.clone().split()
        {
            relay.serve_agent(reader, Box::new(writer));
        }
        *current.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

pub struct PortHalf {
    port: Arc<Handle>,
    event: Handle,
}

impl PortHalf {
    fn transfer(
        &self,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows_sys::core::BOOL,
    ) -> io::Result<usize> {
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = self.event.0;
        if start(self.port.0, &mut ov) == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
        }
        let mut n = 0u32;
        // Waiting here keeps the buffer borrowed until the I/O is finished.
        if unsafe { GetOverlappedResult(self.port.0, &ov, &mut n, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(n as usize)
    }
}

impl Read for PortHalf {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ptr = buf.as_mut_ptr();
        self.transfer(|h, ov| unsafe { ReadFile(h, ptr, len, null_mut(), ov) })
    }
}

impl Write for PortHalf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        let ptr = buf.as_ptr();
        self.transfer(|h, ov| unsafe { WriteFile(h, ptr, len, null_mut(), ov) })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The system
// ---------------------------------------------------------------------------

pub struct WindowsGuest;

const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

fn reg_string(key: &str, value: &str) -> Option<String> {
    let (key, value) = (wide(key), wide(value));
    let mut buf = vec![0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let chars = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..chars.min(buf.len())]))
}

fn reg_dword(key: &str, value: &str) -> Option<u32> {
    let (key, value) = (wide(key), wide(value));
    let mut out = 0u32;
    let mut size = 4u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut out as *mut u32).cast(),
            &mut size,
        )
    };
    (rc == 0).then_some(out)
}

/// The driver's service is installed to start at boot (Start = 0). It exists
/// only once Windows has installed the driver for a device: staged in the
/// driver store alone, it would not load and the VM could not boot.
fn boot_start(driver: &str) -> bool {
    reg_dword(
        &format!(r"SYSTEM\CurrentControlSet\Services\{driver}"),
        "Start",
    ) == Some(0)
}

fn hostname() -> String {
    let mut buf = vec![0u16; 256];
    let mut len = buf.len() as u32;
    if unsafe { GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut len) } == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// Windows 11 still says "Windows 10" in `ProductName`; the build number
/// tells them apart.
pub fn product_name(registry_name: &str, build: u32) -> String {
    if build >= 22_000 {
        registry_name.replacen("Windows 10", "Windows 11", 1)
    } else {
        registry_name.to_string()
    }
}

/// Turns on a privilege the service account holds but has not enabled.
fn enable_privilege(name: &str) -> Result<(), String> {
    let mut token: HANDLE = null_mut();
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    } == 0
    {
        return Err(format!("OpenProcessToken: {}", io::Error::last_os_error()));
    }
    let token = Handle(token);
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    let wname = wide(name);
    if unsafe { LookupPrivilegeValueW(null(), wname.as_ptr(), &mut luid) } == 0 {
        return Err(format!(
            "LookupPrivilegeValue: {}",
            io::Error::last_os_error()
        ));
    }
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    let ok = unsafe { AdjustTokenPrivileges(token.0, 0, &privileges, 0, null_mut(), null_mut()) };
    let err = unsafe { GetLastError() };
    if ok == 0 || err == ERROR_NOT_ALL_ASSIGNED {
        return Err(format!("this account does not hold {name}"));
    }
    Ok(())
}

/// Seconds between 1601-01-01 (FILETIME's epoch) and 1970-01-01.
const FILETIME_UNIX_OFFSET: i64 = 11_644_473_600;

/// FILETIME ticks (100 ns since 1601) for a Unix time in milliseconds.
pub fn filetime_ticks(unix_ms: i64) -> u64 {
    ((unix_ms + FILETIME_UNIX_OFFSET * 1000) * 10_000) as u64
}

impl Guest for WindowsGuest {
    fn info(&self) -> GuestInfo {
        let build = reg_string(CURRENT_VERSION, "CurrentBuildNumber").unwrap_or_default();
        let build_no: u32 = build.parse().unwrap_or(0);
        let os_build = match reg_dword(CURRENT_VERSION, "UBR") {
            Some(ubr) => format!("{build}.{ubr}"),
            None => build,
        };
        GuestInfo {
            os_name: product_name(
                &reg_string(CURRENT_VERSION, "ProductName").unwrap_or_else(|| "Windows".into()),
                build_no,
            ),
            os_version: reg_string(CURRENT_VERSION, "DisplayVersion").unwrap_or_default(),
            os_build,
            hostname: hostname(),
            ip_addresses: crate::primary_addresses(),
            boot_drivers: crate::session::BOOT_DRIVERS
                .iter()
                .filter(|d| boot_start(d))
                .map(|d| d.to_string())
                .collect(),
            tools_digest: tools_dir().map(|dir| {
                static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
                DIGEST
                    .get_or_init(|| crate::update::installed_digest(&dir))
                    .clone()
            }),
        }
    }

    fn update_tools(&self, files: &[(String, Vec<u8>)]) -> Result<(), String> {
        let dir = tools_dir().ok_or("cannot tell where the guest tools are installed")?;
        crate::update::install(&dir, files)
    }

    fn restart_tools(&self) {
        // The service cannot restart itself: a helper process (the new
        // program) asks the service manager to, once this one has answered.
        let Some(exe) = tools_dir().map(|d| d.join("perp-service.exe")) else {
            return;
        };
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Err(e) = std::process::Command::new(&exe)
            .arg("restart-service")
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
            .spawn()
        {
            log::info(&format!(
                "could not restart; the new tools start with Windows: {e}"
            ));
        }
    }

    fn set_time(&self, unix_ms: i64) -> Result<(), String> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let drift = unix_ms - now_ms;
        if drift.abs() < 1000 {
            return Ok(());
        }
        enable_privilege("SeSystemtimePrivilege")?;
        let ticks = filetime_ticks(unix_ms);
        let ft = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        if unsafe { FileTimeToSystemTime(&ft, &mut st) } == 0 {
            return Err(format!(
                "FileTimeToSystemTime: {}",
                io::Error::last_os_error()
            ));
        }
        if unsafe { SetSystemTime(&st) } == 0 {
            return Err(format!("SetSystemTime: {}", io::Error::last_os_error()));
        }
        log::info(&format!(
            "clock corrected by {:.1} s",
            drift as f64 / 1000.0
        ));
        Ok(())
    }

    fn shutdown(&self, mode: ShutdownMode) -> Result<(), ShutdownError> {
        initiate_shutdown(mode)
    }
}

/// `InitiateShutdownW`'s answer when users other than the caller's are
/// signed in.
const ERROR_SHUTDOWN_USERS_LOGGED_ON: u32 = 1191;

/// Starts a clean shutdown or restart of Windows and returns at once.
pub fn initiate_shutdown(mode: ShutdownMode) -> Result<(), ShutdownError> {
    enable_privilege("SeShutdownPrivilege").map_err(ShutdownError::Failed)?;
    let flags = match mode {
        ShutdownMode::PowerOff => SHUTDOWN_POWEROFF,
        ShutdownMode::Reboot => SHUTDOWN_RESTART,
    };
    // No forcing: apps with unsaved work may ask the user, just as when
    // Windows is shut down from the Start menu.
    // SAFETY: no strings; Windows only reads the flags.
    let rc = unsafe {
        InitiateShutdownW(
            null(),
            null(),
            0,
            flags,
            SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_OTHER | SHTDN_REASON_FLAG_PLANNED,
        )
    };
    match rc {
        0 => Ok(()),
        ERROR_SHUTDOWN_USERS_LOGGED_ON => Err(ShutdownError::SomeoneSignedIn),
        rc => Err(ShutdownError::Failed(format!(
            "InitiateShutdown: {}",
            io::Error::from_raw_os_error(rc as i32)
        ))),
    }
}

// ---------------------------------------------------------------------------
// Running
// ---------------------------------------------------------------------------

/// The folder this program (and the rest of the guest tools) is in.
pub fn tools_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.to_path_buf()))
}

/// Runs the service until `stop` is signalled.
pub fn run_agent(stop: Arc<StopSignal>) {
    // The port and pipe open right now, so a stop request can interrupt
    // their I/O.
    static PORT: Mutex<Option<Port>> = Mutex::new(None);
    static PIPE: Mutex<Option<Port>> = Mutex::new(None);

    log::info(&format!(
        "{} started; port {}",
        session::guest_hello().software,
        port_path()
    ));
    // Copies an update replaced while they ran.
    if let Some(dir) = tools_dir() {
        crate::update::remove_leftovers(&dir);
    }
    // Grow C: into space added on the Mac, if any. Off the main path: it
    // takes a few seconds and nothing waits for it.
    std::thread::spawn(|| match crate::disk::extend_system_drive() {
        Ok(text) => log::info(&text),
        Err(e) => log::info(&format!("could not extend C: {e}")),
    });
    let relay = Arc::new(Relay::new());
    let watcher = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.sleep(Duration::from_secs(3600)) {}
            for slot in [&PORT, &PIPE] {
                if let Some(port) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                    port.cancel();
                }
            }
        })
    };
    let pipe_server = {
        let (relay, stop) = (relay.clone(), stop.clone());
        std::thread::spawn(move || serve_agent_pipe(&relay, &stop, &PIPE))
    };
    session::serve(
        &stop,
        Arc::new(WindowsGuest),
        &Timing::default(),
        || {
            let port = Port::open()?;
            *PORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(port.clone());
            if stop.is_stopped() {
                port.cancel();
            }
            Ok(port)
        },
        Port::split,
        Some(relay),
    );
    *PORT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let _ = watcher.join();
    let _ = pipe_server.join();
    log::info("stopped");
}

pub fn log_path() -> std::path::PathBuf {
    let base = std::env::var_os("ProgramData").unwrap_or_else(|| OsString::from(r"C:\ProgramData"));
    std::path::PathBuf::from(base)
        .join("Perpendiculars")
        .join("perp-service.log")
}

pub mod service {
    //! The `PerpService` service: registration and the control handler.

    use super::*;
    use windows_service::service::{
        ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
        ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod,
        ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    use windows_service::{define_windows_service, service_dispatcher};

    define_windows_service!(ffi_service_main, service_main);

    /// Hands the process to the service control manager. Returns when the
    /// service stops; fails if the program was not started as a service.
    pub fn dispatch() -> windows_service::Result<()> {
        service_dispatcher::start(SERVICE_NAME, ffi_service_main)
    }

    fn service_main(_arguments: Vec<OsString>) {
        if let Err(e) = run_service() {
            log::info(&format!("service error: {e}"));
        }
    }

    fn status(state: ServiceState) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::from_secs(5),
            process_id: None,
        }
    }

    fn run_service() -> windows_service::Result<()> {
        let stop = Arc::new(StopSignal::default());
        let handler_stop = stop.clone();
        let handle =
            service_control_handler::register(SERVICE_NAME, move |control| match control {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    handler_stop.stop();
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                _ => ServiceControlHandlerResult::NotImplemented,
            })?;
        handle.set_service_status(status(ServiceState::Running))?;
        run_agent(stop);
        handle.set_service_status(status(ServiceState::Stopped))?;
        Ok(())
    }

    const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    const RUN_VALUE: &str = "PerpendicularsAgent";
    pub const AGENT_EXE: &str = "perp-agent.exe";

    /// Starts `perp-agent.exe` (beside this program) at every user's logon.
    /// Returns false when there is no agent to register.
    fn register_agent(service_exe: &std::path::Path) -> Result<bool, String> {
        let Some(agent) = service_exe.parent().map(|d| d.join(AGENT_EXE)) else {
            return Ok(false);
        };
        if !agent.is_file() {
            return Ok(false);
        }
        let command = wide(&format!("\"{}\"", agent.display()));
        let rc = unsafe {
            RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                wide(RUN_KEY).as_ptr(),
                wide(RUN_VALUE).as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            )
        };
        if rc != 0 {
            return Err(format!(
                "registering the agent: {}",
                io::Error::from_raw_os_error(rc as i32)
            ));
        }
        Ok(true)
    }

    fn unregister_agent() {
        unsafe {
            RegDeleteKeyValueW(
                HKEY_LOCAL_MACHINE,
                wide(RUN_KEY).as_ptr(),
                wide(RUN_VALUE).as_ptr(),
            )
        };
        // Running agents would keep waiting for the service.
        let _ = std::process::Command::new("taskkill")
            .args(["/f", "/im", AGENT_EXE])
            .output();
    }

    /// Registers the service to start at boot (or updates it) and starts it,
    /// and has the agent start at each logon.
    pub fn install() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        if register_agent(&exe)? {
            println!("perp-agent will start when a user logs on");
        }
        let manager = ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
        )
        .map_err(|e| format!("opening the service manager (run as administrator): {e}"))?;
        let info = ServiceInfo {
            name: SERVICE_NAME.into(),
            display_name: DISPLAY_NAME.into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: exe,
            launch_arguments: vec!["service".into()],
            dependencies: vec![],
            account_name: None, // LocalSystem
            account_password: None,
        };
        let access = ServiceAccess::QUERY_STATUS
            | ServiceAccess::START
            | ServiceAccess::STOP
            | ServiceAccess::CHANGE_CONFIG;
        let service = match manager.open_service(SERVICE_NAME, access) {
            Ok(service) => {
                service.change_config(&info).map_err(|e| e.to_string())?;
                service
            }
            Err(_) => manager
                .create_service(&info, access)
                .map_err(|e| format!("creating the service: {e}"))?,
        };
        service
            .set_description(DESCRIPTION)
            .map_err(|e| e.to_string())?;
        let restart = || ServiceAction {
            action_type: ServiceActionType::Restart,
            delay: Duration::from_secs(5),
        };
        service
            .update_failure_actions(ServiceFailureActions {
                reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86_400)),
                reboot_msg: None,
                command: None,
                actions: Some(vec![restart(), restart(), restart()]),
            })
            .map_err(|e| e.to_string())?;
        let state = service.query_status().map_err(|e| e.to_string())?;
        if state.current_state == ServiceState::Stopped {
            service
                .start::<&str>(&[])
                .map_err(|e| format!("starting the service: {e}"))?;
        }
        Ok(())
    }

    /// Stops the service and starts it again (after an update): run as a
    /// separate process, which waits for the service to send its answer.
    pub fn restart() -> Result<(), String> {
        std::thread::sleep(Duration::from_secs(2));
        let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
            .map_err(|e| format!("opening the service manager: {e}"))?;
        let service = manager
            .open_service(
                SERVICE_NAME,
                ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::STOP,
            )
            .map_err(|e| format!("opening the service: {e}"))?;
        let _ = service.stop();
        let mut stopped = false;
        for _ in 0..150 {
            match service.query_status() {
                Ok(s) if s.current_state == ServiceState::Stopped => {
                    stopped = true;
                    break;
                }
                Err(e) => return Err(e.to_string()),
                _ => std::thread::sleep(Duration::from_millis(200)),
            }
        }
        if !stopped {
            return Err("the service did not stop".into());
        }
        service
            .start::<&str>(&[])
            .map_err(|e| format!("starting the service: {e}"))
    }

    /// Stops and removes the service and the agent's logon entry.
    pub fn uninstall() -> Result<(), String> {
        unregister_agent();
        let manager =
            ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
                .map_err(|e| format!("opening the service manager (run as administrator): {e}"))?;
        let service = manager
            .open_service(
                SERVICE_NAME,
                ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
            )
            .map_err(|e| format!("opening the service: {e}"))?;
        // Mark for deletion first: Windows removes it once it has stopped.
        service.delete().map_err(|e| e.to_string())?;
        if service
            .query_status()
            .map_err(|e| e.to_string())?
            .current_state
            != ServiceState::Stopped
        {
            let _ = service.stop();
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(200));
                match service.query_status() {
                    Ok(s) if s.current_state == ServiceState::Stopped => break,
                    Err(_) => break,
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_windows_11() {
        assert_eq!(product_name("Windows 10 Pro", 26_100), "Windows 11 Pro");
        assert_eq!(product_name("Windows 10 Pro", 19_045), "Windows 10 Pro");
    }

    #[test]
    fn converts_unix_time_to_filetime() {
        assert_eq!(filetime_ticks(0), 116_444_736_000_000_000);
        assert_eq!(filetime_ticks(1), 116_444_736_000_010_000);
    }
}
