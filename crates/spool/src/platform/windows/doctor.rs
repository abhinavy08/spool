//! Windows checks for `spool doctor`.
//!
//! `unsafe` here is Win32 FFI with plain values and pointers to locals.

use error_stack::Report;
use spool_core::{Config, KeyCombo, Modifiers};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows::core::w;

use super::WinBackend;
use crate::app::Backend;
use crate::doctor::{Check, shortcut_checks};
use crate::platform::PlatformError;

/// Programs that also move windows, by executable name (lowercase).
const WINDOW_TOOLS: [(&str, &str); 6] = [
    ("powertoys.fancyzones.exe", "PowerToys FancyZones"),
    ("komorebi.exe", "komorebi"),
    ("glazewm.exe", "GlazeWM"),
    ("aquasnap.exe", "AquaSnap"),
    ("displayfusion.exe", "DisplayFusion"),
    ("workspacer.exe", "workspacer"),
];

/// US English: the one layout where ctrl+alt is never AltGr.
const LANG_EN_US: usize = 0x0409;

pub fn doctor(config: &Config, running: bool) -> Result<Vec<Check>, Report<PlatformError>> {
    let mut checks = vec![snap_check()];
    checks.extend(focus_border_check(config));
    checks.extend(other_window_tools());
    if let Some(check) = altgr_check(config) {
        checks.push(check);
    }
    if running {
        checks.push(Check::ok("shortcuts: held by the running Spool"));
    } else {
        let combos: Vec<KeyCombo> = config.hotkeys();
        let mut backend = WinBackend::default();
        checks.extend(shortcut_checks(&backend.bind_keys(&combos)));
        backend.bind_keys(&[]);
    }
    checks.push(Check::warn(
        "Spool can't move windows of apps running as administrator",
        "run Spool as administrator too if you need those tiled",
    ));
    Ok(checks)
}

/// Windows Snap: drag-to-edge tiling and the snap layouts flyout.
fn snap_check() -> Check {
    let mut value = [0u16; 8];
    let mut size = u32::try_from(size_of_val(&value)).unwrap_or(0);
    // SAFETY: `value` and `size` describe a buffer that outlives the call.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Desktop"),
            w!("WindowArrangementActive"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    // Missing means the default, which is on.
    let on = status.is_err() || value[0] != u16::from(b'0');
    if on {
        Check::warn(
            "Windows Snap is on: dragging a window to a screen edge resizes it behind Spool's back",
            "Settings → System → Multitasking: turn off “Snap windows”",
        )
    } else {
        Check::ok("Windows Snap is off")
    }
}

/// Windows 11 (build 22000 and later) can colour a window's border, which is
/// how the active window's border is drawn here.
fn focus_border_check(config: &Config) -> Option<Check> {
    if !config.focus_border {
        return None;
    }
    let mut value = [0u16; 16];
    let mut size = u32::try_from(size_of_val(&value)).unwrap_or(0);
    // SAFETY: `value` and `size` describe a buffer that outlives the call.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    let text = String::from_utf16_lossy(&value);
    let build: u32 = text.trim_end_matches('\0').parse().ok()?;
    Some(if status.is_ok() && build < 22000 {
        Check::warn(
            "the active-window border needs Windows 11; this Windows can't colour window borders",
            "nothing to do: everything else works; set `focus-border = false` to drop this note",
        )
    } else {
        Check::ok("the active window gets a coloured border")
    })
}

fn running_executables() -> Vec<String> {
    let mut names = Vec::new();
    // SAFETY: a process snapshot we close below; `entry` is a valid out-pointer.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return names;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(0),
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            names.push(String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase());
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        _ = CloseHandle(snapshot);
    }
    names
}

fn other_window_tools() -> Vec<Check> {
    let running = running_executables();
    let checks: Vec<Check> = WINDOW_TOOLS
        .iter()
        .filter(|(exe, _)| running.iter().any(|name| name == exe))
        .map(|(_, tool)| {
            Check::warn(
                format!("{tool} is running, and it moves windows too"),
                "turn off its layouts and shortcuts, or quit it while using Spool",
            )
        })
        .collect();
    if checks.is_empty() {
        vec![Check::ok("no other window tools running")]
    } else {
        checks
    }
}

/// On most non-US layouts ctrl+alt is AltGr: shortcuts on it then type
/// characters like @ or € instead of reaching Spool, or the other way round.
fn altgr_check(config: &Config) -> Option<Check> {
    let ctrl_alt = Modifiers::CTRL | Modifiers::ALT;
    let uses_ctrl_alt = config
        .bindings
        .keys()
        .any(|combo| combo.modifiers.contains(ctrl_alt));
    // SAFETY: plain query for this thread's layout.
    let layout = unsafe { GetKeyboardLayout(0) };
    // The language id is the low word of the layout handle.
    let language = layout.0.addr() & 0xFFFF;
    (uses_ctrl_alt && language != LANG_EN_US).then(|| {
        Check::warn(
            "your keyboard layout may treat ctrl+alt as AltGr, which clashes with Spool's shortcuts",
            "if a shortcut types a character instead, rebind it in the config, e.g. to win+…",
        )
    })
}
