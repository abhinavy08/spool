//! Windows backend: WinEvent hooks report window changes, `RegisterHotKey`
//! provides shortcuts, and `SetWindowPos` with `SWP_ASYNCWINDOWPOS` moves windows
//! without ever blocking on a hung app.
//!
//! Everything is delivered as thread messages to the one thread that runs the
//! message loop, so callbacks need no shared state: a WinEvent hook callback runs on
//! the thread that installed it and simply re-posts the event to that thread.
//!
//! `unsafe` here is the Win32 FFI itself; every call takes plain values or pointers
//! to locals that outlive the call.

mod chrome;
mod doctor;
mod map;

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

use error_stack::Report;
use spool_core::{
    AppId, Display, DisplayId, Event, FocusedWindow, Key, KeyCombo, Modifiers, Pin, Platform, Rect,
    Resize, Scope, WindowId, WindowInfo, WindowKind, WindowMove,
};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_COLOR_DEFAULT, DWMWA_EXTENDED_FRAME_BOUNDS,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentThreadId, INFINITE, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    SendInput, UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_RBUTTON, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PWSTR, w};

use self::chrome::{OverlayWindow, TrayIcon};
use super::PlatformError;
use crate::app::{App, Backend, Flow, Input, ScrollUnavailable, Setup};
use crate::minimap::Rgb;
use crate::scene::{Scene, Slot};
use crate::ui::{FocusBorder, Overlay, Tray};

pub use self::doctor::doctor;

const WM_SPOOL_WINEVENT: u32 = WM_APP + 1;
const WM_SPOOL_DISPLAYS: u32 = WM_APP + 2;
const WM_SPOOL_QUIT: u32 = WM_APP + 3;
/// Sent by the shell to the message window when the tray icon is clicked.
const WM_SPOOL_TRAY: u32 = WM_APP + 4;
/// Posted to the thread: open the tray menu.
const WM_SPOOL_TRAY_CLICK: u32 = WM_APP + 5;
/// Posted to the thread: Explorer restarted, so add the tray icon again.
const WM_SPOOL_TRAY_RESET: u32 = WM_APP + 6;
/// Posted to the thread: a click on the overview; `lParam` as in WM_LBUTTONDOWN.
const WM_SPOOL_MAP_CLICK: u32 = WM_APP + 7;
/// Posted to the thread by the keyboard hook: the held modifiers, as
/// [`Modifiers`] bits in `wParam`.
const WM_SPOOL_MODIFIERS: u32 = WM_APP + 8;

/// The WinEvents we listen to, each with its own hook so the system only
/// marshals these (a range hook would forward every name/value change system-wide).
const HOOKED_EVENTS: [u32; 9] = [
    EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MOVESIZEEND,
    EVENT_SYSTEM_MINIMIZESTART,
    EVENT_SYSTEM_MINIMIZEEND,
    EVENT_OBJECT_SHOW,
    EVENT_OBJECT_HIDE,
    EVENT_OBJECT_DESTROY,
    EVENT_OBJECT_CLOAKED,
    EVENT_OBJECT_UNCLOAKED,
];

pub fn run(setup: Setup) -> Result<(), Report<PlatformError>> {
    // Physical pixels everywhere, so frames mean the same thing on every monitor.
    // SAFETY: process-wide setting, called before any window exists.
    unsafe { _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    // SAFETY: plain query.
    let thread = unsafe { GetCurrentThreadId() };
    ctrlc::set_handler(move || {
        // SAFETY: posting to a thread id is allowed from any thread.
        unsafe { _ = PostThreadMessageW(thread, WM_SPOOL_QUIT, WPARAM(0), LPARAM(0)) };
    })
    .map_err(|_| PlatformError::System)?;

    let _hooks = Hooks::install();
    let message_window = MessageWindow::create();
    let backend = WinBackend {
        message_window: message_window.0,
        ..WinBackend::default()
    };
    let config_watch = setup.config_path.as_deref().and_then(ConfigWatch::new);
    let mut app = App::new(backend, setup);
    app.start(Instant::now());
    tracing::info!("running; Ctrl-C (or ctrl+alt+shift+q) restores all windows and quits");

    loop {
        let timeout = app.next_wakeup().map_or(INFINITE, |t| {
            u32::try_from(t.saturating_duration_since(Instant::now()).as_millis())
                .unwrap_or(INFINITE - 1)
        });
        let handles: Vec<HANDLE> = config_watch.iter().map(|w| w.0).collect();
        // SAFETY: the handles stay open for the call; wakes on any queued
        // message too.
        let woke = unsafe {
            MsgWaitForMultipleObjectsEx(Some(&handles), timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };

        let mut inputs = Vec::new();
        if let Some(watch) = config_watch.as_ref().filter(|_| woke == WAIT_OBJECT_0) {
            watch.rearm();
            inputs.push(Input::ConfigTouched);
        }
        let mut msg = MSG::default();
        // SAFETY: `msg` is a valid out-pointer; drains the whole queue in one go.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            match msg.message {
                WM_QUIT | WM_SPOOL_QUIT => {
                    app.shutdown();
                    return Ok(());
                }
                WM_HOTKEY => {
                    let combo = i32::try_from(msg.wParam.0)
                        .ok()
                        .and_then(|id| app.backend_mut().hotkeys.get(&id));
                    if let Some(combo) = combo {
                        inputs.push(Input::Hotkey(*combo));
                    }
                }
                WM_SPOOL_WINEVENT => {
                    let event = u32::try_from(msg.wParam.0).unwrap_or(0);
                    if let Some(input) = translate(event, HWND(msg.lParam.0 as *mut c_void)) {
                        inputs.push(input);
                    }
                }
                WM_SPOOL_DISPLAYS => inputs.push(Input::Event(Event::DisplaysChanged)),
                WM_SPOOL_TRAY_CLICK => {
                    if let Some(command) = app.backend_mut().tray.as_ref().and_then(TrayIcon::pick)
                    {
                        inputs.push(Input::Command(command));
                    }
                    // The menu's modal loop dropped any thread messages posted
                    // while it was open: catch up on what may have changed.
                    inputs.push(Input::Event(Event::WindowsChanged(Scope::All)));
                    inputs.push(Input::Event(Event::FocusChanged));
                }
                WM_SPOOL_MAP_CLICK => {
                    let at = map::click_point(msg.lParam);
                    let slot = Slot::ALL.into_iter().find(|s| s.index() == msg.wParam.0);
                    let picked = slot
                        .and_then(|slot| app.backend_mut().scenes.get(&slot))
                        .and_then(|(_, scene)| scene.hit(at));
                    if let Some(window) = picked {
                        inputs.push(Input::Pick(window));
                    }
                }
                WM_SPOOL_TRAY_RESET => {
                    if let Some(tray) = &app.backend_mut().tray {
                        tray.readd();
                    }
                }
                WM_SPOOL_MODIFIERS => {
                    let bits = u8::try_from(msg.wParam.0).unwrap_or(0);
                    inputs.push(Input::Modifiers(Modifiers::from_bits_truncate(bits)));
                }
                _ => {
                    // SAFETY: standard dispatch of a message we just removed.
                    unsafe {
                        _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        if app.handle(inputs, Instant::now()) == Flow::Quit {
            app.shutdown();
            return Ok(());
        }
    }
}

pub fn list() -> Result<String, Report<PlatformError>> {
    // SAFETY: as in `run`.
    unsafe { _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    Ok(crate::app::describe(&mut WinBackend::default()))
}

pub fn restore() -> Result<usize, Report<PlatformError>> {
    // SAFETY: as in `run`.
    unsafe { _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    Ok(crate::app::rescue(&mut WinBackend::default()))
}

fn translate(event: u32, hwnd: HWND) -> Option<Input> {
    let id = window_id(hwnd);
    let event = match event {
        EVENT_SYSTEM_FOREGROUND => Event::FocusChanged,
        EVENT_SYSTEM_MOVESIZEEND => Event::WindowGeometryChanged(id),
        EVENT_SYSTEM_MINIMIZESTART
        | EVENT_OBJECT_HIDE
        | EVENT_OBJECT_DESTROY
        | EVENT_OBJECT_CLOAKED => Event::WindowGone(id),
        EVENT_SYSTEM_MINIMIZEEND | EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED => {
            Event::WindowsChanged(Scope::App(AppId(u64::from(process_id(hwnd)?))))
        }
        _ => return None,
    };
    Some(Input::Event(event))
}

struct Hooks(Vec<HWINEVENTHOOK>);

impl Hooks {
    fn install() -> Hooks {
        let hooks = HOOKED_EVENTS
            .iter()
            .map(|&event| {
                // SAFETY: out-of-context hook; the callback runs on this thread's message loop.
                unsafe {
                    SetWinEventHook(
                        event,
                        event,
                        None,
                        Some(win_event),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    )
                }
            })
            .filter(|hook| !hook.is_invalid())
            .collect();
        Hooks(hooks)
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        // SAFETY: each hook was installed by `install`.
        self.0
            .iter()
            .for_each(|&hook| unsafe { _ = UnhookWinEvent(hook) });
    }
}

unsafe extern "system" fn win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only whole top-level windows, not their caret, scrollbars or children.
    // SAFETY: plain queries on a window handle (possibly already gone: they then fail).
    let top_level = unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd;
    if object != OBJID_WINDOW.0 || child != 0 || hwnd.is_invalid() || !top_level {
        return;
    }
    // Pointer → integer for the message's LPARAM; turned back into an HWND on receipt.
    let lparam = LPARAM(hwnd.0 as isize);
    // SAFETY: posting to our own thread.
    unsafe {
        _ = PostThreadMessageW(
            GetCurrentThreadId(),
            WM_SPOOL_WINEVENT,
            WPARAM(usize::try_from(event).unwrap_or(0)),
            lparam,
        )
    };
}

/// A change notification on the config's folder: signalled when a file there
/// is written or renamed into place (how editors save). Waited on with the
/// message queue, so it costs nothing while nothing changes.
struct ConfigWatch(HANDLE);

impl ConfigWatch {
    fn new(path: &std::path::Path) -> Option<ConfigWatch> {
        use std::os::windows::ffi::OsStrExt as _;
        let dir = path.parent()?;
        std::fs::create_dir_all(dir).ok()?;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call.
        let handle = unsafe {
            FindFirstChangeNotificationW(
                windows::core::PCWSTR(wide.as_ptr()),
                false,
                FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME,
            )
        }
        .ok()?;
        Some(ConfigWatch(handle))
    }

    /// Waits for the next change.
    fn rearm(&self) {
        // SAFETY: our own live change handle.
        _ = unsafe { FindNextChangeNotification(self.0) };
    }
}

impl Drop for ConfigWatch {
    fn drop(&mut self) {
        // SAFETY: our own change handle, closed once.
        _ = unsafe { FindCloseChangeNotification(self.0) };
    }
}

/// A hidden top-level window: the only way to hear WM_DISPLAYCHANGE and work-area
/// changes (taskbar moved), which are broadcast to top-level windows only. It
/// also owns the tray icon and receives its clicks.
struct MessageWindow(Option<HWND>);

impl MessageWindow {
    fn create() -> MessageWindow {
        // SAFETY: registering a class with a static name and a plain wndproc.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None).ok();
            let class = WNDCLASSW {
                lpfnWndProc: Some(message_wndproc),
                hInstance: instance.map(Into::into).unwrap_or_default(),
                lpszClassName: w!("SpoolMessages"),
                ..Default::default()
            };
            RegisterClassW(&class);
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("SpoolMessages"),
                w!("Spool"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                instance.map(Into::into),
                None,
            )
            .ok()
        };
        MessageWindow(hwnd)
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        if let Some(hwnd) = self.0 {
            // SAFETY: created by us on this thread.
            unsafe { _ = DestroyWindow(hwnd) };
        }
    }
}

unsafe extern "system" fn message_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let work_area_changed =
        msg == WM_SETTINGCHANGE && usize::try_from(SPI_SETWORKAREA.0).is_ok_and(|v| v == wparam.0);
    // The shell puts the mouse message in the low word of lParam.
    let mouse = u32::try_from(lparam.0 & 0xFFFF).unwrap_or(0);
    let clicked = msg == WM_SPOOL_TRAY && (mouse == WM_LBUTTONUP || mouse == WM_RBUTTONUP);
    // SAFETY: a plain string registration; the same id comes back every time.
    let taskbar_created =
        msg >= 0xC000 && msg == unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let post = match msg {
        WM_DISPLAYCHANGE => Some(WM_SPOOL_DISPLAYS),
        _ if work_area_changed => Some(WM_SPOOL_DISPLAYS),
        _ if clicked => Some(WM_SPOOL_TRAY_CLICK),
        _ if taskbar_created => Some(WM_SPOOL_TRAY_RESET),
        _ => None,
    };
    if let Some(message) = post {
        // SAFETY: posting to our own thread.
        unsafe { _ = PostThreadMessageW(GetCurrentThreadId(), message, WPARAM(0), LPARAM(0)) };
    }
    // SAFETY: default handling for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[derive(Default)]
struct WinBackend {
    hotkeys: HashMap<i32, KeyCombo>,
    exe_names: HashMap<u32, String>,
    /// Owns the tray icon; `None` for one-shot commands like `spool list`.
    message_window: Option<HWND>,
    tray: Option<TrayIcon>,
    overlay: Option<OverlayWindow>,
    /// Spool's panels, made on first use, and what each shows (to find the
    /// window under a click).
    scenes: HashMap<Slot, (map::SceneWindow, Scene)>,
    /// The window whose native border is coloured as the active one.
    bordered: Option<WindowId>,
    /// Watches the modifier keys while the hint bar is on.
    modifier_hook: Option<ModifierHook>,
}

/// A low-level keyboard hook that posts [`WM_SPOOL_MODIFIERS`] whenever a
/// modifier key goes down or up. It runs on this thread (through its message
/// loop) and never swallows a key.
struct ModifierHook(HHOOK);

impl ModifierHook {
    fn install() -> Option<ModifierHook> {
        // SAFETY: a hook procedure in this module, for this process's thread.
        unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok();
            SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(modifier_hook),
                instance.map(Into::into),
                0,
            )
            .ok()
            .map(ModifierHook)
        }
    }
}

impl Drop for ModifierHook {
    fn drop(&mut self) {
        // SAFETY: a hook we installed and haven't removed.
        unsafe { _ = UnhookWindowsHookEx(self.0) };
    }
}

/// Which [`Modifiers`] flag a virtual key is, if it's a modifier.
fn modifier_of(vk: VIRTUAL_KEY) -> Option<Modifiers> {
    match vk {
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL => Some(Modifiers::CTRL),
        VK_MENU | VK_LMENU | VK_RMENU => Some(Modifiers::ALT),
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => Some(Modifiers::SHIFT),
        VK_LWIN | VK_RWIN => Some(Modifiers::SUPER),
        _ => None,
    }
}

unsafe extern "system" fn modifier_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL, lParam points at the event's KBDLLHOOKSTRUCT.
        let info = unsafe { (lparam.0 as *const KBDLLHOOKSTRUCT).as_ref() };
        let changed = info
            .and_then(|i| u16::try_from(i.vkCode).ok())
            .and_then(|vk| modifier_of(VIRTUAL_KEY(vk)));
        if let Some(changed) = changed {
            // The key state doesn't include this event yet: add or take it.
            let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0;
            let mut held = [
                (VK_CONTROL, Modifiers::CTRL),
                (VK_MENU, Modifiers::ALT),
                (VK_SHIFT, Modifiers::SHIFT),
                (VK_LWIN, Modifiers::SUPER),
                (VK_RWIN, Modifiers::SUPER),
            ]
            .into_iter()
            .filter(|(vk, _)| down(*vk))
            .fold(Modifiers::empty(), |acc, (_, m)| acc | m);
            let pressed = matches!(
                u32::try_from(wparam.0).unwrap_or(0),
                WM_KEYDOWN | WM_SYSKEYDOWN
            );
            held.set(changed, pressed);
            // SAFETY: posting to our own thread, which runs this hook.
            unsafe {
                _ = PostThreadMessageW(
                    windows::Win32::System::Threading::GetCurrentThreadId(),
                    WM_SPOOL_MODIFIERS,
                    WPARAM(usize::from(held.bits())),
                    LPARAM(0),
                );
            }
        }
    }
    // SAFETY: passing the event on, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

impl WinBackend {
    fn exe_name(&mut self, pid: u32) -> String {
        self.exe_names
            .entry(pid)
            .or_insert_with(|| {
                // SAFETY: the handle is closed below; the buffer outlives the call.
                unsafe {
                    let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                    else {
                        return String::new();
                    };
                    let mut buf = [0u16; 1024];
                    let mut len = u32::try_from(buf.len()).unwrap_or(0);
                    let ok = QueryFullProcessImageNameW(
                        process,
                        PROCESS_NAME_WIN32,
                        PWSTR(buf.as_mut_ptr()),
                        &mut len,
                    );
                    _ = CloseHandle(process);
                    let len = usize::try_from(len).unwrap_or(0).min(buf.len());
                    let path = if ok.is_ok() {
                        String::from_utf16_lossy(&buf[..len])
                    } else {
                        String::new()
                    };
                    path.rsplit('\\').next().unwrap_or_default().to_owned()
                }
            })
            .clone()
    }
}

impl Platform for WinBackend {
    fn displays(&mut self) -> Vec<Display> {
        let mut monitors: Vec<HMONITOR> = Vec::new();
        // SAFETY: the callback only pushes into `monitors`, which outlives the call.
        unsafe {
            _ = EnumDisplayMonitors(
                None,
                None,
                Some(collect_monitor),
                LPARAM(&raw mut monitors as isize),
            );
        }
        let mut displays: Vec<(bool, Display)> = monitors
            .into_iter()
            .filter_map(|monitor| {
                let mut info = MONITORINFO {
                    cbSize: size32::<MONITORINFO>(),
                    ..Default::default()
                };
                // SAFETY: cbSize set; `info` outlives the call.
                unsafe { GetMonitorInfoW(monitor, &mut info) }
                    .as_bool()
                    .then(|| {
                        let primary = info.dwFlags & MONITORINFOF_PRIMARY != 0;
                        let id = DisplayId(monitor.0 as usize as u64);
                        (
                            primary,
                            Display {
                                id,
                                frame: rect(info.rcMonitor),
                                area: rect(info.rcWork),
                            },
                        )
                    })
            })
            .collect();
        displays.sort_by_key(|(primary, _)| !primary);
        displays.into_iter().map(|(_, d)| d).collect()
    }

    fn windows(&mut self, scope: Scope) -> Vec<WindowInfo> {
        let mut handles: Vec<HWND> = Vec::new();
        // SAFETY: the callback only pushes into `handles`, which outlives the call.
        unsafe { _ = EnumWindows(Some(collect_window), LPARAM(&raw mut handles as isize)) };
        let own = std::process::id();
        handles
            .into_iter()
            .filter(|&hwnd| is_tileable(hwnd))
            .filter_map(|hwnd| {
                let pid = process_id(hwnd)?;
                let in_scope = scope == Scope::All || scope == Scope::App(AppId(u64::from(pid)));
                (pid != own && in_scope).then_some((hwnd, pid))
            })
            .filter_map(|(hwnd, pid)| {
                Some(WindowInfo {
                    id: window_id(hwnd),
                    app: AppId(u64::from(pid)),
                    app_label: crate::ui::app_title(&self.exe_name(pid)),
                    app_name: self.exe_name(pid),
                    frame: visible_frame(hwnd)?,
                    kind: if is_topmost(hwnd) {
                        WindowKind::Dialog
                    } else {
                        WindowKind::Normal
                    },
                })
            })
            .collect()
    }

    fn focused_window(&mut self) -> Option<FocusedWindow> {
        // SAFETY: plain query.
        let hwnd = unsafe { GetForegroundWindow() };
        let pid = process_id(hwnd)?;
        Some(FocusedWindow {
            window: window_id(hwnd),
            app: AppId(u64::from(pid)),
        })
    }

    fn frame(&mut self, window: WindowId) -> Option<Rect> {
        visible_frame(hwnd(window))
    }

    fn set_frames(&mut self, moves: &[WindowMove]) {
        for m in moves {
            let hwnd = hwnd(m.window);
            // SAFETY: plain calls on a window handle; failures (window gone, elevated
            // process) are ignored, and the verify pass notices the mismatch.
            unsafe {
                if IsZoomed(hwnd).as_bool() {
                    _ = ShowWindow(hwnd, SW_RESTORE);
                }
                // Our frames are the visible bounds; the window rect also has the
                // invisible resize borders Windows 10+ draws outside them.
                let (outer, visible) = (window_rect(hwnd), visible_frame(hwnd));
                let (left, top, right, bottom) = match (outer, visible) {
                    (Some(o), Some(v)) => (
                        v.x - o.x,
                        v.y - o.y,
                        o.max_x() - v.max_x(),
                        o.max_y() - v.max_y(),
                    ),
                    _ => (0.0, 0.0, 0.0, 0.0),
                };
                let f = m.frame;
                let mut flags =
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
                if m.resize == Resize::Keep {
                    flags |= SWP_NOSIZE;
                }
                _ = SetWindowPos(
                    hwnd,
                    None,
                    px(f.x - left),
                    px(f.y - top),
                    px(f.width + left + right),
                    px(f.height + top + bottom),
                    flags,
                );
            }
        }
    }

    fn focus(&mut self, window: WindowId) {
        let hwnd = hwnd(window);
        // SAFETY: plain calls; SendInput gets a local array.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                _ = ShowWindow(hwnd, SW_RESTORE);
            }
            if !SetForegroundWindow(hwnd).as_bool() {
                // Windows only lets the app with the last input take the foreground; a
                // synthetic Alt press makes that us.
                let key = |flags| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_MENU,
                            dwFlags: flags,
                            ..Default::default()
                        },
                    },
                };
                SendInput(
                    &[key(Default::default()), key(KEYEVENTF_KEYUP)],
                    i32::try_from(size_of::<INPUT>()).unwrap_or(i32::MAX),
                );
                _ = SetForegroundWindow(hwnd);
            }
        }
    }

    fn display_name(&mut self, display: DisplayId) -> String {
        // The display id is the HMONITOR (see `displays`).
        let monitor = HMONITOR(display.0 as usize as *mut c_void);
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: size32::<MONITORINFOEXW>(),
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: cbSize says the buffer is the larger MONITORINFOEXW, which
        // starts with a MONITORINFO, so the pointer cast is what the API expects.
        if !unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()) }.as_bool() {
            return String::new();
        }
        let device = wide_to_string(&info.szDevice);
        let mut adapter = DISPLAY_DEVICEW {
            cb: size32::<DISPLAY_DEVICEW>(),
            ..Default::default()
        };
        // SAFETY: `info.szDevice` is NUL-terminated and `adapter` has its size set;
        // both outlive the call. Device 0 of a display is its monitor.
        let found = unsafe {
            EnumDisplayDevicesW(
                windows::core::PCWSTR(info.szDevice.as_ptr()),
                0,
                &mut adapter,
                0,
            )
        }
        .as_bool();
        let friendly = if found {
            wide_to_string(&adapter.DeviceString)
        } else {
            String::new()
        };
        format!("{friendly} {device}").trim().to_owned()
    }

    fn pin(&mut self, window: WindowId, pin: Pin) {
        let after = match pin {
            Pin::On => HWND_TOPMOST,
            Pin::Off => HWND_NOTOPMOST,
        };
        // SAFETY: changes only the window's z-order (no move, size or focus);
        // a stale handle fails harmlessly.
        if let Err(e) = unsafe {
            SetWindowPos(
                hwnd(window),
                Some(after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        } {
            tracing::warn!(?window, ?pin, "couldn't change keep-on-top: {e}");
        }
    }

    fn close(&mut self, window: WindowId) {
        // SAFETY: posting a message to a window handle; a stale handle fails
        // harmlessly. WM_CLOSE is what the title bar's close button sends.
        if let Err(e) = unsafe { PostMessageW(Some(hwnd(window)), WM_CLOSE, WPARAM(0), LPARAM(0)) }
        {
            tracing::warn!(?window, "couldn't ask the window to close: {e}");
        }
    }

    fn mouse_button_down(&mut self) -> bool {
        // SAFETY: plain query; the high bit means "down".
        let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0;
        down(VK_LBUTTON) || down(VK_RBUTTON)
    }
}

impl Backend for WinBackend {
    fn bind_keys(&mut self, combos: &[KeyCombo]) -> Vec<KeyCombo> {
        // SAFETY: ids were registered by us on this thread.
        self.hotkeys
            .drain()
            .for_each(|(id, _)| unsafe { _ = UnregisterHotKey(None, id) });
        let mut refused = Vec::new();
        for (id, combo) in (1i32..).zip(combos) {
            // SAFETY: thread hotkey (no window); WM_HOTKEY arrives in our message loop.
            let ok = unsafe {
                RegisterHotKey(
                    None,
                    id,
                    hotkey_modifiers(combo.modifiers),
                    virtual_key(combo.key),
                )
            };
            match ok {
                Ok(()) => _ = self.hotkeys.insert(id, *combo),
                Err(_) => refused.push(*combo),
            }
        }
        refused
    }

    fn set_scroll_modifiers(
        &mut self,
        modifiers: Option<Modifiers>,
    ) -> Result<(), ScrollUnavailable> {
        match modifiers {
            Some(_) => Err(ScrollUnavailable::NotSupported(
                "not implemented on Windows yet",
            )),
            None => Ok(()),
        }
    }

    fn watch_modifiers(&mut self, on: bool) -> Result<(), &'static str> {
        self.modifier_hook = None;
        if on {
            let hook = ModifierHook::install();
            self.modifier_hook = Some(hook.ok_or("Windows refused the keyboard hook")?);
        }
        Ok(())
    }

    fn show_overlay(&mut self, overlay: &Overlay) {
        self.overlay
            .get_or_insert_with(OverlayWindow::new)
            .show(overlay);
    }

    fn hide_overlay(&mut self) {
        if let Some(window) = &self.overlay {
            window.hide();
        }
    }

    fn window_title(&mut self, window: WindowId) -> Option<String> {
        let hwnd = hwnd(window);
        // SAFETY: plain queries; the buffer is sized from the length asked for
        // first, and a stale handle just reads as empty.
        let text = unsafe {
            let len = usize::try_from(GetWindowTextLengthW(hwnd)).ok()?;
            let mut text = vec![0u16; len + 1];
            let copied = usize::try_from(GetWindowTextW(hwnd, &mut text)).ok()?;
            text.truncate(copied);
            text
        };
        (!text.is_empty()).then(|| String::from_utf16_lossy(&text))
    }

    fn show_scene(&mut self, slot: Slot, scene: &Scene) {
        let (window, shown) = self
            .scenes
            .entry(slot)
            .or_insert_with(|| (map::SceneWindow::new(slot), scene.clone()));
        window.show(scene);
        shown.clone_from(scene);
    }

    fn hide_scene(&mut self, slot: Slot) {
        if let Some((window, _)) = self.scenes.get(&slot) {
            window.hide();
        }
    }

    /// Windows 11 colours a window's own border (DWMWA_BORDER_COLOR), which
    /// follows the window by itself. Windows 10 refuses it: no border there.
    fn set_focus_border(&mut self, border: Option<FocusBorder>) {
        let paint = |window: WindowId, color: u32| {
            let size = u32::try_from(size_of::<u32>()).unwrap_or(4);
            // SAFETY: `color` lives across the call and `size` is its size; a
            // stale handle or an older Windows just returns an error.
            unsafe {
                DwmSetWindowAttribute(
                    hwnd(window),
                    DWMWA_BORDER_COLOR,
                    (&raw const color).cast(),
                    size,
                )
            }
        };
        let wanted = border.map(|b| b.window);
        if let Some(old) = self.bordered.filter(|&old| Some(old) != wanted) {
            _ = paint(old, DWMWA_COLOR_DEFAULT);
        }
        if let Some(border) = border {
            let Rgb(r, g, b) = border.color;
            // COLORREF: 0x00BBGGRR.
            let color = u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16;
            if let Err(e) = paint(border.window, color) {
                tracing::debug!("no native border colour (Windows 10?): {e}");
            }
        }
        self.bordered = wanted;
    }

    fn ui_scale(&self) -> f64 {
        // SAFETY: plain query; DPI awareness is set at start-up.
        f64::from(unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }) / 96.0
    }

    fn set_tray(&mut self, tray: &Tray) {
        let Some(hwnd) = self.message_window else {
            return;
        };
        self.tray
            .get_or_insert_with(|| TrayIcon::new(hwnd))
            .set(tray);
    }
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    // SAFETY: lparam is the Vec passed by `windows`, alive for the enumeration.
    if let Some(handles) = unsafe { (lparam.0 as *mut Vec<HWND>).as_mut() } {
        handles.push(hwnd);
    }
    true.into()
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> windows::core::BOOL {
    // SAFETY: lparam is the Vec passed by `displays`, alive for the enumeration.
    if let Some(monitors) = unsafe { (lparam.0 as *mut Vec<HMONITOR>).as_mut() } {
        monitors.push(monitor);
    }
    true.into()
}

/// A normal app window: visible, top-level, unowned, resizable, not a tool window,
/// not minimised, not cloaked (on another virtual desktop or a suspended UWP app).
fn is_tileable(hwnd: HWND) -> bool {
    // SAFETY: plain queries; a stale handle just fails them.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
            || GetAncestor(hwnd, GA_ROOT) != hwnd
        {
            return false;
        }
        if GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid()) {
            return false;
        }
        let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE).cast_unsigned());
        let ex = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE).cast_unsigned());
        if !style.contains(WS_CAPTION) || !style.contains(WS_THICKFRAME) {
            return false;
        }
        if ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_NOACTIVATE) {
            return false;
        }
        let mut cloaked: u32 = 0;
        let cloak_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size32::<u32>(),
        );
        cloak_ok.is_ok() && cloaked == 0 && GetWindowTextLengthW(hwnd) > 0
    }
}

/// Always on top: picture-in-picture, call controls, floating panels.
fn is_topmost(hwnd: HWND) -> bool {
    // SAFETY: a plain query; a stale handle just reads 0.
    let ex = WINDOW_EX_STYLE(unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) }.cast_unsigned());
    ex.contains(WS_EX_TOPMOST)
}

fn visible_frame(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: `r` outlives the call and has the size we pass.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast(),
            size32::<RECT>(),
        )
    }
    .ok()
    .map(|()| rect(r))
    .or_else(|| window_rect(hwnd))
}

fn window_rect(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: `r` outlives the call.
    unsafe { GetWindowRect(hwnd, &mut r) }
        .ok()
        .map(|()| rect(r))
}

fn process_id(hwnd: HWND) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: valid out-pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

// HWNDs are pointer-sized handles, not pointers to memory; the `as` casts below
// only move that value between the handle type and our integer id.
fn window_id(hwnd: HWND) -> WindowId {
    WindowId(hwnd.0 as usize as u64)
}

fn hwnd(id: WindowId) -> HWND {
    HWND(id.0 as usize as *mut c_void)
}

fn rect(r: RECT) -> Rect {
    Rect::new(
        f64::from(r.left),
        f64::from(r.top),
        f64::from(r.right - r.left),
        f64::from(r.bottom - r.top),
    )
}

/// Window messages carry pointers and handles in pointer-sized integers (LPARAM),
/// and handles are opaque pointer-sized values: the `as` casts between them in
/// this file only move that value between representations, as Win32 requires.
/// A NUL-terminated UTF-16 buffer as a String.
fn wide_to_string(wide: &[u16]) -> String {
    let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..len])
}

fn size32<T>() -> u32 {
    u32::try_from(size_of::<T>()).unwrap_or(u32::MAX)
}

/// Frames are rounded to whole pixels by the layout, and screens are far smaller
/// than i32::MAX, so this saturating cast never loses anything real.
fn px(v: f64) -> i32 {
    v.round() as i32
}

fn hotkey_modifiers(m: Modifiers) -> HOT_KEY_MODIFIERS {
    [
        (Modifiers::CTRL, MOD_CONTROL),
        (Modifiers::ALT, MOD_ALT),
        (Modifiers::SHIFT, MOD_SHIFT),
        (Modifiers::SUPER, MOD_WIN),
    ]
    .into_iter()
    .filter(|(flag, _)| m.contains(*flag))
    .fold(MOD_NOREPEAT, |acc, (_, bit)| acc | bit)
}

/// Win32 virtual-key codes (US layout for the punctuation keys).
fn virtual_key(key: Key) -> u32 {
    use Key::*;
    let letter = |c: u8| u32::from(c);
    match key {
        A => letter(b'A'),
        B => letter(b'B'),
        C => letter(b'C'),
        D => letter(b'D'),
        E => letter(b'E'),
        F => letter(b'F'),
        G => letter(b'G'),
        H => letter(b'H'),
        I => letter(b'I'),
        J => letter(b'J'),
        K => letter(b'K'),
        L => letter(b'L'),
        M => letter(b'M'),
        N => letter(b'N'),
        O => letter(b'O'),
        P => letter(b'P'),
        Q => letter(b'Q'),
        R => letter(b'R'),
        S => letter(b'S'),
        T => letter(b'T'),
        U => letter(b'U'),
        V => letter(b'V'),
        W => letter(b'W'),
        X => letter(b'X'),
        Y => letter(b'Y'),
        Z => letter(b'Z'),
        Num0 => letter(b'0'),
        Num1 => letter(b'1'),
        Num2 => letter(b'2'),
        Num3 => letter(b'3'),
        Num4 => letter(b'4'),
        Num5 => letter(b'5'),
        Num6 => letter(b'6'),
        Num7 => letter(b'7'),
        Num8 => letter(b'8'),
        Num9 => letter(b'9'),
        Minus => 0xBD,
        Equal => 0xBB,
        LeftBracket => 0xDB,
        RightBracket => 0xDD,
        Backslash => 0xDC,
        Semicolon => 0xBA,
        Quote => 0xDE,
        Comma => 0xBC,
        Period => 0xBE,
        Slash => 0xBF,
        Grave => 0xC0,
        Return => 0x0D,
        Tab => 0x09,
        Space => 0x20,
        Backspace => 0x08,
        Delete => 0x2E,
        Escape => 0x1B,
        Home => 0x24,
        End => 0x23,
        PageUp => 0x21,
        PageDown => 0x22,
        Left => 0x25,
        Up => 0x26,
        Right => 0x27,
        Down => 0x28,
        F1 => 0x70,
        F2 => 0x71,
        F3 => 0x72,
        F4 => 0x73,
        F5 => 0x74,
        F6 => 0x75,
        F7 => 0x76,
        F8 => 0x77,
        F9 => 0x78,
        F10 => 0x79,
        F11 => 0x7A,
        F12 => 0x7B,
    }
}
