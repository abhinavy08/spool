//! Linux checks for `spool doctor`.

use error_stack::Report;
use spool_core::{Config, KeyCombo};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

use super::{X11Backend, require_x11};
use crate::app::Backend;
use crate::doctor::{Check, shortcut_checks};
use crate::platform::PlatformError;

/// Window managers that tile on their own, and so fight Spool for every window.
const TILING_WMS: [&str; 9] = [
    "i3",
    "bspwm",
    "awesome",
    "xmonad",
    "dwm",
    "qtile",
    "herbstluftwm",
    "spectrwm",
    "leftwm",
];

pub fn doctor(config: &Config, running: bool) -> Result<Vec<Check>, Report<PlatformError>> {
    if require_x11().is_err() {
        return Ok(vec![Check::fail(
            "this is a Wayland session, where no program may move other apps' windows",
            "log in to an X11 session (pick it on the login screen), or use niri on Wayland",
        )]);
    }
    let mut backend = match X11Backend::connect() {
        Ok(backend) => backend,
        Err(_) => {
            return Ok(vec![Check::fail(
                "can't connect to the X server",
                "run Spool inside your desktop session, where DISPLAY is set",
            )]);
        }
    };
    let mut checks = vec![Check::ok("connected to the X server")];
    checks.push(window_manager_check(&backend));
    checks.push(tray_check());
    if running {
        checks.push(Check::ok("shortcuts: held by the running Spool"));
    } else {
        let combos: Vec<KeyCombo> = config.hotkeys();
        checks.extend(shortcut_checks(&backend.bind_keys(&combos)));
        backend.bind_keys(&[]);
    }
    Ok(checks)
}

/// Spool asks the window manager to move windows (EWMH), so there must be one,
/// it must speak EWMH, and it shouldn't be a tiler with its own ideas.
fn window_manager_check(backend: &X11Backend) -> Check {
    let a = &backend.atoms;
    let Some(&wm) = backend
        .prop32(backend.root, a._NET_SUPPORTING_WM_CHECK)
        .first()
    else {
        return Check::fail(
            "no EWMH window manager is running",
            "Spool works alongside a window manager such as Xfwm, Openbox or KWin; start one",
        );
    };
    let name = backend
        .conn
        .get_property(false, wm, a._NET_WM_NAME, a.UTF8_STRING, 0, 64)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| String::from_utf8_lossy(&reply.value).into_owned())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            backend
                .conn
                .get_property(false, wm, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 64)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| String::from_utf8_lossy(&reply.value).into_owned())
        })
        .unwrap_or_else(|| "an unnamed window manager".to_owned());
    let supported = backend.prop32(backend.root, a._NET_SUPPORTED);
    if TILING_WMS.iter().any(|t| name.eq_ignore_ascii_case(t)) {
        Check::warn(
            format!("{name} tiles windows itself, and will fight Spool's layout"),
            "use Spool with a stacking window manager (Xfwm, Openbox, KWin, Mutter on X11)",
        )
    } else if !supported.contains(&a._NET_MOVERESIZE_WINDOW) {
        Check::warn(
            format!("{name} doesn't advertise _NET_MOVERESIZE_WINDOW, so it may ignore moves"),
            "if windows don't move, try another window manager such as Xfwm or Openbox",
        )
    } else {
        Check::ok(format!("window manager: {name}"))
    }
}

/// GNOME has no tray unless an extension provides one.
fn tray_check() -> Check {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if desktop.to_ascii_lowercase().contains("gnome") {
        Check::warn(
            "GNOME shows no tray icons by default, so Spool's menu won't appear",
            "install the “AppIndicator and KStatusNotifierItem Support” extension; \
             the shortcuts work without it (ctrl+alt+/ lists them)",
        )
    } else {
        Check::ok("tray icon supported by most desktops (KDE, Xfce, Cinnamon, MATE)")
    }
}
