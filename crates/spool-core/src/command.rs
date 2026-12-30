//! Everything a key binding or menu item can do.

use std::fmt;
use std::str::FromStr;

use crate::config::ConfigError;

/// A column position for [`Command::FocusColumn`]: 1 to 9, as on the number row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ColumnNumber(u8);

impl ColumnNumber {
    /// `None` outside 1–9.
    ///
    /// ```
    /// use spool_core::ColumnNumber;
    /// assert_eq!(ColumnNumber::new(3).map(|n| n.index()), Some(2));
    /// assert_eq!(ColumnNumber::new(0), None);
    /// ```
    pub fn new(n: u8) -> Option<ColumnNumber> {
        (1..=9).contains(&n).then_some(ColumnNumber(n))
    }

    /// The 0-based column index.
    pub fn index(self) -> usize {
        usize::from(self.0 - 1)
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

/// The groups the shortcut list is split into, in the order it shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    /// Moving focus between windows.
    Navigate,
    /// Moving windows around the strip.
    Arrange,
    Resize,
    /// Doing something to a single window.
    Window,
    /// Spool itself: panels, config, pausing, quitting.
    Spool,
}

impl Section {
    pub const ALL: [Section; 5] = [
        Section::Navigate,
        Section::Arrange,
        Section::Resize,
        Section::Window,
        Section::Spool,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::Navigate => "Move around",
            Section::Arrange => "Rearrange",
            Section::Resize => "Resize",
            Section::Window => "Windows",
            Section::Spool => "Spool",
        }
    }
}

/// Config files use the kebab-case names from [`Command::name`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    FocusFirst,
    FocusLast,
    /// Focus the n-th column from the left.
    FocusColumn(ColumnNumber),
    /// Go back to the window focused before this one.
    FocusPrevious,
    /// Bring the window focused before this one beside it, half and half.
    BringPrevious,
    /// Arrange open windows as the config's `[[layout]]` says.
    ApplyLayout,
    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    /// Stack the focused window into the column on its left.
    ConsumeIntoLeft,
    /// Pull the focused window out of its stack into its own column.
    Expel,
    /// Widen the focused column by `resize-step`.
    GrowWidth,
    ShrinkWidth,
    /// Make the focused window taller within its stack by `resize-step`.
    GrowHeight,
    ShrinkHeight,
    CycleWidth,
    CycleWidthBack,
    ToggleFullWidth,
    Center,
    ToggleFloat,
    /// Bring the windows floated with `toggle-float` to the front, one per
    /// press, most recent first.
    FocusFloating,
    /// Close the focused window, as its close button would.
    CloseWindow,
    MoveToNextDisplay,
    /// Focus the next display's strip, cycling round.
    FocusNextDisplay,
    /// Switch this display to the workspace (strip) above / below; below the
    /// last one is a new, empty one.
    FocusWorkspaceUp,
    FocusWorkspaceDown,
    /// Take the focused window to the workspace above / below, and follow it.
    MoveToWorkspaceUp,
    MoveToWorkspaceDown,
    /// Move every column of this display, in order, to the next display.
    MoveStripToNextDisplay,
    /// Rescan every window and lay everything out again.
    Retile,
    /// Stop tiling (every window comes back on screen) or start again.
    TogglePause,
    /// Handled by the app: show or hide the shortcut overlay.
    ShowShortcuts,
    /// Handled by the app: show or hide the map of the whole strip.
    ToggleOverview,
    /// Handled by the app: show or hide every workspace of the display.
    ToggleWorkspaces,
    /// Handled by the app: find a window by typing its app or title.
    Switcher,
    /// Handled by the app: open the config file in a text editor.
    OpenConfig,
    /// Open Spool's log file.
    OpenLog,
    /// Handled by the app: re-read the config file.
    ReloadConfig,
    /// Handled by the app: restore all windows and exit.
    Quit,
}

/// Commands with a fixed name, in the order help texts list them.
const NAMED: [(Command, &str, &str); 43] = [
    (
        Command::FocusLeft,
        "focus-left",
        "focus the column on the left",
    ),
    (
        Command::FocusRight,
        "focus-right",
        "focus the column on the right",
    ),
    (Command::FocusUp, "focus-up", "focus the window above"),
    (Command::FocusDown, "focus-down", "focus the window below"),
    (Command::FocusFirst, "focus-first", "focus the first column"),
    (Command::FocusLast, "focus-last", "focus the last column"),
    (
        Command::FocusPrevious,
        "focus-previous",
        "back to the previous window",
    ),
    (
        Command::BringPrevious,
        "bring-previous",
        "bring the previous window beside this one",
    ),
    (
        Command::ApplyLayout,
        "apply-layout",
        "arrange windows as in the config's layout",
    ),
    (Command::MoveLeft, "move-left", "move the column left"),
    (Command::MoveRight, "move-right", "move the column right"),
    (Command::MoveUp, "move-up", "move the window up its stack"),
    (
        Command::MoveDown,
        "move-down",
        "move the window down its stack",
    ),
    (
        Command::ConsumeIntoLeft,
        "consume-into-left",
        "stack into the column on the left",
    ),
    (Command::Expel, "expel", "unstack into its own column"),
    (Command::GrowWidth, "grow-width", "make the column wider"),
    (
        Command::ShrinkWidth,
        "shrink-width",
        "make the column narrower",
    ),
    (
        Command::GrowHeight,
        "grow-height",
        "make the window taller (in a stack)",
    ),
    (
        Command::ShrinkHeight,
        "shrink-height",
        "make the window shorter (in a stack)",
    ),
    (Command::CycleWidth, "cycle-width", "next width preset"),
    (
        Command::CycleWidthBack,
        "cycle-width-back",
        "previous width preset",
    ),
    (
        Command::ToggleFullWidth,
        "toggle-full-width",
        "full width on / off",
    ),
    (Command::Center, "center", "centre the column"),
    (
        Command::ToggleFloat,
        "toggle-float",
        "float / tile the window",
    ),
    (
        Command::FocusWorkspaceUp,
        "focus-workspace-up",
        "go to the workspace above",
    ),
    (
        Command::FocusWorkspaceDown,
        "focus-workspace-down",
        "go to the workspace below (a new one after the last)",
    ),
    (
        Command::MoveToWorkspaceUp,
        "move-to-workspace-up",
        "take the window to the workspace above",
    ),
    (
        Command::MoveToWorkspaceDown,
        "move-to-workspace-down",
        "take the window to the workspace below",
    ),
    (
        Command::FocusFloating,
        "focus-floating",
        "bring floated windows to the front",
    ),
    (Command::CloseWindow, "close-window", "close the window"),
    (
        Command::MoveToNextDisplay,
        "move-to-next-display",
        "send to the next display",
    ),
    (
        Command::FocusNextDisplay,
        "focus-next-display",
        "go to the next display",
    ),
    (
        Command::MoveStripToNextDisplay,
        "move-strip-to-next-display",
        "send every window here to the next display",
    ),
    (Command::Retile, "retile", "re-arrange every window"),
    (
        Command::TogglePause,
        "toggle-pause",
        "pause / resume tiling",
    ),
    (
        Command::ToggleOverview,
        "toggle-overview",
        "show / hide the map of the strip",
    ),
    (
        Command::ToggleWorkspaces,
        "toggle-workspaces",
        "show / hide every workspace",
    ),
    (
        Command::Switcher,
        "switcher",
        "find a window by typing its app or title",
    ),
    (
        Command::ShowShortcuts,
        "show-shortcuts",
        "show these shortcuts",
    ),
    (Command::OpenConfig, "open-config", "open the config file"),
    (Command::OpenLog, "open-log", "open the log file"),
    (
        Command::ReloadConfig,
        "reload-config",
        "reload the config file",
    ),
    (Command::Quit, "quit", "restore all windows and quit"),
];

const FOCUS_COLUMN: &str = "focus-column-";

impl Command {
    /// Every command, in help order; `focus-column-N` appears once, as 1.
    pub fn all() -> impl Iterator<Item = Command> {
        let column = ColumnNumber(1);
        NAMED.iter().flat_map(move |&(command, _, _)| {
            let extra = (command == Command::FocusLast).then_some(Command::FocusColumn(column));
            std::iter::once(command).chain(extra)
        })
    }

    /// The config-file name, e.g. `focus-left` or `focus-column-3`.
    pub fn name(self) -> String {
        match self {
            Command::FocusColumn(n) => format!("{FOCUS_COLUMN}{}", n.get()),
            other => NAMED
                .iter()
                .find(|(c, _, _)| *c == other)
                .map_or_else(String::new, |(_, name, _)| (*name).to_owned()),
        }
    }

    /// A short description for menus and the shortcut overlay.
    pub fn description(self) -> String {
        match self {
            Command::FocusColumn(n) => format!("focus column {}", n.get()),
            other => NAMED
                .iter()
                .find(|(c, _, _)| *c == other)
                .map_or_else(String::new, |(_, _, text)| (*text).to_owned()),
        }
    }

    /// Commands the app layer handles itself; the engine ignores them.
    pub fn is_app_level(self) -> bool {
        matches!(
            self,
            Command::ShowShortcuts
                | Command::ToggleOverview
                | Command::ToggleWorkspaces
                | Command::Switcher
                | Command::OpenConfig
                | Command::OpenLog
                | Command::ReloadConfig
                | Command::Quit
        )
    }
}

impl Command {
    /// Which group of the shortcut list the command belongs in.
    pub fn section(self) -> Section {
        match self {
            Command::FocusLeft
            | Command::FocusRight
            | Command::FocusUp
            | Command::FocusDown
            | Command::FocusFirst
            | Command::FocusLast
            | Command::FocusColumn(_)
            | Command::FocusPrevious
            | Command::Switcher
            | Command::FocusNextDisplay
            | Command::FocusWorkspaceUp
            | Command::FocusWorkspaceDown
            | Command::Center => Section::Navigate,
            Command::MoveLeft
            | Command::MoveRight
            | Command::MoveUp
            | Command::MoveDown
            | Command::ConsumeIntoLeft
            | Command::Expel
            | Command::BringPrevious
            | Command::ApplyLayout
            | Command::MoveToNextDisplay
            | Command::MoveStripToNextDisplay
            | Command::MoveToWorkspaceUp
            | Command::MoveToWorkspaceDown => Section::Arrange,
            Command::GrowWidth
            | Command::ShrinkWidth
            | Command::GrowHeight
            | Command::ShrinkHeight
            | Command::CycleWidth
            | Command::CycleWidthBack
            | Command::ToggleFullWidth => Section::Resize,
            Command::ToggleFloat | Command::FocusFloating | Command::CloseWindow => Section::Window,
            Command::Retile
            | Command::TogglePause
            | Command::ShowShortcuts
            | Command::ToggleOverview
            | Command::ToggleWorkspaces
            | Command::OpenConfig
            | Command::OpenLog
            | Command::ReloadConfig
            | Command::Quit => Section::Spool,
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

impl FromStr for Command {
    type Err = ConfigError;

    /// ```
    /// use spool_core::{ColumnNumber, Command};
    /// assert_eq!("focus-left".parse::<Command>(), Ok(Command::FocusLeft));
    /// assert_eq!(
    ///     "focus-column-2".parse::<Command>().map(|c| c.to_string()),
    ///     Ok("focus-column-2".to_owned())
    /// );
    /// ```
    fn from_str(name: &str) -> Result<Self, ConfigError> {
        let unknown = || ConfigError::UnknownCommand(name.to_owned());
        if let Some(n) = name.strip_prefix(FOCUS_COLUMN) {
            return n
                .parse::<u8>()
                .ok()
                .and_then(ColumnNumber::new)
                .map(Command::FocusColumn)
                .ok_or_else(unknown);
        }
        NAMED
            .iter()
            .find(|(_, n, _)| *n == name)
            .map(|(c, _, _)| *c)
            .ok_or_else(unknown)
    }
}
