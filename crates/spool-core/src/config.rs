//! The user's config file (TOML).

use std::collections::HashMap;

use serde::Deserialize;

use crate::command::Command;
use crate::keys::{KeyCombo, Modifiers};
use crate::layout::{FocusMode, LayoutSettings};
use crate::strip::Slot;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ConfigError {
    #[error("config is not valid: {0}")]
    Malformed(#[from] toml::de::Error),
    #[error("`{field}` {reason}")]
    InvalidValue {
        field: &'static str,
        reason: &'static str,
    },
    #[error("can't read key combo `{0}` (expected e.g. `ctrl+alt+h`)")]
    InvalidKeyCombo(String),
    #[error("can't read modifiers `{0}` (expected e.g. `ctrl+alt`)")]
    InvalidModifiers(String),
    #[error("unknown key `{0}`")]
    UnknownKey(String),
    #[error("unknown command `{0}` (see the default config for the list, or use \"none\")")]
    UnknownCommand(String),
    #[error(
        "`{combo}` is both `{command}` and the key for {app}: pick another key for {app}, \
         or free it with \"{combo}\" = \"none\" under [bindings]"
    )]
    KeyTaken {
        combo: KeyCombo,
        command: Command,
        app: String,
    },
    #[error("`{combo}` is the key for both {first} and {second}")]
    KeyTwice {
        combo: KeyCombo,
        first: String,
        second: String,
    },
}

/// One column of the `[[layout]]` Spool arranges windows into.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutColumn {
    /// App ids, top to bottom: one window of each, stacked.
    pub apps: Vec<String>,
    /// A share of the screen; `None` keeps the width the column had.
    pub width: Option<f64>,
}

/// Widths for displays whose name contains `name` (case ignored), from a
/// `[displays."<name>"]` table; unset ones fall back to the top-level values.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayRule {
    pub name: String,
    pub default_width: Option<f64>,
    pub width_presets: Option<Vec<f64>>,
}

/// Per-app settings from an `[apps."<id>"]` table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppRule {
    /// Width of the app's new windows, as a share of the screen.
    pub width: Option<f64>,
    /// Height of the app's windows while they float, as a share of the screen.
    pub height: Option<f64>,
    /// Never tile the app's windows.
    pub float: bool,
    /// Jumps to the app's windows (and opens the app where the OS allows).
    pub key: Option<KeyCombo>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub gap: f64,
    pub padding: f64,
    pub focus_mode: FocusMode,
    /// Width of a newly opened window's column, as a share of the screen.
    pub default_width: f64,
    pub width_presets: Vec<f64>,
    /// What one grow / shrink press changes, as a share of the screen.
    pub resize_step: f64,
    /// Apps whose windows are never tiled: macOS bundle ids, Windows executable
    /// names, X11 WM_CLASS names.
    pub ignored_apps: Vec<String>,
    pub bindings: HashMap<KeyCombo, Command>,
    /// Hold these and scroll to slide the strip. `None` turns it off.
    pub scroll_modifiers: Option<Modifiers>,
    /// Scroll distance multiplier; negative flips the direction.
    pub scroll_speed: f64,
    /// Where a new window's column goes.
    pub new_window: Slot,
    /// How long windows slide into place; zero moves them instantly.
    pub animation_ms: u32,
    /// Tile the windows already open at start, or only new ones.
    pub tile_existing: bool,
    /// Put windows back where they were when Spool last ran.
    pub restore_session: bool,
    /// Briefly show the position in the strip after moving around.
    pub show_position: bool,
    /// Show a bar of common keys while the shortcut modifiers are held.
    pub key_hints: bool,
    /// Per-app rules, keyed by lowercase app id.
    pub apps: HashMap<String, AppRule>,
    /// Keys that jump to an app: combo → the app's id as written in the config.
    pub app_keys: HashMap<KeyCombo, String>,
    /// The same keys with shift: bring the app beside the focused window.
    /// Left out where shift + the key already does something else.
    pub app_bring_keys: HashMap<KeyCombo, String>,
    /// Draw a border around the active window.
    pub focus_border: bool,
    /// Its colour, as red, green, blue.
    pub focus_border_color: [u8; 3],
    /// Keep windows floated with `toggle-float` above the others (Windows
    /// and Linux; macOS doesn't let one app do that to another's windows).
    pub pin_floats: bool,
    /// Columns to arrange open windows into, left to right, at start and on
    /// `apply-layout`.
    pub layout: Vec<LayoutColumn>,
    /// Per-display widths, first match wins.
    pub displays: Vec<DisplayRule>,
}

/// The defaults, in the file format. `Config::default()` is parsed from it, so the
/// documented defaults and the real ones cannot drift apart.
pub const DEFAULT_CONFIG: &str = r##"# Spool config. Every setting is optional; delete what you don't change.
# Location: ~/.config/spool/config.toml (Windows: %APPDATA%\spool\config.toml)

# Pixels between columns, and between windows stacked in a column.
gap = 8
# Pixels between the windows and the screen edges.
padding = 8
# "edge": scroll just enough to show the focused column. "center": keep it centred.
focus-mode = "edge"
# Width of a new window's column, as a share of the screen.
default-width = 0.5
# How much grow-width / shrink-width / grow-height / shrink-height change a
# window per press, as a share of the screen.
resize-step = 0.05
# Widths that cycle-width steps through.
width-presets = [0.333333, 0.5, 0.666667]
# Apps to leave floating: macOS bundle ids ("com.apple.calculator"),
# Windows executables ("calc.exe"), X11 WM_CLASS ("gimp").
ignored-apps = []
# Hold these and scroll (trackpad or wheel) to slide the strip; "none" turns it off.
scroll-modifiers = "ctrl+alt"
# Scroll speed; negative flips the direction.
scroll-speed = 1.0
# Where a new window opens: "after-focused" or at the "end" of the strip.
new-window = "after-focused"
# Slide windows into place over this many milliseconds; 0 moves them at once.
# 200 reads as a slide; on macOS each frame really moves each window, so apps
# that answer slowly (some Electron apps) can make it step.
animation-ms = 0
# Tile the windows already open when Spool starts; false tiles only new ones.
tile-existing = true
# Put windows back in the columns and workspaces they had when Spool last ran
# (the startup layout still applies on top).
restore-session = true
# Show a map of the strip for a moment after moving around (ctrl+alt+o keeps it up).
show-position = true
# Hold ctrl+alt for half a second without pressing a key to see a bar of the
# most used keys; handy while learning them.
key-hints = false
# Draw a border around the active window, in the gap around it.
focus-border = true
focus-border-color = "#f5b43c"
# Keep floating windows (floated with ctrl+alt+t, or by an app's float rule)
# on top of the others until tiled again.
# Windows and Linux only: macOS doesn't allow it, so there use
# ctrl+alt+shift+t to bring them to the front.
pin-floats = false

# A layout: columns, left to right, that Spool arranges open windows into when
# it starts (and on apply-layout, ctrl+alt+shift+a). Each column takes one
# window of each app it names, stacked top to bottom; apps that aren't open
# are skipped, and every other window follows in its usual order.
# [[layout]]
# app = "com.mitchellh.ghostty"
# width = 0.5
#
# [[layout]]
# apps = ["com.tinyspeck.slackmacgap", "com.apple.finder"]   # stacked
# width = 0.333333

# Per-display widths, for displays whose name contains the key (case ignored;
# `spool list` shows the names). Unset values use the ones above.
# [displays."LG"]
# default-width = 0.333333
# width-presets = [0.25, 0.333333, 0.5]

# Per-app rules, keyed like ignored-apps (`spool list` shows the ids):
# [apps."com.apple.Terminal"]
# width = 0.333333   # new windows of this app open at this width
# float = true       # never tile it (the same as listing it in ignored-apps)
# height = 0.5       # with float: new windows open floating at width x height,
#                    # centred (also the size when you float one with ctrl+alt+t)
# key = "ctrl+alt+g" # jump to its windows (again: the next one); on macOS, opens it if needed.
#                    # With shift (ctrl+alt+shift+g): bring it beside the window you're in.

# Merged over the defaults; bind a combo to "none" to remove it.
# Modifiers: ctrl, alt (opt), shift, super (cmd / win).
[bindings]
"ctrl+alt+h" = "focus-left"
"ctrl+alt+left" = "focus-left"
"ctrl+alt+l" = "focus-right"
"ctrl+alt+right" = "focus-right"
"ctrl+alt+k" = "focus-up"
"ctrl+alt+up" = "focus-up"
"ctrl+alt+j" = "focus-down"
"ctrl+alt+down" = "focus-down"
"ctrl+alt+a" = "focus-first"
"ctrl+alt+e" = "focus-last"
"ctrl+alt+`" = "focus-previous"
"ctrl+alt+1" = "focus-column-1"
"ctrl+alt+2" = "focus-column-2"
"ctrl+alt+3" = "focus-column-3"
"ctrl+alt+4" = "focus-column-4"
"ctrl+alt+5" = "focus-column-5"
"ctrl+alt+6" = "focus-column-6"
"ctrl+alt+7" = "focus-column-7"
"ctrl+alt+8" = "focus-column-8"
"ctrl+alt+9" = "focus-column-9"
"ctrl+alt+shift+h" = "move-left"
"ctrl+alt+shift+left" = "move-left"
"ctrl+alt+shift+l" = "move-right"
"ctrl+alt+shift+right" = "move-right"
"ctrl+alt+shift+k" = "move-up"
"ctrl+alt+shift+up" = "move-up"
"ctrl+alt+shift+j" = "move-down"
"ctrl+alt+shift+down" = "move-down"
"ctrl+alt+[" = "consume-into-left"
"ctrl+alt+]" = "expel"
"ctrl+alt+=" = "grow-width"
"ctrl+alt+-" = "shrink-width"
"ctrl+alt+shift+=" = "grow-height"
"ctrl+alt+shift+-" = "shrink-height"
"ctrl+alt+r" = "cycle-width"
"ctrl+alt+shift+r" = "cycle-width-back"
"ctrl+alt+f" = "toggle-full-width"
"ctrl+alt+c" = "center"
"ctrl+alt+shift+`" = "bring-previous"
"ctrl+alt+shift+a" = "apply-layout"
"ctrl+alt+t" = "toggle-float"
"ctrl+alt+shift+t" = "focus-floating"
"ctrl+alt+w" = "close-window"
"ctrl+alt+m" = "focus-next-display"
"ctrl+alt+n" = "move-to-next-display"
"ctrl+alt+shift+n" = "move-strip-to-next-display"
"ctrl+alt+u" = "focus-workspace-up"
"ctrl+alt+pageup" = "focus-workspace-up"
"ctrl+alt+i" = "focus-workspace-down"
"ctrl+alt+pagedown" = "focus-workspace-down"
"ctrl+alt+shift+u" = "move-to-workspace-up"
"ctrl+alt+shift+pageup" = "move-to-workspace-up"
"ctrl+alt+shift+i" = "move-to-workspace-down"
"ctrl+alt+shift+pagedown" = "move-to-workspace-down"
"ctrl+alt+shift+p" = "toggle-pause"
"ctrl+alt+o" = "toggle-overview"
"ctrl+alt+shift+o" = "toggle-workspaces"
"ctrl+alt+space" = "switcher"
"ctrl+alt+/" = "show-shortcuts"
"ctrl+alt+shift+," = "reload-config"
"ctrl+alt+shift+q" = "quit"
"##;

impl Default for Config {
    fn default() -> Self {
        match Config::parse_layer(DEFAULT_CONFIG, None) {
            Ok(config) => config,
            Err(e) => unreachable!("DEFAULT_CONFIG is a literal that the config tests parse: {e}"),
        }
    }
}

impl Config {
    /// Parses a config file. Missing settings keep their defaults; `[bindings]`
    /// merge over the default bindings, and `"none"` removes one.
    pub fn parse(text: &str) -> Result<Config, ConfigError> {
        Config::parse_layer(text, Some(Config::default()))
    }

    /// The rule for an app id, matched case-insensitively.
    pub fn rule_for(&self, app: &str) -> Option<&AppRule> {
        self.apps.get(&app.to_lowercase())
    }

    /// Every key Spool listens for: the bindings and the app keys.
    pub fn hotkeys(&self) -> Vec<KeyCombo> {
        self.bindings
            .keys()
            .chain(self.app_keys.keys())
            .chain(self.app_bring_keys.keys())
            .copied()
            .collect()
    }

    /// Whether an app's windows stay out of the strip (`ignored-apps` or `float`).
    fn display_rule(&self, display: &str) -> Option<&DisplayRule> {
        let display = display.to_lowercase();
        self.displays
            .iter()
            .find(|r| display.contains(&r.name.to_lowercase()))
    }

    /// `default-width`, or the display's own where a `[displays]` rule names it.
    pub fn default_width_for(&self, display: &str) -> f64 {
        self.display_rule(display)
            .and_then(|r| r.default_width)
            .unwrap_or(self.default_width)
    }

    /// `width-presets`, or the display's own where a `[displays]` rule names it.
    pub fn width_presets_for(&self, display: &str) -> &[f64] {
        self.display_rule(display)
            .and_then(|r| r.width_presets.as_deref())
            .unwrap_or(&self.width_presets)
    }

    pub fn is_floating_app(&self, app: &str) -> bool {
        self.ignored_apps
            .iter()
            .any(|a| a.eq_ignore_ascii_case(app))
            || self.rule_for(app).is_some_and(|r| r.float)
    }

    pub fn layout_settings(&self) -> LayoutSettings {
        LayoutSettings {
            gap: self.gap,
            padding: self.padding,
            focus_mode: self.focus_mode,
        }
    }

    fn parse_layer(text: &str, base: Option<Config>) -> Result<Config, ConfigError> {
        let raw: RawConfig = toml::from_str(text)?;
        let mut c = base.unwrap_or_else(Config::empty);

        if let Some(v) = raw.gap {
            c.gap = non_negative("gap", v)?;
        }
        if let Some(v) = raw.padding {
            c.padding = non_negative("padding", v)?;
        }
        if let Some(v) = raw.focus_mode {
            c.focus_mode = v;
        }
        if let Some(v) = raw.default_width {
            c.default_width = share("default-width", v)?;
        }
        if let Some(v) = raw.resize_step {
            if !(v > 0.0 && v <= 0.5) {
                return Err(ConfigError::InvalidValue {
                    field: "resize-step",
                    reason: "must be more than 0 and at most 0.5",
                });
            }
            c.resize_step = v;
        }
        if let Some(v) = raw.width_presets {
            c.width_presets = presets("width-presets", v)?;
        }
        let mut displays: Vec<(String, RawDisplayRule)> =
            raw.displays.unwrap_or_default().into_iter().collect();
        displays.sort_by(|a, b| a.0.cmp(&b.0));
        c.displays = displays
            .into_iter()
            .map(|(name, rule)| {
                Ok(DisplayRule {
                    name,
                    default_width: rule
                        .default_width
                        .map(|w| share("displays.default-width", w))
                        .transpose()?,
                    width_presets: rule
                        .width_presets
                        .map(|p| presets("displays.width-presets", p))
                        .transpose()?,
                })
            })
            .collect::<Result<_, ConfigError>>()?;
        if let Some(v) = raw.ignored_apps {
            c.ignored_apps = v;
        }
        for (combo, action) in raw.bindings.unwrap_or_default() {
            let combo: KeyCombo = combo.parse()?;
            if action == "none" {
                c.bindings.remove(&combo);
            } else {
                c.bindings.insert(combo, parse_command(&action)?);
            }
        }
        if let Some(v) = raw.scroll_modifiers {
            c.scroll_modifiers = match v.as_str() {
                "" | "none" => None,
                text => Some(text.parse()?),
            };
        }
        if let Some(v) = raw.scroll_speed {
            c.scroll_speed = v;
        }
        if let Some(v) = raw.new_window {
            c.new_window = match v.as_str() {
                "after-focused" => Slot::AfterFocused,
                "end" => Slot::End,
                _ => {
                    return Err(ConfigError::InvalidValue {
                        field: "new-window",
                        reason: "must be \"after-focused\" or \"end\"",
                    });
                }
            };
        }
        if let Some(v) = raw.animation_ms {
            if v > 1000 {
                return Err(ConfigError::InvalidValue {
                    field: "animation-ms",
                    reason: "must be at most 1000",
                });
            }
            c.animation_ms = v;
        }
        if let Some(v) = raw.restore_session {
            c.restore_session = v;
        }
        if let Some(v) = raw.tile_existing {
            c.tile_existing = v;
        }
        if let Some(v) = raw.show_position {
            c.show_position = v;
        }
        if let Some(v) = raw.key_hints {
            c.key_hints = v;
        }
        if let Some(v) = raw.pin_floats {
            c.pin_floats = v;
        }
        if let Some(v) = raw.focus_border {
            c.focus_border = v;
        }
        if let Some(v) = raw.focus_border_color {
            c.focus_border_color = hex_color(&v).ok_or(ConfigError::InvalidValue {
                field: "focus-border-color",
                reason: "must be a colour like \"#f5b43c\"",
            })?;
        }
        let mut apps: Vec<(String, RawAppRule)> =
            raw.apps.unwrap_or_default().into_iter().collect();
        // A stable order, so a clash names the same two apps every time.
        apps.sort_by(|a, b| a.0.cmp(&b.0));
        for (app, rule) in apps {
            let width = rule.width.map(|w| share("apps.width", w)).transpose()?;
            let height = rule.height.map(|h| share("apps.height", h)).transpose()?;
            let key: Option<KeyCombo> = rule.key.as_deref().map(str::parse).transpose()?;
            if let Some(combo) = key {
                if let Some(&command) = c.bindings.get(&combo) {
                    return Err(ConfigError::KeyTaken {
                        combo,
                        command,
                        app,
                    });
                }
                if let Some(first) = c.app_keys.insert(combo, app.clone()) {
                    return Err(ConfigError::KeyTwice {
                        combo,
                        first,
                        second: app,
                    });
                }
            }
            c.apps.insert(
                app.to_lowercase(),
                AppRule {
                    width,
                    height,
                    float: rule.float.unwrap_or(false),
                    key,
                },
            );
        }
        c.layout = raw
            .layout
            .unwrap_or_default()
            .into_iter()
            .map(|column| {
                let apps: Vec<String> = column
                    .app
                    .into_iter()
                    .chain(column.apps.into_iter().flatten())
                    .collect();
                if apps.is_empty() {
                    return Err(ConfigError::InvalidValue {
                        field: "layout",
                        reason: "each [[layout]] column needs `app = \"<id>\"` or `apps = [...]`",
                    });
                }
                let width = column.width.map(|w| share("layout.width", w)).transpose()?;
                Ok(LayoutColumn { apps, width })
            })
            .collect::<Result<_, _>>()?;
        c.app_bring_keys = c
            .app_keys
            .iter()
            .filter(|(combo, _)| !combo.modifiers.contains(Modifiers::SHIFT))
            .map(|(combo, app)| {
                let shifted = KeyCombo {
                    key: combo.key,
                    modifiers: combo.modifiers | Modifiers::SHIFT,
                };
                (shifted, app.clone())
            })
            .filter(|(shifted, _)| {
                !c.bindings.contains_key(shifted) && !c.app_keys.contains_key(shifted)
            })
            .collect();
        Ok(c)
    }

    fn empty() -> Config {
        Config {
            gap: 0.0,
            padding: 0.0,
            focus_mode: FocusMode::Edge,
            default_width: 0.5,
            width_presets: vec![0.5],
            resize_step: 0.05,
            ignored_apps: Vec::new(),
            bindings: HashMap::new(),
            scroll_modifiers: None,
            scroll_speed: 1.0,
            new_window: Slot::AfterFocused,
            animation_ms: 0,
            tile_existing: true,
            restore_session: true,
            show_position: true,
            key_hints: false,
            apps: HashMap::new(),
            app_keys: HashMap::new(),
            app_bring_keys: HashMap::new(),
            layout: Vec::new(),
            displays: Vec::new(),
            focus_border: true,
            focus_border_color: [0xf5, 0xb4, 0x3c],
            pin_floats: false,
        }
    }
}

fn parse_command(name: &str) -> Result<Command, ConfigError> {
    name.parse()
}

fn non_negative(field: &'static str, v: f64) -> Result<f64, ConfigError> {
    if v >= 0.0 {
        Ok(v)
    } else {
        Err(ConfigError::InvalidValue {
            field,
            reason: "must be 0 or more",
        })
    }
}

/// `"#f5b43c"` → `[0xf5, 0xb4, 0x3c]`.
fn hex_color(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn presets(field: &'static str, v: Vec<f64>) -> Result<Vec<f64>, ConfigError> {
    if v.is_empty() {
        return Err(ConfigError::InvalidValue {
            field,
            reason: "must not be empty",
        });
    }
    v.into_iter().map(|p| share(field, p)).collect()
}

fn share(field: &'static str, v: f64) -> Result<f64, ConfigError> {
    if v > 0.0 && v <= 1.0 {
        Ok(v)
    } else {
        Err(ConfigError::InvalidValue {
            field,
            reason: "must be more than 0 and at most 1",
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct RawConfig {
    gap: Option<f64>,
    padding: Option<f64>,
    focus_mode: Option<FocusMode>,
    default_width: Option<f64>,
    width_presets: Option<Vec<f64>>,
    resize_step: Option<f64>,
    ignored_apps: Option<Vec<String>>,
    bindings: Option<HashMap<String, String>>,
    scroll_modifiers: Option<String>,
    scroll_speed: Option<f64>,
    new_window: Option<String>,
    animation_ms: Option<u32>,
    tile_existing: Option<bool>,
    restore_session: Option<bool>,
    show_position: Option<bool>,
    key_hints: Option<bool>,
    focus_border: Option<bool>,
    pin_floats: Option<bool>,
    focus_border_color: Option<String>,
    apps: Option<HashMap<String, RawAppRule>>,
    layout: Option<Vec<RawLayoutColumn>>,
    displays: Option<HashMap<String, RawDisplayRule>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct RawDisplayRule {
    default_width: Option<f64>,
    width_presets: Option<Vec<f64>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct RawLayoutColumn {
    app: Option<String>,
    apps: Option<Vec<String>>,
    width: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct RawAppRule {
    width: Option<f64>,
    height: Option<f64>,
    float: Option<bool>,
    key: Option<String>,
}
