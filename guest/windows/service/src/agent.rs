// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

//! `perp-agent`: the per-user half of the guest tools.
//!
//! Started at logon for each user (a `Run` registry entry). It connects to
//! the service's pipe, shares the user's clipboard with the Mac and maps the
//! Mac's shared folders as drives (see [`crate::shares`]), sets the
//! screen's resolution to the Mac window's size (see [`crate::display`]),
//! lists and opens the user's apps and files (see [`crate::apps`]), and
//! types, presses keys and lists and brings forward windows (see
//! [`crate::input`]). All
//! clipboard work happens on one thread that owns a hidden message-only
//! window: Windows needs an owner window to put data on the clipboard, and
//! sends that window messages that must be answered.

use std::collections::BTreeMap;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use perp_clipboard::{ClipData, ClipSync, LocalClipboard, Outgoing, html_fragment, to_crlf, to_lf};
use perp_proto::{
    ClipFormat, Decoder, Hello, Incoming, MappedFolder, Message, PROTOCOL_VERSION, Role,
    SharedFolder, encode, feature,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, GlobalFree, HWND, LPARAM, LRESULT, NO_ERROR,
    WPARAM,
};
use windows_sys::Win32::NetworkManagement::WNet::{
    CONNECT_TEMPORARY, NETRESOURCEW, RESOURCETYPE_DISK, WNetAddConnection2W,
    WNetCancelConnection2W, WNetGetConnectionW,
};
use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
    PostMessageW, RegisterClassW, SetTimer, TranslateMessage, WM_APP, WM_TIMER, WNDCLASSW,
};

use crate::display;
use crate::formats::{cf_html_from_fragment, dib_to_png, fragment_from_cf_html, png_to_dib};
use crate::log;
use crate::relay::AGENT_PIPE;
use crate::shares::{self, letters_in_mask};
use crate::win::{Port, PortHalf};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
/// How often the clipboard is checked for changes.
const POLL_MS: u32 = 250;
/// Posted to the window when a message from the Mac is waiting.
const WM_FROM_MAC: u32 = WM_APP + 1;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// The Windows clipboard
// ---------------------------------------------------------------------------

pub struct WinClipboard {
    hwnd: HWND,
    html: u32,
    rtf: u32,
    png: u32,
}

/// The clipboard, open; closed on drop.
struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn open(hwnd: HWND) -> Result<Self, String> {
        // Another program may hold it for a moment.
        for _ in 0..10 {
            if unsafe { OpenClipboard(hwnd) } != 0 {
                return Ok(Self);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err("the clipboard is busy".into())
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

fn get(format: u32) -> Option<Vec<u8>> {
    if unsafe { IsClipboardFormatAvailable(format) } == 0 {
        return None;
    }
    let h = unsafe { GetClipboardData(format) };
    if h.is_null() {
        return None;
    }
    let p = unsafe { GlobalLock(h) } as *const u8;
    if p.is_null() {
        return None;
    }
    let size = unsafe { GlobalSize(h) };
    let bytes = unsafe { std::slice::from_raw_parts(p, size) }.to_vec();
    unsafe { GlobalUnlock(h) };
    Some(bytes)
}

fn set(format: u32, bytes: &[u8]) -> bool {
    let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) };
    if h.is_null() {
        return false;
    }
    let p = unsafe { GlobalLock(h) } as *mut u8;
    if p.is_null() {
        unsafe { GlobalFree(h) };
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        GlobalUnlock(h);
    }
    // On success the clipboard owns the memory.
    if unsafe { SetClipboardData(format, h) }.is_null() {
        unsafe { GlobalFree(h) };
        return false;
    }
    true
}

fn until_nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == 0).next().unwrap_or(bytes)
}

impl WinClipboard {
    pub fn new(hwnd: HWND) -> Self {
        let register = |name: &str| unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) };
        Self {
            hwnd,
            html: register("HTML Format"),
            rtf: register("Rich Text Format"),
            png: register("PNG"),
        }
    }
}

impl LocalClipboard for WinClipboard {
    fn change_count(&mut self) -> Option<u64> {
        match unsafe { GetClipboardSequenceNumber() } {
            0 => None, // no access (e.g. the secure desktop)
            n => Some(u64::from(n)),
        }
    }

    fn read(&mut self) -> Result<ClipData, String> {
        let _open = OpenClipboardGuard::open(self.hwnd)?;
        let mut out = ClipData::new();
        if let Some(raw) = get(CF_UNICODETEXT) {
            let units: Vec<u16> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .take_while(|&u| u != 0)
                .collect();
            out.insert(
                ClipFormat::Text,
                to_lf(&String::from_utf16_lossy(&units)).into_bytes(),
            );
        }
        if let Some(fragment) = get(self.html).and_then(|d| fragment_from_cf_html(&d)) {
            out.insert(
                ClipFormat::Html,
                html_fragment(&fragment).as_bytes().to_vec(),
            );
        }
        if let Some(rtf) = get(self.rtf) {
            out.insert(ClipFormat::Rtf, until_nul(&rtf).to_vec());
        }
        let png = get(self.png).or_else(|| get(CF_DIB).and_then(|d| dib_to_png(&d)));
        if let Some(png) = png {
            out.insert(ClipFormat::Png, png);
        }
        Ok(out)
    }

    fn write(&mut self, data: &ClipData) -> Result<(), String> {
        let _open = OpenClipboardGuard::open(self.hwnd)?;
        if unsafe { EmptyClipboard() } == 0 {
            return Err("could not empty the clipboard".into());
        }
        let mut ok = true;
        for (format, bytes) in data {
            ok &= match format {
                ClipFormat::Text => {
                    let text = to_crlf(&String::from_utf8_lossy(bytes));
                    let units: Vec<u8> = text
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .flat_map(u16::to_le_bytes)
                        .collect();
                    set(CF_UNICODETEXT, &units)
                }
                ClipFormat::Html => {
                    let mut cf = cf_html_from_fragment(&String::from_utf8_lossy(bytes));
                    cf.push(0);
                    set(self.html, &cf)
                }
                ClipFormat::Rtf => {
                    let mut rtf = bytes.clone();
                    rtf.push(0);
                    set(self.rtf, &rtf)
                }
                ClipFormat::Png => {
                    // PNG for programs that read it; a DIB for the rest (Paint).
                    let dib_ok = png_to_dib(bytes).is_some_and(|dib| set(CF_DIB, &dib));
                    set(self.png, bytes) || dib_ok
                }
            };
        }
        if ok {
            Ok(())
        } else {
            Err("some formats could not be put on the clipboard".into())
        }
    }
}

// ---------------------------------------------------------------------------
// The connection to the service
// ---------------------------------------------------------------------------

enum Event {
    Connected,
    FromMac(Message, Vec<u8>),
    Disconnected,
}

type Writer = Arc<Mutex<Option<PortHalf>>>;

fn agent_hello() -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        role: Role::Guest,
        software: format!("Perpendiculars Agent {}", env!("CARGO_PKG_VERSION")),
        features: vec![
            feature::CLIPBOARD.into(),
            feature::SHARED_FOLDERS.into(),
            feature::DISPLAY.into(),
            feature::APPS.into(),
            feature::INPUT.into(),
        ],
    }
}

fn send(writer: &Writer, message: &Message, payload: &[u8]) -> bool {
    use std::io::Write;
    let Ok(bytes) = encode(message, payload) else {
        return false;
    };
    let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_mut() {
        Some(w) => w.write_all(&bytes).is_ok(),
        None => false,
    }
}

/// Keeps a connection to the service, passing what arrives to the window
/// thread.
fn pipe_loop(events: Sender<Event>, writer: Writer, hwnd: usize) {
    use std::io::Read;
    let wake = || unsafe { PostMessageW(hwnd as HWND, WM_FROM_MAC, 0, 0) };
    let mut waiting_logged = false;
    loop {
        let port = match Port::open_path(AGENT_PIPE) {
            Ok(p) => p,
            Err(e) => {
                if !waiting_logged {
                    log::info(&format!("waiting for the PerpService pipe: {e}"));
                    waiting_logged = true;
                }
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        waiting_logged = false;
        let Ok((mut reader, w)) = port.split() else {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        *writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
        if !send(&writer, &Message::Hello(agent_hello()), &[]) {
            // Close our end: the service has a single pipe instance, which
            // it recreates only once this connection is gone.
            *writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        log::info("connected to PerpService");
        let _ = events.send(Event::Connected);
        wake();

        let mut decoder = Decoder::new();
        let mut chunk = vec![0u8; 64 * 1024];
        'read: loop {
            loop {
                match decoder.next_frame() {
                    Ok(Some(frame)) => {
                        if let Incoming::Known(m) = frame.message {
                            let _ = events.send(Event::FromMac(m, frame.payload));
                            wake();
                        }
                    }
                    Ok(None) => break,
                    Err(_) => break 'read,
                }
            }
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => decoder.push(&chunk[..n]),
            }
        }
        *writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
        log::info("disconnected from PerpService");
        let _ = events.send(Event::Disconnected);
        wake();
        std::thread::sleep(Duration::from_secs(1));
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn message_window() -> Result<HWND, String> {
    let class = wide("PerpendicularsAgent");
    let instance = unsafe { GetModuleHandleW(null()) };
    let mut wc: WNDCLASSW = unsafe { std::mem::zeroed() };
    wc.lpfnWndProc = Some(window_proc);
    wc.hInstance = instance;
    wc.lpszClassName = class.as_ptr();
    unsafe { RegisterClassW(&wc) };
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            instance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(format!(
            "CreateWindowEx: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(hwnd)
}

fn deliver(writer: &Writer, out: Vec<Outgoing>) {
    for o in out {
        send(writer, &o.message, &o.payload);
    }
}

fn pump(
    events: &Receiver<Event>,
    writer: &Writer,
    resolution: &display::Resolution,
    sync: &mut ClipSync,
    clip: &mut WinClipboard,
    connected: &mut bool,
) {
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Connected => {
                sync.reset();
                *connected = true;
            }
            Event::Disconnected => *connected = false,
            Event::FromMac(
                Message::SharedFolders {
                    server,
                    user,
                    password,
                    folders,
                },
                _,
            ) => {
                // Logging on to the share can take seconds: not on the
                // clipboard's thread.
                let writer = writer.clone();
                std::thread::spawn(move || {
                    let results = map_shared_folders(&server, &user, &password, &folders);
                    send(&writer, &Message::SharedFoldersMapped { results }, &[]);
                });
            }
            Event::FromMac(
                Message::SetDisplay {
                    width,
                    height,
                    scale_percent,
                },
                _,
            ) => {
                // Waiting for the driver's new mode takes a moment: not on
                // the clipboard's thread.
                resolution.request(width, height, scale_percent);
            }
            Event::FromMac(Message::ListApps { request }, _) => {
                // PowerShell takes a second or two: not on the clipboard's
                // thread.
                let writer = writer.clone();
                std::thread::spawn(move || {
                    let answer = match crate::apps::start_apps() {
                        Ok(apps) => Message::Apps {
                            request,
                            apps,
                            error: String::new(),
                        },
                        Err(error) => {
                            log::info(&format!("could not list the apps: {error}"));
                            Message::Apps {
                                request,
                                apps: Vec::new(),
                                error,
                            }
                        }
                    };
                    send(&writer, &answer, &[]);
                });
            }
            Event::FromMac(Message::Open { request, target }, _) => {
                let writer = writer.clone();
                std::thread::spawn(move || {
                    let result = crate::apps::shell_target(&target).and_then(|t| shell_open(&t));
                    if let Err(e) = &result {
                        log::info(&format!("could not open {target:?}: {e}"));
                    }
                    send(
                        &writer,
                        &Message::Opened {
                            request,
                            ok: result.is_ok(),
                            detail: result.err().unwrap_or_default(),
                        },
                        &[],
                    );
                });
            }
            Event::FromMac(Message::Shutdown { mode }, _) => {
                // The service could not (someone is signed in, which from its
                // session is another user); from this session Windows shuts
                // down as from the Start menu.
                match crate::win::initiate_shutdown(mode) {
                    Ok(()) => {
                        log::info(&format!("shutting Windows down ({mode:?})"));
                        send(writer, &Message::ShutdownStarted, &[]);
                    }
                    Err(e) => log::info(&format!("could not start the shutdown: {e}")),
                }
            }
            Event::FromMac(
                message @ (Message::TypeText { .. }
                | Message::PressKeys { .. }
                | Message::ListWindows { .. }
                | Message::FocusWindow { .. }),
                _,
            ) => {
                // In order, and not on the clipboard's thread: typing a long
                // text takes a while.
                let _ = input_queue(writer).send(message);
            }
            Event::FromMac(message, payload) => {
                let out = sync.handle(clip, &message, &payload);
                deliver(writer, out);
            }
        }
    }
    if *connected {
        let out = sync.poll(clip);
        deliver(writer, out);
    }
}

// ---------------------------------------------------------------------------
// Apps
// ---------------------------------------------------------------------------

/// Opens `target` (a path, or `shell:AppsFolder\<id>`) the way a double
/// click in Explorer would, on this user's desktop.
fn shell_open(target: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    // The shell may hand the work to COM objects: this thread needs COM.
    let com = unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    } >= 0;
    let verb = wide("open");
    let file = wide(target);
    let code = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if com {
        unsafe { CoUninitialize() };
    }
    // Above 32 is success; below, one of the old WinExec error codes.
    match code {
        c if c > 32 => Ok(()),
        2 | 3 => Err("Windows cannot find it".into()),
        5 => Err("access denied".into()),
        31 => Err("no app in Windows opens this kind of file".into()),
        c => Err(format!("Windows could not open it (error {c})")),
    }
}

// ---------------------------------------------------------------------------
// Shared folders
// ---------------------------------------------------------------------------

/// Tries per folder, [`MAP_RETRY`] apart, while the network comes up.
const MAP_ATTEMPTS: u32 = 24;
const MAP_RETRY: Duration = Duration::from_secs(5);

/// Drives currently mapped to shares on `server`: share name → letter.
fn mapped_drives(server: &str) -> BTreeMap<String, char> {
    let mut out = BTreeMap::new();
    for letter in letters_in_mask(unsafe { GetLogicalDrives() }) {
        let local = wide(&format!("{letter}:"));
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let r = unsafe { WNetGetConnectionW(local.as_ptr(), buf.as_mut_ptr(), &mut len) };
        if r != NO_ERROR {
            continue;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let remote = String::from_utf16_lossy(&buf[..end]);
        if let Some(share) = shares::share_of(server, &remote) {
            out.insert(share, letter);
        }
    }
    out
}

fn win_error(code: u32) -> String {
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

/// Maps `folders` as drives, replacing earlier mappings to `server` (their
/// logon is stale once the VM restarts), and labels them in File Explorer.
fn map_shared_folders(
    server: &str,
    user: &str,
    password: &str,
    folders: &[SharedFolder],
) -> Vec<MappedFolder> {
    static BUSY: Mutex<()> = Mutex::new(());
    let _one_at_a_time = BUSY.lock().unwrap_or_else(|e| e.into_inner());

    let previous = mapped_drives(server);
    for letter in previous.values() {
        let local = wide(&format!("{letter}:"));
        unsafe { WNetCancelConnection2W(local.as_ptr(), 0, 1) };
    }
    for f in folders {
        // Connections without a drive letter (File Explorer browsing the
        // share) would clash with the new logon.
        let remote = wide(&shares::unc(server, &f.share));
        unsafe { WNetCancelConnection2W(remote.as_ptr(), 0, 1) };
    }

    let used = letters_in_mask(unsafe { GetLogicalDrives() });
    let names: Vec<String> = folders.iter().map(|f| f.share.clone()).collect();
    let letters = shares::assign_letters(&names, &previous, &used);
    let user_w = wide(user);
    let password_w = wide(password);
    let mut results = Vec::new();
    for (folder, (_, letter)) in folders.iter().zip(letters) {
        let Some(letter) = letter else {
            results.push(MappedFolder {
                share: folder.share.clone(),
                drive: None,
                error: Some("no free drive letter".into()),
            });
            continue;
        };
        let mut local = wide(&format!("{letter}:"));
        let mut remote = wide(&shares::unc(server, &folder.share));
        let resource = NETRESOURCEW {
            dwType: RESOURCETYPE_DISK,
            lpLocalName: local.as_mut_ptr(),
            lpRemoteName: remote.as_mut_ptr(),
            ..Default::default()
        };
        // Right after logon the network may not be up yet: try for a while.
        let mut r = NO_ERROR;
        for attempt in 0..MAP_ATTEMPTS {
            r = unsafe {
                WNetAddConnection2W(
                    &resource,
                    password_w.as_ptr(),
                    user_w.as_ptr(),
                    CONNECT_TEMPORARY,
                )
            };
            if r == NO_ERROR || !shares::is_transient_error(r) {
                break;
            }
            if attempt == 0 {
                log::info(&format!(
                    "waiting for the network to map {}: {}",
                    folder.share,
                    win_error(r)
                ));
            }
            std::thread::sleep(MAP_RETRY);
        }
        if r == NO_ERROR {
            label_drive(server, &folder.share, &folder.label);
            log::info(&format!("mapped {} as {letter}:", folder.share));
            results.push(MappedFolder {
                share: folder.share.clone(),
                drive: Some(format!("{letter}:")),
                error: None,
            });
        } else {
            let error = win_error(r);
            log::info(&format!("could not map {}: {error}", folder.share));
            results.push(MappedFolder {
                share: folder.share.clone(),
                drive: None,
                error: Some(error),
            });
        }
    }
    results
}

/// Names the drive in File Explorer ("Mac Home" rather than "Home
/// (\\10.0.2.4)").
fn label_drive(server: &str, share: &str, label: &str) {
    let key = wide(&shares::label_key(server, share));
    let name = wide("_LabelFromReg");
    let value = wide(label);
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    };
}

/// Given to the new agent an updated one starts: the old one may still
/// hold the logon's mutex for a moment.
const RELAUNCHED: &str = "--relaunched";
/// How often (in [`POLL_MS`] ticks) to look for a new `perp-agent.exe`.
const UPDATE_CHECK_TICKS: u32 = 20;

/// Takes the logon's agent mutex; false if another agent holds it. After a
/// relaunch, waits for the old agent to let it go.
fn single_instance(relaunched: bool) -> bool {
    let name = wide(r"Local\PerpendicularsAgent");
    let tries = if relaunched { 50 } else { 1 };
    for attempt in 0..tries {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        let mutex = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        if mutex.is_null() {
            return false;
        }
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            return true; // held until the process exits
        }
        unsafe { CloseHandle(mutex) };
    }
    false
}

/// Starts the new `perp-agent.exe` an update put in place of this one.
fn relaunch(exe: &std::path::Path) -> bool {
    match std::process::Command::new(exe).arg(RELAUNCHED).spawn() {
        Ok(_) => {
            log::info("the guest tools were updated: starting the new agent");
            true
        }
        Err(e) => {
            log::info(&format!("could not start the updated agent: {e}"));
            false
        }
    }
}

/// The thread that types, presses keys and handles windows for the Mac,
/// one request after another.
fn input_queue(writer: &Writer) -> &'static Sender<Message> {
    static QUEUE: std::sync::OnceLock<Sender<Message>> = std::sync::OnceLock::new();
    QUEUE.get_or_init(|| {
        let (tx, rx) = channel::<Message>();
        let writer = writer.clone();
        std::thread::spawn(move || {
            for message in rx {
                if let Some(answer) = carry_out(message) {
                    send(&writer, &answer, &[]);
                }
            }
        });
        tx
    })
}

fn carry_out(message: Message) -> Option<Message> {
    use crate::input;
    let done = |request, result: Result<(), String>| {
        if let Err(e) = &result {
            log::info(&format!("input: {e}"));
        }
        Message::InputDone {
            request,
            ok: result.is_ok(),
            detail: result.err().unwrap_or_default(),
        }
    };
    Some(match message {
        Message::TypeText { request, text } => done(request, input::send(&input::text(&text))),
        Message::PressKeys { request, keys } => done(
            request,
            input::chord(&keys).and_then(|events| input::send(&events)),
        ),
        Message::FocusWindow { request, handle } => done(request, input::focus(handle)),
        Message::ListWindows { request } => Message::Windows {
            request,
            windows: input::list_windows(),
            error: String::new(),
        },
        _ => return None,
    })
}

/// Runs the agent; returns the process exit code.
pub fn run() -> i32 {
    // Window positions in the screen's own pixels, as the Mac's
    // screenshots have them, whatever Windows' display scale.
    // SAFETY: called once, before any window is made.
    unsafe {
        windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    // One agent per logon session.
    let relaunched = std::env::args().any(|a| a == RELAUNCHED);
    if !single_instance(relaunched) {
        return 0;
    }
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        let _ = log::to_file(
            std::path::PathBuf::from(dir)
                .join("Perpendiculars")
                .join("perp-agent.log"),
        );
    }
    log::info(&agent_hello().software);

    let hwnd = match message_window() {
        Ok(h) => h,
        Err(e) => {
            log::info(&e);
            return 1;
        }
    };
    let (tx, rx) = channel();
    let writer: Writer = Arc::default();
    {
        let (writer, hwnd) = (writer.clone(), hwnd as usize);
        std::thread::spawn(move || pipe_loop(tx, writer, hwnd));
    }
    unsafe { SetTimer(hwnd, 1, POLL_MS, None) };

    let resolution = {
        let writer = writer.clone();
        display::Resolution::start(display::apply, move |width, height, scale_percent| {
            send(
                &writer,
                &Message::DisplayChanged {
                    width,
                    height,
                    scale_percent,
                },
                &[],
            );
        })
    };
    let mut clip = WinClipboard::new(hwnd);
    let mut sync = ClipSync::new(Role::Guest);
    let mut connected = false;
    // The path is taken now: Windows may report a renamed one later.
    let exe = std::env::current_exe().ok();
    let watch = exe.clone().map(crate::update::FileWatch::new);
    let mut ticks = 0u32;
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        if msg.message == WM_TIMER {
            ticks += 1;
            if ticks.is_multiple_of(UPDATE_CHECK_TICKS)
                && let (Some(exe), Some(watch)) = (&exe, &watch)
                && watch.changed()
                && relaunch(exe)
            {
                return 0;
            }
        }
        if msg.message == WM_TIMER || msg.message == WM_FROM_MAC {
            pump(
                &rx,
                &writer,
                &resolution,
                &mut sync,
                &mut clip,
                &mut connected,
            );
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut w = encoder.write_header().unwrap();
        w.write_image_data(&[255, 0, 0, 255]).unwrap();
        w.finish().unwrap();
        out
    }

    /// Uses the real clipboard; set PERP_TEST_CLIPBOARD=1 to run.
    #[test]
    fn round_trips_through_the_windows_clipboard() {
        if std::env::var_os("PERP_TEST_CLIPBOARD").is_none() {
            eprintln!("skipped: set PERP_TEST_CLIPBOARD=1 to use the real clipboard");
            return;
        }
        let hwnd = message_window().unwrap();
        let mut clip = WinClipboard::new(hwnd);
        let before = clip.change_count();
        let data = ClipData::from([
            (ClipFormat::Text, b"line one\nline two".to_vec()),
            (ClipFormat::Html, "<b>Grüße</b>".as_bytes().to_vec()),
            (ClipFormat::Rtf, br"{\rtf1 hi}".to_vec()),
            (ClipFormat::Png, tiny_png()),
        ]);
        clip.write(&data).unwrap();
        assert_ne!(clip.change_count(), before);
        let back = clip.read().unwrap();
        assert_eq!(back[&ClipFormat::Text], data[&ClipFormat::Text]);
        assert_eq!(back[&ClipFormat::Html], data[&ClipFormat::Html]);
        assert_eq!(back[&ClipFormat::Rtf], data[&ClipFormat::Rtf]);
        assert!(back[&ClipFormat::Png].starts_with(b"\x89PNG"));
        // Paint and friends read the DIB that goes with it.
        let _open = OpenClipboardGuard::open(hwnd).unwrap();
        assert_ne!(unsafe { IsClipboardFormatAvailable(CF_DIB) }, 0);
    }
}
