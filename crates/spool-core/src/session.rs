//! What Spool remembers between runs: each display's workspaces, their
//! columns, widths and windows, so a restart puts windows back where they were.

use serde::{Deserialize, Serialize};

use crate::strip::ColumnWidth;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default, rename = "display")]
    pub displays: Vec<SessionDisplay>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionDisplay {
    /// The display's name, to find it again (its id can change).
    pub name: String,
    /// Which of `workspaces` was showing.
    pub active: usize,
    #[serde(default, rename = "workspace")]
    pub workspaces: Vec<SessionWorkspace>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionWorkspace {
    #[serde(default, rename = "column")]
    pub columns: Vec<SessionColumn>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionColumn {
    /// A share of the screen, or pixels when `pixels` is set.
    pub width: f64,
    #[serde(default)]
    pub pixels: bool,
    #[serde(rename = "window")]
    pub windows: Vec<SessionWindow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionWindow {
    /// The OS's window id: the same window while its app keeps running.
    pub id: u64,
    /// Its app, to place a window of the same app when the id is gone (the
    /// app or the computer restarted).
    pub app: String,
}

impl SessionColumn {
    pub fn column_width(&self) -> ColumnWidth {
        if self.pixels {
            ColumnWidth::Pixels(self.width)
        } else {
            ColumnWidth::Fraction(self.width)
        }
    }
}

impl Session {
    /// The session as a TOML file.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// Reads a session file; anything unreadable is an empty session.
    pub fn from_toml(text: &str) -> Session {
        toml::from_str(text).unwrap_or_default()
    }
}
