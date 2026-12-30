//! Linux backend for X11. Spool does not replace the window manager: it asks the
//! running EWMH-compliant WM (KWin, Xfwm, Openbox, Mutter on X11, ...) to move and
//! focus windows through `_NET_MOVERESIZE_WINDOW` and `_NET_ACTIVE_WINDOW`.
//!
//! Wayland is not supported: by design a Wayland client cannot move other apps'
//! windows. On Wayland, use a scrolling compositor such as niri.

mod border;
mod chrome;
mod doctor;
mod map;

use std::collections::{HashMap, HashSet};
use std::mem;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Instant;

use error_stack::{Report, ResultExt};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use spool_core::{
    AppId, Display, DisplayId, Event, FocusedWindow, Key, KeyCombo, Modifiers, Pin, Platform,
    Point, Rect, Resize, Scope, WindowId, WindowInfo, WindowKind, WindowMove,
};
use x11rb::connection::Connection;
use x11rb::protocol::Event as XEvent;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ButtonIndex, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _,
    EventMask, GrabMode, KeyButMask, ModMask, Window,
};
use x11rb::rust_connection::RustConnection;

use self::chrome::{OverlayWindow, Picks, TrayIcon};
use super::PlatformError;
use crate::app::{App, Backend, Flow, Input, ScrollUnavailable, Setup};
use crate::scene::{Scene, Slot};
use crate::ui::{FocusBorder, Overlay, Tray};

pub use self::doctor::doctor;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST,
        _NET_ACTIVE_WINDOW,
        _NET_CLOSE_WINDOW,
        _NET_CURRENT_DESKTOP,
        _NET_WORKAREA,
        _NET_WM_DESKTOP,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_MODAL,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_NORMAL,
        _NET_FRAME_EXTENTS,
        _NET_MOVERESIZE_WINDOW,
        _NET_SUPPORTED,
        _NET_SUPPORTING_WM_CHECK,
        _NET_WM_NAME,
        UTF8_STRING,
    }
}

/// Pixels per wheel click when scrolling the strip.
const WHEEL_STEP: f64 = 80.0;
/// Caps Lock and Num Lock: a grab must also be made with each of them held.
const LOCK_VARIANTS: [u16; 4] = [0, 0x02, 0x10, 0x12];

/// Wayland sessions can't be driven, even through XWayland (which only sees
/// X11 apps): say so up front rather than half-working.
fn require_x11() -> Result<(), Report<PlatformError>> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v.eq_ignore_ascii_case("wayland"));
    if wayland {
        Err(Report::new(PlatformError::Wayland))
    } else {
        Ok(())
    }
}

pub fn run(setup: Setup) -> Result<(), Report<PlatformError>> {
    require_x11()?;
    let (quit_rx, quit_tx) = rustix::pipe::pipe().change_context(PlatformError::System)?;
    ctrlc::set_handler(move || _ = rustix::io::write(&quit_tx, &[1]))
        .change_context(PlatformError::System)?;
    let (wake_rx, wake_tx) = rustix::pipe::pipe().change_context(PlatformError::System)?;
    let (commands_tx, commands) = mpsc::channel();

    let config_watch = setup.config_path.as_deref().and_then(watch_config);
    let mut backend = X11Backend::connect()?;
    backend.listen_on_root()?;
    backend.picks = Some(Picks {
        commands: commands_tx,
        wake: Arc::new(wake_tx),
    });
    let mut app = App::new(backend, setup);
    app.start(Instant::now());
    tracing::info!("running; Ctrl-C (or ctrl+alt+shift+q) restores all windows and quits");

    let mut config_touched = false;
    loop {
        let mut inputs: Vec<Input> = commands.try_iter().map(Input::Command).collect();
        if mem::take(&mut config_touched) {
            inputs.push(Input::ConfigTouched);
        }
        // Drain what x11rb already buffered before sleeping on the socket.
        loop {
            match app.backend_mut().conn.poll_for_event() {
                Ok(Some(event)) => app.backend_mut().translate(event, &mut inputs),
                Ok(None) => break,
                Err(e) => return Err(Report::new(e).change_context(PlatformError::System)),
            }
        }
        let now = Instant::now();
        let pass = !inputs.is_empty() || app.wakeup_due(now);
        if pass && app.guarded(|app| app.handle(inputs, now)) == Flow::Quit {
            app.shutdown();
            return Ok(());
        }
        _ = app.backend_mut().conn.flush();

        let timeout = app.next_wakeup().map(|t| {
            let d = t.saturating_duration_since(Instant::now());
            Timespec {
                tv_sec: i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(d.subsec_nanos()),
            }
        });
        let backend = app.backend_mut();
        let mut fds = vec![
            PollFd::new(backend.conn.stream(), PollFlags::IN),
            PollFd::new(&quit_rx, PollFlags::IN),
            PollFd::new(&wake_rx, PollFlags::IN),
        ];
        if let Some(watch) = &config_watch {
            fds.push(PollFd::new(watch, PollFlags::IN));
        }
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(Report::new(e).change_context(PlatformError::System)),
        }
        if !fds[1].revents().is_empty() {
            app.shutdown();
            return Ok(());
        }
        if !fds[2].revents().is_empty() {
            drain(&wake_rx);
        }
        if fds.get(3).is_some_and(|fd| !fd.revents().is_empty())
            && let Some(watch) = &config_watch
        {
            drain(watch);
            config_touched = true;
        }
    }
}

/// An inotify descriptor that turns readable when anything in the config's
/// folder is written, created or renamed into place (how editors save).
/// Part of the poll loop, so it costs nothing while nothing changes.
fn watch_config(path: &std::path::Path) -> Option<OwnedFd> {
    use rustix::fs::inotify;
    let dir = path.parent()?;
    std::fs::create_dir_all(dir).ok()?;
    let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).ok()?;
    let events = inotify::WatchFlags::CLOSE_WRITE
        | inotify::WatchFlags::MOVED_TO
        | inotify::WatchFlags::CREATE;
    inotify::add_watch(&fd, dir, events).ok()?;
    Some(fd)
}

/// Empties the wake pipe (the commands themselves come from the channel), or
/// the config watch.
fn drain(pipe: &OwnedFd) {
    // Room for whole inotify events, which can't be read in pieces.
    let mut buffer = [0u8; 4096];
    while rustix::io::read(pipe, &mut buffer).is_ok_and(|n| n == buffer.len()) {}
}

pub fn list() -> Result<String, Report<PlatformError>> {
    require_x11()?;
    let mut backend = X11Backend::connect()?;
    Ok(crate::app::describe(&mut backend))
}

pub fn restore() -> Result<usize, Report<PlatformError>> {
    require_x11()?;
    let mut backend = X11Backend::connect()?;
    let moved = crate::app::rescue(&mut backend);
    _ = backend.conn.flush();
    Ok(moved)
}

struct X11Backend {
    conn: RustConnection,
    root: Window,
    atoms: Atoms,
    /// Client windows whose structure and property changes we listen to.
    watched: HashSet<Window>,
    /// (keycode, modifiers) → combo, for the grabs we hold.
    hotkeys: HashMap<(u8, u16), KeyCombo>,
    scroll_modifiers: Option<u16>,
    fallback_size: (f64, f64),
    /// Where tray picks go; `None` for one-shot commands like `spool list`.
    picks: Option<Picks>,
    tray: Option<TrayIcon>,
    overlay: Option<OverlayWindow>,
    /// Spool's panels, each made on first use.
    scenes: HashMap<Slot, map::SceneWindow>,
    /// Made on first use.
    border: Option<border::BorderWindow>,
}

impl X11Backend {
    fn connect() -> Result<X11Backend, Report<PlatformError>> {
        let (conn, screen) = x11rb::connect(None)
            .change_context(PlatformError::System)
            .attach("is DISPLAY set? Spool needs an X11 session (Wayland can't be driven)")?;
        let s = conn
            .setup()
            .roots
            .get(screen)
            .ok_or(PlatformError::System)?;
        let (root, fallback_size) = (
            s.root,
            (f64::from(s.width_in_pixels), f64::from(s.height_in_pixels)),
        );
        let atoms = Atoms::new(&conn)
            .change_context(PlatformError::System)?
            .reply()
            .change_context(PlatformError::System)?;
        Ok(X11Backend {
            conn,
            root,
            atoms,
            watched: HashSet::new(),
            hotkeys: HashMap::new(),
            scroll_modifiers: None,
            fallback_size,
            picks: None,
            tray: None,
            overlay: None,
            scenes: HashMap::new(),
            border: None,
        })
    }

    fn listen_on_root(&self) -> Result<(), Report<PlatformError>> {
        let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        self.conn
            .change_window_attributes(self.root, &aux)
            .change_context(PlatformError::System)?;
        // Monitor changes; optional, so a server without RandR still works.
        _ = self
            .conn
            .randr_select_input(self.root, randr::NotifyMask::SCREEN_CHANGE);
        self.conn.flush().change_context(PlatformError::System)
    }

    /// Asks for (or stops) XKB's notice of every modifier change: it comes
    /// wherever the keyboard focus is, and only when the modifiers change.
    fn select_modifier_changes(&self, on: bool) -> Result<(), &'static str> {
        let missing = "the X server lacks the XKB extension";
        let reply = self
            .conn
            .xkb_use_extension(1, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .ok_or(missing)?;
        if !reply.supported {
            return Err(missing);
        }
        let parts = if on {
            xkb::StatePart::MODIFIER_STATE
        } else {
            xkb::StatePart::from(0u16)
        };
        let details = xkb::SelectEventsAux::new().state_notify(xkb::SelectEventsAuxStateNotify {
            affect_state: xkb::StatePart::MODIFIER_STATE,
            state_details: parts,
        });
        self.conn
            .xkb_select_events(
                xkb::ID::USE_CORE_KBD.into(),
                xkb::EventType::from(0u16),
                xkb::EventType::from(0u16),
                xkb::MapPart::from(0u16),
                xkb::MapPart::from(0u16),
                &details,
            )
            .ok()
            .and_then(|c| c.check().ok())
            .ok_or("the X server refused to report modifier keys")?;
        _ = self.conn.flush();
        Ok(())
    }

    fn translate(&mut self, event: XEvent, out: &mut Vec<Input>) {
        let a = &self.atoms;
        let event = match event {
            XEvent::XkbStateNotify(e) => {
                let mods = u16::from(e.mods);
                let held = [
                    (ModMask::SHIFT, Modifiers::SHIFT),
                    (ModMask::CONTROL, Modifiers::CTRL),
                    (ModMask::M1, Modifiers::ALT),
                    (ModMask::M4, Modifiers::SUPER),
                ]
                .into_iter()
                .filter(|(mask, _)| mods & u16::from(*mask) != 0)
                .fold(Modifiers::empty(), |acc, (_, m)| acc | m);
                out.push(Input::Modifiers(held));
                return;
            }
            XEvent::PropertyNotify(e) if e.window == self.root => match e.atom {
                atom if atom == a._NET_CLIENT_LIST || atom == a._NET_CURRENT_DESKTOP => {
                    Event::WindowsChanged(Scope::All)
                }
                atom if atom == a._NET_ACTIVE_WINDOW => Event::FocusChanged,
                atom if atom == a._NET_WORKAREA => Event::DisplaysChanged,
                _ => return,
            },
            XEvent::PropertyNotify(e)
                if e.atom == a._NET_WM_STATE || e.atom == a._NET_WM_DESKTOP =>
            {
                Event::WindowsChanged(Scope::All)
            }
            XEvent::ConfigureNotify(e) => {
                Event::WindowGeometryChanged(WindowId(u64::from(e.window)))
            }
            XEvent::UnmapNotify(e) => Event::WindowGone(WindowId(u64::from(e.window))),
            XEvent::DestroyNotify(e) => {
                self.watched.remove(&e.window);
                Event::WindowGone(WindowId(u64::from(e.window)))
            }
            XEvent::RandrScreenChangeNotify(_) => Event::DisplaysChanged,
            XEvent::Expose(e) => {
                if let Some(overlay) = self.overlay.as_ref().filter(|o| o.window() == e.window) {
                    overlay.draw(&self.conn);
                }
                if let Some(panel) = self.scenes.values().find(|p| p.window() == e.window) {
                    panel.draw(&self.conn);
                }
                return;
            }
            XEvent::ButtonPress(e) if self.scenes.values().any(|p| p.window() == e.event) => {
                let at = Point::new(f64::from(e.event_x), f64::from(e.event_y));
                let picked = self
                    .scenes
                    .values()
                    .find(|p| p.window() == e.event)
                    .and_then(|p| p.shown()?.hit(at));
                if let (1, Some(window)) = (e.detail, picked) {
                    out.push(Input::Pick(window));
                }
                return;
            }
            XEvent::KeyPress(e) => {
                if let Some(combo) = self.hotkeys.get(&(e.detail, relevant(e.state))) {
                    out.push(Input::Hotkey(*combo));
                }
                return;
            }
            XEvent::ButtonPress(e) => {
                let delta = match e.detail {
                    4 | 6 => WHEEL_STEP,
                    5 | 7 => -WHEEL_STEP,
                    _ => return,
                };
                Event::Scroll {
                    delta,
                    at: Point::new(f64::from(e.root_x), f64::from(e.root_y)),
                }
            }
            _ => return,
        };
        out.push(Input::Event(event));
    }

    fn prop32(&self, window: Window, property: u32) -> Vec<u32> {
        self.conn
            .get_property(false, window, property, AtomEnum::ANY, 0, 1024)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    fn app_name(&self, window: Window) -> String {
        let class = self
            .conn
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.value)
            .unwrap_or_default();
        // WM_CLASS is "instance\0Class\0"; the class names the app.
        let mut parts = class.split(|&b| b == 0).filter(|p| !p.is_empty());
        let instance = parts.next();
        String::from_utf8_lossy(parts.next().or(instance).unwrap_or_default()).into_owned()
    }

    /// Decorations around the client: (left, right, top, bottom).
    fn extents(&self, window: Window) -> (f64, f64, f64, f64) {
        match self.prop32(window, self.atoms._NET_FRAME_EXTENTS)[..] {
            [l, r, t, b, ..] => (f64::from(l), f64::from(r), f64::from(t), f64::from(b)),
            _ => (0.0, 0.0, 0.0, 0.0),
        }
    }

    /// Fixed-size windows (min size = max size in WM_NORMAL_HINTS) can't be tiled.
    fn is_fixed_size(&self, window: Window) -> bool {
        const MIN_AND_MAX: u32 = (1 << 4) | (1 << 5);
        match self.prop32(window, u32::from(AtomEnum::WM_NORMAL_HINTS))[..] {
            [flags, _, _, _, _, min_w, min_h, max_w, max_h, ..] => {
                flags & MIN_AND_MAX == MIN_AND_MAX && min_w == max_w && min_h == max_h
            }
            _ => false,
        }
    }

    /// Always on top (picture-in-picture, call controls) or modal: floats.
    fn kind(&self, window: Window) -> WindowKind {
        let a = &self.atoms;
        let states = self.prop32(window, a._NET_WM_STATE);
        if states.contains(&a._NET_WM_STATE_ABOVE) || states.contains(&a._NET_WM_STATE_MODAL) {
            WindowKind::Dialog
        } else {
            WindowKind::Normal
        }
    }

    fn is_tileable(&self, window: Window, desktop: Option<u32>) -> bool {
        let a = &self.atoms;
        let types = self.prop32(window, a._NET_WM_WINDOW_TYPE);
        let states = self.prop32(window, a._NET_WM_STATE);
        let on_desktop = match (self.prop32(window, a._NET_WM_DESKTOP).first(), desktop) {
            (Some(&d), Some(current)) => d == current || d == u32::MAX,
            _ => true,
        };
        let transient = !self
            .prop32(window, u32::from(AtomEnum::WM_TRANSIENT_FOR))
            .is_empty();
        (types.is_empty() || types.contains(&a._NET_WM_WINDOW_TYPE_NORMAL))
            && !states.contains(&a._NET_WM_STATE_HIDDEN)
            && !states.contains(&a._NET_WM_STATE_FULLSCREEN)
            && on_desktop
            && !transient
            && !self.is_fixed_size(window)
    }

    fn watch(&mut self, window: Window) {
        if self.watched.insert(window) {
            let mask = EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE;
            _ = self.conn.change_window_attributes(
                window,
                &ChangeWindowAttributesAux::new().event_mask(mask),
            );
        }
    }

    fn client_message(&self, window: Window, kind: u32, data: [u32; 5]) {
        let event = ClientMessageEvent::new(32, window, kind, data);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        _ = self.conn.send_event(false, self.root, mask, event);
    }

    fn work_area(&self) -> Option<Rect> {
        let desktop = self
            .prop32(self.root, self.atoms._NET_CURRENT_DESKTOP)
            .first()
            .copied()
            .unwrap_or(0);
        let all = self.prop32(self.root, self.atoms._NET_WORKAREA);
        let i = usize::try_from(desktop).ok()? * 4;
        match all.get(i..i + 4)? {
            &[x, y, w, h] => Some(Rect::new(
                f64::from(x),
                f64::from(y),
                f64::from(w),
                f64::from(h),
            )),
            _ => None,
        }
    }

    fn keycode_for(&self, key: Key) -> Option<u8> {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let reply = self
            .conn
            .get_keyboard_mapping(min, max - min + 1)
            .ok()?
            .reply()
            .ok()?;
        let per = usize::from(reply.keysyms_per_keycode).max(1);
        let target = keysym(key);
        let index = reply
            .keysyms
            .chunks(per)
            .position(|syms| syms.contains(&target))?;
        min.checked_add(u8::try_from(index).ok()?)
    }
}

impl Platform for X11Backend {
    fn displays(&mut self) -> Vec<Display> {
        let work = self.work_area();
        let clip = |frame: Rect| match work {
            Some(w) => {
                let x = frame.x.max(w.x);
                let y = frame.y.max(w.y);
                let r = Rect::new(
                    x,
                    y,
                    frame.max_x().min(w.max_x()) - x,
                    frame.max_y().min(w.max_y()) - y,
                );
                if r.width > 0.0 && r.height > 0.0 {
                    r
                } else {
                    frame
                }
            }
            None => frame,
        };
        let monitors = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.monitors)
            .unwrap_or_default();
        let mut displays: Vec<(bool, Display)> = monitors
            .iter()
            .map(|m| {
                let frame = Rect::new(
                    f64::from(m.x),
                    f64::from(m.y),
                    f64::from(m.width),
                    f64::from(m.height),
                );
                (
                    m.primary,
                    Display {
                        id: DisplayId(u64::from(m.name)),
                        frame,
                        area: clip(frame),
                    },
                )
            })
            .collect();
        if displays.is_empty() {
            let frame = Rect::new(0.0, 0.0, self.fallback_size.0, self.fallback_size.1);
            displays.push((
                true,
                Display {
                    id: DisplayId(0),
                    frame,
                    area: clip(frame),
                },
            ));
        }
        displays.sort_by_key(|(primary, _)| !primary);
        displays.into_iter().map(|(_, d)| d).collect()
    }

    fn windows(&mut self, scope: Scope) -> Vec<WindowInfo> {
        let desktop = self
            .prop32(self.root, self.atoms._NET_CURRENT_DESKTOP)
            .first()
            .copied();
        let own = std::process::id();
        let mut out = Vec::new();
        for window in self.prop32(self.root, self.atoms._NET_CLIENT_LIST) {
            let pid = self
                .prop32(window, self.atoms._NET_WM_PID)
                .first()
                .copied()
                .unwrap_or(0);
            let app = AppId(u64::from(pid));
            if pid == own
                || (scope != Scope::All && scope != Scope::App(app))
                || !self.is_tileable(window, desktop)
            {
                continue;
            }
            let id = WindowId(u64::from(window));
            let Some(frame) = self.frame(id) else {
                continue;
            };
            self.watch(window);
            let name = self.app_name(window);
            out.push(WindowInfo {
                id,
                app,
                app_label: name.clone(),
                app_name: name,
                frame,
                kind: self.kind(window),
            });
        }
        out
    }

    fn focused_window(&mut self) -> Option<FocusedWindow> {
        let window = *self
            .prop32(self.root, self.atoms._NET_ACTIVE_WINDOW)
            .first()
            .filter(|&&w| w != 0)?;
        let pid = self
            .prop32(window, self.atoms._NET_WM_PID)
            .first()
            .copied()
            .unwrap_or(0);
        Some(FocusedWindow {
            window: WindowId(u64::from(window)),
            app: AppId(u64::from(pid)),
        })
    }

    /// The visible frame: the client area plus the WM's decorations.
    fn frame(&mut self, window: WindowId) -> Option<Rect> {
        let w = Window::try_from(window.0).ok()?;
        let geometry = self.conn.get_geometry(w).ok()?.reply().ok()?;
        let origin = self
            .conn
            .translate_coordinates(w, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        let (l, r, t, b) = self.extents(w);
        Some(Rect::new(
            f64::from(origin.dst_x) - l,
            f64::from(origin.dst_y) - t,
            f64::from(geometry.width) + l + r,
            f64::from(geometry.height) + t + b,
        ))
    }

    fn set_frames(&mut self, moves: &[WindowMove]) {
        const STATIC_GRAVITY: u32 = 10;
        const X_Y: u32 = (1 << 8) | (1 << 9);
        const W_H: u32 = (1 << 10) | (1 << 11);
        const FROM_PAGER: u32 = 2 << 12;
        let a = &self.atoms;
        for m in moves {
            let Ok(window) = Window::try_from(m.window.0) else {
                continue;
            };
            let states = self.prop32(window, a._NET_WM_STATE);
            if states.contains(&a._NET_WM_STATE_MAXIMIZED_VERT)
                || states.contains(&a._NET_WM_STATE_MAXIMIZED_HORZ)
            {
                // _NET_WM_STATE_REMOVE (0) both maximized states, from a pager (2).
                let data = [
                    0,
                    a._NET_WM_STATE_MAXIMIZED_VERT,
                    a._NET_WM_STATE_MAXIMIZED_HORZ,
                    2,
                    0,
                ];
                self.client_message(window, a._NET_WM_STATE, data);
            }
            let (l, r, t, b) = self.extents(window);
            let f = m.frame;
            let flags =
                STATIC_GRAVITY | X_Y | FROM_PAGER | if m.resize == Resize::Apply { W_H } else { 0 };
            let data = [
                flags,
                coord(f.x + l),
                coord(f.y + t),
                coord((f.width - l - r).max(1.0)),
                coord((f.height - t - b).max(1.0)),
            ];
            self.client_message(window, a._NET_MOVERESIZE_WINDOW, data);
        }
        _ = self.conn.flush();
    }

    fn focus(&mut self, window: WindowId) {
        let Ok(w) = Window::try_from(window.0) else {
            return;
        };
        // Source 2 = pager, timestamp 0 = CurrentTime.
        self.client_message(w, self.atoms._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
        _ = self.conn.flush();
    }

    fn pin(&mut self, window: WindowId, pin: Pin) {
        let Ok(w) = Window::try_from(window.0) else {
            return;
        };
        // _NET_WM_STATE_ADD (1) or _REMOVE (0) "above", from a pager (2).
        let action = match pin {
            Pin::On => 1,
            Pin::Off => 0,
        };
        let above = self.atoms._NET_WM_STATE_ABOVE;
        self.client_message(w, self.atoms._NET_WM_STATE, [action, above, 0, 2, 0]);
        _ = self.conn.flush();
    }

    fn display_name(&mut self, display: DisplayId) -> String {
        // The display id is the RandR monitor's name atom ("HDMI-1", "eDP-1").
        u32::try_from(display.0)
            .ok()
            .and_then(|atom| self.conn.get_atom_name(atom).ok())
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| String::from_utf8_lossy(&reply.name).into_owned())
            .unwrap_or_default()
    }

    fn close(&mut self, window: WindowId) {
        let Ok(w) = Window::try_from(window.0) else {
            return;
        };
        // Timestamp 0 = CurrentTime, source 2 = pager.
        self.client_message(w, self.atoms._NET_CLOSE_WINDOW, [0, 2, 0, 0, 0]);
        _ = self.conn.flush();
    }

    fn mouse_button_down(&mut self) -> bool {
        self.conn
            .query_pointer(self.root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|p| p.mask.intersects(KeyButMask::BUTTON1 | KeyButMask::BUTTON3))
    }
}

impl Backend for X11Backend {
    fn bind_keys(&mut self, combos: &[KeyCombo]) -> Vec<KeyCombo> {
        _ = self.conn.ungrab_key(0u8, self.root, ModMask::ANY);
        self.hotkeys.clear();
        let mut refused = Vec::new();
        for combo in combos {
            let Some(keycode) = self.keycode_for(combo.key) else {
                refused.push(*combo);
                continue;
            };
            let mods = mod_mask(combo.modifiers);
            let granted = LOCK_VARIANTS.iter().all(|&lock| {
                self.conn
                    .grab_key(
                        false,
                        self.root,
                        ModMask::from(mods | lock),
                        keycode,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    )
                    .ok()
                    .is_some_and(|cookie| cookie.check().is_ok())
            });
            if granted {
                self.hotkeys.insert((keycode, mods), *combo);
            } else {
                refused.push(*combo);
            }
        }
        refused
    }

    fn watch_modifiers(&mut self, on: bool) -> Result<(), &'static str> {
        self.select_modifier_changes(on)
    }

    fn set_scroll_modifiers(
        &mut self,
        modifiers: Option<Modifiers>,
    ) -> Result<(), ScrollUnavailable> {
        _ = self
            .conn
            .ungrab_button(ButtonIndex::ANY, self.root, ModMask::ANY);
        self.scroll_modifiers = modifiers.map(mod_mask);
        let Some(mods) = self.scroll_modifiers else {
            return Ok(());
        };
        let wheel = [ButtonIndex::M4, ButtonIndex::M5, 6u8.into(), 7u8.into()];
        let granted = wheel.into_iter().all(|button| {
            LOCK_VARIANTS.iter().all(|&lock| {
                self.conn
                    .grab_button(
                        false,
                        self.root,
                        EventMask::BUTTON_PRESS,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                        0u32,
                        0u32,
                        button,
                        ModMask::from(mods | lock),
                    )
                    .ok()
                    .is_some_and(|cookie| cookie.check().is_ok())
            })
        });
        if granted {
            Ok(())
        } else {
            Err(ScrollUnavailable::Refused(
                "another client holds the modifier+wheel grab",
            ))
        }
    }

    fn show_overlay(&mut self, overlay: &Overlay) {
        if self.overlay.is_none() {
            self.overlay = OverlayWindow::create(&self.conn, self.root);
        }
        if let Some(window) = &mut self.overlay {
            window.show(&self.conn, overlay);
        }
    }

    fn hide_overlay(&mut self) {
        if let Some(window) = &self.overlay {
            window.hide(&self.conn);
        }
    }

    fn window_title(&mut self, window: WindowId) -> Option<String> {
        let w = Window::try_from(window.0).ok()?;
        // _NET_WM_NAME is UTF-8; old apps only set the Latin-1 WM_NAME.
        let read = |property: u32, kind: u32| {
            self.conn
                .get_property(false, w, property, kind, 0, 1024)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| reply.value)
                .filter(|value| !value.is_empty())
        };
        read(self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .or_else(|| {
                read(AtomEnum::WM_NAME.into(), AtomEnum::STRING.into())
                    .map(|bytes| bytes.iter().map(|&b| char::from(b)).collect())
            })
    }

    fn show_scene(&mut self, slot: Slot, scene: &Scene) {
        if !self.scenes.contains_key(&slot) {
            match map::SceneWindow::create(&self.conn, self.root) {
                Some(window) => self.scenes.insert(slot, window),
                None => return,
            };
        }
        if let Some(window) = self.scenes.get_mut(&slot) {
            window.show(&self.conn, scene);
        }
    }

    fn hide_scene(&mut self, slot: Slot) {
        if let Some(window) = self.scenes.get_mut(&slot) {
            window.hide(&self.conn);
        }
    }

    fn set_focus_border(&mut self, border: Option<FocusBorder>) {
        match border {
            Some(border) => {
                if self.border.is_none() {
                    self.border = border::BorderWindow::create(&self.conn, self.root);
                }
                if let Some(window) = &mut self.border {
                    window.show(&self.conn, &border);
                }
            }
            None => {
                if let Some(window) = &self.border {
                    window.hide(&self.conn);
                }
            }
        }
    }

    fn set_tray(&mut self, tray: &Tray) {
        match (&self.tray, &self.picks) {
            (Some(icon), _) => icon.set(tray),
            (None, Some(picks)) => self.tray = Some(TrayIcon::spawn(tray, picks.clone())),
            (None, None) => {}
        }
    }
}

/// The modifiers we match on, ignoring Caps Lock and Num Lock.
fn relevant(state: KeyButMask) -> u16 {
    let mask = u16::from(ModMask::SHIFT | ModMask::CONTROL | ModMask::M1 | ModMask::M4);
    u16::from(state) & mask
}

fn mod_mask(m: Modifiers) -> u16 {
    [
        (Modifiers::SHIFT, ModMask::SHIFT),
        (Modifiers::CTRL, ModMask::CONTROL),
        (Modifiers::ALT, ModMask::M1),
        (Modifiers::SUPER, ModMask::M4),
    ]
    .into_iter()
    .filter(|(flag, _)| m.contains(*flag))
    .fold(0, |acc, (_, mask)| acc | u16::from(mask))
}

/// EWMH data is CARD32; negative coordinates travel as their two's complement.
fn coord(v: f64) -> u32 {
    px(v).cast_unsigned()
}

/// A screen coordinate rounded to a whole pixel.
fn px(v: f64) -> i32 {
    // Rounded pixel values far inside i32's range: the cast cannot truncate.
    v.round() as i32
}

/// X11 keysyms (keysymdef.h).
fn keysym(key: Key) -> u32 {
    use Key::*;
    let ch = |c: u8| u32::from(c);
    match key {
        A => ch(b'a'),
        B => ch(b'b'),
        C => ch(b'c'),
        D => ch(b'd'),
        E => ch(b'e'),
        F => ch(b'f'),
        G => ch(b'g'),
        H => ch(b'h'),
        I => ch(b'i'),
        J => ch(b'j'),
        K => ch(b'k'),
        L => ch(b'l'),
        M => ch(b'm'),
        N => ch(b'n'),
        O => ch(b'o'),
        P => ch(b'p'),
        Q => ch(b'q'),
        R => ch(b'r'),
        S => ch(b's'),
        T => ch(b't'),
        U => ch(b'u'),
        V => ch(b'v'),
        W => ch(b'w'),
        X => ch(b'x'),
        Y => ch(b'y'),
        Z => ch(b'z'),
        Num0 => ch(b'0'),
        Num1 => ch(b'1'),
        Num2 => ch(b'2'),
        Num3 => ch(b'3'),
        Num4 => ch(b'4'),
        Num5 => ch(b'5'),
        Num6 => ch(b'6'),
        Num7 => ch(b'7'),
        Num8 => ch(b'8'),
        Num9 => ch(b'9'),
        Minus => ch(b'-'),
        Equal => ch(b'='),
        LeftBracket => ch(b'['),
        RightBracket => ch(b']'),
        Backslash => ch(b'\\'),
        Semicolon => ch(b';'),
        Quote => ch(b'\''),
        Comma => ch(b','),
        Period => ch(b'.'),
        Slash => ch(b'/'),
        Grave => ch(b'`'),
        Space => ch(b' '),
        Return => 0xff0d,
        Tab => 0xff09,
        Backspace => 0xff08,
        Delete => 0xffff,
        Escape => 0xff1b,
        Home => 0xff50,
        Left => 0xff51,
        Up => 0xff52,
        Right => 0xff53,
        Down => 0xff54,
        PageUp => 0xff55,
        PageDown => 0xff56,
        End => 0xff57,
        F1 => 0xffbe,
        F2 => 0xffbf,
        F3 => 0xffc0,
        F4 => 0xffc1,
        F5 => 0xffc2,
        F6 => 0xffc3,
        F7 => 0xffc4,
        F8 => 0xffc5,
        F9 => 0xffc6,
        F10 => 0xffc7,
        F11 => 0xffc8,
        F12 => 0xffc9,
    }
}
