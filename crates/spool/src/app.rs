//! What every platform shares: turning OS input into engine events, the
//! app-level commands (reload, shortcuts, config, quit), the overlay and tray,
//! and the batching discipline: handle a whole burst of input, then lay out once.

use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use spool_core::{
    Command, Config, Engine, Event, Key, KeyCombo, Modifiers, Platform, Rect, Resize, Scope,
    Session, Status, WindowId, WindowKind, WindowMove,
};

use crate::config_file;
use crate::hints::{self, Hints};
use crate::minimap::{self, MapMode, Minimap, Rgb};
use crate::scene::{Scene, Slot};
use crate::sheet::{Outcome as SheetOutcome, Sheet};
use crate::switcher::{Entry, Outcome, Switcher};
use crate::ui::{self, Anchor, FOCUS_BORDER_WIDTH, FocusBorder, Overlay, Run, Shortcuts, Tray};
use crate::workspaces;

/// How long the map stays up after moving around.
const GLANCE_FOR: Duration = Duration::from_millis(1200);
/// How long a map opened on purpose stays up after the last thing that happened.
const PINNED_FOR: Duration = Duration::from_secs(10);
/// How long notices (pause, warnings) stay up.
const NOTICE_FOR: Duration = Duration::from_secs(5);
/// How long the shortcut list stays up unless toggled off.
const SHORTCUTS_FOR: Duration = Duration::from_secs(20);
/// How long the first-run welcome stays up unless toggled off.
const WELCOME_FOR: Duration = Duration::from_secs(45);

/// Closes the shortcut list and the pinned overview. Claimed only while one of
/// them is up, so Esc keeps working in every app the rest of the time.
const ESCAPE: KeyCombo = KeyCombo {
    key: Key::Escape,
    modifiers: Modifiers::empty(),
};

/// What an app key does: plain, or with shift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppKey {
    Jump,
    Bring,
}

/// Input a backend collects from the OS.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Event(Event),
    Hotkey(KeyCombo),
    /// Picked from the tray menu.
    Command(Command),
    /// Clicked in the overview.
    Pick(WindowId),
    /// The config file (or its folder) changed on disk.
    ConfigTouched,
    /// The modifier keys held now; sent only while [`Backend::watch_modifiers`]
    /// is on.
    Modifiers(Modifiers),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Quit,
}

/// Whether this is the first time Spool runs on this machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstRun {
    Yes,
    No,
}

/// The OS services beyond [`Platform`] that only the app layer uses.
pub trait Backend: Platform {
    /// Replaces all global hotkeys. Returns the combos the OS refused (usually
    /// because another app holds them).
    fn bind_keys(&mut self, combos: &[KeyCombo]) -> Vec<KeyCombo>;
    /// Starts or stops turning modifier+scroll into [`Event::Scroll`].
    fn set_scroll_modifiers(
        &mut self,
        modifiers: Option<Modifiers>,
    ) -> Result<(), ScrollUnavailable>;
    /// Shows (or replaces) the text overlay.
    fn show_overlay(&mut self, overlay: &Overlay);
    fn hide_overlay(&mut self);
    /// Shows (or redraws) a panel in its slot. When the scene takes clicks, a
    /// click on one of its targets arrives as [`Input::Pick`]; [`Scene::hit`]
    /// finds its window.
    fn show_scene(&mut self, slot: Slot, scene: &Scene);
    fn hide_scene(&mut self, slot: Slot);
    /// Starts or stops sending [`Input::Modifiers`] whenever the held
    /// modifier keys change. Only while the hint bar is wanted: watching the
    /// keyboard costs a little on every key press. `Err` says why it can't.
    fn watch_modifiers(&mut self, _on: bool) -> Result<(), &'static str> {
        Err("not supported here yet")
    }
    /// Draws the border around the active window where it is now, or takes
    /// it away (`None`). Called only when it changes.
    fn set_focus_border(&mut self, _border: Option<FocusBorder>) {}
    /// Brings an app forward, opening it if it isn't running. `false` where the
    /// platform can't (then the user is told there's no window to jump to).
    fn open_app(&mut self, _app: &str) -> bool {
        false
    }
    /// A window's title (for a browser, its current tab), for the overview.
    fn window_title(&mut self, _window: WindowId) -> Option<String> {
        None
    }
    /// Screen pixels per point, to size the overview (1.0 where the OS
    /// already works in points, as macOS does).
    fn ui_scale(&self) -> f64 {
        1.0
    }
    /// Updates the menu bar / tray icon. Picks from its menu arrive as
    /// [`Input::Command`].
    fn set_tray(&mut self, tray: &Tray);
}

#[derive(Debug, thiserror::Error)]
pub enum ScrollUnavailable {
    /// This platform can't do it yet: not worth a warning.
    #[error("scroll-to-slide is not available here: {0}")]
    #[cfg_attr(not(windows), allow(dead_code))]
    NotSupported(&'static str),
    /// It should work but the OS said no: the user can fix this.
    #[error("scroll-to-slide is off: {0}")]
    #[cfg_attr(windows, allow(dead_code))]
    Refused(&'static str),
}

/// Everything the app starts from, gathered before the backend exists.
pub struct Setup {
    pub config: Config,
    pub config_path: Option<PathBuf>,
    /// Found before start-up, e.g. a config file that doesn't parse.
    pub config_problem: Option<String>,
    pub first_run: FirstRun,
    /// Where the arrangement is saved between runs; `None` saves nothing.
    pub session_path: Option<PathBuf>,
    /// The log file, for the menu's "Open log".
    pub log_path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Showing {
    Notice,
    Switcher,
}

/// The panel in [`Slot::Panel`].
#[derive(Clone, Debug)]
enum Panel {
    /// The shortcut sheet, or its command search while typing.
    Sheet(Sheet),
    Workspaces,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Health {
    Fine,
    /// A bug hit: windows were rescued, and nothing else is trusted.
    Crashed,
}

/// Things the user should know about, by source, so fixing one clears it.
#[derive(Default)]
struct Problems {
    config: Option<String>,
    shortcuts: Vec<String>,
    scroll: Option<String>,
    hints: Option<String>,
}

impl Problems {
    fn all(&self) -> Vec<String> {
        self.config
            .iter()
            .chain(&self.shortcuts)
            .chain(&self.scroll)
            .chain(&self.hints)
            .cloned()
            .collect()
    }
}

pub struct App<B: Backend> {
    engine: Engine,
    backend: B,
    config_path: Option<PathBuf>,
    /// The config file's text as last loaded, so only real edits reload.
    config_text: Option<String>,
    /// When to look at the config file after it was touched.
    reload_at: Option<Instant>,
    log_path: Option<PathBuf>,
    problems: Problems,
    /// Problems not yet flashed on screen.
    unannounced: bool,
    overlay: Option<(Showing, Instant)>,
    /// The overview: how it's up, until when, and what was last drawn.
    map: Option<(MapMode, Instant)>,
    drawn_map: Option<Minimap>,
    /// The sheet or the workspaces overview, until when, and what was drawn.
    panel: Option<(Panel, Instant)>,
    drawn_panel: Option<Scene>,
    hints: Hints,
    drawn_hints: Option<Scene>,
    drawn_border: Option<FocusBorder>,
    /// Keys held beyond the bindings while a panel needs them: Esc to close
    /// one, or the typing keys while the switcher is open.
    held: Vec<KeyCombo>,
    switcher: Option<Switcher>,
    tray: Option<Tray>,
    first_run: FirstRun,
    health: Health,
    session: SessionFile,
}

/// The saved arrangement: written a moment after things change, and only
/// when it differs from what's on disk.
struct SessionFile {
    path: Option<PathBuf>,
    written: String,
    save_at: Option<Instant>,
}

/// How long after a change the session is saved, so a burst of moves costs
/// one write.
/// How long after the config file is touched it's read, so an editor's
/// several writes of one save cost one reload.
const RELOAD_AFTER: std::time::Duration = std::time::Duration::from_millis(150);

/// The switcher closes after this long without a key, so it can't hold the
/// typing keys if it's forgotten.
const SWITCHER_IDLE: Duration = Duration::from_secs(30);

const SAVE_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

impl SessionFile {
    fn load(path: Option<PathBuf>) -> (SessionFile, Option<Session>) {
        let text = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let session = (!text.is_empty()).then(|| Session::from_toml(&text));
        (
            SessionFile {
                path,
                written: text,
                save_at: None,
            },
            session,
        )
    }

    fn save(&mut self, session: &Session) {
        self.save_at = None;
        let Some(path) = &self.path else {
            return;
        };
        let text = session.to_toml();
        if text == self.written {
            return;
        }
        match std::fs::write(path, &text) {
            Ok(()) => self.written = text,
            Err(e) => tracing::warn!(path = %path.display(), "couldn't save the session: {e}"),
        }
    }
}

impl<B: Backend> App<B> {
    pub fn new(backend: B, setup: Setup) -> Self {
        let (session, saved) = SessionFile::load(setup.session_path);
        let mut engine = Engine::new(setup.config);
        if let Some(saved) = saved {
            engine.set_session(saved);
        }
        let mut app = App {
            engine,
            backend,
            config_text: setup
                .config_path
                .as_ref()
                .and_then(|p| std::fs::read_to_string(p).ok()),
            reload_at: None,
            config_path: setup.config_path,
            log_path: setup.log_path,
            problems: Problems {
                config: setup.config_problem,
                ..Problems::default()
            },
            unannounced: false,
            overlay: None,
            map: None,
            drawn_map: None,
            panel: None,
            drawn_panel: None,
            hints: Hints::Idle,
            drawn_hints: None,
            drawn_border: None,
            held: Vec::new(),
            switcher: None,
            tray: None,
            first_run: setup.first_run,
            health: Health::Fine,
            session,
        };
        app.apply_input_config();
        app
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn start(&mut self, now: Instant) {
        self.guarded(|app| {
            app.engine.handle(&mut app.backend, Event::Started, now);
            app.engine.flush(&mut app.backend, now);
            let status = app.engine.status();
            tracing::info!(windows = status.windows, "spool is tiling");
            if app.first_run == FirstRun::Yes {
                let sheet = Sheet::new(Shortcuts::new(app.engine.config()), true);
                app.open_panel(Panel::Sheet(sheet), now + WELCOME_FOR);
            }
            app.after_pass(now, false);
            Flow::Continue
        });
    }

    /// Handles a burst of input, then applies one layout pass.
    pub fn handle(&mut self, inputs: Vec<Input>, now: Instant) -> Flow {
        self.guarded(|app| app.handle_burst(inputs, now))
    }

    /// Runs `f`, which may call into the backend too. If anything panics, every
    /// window is put back on screen, so a bug can't leave windows parked out of
    /// sight, and the app asks to quit.
    pub fn guarded(&mut self, f: impl FnOnce(&mut Self) -> Flow) -> Flow {
        if self.health == Health::Crashed {
            return Flow::Quit;
        }
        match catch_unwind(AssertUnwindSafe(|| f(self))) {
            Ok(flow) => flow,
            Err(_) => {
                self.health = Health::Crashed;
                let rescued = catch_unwind(AssertUnwindSafe(|| rescue(&mut self.backend)));
                tracing::error!(
                    rescued = rescued.unwrap_or(0),
                    "Spool hit a bug and stopped; windows were put back on screen. \
                     Please report the message above."
                );
                Flow::Quit
            }
        }
    }

    pub fn next_wakeup(&self) -> Option<Instant> {
        [
            self.engine.next_wakeup(),
            self.overlay.map(|(_, until)| until),
            self.map.map(|(_, until)| until),
            self.panel.as_ref().map(|(_, until)| *until),
            self.hints.wakeup(),
            self.session.save_at,
            self.reload_at,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    #[cfg_attr(windows, allow(dead_code, reason = "Windows handles every wakeup"))]
    pub fn wakeup_due(&self, now: Instant) -> bool {
        self.next_wakeup().is_some_and(|t| t <= now)
    }

    /// Puts every window back on screen before exiting.
    /// Saves the arrangement, unless paused (which forgets it on purpose).
    fn save_session(&mut self) {
        self.session.save_at = None;
        if !self.engine.status().paused {
            self.session.save(&self.engine.session());
        }
    }

    pub fn shutdown(&mut self) {
        self.save_session();
        if self.health == Health::Fine {
            self.backend.hide_overlay();
            Slot::ALL
                .into_iter()
                .for_each(|slot| self.backend.hide_scene(slot));
            self.backend.set_focus_border(None);
            self.engine.restore(&mut self.backend);
        }
        tracing::info!("windows restored; bye");
    }

    fn handle_burst(&mut self, inputs: Vec<Input>, now: Instant) -> Flow {
        let mut moved = false;
        for input in coalesce(inputs) {
            if let Input::Hotkey(_) = input {
                self.hints = self.hints.key();
            }
            let command = match input {
                Input::Event(event) => {
                    moved |= matches!(event, Event::Scroll { .. });
                    self.engine.handle(&mut self.backend, event, now);
                    continue;
                }
                Input::Hotkey(combo) if self.switcher.is_some() && combo.modifiers.is_empty() => {
                    self.switcher_key(combo.key, now);
                    continue;
                }
                Input::Hotkey(combo) if self.panel.is_some() && combo.modifiers.is_empty() => {
                    if let Flow::Quit = self.panel_key(combo.key, now, &mut moved) {
                        return Flow::Quit;
                    }
                    continue;
                }
                Input::Modifiers(held) => {
                    let common = Shortcuts::common(self.engine.config());
                    self.hints = self.hints.modifiers(held, common, now);
                    continue;
                }
                Input::Hotkey(combo) => match self.engine.config().bindings.get(&combo) {
                    Some(command) => *command,
                    None => {
                        let config = self.engine.config();
                        if let Some(app) = config.app_keys.get(&combo).cloned() {
                            self.app_key(app, AppKey::Jump, now);
                        } else if let Some(app) = config.app_bring_keys.get(&combo).cloned() {
                            self.app_key(app, AppKey::Bring, now);
                        } else if combo == ESCAPE {
                            self.dismiss();
                        }
                        continue;
                    }
                },
                Input::Command(command) => command,
                Input::Pick(window) => {
                    self.engine
                        .handle(&mut self.backend, Event::FocusWindow(window), now);
                    self.map = None;
                    if matches!(self.panel, Some((Panel::Workspaces, _))) {
                        self.panel = None;
                    }
                    continue;
                }
                Input::ConfigTouched => {
                    // Editors write in several steps; settle first.
                    self.reload_at = Some(now + RELOAD_AFTER);
                    continue;
                }
            };
            if let Flow::Quit = self.run(command, now, &mut moved) {
                return Flow::Quit;
            }
        }
        if self.engine.next_wakeup().is_some_and(|t| t <= now) {
            self.engine.handle(&mut self.backend, Event::Tick, now);
        }
        // An open map stays while it's being used.
        if let Some((MapMode::Pinned, until)) = &mut self.map {
            *until = (*until).max(now + PINNED_FOR / 2);
        }
        self.engine.flush(&mut self.backend, now);
        self.after_pass(now, moved);
        Flow::Continue
    }

    /// Runs a command from a key, the menu or the command search.
    fn run(&mut self, command: Command, now: Instant, moved: &mut bool) -> Flow {
        match command {
            Command::Quit => return Flow::Quit,
            Command::ReloadConfig => self.reload_config(),
            Command::ShowShortcuts => self.toggle_shortcuts(now),
            Command::ToggleWorkspaces => self.toggle_workspaces(now),
            Command::Switcher => self.toggle_switcher(now),
            Command::ToggleOverview => {
                self.map = match self.map {
                    Some((MapMode::Pinned, _)) => None,
                    _ => Some((MapMode::Pinned, now + PINNED_FOR)),
                };
            }
            Command::OpenConfig => self.open_config(),
            Command::OpenLog => self.open_log(),
            Command::TogglePause => {
                self.engine
                    .handle(&mut self.backend, Event::Command(command), now);
                let text = if self.engine.status().paused {
                    "Tiling paused: windows stay where you put them"
                } else {
                    "Tiling resumed"
                };
                self.show(
                    Showing::Notice,
                    text.to_owned(),
                    Anchor::Bottom,
                    now + NOTICE_FOR,
                );
            }
            command => {
                *moved |= shows_map(command);
                self.engine
                    .handle(&mut self.backend, Event::Command(command), now);
                let watching = matches!(self.panel, Some((Panel::Workspaces, _)));
                if is_workspace_command(command) && !watching {
                    let (n, of) = self.engine.status().workspace;
                    let text = format!("Workspace {n} of {of}");
                    self.show(Showing::Notice, text, Anchor::Bottom, now + NOTICE_FOR);
                }
            }
        }
        Flow::Continue
    }

    /// Overlay timeouts, the overview, warnings and the tray, once per pass.
    fn after_pass(&mut self, now: Instant, moved: bool) {
        if self.reload_at.is_some_and(|t| t <= now) {
            self.reload_at = None;
            self.reload_if_edited(now);
        }
        if self.engine.take_session_changed() && self.session.save_at.is_none() {
            self.session.save_at = Some(now + SAVE_AFTER);
        }
        if self.session.save_at.is_some_and(|t| t <= now) {
            self.save_session();
        }
        if self.overlay.is_some_and(|(_, until)| until <= now) {
            self.overlay = None;
            self.backend.hide_overlay();
        }
        // Anything that replaced or timed out the switcher's panel closed it.
        if !matches!(self.overlay, Some((Showing::Switcher, _))) {
            self.switcher = None;
        }
        let status = self.engine.status();
        if self.unannounced {
            self.unannounced = false;
            let problems = self.problems.all();
            if !problems.is_empty() {
                let text: Vec<String> = problems.iter().map(|p| format!("⚠ {p}")).collect();
                self.show(
                    Showing::Notice,
                    text.join("\n"),
                    Anchor::Bottom,
                    now + NOTICE_FOR,
                );
            }
        }
        let busy = self.panel.is_some()
            || matches!(self.overlay, Some((Showing::Notice | Showing::Switcher, _)));
        let pinned = matches!(self.map, Some((MapMode::Pinned, _)));
        let glance = moved && !busy && !pinned && self.engine.config().show_position;
        // Worth showing once there's more than one window to be among, in
        // columns or stacked in one.
        let several = || {
            self.engine
                .overview()
                .is_some_and(|o| o.columns.iter().map(|c| c.windows.len()).sum::<usize>() > 1)
        };
        if glance && several() {
            self.map = Some((MapMode::Glance, now + GLANCE_FOR));
        }
        self.draw_map(now);
        self.draw_panel(now);
        self.draw_hints(now);
        self.draw_focus_border();
        self.sync_held_keys();
        let tray = Tray::new(&status, &self.problems.all());
        if self.tray.as_ref() != Some(&tray) {
            self.backend.set_tray(&tray);
            self.tray = Some(tray);
        }
    }

    /// An app key: to the app's next tiled window, else let the OS bring the
    /// app forward (opening it if needed); the engine then follows its focus.
    /// An app's window gets focus, or comes beside the focused one with
    /// [`AppKey::Bring`]. With no window, the OS brings the app forward,
    /// opening it if needed, and the engine places its new window.
    fn app_key(&mut self, app: String, how: AppKey, now: Instant) {
        let running = self.engine.has_windows_of(&app);
        let event = match how {
            AppKey::Jump => running.then(|| Event::FocusApp(app.clone())),
            AppKey::Bring => Some(Event::BringApp(app.clone())),
        };
        if let Some(event) = event {
            self.engine.handle(&mut self.backend, event, now);
        }
        if !running && !self.backend.open_app(&app) {
            let text = format!("No {} window to jump to", ui::app_title(&app));
            self.show(Showing::Notice, text, Anchor::Bottom, now + NOTICE_FOR);
        }
    }

    /// Esc with no panel open: closes the pinned overview.
    fn dismiss(&mut self) {
        if matches!(self.map, Some((MapMode::Pinned, _))) {
            self.map = None;
        }
    }

    /// Holds Esc exactly while there is something for it to close, and the
    /// typing keys exactly while the switcher is open. Notices and the glance
    /// after moving don't count: they vanish on their own, and taking Esc for
    /// that moment would eat a keypress meant for the app.
    fn sync_held_keys(&mut self) {
        let plain = |key| KeyCombo {
            key,
            modifiers: Modifiers::empty(),
        };
        let mut wanted: Vec<KeyCombo> = match &self.panel {
            _ if self.switcher.is_some() => Switcher::keys().map(plain).collect(),
            Some((Panel::Sheet(_), _)) => Switcher::keys().map(plain).collect(),
            Some((Panel::Workspaces, _)) => [Key::Up, Key::Down, Key::Return, Key::Escape]
                .into_iter()
                .map(plain)
                .collect(),
            None if matches!(self.map, Some((MapMode::Pinned, _))) => vec![ESCAPE],
            None => Vec::new(),
        };
        let config = self.engine.config();
        wanted.retain(|c| {
            !config.bindings.contains_key(c)
                && !config.app_keys.contains_key(c)
                && !config.app_bring_keys.contains_key(c)
        });
        if wanted == self.held {
            return;
        }
        let mut combos = config.hotkeys();
        combos.extend(&wanted);
        // Other refusals were reported when the bindings were applied; a
        // refused key here only means another app holds it, and the panels
        // time out on their own.
        _ = self.backend.bind_keys(&combos);
        self.held = wanted;
    }

    fn toggle_switcher(&mut self, now: Instant) {
        if self.switcher.take().is_some() {
            self.overlay = None;
            self.backend.hide_overlay();
            return;
        }
        let backend = &mut self.backend;
        let entries = self
            .engine
            .windows()
            .into_iter()
            .map(|w| {
                let app = if w.app_label.is_empty() {
                    minimap::label(&w.app_name)
                } else {
                    w.app_label
                };
                let title = backend
                    .window_title(w.id)
                    .map(|t| minimap::tidy_title(&t, &app))
                    .unwrap_or_default();
                Entry {
                    window: w.id,
                    app,
                    title,
                    place: w.place,
                }
            })
            .collect();
        self.switcher = Some(Switcher::new(entries));
        self.draw_switcher(now);
    }

    fn draw_switcher(&mut self, now: Instant) {
        if let Some(text) = self.switcher.as_ref().map(Switcher::text) {
            self.show(Showing::Switcher, text, Anchor::Center, now + SWITCHER_IDLE);
        }
    }

    fn switcher_key(&mut self, key: Key, now: Instant) {
        let Some(switcher) = &mut self.switcher else {
            return;
        };
        match switcher.key(key) {
            Outcome::Changed => self.draw_switcher(now),
            Outcome::Go(window) => {
                self.toggle_switcher(now);
                self.engine
                    .handle(&mut self.backend, Event::FocusWindow(window), now);
            }
            Outcome::Close => self.toggle_switcher(now),
            Outcome::Ignored => {}
        }
    }

    /// Brings the drawn overview in line with the strip, or takes it down.
    fn draw_map(&mut self, now: Instant) {
        if self.map.is_some_and(|(_, until)| until <= now) {
            self.map = None;
        }
        let scale = self.backend.ui_scale();
        let map = self
            .map
            .and_then(|(mode, _)| Some(Minimap::new(&self.engine.overview()?, mode, scale)));
        // Read fresh each time: a browser's title follows its tab.
        let backend = &mut self.backend;
        let map = map.map(|map| map.with_titles(|id| backend.window_title(id)));
        if map == self.drawn_map {
            return;
        }
        match &map {
            Some(map) => self.backend.show_scene(Slot::Map, &map.scene()),
            None => self.backend.hide_scene(Slot::Map),
        }
        self.drawn_map = map;
    }

    fn draw_focus_border(&mut self) {
        let config = self.engine.config();
        let [r, g, b] = config.focus_border_color;
        let border = config
            .focus_border
            .then(|| self.engine.focus_frame())
            .flatten()
            .map(|(window, frame)| FocusBorder {
                window,
                frame,
                color: Rgb(r, g, b),
                width: FOCUS_BORDER_WIDTH,
            });
        if border != self.drawn_border {
            self.backend.set_focus_border(border);
            self.drawn_border = border;
        }
    }

    fn show(&mut self, showing: Showing, text: String, anchor: Anchor, until: Instant) {
        let screen = self.screen();
        self.backend.show_overlay(&Overlay {
            text,
            anchor,
            screen,
        });
        self.overlay = Some((showing, until));
    }

    fn screen(&mut self) -> Rect {
        let Status { display, .. } = self.engine.status();
        display
            .or_else(|| self.backend.displays().first().map(|d| d.frame))
            .unwrap_or(Rect::new(0.0, 0.0, 1280.0, 800.0))
    }

    fn toggle_shortcuts(&mut self, now: Instant) {
        if matches!(self.panel, Some((Panel::Sheet(_), _))) {
            self.panel = None;
        } else {
            let sheet = Sheet::new(Shortcuts::new(self.engine.config()), false);
            self.open_panel(Panel::Sheet(sheet), now + SHORTCUTS_FOR);
        }
    }

    fn toggle_workspaces(&mut self, now: Instant) {
        if matches!(self.panel, Some((Panel::Workspaces, _))) {
            self.panel = None;
        } else {
            self.open_panel(Panel::Workspaces, now + PINNED_FOR);
        }
    }

    /// One panel at a time, and none with the switcher: each holds the keys.
    fn open_panel(&mut self, panel: Panel, until: Instant) {
        if self.switcher.take().is_some() {
            self.overlay = None;
            self.backend.hide_overlay();
        }
        self.map = None;
        self.panel = Some((panel, until));
    }

    /// A key while the sheet or the workspaces overview is open.
    fn panel_key(&mut self, key: Key, now: Instant, moved: &mut bool) -> Flow {
        let Some((panel, until)) = &mut self.panel else {
            return Flow::Continue;
        };
        // Using it keeps it up.
        *until = (*until).max(now + SHORTCUTS_FOR);
        match panel {
            Panel::Sheet(sheet) => match sheet.key(key) {
                SheetOutcome::Changed | SheetOutcome::Ignored => {}
                SheetOutcome::Close => self.panel = None,
                SheetOutcome::Run(run) => {
                    self.panel = None;
                    match run {
                        Run::Command(command) => return self.run(command, now, moved),
                        Run::App(app) => self.app_key(app, AppKey::Jump, now),
                    }
                }
            },
            Panel::Workspaces => match key {
                Key::Up => return self.run(Command::FocusWorkspaceUp, now, moved),
                Key::Down => return self.run(Command::FocusWorkspaceDown, now, moved),
                _ => self.panel = None,
            },
        }
        Flow::Continue
    }

    /// Brings the sheet or the workspaces overview in line, or takes it down.
    fn draw_panel(&mut self, now: Instant) {
        if self.panel.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.panel = None;
        }
        let scale = self.backend.ui_scale();
        let screen = self.screen();
        let scene = match &self.panel {
            Some((Panel::Sheet(sheet), _)) => Some(sheet.scene(screen, scale)),
            Some((Panel::Workspaces, _)) => self.engine.workspaces().map(|all| {
                let backend = &mut self.backend;
                workspaces::scene(&all, |id| backend.window_title(id), scale)
            }),
            None => None,
        };
        if scene.is_none() {
            self.panel = None;
        }
        if scene == self.drawn_panel {
            return;
        }
        match &scene {
            Some(scene) => self.backend.show_scene(Slot::Panel, scene),
            None => self.backend.hide_scene(Slot::Panel),
        }
        self.drawn_panel = scene;
    }

    /// Shows the hint bar once the modifiers have been held long enough.
    fn draw_hints(&mut self, now: Instant) {
        self.hints = self.hints.tick(now);
        let wanted = self.engine.config().key_hints && self.hints == Hints::Shown;
        let scene = if wanted && self.panel.is_none() {
            let (screen, scale) = (self.screen(), self.backend.ui_scale());
            hints::scene(&Shortcuts::new(self.engine.config()), screen, scale)
        } else {
            None
        };
        if scene == self.drawn_hints {
            return;
        }
        match &scene {
            Some(scene) => self.backend.show_scene(Slot::Hints, scene),
            None => self.backend.hide_scene(Slot::Hints),
        }
        self.drawn_hints = scene;
    }

    fn open_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        if let Err(report) = config_file::open_in_editor(&path) {
            tracing::error!("{report:?}");
        }
    }

    fn open_log(&self) {
        let Some(path) = &self.log_path else {
            return;
        };
        if let Err(report) = config_file::open_with(path, config_file::Viewer::Default) {
            tracing::error!("{report:?}");
        }
    }

    /// Reloads when the file's text changed since it was last loaded, and
    /// says so on screen (a broken file shows its error instead).
    fn reload_if_edited(&mut self, now: Instant) {
        let text = self
            .config_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok());
        if text.is_none() || text == self.config_text {
            return;
        }
        self.reload_config();
        if self.problems.config.is_none() {
            let notice = "Config reloaded".to_owned();
            self.show(Showing::Notice, notice, Anchor::Bottom, now + NOTICE_FOR);
        }
    }

    fn reload_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        self.config_text = std::fs::read_to_string(&path).ok();
        match config_file::load(&path) {
            Ok(config) => {
                self.engine.set_config(config);
                self.problems.config = None;
                self.apply_input_config();
                tracing::info!(path = %path.display(), "config reloaded");
            }
            Err(report) => {
                tracing::error!("keeping the old config: {report:?}");
                self.problems.config = Some(config_file::summary(&report));
                self.unannounced = true;
            }
        }
    }

    fn apply_input_config(&mut self) {
        let config = self.engine.config();
        let combos = config.hotkeys();
        let scroll = config.scroll_modifiers;
        // Rebinding drops held keys; `sync_held_keys` takes them again if needed.
        self.held = Vec::new();
        let mut refused: Vec<String> = self
            .backend
            .bind_keys(&combos)
            .into_iter()
            .map(|combo| {
                tracing::warn!(%combo, "shortcut is taken by another app; not bound");
                format!("{} is taken by another app", ui::combo_text(combo))
            })
            .collect();
        refused.sort();
        self.problems.shortcuts = refused;
        let hints = config.key_hints;
        self.problems.hints = match self.backend.watch_modifiers(hints) {
            Ok(()) => None,
            Err(why) if hints => {
                tracing::warn!("key hints: {why}");
                Some(format!("key hints can't work: {why}"))
            }
            Err(_) => None,
        };
        if !hints {
            self.hints = Hints::Idle;
        }
        self.problems.scroll = match self.backend.set_scroll_modifiers(scroll) {
            Ok(()) => None,
            Err(e @ ScrollUnavailable::NotSupported(_)) => {
                tracing::info!("{e}");
                None
            }
            Err(e @ ScrollUnavailable::Refused(_)) => {
                tracing::warn!("{e}");
                Some(e.to_string())
            }
        };
        self.unannounced = !self.problems.all().is_empty();
    }
}

/// Moving around shows where you are; other commands don't.
fn is_workspace_command(command: Command) -> bool {
    matches!(
        command,
        Command::FocusWorkspaceUp
            | Command::FocusWorkspaceDown
            | Command::MoveToWorkspaceUp
            | Command::MoveToWorkspaceDown
    )
}

fn shows_map(command: Command) -> bool {
    matches!(
        command,
        Command::FocusLeft
            | Command::FocusRight
            | Command::FocusUp
            | Command::FocusDown
            | Command::FocusFirst
            | Command::FocusLast
            | Command::FocusColumn(_)
            | Command::FocusPrevious
            | Command::MoveLeft
            | Command::MoveRight
            | Command::MoveUp
            | Command::MoveDown
            | Command::ConsumeIntoLeft
            | Command::Expel
            | Command::MoveToNextDisplay
    )
}

/// Drops repeats of idempotent events in one burst (a window drag sends dozens of
/// move events) and merges consecutive scrolls, so a burst costs one engine pass.
fn coalesce(inputs: Vec<Input>) -> Vec<Input> {
    let mut out: Vec<Input> = Vec::with_capacity(inputs.len());
    for input in inputs {
        if let (
            Input::Event(Event::Scroll { delta, at }),
            Some(Input::Event(Event::Scroll {
                delta: total,
                at: last,
            })),
        ) = (&input, out.last_mut())
        {
            *total += delta;
            *last = *at;
            continue;
        }
        let repeat = matches!(&input, Input::Event(e) if is_idempotent(e)) && out.contains(&input);
        if !repeat {
            out.push(input);
        }
    }
    out
}

fn is_idempotent(event: &Event) -> bool {
    matches!(
        event,
        Event::WindowsChanged(_)
            | Event::FocusChanged
            | Event::WindowGeometryChanged(_)
            | Event::DisplaysChanged
    )
}

/// Brings every window that is mostly off screen (a parked window Spool could not
/// restore, say after a crash) back inside the nearest display. Needs no engine
/// state, so it works from a fresh process: `spool restore`.
pub fn rescue(p: &mut impl Platform) -> usize {
    let displays = p.displays();
    let moves: Vec<WindowMove> = p
        .windows(Scope::All)
        .into_iter()
        .filter_map(|w| {
            let f = w.frame;
            let visible: f64 = displays.iter().map(|d| overlap(&f, &d.area)).sum();
            if visible >= f.width * f.height * 0.5 {
                return None;
            }
            let c = f.center();
            let home = displays
                .iter()
                .min_by(|a, b| a.area.distance_to(c).total_cmp(&b.area.distance_to(c)))?;
            Some(WindowMove {
                window: w.id,
                frame: f.clamped_into(&home.area),
                resize: Resize::Apply,
            })
        })
        .collect();
    if !moves.is_empty() {
        p.set_frames(&moves);
    }
    moves.len()
}

fn overlap(a: &Rect, b: &Rect) -> f64 {
    let w = a.max_x().min(b.max_x()) - a.x.max(b.x);
    let h = a.max_y().min(b.max_y()) - a.y.max(b.y);
    w.max(0.0) * h.max(0.0)
}

/// A human-readable dump of what a backend sees, for `spool list`.
pub fn describe(p: &mut impl Platform) -> String {
    let mut out = String::new();
    for d in p.displays() {
        let (f, a) = (d.frame, d.area);
        let name = p.display_name(d.id);
        _ = writeln!(
            out,
            "display {:>10}  frame {}x{} at ({}, {})  usable {}x{} at ({}, {})  \"{name}\"",
            d.id.0, f.width, f.height, f.x, f.y, a.width, a.height, a.x, a.y
        );
    }
    let focused = p.focused_window().map(|f| f.window);
    let mut windows = p.windows(Scope::All);
    windows.sort_by(|a, b| a.frame.x.total_cmp(&b.frame.x));
    for w in windows {
        let mark = if Some(w.id) == focused { "*" } else { " " };
        let floats = match w.kind {
            WindowKind::Normal => "",
            WindowKind::Dialog => "  floats (dialog)",
        };
        _ = writeln!(
            out,
            "{mark} window {:>10}  {:<18} {:<36} {}x{} at ({}, {}){floats}",
            w.id.0, w.app_label, w.app_name, w.frame.width, w.frame.height, w.frame.x, w.frame.y
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use spool_core::{
        AppId, Display, DisplayId, FocusedWindow, Point, WindowId, WindowInfo, WindowKind,
    };

    #[test]
    fn bursts_collapse_to_one_event_each_and_scrolls_add_up() {
        let scroll = |d| {
            Input::Event(Event::Scroll {
                delta: d,
                at: Point::new(1.0, 1.0),
            })
        };
        let moved = Input::Event(Event::WindowGeometryChanged(WindowId(7)));
        let out = coalesce(vec![
            moved.clone(),
            scroll(2.0),
            scroll(3.0),
            moved.clone(),
            moved,
        ]);
        assert_eq!(
            out,
            vec![
                Input::Event(Event::WindowGeometryChanged(WindowId(7))),
                scroll(5.0)
            ]
        );
    }

    /// A screen with one window parked in the corner and one in plain view.
    struct Screen {
        frames: Vec<(u64, Rect)>,
        /// The hotkeys currently bound.
        keys: Vec<KeyCombo>,
        /// Apps asked to come forward.
        opened: Vec<String>,
        /// The panels up now.
        shown: std::collections::HashSet<Slot>,
    }

    impl Platform for Screen {
        fn displays(&mut self) -> Vec<Display> {
            let frame = Rect::new(0.0, 0.0, 1000.0, 800.0);
            vec![Display {
                id: DisplayId(1),
                frame,
                area: frame,
            }]
        }
        fn windows(&mut self, _scope: Scope) -> Vec<WindowInfo> {
            self.frames
                .iter()
                .map(|&(id, frame)| WindowInfo {
                    id: WindowId(id),
                    app: AppId(id),
                    app_name: String::new(),
                    app_label: String::new(),
                    frame,
                    kind: WindowKind::Normal,
                })
                .collect()
        }
        fn focused_window(&mut self) -> Option<FocusedWindow> {
            None
        }
        fn frame(&mut self, _window: WindowId) -> Option<Rect> {
            None
        }
        fn set_frames(&mut self, moves: &[WindowMove]) {
            for m in moves {
                self.frames
                    .iter_mut()
                    .filter(|(id, _)| *id == m.window.0)
                    .for_each(|(_, f)| *f = m.frame);
            }
        }
        fn focus(&mut self, _window: WindowId) {}
        fn close(&mut self, _window: WindowId) {}
        fn mouse_button_down(&mut self) -> bool {
            false
        }
    }

    impl Backend for Screen {
        fn bind_keys(&mut self, combos: &[KeyCombo]) -> Vec<KeyCombo> {
            self.keys = combos.to_vec();
            Vec::new()
        }
        fn set_scroll_modifiers(&mut self, _m: Option<Modifiers>) -> Result<(), ScrollUnavailable> {
            Ok(())
        }
        fn show_overlay(&mut self, _overlay: &Overlay) {}
        fn hide_overlay(&mut self) {}
        fn show_scene(&mut self, slot: Slot, _scene: &Scene) {
            self.shown.insert(slot);
        }
        fn hide_scene(&mut self, slot: Slot) {
            self.shown.remove(&slot);
        }
        fn set_tray(&mut self, _tray: &Tray) {}
        fn open_app(&mut self, app: &str) -> bool {
            self.opened.push(app.to_owned());
            true
        }
    }

    #[test]
    fn a_bug_puts_windows_back_and_stops() {
        let screen = Screen {
            frames: vec![(1, Rect::new(999.0, 799.0, 500.0, 400.0))],
            keys: Vec::new(),
            opened: Vec::new(),
            shown: std::collections::HashSet::new(),
        };
        let setup = Setup {
            config: Config::default(),
            config_path: None,
            config_problem: None,
            first_run: FirstRun::No,
            session_path: None,
            log_path: None,
        };
        let mut app = App::new(screen, setup);
        let flow = app.guarded(|_| panic!("a bug"));
        assert_eq!(flow, Flow::Quit);
        assert_eq!(
            app.backend_mut().frames[0].1,
            Rect::new(500.0, 400.0, 500.0, 400.0)
        );
        // It stays stopped: nothing more runs on a broken state.
        assert_eq!(app.guarded(|_| Flow::Continue), Flow::Quit);
    }

    #[test]
    fn esc_closes_the_shortcut_list_and_is_held_only_while_it_shows() {
        let screen = Screen {
            frames: Vec::new(),
            keys: Vec::new(),
            opened: Vec::new(),
            shown: std::collections::HashSet::new(),
        };
        let setup = Setup {
            config: Config::default(),
            config_path: None,
            config_problem: None,
            first_run: FirstRun::No,
            session_path: None,
            log_path: None,
        };
        let mut app = App::new(screen, setup);
        let now = Instant::now();
        app.start(now);
        let holds_escape = |app: &mut App<Screen>| app.backend_mut().keys.contains(&ESCAPE);
        assert!(!holds_escape(&mut app), "Esc stays with the apps");

        app.handle(vec![Input::Command(Command::ShowShortcuts)], now);
        assert!(holds_escape(&mut app));
        assert!(app.backend_mut().shown.contains(&Slot::Panel));
        app.handle(vec![Input::Hotkey(ESCAPE)], now);
        assert!(app.panel.is_none(), "Esc closed the list");
        assert!(!app.backend_mut().shown.contains(&Slot::Panel));
        assert!(!holds_escape(&mut app), "and gave Esc back");
        // The other shortcuts survive the rebinding.
        assert!(app.backend_mut().keys.len() > 20);
    }

    #[test]
    fn the_switcher_holds_the_typing_keys_only_while_open() {
        let screen = Screen {
            frames: Vec::new(),
            keys: Vec::new(),
            opened: Vec::new(),
            shown: std::collections::HashSet::new(),
        };
        let setup = Setup {
            config: Config::default(),
            config_path: None,
            config_problem: None,
            first_run: FirstRun::No,
            session_path: None,
            log_path: None,
        };
        let mut app = App::new(screen, setup);
        let now = Instant::now();
        app.start(now);
        let plain_s = KeyCombo {
            key: Key::S,
            modifiers: Modifiers::empty(),
        };
        let holds = |app: &mut App<Screen>, combo| app.backend_mut().keys.contains(&combo);
        assert!(!holds(&mut app, plain_s), "typing goes to the apps");

        app.handle(vec![Input::Command(Command::Switcher)], now);
        assert!(holds(&mut app, plain_s) && holds(&mut app, ESCAPE));
        app.handle(vec![Input::Hotkey(plain_s)], now);
        assert!(
            app.switcher
                .as_ref()
                .is_some_and(|s| s.text().contains("Go to  s"))
        );

        app.handle(vec![Input::Hotkey(ESCAPE)], now);
        assert!(app.switcher.is_none() && app.overlay.is_none());
        assert!(
            !holds(&mut app, plain_s) && !holds(&mut app, ESCAPE),
            "all given back"
        );

        // Forgotten open, it closes by itself and lets go too.
        app.handle(vec![Input::Command(Command::Switcher)], now);
        app.handle(Vec::new(), now + SWITCHER_IDLE);
        assert!(app.switcher.is_none() && !holds(&mut app, plain_s));
    }

    /// An app on the test screen with `config`, and two windows in view.
    fn app_with(config: &str) -> App<Screen> {
        let screen = Screen {
            frames: vec![
                (1, Rect::new(100.0, 100.0, 400.0, 300.0)),
                (2, Rect::new(520.0, 100.0, 400.0, 300.0)),
            ],
            keys: Vec::new(),
            opened: Vec::new(),
            shown: std::collections::HashSet::new(),
        };
        let setup = Setup {
            config: Config::parse(config).unwrap_or_else(|e| unreachable!("valid config: {e}")),
            config_path: None,
            config_problem: None,
            first_run: FirstRun::No,
            session_path: None,
            log_path: None,
        };
        App::new(screen, setup)
    }

    fn plain(key: Key) -> Input {
        Input::Hotkey(KeyCombo {
            key,
            modifiers: Modifiers::empty(),
        })
    }

    #[test]
    fn typing_in_the_shortcut_sheet_finds_a_command_and_enter_runs_it() {
        let mut app = app_with("");
        let now = Instant::now();
        app.start(now);
        app.handle(vec![Input::Command(Command::ShowShortcuts)], now);
        let typed: Vec<Input> = [Key::P, Key::A, Key::U, Key::S, Key::E]
            .into_iter()
            .map(plain)
            .collect();
        app.handle(typed, now);
        assert!(!app.engine.status().paused);
        app.handle(vec![plain(Key::Return)], now);
        assert!(app.engine.status().paused, "Enter ran pause");
        assert!(app.panel.is_none(), "and closed the sheet");
        let s = KeyCombo {
            key: Key::S,
            modifiers: Modifiers::empty(),
        };
        assert!(
            !app.backend_mut().keys.contains(&s),
            "typing went back to the apps"
        );
    }

    #[test]
    fn the_workspaces_overview_switches_with_the_arrows_and_lets_them_go() {
        let mut app = app_with("");
        let now = Instant::now();
        app.start(now);
        let down = KeyCombo {
            key: Key::Down,
            modifiers: Modifiers::empty(),
        };
        app.handle(vec![Input::Command(Command::ToggleWorkspaces)], now);
        assert!(app.backend_mut().shown.contains(&Slot::Panel));
        assert!(app.backend_mut().keys.contains(&down));
        app.handle(vec![plain(Key::Down)], now);
        assert_eq!(app.engine.status().workspace, (2, 2), "↓ went to a new one");
        assert!(app.panel.is_some(), "and the overview stays up");
        app.handle(vec![plain(Key::Up)], now);
        assert_eq!(app.engine.status().workspace, (1, 1));
        app.handle(vec![plain(Key::Escape)], now);
        assert!(app.panel.is_none() && !app.backend_mut().keys.contains(&down));
    }

    #[test]
    fn moving_up_or_down_flashes_the_position_pill_too() {
        let mut app = app_with("");
        let now = Instant::now();
        app.start(now);
        assert!(!app.backend_mut().shown.contains(&Slot::Map));
        app.handle(vec![Input::Command(Command::FocusDown)], now);
        assert!(app.backend_mut().shown.contains(&Slot::Map));
        app.handle(Vec::new(), now + GLANCE_FOR);
        assert!(!app.backend_mut().shown.contains(&Slot::Map), "and it goes");
    }

    #[test]
    fn the_hint_bar_shows_only_when_asked_for_and_the_modifiers_are_held_alone() {
        let held = Modifiers::CTRL | Modifiers::ALT;
        let now = Instant::now();
        let mut off = app_with("");
        off.start(now);
        off.handle(vec![Input::Modifiers(held)], now);
        off.handle(Vec::new(), now + hints::HOLD_FOR);
        assert!(
            !off.backend_mut().shown.contains(&Slot::Hints),
            "off by default"
        );

        let mut on = app_with("key-hints = true");
        on.start(now);
        on.handle(vec![Input::Modifiers(held)], now);
        assert!(
            !on.backend_mut().shown.contains(&Slot::Hints),
            "not at once"
        );
        on.handle(Vec::new(), now + hints::HOLD_FOR);
        assert!(on.backend_mut().shown.contains(&Slot::Hints));
        on.handle(
            vec![Input::Modifiers(Modifiers::empty())],
            now + hints::HOLD_FOR,
        );
        assert!(
            !on.backend_mut().shown.contains(&Slot::Hints),
            "gone when let go"
        );
    }

    #[test]
    fn a_saved_config_reloads_once_it_settles_and_only_when_it_changed() {
        let dir = std::env::temp_dir().join(format!("spool-reload-{}", std::process::id()));
        _ = std::fs::create_dir_all(&dir);
        let path = dir.join("config.toml");
        _ = std::fs::write(&path, "gap = 8\n");
        let screen = Screen {
            frames: Vec::new(),
            keys: Vec::new(),
            opened: Vec::new(),
            shown: std::collections::HashSet::new(),
        };
        let setup = Setup {
            config: Config::default(),
            config_path: Some(path.clone()),
            config_problem: None,
            first_run: FirstRun::No,
            session_path: None,
            log_path: None,
        };
        let mut app = App::new(screen, setup);
        let now = Instant::now();
        app.start(now);

        // Touched but not changed (an editor saving the same text): no reload.
        app.handle(vec![Input::ConfigTouched], now);
        app.handle(Vec::new(), now + RELOAD_AFTER);
        assert_eq!(app.overlay, None);

        _ = std::fs::write(&path, "gap = 20\n");
        app.handle(vec![Input::ConfigTouched], now);
        assert!(
            app.engine.config().gap < 20.0,
            "waits for the editor to finish"
        );
        assert_eq!(app.next_wakeup(), Some(now + RELOAD_AFTER));
        app.handle(Vec::new(), now + RELOAD_AFTER);
        assert!((app.engine.config().gap - 20.0).abs() < f64::EPSILON);
        assert!(
            matches!(app.overlay, Some((Showing::Notice, _))),
            "and says so"
        );
        _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_app_key_with_no_windows_asks_the_os_to_open_the_app() {
        let screen = Screen {
            frames: Vec::new(),
            keys: Vec::new(),
            opened: Vec::new(),
            shown: std::collections::HashSet::new(),
        };
        let config = Config::parse("[apps.\"com.mitchellh.ghostty\"]\nkey = \"ctrl+alt+g\"\n")
            .unwrap_or_else(|e| unreachable!("valid config: {e}"));
        let setup = Setup {
            config,
            config_path: None,
            config_problem: None,
            first_run: FirstRun::No,
            session_path: None,
            log_path: None,
        };
        let mut app = App::new(screen, setup);
        let now = Instant::now();
        app.start(now);
        let g: KeyCombo = "ctrl+alt+g".parse().unwrap_or_else(|_| unreachable!());
        assert!(app.backend_mut().keys.contains(&g), "the app key is bound");
        app.handle(vec![Input::Hotkey(g)], now);
        assert_eq!(app.backend_mut().opened, ["com.mitchellh.ghostty"]);

        // With shift: "bring it beside", which also has to open it first.
        let shift_g: KeyCombo = "ctrl+alt+shift+g"
            .parse()
            .unwrap_or_else(|_| unreachable!());
        assert!(
            app.backend_mut().keys.contains(&shift_g),
            "the bring key is bound"
        );
        app.handle(vec![Input::Hotkey(shift_g)], now);
        assert_eq!(app.backend_mut().opened.len(), 2);
    }

    #[test]
    fn rescue_brings_back_only_windows_that_are_out_of_sight() {
        let mut screen = Screen {
            frames: vec![
                (1, Rect::new(999.0, 799.0, 500.0, 400.0)),
                (2, Rect::new(100.0, 100.0, 500.0, 400.0)),
            ],
            keys: Vec::new(),
            opened: Vec::new(),
            shown: std::collections::HashSet::new(),
        };
        assert_eq!(rescue(&mut screen), 1);
        assert_eq!(screen.frames[0].1, Rect::new(500.0, 400.0, 500.0, 400.0));
        assert_eq!(screen.frames[1].1, Rect::new(100.0, 100.0, 500.0, 400.0));
    }
}
