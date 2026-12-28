use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication, NSScreen,
    NSWorkspace,
};
use objc2_foundation::{NSNumber, NSString};
use spool_core::{
    AppId, Display, DisplayId, Event, FocusedWindow, KeyCombo, Modifiers, Platform, Rect, Resize,
    Scope, WindowId, WindowInfo, WindowMove,
};

use super::cf::{self, Element, Observer};
use super::chrome::{MapPanel, MenuBar, OverlayPanel};
use super::input::{HotKeys, ScrollTap};
use super::sys::{
    CGEventSourceButtonState, Pid, kAXErrorCannotComplete, kCGEventSourceStateCombinedSessionState,
};
use super::{AxNote, Inbox, Raw, WorkspaceNote, schedule};
use crate::app::{Backend, Input, ScrollUnavailable};
use crate::minimap::Minimap;
use crate::ui::{Overlay, Tray};

struct CachedWindow {
    element: Element,
    pid: Pid,
    /// Fixed-size windows (Calculator, some dialogs) can't be tiled.
    resizable: bool,
}

struct RunningApp {
    pid: Pid,
    /// The bundle id: what config rules and app keys name.
    name: String,
    /// What the user calls it ("Ghostty").
    label: String,
    hidden: bool,
}

pub struct MacBackend {
    mtm: MainThreadMarker,
    inbox: Rc<Inbox>,
    observers: HashMap<Pid, Observer>,
    apps: HashMap<Pid, Element>,
    windows: HashMap<WindowId, CachedWindow>,
    hotkeys: HotKeys,
    scroll: Option<ScrollTap>,
    /// Created on first use: `spool list` and friends never show either.
    menu_bar: Option<MenuBar>,
    overlay: Option<OverlayPanel>,
    /// The overview, and what it shows (to find the window under a click).
    map: Option<(MapPanel, Minimap)>,
}

impl MacBackend {
    pub fn new(mtm: MainThreadMarker, inbox: Rc<Inbox>) -> MacBackend {
        Element::set_global_timeout(1.0);
        MacBackend {
            mtm,
            hotkeys: HotKeys::new(inbox.clone()),
            inbox,
            observers: HashMap::new(),
            apps: HashMap::new(),
            windows: HashMap::new(),
            scroll: None,
            menu_bar: None,
            overlay: None,
            map: None,
        }
    }

    /// Turns raw OS notifications into engine input, updating our caches on the way.
    pub fn translate(&mut self, raw: Raw, out: &mut Vec<Input>) {
        let event = match raw {
            Raw::Ax { pid, note, element } => match note {
                AxNote::WindowCreated => {
                    // Apps finish setting a new window up (subrole, size) a moment later.
                    schedule(&self.inbox, Duration::from_millis(150), Raw::Recheck(pid));
                    Event::WindowsChanged(Scope::App(AppId(pid_u64(pid))))
                }
                AxNote::Destroyed => match self.cached_id(&element) {
                    Some(id) => {
                        self.windows.remove(&id);
                        Event::WindowGone(id)
                    }
                    None => Event::WindowsChanged(Scope::App(AppId(pid_u64(pid)))),
                },
                AxNote::Miniaturized => {
                    match element.window_id().or_else(|| self.cached_id(&element)) {
                        Some(id) => Event::WindowGone(id),
                        None => Event::WindowsChanged(Scope::App(AppId(pid_u64(pid)))),
                    }
                }
                AxNote::Deminiaturized => Event::WindowsChanged(Scope::App(AppId(pid_u64(pid)))),
                AxNote::FocusedWindowChanged => Event::FocusChanged,
                AxNote::Moved | AxNote::Resized => match element.window_id() {
                    Some(id) => Event::WindowGeometryChanged(id),
                    None => return,
                },
            },
            Raw::Workspace(note, pid) => match note {
                WorkspaceNote::Launched => {
                    self.attach(pid, 0);
                    Event::WindowsChanged(Scope::App(AppId(pid_u64(pid))))
                }
                WorkspaceNote::Terminated => {
                    self.detach(pid);
                    Event::AppTerminated(AppId(pid_u64(pid)))
                }
                WorkspaceNote::Activated => Event::FocusChanged,
                WorkspaceNote::Hidden | WorkspaceNote::Unhidden => {
                    Event::WindowsChanged(Scope::App(AppId(pid_u64(pid))))
                }
                WorkspaceNote::SpaceChanged => Event::WindowsChanged(Scope::All),
            },
            Raw::Displays => Event::DisplaysChanged,
            Raw::Hotkey(combo) => return out.push(Input::Hotkey(combo)),
            Raw::Scroll { delta, at } => Event::Scroll { delta, at },
            Raw::Attach { pid, attempt } => {
                if !self.attach(pid, attempt) {
                    return;
                }
                Event::WindowsChanged(Scope::App(AppId(pid_u64(pid))))
            }
            Raw::Recheck(pid) => Event::WindowsChanged(Scope::App(AppId(pid_u64(pid)))),
            Raw::MapClick(at) => {
                if let Some(window) = self.map.as_ref().and_then(|(_, map)| map.hit(at)) {
                    out.push(Input::Pick(window));
                }
                return;
            }
            Raw::Menu(tag) => {
                if let Some(command) = self.menu_bar.as_ref().and_then(|m| m.command(tag)) {
                    out.push(Input::Command(command));
                }
                return;
            }
        };
        out.push(Input::Event(event));
    }

    /// Starts observing an app. Freshly launched apps refuse for a moment, so retry.
    fn attach(&mut self, pid: Pid, attempt: u32) -> bool {
        if self.observers.contains_key(&pid) {
            return true;
        }
        let Some(app) = Element::application(pid) else {
            return false;
        };
        match Observer::new(pid, &app, self.inbox.clone()) {
            Ok(observer) => {
                self.observers.insert(pid, observer);
                self.apps.insert(pid, app);
                true
            }
            Err(err) if err == kAXErrorCannotComplete && attempt < 6 => {
                let delay = Duration::from_millis(250 * u64::from(attempt + 1));
                schedule(
                    &self.inbox,
                    delay,
                    Raw::Attach {
                        pid,
                        attempt: attempt + 1,
                    },
                );
                false
            }
            Err(err) => {
                tracing::debug!(
                    pid,
                    err,
                    "app refused Accessibility observers; not managing it"
                );
                false
            }
        }
    }

    fn detach(&mut self, pid: Pid) {
        self.observers.remove(&pid);
        self.apps.remove(&pid);
        self.windows.retain(|_, w| w.pid != pid);
    }

    fn cached_id(&self, element: &Element) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, w)| w.element.same_as(element))
            .map(|(&id, _)| id)
    }

    fn running_apps(&self, scope: Scope) -> Vec<RunningApp> {
        let own = std::process::id();
        NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .filter(|app| {
                app.activationPolicy() == NSApplicationActivationPolicy::Regular
                    && !app.isTerminated()
            })
            .map(|app| RunningApp {
                pid: app.processIdentifier(),
                name: app
                    .bundleIdentifier()
                    .or_else(|| app.localizedName())
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
                label: app
                    .localizedName()
                    .or_else(|| app.bundleIdentifier())
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
                hidden: app.isHidden(),
            })
            .filter(|app| u32::try_from(app.pid).is_ok_and(|p| p != own))
            .filter(|app| scope == Scope::All || scope == Scope::App(AppId(pid_u64(app.pid))))
            .collect()
    }

    fn app_element(&mut self, pid: Pid) -> Option<Element> {
        if let Some(app) = self.apps.get(&pid) {
            return Some(app.clone());
        }
        Element::application(pid)
    }
}

impl Platform for MacBackend {
    fn displays(&mut self) -> Vec<Display> {
        let screens = NSScreen::screens(self.mtm);
        let Some(primary_height) = screens.iter().next().map(|s| s.frame().size.height) else {
            return Vec::new();
        };
        // AppKit puts the origin at the primary display's bottom-left with y up;
        // AX wants its top-left with y down.
        let flip = |r: objc2_foundation::NSRect| {
            Rect::new(
                r.origin.x,
                primary_height - r.origin.y - r.size.height,
                r.size.width,
                r.size.height,
            )
        };
        let key = NSString::from_str("NSScreenNumber");
        screens
            .iter()
            .filter_map(|screen| {
                let number = screen
                    .deviceDescription()
                    .objectForKey(&key)?
                    .downcast::<NSNumber>()
                    .ok()?;
                Some(Display {
                    id: DisplayId(u64::from(number.unsignedIntValue())),
                    frame: flip(screen.frame()),
                    area: flip(screen.visibleFrame()),
                })
            })
            .collect()
    }

    fn windows(&mut self, scope: Scope) -> Vec<WindowInfo> {
        let mut out = Vec::new();
        for app in self.running_apps(scope) {
            if !self.attach(app.pid, 0) {
                continue;
            }
            let Some(app_element) = self.apps.get(&app.pid).cloned() else {
                continue;
            };
            let elements = app_element.elements("AXWindows");
            let mut listed = HashSet::new();
            for element in elements {
                let Some(id) = element.window_id() else {
                    continue;
                };
                listed.insert(id);
                if app.hidden {
                    continue;
                }
                let snapshot = element.snapshot();
                let (true, Some(frame)) = (snapshot.is_tileable(), snapshot.frame) else {
                    continue;
                };
                if !self.windows.contains_key(&id) {
                    let resizable =
                        element.is_settable("AXSize") && element.is_settable("AXPosition");
                    if let Some(observer) = self.observers.get_mut(&app.pid) {
                        observer.watch(&element);
                    }
                    self.windows.insert(
                        id,
                        CachedWindow {
                            element,
                            pid: app.pid,
                            resizable,
                        },
                    );
                }
                if self.windows.get(&id).is_some_and(|w| w.resizable) {
                    out.push(WindowInfo {
                        id,
                        app: AppId(pid_u64(app.pid)),
                        app_name: app.name.clone(),
                        app_label: app.label.clone(),
                        frame,
                    });
                }
            }
            self.windows
                .retain(|id, w| w.pid != app.pid || listed.contains(id));
        }
        out
    }

    fn focused_window(&mut self) -> Option<FocusedWindow> {
        let pid = NSWorkspace::sharedWorkspace()
            .frontmostApplication()?
            .processIdentifier();
        let window = self
            .app_element(pid)?
            .element("AXFocusedWindow")?
            .window_id()?;
        Some(FocusedWindow {
            window,
            app: AppId(pid_u64(pid)),
        })
    }

    fn frame(&mut self, window: WindowId) -> Option<Rect> {
        self.windows.get(&window)?.element.frame()
    }

    fn set_frames(&mut self, moves: &[WindowMove]) {
        let mut by_app: HashMap<Pid, Vec<(&Element, &WindowMove)>> = HashMap::new();
        for m in moves {
            if let Some(w) = self.windows.get(&m.window) {
                by_app.entry(w.pid).or_default().push((&w.element, m));
            }
        }
        for (pid, items) in by_app {
            let apply = || {
                for (element, m) in &items {
                    let f = m.frame;
                    if m.resize == Resize::Apply {
                        // Size, move, size again: moving into a smaller spot can clamp the first size.
                        element.set_size(f.width, f.height);
                        element.set_position(f.x, f.y);
                        element.set_size(f.width, f.height);
                    } else {
                        element.set_position(f.x, f.y);
                    }
                }
            };
            match self.apps.get(&pid) {
                Some(app) => cf::with_enhanced_ui_off(app, apply),
                None => apply(),
            }
        }
    }

    fn focus(&mut self, window: WindowId) {
        let Some(w) = self.windows.get(&window) else {
            return;
        };
        w.element.set_bool("AXMain", true);
        w.element.perform("AXRaise");
        if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(w.pid) {
            app.activateFromApplication_options(
                &NSRunningApplication::currentApplication(),
                NSApplicationActivationOptions::empty(),
            );
        }
    }

    fn close(&mut self, window: WindowId) {
        let Some(w) = self.windows.get(&window) else {
            return;
        };
        let pressed = w
            .element
            .element("AXCloseButton")
            .is_some_and(|button| button.perform("AXPress"));
        if !pressed {
            tracing::warn!(?window, "the window has no close button to press");
        }
    }

    fn mouse_button_down(&mut self) -> bool {
        // SAFETY: pure state query. Buttons 0 and 1 are left and right.
        unsafe {
            CGEventSourceButtonState(kCGEventSourceStateCombinedSessionState, 0)
                || CGEventSourceButtonState(kCGEventSourceStateCombinedSessionState, 1)
        }
    }
}

impl Backend for MacBackend {
    fn bind_keys(&mut self, combos: &[KeyCombo]) -> Vec<KeyCombo> {
        self.hotkeys.bind(combos)
    }

    fn set_scroll_modifiers(
        &mut self,
        modifiers: Option<Modifiers>,
    ) -> Result<(), ScrollUnavailable> {
        self.scroll = None;
        if let Some(modifiers) = modifiers {
            self.scroll = Some(ScrollTap::new(self.inbox.clone(), modifiers).ok_or(
                ScrollUnavailable::Refused(
                    "macOS refused to let Spool watch the scroll wheel (check Accessibility)",
                ),
            )?);
        }
        Ok(())
    }

    fn show_overlay(&mut self, overlay: &Overlay) {
        let mtm = self.mtm;
        self.overlay
            .get_or_insert_with(|| OverlayPanel::new(mtm))
            .show(overlay);
    }

    fn hide_overlay(&mut self) {
        if let Some(panel) = &self.overlay {
            panel.hide();
        }
    }

    fn open_app(&mut self, app: &str) -> bool {
        // `open -b` brings a running app forward or launches it, by bundle id.
        // Not waited on: the app's window shows up as an ordinary new window.
        match std::process::Command::new("/usr/bin/open")
            .args(["-b", app])
            .spawn()
        {
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
                true
            }
            Err(e) => {
                tracing::warn!(app, "couldn't open the app: {e}");
                false
            }
        }
    }

    fn window_title(&mut self, window: WindowId) -> Option<String> {
        self.windows.get(&window)?.element.text("AXTitle")
    }

    fn show_map(&mut self, map: &Minimap) {
        let (mtm, inbox) = (self.mtm, self.inbox.clone());
        let (panel, shown) = self
            .map
            .get_or_insert_with(|| (MapPanel::new(mtm, inbox), map.clone()));
        panel.show(map);
        shown.clone_from(map);
    }

    fn hide_map(&mut self) {
        if let Some((panel, _)) = &self.map {
            panel.hide();
        }
    }

    fn set_tray(&mut self, tray: &Tray) {
        let (mtm, inbox) = (self.mtm, self.inbox.clone());
        self.menu_bar
            .get_or_insert_with(|| MenuBar::new(mtm, inbox))
            .set(tray);
    }
}

/// pids are positive; a negative one (never handed out) maps to 0.
fn pid_u64(pid: Pid) -> u64 {
    u64::try_from(pid).unwrap_or(0)
}
