//! Key combos as written in the config: `"ctrl+alt+h"`. Platform key codes live in
//! each backend; this is the neutral vocabulary they translate from.

use std::fmt;
use std::str::FromStr;

use bitflags::bitflags;

use crate::config::ConfigError;

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct Modifiers: u8 {
        const CTRL = 1;
        const ALT = 1 << 1;
        const SHIFT = 1 << 2;
        /// ⌘ on macOS, the Windows key elsewhere.
        const SUPER = 1 << 3;
    }
}

impl Modifiers {
    fn from_token(token: &str) -> Option<Self> {
        match token {
            "ctrl" | "control" => Some(Self::CTRL),
            "alt" | "opt" | "option" => Some(Self::ALT),
            "shift" => Some(Self::SHIFT),
            "cmd" | "command" | "super" | "win" | "meta" => Some(Self::SUPER),
            _ => None,
        }
    }

    /// The modifier names in config order: `ctrl`, `alt`, `shift`, `super`.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        [
            (Self::CTRL, "ctrl"),
            (Self::ALT, "alt"),
            (Self::SHIFT, "shift"),
            (Self::SUPER, "super"),
        ]
        .into_iter()
        .filter(move |(m, _)| self.contains(*m))
        .map(|(_, name)| name)
    }
}

impl FromStr for Modifiers {
    type Err = ConfigError;

    /// Parses `"ctrl+alt"`.
    fn from_str(text: &str) -> Result<Self, ConfigError> {
        let lower = text.to_lowercase();
        let parsed = lower
            .split('+')
            .map(|t| Modifiers::from_token(t.trim()))
            .try_fold(Modifiers::empty(), |acc, m| m.map(|m| acc | m))
            .filter(|m| !m.is_empty());
        parsed.ok_or_else(|| ConfigError::InvalidModifiers(text.to_owned()))
    }
}

macro_rules! keys {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// A physical key, named by its US-layout legend.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Key { $($variant),* }

        impl Key {
            pub const ALL: &'static [Key] = &[$(Key::$variant),*];

            pub fn name(self) -> &'static str {
                match self { $(Key::$variant => $name),* }
            }
        }
    };
}

keys! {
    A => "a", B => "b", C => "c", D => "d", E => "e", F => "f", G => "g", H => "h", I => "i",
    J => "j", K => "k", L => "l", M => "m", N => "n", O => "o", P => "p", Q => "q", R => "r",
    S => "s", T => "t", U => "u", V => "v", W => "w", X => "x", Y => "y", Z => "z",
    Num0 => "0", Num1 => "1", Num2 => "2", Num3 => "3", Num4 => "4",
    Num5 => "5", Num6 => "6", Num7 => "7", Num8 => "8", Num9 => "9",
    Minus => "-", Equal => "=", LeftBracket => "[", RightBracket => "]", Backslash => "\\",
    Semicolon => ";", Quote => "'", Comma => ",", Period => ".", Slash => "/", Grave => "`",
    Return => "return", Tab => "tab", Space => "space", Backspace => "backspace",
    Delete => "delete", Escape => "escape",
    Home => "home", End => "end", PageUp => "pageup", PageDown => "pagedown",
    Left => "left", Right => "right", Up => "up", Down => "down",
    F1 => "f1", F2 => "f2", F3 => "f3", F4 => "f4", F5 => "f5", F6 => "f6",
    F7 => "f7", F8 => "f8", F9 => "f9", F10 => "f10", F11 => "f11", F12 => "f12",
}

impl FromStr for Key {
    type Err = ConfigError;

    fn from_str(name: &str) -> Result<Self, ConfigError> {
        let canonical = match name {
            "esc" => "escape",
            "enter" => "return",
            "del" => "delete",
            "pgup" => "pageup",
            "pgdn" => "pagedown",
            other => other,
        };
        Key::ALL
            .iter()
            .copied()
            .find(|k| k.name() == canonical)
            .ok_or_else(|| ConfigError::UnknownKey(name.to_owned()))
    }
}

/// A key plus modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyCombo {
    pub key: Key,
    pub modifiers: Modifiers,
}

impl FromStr for KeyCombo {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, ConfigError> {
        let invalid = || ConfigError::InvalidKeyCombo(text.to_owned());
        let lower = text.to_lowercase();
        let parts: Vec<&str> = lower.split('+').map(str::trim).collect();
        let (key, mods) = parts.split_last().ok_or_else(invalid)?;
        if key.is_empty() || mods.iter().any(|m| m.is_empty()) {
            return Err(invalid());
        }
        let modifiers = mods
            .iter()
            .map(|m| Modifiers::from_token(m))
            .try_fold(Modifiers::empty(), |acc, m| m.map(|m| acc | m))
            .ok_or_else(invalid)?;
        Ok(KeyCombo {
            key: key.parse()?,
            modifiers,
        })
    }
}

impl fmt::Display for KeyCombo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for name in self.modifiers.names() {
            write!(f, "{name}+")?;
        }
        f.write_str(self.key.name())
    }
}
