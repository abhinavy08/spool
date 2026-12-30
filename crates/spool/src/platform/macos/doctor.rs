//! macOS checks for `spool doctor`.

use std::process::Command as Process;
use std::rc::Rc;

use error_stack::Report;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::NSProcessInfo;
use spool_core::{Config, KeyCombo};

use super::backend::MacBackend;
use super::input::{EventTap, Watch};
use super::{Inbox, cf};
use crate::app::Backend;
use crate::doctor::{Check, shortcut_checks};
use crate::platform::PlatformError;

/// Apps that also move windows, by bundle id.
const WINDOW_TOOLS: [(&str, &str); 9] = [
    ("com.knollsoft.Rectangle", "Rectangle"),
    ("com.knollsoft.Hookshot", "Hookshot"),
    ("com.crowdcafe.windowmagnet", "Magnet"),
    ("com.amethyst.Amethyst", "Amethyst"),
    ("bobko.aerospace", "AeroSpace"),
    ("com.hegenberg.BetterSnapTool", "BetterSnapTool"),
    ("com.manytricks.Moom", "Moom"),
    ("com.mizage.Divvy", "Divvy"),
    ("com.mizage.direct.Divvy", "Divvy"),
];

const WINDOW_MANAGER: &str = "com.apple.WindowManager";

pub fn doctor(config: &Config, running: bool) -> Result<Vec<Check>, Report<PlatformError>> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let mut checks = vec![if cf::is_trusted(false) {
        Check::ok("Accessibility permission granted")
    } else {
        Check::fail(
            "Spool doesn't have the Accessibility permission",
            "System Settings → Privacy & Security → Accessibility: turn on Spool \
             (or the terminal you run it from)",
        )
    }];
    checks.extend(tiling_settings());
    if config.pin_floats {
        checks.push(Check::warn(
            "pin-floats does nothing on macOS: it doesn't let one app keep another's windows on top",
            "use focus-floating (ctrl+opt+shift+t by default) to bring floated windows to the front",
        ));
    }
    checks.extend(other_window_tools());
    let inbox = Rc::new(Inbox::default());
    if running {
        checks.push(Check::ok("shortcuts: held by the running Spool"));
    } else {
        let combos: Vec<KeyCombo> = config.hotkeys();
        let mut backend = MacBackend::new(mtm, inbox.clone());
        checks.extend(shortcut_checks(&backend.bind_keys(&combos)));
    }
    if let Some(modifiers) = config.scroll_modifiers {
        checks.push(match EventTap::new(inbox, Watch::Scroll(modifiers)) {
            Some(_) => Check::ok("scroll-to-slide can watch the scroll wheel"),
            None => Check::warn(
                "macOS won't let Spool watch the scroll wheel, so scroll-to-slide is off",
                "grant the Accessibility permission, then restart Spool",
            ),
        });
    }
    Ok(checks)
}

/// `defaults read`: the user's setting, or `None` when never changed.
fn read_default(domain: &str, key: &str) -> Option<bool> {
    let out = Process::new("defaults")
        .args(["read", domain, key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    match String::from_utf8_lossy(&out.stdout).trim() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

/// macOS 15's own window tiling, and Stage Manager, both move windows.
fn tiling_settings() -> Vec<Check> {
    let mut checks = Vec::new();
    let major = NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion;
    if major >= 15 {
        // On by default: a missing key means on.
        let on = |key| read_default(WINDOW_MANAGER, key).unwrap_or(true);
        let fix = "System Settings → Desktop & Dock → Windows: turn off";
        if on("EnableTilingByEdgeDrag") || on("EnableTopTilingByEdgeDrag") {
            checks.push(Check::warn(
                "macOS tiles windows dragged to the screen edges, which fights Spool's layout",
                format!(
                    "{fix} “Drag windows to screen edges to tile” and “Drag windows to menu bar to fill screen”"
                ),
            ));
        }
        if on("EnableTilingOptionAccelerator") {
            checks.push(Check::warn(
                "macOS tiles windows dragged with ⌥ held",
                format!("{fix} “Hold ⌥ key while dragging windows to tile”"),
            ));
        }
        if checks.is_empty() {
            checks.push(Check::ok("macOS window tiling is off"));
        }
    }
    checks.push(
        if read_default(WINDOW_MANAGER, "GloballyEnabled") == Some(true) {
            Check::warn(
                "Stage Manager is on: it hides and moves windows",
                "Control Centre → Stage Manager: turn it off",
            )
        } else {
            Check::ok("Stage Manager is off")
        },
    );
    checks
}

fn other_window_tools() -> Vec<Check> {
    let mut checks: Vec<Check> = Vec::new();
    for app in NSWorkspace::sharedWorkspace().runningApplications().iter() {
        let id = app
            .bundleIdentifier()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let name = app
            .localizedName()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let check = if let Some((_, tool)) = WINDOW_TOOLS.iter().find(|(b, _)| *b == id) {
            Check::warn(
                format!("{tool} is running, and it moves windows too"),
                "turn off its snapping and shortcuts, or quit it while using Spool",
            )
        } else if name.to_lowercase().contains("vorssaint") {
            Check::warn(
                "Vorssaint is running",
                "turn off its “Window layout” and “Focus follows mouse” features",
            )
        } else if name == "Ribbon" {
            Check::warn(
                "Ribbon, another scrolling window manager, is running",
                "quit it while using Spool",
            )
        } else {
            continue;
        };
        if !checks.contains(&check) {
            checks.push(check);
        }
    }
    if checks.is_empty() {
        checks.push(Check::ok("no other window tools running"));
    }
    checks
}
