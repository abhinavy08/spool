//! Where Spool keeps its files: the config the user edits, and a small state
//! folder for the first-run marker and the single-instance lock.

use std::path::{Path, PathBuf};

use error_stack::{Report, ResultExt};
use spool_core::{Config, DEFAULT_CONFIG};

use crate::app::FirstRun;

#[derive(Debug, thiserror::Error)]
#[error("could not load the config file")]
pub struct LoadError;

#[derive(Debug, thiserror::Error)]
#[error("could not open the file")]
pub struct OpenError;

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `$XDG_CONFIG_HOME/spool/config.toml`, else `~/.config/spool/config.toml`;
/// on Windows `%APPDATA%\spool\config.toml`.
pub fn default_path() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config")))
    };
    base.map(|dir| dir.join("spool").join("config.toml"))
}

/// Spool's own state: `~/Library/Application Support/spool` on macOS,
/// `%LOCALAPPDATA%\spool` on Windows, `$XDG_STATE_HOME/spool` (or
/// `~/.local/state/spool`) elsewhere. Created on demand.
pub fn state_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library").join("Application Support"))
    } else {
        var("XDG_STATE_HOME").or_else(|| var("HOME").map(|home| home.join(".local").join("state")))
    };
    let dir = base?.join("spool");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// True once per machine: leaves a marker behind the first time it is asked.
pub fn first_run() -> FirstRun {
    let Some(marker) = state_dir().map(|dir| dir.join("welcomed")) else {
        return FirstRun::No;
    };
    if marker.exists() {
        return FirstRun::No;
    }
    match std::fs::write(&marker, b"") {
        Ok(()) => FirstRun::Yes,
        // If we can't remember having welcomed, don't welcome on every start.
        Err(_) => FirstRun::No,
    }
}

/// Reads the config, or the defaults when the file doesn't exist.
pub fn load(path: &Path) -> Result<Config, Report<LoadError>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => {
            return Err(Report::new(e).change_context(LoadError))
                .attach(path.display().to_string());
        }
    };
    Config::parse(&text)
        .change_context(LoadError)
        .attach(path.display().to_string())
}

/// One line for a menu or overlay: what's wrong with the config file.
pub fn summary(report: &Report<LoadError>) -> String {
    let cause = report
        .frames()
        .filter_map(|frame| frame.downcast_ref::<spool_core::ConfigError>())
        .map(ToString::to_string)
        .next()
        .unwrap_or_else(|| report.current_context().to_string());
    let first_line = cause.lines().next().unwrap_or_default().to_owned();
    format!("config: {first_line}")
}

/// Opens the config in a text editor, writing the documented defaults first if
/// there is no file yet.
pub fn open_in_editor(path: &Path) -> Result<(), Report<OpenError>> {
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).change_context(OpenError)?;
        }
        std::fs::write(path, DEFAULT_CONFIG).change_context(OpenError)?;
    }
    open_with(path, Viewer::TextEditor)
}

/// Spool's log file, in its state folder.
pub fn log_path() -> Option<PathBuf> {
    state_dir().map(|dir| dir.join("spool.log"))
}

/// Which app [`open_with`] picks on macOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Viewer {
    /// The default text editor, whatever owns `.toml`.
    TextEditor,
    /// Whatever opens the file type (Console for `.log`).
    Default,
}

pub fn open_with(path: &Path, viewer: Viewer) -> Result<(), Report<OpenError>> {
    let mut command = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        if viewer == Viewer::TextEditor {
            c.arg("-t");
        }
        c
    } else if cfg!(windows) {
        std::process::Command::new("notepad.exe")
    } else {
        std::process::Command::new("xdg-open")
    };
    let mut child = command
        .arg(path)
        .spawn()
        .change_context(OpenError)
        .attach(path.display().to_string())?;
    // Reap it in the background so it never lingers as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}
