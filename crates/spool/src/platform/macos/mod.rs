//! macOS backend: the Accessibility API moves windows, Carbon hotkeys and an event
//! tap read input, and NSApplication runs the main run loop.
//!
//! Every OS callback only appends to the [`Inbox`]. A run-loop observer drains it
//! right before the loop goes to sleep, so however many notifications a burst
//! brings (a drag sends dozens), they cost one engine pass and one layout.

mod backend;
mod cf;
mod chrome;
mod doctor;
mod input;
mod sys;
mod watch;

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use error_stack::Report;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEventMask, NSRunningApplication, NSWorkspace,
    NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceApplicationKey,
    NSWorkspaceDidActivateApplicationNotification, NSWorkspaceDidHideApplicationNotification,
    NSWorkspaceDidLaunchApplicationNotification, NSWorkspaceDidTerminateApplicationNotification,
    NSWorkspaceDidUnhideApplicationNotification,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSNotification, NSObjectProtocol, NSString};
use spool_core::{Command, KeyCombo, Point};

use self::backend::MacBackend;
use self::cf::{Cf, Element};
use self::chrome::{MenuBar, OverlayPanel};
use self::sys::*;
use super::PlatformError;
use crate::app::{App, Flow, Setup};
use crate::ui::{Anchor, MenuEntry, Overlay, Tray};

pub use self::doctor::doctor;

/// An AX notification we care about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxNote {
    WindowCreated,
    FocusedWindowChanged,
    Destroyed,
    Moved,
    Resized,
    Miniaturized,
    Deminiaturized,
}

impl AxNote {
    fn parse(name: &str) -> Option<AxNote> {
        Some(match name {
            "AXWindowCreated" => AxNote::WindowCreated,
            "AXFocusedWindowChanged" => AxNote::FocusedWindowChanged,
            "AXUIElementDestroyed" => AxNote::Destroyed,
            "AXWindowMoved" => AxNote::Moved,
            "AXWindowResized" => AxNote::Resized,
            "AXWindowMiniaturized" => AxNote::Miniaturized,
            "AXWindowDeminiaturized" => AxNote::Deminiaturized,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceNote {
    Launched,
    Terminated,
    Activated,
    Hidden,
    Unhidden,
    SpaceChanged,
}

/// Raw input, before the backend translates it (it needs its caches for that).
pub enum Raw {
    Ax {
        pid: Pid,
        note: AxNote,
        element: Element,
    },
    Workspace(WorkspaceNote, Pid),
    Displays,
    Hotkey(KeyCombo),
    Scroll {
        delta: f64,
        at: Point,
    },
    Attach {
        pid: Pid,
        attempt: u32,
    },
    Recheck(Pid),
    /// A menu bar menu item was picked; its tag.
    Menu(isize),
    /// The modifier keys held now.
    Modifiers(spool_core::Modifiers),
    /// A click in one of Spool's panels, panel-local.
    SceneClick(crate::scene::Slot, Point),
    /// Something happened to the config file or its folder.
    ConfigTouched,
}

/// Where callbacks leave input for the next drain.
#[derive(Default)]
pub struct Inbox {
    items: RefCell<Vec<Raw>>,
}

impl Inbox {
    pub fn push(&self, raw: Raw) {
        // Never borrowed across a call, so this cannot fail; dropping is the safe fallback.
        if let Ok(mut items) = self.items.try_borrow_mut() {
            items.push(raw);
        }
    }

    fn take(&self) -> Vec<Raw> {
        self.items
            .try_borrow_mut()
            .map(|mut items| std::mem::take(&mut *items))
            .unwrap_or_default()
    }
}

/// Delivers `raw` into the inbox after `delay`, via a one-shot run-loop timer.
pub fn schedule(inbox: &Rc<Inbox>, delay: Duration, raw: Raw) {
    struct Delayed {
        inbox: Rc<Inbox>,
        raw: RefCell<Option<Raw>>,
    }
    unsafe extern "C" fn fire(_timer: CFTypeRef, info: *mut c_void) {
        // SAFETY: info is the Delayed box, freed only by `release` after the timer is done.
        if let Some(d) = unsafe { info.cast::<Delayed>().as_ref() }
            && let Some(raw) = d.raw.try_borrow_mut().ok().and_then(|mut r| r.take())
        {
            d.inbox.push(raw);
        }
    }
    unsafe extern "C" fn release(info: *const c_void) {
        // SAFETY: the pointer came from Box::into_raw below; CF calls release once.
        drop(unsafe { Box::from_raw(info.cast_mut().cast::<Delayed>()) });
    }
    let info = Box::into_raw(Box::new(Delayed {
        inbox: inbox.clone(),
        raw: RefCell::new(Some(raw)),
    }));
    let mut context = CFRunLoopContext {
        version: 0,
        info: info.cast(),
        retain: None,
        release: Some(release),
        copy_description: None,
    };
    // SAFETY: the timer takes ownership of `info` through the context's release;
    // the run loop retains the timer while it is scheduled, so our +1 can go.
    unsafe {
        let timer = CFRunLoopTimerCreate(
            ptr::null(),
            CFAbsoluteTimeGetCurrent() + delay.as_secs_f64(),
            0.0,
            0,
            0,
            fire,
            &mut context,
        );
        match Cf::owned(timer) {
            Some(timer) => {
                CFRunLoopAddTimer(CFRunLoopGetMain(), timer.as_ptr(), kCFRunLoopCommonModes)
            }
            None => drop(Box::from_raw(info)),
        }
    }
}

/// Everything the run-loop callbacks need, behind one pointer.
struct Driver {
    app: RefCell<App<MacBackend>>,
    inbox: Rc<Inbox>,
    quit: Arc<AtomicBool>,
    wake: RefCell<Option<Cf>>,
}

impl Driver {
    /// Drains the inbox: one engine pass, one layout, then re-arms the wake timer.
    fn pump(&self) {
        if self.quit.load(Ordering::Relaxed) {
            self.exit();
        }
        let raws = self.inbox.take();
        let Ok(mut app) = self.app.try_borrow_mut() else {
            return;
        };
        let now = Instant::now();
        if raws.is_empty() && !app.wakeup_due(now) {
            return;
        }
        let flow = app.guarded(|app| {
            let mut inputs = Vec::with_capacity(raws.len());
            raws.into_iter()
                .for_each(|raw| app.backend_mut().translate(raw, &mut inputs));
            app.handle(inputs, now)
        });
        let next = app.next_wakeup();
        drop(app);
        if flow == Flow::Quit {
            self.exit();
        }
        if let Some(timer) = self.wake.borrow().as_ref() {
            let delay = next.map_or(1.0e9, |t| {
                t.saturating_duration_since(Instant::now()).as_secs_f64()
            });
            // SAFETY: the timer is live and on the main run loop.
            unsafe {
                CFRunLoopTimerSetNextFireDate(timer.as_ptr(), CFAbsoluteTimeGetCurrent() + delay)
            };
        }
    }

    fn exit(&self) -> ! {
        if let Ok(mut app) = self.app.try_borrow_mut() {
            app.shutdown();
        }
        std::process::exit(0)
    }
}

unsafe extern "C" fn before_waiting(
    _observer: CFTypeRef,
    _activity: CFOptionFlags,
    info: *mut c_void,
) {
    // SAFETY: info is the Driver, which lives until the process exits.
    if let Some(driver) = unsafe { info.cast::<Driver>().as_ref() } {
        driver.pump();
    }
}

unsafe extern "C" fn wake_timer(_timer: CFTypeRef, info: *mut c_void) {
    // SAFETY: as above.
    if let Some(driver) = unsafe { info.cast::<Driver>().as_ref() } {
        driver.pump();
    }
}

unsafe extern "C" fn displays_changed(_display: u32, flags: u32, info: *mut c_void) {
    if flags & kCGDisplayBeginConfigurationFlag != 0 {
        return;
    }
    // SAFETY: info is the inbox the Driver keeps alive for the process lifetime.
    if let Some(inbox) = unsafe { info.cast::<Inbox>().cast_const().as_ref() } {
        inbox.push(Raw::Displays);
    }
}

/// Runs AppKit's event loop for up to `seconds`, for the times before
/// `NSApplication::run` takes over: clicks on our panels and on the menu bar
/// item are only delivered while something dispatches events, which a bare
/// CFRunLoop does not. Run-loop sources and timers keep firing meanwhile.
fn pump_events(mtm: MainThreadMarker, seconds: f64) {
    let app = NSApplication::sharedApplication(mtm);
    let until = NSDate::dateWithTimeIntervalSinceNow(seconds);
    // SAFETY: an immortal framework constant.
    let mode = unsafe { NSDefaultRunLoopMode };
    while let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
        NSEventMask::Any,
        Some(&until),
        mode,
        true,
    ) {
        app.sendEvent(&event);
    }
}

/// Until the Accessibility permission is granted, says so on screen (and in the
/// menu bar, which offers Quit), keeping the run loop turning so both draw.
fn wait_for_permission(mtm: MainThreadMarker, inbox: &Rc<Inbox>, quit: &AtomicBool) {
    if cf::is_trusted(true) {
        return;
    }
    tracing::warn!(
        "grant Spool (or your terminal) Accessibility access in System Settings; waiting..."
    );
    let mut menu = MenuBar::new(mtm, inbox.clone());
    menu.set(&Tray {
        tooltip: "Spool: waiting for the Accessibility permission".to_owned(),
        entries: vec![
            MenuEntry::Label("Waiting for the Accessibility permission".to_owned()),
            MenuEntry::Separator,
            MenuEntry::Item {
                label: "Quit".to_owned(),
                command: Command::Quit,
            },
        ],
    });
    let panel = OverlayPanel::new(mtm);
    panel.show(&Overlay {
        text: "Spool needs the Accessibility permission to move windows.\n\n\
               System Settings → Privacy & Security → Accessibility:\n\
               turn on Spool (or the terminal you started it from).\n\n\
               Spool starts by itself as soon as it is allowed."
            .to_owned(),
        anchor: Anchor::Center,
        screen: chrome::primary_frame(mtm),
    });
    NSApplication::sharedApplication(mtm).finishLaunching();
    while !cf::is_trusted(false) {
        pump_events(mtm, 1.0);
        let picked_quit = inbox
            .take()
            .into_iter()
            .any(|raw| matches!(raw, Raw::Menu(tag) if menu.command(tag) == Some(Command::Quit)));
        if picked_quit || quit.load(Ordering::Relaxed) {
            std::process::exit(0);
        }
    }
    panel.hide();
}

pub fn run(setup: Setup) -> Result<(), Report<PlatformError>> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))
        .map_err(|_| PlatformError::System)?;

    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let inbox = Rc::new(Inbox::default());
    wait_for_permission(mtm, &inbox, &quit);
    if let Some(path) = &setup.config_path
        && let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_ok()
        && !watch::ConfigWatch::start(path, inbox.clone())
    {
        tracing::warn!("can't watch the config file; reload it from the menu after editing");
    }
    let mut app = App::new(MacBackend::new(mtm, inbox.clone()), setup);
    app.start(Instant::now());

    let driver: &'static Driver = Box::leak(Box::new(Driver {
        app: RefCell::new(app),
        inbox: inbox.clone(),
        quit,
        wake: RefCell::new(None),
    }));
    let info: *mut c_void = ptr::from_ref(driver).cast_mut().cast();
    // SAFETY: `driver` is leaked, so it outlives every callback registered here.
    unsafe {
        let mut context = CFRunLoopContext {
            version: 0,
            info,
            retain: None,
            release: None,
            copy_description: None,
        };
        let observer = Cf::owned(CFRunLoopObserverCreate(
            ptr::null(),
            kCFRunLoopBeforeWaiting,
            1,
            0,
            before_waiting,
            &mut context,
        ))
        .ok_or(PlatformError::System)?;
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer.as_ptr(), kCFRunLoopCommonModes);

        // Fires at the engine's next deadline; the 0.25 s interval doubles as the
        // check for Ctrl-C, whose handler runs on another thread.
        let timer = Cf::owned(CFRunLoopTimerCreate(
            ptr::null(),
            CFAbsoluteTimeGetCurrent() + 1.0,
            0.25,
            0,
            0,
            wake_timer,
            &mut context,
        ))
        .ok_or(PlatformError::System)?;
        CFRunLoopAddTimer(CFRunLoopGetMain(), timer.as_ptr(), kCFRunLoopCommonModes);
        *driver.wake.borrow_mut() = Some(timer);

        let inbox_ptr: *mut c_void = Rc::as_ptr(&driver.inbox).cast_mut().cast();
        CGDisplayRegisterReconfigurationCallback(displays_changed, inbox_ptr);
    }
    let _workspace = observe_workspace(&inbox);

    tracing::info!("running; Ctrl-C (or ctrl+alt+shift+q) restores all windows and quits");
    ns_app.run();
    Ok(())
}

fn observe_workspace(inbox: &Rc<Inbox>) -> Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>> {
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: these are immortal framework constants.
    let names = unsafe {
        [
            (
                NSWorkspaceDidLaunchApplicationNotification,
                WorkspaceNote::Launched,
            ),
            (
                NSWorkspaceDidTerminateApplicationNotification,
                WorkspaceNote::Terminated,
            ),
            (
                NSWorkspaceDidActivateApplicationNotification,
                WorkspaceNote::Activated,
            ),
            (
                NSWorkspaceDidHideApplicationNotification,
                WorkspaceNote::Hidden,
            ),
            (
                NSWorkspaceDidUnhideApplicationNotification,
                WorkspaceNote::Unhidden,
            ),
            (
                NSWorkspaceActiveSpaceDidChangeNotification,
                WorkspaceNote::SpaceChanged,
            ),
        ]
    };
    names
        .into_iter()
        .map(|(name, note)| {
            let inbox = inbox.clone();
            let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
                // SAFETY: the notification is live for the duration of the block.
                let pid = notification_pid(unsafe { notification.as_ref() });
                inbox.push(Raw::Workspace(note, pid));
            });
            // SAFETY: a nil queue runs the block synchronously on the posting (main) thread.
            unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            }
        })
        .collect()
}

fn notification_pid(notification: &NSNotification) -> Pid {
    // SAFETY: NSWorkspaceApplicationKey is an immortal constant.
    let key = unsafe { NSWorkspaceApplicationKey };
    notification
        .userInfo()
        .and_then(|info| info.objectForKey(key))
        .and_then(|app| app.downcast::<NSRunningApplication>().ok())
        .map_or(0, |app| app.processIdentifier())
}

pub fn list() -> Result<String, Report<PlatformError>> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    if !cf::is_trusted(false) {
        return Err(Report::new(PlatformError::NotTrusted));
    }
    let mut backend = MacBackend::new(mtm, Rc::new(Inbox::default()));
    Ok(crate::app::describe(&mut backend))
}

pub fn restore() -> Result<usize, Report<PlatformError>> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    if !cf::is_trusted(false) {
        return Err(Report::new(PlatformError::NotTrusted));
    }
    let mut backend = MacBackend::new(mtm, Rc::new(Inbox::default()));
    Ok(crate::app::rescue(&mut backend))
}

/// Debug builds only: shows the overlay and the menu bar item for a few seconds,
/// touching no windows, to check how they look.
#[cfg(debug_assertions)]
pub fn preview_ui() -> Result<(), Report<PlatformError>> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let screen = chrome::primary_frame(mtm);
    let status = spool_core::Status {
        windows: 4,
        column: Some((2, 4)),
        paused: false,
        workspace: (1, 1),
        display: Some(screen),
    };
    let mut menu = MenuBar::new(mtm, Rc::new(Inbox::default()));
    menu.set(&Tray::new(
        &status,
        &["ctrl+alt+h is taken by another app".to_owned()],
    ));
    let panel = OverlayPanel::new(mtm);
    let config = spool_core::Config::default();
    NSApplication::sharedApplication(mtm).finishLaunching();
    // The welcome sheet, then the command search, then the workspaces overview.
    let below_menu_bar = spool_core::Rect::new(
        screen.x,
        screen.y + 40.0,
        screen.width,
        screen.height - 40.0,
    );
    let sheets = chrome::ScenePanel::new(mtm, Rc::new(Inbox::default()), crate::scene::Slot::Panel);
    let shortcuts = crate::ui::Shortcuts::new(&config);
    sheets.show(&crate::sheet::sheet(&shortcuts, below_menu_bar, 1.0, true));
    pump_events(mtm, 4.0);
    let mut search = crate::sheet::Sheet::new(shortcuts.clone(), false);
    for key in [spool_core::Key::W, spool_core::Key::I, spool_core::Key::D] {
        search.key(key);
    }
    search.key(spool_core::Key::Down);
    sheets.show(&search.scene(below_menu_bar, 1.0));
    pump_events(mtm, 4.0);
    sheets.show(&crate::workspaces::scene(
        &sample_workspaces(below_menu_bar),
        |id| Some(format!("window {}", id.0)),
        1.0,
    ));
    pump_events(mtm, 4.0);
    sheets.hide();
    panel.show(&Overlay {
        text: "⚠ ctrl+alt+h is taken by another app".to_owned(),
        anchor: Anchor::Bottom,
        screen,
    });
    pump_events(mtm, 3.0);
    panel.hide();

    // The overview of a made-up strip, pinned so it takes clicks.
    let inbox = Rc::new(Inbox::default());
    let titles = [
        "general | Acme - Slack",
        "~/codes/spool",
        "Rust - the book",
        "Groceries",
        "main.rs — spool",
        "Inbox (3)",
    ];
    let title_of = |id: spool_core::WindowId| {
        let index = usize::try_from(id.0).ok()?.checked_sub(1)?;
        titles.get(index).map(|t| (*t).to_owned())
    };
    let map = crate::minimap::Minimap::new(
        &sample_overview(screen),
        crate::minimap::MapMode::Pinned,
        1.0,
    )
    .with_titles(title_of);
    let map = map.scene();
    let map_panel = chrome::ScenePanel::new(mtm, inbox.clone(), crate::scene::Slot::Map);
    map_panel.show(&map);
    // And the pill that flashes up after moving around.
    let glance = crate::minimap::Minimap::new(
        &sample_overview(below_menu_bar),
        crate::minimap::MapMode::Glance,
        1.0,
    )
    .with_titles(title_of);
    let pill = chrome::ScenePanel::new(mtm, Rc::new(Inbox::default()), crate::scene::Slot::Hints);
    pill.show(&glance.scene());
    // The active-window border, around a made-up window.
    let border = chrome::BorderPanel::new(mtm);
    border.show(&crate::ui::FocusBorder {
        window: spool_core::WindowId(0),
        frame: spool_core::Rect::new(screen.x + 200.0, screen.y + 150.0, 700.0, 450.0),
        color: crate::minimap::ACCENT,
        width: crate::ui::FOCUS_BORDER_WIDTH,
    });
    pump_events(mtm, 8.0);
    map_panel.hide();
    pill.hide();
    border.hide();
    // The hint bar, as when ctrl+opt are held for a moment.
    if let Some(bar) = crate::hints::scene(&shortcuts, below_menu_bar, 1.0) {
        let hints =
            chrome::ScenePanel::new(mtm, Rc::new(Inbox::default()), crate::scene::Slot::Hints);
        hints.show(&bar);
        pump_events(mtm, 4.0);
    }
    for raw in inbox.take() {
        if let Raw::SceneClick(_, at) = raw {
            println!("clicked {at:?}: window {:?}", map.hit(at));
        }
    }
    Ok(())
}

/// Three workspaces: two windows above, the sample strip, an empty one below.
#[cfg(debug_assertions)]
fn sample_workspaces(screen: spool_core::Rect) -> spool_core::Workspaces {
    let strip = sample_overview(screen);
    let above = spool_core::WorkspaceRow {
        columns: strip
            .columns
            .iter()
            .skip(strip.columns.len().saturating_sub(2))
            .cloned()
            .map(|mut c| {
                c.windows.iter_mut().for_each(|w| {
                    w.id = spool_core::WindowId(w.id.0 + 10);
                    w.focused = false;
                });
                c
            })
            .collect(),
        view: strip.view,
    };
    spool_core::Workspaces {
        area: strip.area,
        current: 1,
        rows: vec![
            above,
            spool_core::WorkspaceRow {
                columns: strip.columns,
                view: strip.view,
            },
            spool_core::WorkspaceRow {
                columns: Vec::new(),
                view: strip.view,
            },
        ],
    }
}

/// Six windows, one pair stacked, with the view on the second and third columns.
#[cfg(debug_assertions)]
fn sample_overview(screen: spool_core::Rect) -> spool_core::Overview {
    use spool_core::{OverviewColumn, OverviewWindow, Span, WindowId};
    let half = (screen.width - 10.0) / 2.0;
    let names: [&[(&str, &str)]; 5] = [
        &[("Slack", "com.tinyspeck.slackmacgap")],
        &[("Terminal", "com.apple.Terminal")],
        &[("Safari", "com.apple.Safari"), ("Notes", "com.apple.Notes")],
        &[("Code", "com.microsoft.VSCode")],
        &[("Mail", "com.apple.mail")],
    ];
    let mut id = 0;
    let columns = (0u32..)
        .zip(names)
        .map(|(i, apps)| OverviewColumn {
            span: Span {
                x: f64::from(i) * (half + 10.0),
                width: half,
            },
            windows: apps
                .iter()
                .map(|(name, app_id)| {
                    id += 1;
                    OverviewWindow {
                        id: WindowId(id),
                        app_id: (*app_id).to_owned(),
                        app_name: (*name).to_owned(),
                        focused: *name == "Terminal",
                    }
                })
                .collect(),
        })
        .collect();
    spool_core::Overview {
        area: screen,
        columns,
        view: Span {
            x: half + 10.0,
            width: screen.width,
        },
        workspace: 0,
        workspaces: 2,
    }
}

/// "com.brave.Browser" → "Brave Browser": the name of the app bundle Launch
/// Services finds for a bundle id, whether or not it's running.
pub fn installed_app_name(bundle_id: &str) -> Option<String> {
    let url = NSWorkspace::sharedWorkspace()
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))?;
    let path = url.path()?.to_string();
    std::path::Path::new(&path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
}
