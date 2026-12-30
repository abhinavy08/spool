use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication, NSScreen,
    NSWorkspace,
};
use objc2_foundation::{NSNumber, NSString};
use spool_core::{
    Animation, AppId, Display, DisplayId, Event, FocusedWindow, KeyCombo, Modifiers, Platform,
    Rect, Resize, Scope, WindowId, WindowInfo, WindowKind, WindowMove,
};

use super::cf::{self, Element, Observer};
use super::chrome::{BorderPanel, MenuBar, OverlayPanel, ScenePanel};
use super::input::{EventTap, HotKeys, Watch};
use super::sys::{
    CGEventSourceButtonState, Pid, kAXErrorCannotComplete, kCGEventSourceStateCombinedSessionState,
};
use super::{AxNote, Inbox, Raw, WorkspaceNote, schedule};
use crate::app::{Backend, Input, ScrollUnavailable};
use crate::scene::{Scene, Slot};
use crate::ui::{FocusBorder, Overlay, Tray};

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
    scroll: Option<EventTap>,
    /// Watches the modifier keys while the hint bar is on.
    modifiers: Option<EventTap>,
    /// Created on first use: `spool list` and friends never show either.
    menu_bar: Option<MenuBar>,
    overlay: Option<OverlayPanel>,
    /// Spool's panels, made on first use, and what each shows (to find the
    /// window under a click).
    scenes: HashMap<Slot, (ScenePanel, Scene)>,
    /// Made on first use.
    border: Option<BorderPanel>,
    /// While windows slide: apps whose enhanced UI Spool turned off, to turn
    /// back on when the slide ends.
    enhanced_held: Option<HashSet<Pid>>,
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
            modifiers: None,
            menu_bar: None,
            overlay: None,
            scenes: HashMap::new(),
            border: None,
            enhanced_held: None,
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
            Raw::Modifiers(held) => {
                out.push(Input::Modifiers(held));
                return;
            }
            Raw::Attach { pid, attempt } => {
                if !self.attach(pid, attempt) {
                    return;
                }
                Event::WindowsChanged(Scope::App(AppId(pid_u64(pid))))
            }
            Raw::Recheck(pid) => Event::WindowsChanged(Scope::App(AppId(pid_u64(pid)))),
            Raw::ConfigTouched => {
                out.push(Input::ConfigTouched);
                return;
            }
            Raw::SceneClick(slot, at) => {
                if let Some(window) = self.scenes.get(&slot).and_then(|(_, scene)| scene.hit(at)) {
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

    fn display_name(&mut self, display: DisplayId) -> String {
        let key = NSString::from_str("NSScreenNumber");
        NSScreen::screens(self.mtm)
            .iter()
            .find(|screen| {
                screen
                    .deviceDescription()
                    .objectForKey(&key)
                    .and_then(|n| n.downcast::<NSNumber>().ok())
                    .is_some_and(|n| u64::from(n.unsignedIntValue()) == display.0)
            })
            .map(|screen| screen.localizedName().to_string())
            .unwrap_or_default()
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
                    let layer = cf::window_layer(id);
                    let dialog =
                        snapshot.looks_like_dialog() || layer.is_some_and(|layer| layer != 0);
                    tracing::debug!(
                        window = id.0,
                        app = %app.name,
                        ?layer,
                        modal = snapshot.modal,
                        title_buttons = snapshot.has_title_buttons,
                        dialog,
                        "window kind"
                    );
                    out.push(WindowInfo {
                        id,
                        app: AppId(pid_u64(app.pid)),
                        app_name: app.name.clone(),
                        app_label: app.label.clone(),
                        frame,
                        kind: if dialog {
                            WindowKind::Dialog
                        } else {
                            WindowKind::Normal
                        },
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

    /// Each app answers its own moves, so apps are moved at the same time,
    /// one thread each: a frame costs the slowest app, not the sum of all.
    fn set_frames(&mut self, moves: &[WindowMove]) {
        let began = Instant::now();
        let mut by_app: HashMap<Pid, Vec<(Shared<'_>, &WindowMove)>> = HashMap::new();
        for m in moves {
            if let Some(w) = self.windows.get(&m.window) {
                by_app
                    .entry(w.pid)
                    .or_default()
                    .push((Shared(&w.element), m));
            }
        }
        let held = self.enhanced_held.as_ref();
        let jobs: Vec<MoveJob<'_>> = by_app
            .into_iter()
            .map(|(pid, items)| MoveJob {
                pid,
                app: self.apps.get(&pid).map(Shared),
                enhanced: match held {
                    None => Enhanced::ToggleAround,
                    Some(pids) if pids.contains(&pid) => Enhanced::AlreadyOff,
                    Some(_) => Enhanced::TurnOff,
                },
                items,
            })
            .collect();
        let apps = jobs.len();
        let turned_off: Vec<Pid> = if apps <= 1 {
            jobs.into_iter().filter_map(MoveJob::run).collect()
        } else {
            std::thread::scope(|scope| {
                let workers: Vec<_> = jobs
                    .into_iter()
                    .map(|job| scope.spawn(move || job.run()))
                    .collect();
                workers
                    .into_iter()
                    .filter_map(|w| w.join().ok().flatten())
                    .collect()
            })
        };
        if let Some(held) = &mut self.enhanced_held {
            held.extend(turned_off);
        }
        tracing::trace!(
            windows = moves.len(),
            apps,
            ms = began.elapsed().as_secs_f64() * 1000.0,
            "moved"
        );
    }

    /// While windows slide, apps that had Chromium's "enhanced UI" on keep it
    /// off for the whole slide (it makes every move slow), then get it back.
    fn animation(&mut self, state: Animation) {
        match state {
            Animation::Running => self.enhanced_held = Some(HashSet::new()),
            Animation::Stopped => {
                for pid in self.enhanced_held.take().into_iter().flatten() {
                    if let Some(app) = self.apps.get(&pid) {
                        app.set_bool(cf::ENHANCED_UI, true);
                    }
                }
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
            self.scroll = Some(
                EventTap::new(self.inbox.clone(), Watch::Scroll(modifiers)).ok_or(
                    ScrollUnavailable::Refused(
                        "macOS refused to let Spool watch the scroll wheel (check Accessibility)",
                    ),
                )?,
            );
        }
        Ok(())
    }

    fn watch_modifiers(&mut self, on: bool) -> Result<(), &'static str> {
        self.modifiers = None;
        if on {
            let tap = EventTap::new(self.inbox.clone(), Watch::Modifiers);
            self.modifiers = Some(tap.ok_or("macOS refused to let Spool watch the keyboard")?);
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

    fn show_scene(&mut self, slot: Slot, scene: &Scene) {
        let (mtm, inbox) = (self.mtm, self.inbox.clone());
        let (panel, shown) = self
            .scenes
            .entry(slot)
            .or_insert_with(|| (ScenePanel::new(mtm, inbox, slot), scene.clone()));
        panel.show(scene);
        shown.clone_from(scene);
    }

    fn hide_scene(&mut self, slot: Slot) {
        if let Some((panel, _)) = self.scenes.get(&slot) {
            panel.hide();
        }
    }

    fn set_focus_border(&mut self, border: Option<FocusBorder>) {
        match border {
            Some(border) => self
                .border
                .get_or_insert_with(|| BorderPanel::new(self.mtm))
                .show(&border),
            None => {
                if let Some(panel) = &self.border {
                    panel.hide();
                }
            }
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

/// An AX element lent to a worker thread for one batch of moves.
struct Shared<'a>(&'a Element);

// SAFETY: AX calls are messages to the target app and may come from any
// thread (other macOS window managers talk to each app on its own thread),
// and CoreFoundation's retain/release are thread-safe. The element is only
// borrowed, neither dropped nor changed on the worker, and `thread::scope`
// joins every worker before `set_frames` returns, while the borrow is alive.
unsafe impl Send for Shared<'_> {}

/// What to do about an app's `AXEnhancedUserInterface` around its moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Enhanced {
    /// Not sliding: turn it off for these moves and back on after.
    ToggleAround,
    /// Sliding, first frame for this app: turn it off and leave it off.
    TurnOff,
    /// Sliding, and already off since an earlier frame.
    AlreadyOff,
}

/// One app's share of a batch of moves.
struct MoveJob<'a> {
    pid: Pid,
    app: Option<Shared<'a>>,
    enhanced: Enhanced,
    items: Vec<(Shared<'a>, &'a WindowMove)>,
}

impl MoveJob<'_> {
    /// Moves the app's windows; returns its pid if it turned enhanced UI off
    /// for the rest of a slide.
    fn run(self) -> Option<Pid> {
        let move_all = || {
            for (Shared(element), m) in &self.items {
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
        let Some(Shared(app)) = self.app else {
            move_all();
            return None;
        };
        match self.enhanced {
            Enhanced::ToggleAround => {
                cf::with_enhanced_ui_off(app, move_all);
                None
            }
            Enhanced::AlreadyOff => {
                move_all();
                None
            }
            Enhanced::TurnOff => {
                let on = app.bool(cf::ENHANCED_UI) == Some(true);
                if on {
                    app.set_bool(cf::ENHANCED_UI, false);
                }
                move_all();
                on.then_some(self.pid)
            }
        }
    }
}
