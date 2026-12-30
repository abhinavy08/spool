//! The window manager's brain: owns one [`Strip`] per display and keeps real
//! windows in step with them through a [`Platform`].
//!
//! The engine never blocks and never owns a thread. A backend feeds it [`Event`]s
//! from the OS, calls [`Engine::flush`] once the burst is drained (so a flurry of
//! events costs one layout pass), and wakes it with [`Event::Tick`] at
//! [`Engine::next_wakeup`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::mem;
use std::time::{Duration, Instant};

use crate::command::Command;
use crate::config::Config;
use crate::geometry::{AppId, Display, DisplayId, Point, Rect, WindowId};
use crate::layout::{Direction, Span};
use crate::session::{Session, SessionColumn, SessionDisplay, SessionWindow, SessionWorkspace};
use crate::strip::{ColumnWidth, Focus, Slot, Strip};

/// Our own moves echo back as move/resize events, late. Wait this long after the
/// last one before deciding whether the user moved or resized a window.
const VERIFY_DELAY: Duration = Duration::from_millis(350);
/// After a scroll gesture stops, focus snaps to the middle column after this long.
const SNAP_DELAY: Duration = Duration::from_millis(250);
/// After we focus a window, focus events already in flight for other windows are stale.
const FOCUS_GRACE: Duration = Duration::from_millis(500);
/// Pixel slack when comparing a window's frame with the one we set.
const TOLERANCE: f64 = 2.0;
/// The narrowest shrink-width goes, as a share of the screen.
const MIN_COLUMN_SHARE: f64 = 0.1;
/// Time between animation frames (about 60 per second).
const FRAME: Duration = Duration::from_millis(16);
/// How many vanished windows' places are remembered.
const REMEMBERED: usize = 64;

/// Which windows a query covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    App(AppId),
}

/// A window the backend considers tileable: a normal, resizable, visible window
/// (not a dialog, panel, minimised or full-screen window).
#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub app: AppId,
    /// Matched against `ignored-apps`: bundle id, executable name or WM_CLASS.
    pub app_name: String,
    /// The app's name as people know it ("Ghostty"), for showing.
    pub app_label: String,
    pub frame: Rect,
    pub kind: WindowKind,
}

/// What a window is for, as far as the backend can tell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowKind {
    /// An ordinary app window: tiled.
    #[default]
    Normal,
    /// A dialog, picture-in-picture or always-on-top panel: left floating
    /// where the app put it, unless the user tiles it with `toggle-float`.
    Dialog,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusedWindow {
    pub window: WindowId,
    pub app: AppId,
}

/// Whether a [`WindowMove`] changes the window's size or only its position.
/// Position-only moves are much cheaper on every platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resize {
    Keep,
    Apply,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowMove {
    pub window: WindowId,
    pub frame: Rect,
    pub resize: Resize,
}

/// What the engine needs from an OS. One implementation per platform.
pub trait Platform {
    /// All displays, the primary (menu bar / taskbar) one first.
    fn displays(&mut self) -> Vec<Display>;
    /// A display's name as the user knows it ("LG HDR 4K", "HDMI-1"), for
    /// `[displays]` rules. Empty by default.
    fn display_name(&mut self, _display: DisplayId) -> String {
        String::new()
    }
    /// Every tileable window in `scope`, on the current macOS Space / virtual desktop.
    /// Windows that drop out of this list leave the strip, and come back when they reappear.
    fn windows(&mut self, scope: Scope) -> Vec<WindowInfo>;
    fn focused_window(&mut self) -> Option<FocusedWindow>;
    fn frame(&mut self, window: WindowId) -> Option<Rect>;
    /// Applies a batch of moves; backends may reorder or batch them.
    fn set_frames(&mut self, moves: &[WindowMove]);
    /// Raises and focuses a window, activating its app.
    fn focus(&mut self, window: WindowId);
    /// Asks a window to close, as its close button would (the app may ask to
    /// save first). It leaves the strip when the OS reports it gone.
    fn close(&mut self, window: WindowId);
    /// The user is dragging something: hold off judging window geometry.
    fn mouse_button_down(&mut self) -> bool;
    /// Windows start sliding (a burst of [`Platform::set_frames`] calls, one
    /// per frame, follows) or have stopped. A backend can hold expensive
    /// per-move setup for the whole slide. Does nothing by default.
    fn animation(&mut self, _state: Animation) {}

    /// Keeps a window above all others, or stops. Does nothing by default:
    /// macOS has no way for one app to do it to another's windows.
    fn pin(&mut self, _window: WindowId, _pin: Pin) {}
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// First event: discover existing windows, keeping their left-to-right order.
    Started,
    /// Windows may have appeared or gone (created, closed, minimised, hidden...).
    WindowsChanged(Scope),
    AppTerminated(AppId),
    /// A window was closed or minimised.
    WindowGone(WindowId),
    /// OS focus moved (click, app switcher, Dock).
    FocusChanged,
    /// A window moved or resized, possibly because we moved it.
    WindowGeometryChanged(WindowId),
    DisplaysChanged,
    Command(Command),
    /// The user picked this window (in the overview): focus it and scroll to it.
    FocusWindow(WindowId),
    /// Jump to an app (by id, as in `ignored-apps`): to its next window after
    /// the focused one, in strip order, the active display first.
    FocusApp(String),
    /// Bring an app's nearest window beside the focused one, the two sharing
    /// the screen half and half. With no window of the app yet, its next new
    /// window (within a few seconds, while the app opens) goes there.
    BringApp(String),
    /// A scroll gesture with the scroll modifiers held, at a screen point.
    Scroll {
        delta: f64,
        at: Point,
    },
    /// [`Engine::next_wakeup`] has passed.
    Tick,
}

/// A snapshot of the active display's strip: what the overview draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Overview {
    /// The display's usable area, in screen coordinates.
    pub area: Rect,
    /// Every column, left to right; spans are in strip coordinates.
    pub columns: Vec<OverviewColumn>,
    /// The part of the strip that is on screen.
    pub view: Span,
    /// Which of the display's workspaces this strip is, from 0 at the top.
    pub workspace: usize,
    /// How many workspaces the display has.
    pub workspaces: usize,
}

/// Every workspace of a display, for the workspaces overview.
#[derive(Clone, Debug, PartialEq)]
pub struct Workspaces {
    /// The display's usable area, in screen coordinates.
    pub area: Rect,
    /// Which row is the workspace on screen.
    pub current: usize,
    /// Top to bottom.
    pub rows: Vec<WorkspaceRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceRow {
    /// Left to right; spans are in strip coordinates. Empty for an empty workspace.
    pub columns: Vec<OverviewColumn>,
    /// The part of the strip that is on screen when this workspace is.
    pub view: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverviewColumn {
    pub span: Span,
    /// Top to bottom.
    pub windows: Vec<OverviewWindow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverviewWindow {
    pub id: WindowId,
    /// The app's id (bundle id, executable name, WM_CLASS), for its icon.
    pub app_id: String,
    /// The app's name as people know it.
    pub app_name: String,
    /// The strip's focused window.
    pub focused: bool,
}

/// A window as the quick switcher lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedWindow {
    pub id: WindowId,
    /// The app's id (bundle id, executable name, WM_CLASS).
    pub app_name: String,
    /// The app's name as people know it.
    pub app_label: String,
    pub place: WindowPlace,
}

/// Where a listed window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowPlace {
    /// In a display's current strip.
    Strip,
    /// On a workspace that isn't showing.
    OtherWorkspace,
    Floating,
}

/// A window floated by hand or by its app's rule.
#[derive(Clone, Debug)]
struct Floated {
    id: WindowId,
    /// The app's id (bundle id, executable name, WM_CLASS).
    app: String,
    /// The app's name as people know it.
    label: String,
}

impl Floated {
    fn new(info: &WindowInfo) -> Floated {
        Floated {
            id: info.id,
            app: info.app_name.clone(),
            label: info.app_label.clone(),
        }
    }

    fn of(id: WindowId, m: &Managed) -> Floated {
        Floated {
            id,
            app: m.app_name.clone(),
            label: m.app_label.clone(),
        }
    }
}

/// Whether a layout pass may scroll the viewport to show the focused column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Keep,
    Reveal,
}

/// See [`Event::BringApp`].
#[derive(Clone, Debug)]
struct PendingBring {
    app: String,
    /// The window to put the app's new window beside.
    anchor: WindowId,
    until: Instant,
}

/// How long [`Event::BringApp`] waits for an app that has no window yet.
const BRING_WAIT: Duration = Duration::from_secs(5);

/// See [`Platform::animation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Animation {
    Running,
    Stopped,
}

/// See [`Platform::pin`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
    On,
    Off,
}

/// Whether a layout pass may slide windows (when animation is on) or jumps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    Animate,
    Jump,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pass {
    view: View,
    motion: Motion,
}

/// Up or down the workspaces of a display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Vertical {
    Up,
    Down,
}

/// A display's workspaces other than the active one.
#[derive(Debug, Default)]
struct Hidden {
    /// Above the active one, nearest last.
    above: Vec<Strip>,
    /// Below it, nearest first.
    below: Vec<Strip>,
}

impl Hidden {
    fn strips(&self) -> impl Iterator<Item = &Strip> {
        self.above.iter().chain(&self.below)
    }

    /// Takes a closed window out; a workspace left empty goes too.
    fn remove(&mut self, id: WindowId) {
        for strip in self.above.iter_mut().chain(&mut self.below) {
            strip.remove(id);
        }
        self.above.retain(|s| !s.is_empty());
        self.below.retain(|s| !s.is_empty());
    }

    /// How many switches, and which way, reach the workspace holding `id`.
    fn steps_to(&self, id: WindowId) -> Option<(Vertical, usize)> {
        if let Some(i) = self.above.iter().position(|s| s.contains(id)) {
            return Some((Vertical::Up, self.above.len() - i));
        }
        let i = self.below.iter().position(|s| s.contains(id))?;
        Some((Vertical::Down, i + 1))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Tiling,
    Paused,
}

/// Whether the first scan tiles the windows it finds or leaves them floating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Existing {
    Tile,
    Leave,
}

/// Where a window was when it left the strip (closed, minimised, moved to another
/// Space), so that it can come back to the same place.
#[derive(Clone, Copy, Debug)]
struct Remembered {
    window: WindowId,
    display: DisplayId,
    index: usize,
    /// The first window of the column on its left, to re-insert after.
    left: Option<WindowId>,
    /// Another window of its column, if it was stacked.
    stacked_with: Option<WindowId>,
    width: ColumnWidth,
}

impl Remembered {
    fn of(strip: &Strip, display: DisplayId, window: WindowId) -> Option<Remembered> {
        let (index, _) = strip.location(window)?;
        let columns = strip.columns();
        let column = columns.get(index)?;
        Some(Remembered {
            window,
            display,
            index,
            left: index
                .checked_sub(1)
                .and_then(|i| columns.get(i))
                .and_then(|c| c.windows().first().copied()),
            stacked_with: column.windows().iter().copied().find(|&w| w != window),
            width: column.width(),
        })
    }
}

/// One window sliding from `from` to `to`, then settling at `end` (`to`, or a
/// parking spot when it slides off screen).
#[derive(Clone, Copy, Debug)]
struct Track {
    window: WindowId,
    display: DisplayId,
    start: Instant,
    from: Rect,
    to: Rect,
    end: Rect,
}

/// A window whose target frame changed in a layout pass.
struct Change {
    window: WindowId,
    display: DisplayId,
    /// Where it appears to be now, on the strip's coordinates.
    from: Option<Rect>,
    /// Its slot in the strip.
    slot: Rect,
    /// Its final frame: the slot, or a parking spot.
    end: Rect,
}

#[derive(Debug)]
struct Managed {
    app: AppId,
    app_name: String,
    app_label: String,
    /// The final frame we last asked for. Geometry that matches it is our own doing.
    last_applied: Option<Rect>,
    /// The frame we last actually set (mid-animation, an in-between one).
    shown: Option<Rect>,
    /// Its slot in the strip at the last layout, even while parked.
    slot: Option<Rect>,
    /// Parked in a corner because its column is outside the viewport.
    parked: bool,
    /// The mouse was down while it moved: the user is dragging it.
    user_touched: bool,
}

/// A summary for status displays and logs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    pub windows: usize,
    /// `(focused column, column count)` on the active display, both 1-based count.
    pub column: Option<(usize, usize)>,
    /// Tiling is paused: windows are left where they are.
    pub paused: bool,
    /// `(workspace, workspace count)` on the active display, 1-based.
    pub workspace: (usize, usize),
    /// The active display's frame, for placing overlays.
    pub display: Option<Rect>,
}

#[derive(Debug)]
pub struct Engine {
    config: Config,
    displays: Vec<Display>,
    strips: HashMap<DisplayId, Strip>,
    windows: HashMap<WindowId, Managed>,
    floating: HashSet<WindowId>,
    /// Dialog-like windows the user tiled anyway with `toggle-float`.
    tile_anyway: HashSet<WindowId>,
    /// Windows floated by hand (`toggle-float`) or by an app's `float` rule,
    /// oldest first, with their app: what `focus-floating` cycles through.
    floated: Vec<Floated>,
    /// Floating windows hidden by their app key, with the frame each comes
    /// back to; oldest first.
    stowed: Vec<(WindowId, Rect)>,
    /// Windows the backend was told to keep on top.
    pinned: HashSet<WindowId>,
    /// Each display's workspaces other than the active one, which is in
    /// `strips`. Their windows are parked out of sight.
    hidden: HashMap<DisplayId, Hidden>,
    /// Windows of a workspace just switched away from, and where to park them.
    to_park: Vec<(WindowId, Rect)>,
    /// The last run's arrangement, used once by the first scan.
    restore_hint: Option<Session>,
    /// Something changed that a saved session should know about.
    session_changed: bool,
    /// What the backend calls each display, for `[displays]` rules.
    display_names: HashMap<DisplayId, String>,
    /// Windows of floating apps already seen, so each is sized only when it
    /// first appears.
    placed: HashSet<WindowId>,
    /// Tiled windows whose app a config reload made floating, to take out
    /// of the strip at the next flush.
    to_float: Vec<WindowId>,
    active_display: Option<DisplayId>,
    pending_focus: Option<(WindowId, Instant)>,
    verify: HashSet<WindowId>,
    verify_at: Option<Instant>,
    snap_at: Option<(DisplayId, Instant)>,
    dirty: HashMap<DisplayId, Pass>,
    focus_request: Option<WindowId>,
    mode: Mode,
    remembered: VecDeque<Remembered>,
    tracks: Vec<Track>,
    next_frame: Option<Instant>,
    last_focused: Option<WindowId>,
    previous_focused: Option<WindowId>,
    /// An app asked to come beside a window before it had one to bring.
    bring_pending: Option<PendingBring>,
    /// The window the OS last said (or we last made) active, tiled or not.
    os_focus: Option<WindowId>,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            displays: Vec::new(),
            strips: HashMap::new(),
            windows: HashMap::new(),
            floating: HashSet::new(),
            tile_anyway: HashSet::new(),
            floated: Vec::new(),
            stowed: Vec::new(),
            pinned: HashSet::new(),
            display_names: HashMap::new(),
            hidden: HashMap::new(),
            restore_hint: None,
            session_changed: false,
            to_park: Vec::new(),
            placed: HashSet::new(),
            to_float: Vec::new(),
            active_display: None,
            pending_focus: None,
            verify: HashSet::new(),
            verify_at: None,
            snap_at: None,
            dirty: HashMap::new(),
            focus_request: None,
            mode: Mode::Tiling,
            remembered: VecDeque::new(),
            tracks: Vec::new(),
            next_frame: None,
            last_focused: None,
            previous_focused: None,
            bring_pending: None,
            os_focus: None,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Swaps in a new config; takes effect at the next [`Engine::flush`].
    pub fn set_config(&mut self, config: Config) {
        self.config = config;
        let ignored: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|(id, m)| {
                self.config.is_floating_app(&m.app_name) && !self.tile_anyway.contains(id)
            })
            .map(|(&id, _)| id)
            .collect();
        self.to_float.extend(ignored);
        self.mark_all();
    }

    pub fn status(&self) -> Status {
        let column = self
            .current_display()
            .and_then(|d| self.strips.get(&d))
            .filter(|s| !s.is_empty())
            .map(|s| (s.focused_index() + 1, s.columns().len()));
        Status {
            windows: self.windows.len(),
            column,
            paused: self.mode == Mode::Paused,
            workspace: self
                .current_display()
                .map_or((1, 1), |d| self.workspace_position(d)),
            display: self
                .current_display()
                .and_then(|d| self.display(d))
                .map(|d| d.frame),
        }
    }

    /// The active display's strip, measured for drawing a map of it. `None`
    /// when there is nothing to show (no windows, or tiling paused).
    pub fn overview(&self) -> Option<Overview> {
        let d = self.current_display()?;
        let area = self.display(d)?.area;
        let strip = self.strips.get(&d).filter(|s| !s.is_empty())?;
        let vw = self.config.layout_settings().viewport_width(&area);
        Some(Overview {
            area,
            columns: self.overview_columns(strip, &area),
            view: Span {
                x: strip.viewport_x,
                width: vw,
            },
            workspace: self.hidden.get(&d).map_or(0, |h| h.above.len()),
            workspaces: self
                .hidden
                .get(&d)
                .map_or(1, |h| h.above.len() + h.below.len() + 1),
        })
    }

    /// Every workspace of the display in use, top to bottom, for the
    /// workspaces overview. The current one may be empty; the others never are.
    pub fn workspaces(&self) -> Option<Workspaces> {
        let d = self.current_display()?;
        let area = self.display(d)?.area;
        let vw = self.config.layout_settings().viewport_width(&area);
        let empty = Strip::default();
        let current = self.strips.get(&d).unwrap_or(&empty);
        let (above, below) = self
            .hidden
            .get(&d)
            .map_or((&[][..], &[][..]), |h| (&h.above[..], &h.below[..]));
        let rows = above
            .iter()
            .chain(std::iter::once(current))
            .chain(below)
            .map(|strip| WorkspaceRow {
                columns: self.overview_columns(strip, &area),
                view: Span {
                    x: strip.viewport_x,
                    width: vw,
                },
            })
            .collect();
        Some(Workspaces {
            area,
            current: above.len(),
            rows,
        })
    }

    /// A strip's columns as the overviews show them, in strip coordinates.
    fn overview_columns(&self, strip: &Strip, area: &Rect) -> Vec<OverviewColumn> {
        let s = self.config.layout_settings();
        let focused = strip.focused_window();
        strip
            .columns()
            .iter()
            .zip(strip.spans(s.viewport_width(area), s.gap))
            .map(|(column, span)| OverviewColumn {
                span,
                windows: column
                    .windows()
                    .iter()
                    .map(|&id| {
                        let managed = self.windows.get(&id);
                        OverviewWindow {
                            id,
                            app_id: managed.map(|m| m.app_name.clone()).unwrap_or_default(),
                            app_name: managed.map(|m| m.app_label.clone()).unwrap_or_default(),
                            focused: Some(id) == focused,
                        }
                    })
                    .collect(),
            })
            .collect()
    }

    /// The strip of a display, for inspection.
    pub fn strip(&self, display: DisplayId) -> Option<&Strip> {
        self.strips.get(&display)
    }

    /// When the backend must send [`Event::Tick`].
    pub fn next_wakeup(&self) -> Option<Instant> {
        [
            self.verify_at,
            self.snap_at.map(|(_, at)| at),
            self.next_frame,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn handle<P: Platform>(&mut self, p: &mut P, event: Event, now: Instant) {
        if self.bring_pending.as_ref().is_some_and(|b| b.until <= now) {
            self.bring_pending = None;
        }
        if self.mode == Mode::Paused {
            if event == Event::Command(Command::TogglePause) {
                self.resume(p, now);
            }
            return;
        }
        match event {
            Event::Started => {
                self.refresh_displays(p);
                let existing = if self.config.tile_existing {
                    Existing::Tile
                } else {
                    Existing::Leave
                };
                self.discover(p, existing);
                self.apply_layout();
                self.follow_focus(p, now);
            }
            Event::WindowsChanged(scope) => self.reconcile(p, scope),
            Event::AppTerminated(app) => {
                let ids: Vec<WindowId> = self
                    .windows
                    .iter()
                    .filter(|(_, m)| m.app == app)
                    .map(|(&id, _)| id)
                    .collect();
                ids.into_iter().for_each(|id| self.remove(id));
            }
            Event::WindowGone(id) => self.remove(id),
            Event::FocusChanged => self.follow_focus(p, now),
            Event::WindowGeometryChanged(id) => {
                if let Some(m) = self.windows.get_mut(&id) {
                    m.user_touched |= p.mouse_button_down();
                    self.verify.insert(id);
                    self.verify_at = Some(now + VERIFY_DELAY);
                }
            }
            Event::DisplaysChanged => self.refresh_displays(p),
            Event::Command(command) => self.command(p, command),
            Event::FocusWindow(id) => self.focus_window(id),
            Event::FocusApp(app) => self.focus_app(p, &app),
            Event::BringApp(app) => self.bring_app(app, now),
            Event::Scroll { delta, at } => self.scroll(delta, at, now),
            Event::Tick => self.tick(p, now),
        }
    }

    /// Applies every pending layout in one batch (or starts sliding windows there,
    /// when animation is on), steps any running animation, then focuses.
    pub fn flush<P: Platform>(&mut self, p: &mut P, now: Instant) {
        for id in mem::take(&mut self.to_float) {
            if let Some(floated) = self.windows.get(&id).map(|m| Floated::of(id, m)) {
                self.float_out(p, id);
                self.placed.insert(id);
                self.floated.push(floated);
            }
        }
        self.sync_pins(p);
        let animate = self.config.animation_ms > 0;
        let mut moves = Vec::new();
        for (id, spot) in mem::take(&mut self.to_park) {
            self.tracks.retain(|t| t.window != id);
            moves.extend(self.show(id, spot));
        }
        let mut started = false;
        for (d, pass) in mem::take(&mut self.dirty) {
            for change in self.layout(d, pass.view) {
                let from = change
                    .from
                    .filter(|f| animate && pass.motion == Motion::Animate && *f != change.slot);
                self.tracks.retain(|t| t.window != change.window);
                match from {
                    Some(from) => {
                        self.tracks.push(Track {
                            window: change.window,
                            display: change.display,
                            start: now,
                            from,
                            to: change.slot,
                            end: change.end,
                        });
                        started = true;
                    }
                    None => moves.extend(self.show(change.window, change.end)),
                }
            }
        }
        if !moves.is_empty() {
            p.set_frames(&moves);
        }
        if started && self.next_frame.is_none() {
            p.animation(Animation::Running);
        }
        if started || self.next_frame.is_some_and(|t| t <= now) {
            self.step_animation(p, now);
        }
        if let Some(id) = self.focus_request.take() {
            p.focus(id);
            self.os_focus = Some(id);
            self.pending_focus = Some((id, now + FOCUS_GRACE));
        }
        self.note_focus();
    }

    /// Puts every managed window fully on screen, e.g. before quitting, so none is
    /// left stranded in a parking corner.
    pub fn restore<P: Platform>(&mut self, p: &mut P) {
        self.pinned.drain().for_each(|id| p.pin(id, Pin::Off));
        self.tracks.clear();
        if self.next_frame.take().is_some() {
            p.animation(Animation::Stopped);
        }
        let s = self.config.layout_settings();
        let stowed = mem::take(&mut self.stowed)
            .into_iter()
            .map(|(window, frame)| WindowMove {
                window,
                frame,
                resize: Resize::Keep,
            });
        let moves: Vec<WindowMove> = self
            .displays
            .iter()
            .flat_map(|display| {
                let hidden = self.hidden.get(&display.id);
                self.strips
                    .get(&display.id)
                    .into_iter()
                    .chain(hidden.into_iter().flat_map(Hidden::strips))
                    .map(move |strip| (display, strip))
            })
            .flat_map(|(display, strip)| {
                strip
                    .placements(&display.area, &s)
                    .into_iter()
                    .map(|pl| WindowMove {
                        window: pl.window,
                        frame: pl.frame.clamped_into(&display.area),
                        resize: Resize::Apply,
                    })
            })
            .chain(stowed)
            .collect();
        p.set_frames(&moves);
    }

    // ---- commands ----

    fn command<P: Platform>(&mut self, p: &mut P, command: Command) {
        match command {
            Command::Retile => {
                self.windows.values_mut().for_each(Managed::forget);
                self.reconcile(p, Scope::All);
                self.mark_all();
                return;
            }
            Command::ToggleFloat => return self.toggle_float(p),
            Command::FocusFloating => return self.focus_floating(p),
            Command::CloseWindow => {
                // The window the OS has focused, so a floating one closes too.
                let target = p.focused_window().map(|f| f.window).or_else(|| {
                    self.current_display()
                        .and_then(|d| self.strips.get(&d))
                        .and_then(Strip::focused_window)
                });
                if let Some(window) = target {
                    p.close(window);
                }
                return;
            }
            Command::MoveToNextDisplay => return self.move_to_next_display(),
            Command::MoveStripToNextDisplay => return self.move_strip_to_next_display(),
            Command::FocusNextDisplay => return self.focus_next_display(),
            Command::FocusWorkspaceUp => return self.focus_workspace(Vertical::Up),
            Command::FocusWorkspaceDown => return self.focus_workspace(Vertical::Down),
            Command::MoveToWorkspaceUp => return self.move_to_workspace(Vertical::Up),
            Command::MoveToWorkspaceDown => return self.move_to_workspace(Vertical::Down),
            Command::TogglePause => return self.pause(p),
            Command::FocusPrevious => return self.focus_previous(),
            Command::BringPrevious => return self.bring_previous(),
            Command::ApplyLayout => return self.apply_layout(),
            c if c.is_app_level() => return,
            _ => {}
        }

        let Some(d) = self.current_display() else {
            return;
        };
        let Some(area) = self.display(d).map(|display| display.area) else {
            return;
        };
        let s = self.config.layout_settings();
        let name = self.display_names.get(&d).map_or("", String::as_str);
        let presets = self.config.width_presets_for(name);
        let resize_step = self.config.resize_step;
        let Some(strip) = self.strips.get_mut(&d).filter(|s| !s.is_empty()) else {
            return;
        };
        let before = strip.focused_window();
        let mut view = View::Reveal;
        match command {
            Command::FocusLeft => _ = strip.focus_left(),
            Command::FocusRight => _ = strip.focus_right(),
            Command::FocusUp => _ = strip.focus_up(),
            Command::FocusDown => _ = strip.focus_down(),
            Command::FocusFirst => _ = strip.focus_first(),
            Command::FocusLast => _ = strip.focus_last(),
            Command::FocusColumn(n) => _ = strip.focus_column(n.index()),
            Command::MoveLeft => _ = strip.move_column_left(),
            Command::MoveRight => _ = strip.move_column_right(),
            Command::MoveUp => _ = strip.move_window_up(),
            Command::MoveDown => _ = strip.move_window_down(),
            Command::ConsumeIntoLeft => _ = strip.consume_into_left(),
            Command::Expel => _ = strip.expel(),
            Command::ToggleFullWidth => strip.toggle_full_width(),
            Command::GrowWidth | Command::ShrinkWidth => {
                let vw = s.viewport_width(&area);
                let step = if command == Command::GrowWidth {
                    resize_step
                } else {
                    -resize_step
                };
                if let Some(width) = strip.focused_column().map(|c| c.width()) {
                    let pixels =
                        (width.pixels(vw, s.gap) + step * vw).clamp(MIN_COLUMN_SHARE * vw, vw);
                    // A share, not pixels, so it scales with the display like a preset.
                    let share = ((pixels + s.gap) / (vw + s.gap)).min(1.0);
                    strip.set_focused_width(ColumnWidth::Fraction(share));
                }
            }
            Command::GrowHeight => _ = strip.resize_focused_row(resize_step),
            Command::ShrinkHeight => _ = strip.resize_focused_row(-resize_step),
            Command::CycleWidth | Command::CycleWidthBack => {
                let direction = if command == Command::CycleWidth {
                    Direction::Forward
                } else {
                    Direction::Backward
                };
                if let Some(width) = strip.focused_column().map(|c| c.width()) {
                    let vw = s.viewport_width(&area);
                    strip.set_focused_width(width.cycled(presets, vw, s.gap, direction));
                }
            }
            Command::Center => {
                strip.center_focused(&area, &s);
                view = View::Keep;
            }
            Command::Retile
            | Command::ToggleFloat
            | Command::FocusFloating
            | Command::CloseWindow
            | Command::MoveToNextDisplay
            | Command::MoveStripToNextDisplay
            | Command::FocusNextDisplay
            | Command::FocusWorkspaceUp
            | Command::FocusWorkspaceDown
            | Command::MoveToWorkspaceUp
            | Command::MoveToWorkspaceDown
            | Command::TogglePause
            | Command::FocusPrevious
            | Command::BringPrevious
            | Command::ApplyLayout
            | Command::ShowShortcuts
            | Command::ToggleOverview
            | Command::ToggleWorkspaces
            | Command::Switcher
            | Command::OpenConfig
            | Command::OpenLog
            | Command::ReloadConfig
            | Command::Quit => {}
        }
        let after = strip.focused_window();
        self.mark(d, view);
        if after != before {
            self.focus_request = after;
        }
    }

    /// Puts every window back on screen and stops managing them until resumed.
    fn pause<P: Platform>(&mut self, p: &mut P) {
        self.restore(p);
        self.strips.values_mut().for_each(|s| *s = Strip::default());
        self.hidden.clear();
        self.to_park.clear();
        self.windows.clear();
        self.floating.clear();
        self.floated.clear();
        self.placed.clear();
        self.tile_anyway.clear();
        self.verify.clear();
        self.remembered.clear();
        self.dirty.clear();
        (
            self.verify_at,
            self.snap_at,
            self.focus_request,
            self.pending_focus,
        ) = (None, None, None, None);
        (self.last_focused, self.previous_focused) = (None, None);
        self.mode = Mode::Paused;
    }

    /// Tiles everything again, in the windows' current left-to-right order.
    fn resume<P: Platform>(&mut self, p: &mut P, now: Instant) {
        self.mode = Mode::Tiling;
        self.refresh_displays(p);
        self.discover(p, Existing::Tile);
        self.follow_focus(p, now);
    }

    fn focus_previous(&mut self) {
        if let Some(target) = self.previous_focused {
            self.focus_window(target);
        }
    }

    /// Where the active window is on screen, for drawing a border around
    /// it: only while a tiled, on-screen window really has the OS's focus.
    pub fn focus_frame(&self) -> Option<(WindowId, Rect)> {
        if self.mode == Mode::Paused {
            return None;
        }
        let id = self
            .focused_tiled()
            .filter(|&id| self.os_focus == Some(id))?;
        let m = self.windows.get(&id).filter(|m| !m.parked)?;
        Some((id, m.shown.or(m.last_applied)?))
    }

    /// The tiled window that has focus on the active display.
    fn focused_tiled(&self) -> Option<WindowId> {
        self.current_display()
            .and_then(|d| self.strips.get(&d))
            .and_then(Strip::focused_window)
    }

    /// Arranges each display's windows as `[[layout]]` says: one window of
    /// each named app per column, the first one in strip order not already
    /// used, so an app named twice gives its second window.
    fn apply_layout(&mut self) {
        if self.config.layout.is_empty() {
            return;
        }
        let ids: Vec<DisplayId> = self.strips.keys().copied().collect();
        for d in ids {
            let Some(strip) = self.strips.get_mut(&d) else {
                continue;
            };
            let mut free: Vec<WindowId> = strip.windows().collect();
            let widths: HashMap<WindowId, ColumnWidth> = strip
                .columns()
                .iter()
                .flat_map(|c| c.windows().iter().map(move |&w| (w, c.width())))
                .collect();
            let windows = &self.windows;
            let plan: Vec<(Vec<WindowId>, ColumnWidth)> = self
                .config
                .layout
                .iter()
                .filter_map(|column| {
                    let picked: Vec<WindowId> = column
                        .apps
                        .iter()
                        .filter_map(|app| {
                            let i = free.iter().position(|id| {
                                windows
                                    .get(id)
                                    .is_some_and(|m| m.app_name.eq_ignore_ascii_case(app))
                            })?;
                            Some(free.remove(i))
                        })
                        .collect();
                    let first = *picked.first()?;
                    let width = column
                        .width
                        .map(ColumnWidth::Fraction)
                        .or_else(|| widths.get(&first).copied())?;
                    Some((picked, width))
                })
                .collect();
            if !plan.is_empty() {
                strip.arrange(plan);
                self.mark(d, View::Reveal);
            }
        }
    }

    fn bring_previous(&mut self) {
        if let (Some(anchor), Some(target)) = (self.focused_tiled(), self.previous_focused) {
            self.bring_beside(anchor, target);
        }
    }

    fn bring_app(&mut self, app: String, now: Instant) {
        let Some(anchor) = self.focused_tiled() else {
            return;
        };
        let is_app = |id: &WindowId| {
            self.windows
                .get(id)
                .is_some_and(|m| m.app_name.eq_ignore_ascii_case(&app))
        };
        let target = self
            .windows_from_focus()
            .into_iter()
            .find(|id| *id != anchor && is_app(id));
        match target {
            Some(target) => self.bring_beside(anchor, target),
            // The app is opening (or has no window yet): place its next one.
            None if !self.has_windows_of(&app) => {
                self.bring_pending = Some(PendingBring {
                    app,
                    anchor,
                    until: now + BRING_WAIT,
                });
            }
            None => {}
        }
    }

    /// Puts `target` in its own column just right of `anchor`'s, both half the
    /// screen wide, and scrolls so the two fill the screen together.
    fn bring_beside(&mut self, anchor: WindowId, target: WindowId) {
        if anchor == target {
            return;
        }
        let (Some(d), Some(from)) = (self.display_of(anchor), self.display_of(target)) else {
            return;
        };
        let Some(area) = self.display(d).map(|display| display.area) else {
            return;
        };
        let s = self.config.layout_settings();
        if let Some(strip) = self.strips.get_mut(&from) {
            strip.remove(target);
        }
        if from != d {
            self.mark(from, View::Reveal);
        }
        let Some(strip) = self.strips.get_mut(&d) else {
            return;
        };
        let half = ColumnWidth::Fraction(0.5);
        strip.focus(anchor);
        strip.set_width_of(anchor, half);
        strip.insert(target, half, Slot::AfterFocused, Focus::Take);
        // Two halves fill the viewport exactly: start it at the left one.
        let vw = s.viewport_width(&area);
        if let Some(span) = strip
            .location(anchor)
            .and_then(|(c, _)| strip.spans(vw, s.gap).get(c).copied())
        {
            strip.viewport_x = span.x;
        }
        self.active_display = Some(d);
        self.mark(d, View::Keep);
        self.focus_request = Some(target);
    }

    /// Every tiled window in strip order: the active display first, then the
    /// others in display order. Starts just after the focused window, so the
    /// first match is "the next one".
    fn windows_from_focus(&self) -> Vec<WindowId> {
        let current = self.current_display();
        let order = current.into_iter().chain(
            self.displays
                .iter()
                .map(|d| d.id)
                .filter(|&d| Some(d) != current),
        );
        let all: Vec<WindowId> = order
            .filter_map(|d| self.strips.get(&d))
            .flat_map(Strip::windows)
            .collect();
        let focused = current
            .and_then(|d| self.strips.get(&d))
            .and_then(Strip::focused_window);
        let split = focused
            .and_then(|f| all.iter().position(|&id| id == f))
            .map_or(0, |i| i + 1);
        all[split..].iter().chain(&all[..split]).copied().collect()
    }

    /// Every window Spool knows, in the order a switcher offers them: the
    /// window focused before this one first (so a bare Enter goes back), then
    /// the strips from the focused window on, the other workspaces, and the
    /// floating windows.
    pub fn windows(&self) -> Vec<ListedWindow> {
        let tiled = |id: WindowId, place| {
            self.windows.get(&id).map(|m| ListedWindow {
                id,
                app_name: m.app_name.clone(),
                app_label: m.app_label.clone(),
                place,
            })
        };
        let previous = self
            .previous_focused
            .filter(|&p| Some(p) != self.last_focused);
        let strips = self.windows_from_focus().into_iter();
        let hidden = self
            .hidden
            .values()
            .flat_map(Hidden::strips)
            .flat_map(Strip::windows);
        let floating = self.floated.iter().map(|f| ListedWindow {
            id: f.id,
            app_name: f.app.clone(),
            app_label: f.label.clone(),
            place: WindowPlace::Floating,
        });
        let mut listed: Vec<ListedWindow> = previous
            .into_iter()
            .chain(strips)
            .filter_map(|id| tiled(id, WindowPlace::Strip))
            .chain(hidden.filter_map(|id| tiled(id, WindowPlace::OtherWorkspace)))
            .chain(floating)
            .collect();
        let mut seen = HashSet::new();
        listed.retain(|w| seen.insert(w.id));
        // The previous window may sit on a hidden workspace.
        if let Some(first) = listed.first_mut()
            && self
                .hidden
                .values()
                .any(|h| h.strips().any(|s| s.contains(first.id)))
        {
            first.place = WindowPlace::OtherWorkspace;
        }
        listed
    }

    /// Whether any of an app's windows is tiled or floating.
    pub fn has_windows_of(&self, app: &str) -> bool {
        self.windows
            .values()
            .map(|m| &m.app_name)
            .chain(self.floated.iter().map(|f| &f.app))
            .any(|a| a.eq_ignore_ascii_case(app))
    }

    /// The app's next tiled window, else its floating ones in turn.
    fn focus_app<P: Platform>(&mut self, p: &mut P, app: &str) {
        if self.toggle_floating_app(p, app) {
            return;
        }
        let target = self.windows_from_focus().into_iter().find(|id| {
            self.windows
                .get(id)
                .is_some_and(|m| m.app_name.eq_ignore_ascii_case(app))
        });
        if let Some(target) = target {
            self.focus_window(target);
            return;
        }
        let floating: Vec<WindowId> = self
            .floated
            .iter()
            .filter(|f| f.app.eq_ignore_ascii_case(app))
            .map(|f| f.id)
            .filter(|&w| p.frame(w).is_some())
            .collect();
        if let Some(id) = self.next_floating(p, &floating) {
            self.focus_request = Some(id);
        }
    }

    /// For an app's floating windows the app key shows and hides them, like a
    /// drop-down: pressed while one of them is in front, all of them go to
    /// a corner (1 px showing) and focus returns to the strip; pressed again,
    /// they come back where they were. False when it doesn't apply.
    fn toggle_floating_app<P: Platform>(&mut self, p: &mut P, app: &str) -> bool {
        let of_app = |floated: &[Floated], id: WindowId| {
            floated
                .iter()
                .any(|f| f.id == id && f.app.eq_ignore_ascii_case(app))
        };
        let (back, still): (Vec<_>, Vec<_>) = mem::take(&mut self.stowed)
            .into_iter()
            .partition(|&(id, _)| of_app(&self.floated, id));
        self.stowed = still;
        if let Some(&(front, _)) = back.last() {
            let moves: Vec<WindowMove> = back
                .iter()
                .map(|&(window, frame)| WindowMove {
                    window,
                    frame,
                    resize: Resize::Keep,
                })
                .collect();
            p.set_frames(&moves);
            self.focus_request = Some(front);
            return true;
        }
        let in_front = p
            .focused_window()
            .is_some_and(|f| of_app(&self.floated, f.window));
        if !in_front {
            return false;
        }
        let ids: Vec<WindowId> = self
            .floated
            .iter()
            .filter(|f| f.app.eq_ignore_ascii_case(app))
            .map(|f| f.id)
            .collect();
        let mut moves = Vec::new();
        for id in ids {
            let Some(frame) = p.frame(id) else { continue };
            let Some(display) = self.display(self.display_for(&frame)).copied() else {
                continue;
            };
            let spot = parking_spot(&self.displays, &display, frame);
            self.stowed.push((id, frame));
            moves.push(WindowMove {
                window: id,
                frame: spot,
                resize: Resize::Keep,
            });
        }
        p.set_frames(&moves);
        self.focus_request = self
            .current_display()
            .and_then(|d| self.strips.get(&d))
            .and_then(Strip::focused_window);
        true
    }

    /// A hidden floating window that gets focus some other way (app
    /// switcher, Dock, its 1 px corner) comes back where it was.
    fn unstow<P: Platform>(&mut self, p: &mut P, id: WindowId) {
        if let Some(i) = self.stowed.iter().position(|&(w, _)| w == id) {
            let (window, frame) = self.stowed.remove(i);
            p.set_frames(&[WindowMove {
                window,
                frame,
                resize: Resize::Keep,
            }]);
        }
    }

    /// Focuses a tiled window and scrolls its strip to it.
    fn focus_window(&mut self, target: WindowId) {
        if self.floated.iter().any(|f| f.id == target) {
            self.focus_request = Some(target);
            return;
        }
        if !self.windows.contains_key(&target) {
            return;
        }
        self.reveal_workspace_of(target);
        let Some(d) = self.display_of(target) else {
            return;
        };
        if let Some(strip) = self.strips.get_mut(&d) {
            strip.focus(target);
        }
        self.active_display = Some(d);
        self.mark(d, View::Reveal);
        self.focus_request = Some(target);
    }

    /// Remembers the last two focused windows, for [`Command::FocusPrevious`].
    fn note_focus(&mut self) {
        let current = self
            .current_display()
            .and_then(|d| self.strips.get(&d))
            .and_then(Strip::focused_window);
        if current != self.last_focused {
            if let Some(last) = self.last_focused.filter(|id| self.windows.contains_key(id)) {
                self.previous_focused = Some(last);
            }
            self.last_focused = current;
        }
    }

    fn toggle_float<P: Platform>(&mut self, p: &mut P) {
        let Some(focused) = p.focused_window() else {
            return;
        };
        let id = focused.window;
        if let Some(floated) = self.windows.get(&id).map(|m| Floated::of(id, m)) {
            self.tile_anyway.remove(&id);
            self.float(p, id);
            self.floated.push(floated);
            self.focus_request = Some(id);
        } else if self.floating.remove(&id) || self.floated.iter().any(|f| f.id == id) {
            // Floated by hand, as a dialog, or by its app's `float` rule:
            // this window tiles from now on, until it closes.
            self.floated.retain(|f| f.id != id);
            self.stowed.retain(|&(w, _)| w != id);
            self.sync_pins(p);
            self.tile_anyway.insert(id);
            self.reconcile(p, Scope::App(focused.app));
        }
    }

    /// Brings the most recently floated window to the front; pressed again
    /// on a floated window, the one floated before it, round and round.
    fn focus_floating<P: Platform>(&mut self, p: &mut P) {
        self.floated.retain(|f| p.frame(f.id).is_some());
        let all: Vec<WindowId> = self.floated.iter().map(|f| f.id).collect();
        self.focus_request = self.next_floating(p, &all);
    }

    /// The window after the focused one in `ids` (newest first, round and
    /// round), or the newest when focus is elsewhere.
    fn next_floating<P: Platform>(&self, p: &mut P, ids: &[WindowId]) -> Option<WindowId> {
        let n = ids.len();
        let current = p
            .focused_window()
            .and_then(|f| ids.iter().position(|&w| w == f.window));
        match current {
            Some(i) => ids.get((i + n - 1) % n),
            None => ids.last(),
        }
        .copied()
    }

    /// Tells the backend which windows to keep on top: the floated ones
    /// while `pin-floats` is on and Spool isn't paused.
    fn sync_pins<P: Platform>(&mut self, p: &mut P) {
        let want: HashSet<WindowId> = if self.config.pin_floats && self.mode != Mode::Paused {
            self.floated.iter().map(|f| f.id).collect()
        } else {
            HashSet::new()
        };
        if want == self.pinned {
            return;
        }
        self.pinned
            .difference(&want)
            .for_each(|&id| p.pin(id, Pin::Off));
        want.difference(&self.pinned)
            .for_each(|&id| p.pin(id, Pin::On));
        self.pinned = want;
    }

    /// Takes a tiled window out of the strip and centres it on its display,
    /// fully on screen, so it can't stay parked.
    fn float<P: Platform>(&mut self, p: &mut P, id: WindowId) {
        self.float_out(p, id);
        self.floating.insert(id);
    }

    /// `default-width` for display `d`, after any `[displays]` rule.
    fn default_width(&self, d: DisplayId) -> f64 {
        let name = self.display_names.get(&d).map_or("", String::as_str);
        self.config.default_width_for(name)
    }

    /// Takes a tiled window out of the strip and centres it at its floating
    /// size.
    fn float_out<P: Platform>(&mut self, p: &mut P, id: WindowId) {
        let area = self
            .display_of(id)
            .and_then(|d| self.display(d))
            .map(|d| d.area);
        let app = self.windows.get(&id).map(|m| m.app_name.clone());
        self.remove(id);
        if let (Some(area), Some(frame), Some(app)) = (area, p.frame(id), app) {
            p.set_frames(&[WindowMove {
                window: id,
                frame: self.floating_frame(&app, frame, area),
                resize: Resize::Apply,
            }]);
        }
    }

    /// A new window of a floating app with a `width` or `height` rule opens
    /// at that size, centred on its display.
    fn place_new_floating<P: Platform>(&self, p: &mut P, info: &WindowInfo) {
        let sized = self
            .config
            .rule_for(&info.app_name)
            .is_some_and(|r| r.width.is_some() || r.height.is_some());
        let Some(area) = self.display(self.display_for(&info.frame)).map(|d| d.area) else {
            return;
        };
        if sized {
            p.set_frames(&[WindowMove {
                window: info.id,
                frame: self.floating_frame(&info.app_name, info.frame, area),
                resize: Resize::Apply,
            }]);
        }
    }

    /// Where a floating window goes: centred on `area`, at the app's `width`
    /// and `height` shares where set, else its own size, at most 80% of it.
    fn floating_frame(&self, app: &str, frame: Rect, area: Rect) -> Rect {
        let rule = self.config.rule_for(app);
        let w = rule
            .and_then(|r| r.width)
            .map_or(frame.width.min(area.width * 0.8), |s| s * area.width);
        let h = rule
            .and_then(|r| r.height)
            .map_or(frame.height.min(area.height * 0.8), |s| s * area.height);
        let c = area.center();
        Rect::new(c.x - w / 2.0, c.y - h / 2.0, w, h).rounded()
    }

    /// The display after `from`, left to right (then top to bottom), wrapping
    /// round; None with a single display.
    fn next_display(&self, from: DisplayId) -> Option<DisplayId> {
        let mut ordered: Vec<&Display> = self.displays.iter().collect();
        if ordered.len() < 2 {
            return None;
        }
        ordered.sort_by(|a, b| {
            a.frame
                .x
                .total_cmp(&b.frame.x)
                .then(a.frame.y.total_cmp(&b.frame.y))
        });
        let i = ordered.iter().position(|d| d.id == from)?;
        Some(ordered[(i + 1) % ordered.len()].id)
    }

    /// Makes the next display the active one and focuses the window its strip
    /// last had focused, scrolled into view. An empty display just becomes
    /// active, so the next press goes on from there.
    fn focus_next_display(&mut self) {
        let Some(from) = self.current_display() else {
            return;
        };
        let Some(to) = self.next_display(from) else {
            return;
        };
        self.active_display = Some(to);
        if let Some(id) = self.strips.entry(to).or_default().focused_window() {
            self.focus_request = Some(id);
            self.mark(to, View::Reveal);
        }
    }

    /// Moves the whole strip, columns, stacks and widths kept, after the next
    /// display's own columns; focus follows the window that had it.
    fn move_strip_to_next_display(&mut self) {
        let Some(from) = self.current_display() else {
            return;
        };
        let Some(to) = self.next_display(from) else {
            return;
        };
        let Some(strip) = self.strips.insert(from, Strip::default()) else {
            return;
        };
        let focused = strip.focused_window();
        let target = self.strips.entry(to).or_default();
        target.append_columns(strip.columns().iter().cloned());
        if let Some(id) = focused {
            target.focus(id);
            self.focus_request = Some(id);
        }
        self.active_display = Some(to);
        self.mark(from, View::Reveal);
        self.mark(to, View::Reveal);
    }

    fn move_to_next_display(&mut self) {
        let Some(from) = self.current_display() else {
            return;
        };
        let Some(to) = self.next_display(from) else {
            return;
        };
        let Some(strip) = self.strips.get_mut(&from) else {
            return;
        };
        let (Some(id), Some(width)) = (
            strip.focused_window(),
            strip.focused_column().map(|c| c.width()),
        ) else {
            return;
        };
        strip.remove(id);
        self.strips
            .entry(to)
            .or_default()
            .insert(id, width, Slot::AfterFocused, Focus::Take);
        self.active_display = Some(to);
        self.mark(from, View::Reveal);
        self.mark(to, View::Reveal);
        self.focus_request = Some(id);
    }

    fn scroll(&mut self, delta: f64, at: Point, now: Instant) {
        let Some(d) = self
            .displays
            .iter()
            .find(|d| d.frame.contains(at))
            .map(|d| d.id)
            .or(self.current_display())
        else {
            return;
        };
        let Some(area) = self.display(d).map(|d| d.area) else {
            return;
        };
        let s = self.config.layout_settings();
        let speed = self.config.scroll_speed;
        let Some(strip) = self.strips.get_mut(&d).filter(|s| !s.is_empty()) else {
            return;
        };
        let vw = s.viewport_width(&area);
        let total = strip.total_width(vw, s.gap);
        strip.viewport_x =
            (strip.viewport_x - delta * speed).clamp(-vw / 2.0, (total - vw / 2.0).max(0.0));
        // The gesture is the animation: follow the fingers without delay.
        self.mark_with(
            d,
            Pass {
                view: View::Keep,
                motion: Motion::Jump,
            },
        );
        self.snap_at = Some((d, now + SNAP_DELAY));
    }

    fn tick<P: Platform>(&mut self, p: &mut P, now: Instant) {
        if let Some(at) = self.verify_at
            && at <= now
        {
            if p.mouse_button_down() {
                self.verify_at = Some(now + VERIFY_DELAY);
            } else {
                self.verify_at = None;
                self.verify(p);
            }
        }
        if let Some((d, at)) = self.snap_at
            && at <= now
        {
            self.snap_at = None;
            self.snap(d);
        }
    }

    /// For a window stacked with others: the height its column shares out
    /// between them (the screen's height less padding and gaps).
    fn stack_height(&self, d: DisplayId, id: WindowId) -> Option<f64> {
        let area = self.display(d)?.area;
        let column = self
            .strips
            .get(&d)?
            .columns()
            .iter()
            .find(|c| c.windows().contains(&id))?;
        let n = column.windows().len();
        let s = self.config.layout_settings();
        let gaps = f64::from(u32::try_from(n.saturating_sub(1)).ok()?) * s.gap;
        (n > 1).then(|| (area.height - 2.0 * s.padding - gaps).max(1.0))
    }

    /// Once scrolling stops, focus the column nearest the middle.
    fn snap(&mut self, d: DisplayId) {
        let Some(area) = self.display(d).map(|d| d.area) else {
            return;
        };
        let s = self.config.layout_settings();
        let Some(strip) = self.strips.get_mut(&d) else {
            return;
        };
        let changed = strip
            .nearest_column_to_center(&area, &s)
            .is_some_and(|i| strip.focus_column(i));
        let focused = strip.focused_window();
        self.active_display = Some(d);
        self.mark(d, View::Reveal);
        if changed {
            self.focus_request = focused;
        }
    }

    /// Compares windows that moved with what we last set them to.
    fn verify<P: Platform>(&mut self, p: &mut P) {
        let mut marks = Vec::new();
        for id in mem::take(&mut self.verify) {
            let Some(d) = self.display_of(id) else {
                continue;
            };
            let rows_height = self.stack_height(d, id);
            let Some(m) = self.windows.get_mut(&id) else {
                continue;
            };
            let touched = mem::take(&mut m.user_touched);
            let (false, Some(expected)) = (m.parked, m.last_applied) else {
                continue;
            };
            let Some(actual) = p.frame(id) else { continue };
            // A different width is the user resizing, or the app enforcing its size
            // limits. Either way the column adopts it, which converges.
            if (actual.width - expected.width).abs() > TOLERANCE {
                if let Some(strip) = self.strips.get_mut(&d) {
                    strip.set_width_of(id, ColumnWidth::Pixels(actual.width));
                }
                marks.push(d);
            }
            // In a stack, a height the user dragged to becomes the window's
            // share of the column. Only for the user's own resizes: an app
            // holding a minimum height would otherwise push its neighbours.
            if let Some(rows) = rows_height.filter(|_| touched)
                && (actual.height - expected.height).abs() > TOLERANCE
                && let Some(strip) = self.strips.get_mut(&d)
                && strip.set_row_share_of(id, actual.height / rows)
            {
                marks.push(d);
            }
            // A window the user dragged away snaps back into its slot.
            if touched && !actual.is_close_to(&expected, TOLERANCE) {
                m.forget();
                marks.push(d);
            }
        }
        marks.into_iter().for_each(|d| {
            self.mark_with(
                d,
                Pass {
                    view: View::Reveal,
                    motion: Motion::Jump,
                },
            );
        });
    }

    // ---- window bookkeeping ----

    /// First scan: keep the user's left-to-right order and widths.
    fn discover<P: Platform>(&mut self, p: &mut P, existing: Existing) {
        let s = self.config.layout_settings();
        let mut tileable: Vec<WindowInfo> = Vec::new();
        for info in p.windows(Scope::All) {
            if existing == Existing::Leave {
                self.floating.insert(info.id);
            } else if self.config.is_floating_app(&info.app_name) {
                // Already open: left at the size the user gave it.
                self.placed.insert(info.id);
                if info.kind == WindowKind::Normal {
                    self.floated.push(Floated::new(&info));
                }
            } else if !self.windows.contains_key(&info.id) {
                tileable.push(info);
            }
        }
        if let Some(session) = self
            .restore_hint
            .take()
            .filter(|_| self.config.restore_session)
        {
            tileable.sort_by(|a, b| a.frame.x.total_cmp(&b.frame.x));
            self.restore_session(&session, &mut tileable);
        }
        let mut by_display: HashMap<DisplayId, Vec<WindowInfo>> = HashMap::new();
        for info in tileable {
            by_display
                .entry(self.display_for(&info.frame))
                .or_default()
                .push(info);
        }
        for (d, mut infos) in by_display {
            let Some(area) = self.display(d).map(|d| d.area) else {
                continue;
            };
            let vw = s.viewport_width(&area);
            infos.sort_by(|a, b| a.frame.x.total_cmp(&b.frame.x));
            let strip = self.strips.entry(d).or_default();
            for info in infos {
                strip.insert(
                    info.id,
                    ColumnWidth::Pixels(info.frame.width.min(vw)),
                    Slot::End,
                    Focus::Keep,
                );
                self.windows.insert(info.id, Managed::new(&info));
            }
        }
        self.mark_all();
    }

    /// Brings the model in line with the OS: adds new windows, drops gone ones.
    fn reconcile<P: Platform>(&mut self, p: &mut P, scope: Scope) {
        let infos = p.windows(scope);
        let listed: HashSet<WindowId> = infos.iter().map(|i| i.id).collect();
        let missing: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|(id, m)| {
                !listed.contains(id) && (scope == Scope::All || scope == Scope::App(m.app))
            })
            .map(|(&id, _)| id)
            .collect();
        missing.into_iter().for_each(|id| self.remove(id));
        let frontmost = p.focused_window().map(|f| f.app);
        // Several windows at once (back from another Space): keep their on-screen order.
        let mut infos = infos;
        infos.sort_by(|a, b| a.frame.x.total_cmp(&b.frame.x));
        for info in infos {
            let id = info.id;
            if self.floating.contains(&id) {
                continue;
            }
            if self.config.is_floating_app(&info.app_name) && !self.tile_anyway.contains(&id) {
                if self.placed.insert(id) && info.kind == WindowKind::Normal {
                    self.floated.push(Floated::new(&info));
                    self.place_new_floating(p, &info);
                }
                continue;
            }
            let dialog = info.kind == WindowKind::Dialog && !self.tile_anyway.contains(&id);
            match (dialog, self.windows.contains_key(&id)) {
                (false, false) => self.add(&info, frontmost),
                (false, true) => {}
                (true, false) => {
                    self.floating.insert(id);
                }
                // Some apps raise a window to always-on-top just after opening it.
                (true, true) => self.float(p, id),
            }
        }
        if scope == Scope::All {
            self.floating.retain(|id| listed.contains(id));
            self.floated.retain(|f| listed.contains(&f.id));
            self.placed.retain(|id| listed.contains(id));
            self.tile_anyway.retain(|id| listed.contains(id));
        }
    }

    /// A window that was here before goes back to its old place; a new one opens
    /// where `new-window` says, on the active display.
    fn add(&mut self, info: &WindowInfo, frontmost: Option<AppId>) {
        let focus = if frontmost == Some(info.app) {
            Focus::Take
        } else {
            Focus::Keep
        };
        let before = self
            .remembered
            .iter()
            .position(|r| r.window == info.id)
            .and_then(|i| self.remembered.remove(i))
            .filter(|r| self.display(r.display).is_some());
        let d = before
            .map(|r| r.display)
            .or(self.current_display())
            .unwrap_or_else(|| self.display_for(&info.frame));
        let default_width = self.default_width(d);
        let strip = self.strips.entry(d).or_default();
        match before {
            Some(r) => {
                let stacked = r
                    .stacked_with
                    .is_some_and(|anchor| strip.stack_onto(info.id, anchor, focus));
                if !stacked {
                    let index = r
                        .left
                        .and_then(|left| strip.location(left))
                        .map_or(r.index, |(c, _)| c + 1);
                    strip.insert(info.id, r.width, Slot::At(index), focus);
                }
            }
            None => {
                let share = self
                    .config
                    .rule_for(&info.app_name)
                    .and_then(|r| r.width)
                    .unwrap_or(default_width);
                strip.insert(
                    info.id,
                    ColumnWidth::Fraction(share),
                    self.config.new_window,
                    focus,
                );
            }
        }
        self.windows.insert(info.id, Managed::new(info));
        if focus == Focus::Take {
            self.active_display = Some(d);
        }
        self.mark(d, View::Reveal);
        let brought = self
            .bring_pending
            .take_if(|b| before.is_none() && b.app.eq_ignore_ascii_case(&info.app_name));
        if let Some(b) = brought {
            self.bring_beside(b.anchor, info.id);
        }
    }

    fn remove(&mut self, id: WindowId) {
        let display = self.display_of(id);
        for hidden in self.hidden.values_mut() {
            hidden.remove(id);
        }
        self.floated.retain(|f| f.id != id);
        self.stowed.retain(|&(w, _)| w != id);
        self.pinned.remove(&id);
        self.windows.remove(&id);
        self.verify.remove(&id);
        self.tracks.retain(|t| t.window != id);
        if let Some(d) = display {
            if let Some(strip) = self.strips.get_mut(&d) {
                if let Some(place) = Remembered::of(strip, d, id) {
                    self.remembered.retain(|r| r.window != id);
                    self.remembered.push_back(place);
                    if self.remembered.len() > REMEMBERED {
                        self.remembered.pop_front();
                    }
                }
                strip.remove(id);
            }
            self.mark(d, View::Reveal);
        }
    }

    /// Follows OS focus (clicks, app switcher) by scrolling to the focused window.
    fn follow_focus<P: Platform>(&mut self, p: &mut P, now: Instant) {
        let Some(focused) = p.focused_window() else {
            self.os_focus = None;
            return;
        };
        let id = focused.window;
        self.os_focus = Some(id);
        self.unstow(p, id);
        if !self.windows.contains_key(&id) && !self.floating.contains(&id) {
            self.reconcile(p, Scope::App(focused.app));
        }
        if let Some((pending, deadline)) = self.pending_focus {
            if now < deadline && pending != id {
                return;
            }
            self.pending_focus = None;
        }
        self.reveal_workspace_of(id);
        let Some(d) = self.display_of(id) else { return };
        self.active_display = Some(d);
        if let Some(strip) = self.strips.get_mut(&d)
            && strip.focused_window() != Some(id)
        {
            strip.focus(id);
            self.mark(d, View::Reveal);
        }
    }

    // ---- sessions ----

    /// The arrangement to put windows back into at start (before `Started`).
    pub fn set_session(&mut self, session: Session) {
        self.restore_hint = Some(session);
    }

    /// Whether anything worth saving changed since the last call.
    pub fn take_session_changed(&mut self) -> bool {
        mem::take(&mut self.session_changed)
    }

    /// Every display's workspaces, top to bottom, for saving.
    pub fn session(&self) -> Session {
        let workspace = |strip: &Strip| SessionWorkspace {
            columns: strip
                .columns()
                .iter()
                .map(|c| {
                    let (width, pixels) = match c.width() {
                        ColumnWidth::Fraction(f) => (f, false),
                        ColumnWidth::Pixels(px) => (px, true),
                    };
                    SessionColumn {
                        width,
                        pixels,
                        windows: c
                            .windows()
                            .iter()
                            .filter_map(|id| {
                                let m = self.windows.get(id)?;
                                Some(SessionWindow {
                                    id: id.0,
                                    app: m.app_name.clone(),
                                })
                            })
                            .collect(),
                    }
                })
                .collect(),
        };
        let displays = self
            .displays
            .iter()
            .filter_map(|display| {
                let active = self.strips.get(&display.id)?;
                let hidden = self.hidden.get(&display.id);
                let above = hidden.map_or(&[][..], |h| &h.above[..]);
                let below = hidden.map_or(&[][..], |h| &h.below[..]);
                Some(SessionDisplay {
                    name: self
                        .display_names
                        .get(&display.id)
                        .cloned()
                        .unwrap_or_default(),
                    active: above.len(),
                    workspaces: above
                        .iter()
                        .chain(std::iter::once(active))
                        .chain(below)
                        .map(workspace)
                        .collect(),
                })
            })
            .collect();
        Session { displays }
    }

    /// Rebuilds the last run's workspaces from the windows open now, taking
    /// them out of `free`: the same window where its app kept running, else
    /// another window of the same app.
    fn restore_session(&mut self, session: &Session, free: &mut Vec<WindowInfo>) {
        let live: HashSet<u64> = session
            .displays
            .iter()
            .flat_map(|d| &d.workspaces)
            .flat_map(|w| &w.columns)
            .flat_map(|c| &c.windows)
            .filter(|sw| free.iter().any(|i| i.id.0 == sw.id && i.app_name == sw.app))
            .map(|sw| sw.id)
            .collect();
        let mut used: HashSet<DisplayId> = HashSet::new();
        for (index, saved) in session.displays.iter().enumerate() {
            let by_name = self.displays.iter().find(|d| {
                !used.contains(&d.id)
                    && self
                        .display_names
                        .get(&d.id)
                        .is_some_and(|n| *n == saved.name)
            });
            let Some(d) = by_name
                .or_else(|| self.displays.get(index).filter(|d| !used.contains(&d.id)))
                .map(|d| d.id)
            else {
                continue;
            };
            used.insert(d);
            let mut strips: Vec<(usize, Strip)> = Vec::new();
            for (w, workspace) in saved.workspaces.iter().enumerate() {
                let mut strip = Strip::default();
                for column in &workspace.columns {
                    let mut anchor: Option<WindowId> = None;
                    for sw in &column.windows {
                        let same = free
                            .iter()
                            .position(|i| i.id.0 == sw.id && i.app_name == sw.app);
                        let Some(pos) = same.or_else(|| {
                            free.iter()
                                .position(|i| i.app_name == sw.app && !live.contains(&i.id.0))
                        }) else {
                            continue;
                        };
                        let info = free.remove(pos);
                        match anchor {
                            None => {
                                strip.insert(
                                    info.id,
                                    column.column_width(),
                                    Slot::End,
                                    Focus::Keep,
                                );
                                anchor = Some(info.id);
                            }
                            Some(a) => _ = strip.stack_onto(info.id, a, Focus::Keep),
                        }
                        self.windows.insert(info.id, Managed::new(&info));
                    }
                }
                if !strip.is_empty() {
                    strips.push((w, strip));
                }
            }
            let Some(active) = strips
                .iter()
                .position(|(w, _)| *w >= saved.active)
                .or(strips.len().checked_sub(1))
            else {
                continue;
            };
            let mut strips: Vec<Strip> = strips.into_iter().map(|(_, s)| s).collect();
            let below = strips.split_off(active + 1);
            let Some(current) = strips.pop() else {
                continue;
            };
            for strip in strips.iter().chain(&below) {
                self.park(d, strip);
            }
            self.strips.insert(d, current);
            self.hidden.insert(
                d,
                Hidden {
                    above: strips,
                    below,
                },
            );
        }
    }

    // ---- workspaces ----

    /// `(workspace, count)` on display `d`, 1-based.
    fn workspace_position(&self, d: DisplayId) -> (usize, usize) {
        let (above, below) = self
            .hidden
            .get(&d)
            .map_or((0, 0), |h| (h.above.len(), h.below.len()));
        (above + 1, above + 1 + below)
    }

    fn focus_workspace(&mut self, dir: Vertical) {
        let Some(d) = self.current_display() else {
            return;
        };
        if self.switch_workspace(d, dir) {
            self.focus_request = self.strips.get(&d).and_then(Strip::focused_window);
        }
    }

    fn move_to_workspace(&mut self, dir: Vertical) {
        let Some(d) = self.current_display() else {
            return;
        };
        let Some(strip) = self.strips.get_mut(&d) else {
            return;
        };
        let Some(id) = strip.focused_window() else {
            return;
        };
        let width = strip
            .focused_column()
            .map_or(ColumnWidth::Fraction(self.config.default_width), |c| {
                c.width()
            });
        strip.remove(id);
        let moved = self.switch_workspace(d, dir);
        if let Some(strip) = self.strips.get_mut(&d) {
            strip.insert(id, width, Slot::AfterFocused, Focus::Take);
        }
        if moved {
            self.focus_request = Some(id);
        }
        self.mark(d, View::Reveal);
    }

    /// Makes the workspace above / below `d`'s active one; false when there
    /// is none that way (below the last, an empty one is made unless the
    /// active one is already empty). An empty workspace left behind is dropped.
    fn switch_workspace(&mut self, d: DisplayId, dir: Vertical) -> bool {
        let Some(current) = self.strips.get(&d) else {
            return false;
        };
        let current_empty = current.is_empty();
        let hidden = self.hidden.entry(d).or_default();
        let next = match dir {
            Vertical::Up => match hidden.above.pop() {
                Some(strip) => strip,
                None => return false,
            },
            Vertical::Down if hidden.below.is_empty() => {
                if current_empty {
                    return false;
                }
                Strip::default()
            }
            Vertical::Down => hidden.below.remove(0),
        };
        let Some(slot) = self.strips.get_mut(&d) else {
            return false;
        };
        let old = mem::replace(slot, next);
        self.park(d, &old);
        if !old.is_empty() {
            let hidden = self.hidden.entry(d).or_default();
            match dir {
                Vertical::Up => hidden.below.insert(0, old),
                Vertical::Down => hidden.above.push(old),
            }
        }
        self.active_display = Some(d);
        self.mark(d, View::Reveal);
        true
    }

    /// Parks every window of a workspace being switched away from.
    fn park(&mut self, d: DisplayId, strip: &Strip) {
        let Some(display) = self.display(d).copied() else {
            return;
        };
        let s = self.config.layout_settings();
        for pl in strip.placements(&display.area, &s) {
            let spot = parking_spot(&self.displays, &display, pl.frame);
            if let Some(m) = self.windows.get_mut(&pl.window) {
                m.parked = true;
                m.slot = Some(pl.frame);
                m.last_applied = Some(spot);
            }
            self.to_park.push((pl.window, spot));
        }
    }

    /// If `id` is on a hidden workspace, switches its display to it.
    fn reveal_workspace_of(&mut self, id: WindowId) {
        let Some((d, (dir, steps))) = self
            .hidden
            .iter()
            .find_map(|(&d, h)| h.steps_to(id).map(|s| (d, s)))
        else {
            return;
        };
        for _ in 0..steps {
            self.switch_workspace(d, dir);
        }
    }

    // ---- displays ----

    fn refresh_displays<P: Platform>(&mut self, p: &mut P) {
        let current = p.displays();
        let fallback = current.first().map(|d| d.id);
        let vanished: Vec<DisplayId> = self
            .strips
            .keys()
            .copied()
            .filter(|id| !current.iter().any(|d| d.id == *id))
            .collect();
        // Columns from a display that went away move to the primary display.
        for id in vanished {
            let hidden = self.hidden.remove(&id).unwrap_or_default();
            if let (Some(strip), Some(to)) = (self.strips.remove(&id), fallback) {
                let target = self.strips.entry(to).or_default();
                for strip in std::iter::once(&strip).chain(hidden.strips()) {
                    target.append_columns(strip.columns().iter().cloned());
                }
            }
        }
        current
            .iter()
            .for_each(|d| _ = self.strips.entry(d.id).or_default());
        self.display_names = current
            .iter()
            .map(|d| (d.id, p.display_name(d.id)))
            .collect();
        if self
            .active_display
            .is_none_or(|a| !current.iter().any(|d| d.id == a))
        {
            self.active_display = fallback;
        }
        self.displays = current;
        self.windows.values_mut().for_each(Managed::forget);
        self.mark_all();
    }

    fn display(&self, id: DisplayId) -> Option<&Display> {
        self.displays.iter().find(|d| d.id == id)
    }

    fn current_display(&self) -> Option<DisplayId> {
        self.active_display
            .filter(|a| self.strips.contains_key(a))
            .or_else(|| self.displays.first().map(|d| d.id))
    }

    fn display_of(&self, id: WindowId) -> Option<DisplayId> {
        self.strips
            .iter()
            .find(|(_, s)| s.contains(id))
            .map(|(&d, _)| d)
    }

    /// The display holding a frame's centre, else the nearest one.
    fn display_for(&self, frame: &Rect) -> DisplayId {
        let c = frame.center();
        self.displays
            .iter()
            .find(|d| d.frame.contains(c))
            .or_else(|| {
                self.displays
                    .iter()
                    .min_by(|a, b| a.frame.distance_to(c).total_cmp(&b.frame.distance_to(c)))
            })
            .map(|d| d.id)
            .or(self.current_display())
            .unwrap_or(DisplayId(0))
    }

    // ---- layout ----

    fn mark(&mut self, d: DisplayId, view: View) {
        self.mark_with(
            d,
            Pass {
                view,
                motion: Motion::Animate,
            },
        );
    }

    /// Queues a layout pass. Merged passes reveal if either does, and jump if
    /// either does.
    fn mark_with(&mut self, d: DisplayId, pass: Pass) {
        self.session_changed = true;
        let entry = self.dirty.entry(d).or_insert(pass);
        if pass.view == View::Reveal {
            entry.view = View::Reveal;
        }
        if pass.motion == Motion::Jump {
            entry.motion = Motion::Jump;
        }
    }

    /// Lays out every display at once, without animation (start, new displays, config).
    fn mark_all(&mut self) {
        let ids: Vec<DisplayId> = self.displays.iter().map(|d| d.id).collect();
        ids.into_iter().for_each(|d| {
            self.mark_with(
                d,
                Pass {
                    view: View::Reveal,
                    motion: Motion::Jump,
                },
            );
        });
    }

    /// The windows of one display whose target changed; unchanged windows are
    /// skipped, so a scroll only moves what actually shifts.
    fn layout(&mut self, d: DisplayId, view: View) -> Vec<Change> {
        let Some(display) = self.display(d).copied() else {
            return Vec::new();
        };
        let s = self.config.layout_settings();
        let Some(strip) = self.strips.get_mut(&d) else {
            return Vec::new();
        };
        if view == View::Reveal {
            strip.reveal(&display.area, &s);
        }
        let mut changes = Vec::new();
        for pl in strip.placements(&display.area, &s) {
            let Some(m) = self.windows.get_mut(&pl.window) else {
                continue;
            };
            let target = if pl.visible {
                pl.frame
            } else {
                parking_spot(&self.displays, &display, pl.frame)
            };
            let was_parked = mem::replace(&mut m.parked, !pl.visible);
            let previous_slot = m.slot.replace(pl.frame);
            if m.last_applied == Some(target) {
                continue;
            }
            m.last_applied = Some(target);
            changes.push(Change {
                window: pl.window,
                display: d,
                // A parked window slides in from its old place on the strip.
                from: if was_parked { previous_slot } else { m.shown },
                slot: pl.frame,
                end: target,
            });
        }
        changes
    }

    /// The move that puts a window at `frame`, if it isn't there already.
    fn show(&mut self, window: WindowId, frame: Rect) -> Option<WindowMove> {
        let m = self.windows.get_mut(&window)?;
        if m.shown == Some(frame) {
            return None;
        }
        let resize = match m.shown {
            Some(shown) if shown.size() == frame.size() => Resize::Keep,
            _ => Resize::Apply,
        };
        m.shown = Some(frame);
        Some(WindowMove {
            window,
            frame,
            resize,
        })
    }

    /// Moves every sliding window one frame along its track (ease-in-out), parking
    /// it while it is wholly off screen; finished tracks settle at their end.
    fn step_animation<P: Platform>(&mut self, p: &mut P, now: Instant) {
        let duration = f64::from(self.config.animation_ms.max(1)) / 1000.0;
        let mut moves = Vec::new();
        let mut running = Vec::new();
        for track in mem::take(&mut self.tracks) {
            let t = now.saturating_duration_since(track.start).as_secs_f64() / duration;
            let frame = if t >= 1.0 {
                track.end
            } else {
                running.push(track);
                let e = ease_in_out(t.max(0.0));
                let (from, to) = (track.from, track.to);
                // The smaller size until the end: a window that grows at its
                // old spot can run past the screen edge, where the OS cuts it
                // short, and the slide's later frames only move it.
                let f = Rect::new(
                    from.x + (to.x - from.x) * e,
                    from.y + (to.y - from.y) * e,
                    from.width.min(to.width),
                    from.height.min(to.height),
                )
                .rounded();
                match self.display(track.display) {
                    Some(display) if !f.intersects(&display.area) => {
                        parking_spot(&self.displays, display, f)
                    }
                    _ => f,
                }
            };
            moves.extend(self.show(track.window, frame));
        }
        self.next_frame = (!running.is_empty()).then_some(now + FRAME);
        self.tracks = running;
        if !moves.is_empty() {
            p.set_frames(&moves);
        }
        if self.next_frame.is_none() {
            p.animation(Animation::Stopped);
        }
    }
}

impl Managed {
    /// Forgets where we put the window, so the next layout moves it for sure.
    fn forget(&mut self) {
        self.last_applied = None;
        self.shown = None;
    }

    fn new(info: &WindowInfo) -> Self {
        Self {
            app: info.app,
            app_name: info.app_name.clone(),
            app_label: info.app_label.clone(),
            last_applied: None,
            shown: None,
            slot: None,
            parked: false,
            user_touched: false,
        }
    }
}

/// macOS won't let a window leave the screen entirely, and other platforms have
/// their own quirks, so a column outside the viewport parks its windows in a bottom
/// corner with one pixel showing: a corner that no other display touches.
fn parking_spot(displays: &[Display], display: &Display, frame: Rect) -> Rect {
    let screen = display.frame;
    let corners = [
        Point::new(screen.max_x() - 1.0, screen.max_y() - 1.0),
        Point::new(screen.x - frame.width + 1.0, screen.max_y() - 1.0),
    ];
    let clear = |p: &Point| {
        let spot = Rect::new(p.x, p.y, frame.width, frame.height);
        !displays
            .iter()
            .any(|d| d.id != display.id && d.frame.intersects(&spot))
    };
    let corner = corners.iter().find(|p| clear(p)).unwrap_or(&corners[0]);
    Rect::new(corner.x, corner.y, frame.width, frame.height)
}

/// Cubic ease-in-out over 0..=1: a gentle start, so the first frame isn't a
/// jump, and a gentle stop.
fn ease_in_out(t: f64) -> f64 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}
