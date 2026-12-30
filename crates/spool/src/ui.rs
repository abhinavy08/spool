//! What Spool shows besides windows: a text overlay (shortcuts, warnings) and the menu bar / tray menu. Plain data here; each backend draws
//! it natively.

use spool_core::{Command, Config, Key, KeyCombo, Modifiers, Rect, Section, Status, WindowId};

use crate::minimap::Rgb;

/// Where on the screen an overlay sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Center,
    Bottom,
}

/// A rounded panel of monospaced text, drawn above every window and never
/// taking focus or clicks.
#[derive(Clone, Debug, PartialEq)]
pub struct Overlay {
    pub text: String,
    pub anchor: Anchor,
    /// The display it appears on, in global top-left coordinates.
    pub screen: Rect,
}

/// A coloured frame around the active window, drawn in the gap just outside
/// it so it covers nothing, and never taking clicks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FocusBorder {
    pub window: WindowId,
    /// The window's frame, in global top-left coordinates.
    pub frame: Rect,
    pub color: Rgb,
    /// Line width, in points.
    pub width: f64,
}

/// How thick [`FocusBorder`] lines are: inside the default 8pt gap.
pub const FOCUS_BORDER_WIDTH: f64 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub enum MenuEntry {
    /// Greyed-out text: status and warnings.
    Label(String),
    Item {
        label: String,
        command: Command,
    },
    Separator,
}

/// The menu bar (macOS) / notification area (Windows) / tray (Linux) icon's state.
#[derive(Clone, Debug, PartialEq)]
pub struct Tray {
    pub tooltip: String,
    pub entries: Vec<MenuEntry>,
}

impl Tray {
    pub fn new(status: &Status, problems: &[String]) -> Tray {
        let state = match status.column {
            _ if status.paused => "paused".to_owned(),
            Some((i, n)) => format!("column {i} of {n}"),
            None => "no windows".to_owned(),
        };
        let mut tooltip = format!("Spool: {state}");
        if !problems.is_empty() {
            tooltip.push_str(&format!(" · {} problem(s)", problems.len()));
        }
        let pause = if status.paused {
            "Resume tiling"
        } else {
            "Pause tiling"
        };
        let item = |label: &str, command| MenuEntry::Item {
            label: label.to_owned(),
            command,
        };
        let entries = std::iter::once(MenuEntry::Label(format!("Spool: {state}")))
            .chain(problems.iter().map(|p| MenuEntry::Label(format!("⚠ {p}"))))
            .chain([
                MenuEntry::Separator,
                item(pause, Command::TogglePause),
                item("Re-arrange all windows", Command::Retile),
                item("Show overview", Command::ToggleOverview),
                item("Show shortcuts", Command::ShowShortcuts),
                MenuEntry::Separator,
                item("Open config file", Command::OpenConfig),
                item("Reload config", Command::ReloadConfig),
                item("Open log", Command::OpenLog),
                MenuEntry::Separator,
                item("Restore windows and quit", Command::Quit),
            ])
            .collect();
        Tray { tooltip, entries }
    }
}

/// What a shortcut does, for running it from the command search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Run {
    Command(Command),
    /// Jump to an app's window, as its app key does.
    App(String),
}

/// One way to press a shortcut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    /// As the terminal list writes it, without the shared modifiers: `shift+h`.
    pub text: String,
    /// The same as keycaps, still without the shared modifiers: `⇧`, `H`.
    pub caps: Vec<String>,
    /// The whole combo as keycaps, shared modifiers too: `⌃`, `⌥`, `⇧`, `H`.
    pub full: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    /// Best first.
    pub keys: Vec<Keys>,
    pub description: String,
    /// `None` for a group of keys there's no single thing to run for, like
    /// focusing a column by number.
    pub run: Option<Run>,
}

/// A heading of the shortcut list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Section(Section),
    /// The app keys from the config.
    Apps,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Section(section) => section.title(),
            Group::Apps => "Apps",
        }
    }
}

/// Every bound shortcut, grouped, with the modifiers they all share pulled out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcuts {
    pub common: Modifiers,
    /// In order; only groups with shortcuts.
    pub groups: Vec<(Group, Vec<Shortcut>)>,
}

impl Shortcuts {
    pub fn new(config: &Config) -> Shortcuts {
        let (bindings, app_keys) = (&config.bindings, &config.app_keys);
        let common = Shortcuts::common(config);
        let keys_for = |wanted: &dyn Fn(Command) -> bool| {
            let mut keys: Vec<Keys> = bindings
                .iter()
                .filter(|(_, c)| wanted(**c))
                .map(|(combo, _)| Keys::of(*combo, common))
                .collect();
            keys.sort_by_key(|k| (!k.text.is_ascii(), k.text.chars().count(), k.text.clone()));
            keys
        };
        let mut groups: Vec<(Group, Vec<Shortcut>)> = Section::ALL
            .iter()
            .map(|&section| {
                let shortcuts = Command::all()
                    .filter(|c| c.section() == section)
                    .filter_map(|command| {
                        let shortcut = match command {
                            Command::FocusColumn(_) => {
                                let keys = keys_for(&|c| matches!(c, Command::FocusColumn(_)));
                                let keys = match (keys.first(), keys.last()) {
                                    (Some(first), Some(last)) if keys.len() > 2 => {
                                        vec![Keys::range(first, last)]
                                    }
                                    _ => keys,
                                };
                                Shortcut {
                                    keys,
                                    description: "focus a column by number".to_owned(),
                                    run: None,
                                }
                            }
                            command => Shortcut {
                                keys: keys_for(&|c| c == command),
                                description: command.description(),
                                run: Some(Run::Command(command)),
                            },
                        };
                        (!shortcut.keys.is_empty()).then_some(shortcut)
                    })
                    .collect();
                (Group::Section(section), shortcuts)
            })
            .collect();
        let mut apps: Vec<Shortcut> = app_keys
            .iter()
            .map(|(combo, app)| {
                let shifted = KeyCombo {
                    key: combo.key,
                    modifiers: combo.modifiers | Modifiers::SHIFT,
                };
                let name = app_title(app);
                let mut keys = vec![Keys::of(*combo, common)];
                let description = match config.app_bring_keys.get(&shifted) {
                    Some(_) => {
                        keys.push(Keys::of(shifted, common));
                        format!("jump to {name} / bring it beside this one")
                    }
                    None => format!("jump to {name}"),
                };
                Shortcut {
                    keys,
                    description,
                    run: Some(Run::App(app.clone())),
                }
            })
            .collect();
        apps.sort_by(|a, b| a.description.cmp(&b.description));
        // Apps go just before Spool's own section, which is last.
        let spool = groups.pop();
        groups.push((Group::Apps, apps));
        groups.extend(spool);
        groups.retain(|(_, shortcuts)| !shortcuts.is_empty());
        Shortcuts { common, groups }
    }

    /// The modifiers every binding shares: `ctrl+alt` by default.
    pub fn common(config: &Config) -> Modifiers {
        config
            .bindings
            .keys()
            .chain(config.app_keys.keys())
            .map(|c| c.modifiers)
            .reduce(|a, b| a & b)
            .unwrap_or_else(Modifiers::empty)
    }

    /// The first key bound to `command`, as the whole combo's keycaps.
    pub fn caps_for(&self, command: Command) -> Option<&[String]> {
        self.groups
            .iter()
            .flat_map(|(_, shortcuts)| shortcuts)
            .find(|s| s.run == Some(Run::Command(command)))
            .and_then(|s| s.keys.first())
            .map(|k| k.caps.as_slice())
    }
}

impl Keys {
    fn of(combo: KeyCombo, common: Modifiers) -> Keys {
        let extra = combo.modifiers.difference(common);
        let caps = modifier_caps(extra)
            .chain(std::iter::once(key_cap(combo.key)))
            .collect();
        let full = modifier_caps(combo.modifiers)
            .chain(std::iter::once(key_cap(combo.key)))
            .collect();
        Keys {
            text: combo_label(combo, common),
            caps,
            full,
        }
    }

    /// `first`…`last` as one key: the number row.
    fn range(first: &Keys, last: &Keys) -> Keys {
        let cap = |keys: &Keys| keys.caps.last().cloned().unwrap_or_default();
        let joined = format!("{}…{}", cap(first), cap(last));
        let mut full = first.full.clone();
        full.pop();
        full.push(joined.clone());
        Keys {
            text: format!("{}…{}", first.text, last.text),
            caps: vec![joined],
            full,
        }
    }
}

/// The shortcut list as plain text, one line each:
///
/// ```text
/// Hold ctrl+alt and press:
///
/// Move around
///   h  ←          focus the column on the left
/// ```
pub fn shortcuts_text(config: &Config) -> String {
    let shortcuts = Shortcuts::new(config);
    let line = |s: &Shortcut| {
        let keys: Vec<&str> = s.keys.iter().map(|k| k.text.as_str()).collect();
        (keys.join("  "), s.description.clone())
    };
    let width = shortcuts
        .groups
        .iter()
        .flat_map(|(_, list)| list)
        .map(|s| line(s).0.chars().count())
        .max()
        .unwrap_or(0);
    let heading = if shortcuts.common.is_empty() {
        "Shortcuts:".to_owned()
    } else {
        format!("Hold {} and press:", modifier_label(shortcuts.common))
    };
    let body: Vec<String> = shortcuts
        .groups
        .iter()
        .map(|(group, list)| {
            let lines: Vec<String> = list
                .iter()
                .map(|s| {
                    let (keys, what) = line(s);
                    let pad = " ".repeat(width.saturating_sub(keys.chars().count()));
                    format!("  {keys}{pad}   {what}")
                })
                .collect();
            format!("{}\n{}", group.title(), lines.join("\n"))
        })
        .collect();
    format!("{heading}\n\n{}", body.join("\n\n"))
}

/// Modifier keys as their keycaps: `⌃ ⌥ ⇧ ⌘` on a Mac, words elsewhere.
pub fn modifier_caps(m: Modifiers) -> impl Iterator<Item = String> {
    m.names().map(|name| {
        let cap = match name {
            "ctrl" if cfg!(target_os = "macos") => "⌃",
            "alt" if cfg!(target_os = "macos") => "⌥",
            "shift" if cfg!(target_os = "macos") => "⇧",
            "super" if cfg!(target_os = "macos") => "⌘",
            "ctrl" => "Ctrl",
            "alt" => "Alt",
            "shift" => "Shift",
            "super" if cfg!(windows) => "Win",
            "super" => "Super",
            other => other,
        };
        cap.to_owned()
    })
}

/// A key as its keycap reads: `H`, `←`, `Space`, `PgUp`.
pub fn key_cap(key: Key) -> String {
    let fixed = match key {
        Key::Left => "←",
        Key::Right => "→",
        Key::Up => "↑",
        Key::Down => "↓",
        Key::PageUp => "PgUp",
        Key::PageDown => "PgDn",
        Key::Escape => "Esc",
        Key::Return => "Enter",
        Key::Backspace => "⌫",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.to_owned();
    }
    let mut chars = key.name().chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A readable name from an app id: `com.mitchellh.ghostty` → `Ghostty`,
/// `chrome.exe` → `Chrome`.
pub fn app_title(id: &str) -> String {
    crate::platform::installed_app_name(id).unwrap_or_else(|| title_from_id(id))
}

fn title_from_id(id: &str) -> String {
    let len = id.len();
    let id = match id.get(len.saturating_sub(4)..) {
        Some(ext) if ext.eq_ignore_ascii_case(".exe") => &id[..len - 4],
        _ => id,
    };
    let last = id.rsplit('.').next().unwrap_or(id);
    let mut chars = last.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A key combo without the modifiers every binding shares: `shift+h`, `←`.
fn combo_label(combo: KeyCombo, common: Modifiers) -> String {
    let key = match combo.key {
        Key::Left => "←",
        Key::Right => "→",
        Key::Up => "↑",
        Key::Down => "↓",
        other => other.name(),
    };
    let extra = combo.modifiers.difference(common);
    if extra.is_empty() {
        key.to_owned()
    } else {
        format!("{}+{key}", modifier_label(extra))
    }
}

/// Modifier names as the keyboard labels them: `opt` and `cmd` on a Mac.
fn modifier_label(m: Modifiers) -> String {
    m.names()
        .map(|name| match name {
            "alt" if cfg!(target_os = "macos") => "opt",
            "super" if cfg!(target_os = "macos") => "cmd",
            "super" if cfg!(windows) => "win",
            other => other,
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// A full key combo as the user's keyboard names it: `ctrl+opt+h` on a Mac.
pub fn combo_text(combo: KeyCombo) -> String {
    let key = combo.key.name();
    if combo.modifiers.is_empty() {
        key.to_owned()
    } else {
        format!("{}+{key}", modifier_label(combo.modifiers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_pull_out_shared_modifiers_and_fold_number_keys() {
        let text = shortcuts_text(&Config::default());
        let heading = if cfg!(target_os = "macos") {
            "Hold ctrl+opt"
        } else {
            "Hold ctrl+alt"
        };
        assert!(text.starts_with(heading), "{text}");
        let left = text
            .lines()
            .find(|l| l.ends_with("focus the column on the left"));
        assert_eq!(
            left.map(|l| l.split_whitespace().take(2).collect::<Vec<_>>()),
            Some(vec!["h", "←"])
        );
        assert!(text.contains("1…9"), "{text}");
        assert!(text.contains("shift+h"), "{text}");
    }

    #[test]
    fn app_keys_are_listed_by_app_name() {
        let config = Config::parse(
            "[apps.\"com.mitchellh.ghostty\"]\nkey = \"ctrl+alt+g\"\n\
             [apps.gimp]\nkey = \"ctrl+alt+r\"\n\
             [bindings]\n\"ctrl+alt+r\" = \"none\"\n",
        )
        .unwrap_or_else(|e| unreachable!("valid config: {e}"));
        let text = shortcuts_text(&config);
        let words = |app: &str| {
            text.lines()
                .find(|l| l.contains(app))
                .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        assert_eq!(
            words("Ghostty").as_deref(),
            Some("g shift+g jump to Ghostty / bring it beside this one")
        );
        // shift+r is cycle-width-back, so Gimp gets no bring key.
        assert_eq!(words("Gimp").as_deref(), Some("r jump to Gimp"));
        assert_eq!(app_title("chrome.exe"), "Chrome");
        assert_eq!(app_title("gimp"), "Gimp");
    }
}
