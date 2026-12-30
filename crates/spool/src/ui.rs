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

/// The bound commands grouped by [`Section`], one line each, with the
/// modifiers every binding shares pulled out into the heading:
///
/// ```text
/// Hold ctrl+alt and press:
///
/// Move around
///   h  ←          focus the column on the left
/// ```
pub fn shortcuts_text(config: &Config) -> String {
    let (bindings, app_keys) = (&config.bindings, &config.app_keys);
    let common = bindings
        .keys()
        .chain(app_keys.keys())
        .map(|c| c.modifiers)
        .reduce(|a, b| a & b)
        .unwrap_or_else(Modifiers::empty);
    let keys_for = |wanted: &dyn Fn(Command) -> bool| {
        let mut keys: Vec<String> = bindings
            .iter()
            .filter(|(_, c)| wanted(**c))
            .map(|(combo, _)| combo_label(*combo, common))
            .collect();
        keys.sort_by_key(|k| (!k.is_ascii(), k.chars().count(), k.clone()));
        keys
    };
    // (section title, its lines as (keys, description))
    let mut sections: Vec<(&str, Vec<(String, String)>)> = Section::ALL
        .iter()
        .map(|&section| {
            let lines = Command::all()
                .filter(|c| c.section() == section)
                .filter_map(|command| {
                    let (keys, description) = match command {
                        Command::FocusColumn(_) => {
                            let keys = keys_for(&|c| matches!(c, Command::FocusColumn(_)));
                            let joined = match (keys.first(), keys.last()) {
                                (Some(first), Some(last)) if keys.len() > 2 => {
                                    vec![format!("{first}…{last}")]
                                }
                                _ => keys,
                            };
                            (joined, "focus a column by number".to_owned())
                        }
                        command => (keys_for(&|c| c == command), command.description()),
                    };
                    (!keys.is_empty()).then(|| (keys.join("  "), description))
                })
                .collect();
            (section.title(), lines)
        })
        .collect();
    let mut apps: Vec<(String, String)> = app_keys
        .iter()
        .map(|(combo, app)| {
            let jump = combo_label(*combo, common);
            let shifted = KeyCombo {
                key: combo.key,
                modifiers: combo.modifiers | Modifiers::SHIFT,
            };
            let name = app_title(app);
            match config.app_bring_keys.get(&shifted) {
                Some(_) => (
                    format!("{jump}  {}", combo_label(shifted, common)),
                    format!("jump to {name} / bring it beside this one"),
                ),
                None => (jump, format!("jump to {name}")),
            }
        })
        .collect();
    apps.sort_by(|a, b| a.1.cmp(&b.1));
    // Apps go just before Spool's own section, which is last.
    let spool = sections.pop();
    sections.push(("Apps", apps));
    sections.extend(spool);

    let width = sections
        .iter()
        .flat_map(|(_, lines)| lines)
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    let heading = if common.is_empty() {
        "Shortcuts:".to_owned()
    } else {
        format!("Hold {} and press:", modifier_label(common))
    };
    let body: Vec<String> = sections
        .into_iter()
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(title, lines)| {
            let lines: Vec<String> = lines
                .into_iter()
                .map(|(keys, what)| {
                    let pad = " ".repeat(width.saturating_sub(keys.chars().count()));
                    format!("  {keys}{pad}   {what}")
                })
                .collect();
            format!("{title}\n{}", lines.join("\n"))
        })
        .collect();
    format!("{heading}\n\n{}", body.join("\n\n"))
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

/// Shown once, the first time Spool runs.
pub fn welcome_text(config: &Config) -> String {
    let bindings = &config.bindings;
    let key_for = |command: Command| {
        bindings
            .iter()
            .filter(|(_, c)| **c == command)
            .map(|(k, _)| combo_text(*k))
            .min_by_key(String::len)
            .unwrap_or_else(|| "(unbound)".to_owned())
    };
    format!(
        "Welcome to Spool\n\n\
         Your windows now sit side by side in a strip that scrolls.\n\
         New windows open next to the focused one; nothing gets squeezed.\n\n\
         {}\n\n\
         This list again: {}    Pause: {}    Quit: {}\n\
         More in the menu bar / tray icon.    Esc closes this.",
        shortcuts_text(config),
        key_for(Command::ShowShortcuts),
        key_for(Command::TogglePause),
        key_for(Command::Quit),
    )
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
