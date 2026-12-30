//! The engine against a fake window system that records what it was told to do.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use spool_core::{
    Animation, AppId, Command, Config, Display, DisplayId, Engine, Event, FocusedWindow, Pin,
    Platform, Point, Rect, Resize, Scope, Session, SessionColumn, SessionDisplay, SessionWindow,
    SessionWorkspace, WindowId, WindowInfo, WindowKind, WindowMove, WindowPlace,
};

const SCREEN: Rect = Rect::new(0.0, 0.0, 1000.0, 800.0);

#[derive(Default)]
struct Fake {
    displays: Vec<Display>,
    /// Window id -> (app, frame). Frames update when the engine moves windows.
    windows: HashMap<u64, (u64, Rect)>,
    focused: Option<u64>,
    mouse_down: bool,
    focus_calls: Vec<u64>,
    moves: Vec<WindowMove>,
    /// Windows asked to close.
    closed: Vec<u64>,
    /// Animation start / stop signals, in order.
    animations: Vec<Animation>,
    /// Windows that look like dialogs.
    dialogs: HashSet<u64>,
    /// Behave like a real window: a position-only move keeps the size, and a
    /// window can't be sized past the screen's right edge.
    real_sizes: bool,
    /// Keep-on-top requests, in order.
    pins: Vec<(u64, Pin)>,
}

impl Fake {
    fn new() -> Self {
        Fake {
            displays: vec![Display {
                id: DisplayId(1),
                frame: SCREEN,
                area: SCREEN,
            }],
            ..Fake::default()
        }
    }

    fn open(&mut self, id: u64, x: f64, width: f64) {
        self.windows
            .insert(id, (id, Rect::new(x, 0.0, width, 800.0)));
    }

    fn frame(&self, id: u64) -> Rect {
        self.windows[&id].1
    }

    fn on_screen(&self, id: u64) -> bool {
        let f = self.frame(id);
        f.x >= SCREEN.x && f.max_x() <= SCREEN.max_x()
    }
}

impl Platform for Fake {
    fn displays(&mut self) -> Vec<Display> {
        self.displays.clone()
    }

    fn display_name(&mut self, display: DisplayId) -> String {
        format!("Screen {}", display.0)
    }

    fn windows(&mut self, scope: Scope) -> Vec<WindowInfo> {
        let mut out: Vec<WindowInfo> = self
            .windows
            .iter()
            .filter(|(_, (app, _))| scope == Scope::All || scope == Scope::App(AppId(*app)))
            .map(|(&id, &(app, frame))| WindowInfo {
                id: WindowId(id),
                app: AppId(app),
                app_name: format!("app{app}"),
                app_label: format!("App {app}"),
                frame,
                kind: if self.dialogs.contains(&id) {
                    WindowKind::Dialog
                } else {
                    WindowKind::Normal
                },
            })
            .collect();
        out.sort_by_key(|w| w.id);
        out
    }

    fn focused_window(&mut self) -> Option<FocusedWindow> {
        let id = self.focused?;
        self.windows.get(&id).map(|&(app, _)| FocusedWindow {
            window: WindowId(id),
            app: AppId(app),
        })
    }

    fn frame(&mut self, window: WindowId) -> Option<Rect> {
        self.windows.get(&window.0).map(|w| w.1)
    }

    fn set_frames(&mut self, moves: &[WindowMove]) {
        for m in moves {
            if let Some(w) = self.windows.get_mut(&m.window.0) {
                let f = m.frame;
                w.1 = match (self.real_sizes, m.resize) {
                    (false, _) => f,
                    (true, Resize::Keep) => Rect::new(f.x, f.y, w.1.width, w.1.height),
                    (true, Resize::Apply) => {
                        Rect::new(f.x, f.y, f.width.min(SCREEN.max_x() - f.x), f.height)
                    }
                };
            }
        }
        self.moves.extend_from_slice(moves);
    }

    fn focus(&mut self, window: WindowId) {
        self.focused = Some(window.0);
        self.focus_calls.push(window.0);
    }

    fn pin(&mut self, window: WindowId, pin: Pin) {
        self.pins.push((window.0, pin));
    }

    fn close(&mut self, window: WindowId) {
        self.closed.push(window.0);
    }

    fn animation(&mut self, state: Animation) {
        self.animations.push(state);
    }

    fn mouse_button_down(&mut self) -> bool {
        self.mouse_down
    }
}

struct World {
    engine: Engine,
    os: Fake,
    now: Instant,
}

impl World {
    /// Three half-width windows opened left to right, the first focused.
    fn three_windows() -> World {
        World::three_windows_with("")
    }

    /// [`World::three_windows`], with more config.
    fn three_windows_with(config: &str) -> World {
        let mut os = Fake::new();
        [1, 2, 3]
            .iter()
            .for_each(|&id| os.open(id, f64::from(u32::try_from(id).unwrap_or(0)) * 10.0, 495.0));
        os.focused = Some(1);
        let mut world = World {
            engine: Engine::new(
                Config::parse(&format!("gap = 10\npadding = 0\n{config}"))
                    .unwrap_or_else(|e| unreachable!("test config: {e}")),
            ),
            os,
            now: Instant::now(),
        };
        world.send(Event::Started);
        world
    }

    fn send(&mut self, event: Event) {
        self.engine.handle(&mut self.os, event, self.now);
        self.engine.flush(&mut self.os, self.now);
    }

    fn wait(&mut self, ms: u64) {
        self.now += Duration::from_millis(ms);
        if self.engine.next_wakeup().is_some_and(|t| t <= self.now) {
            self.send(Event::Tick);
        }
    }

    fn command(&mut self, c: Command) {
        self.send(Event::Command(c));
    }

    fn order(&self) -> Vec<u64> {
        self.engine
            .strip(DisplayId(1))
            .map(|s| s.windows().map(|w| w.0).collect())
            .unwrap_or_default()
    }
}

#[test]
fn existing_windows_keep_their_order_and_fill_the_screen() {
    let w = World::three_windows();
    assert_eq!(w.order(), [1, 2, 3]);
    assert_eq!(w.os.frame(1), Rect::new(0.0, 0.0, 495.0, 800.0));
    assert_eq!(w.os.frame(2), Rect::new(505.0, 0.0, 495.0, 800.0));
    // The third column is off screen, parked in the bottom-right corner.
    assert_eq!(w.os.frame(3).origin(), Point::new(999.0, 799.0));
}

#[test]
fn focusing_right_scrolls_and_focuses_the_window() {
    let mut w = World::three_windows();
    w.command(Command::FocusRight);
    w.command(Command::FocusRight);
    assert_eq!(w.os.focus_calls, [2, 3]);
    assert!(w.os.on_screen(3));
    assert!(w.os.on_screen(2));
    assert!(!w.os.on_screen(1));
    assert_eq!(w.engine.status().column, Some((3, 3)));
}

#[test]
fn stale_focus_events_do_not_undo_keyboard_focus() {
    let mut w = World::three_windows();
    w.command(Command::FocusRight); // focuses 2
    w.os.focused = Some(1); // a late event from before the key press
    w.send(Event::FocusChanged);
    assert_eq!(w.engine.status().column, Some((2, 3)));

    // Once the grace period is over, OS focus is followed again.
    w.now += Duration::from_secs(1);
    w.send(Event::FocusChanged);
    assert_eq!(w.engine.status().column, Some((1, 3)));
}

#[test]
fn clicking_an_off_screen_window_scrolls_to_it() {
    let mut w = World::three_windows();
    w.os.focused = Some(3); // e.g. via the app switcher
    w.send(Event::FocusChanged);
    assert!(w.os.on_screen(3));
    assert!(w.os.focus_calls.is_empty());
}

#[test]
fn new_window_opens_next_to_the_focused_one() {
    let mut w = World::three_windows();
    w.os.open(9, 0.0, 300.0);
    w.os.windows.insert(9, (1, w.os.frame(9))); // same app as the focused window
    w.send(Event::WindowsChanged(Scope::App(AppId(1))));
    assert_eq!(w.order(), [1, 9, 2, 3]);
    assert!(w.os.on_screen(9));
}

#[test]
fn closed_window_leaves_no_gap() {
    let mut w = World::three_windows();
    w.os.windows.remove(&2);
    w.send(Event::WindowsChanged(Scope::App(AppId(2))));
    assert_eq!(w.order(), [1, 3]);
    assert_eq!(w.os.frame(3).x, 505.0);
}

#[test]
fn ignored_apps_are_never_tiled() {
    let mut os = Fake::new();
    os.open(1, 0.0, 400.0);
    os.open(2, 500.0, 400.0);
    let config = Config::parse("ignored-apps = [\"APP2\"]").unwrap_or_default();
    let mut engine = Engine::new(config);
    engine.handle(&mut os, Event::Started, Instant::now());
    assert_eq!(engine.status().windows, 1);
}

#[test]
fn a_resize_by_the_user_becomes_the_column_width() {
    let mut w = World::three_windows();
    w.os.windows
        .insert(1, (1, Rect::new(0.0, 0.0, 300.0, 800.0)));
    w.send(Event::WindowGeometryChanged(WindowId(1)));
    w.wait(100);
    assert_eq!(
        w.os.frame(2).x,
        505.0,
        "nothing happens until things settle"
    );
    w.wait(400);
    assert_eq!(
        w.os.frame(2).x,
        310.0,
        "the next column moved up against the new width"
    );
}

#[test]
fn a_dragged_window_snaps_back_after_release() {
    let mut w = World::three_windows();
    w.os.mouse_down = true;
    w.os.windows
        .insert(1, (1, Rect::new(200.0, 100.0, 495.0, 800.0)));
    w.send(Event::WindowGeometryChanged(WindowId(1)));
    w.wait(500);
    assert_eq!(w.os.frame(1).x, 200.0, "left alone while the mouse is down");
    w.os.mouse_down = false;
    w.wait(500);
    assert_eq!(w.os.frame(1), Rect::new(0.0, 0.0, 495.0, 800.0));
}

#[test]
fn scrolling_slides_the_strip_then_snaps_focus() {
    let mut w = World::three_windows();
    w.send(Event::Scroll {
        delta: -600.0,
        at: Point::new(500.0, 400.0),
    });
    assert!(w.os.on_screen(3));
    assert!(w.os.focus_calls.is_empty(), "no focus change mid-gesture");
    w.wait(300);
    assert_eq!(w.os.focus_calls, [3]);
}

#[test]
fn only_windows_that_move_are_touched() {
    let mut w = World::three_windows();
    w.os.moves.clear();
    w.command(Command::FocusRight); // 2 is already fully visible: nothing scrolls
    assert!(w.os.moves.is_empty());
}

#[test]
fn restore_brings_parked_windows_back_on_screen() {
    let mut w = World::three_windows();
    w.engine.restore(&mut w.os);
    assert!([1, 2, 3].iter().all(|&id| w.os.on_screen(id)));
}

#[test]
fn stacking_puts_two_windows_in_one_column() {
    let mut w = World::three_windows();
    w.command(Command::FocusRight);
    w.command(Command::ConsumeIntoLeft);
    assert_eq!(w.os.frame(1), Rect::new(0.0, 0.0, 495.0, 395.0));
    assert_eq!(w.os.frame(2), Rect::new(0.0, 405.0, 495.0, 395.0));
    assert_eq!(w.os.frame(3).x, 505.0);
}

#[test]
fn removed_display_hands_its_windows_to_the_primary() {
    let mut w = World::three_windows();
    let second = Rect::new(1000.0, 0.0, 800.0, 600.0);
    w.os.displays.push(Display {
        id: DisplayId(2),
        frame: second,
        area: second,
    });
    w.send(Event::DisplaysChanged);
    w.command(Command::MoveToNextDisplay);
    assert_eq!(w.order(), [2, 3]);
    w.os.displays.pop();
    w.send(Event::DisplaysChanged);
    assert_eq!(w.order(), [2, 3, 1]);
}

impl World {
    fn with_config(config: &str) -> World {
        let mut w = World::three_windows();
        let base = "gap = 10\npadding = 0\n";
        w.engine = Engine::new(Config::parse(&format!("{base}{config}")).unwrap_or_default());
        w.os.moves.clear();
        w.send(Event::Started);
        w
    }

    fn width_of(&self, id: u64) -> Option<spool_core::ColumnWidth> {
        let strip = self.engine.strip(DisplayId(1))?;
        let (c, _) = strip.location(WindowId(id))?;
        strip.columns().get(c).map(|c| c.width())
    }
}

#[test]
fn a_window_that_leaves_comes_back_to_its_place() {
    let mut w = World::three_windows();
    w.command(Command::FocusRight);
    w.command(Command::CycleWidth);
    let width = w.width_of(2);
    // Off to another Space (or minimised), then back.
    let saved = w.os.windows.remove(&2);
    w.send(Event::WindowsChanged(Scope::All));
    assert_eq!(w.order(), [1, 3]);
    if let Some(saved) = saved {
        w.os.windows.insert(2, saved);
    }
    w.send(Event::WindowsChanged(Scope::All));
    assert_eq!(w.order(), [1, 2, 3]);
    assert_eq!(w.width_of(2), width);
}

#[test]
fn a_stacked_window_returns_to_its_stack() {
    let mut w = World::three_windows();
    w.command(Command::FocusRight);
    w.command(Command::ConsumeIntoLeft); // 1 and 2 share a column
    let saved = w.os.windows.remove(&2);
    w.send(Event::WindowsChanged(Scope::All));
    if let Some(saved) = saved {
        w.os.windows.insert(2, saved);
    }
    w.send(Event::WindowsChanged(Scope::All));
    let columns: Vec<Vec<u64>> = w
        .engine
        .strip(DisplayId(1))
        .map(|s| {
            s.columns()
                .iter()
                .map(|c| c.windows().iter().map(|id| id.0).collect())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(columns, [vec![1, 2], vec![3]]);
}

#[test]
fn app_rules_set_width_and_float() {
    let mut w = World::with_config("[apps.app9]\nwidth = 0.25\n[apps.APP8]\nfloat = true");
    w.os.open(9, 0.0, 300.0);
    w.os.open(8, 0.0, 300.0);
    w.send(Event::WindowsChanged(Scope::All));
    assert_eq!(w.width_of(9), Some(spool_core::ColumnWidth::Fraction(0.25)));
    assert_eq!(w.width_of(8), None, "rule keys match case-insensitively");
}

#[test]
fn new_windows_can_open_at_the_end() {
    let mut w = World::with_config("new-window = \"end\"");
    w.os.open(9, 0.0, 300.0);
    w.send(Event::WindowsChanged(Scope::All));
    assert_eq!(w.order(), [1, 2, 3, 9]);
}

#[test]
fn existing_windows_can_be_left_alone_at_start() {
    let mut w = World::with_config("tile-existing = false");
    assert_eq!(w.engine.status().windows, 0);
    assert!(w.os.moves.is_empty());
    w.os.open(9, 0.0, 300.0);
    w.send(Event::WindowsChanged(Scope::All));
    assert_eq!(w.order(), [9], "only new windows are tiled");
}

#[test]
fn number_keys_jump_to_a_column_and_previous_goes_back() {
    let mut w = World::three_windows();
    w.command(Command::FocusColumn(
        spool_core::ColumnNumber::new(3).unwrap_or_else(|| unreachable!()),
    ));
    assert_eq!(w.engine.status().column, Some((3, 3)));
    w.command(Command::FocusFirst);
    w.command(Command::FocusPrevious);
    assert_eq!(w.engine.status().column, Some((3, 3)));
    assert_eq!(w.os.focus_calls, [3, 1, 3]);
}

#[test]
fn pausing_restores_windows_and_resuming_tiles_again() {
    let mut w = World::three_windows();
    w.command(Command::TogglePause);
    assert!(w.engine.status().paused);
    assert!([1, 2, 3].iter().all(|&id| w.os.on_screen(id)));
    // While paused, nothing is managed.
    w.os.open(9, 600.0, 300.0);
    w.os.moves.clear();
    w.send(Event::WindowsChanged(Scope::All));
    w.command(Command::FocusRight);
    assert!(w.os.moves.is_empty());
    w.command(Command::TogglePause);
    assert!(!w.engine.status().paused);
    assert_eq!(w.engine.status().windows, 4);
}

#[test]
fn with_animation_windows_slide_into_place() {
    let mut w = World::with_config("animation-ms = 100");
    w.command(Command::FocusRight);
    w.command(Command::FocusRight); // 3 scrolls in from the right
    let target = 505.0;
    let first = w.os.frame(3).x;
    assert!(first > target, "starts where it was, not at the target");
    w.wait(40);
    let mid = w.os.frame(3).x;
    assert!(mid > target && mid < first.max(1000.0), "in between: {mid}");
    w.wait(100);
    assert_eq!(w.os.frame(3).x, target);
    assert_eq!(w.engine.next_wakeup(), None, "no frames left to draw");
}

#[test]
fn scrolling_never_animates() {
    let mut w = World::with_config("animation-ms = 100");
    w.os.moves.clear();
    w.send(Event::Scroll {
        delta: -100.0,
        at: Point::new(500.0, 400.0),
    });
    assert_eq!(w.os.frame(1).x, -100.0);
}

#[test]
fn the_overview_maps_the_strip_and_what_is_on_screen() {
    let mut w = World::three_windows();
    let map = w
        .engine
        .overview()
        .unwrap_or_else(|| unreachable!("three windows tiled"));
    let xs: Vec<f64> = map.columns.iter().map(|c| c.span.x).collect();
    assert_eq!(xs, [0.0, 505.0, 1010.0]);
    assert_eq!((map.view.x, map.view.width), (0.0, 1000.0));
    let focused: Vec<&str> = map
        .columns
        .iter()
        .flat_map(|c| &c.windows)
        .filter(|win| win.focused)
        .map(|win| win.app_name.as_str())
        .collect();
    assert_eq!(focused, ["App 1"], "the readable name, not the id");

    w.command(Command::FocusLast);
    let map = w
        .engine
        .overview()
        .unwrap_or_else(|| unreachable!("still tiled"));
    assert!(map.view.x > 0.0, "the view scrolled right: {:?}", map.view);
    assert!(map.columns[2].windows[0].focused);

    w.command(Command::TogglePause);
    assert_eq!(w.engine.overview(), None, "nothing to map while paused");
}

#[test]
fn picking_a_window_focuses_it_and_scrolls_to_it() {
    let mut w = World::three_windows();
    w.send(Event::FocusWindow(WindowId(3)));
    assert_eq!(w.engine.status().column, Some((3, 3)));
    assert_eq!(w.os.focus_calls.last(), Some(&3));
    assert!(w.os.on_screen(3));
    // A window that has gone in the meantime is ignored.
    w.send(Event::FocusWindow(WindowId(99)));
    assert_eq!(w.engine.status().column, Some((3, 3)));
}

#[test]
fn an_app_key_jumps_to_the_app_and_again_to_its_next_window() {
    let mut w = World::three_windows();
    // Window 4 belongs to app 2 too: two windows of one app.
    w.os.windows
        .insert(4, (2, Rect::new(40.0, 0.0, 495.0, 800.0)));
    w.send(Event::WindowsChanged(Scope::All));
    w.send(Event::FocusWindow(WindowId(1)));
    let order = w.order();
    let (first, second) = (
        order.iter().position(|&id| id == 2).unwrap_or(usize::MAX),
        order.iter().position(|&id| id == 4).unwrap_or(usize::MAX),
    );
    let (near, far) = if first < second { (2, 4) } else { (4, 2) };

    w.send(Event::FocusApp("APP2".to_owned()));
    assert_eq!(
        w.os.focus_calls.last(),
        Some(&near),
        "the nearest one, any case"
    );
    w.send(Event::FocusApp("app2".to_owned()));
    assert_eq!(
        w.os.focus_calls.last(),
        Some(&far),
        "pressed again: the next one"
    );
    w.send(Event::FocusApp("app2".to_owned()));
    assert_eq!(w.os.focus_calls.last(), Some(&near), "and round again");

    assert!(w.engine.has_windows_of("app3"));
    assert!(!w.engine.has_windows_of("nothing"));
    let calls = w.os.focus_calls.len();
    w.send(Event::FocusApp("nothing".to_owned()));
    assert_eq!(
        w.os.focus_calls.len(),
        calls,
        "no such app: nothing happens"
    );
}

#[test]
fn resize_keys_step_the_width_and_stop_at_the_edges() {
    let mut w = World::three_windows();
    w.command(Command::GrowWidth);
    assert_eq!(w.os.frame(1).width, 545.0, "half width plus 5% of 1000");
    assert_eq!(w.os.frame(2).x, 555.0, "the next column made room");
    (0..20).for_each(|_| w.command(Command::GrowWidth));
    assert_eq!(w.os.frame(1).width, 1000.0, "no wider than the screen");
    (0..30).for_each(|_| w.command(Command::ShrinkWidth));
    assert_eq!(w.os.frame(1).width, 100.0, "no narrower than a tenth");
}

/// Windows 1 and 2 stacked in the first column, 2 (the bottom one) focused.
fn stacked() -> World {
    let mut w = World::three_windows();
    w.command(Command::FocusRight);
    w.command(Command::ConsumeIntoLeft);
    assert_eq!(w.os.frame(1).height, 395.0, "an even split to start");
    w
}

fn assert_fills_the_column(w: &World) {
    let (top, bottom) = (w.os.frame(1), w.os.frame(2));
    assert_eq!(top.y, 0.0);
    assert!(
        (bottom.y - (top.y + top.height + 10.0)).abs() <= 1.0,
        "{top:?} {bottom:?}"
    );
    assert!(
        (bottom.y + bottom.height - 800.0).abs() <= 1.0,
        "{bottom:?}"
    );
}

#[test]
fn resize_keys_step_a_stacked_windows_height() {
    let mut w = stacked();
    w.command(Command::GrowHeight);
    assert!(
        (w.os.frame(2).height - 434.5).abs() <= 1.0,
        "{:?}",
        w.os.frame(2)
    );
    assert_fills_the_column(&w);
    (0..30).for_each(|_| w.command(Command::GrowHeight));
    assert!(
        (w.os.frame(1).height - 79.0).abs() <= 1.0,
        "the other keeps a tenth"
    );
    assert_fills_the_column(&w);

    // Not stacked: nothing to share the height with.
    w.command(Command::FocusRight);
    let before = w.os.frame(3);
    w.command(Command::GrowHeight);
    assert_eq!(w.os.frame(3), before);
}

#[test]
fn a_mouse_resize_of_a_stacked_window_sticks() {
    let mut w = stacked();
    w.os.mouse_down = true;
    w.os.windows
        .insert(1, (1, Rect::new(0.0, 0.0, 495.0, 500.0)));
    w.send(Event::WindowGeometryChanged(WindowId(1)));
    w.os.mouse_down = false;
    w.wait(500);
    assert_eq!(w.os.frame(1).height, 500.0, "kept, not snapped back");
    assert_fills_the_column(&w);
}

#[test]
fn close_window_closes_what_the_os_has_focused() {
    let mut w = World::three_windows();
    w.command(Command::CloseWindow);
    assert_eq!(w.os.closed, [1]);
    // A floating window the user clicked closes, not the strip's focus.
    w.os.windows
        .insert(9, (9, Rect::new(100.0, 100.0, 300.0, 300.0)));
    w.os.focused = Some(9);
    w.command(Command::CloseWindow);
    assert_eq!(w.os.closed, [1, 9]);
}

/// The two windows share the screen half and half, `left` on the left.
fn assert_side_by_side(w: &World, left: u64, right: u64) {
    assert_eq!(w.os.frame(left), Rect::new(0.0, 0.0, 495.0, 800.0), "left");
    assert_eq!(
        w.os.frame(right),
        Rect::new(505.0, 0.0, 495.0, 800.0),
        "right"
    );
}

#[test]
fn bring_previous_puts_the_last_window_beside_this_one() {
    let mut w = World::three_windows();
    w.send(Event::FocusWindow(WindowId(3)));
    w.command(Command::BringPrevious);
    assert_eq!(w.order(), [2, 3, 1], "window 1 moved in right after 3");
    assert_side_by_side(&w, 3, 1);
    assert_eq!(w.os.focus_calls.last(), Some(&1), "ready to drag from");
}

#[test]
fn bring_app_pairs_it_with_a_full_width_window() {
    let mut w = World::three_windows();
    w.command(Command::ToggleFullWidth);
    assert_eq!(w.os.frame(1).width, 1000.0);
    w.send(Event::BringApp("app3".to_owned()));
    assert_eq!(w.order(), [1, 3, 2]);
    assert_side_by_side(&w, 1, 3);
}

#[test]
fn an_app_that_has_to_open_first_lands_beside_when_its_window_appears() {
    let mut w = World::three_windows();
    w.command(Command::ToggleFullWidth);
    w.send(Event::BringApp("app7".to_owned()));
    w.os.open(7, 300.0, 600.0);
    w.os.focused = Some(7);
    w.send(Event::WindowsChanged(Scope::All));
    assert_eq!(w.order(), [1, 7, 2, 3]);
    assert_side_by_side(&w, 1, 7);

    // A window that takes too long is placed as usual, leaving the screen alone.
    w.command(Command::FocusLeft);
    w.command(Command::ToggleFullWidth);
    let before = w.os.frame(1).width;
    w.send(Event::BringApp("app8".to_owned()));
    w.now += Duration::from_secs(6);
    w.os.open(8, 300.0, 600.0);
    w.send(Event::WindowsChanged(Scope::All));
    assert_eq!(w.os.frame(1).width, before, "not halved for a late window");
}

const LAYOUT: &str = r#"
[[layout]]
app = "app3"
width = 0.5

[[layout]]
apps = ["app9", "app1", "app2"]   # app9 isn't open
width = 0.5
"#;

#[test]
fn the_layout_arranges_open_apps_at_start() {
    let w = World::three_windows_with(LAYOUT);
    assert_eq!(w.order(), [3, 1, 2]);
    assert_eq!(w.os.frame(3), Rect::new(0.0, 0.0, 495.0, 800.0));
    assert_eq!(
        w.os.frame(1),
        Rect::new(505.0, 0.0, 495.0, 395.0),
        "stacked, top"
    );
    assert_eq!(
        w.os.frame(2),
        Rect::new(505.0, 405.0, 495.0, 395.0),
        "stacked, bottom"
    );
}

#[test]
fn apply_layout_puts_things_back_after_they_moved() {
    let mut w = World::three_windows_with(LAYOUT);
    w.command(Command::Expel);
    w.command(Command::MoveRight);
    assert_ne!(w.order(), [3, 1, 2]);
    w.command(Command::ApplyLayout);
    assert_eq!(w.os.frame(2), Rect::new(505.0, 405.0, 495.0, 395.0));
    assert_eq!(w.os.frame(3).x, 0.0);
}

#[test]
fn the_focus_frame_follows_the_active_window() {
    let mut w = World::three_windows();
    assert_eq!(w.engine.focus_frame(), Some((WindowId(1), w.os.frame(1))));
    w.command(Command::FocusRight);
    assert_eq!(w.engine.focus_frame(), Some((WindowId(2), w.os.frame(2))));
    // Focus went somewhere Spool doesn't tile (the desktop, a dialog): no border.
    w.os.focused = None;
    w.send(Event::FocusChanged);
    assert_eq!(w.engine.focus_frame(), None);
}

#[test]
fn a_slide_starts_gently_and_is_bracketed_by_start_and_stop() {
    let mut w = World::three_windows_with("animation-ms = 160");
    let start = w.os.frame(2).x;
    w.command(Command::FocusRight);
    w.command(Command::FocusRight);
    assert_eq!(
        w.os.animations,
        [Animation::Running],
        "one start for both presses"
    );
    w.wait(16);
    let moved = (w.os.frame(2).x - start).abs();
    assert!(
        moved < 30.0,
        "the first frame eases in, not a jump: moved {moved}"
    );
    (0..20).for_each(|_| w.wait(16));
    assert_eq!(w.os.animations, [Animation::Running, Animation::Stopped]);
    assert!(w.os.on_screen(3), "and it ends in place");
}

#[test]
fn a_dialog_floats_where_the_app_put_it_until_tiled_by_hand() {
    let mut w = World::three_windows();
    let picker = Rect::new(300.0, 200.0, 400.0, 300.0);
    w.os.windows.insert(9, (1, picker));
    w.os.dialogs.insert(9);
    w.send(Event::WindowsChanged(Scope::App(AppId(1))));
    assert_eq!(w.order(), [1, 2, 3], "no column for the dialog");
    assert_eq!(w.os.frame(9), picker, "left where the app put it");

    w.os.focused = Some(9);
    w.command(Command::ToggleFloat);
    assert_eq!(w.order(), [1, 9, 2, 3], "toggle-float tiles it");
    w.send(Event::WindowsChanged(Scope::All));
    assert_eq!(w.order(), [1, 9, 2, 3], "and it stays tiled");
}

#[test]
fn a_window_that_turns_always_on_top_leaves_the_strip() {
    let mut w = World::three_windows();
    w.os.dialogs.insert(2);
    w.send(Event::WindowsChanged(Scope::App(AppId(2))));
    assert_eq!(w.order(), [1, 3]);
    assert!(w.os.on_screen(2), "it is put on screen, not left parked");
}

#[test]
fn the_whole_strip_moves_to_the_next_display_and_back() {
    let mut w = World::three_windows();
    let second = Rect::new(1000.0, 0.0, 800.0, 600.0);
    w.os.displays.push(Display {
        id: DisplayId(2),
        frame: second,
        area: second,
    });
    w.send(Event::DisplaysChanged);
    w.command(Command::FocusRight);
    w.command(Command::MoveStripToNextDisplay);
    assert_eq!(w.order(), Vec::<u64>::new(), "nothing left behind");
    let on_second: Vec<u64> = w
        .engine
        .strip(DisplayId(2))
        .map(|s| s.windows().map(|id| id.0).collect())
        .unwrap_or_default();
    assert_eq!(on_second, [1, 2, 3], "order kept");
    assert!(
        second.intersects(&w.os.frame(2)),
        "the focused one is shown there"
    );
    assert_eq!(w.os.focus_calls.last(), Some(&2), "and keeps focus");

    w.command(Command::MoveStripToNextDisplay);
    assert_eq!(w.order(), [1, 2, 3], "and it comes back");
}

#[test]
fn focus_cycles_between_displays() {
    let mut w = World::three_windows();
    let second = Rect::new(1000.0, 0.0, 800.0, 600.0);
    w.os.displays.push(Display {
        id: DisplayId(2),
        frame: second,
        area: second,
    });
    w.send(Event::DisplaysChanged);
    w.command(Command::FocusRight);
    w.command(Command::MoveToNextDisplay);
    assert_eq!(
        w.os.focus_calls.last(),
        Some(&2),
        "2 went to the second display"
    );

    w.command(Command::FocusNextDisplay);
    assert_eq!(
        w.os.focus_calls.last(),
        Some(&1),
        "back on the first display"
    );
    w.command(Command::FocusNextDisplay);
    assert_eq!(w.os.focus_calls.last(), Some(&2), "and round again");
}

#[test]
fn full_width_takes_effect_on_the_first_press_while_sliding() {
    let mut w = World::three_windows_with("animation-ms = 160");
    w.os.real_sizes = true;
    w.command(Command::FocusRight);
    (0..30).for_each(|_| w.wait(16));
    assert!(w.os.on_screen(2), "the right-hand window of two");

    w.command(Command::ToggleFullWidth);
    (0..30).for_each(|_| w.wait(16));
    w.send(Event::WindowGeometryChanged(WindowId(2)));
    (0..30).for_each(|_| w.wait(16));
    assert_eq!(w.os.frame(2).x, SCREEN.x);
    assert_eq!(w.os.frame(2).width, SCREEN.width, "full width, not cut off");
    assert_eq!(
        w.width_of(2),
        Some(spool_core::ColumnWidth::Fraction(1.0)),
        "still full width, so a second press goes back"
    );
}

impl World {
    /// Floats a window with `toggle-float`, as if it had focus.
    fn float(&mut self, id: u64) {
        self.os.focused = Some(id);
        self.command(Command::ToggleFloat);
    }
}

#[test]
fn the_floating_key_brings_floated_windows_back_newest_first() {
    let mut w = World::three_windows();
    w.float(2);
    w.float(3);
    w.os.focused = Some(1);
    w.command(Command::FocusFloating);
    assert_eq!(w.os.focused, Some(3), "the last one floated");
    w.command(Command::FocusFloating);
    assert_eq!(w.os.focused, Some(2), "then the one before");
    w.command(Command::FocusFloating);
    assert_eq!(w.os.focused, Some(3), "round again");

    w.float(3);
    w.os.focused = Some(1);
    w.command(Command::FocusFloating);
    assert_eq!(w.os.focused, Some(2), "a window tiled again drops out");
}

#[test]
fn pinned_floats_stay_on_top_until_tiled_or_spool_lets_go() {
    let mut off = World::three_windows();
    off.float(2);
    assert!(off.os.pins.is_empty(), "pin-floats is off by default");

    let mut w = World::three_windows_with("pin-floats = true");
    w.float(2);
    assert_eq!(w.os.pins, [(2, Pin::On)]);
    w.float(2);
    assert_eq!(w.os.pins, [(2, Pin::On), (2, Pin::Off)], "tiled again");
    w.float(3);
    w.engine.restore(&mut w.os);
    assert_eq!(w.os.pins.last(), Some(&(3, Pin::Off)), "quitting unpins");
}

#[test]
fn a_floating_app_opens_at_its_size_once() {
    let config = "[apps.app4]\nfloat = true\nwidth = 0.5\nheight = 0.5\n\
                  [apps.app2]\nheight = 0.5\n";
    let mut w = World::three_windows_with(config);
    let open = Rect::new(100.0, 50.0, 300.0, 200.0);
    w.os.windows.insert(8, (4, open));
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    assert_eq!(w.order(), [1, 2, 3], "not tiled");
    assert_eq!(
        w.os.frame(8),
        Rect::new(250.0, 200.0, 500.0, 400.0),
        "a quarter, centred"
    );

    let moved = Rect::new(0.0, 0.0, 600.0, 300.0);
    w.os.windows.insert(8, (4, moved));
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    assert_eq!(w.os.frame(8), moved, "then it's the user's to move");

    w.os.focused = Some(1);
    w.command(Command::FocusFloating);
    assert_eq!(w.os.focused, Some(8), "the floating key reaches it");

    w.float(2);
    assert_eq!(
        w.os.frame(2).height,
        400.0,
        "floating by hand takes the height too"
    );
}

#[test]
fn floating_app_windows_open_before_spool_keep_their_size() {
    let mut os = Fake::new();
    let open = Rect::new(100.0, 50.0, 300.0, 200.0);
    os.windows.insert(8, (4, open));
    let config = Config::parse("[apps.app4]\nfloat = true\nwidth = 0.5\nheight = 0.5")
        .unwrap_or_else(|e| unreachable!("test config: {e}"));
    let mut engine = Engine::new(config);
    engine.handle(&mut os, Event::Started, Instant::now());
    engine.handle(&mut os, Event::WindowsChanged(Scope::All), Instant::now());
    assert_eq!(os.frame(8), open);
}

#[test]
fn a_reload_that_floats_an_app_takes_its_windows_out_and_sizes_them() {
    let mut w = World::three_windows();
    let config = "gap = 10\npadding = 0\n[apps.app2]\nfloat = true\nwidth = 0.5\nheight = 0.5";
    w.engine
        .set_config(Config::parse(config).unwrap_or_else(|e| unreachable!("test config: {e}")));
    w.engine.flush(&mut w.os, w.now);
    assert_eq!(w.order(), [1, 3], "out of the strip");
    assert_eq!(
        w.os.frame(2),
        Rect::new(250.0, 200.0, 500.0, 400.0),
        "a quarter, centred"
    );

    w.os.focused = Some(1);
    w.command(Command::FocusFloating);
    assert_eq!(w.os.focused, Some(2), "and the floating key reaches it");
}

#[test]
fn an_app_key_reaches_the_apps_floating_windows() {
    let mut w = World::three_windows_with("[apps.app4]\nfloat = true\nkey = \"ctrl+alt+d\"");
    w.os.windows
        .insert(8, (4, Rect::new(0.0, 0.0, 300.0, 200.0)));
    w.os.windows
        .insert(9, (4, Rect::new(0.0, 0.0, 300.0, 200.0)));
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    assert!(w.engine.has_windows_of("app4"));
    w.send(Event::FocusApp("app4".to_owned()));
    assert_eq!(w.os.focused, Some(9), "the newest");
}

#[test]
fn a_floating_apps_key_hides_and_shows_it() {
    let mut w = World::three_windows_with("[apps.app4]\nfloat = true\nkey = \"ctrl+alt+d\"");
    let frame = Rect::new(100.0, 100.0, 300.0, 200.0);
    for id in [8, 9] {
        w.os.windows.insert(id, (4, frame));
    }
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    let key = || Event::FocusApp("app4".to_owned());

    w.send(key());
    assert_eq!(w.os.focused, Some(9), "shown and in front");
    w.send(key());
    assert!(
        !w.os.on_screen(8) && !w.os.on_screen(9),
        "pressed again: both hidden"
    );
    assert_eq!(w.os.focused, Some(1), "back to the strip");

    w.send(key());
    assert_eq!(Some(w.os.frame(8)), Some(frame), "back where they were");
    assert_eq!(Some(w.os.frame(9)), Some(frame));
    assert_eq!(w.os.focused, Some(9));

    // Hidden, then reached another way (app switcher, Dock): it comes back.
    w.send(key());
    w.os.focused = Some(8);
    w.send(Event::FocusChanged);
    assert_eq!(Some(w.os.frame(8)), Some(frame));
    assert!(!w.os.on_screen(9), "the other stays hidden");

    // Quitting never leaves one in the corner.
    w.engine.restore(&mut w.os);
    assert_eq!(Some(w.os.frame(9)), Some(frame));
}

#[test]
fn a_display_rule_sets_new_windows_widths_there() {
    let mut w = World::three_windows_with("[displays.\"screen 2\"]\ndefault-width = 0.25");
    w.os.displays.push(Display {
        id: DisplayId(2),
        frame: Rect::new(1000.0, 0.0, 800.0, 600.0),
        area: Rect::new(1000.0, 0.0, 800.0, 600.0),
    });
    w.send(Event::DisplaysChanged);
    w.command(Command::FocusNextDisplay);
    w.os.open(4, 1100.0, 300.0);
    w.os.focused = Some(4);
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    let width = w
        .engine
        .strip(DisplayId(2))
        .and_then(|s| s.columns().first().map(|c| c.width()));
    assert_eq!(width, Some(spool_core::ColumnWidth::Fraction(0.25)));
}

#[test]
fn a_new_workspace_below_hides_this_one_and_takes_new_windows() {
    let mut w = World::three_windows();
    w.command(Command::FocusWorkspaceDown);
    assert_eq!(w.order(), Vec::<u64>::new(), "an empty workspace");
    assert_eq!(w.engine.status().workspace, (2, 2));
    assert!(
        (1..=3).all(|id| !w.os.on_screen(id)),
        "the others are parked"
    );

    w.os.open(4, 0.0, 300.0);
    w.os.focused = Some(4);
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    assert_eq!(w.order(), [4]);

    w.command(Command::FocusWorkspaceUp);
    assert_eq!(w.order(), [1, 2, 3]);
    assert!(w.os.on_screen(1) && !w.os.on_screen(4));
    assert_eq!(w.engine.status().workspace, (1, 2));
}

#[test]
fn an_empty_workspace_goes_away_when_left() {
    let mut w = World::three_windows();
    w.command(Command::FocusWorkspaceDown);
    w.command(Command::FocusWorkspaceUp);
    assert_eq!(w.engine.status().workspace, (1, 1));
    w.command(Command::FocusWorkspaceUp);
    assert_eq!(w.order(), [1, 2, 3], "nothing above the first");
}

#[test]
fn a_window_taken_to_another_workspace_is_followed_and_found_again() {
    let mut w = World::three_windows();
    w.os.focused = Some(2);
    w.send(Event::FocusChanged);
    w.command(Command::MoveToWorkspaceDown);
    assert_eq!(w.order(), [2], "it went down, and so did we");
    assert_eq!(w.os.focused, Some(2));

    w.command(Command::FocusWorkspaceUp);
    assert_eq!(w.order(), [1, 3]);
    w.send(Event::FocusWindow(WindowId(2)));
    assert_eq!(w.order(), [2], "focusing it brings its workspace back");
    assert!(w.os.on_screen(2));

    w.command(Command::FocusWorkspaceUp);
    w.os.windows.remove(&2);
    w.send(Event::WindowGone(WindowId(2)));
    assert_eq!(
        w.engine.status().workspace,
        (1, 1),
        "closing it empties its workspace"
    );
}

#[test]
fn the_workspaces_overview_lists_every_workspace_top_to_bottom() {
    let mut w = World::three_windows();
    w.os.focused = Some(2);
    w.send(Event::FocusChanged);
    w.command(Command::MoveToWorkspaceDown);
    let ids = |row: &spool_core::WorkspaceRow| -> Vec<u64> {
        row.columns
            .iter()
            .flat_map(|c| c.windows.iter().map(|w| w.id.0))
            .collect()
    };
    let all = w.engine.workspaces();
    let rows: Vec<Vec<u64>> = all.iter().flat_map(|a| a.rows.iter().map(ids)).collect();
    assert_eq!(rows, [vec![1, 3], vec![2]]);
    assert_eq!(all.map(|a| a.current), Some(1), "we followed it down");

    w.command(Command::FocusWorkspaceDown);
    let all = w.engine.workspaces();
    let rows: Vec<Vec<u64>> = all.iter().flat_map(|a| a.rows.iter().map(ids)).collect();
    assert_eq!(rows, [vec![1, 3], vec![2], vec![]], "the new one is empty");
    assert_eq!(all.map(|a| a.current), Some(2));
}

/// A fresh engine on the same windows, as after quitting and starting Spool.
fn restart(os: &mut Fake, session: Session) -> Engine {
    let config = Config::parse("gap = 10\npadding = 0").unwrap_or_else(|e| unreachable!("{e}"));
    let mut engine = Engine::new(config);
    engine.set_session(session);
    engine.handle(os, Event::Started, Instant::now());
    engine.flush(os, Instant::now());
    engine
}

fn order_of(engine: &Engine) -> Vec<u64> {
    engine
        .strip(DisplayId(1))
        .map(|s| s.windows().map(|w| w.0).collect())
        .unwrap_or_default()
}

#[test]
fn a_restart_puts_columns_and_workspaces_back() {
    let mut w = World::three_windows();
    w.os.focused = Some(3);
    w.send(Event::FocusChanged);
    w.command(Command::MoveLeft);
    w.os.focused = Some(1);
    w.send(Event::FocusChanged);
    w.command(Command::MoveToWorkspaceDown);
    w.command(Command::FocusWorkspaceUp);
    assert_eq!(w.order(), [3, 2]);

    let saved = Session::from_toml(&w.engine.session().to_toml());
    let mut engine = restart(&mut w.os, saved);
    assert_eq!(order_of(&engine), [3, 2], "the same order");
    assert_eq!(engine.status().workspace, (1, 2), "and the workspace below");
    assert!(!w.os.on_screen(1), "parked there");
    engine.handle(
        &mut w.os,
        Event::Command(Command::FocusWorkspaceDown),
        Instant::now(),
    );
    assert_eq!(order_of(&engine), [1]);
}

#[test]
fn a_window_that_is_gone_is_replaced_by_one_of_its_app() {
    let mut w = World::three_windows();
    let column = |id, app: &str| SessionColumn {
        width: 0.5,
        pixels: false,
        windows: vec![SessionWindow {
            id,
            app: app.to_owned(),
        }],
    };
    let saved = Session {
        displays: vec![SessionDisplay {
            name: "Screen 1".to_owned(),
            active: 0,
            workspaces: vec![SessionWorkspace {
                columns: vec![column(3, "app3"), column(99, "app2")],
            }],
        }],
    };
    let engine = restart(&mut w.os, saved);
    assert_eq!(
        order_of(&engine),
        [3, 2, 1],
        "2 stands in for 99; 1 follows"
    );
}

#[test]
fn the_switcher_list_starts_with_the_last_window_and_reaches_everything() {
    let mut w = World::three_windows();
    w.float(3);
    for id in [1, 2] {
        w.os.focused = Some(id);
        w.send(Event::FocusChanged);
    }
    // 3 floats. Then a window on another workspace, and back to 2:
    w.command(Command::FocusWorkspaceDown);
    w.os.open(4, 0.0, 300.0);
    w.os.focused = Some(4);
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    w.command(Command::FocusWorkspaceUp);
    w.os.focused = Some(2);
    w.send(Event::FocusChanged);

    let listed: Vec<(u64, WindowPlace)> = w
        .engine
        .windows()
        .iter()
        .map(|l| (l.id.0, l.place))
        .collect();
    // 4 was focused last before 2, on the other workspace: first, so a bare
    // Enter goes back there.
    assert_eq!(listed.first(), Some(&(4, WindowPlace::OtherWorkspace)));
    for want in [(1, WindowPlace::Strip), (3, WindowPlace::Floating)] {
        assert!(listed.contains(&want), "{want:?} in {listed:?}");
    }
    assert_eq!(listed.len(), 4, "each window once: {listed:?}");

    // Picking the floating one focuses it; the one on the other workspace
    // switches there.
    w.send(Event::FocusWindow(WindowId(3)));
    assert_eq!(w.os.focused, Some(3));
    w.send(Event::FocusWindow(WindowId(4)));
    assert_eq!(w.os.focused, Some(4));
    assert_eq!(w.order(), [4]);
}

#[test]
fn t_tiles_a_window_its_app_rule_floats_and_it_stays_tiled() {
    let rule = "[apps.app4]\nfloat = true";
    let mut w = World::three_windows_with(rule);
    w.os.windows
        .insert(8, (4, Rect::new(100.0, 100.0, 300.0, 200.0)));
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    assert!(!w.order().contains(&8), "floats by its rule");

    w.float(8);
    assert!(w.order().contains(&8), "t tiles it");
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    w.engine
        .set_config(Config::parse(rule).unwrap_or_else(|e| unreachable!("{e}")));
    w.engine.flush(&mut w.os, Instant::now());
    assert!(
        w.order().contains(&8),
        "and stays tiled through updates and reloads"
    );

    // The app's new windows still float.
    w.os.windows
        .insert(9, (4, Rect::new(100.0, 100.0, 300.0, 200.0)));
    w.send(Event::WindowsChanged(Scope::App(AppId(4))));
    assert!(!w.order().contains(&9));
}
