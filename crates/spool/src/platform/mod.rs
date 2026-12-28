//! One backend per OS, each implementing [`crate::app::Backend`] and owning its
//! native event loop.

use error_stack::Report;
use spool_core::Config;

use crate::app::Setup;
use crate::doctor::Check;

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error(
        "Spool needs the Accessibility permission (System Settings → Privacy & Security → Accessibility)"
    )]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    NotTrusted,
    #[error("the window system did not respond as expected")]
    System,
    #[error("Spool must run on the main thread")]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    NotMainThread,
    #[error(
        "this is a Wayland session: Wayland doesn't let a program move other apps' windows, so \
         Spool can only work in an X11 session. For the same scrolling layout on Wayland, try niri."
    )]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Wayland,
    #[error("this platform is not supported")]
    #[cfg_attr(
        any(target_os = "macos", windows, target_os = "linux"),
        allow(dead_code)
    )]
    Unsupported,
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as native;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as native;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as native;

/// An app's name as installed, from the id config files use. Only macOS ids
/// (bundle ids) need it: executable names and window classes read fine as
/// they are.
pub fn installed_app_name(id: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    return native::installed_app_name(id);
    #[cfg(not(target_os = "macos"))]
    {
        _ = id;
        None
    }
}

/// Runs the window manager until it is told to quit.
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
pub fn run(setup: Setup) -> Result<(), Report<PlatformError>> {
    native::run(setup)
}

/// Describes the displays and windows the backend sees, without moving anything.
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
pub fn list() -> Result<String, Report<PlatformError>> {
    native::list()
}

/// Brings windows that are out of sight back on screen; returns how many.
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
pub fn restore() -> Result<usize, Report<PlatformError>> {
    native::restore()
}

/// The platform's own checks for `spool doctor`. `running` says whether a Spool
/// is running now (its shortcuts are then taken, by itself).
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
pub fn doctor(config: &Config, running: bool) -> Result<Vec<Check>, Report<PlatformError>> {
    native::doctor(config, running)
}

/// Debug builds on macOS: show the overlay and menu without managing windows.
#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn preview_ui() -> Result<(), Report<PlatformError>> {
    native::preview_ui()
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn run(_setup: Setup) -> Result<(), Report<PlatformError>> {
    Err(Report::new(PlatformError::Unsupported))
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn list() -> Result<String, Report<PlatformError>> {
    Err(Report::new(PlatformError::Unsupported))
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn restore() -> Result<usize, Report<PlatformError>> {
    Err(Report::new(PlatformError::Unsupported))
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub fn doctor(_config: &Config, _running: bool) -> Result<Vec<Check>, Report<PlatformError>> {
    Err(Report::new(PlatformError::Unsupported))
}
