//! Spool: a scrolling tiling window manager for macOS, Windows and X11.

mod app;
mod config_file;
mod doctor;
mod hints;
mod icon;
mod instance;
mod minimap;
mod platform;
mod scene;
mod sheet;
mod switcher;
mod ui;
mod workspaces;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use error_stack::{Report, ResultExt};
use spool_core::{Config, DEFAULT_CONFIG};
use tracing_subscriber::EnvFilter;

use crate::app::Setup;
use crate::doctor::{Check, Level};
use crate::instance::Instance;

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error("could not start")]
    Start,
    #[error("unknown command `{0}`; try `spool help`")]
    Usage(String),
    #[error("could not write to stdout")]
    Output,
    #[error("could not write the icon files")]
    Icon,
    #[error("Spool is running: quit it first (menu bar / tray icon, or its quit shortcut)")]
    Running,
    #[error("`spool doctor` found problems")]
    Unhealthy,
}

const USAGE: &str = "\
spool - a scrolling tiling window manager

usage:
  spool                 run (quitting puts every window back on screen)
  spool list            show the displays and windows spool would manage
  spool shortcuts       print the keyboard shortcuts
  spool doctor          check permissions, settings and apps that get in the way
  spool restore         bring back windows left off screen (if Spool crashed)
  spool check-config    validate the config file
  spool default-config  print the default config, with every setting explained
  spool icon <dir>      write the app icon as PNG files and a Windows .ico

config: ~/.config/spool/config.toml (Windows: %APPDATA%\\spool\\config.toml)
logs:   the menu's Open log item; RUST_LOG=spool=debug for more detail
";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    let log = matches!(command.as_deref(), None | Some("run"))
        .then(config_file::log_path)
        .flatten();
    init_logging(log.as_deref());

    let result = match command.as_deref() {
        None | Some("run") => run(),
        Some("list") => platform::list()
            .change_context(CliError::Start)
            .and_then(|text| print(&text)),
        Some("shortcuts") => print(&format!("{}\n", ui::shortcuts_text(&current_config()))),
        Some("doctor") => doctor(),
        Some("restore") => restore(),
        Some("check-config") => check_config(),
        Some("default-config") => print(DEFAULT_CONFIG),
        Some("icon") => write_icons(
            &args
                .next()
                .map_or_else(|| PathBuf::from("."), PathBuf::from),
        ),
        #[cfg(all(debug_assertions, target_os = "macos"))]
        Some("preview-ui") => platform::preview_ui().change_context(CliError::Start),
        Some("help" | "-h" | "--help") => print(USAGE),
        Some(other) => Err(Report::new(CliError::Usage(other.to_owned()))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(report) => {
            tracing::error!("{report:?}");
            ExitCode::FAILURE
        }
    }
}

/// Logs go to stderr, and while Spool runs also to its log file (no colours
/// there). A file over 1 MB is set aside as `spool.old.log` first, so the log
/// never grows without bound.
fn init_logging(file: Option<&std::path::Path>) {
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("spool=info"));
    let file = file.and_then(|path| {
        if std::fs::metadata(path).is_ok_and(|m| m.len() > 1_000_000) {
            _ = std::fs::rename(path, path.with_extension("old.log"));
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
    });
    let to_file = file.map(|f| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(f))
    });
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(to_file)
        .init();
}

fn run() -> Result<(), Report<CliError>> {
    let _instance = Instance::acquire().change_context(CliError::Start)?;
    let path = config_file::default_path();
    // A broken config shouldn't stop Spool starting: run on the defaults and say so.
    let (config, config_problem) = match path.as_deref().map(config_file::load) {
        Some(Ok(config)) => (config, None),
        Some(Err(report)) => {
            tracing::error!("using the default config: {report:?}");
            (Config::default(), Some(config_file::summary(&report)))
        }
        None => (Config::default(), None),
    };
    platform::run(Setup {
        config,
        config_path: path,
        config_problem,
        first_run: config_file::first_run(),
        log_path: config_file::log_path(),
        session_path: config_file::state_dir().map(|dir| dir.join("session.toml")),
    })
    .change_context(CliError::Start)
}

/// The config file's settings, or the defaults if it is missing or broken.
fn current_config() -> Config {
    config_file::default_path()
        .and_then(|path| config_file::load(&path).ok())
        .unwrap_or_default()
}

fn restore() -> Result<(), Report<CliError>> {
    if Instance::is_running() {
        return Err(Report::new(CliError::Running));
    }
    let count = platform::restore().change_context(CliError::Start)?;
    print(&format!("brought {count} window(s) back on screen\n"))
}

fn doctor() -> Result<(), Report<CliError>> {
    let mut checks = Vec::new();
    let config = match config_file::default_path() {
        None => {
            checks.push(Check::ok("no config location; using the defaults"));
            Config::default()
        }
        Some(path) => match config_file::load(&path) {
            Ok(config) if path.exists() => {
                checks.push(Check::ok(format!(
                    "config file {} is valid",
                    path.display()
                )));
                config
            }
            Ok(config) => {
                checks.push(Check::ok("no config file yet; using the defaults"));
                config
            }
            Err(report) => {
                checks.push(Check::fail(
                    config_file::summary(&report),
                    "fix the file; `spool check-config` shows the details",
                ));
                Config::default()
            }
        },
    };
    let running = Instance::is_running();
    if running {
        checks.push(Check::ok("Spool is running"));
    }
    match platform::doctor(&config, running) {
        Ok(found) => checks.extend(found),
        Err(report) => checks.push(Check::fail(
            report.current_context().to_string(),
            "see the message above",
        )),
    }
    print(&doctor::report(&checks))?;
    if checks.iter().any(|c| c.level == Level::Fail) {
        return Err(Report::new(CliError::Unhealthy));
    }
    Ok(())
}

fn check_config() -> Result<(), Report<CliError>> {
    let Some(path) = config_file::default_path() else {
        return print("no config location (HOME / APPDATA unset); defaults apply\n");
    };
    config_file::load(&path).change_context(CliError::Start)?;
    print(&format!("{}: ok\n", path.display()))
}

/// The icon at every size macOS wants (`iconutil -c icns` turns the folder into
/// an `.icns`), a Windows `.ico`, and a 1024px PNG.
fn write_icons(dir: &Path) -> Result<(), Report<CliError>> {
    std::fs::create_dir_all(dir).change_context(CliError::Icon)?;
    let write = |name: &str, bytes: Vec<u8>| {
        std::fs::write(dir.join(name), bytes)
            .change_context(CliError::Icon)
            .attach(name.to_owned())
    };
    for size in [16u32, 32, 128, 256, 512] {
        write(
            &format!("icon_{size}x{size}.png"),
            icon::png(&icon::app_icon(size)),
        )?;
        write(
            &format!("icon_{size}x{size}@2x.png"),
            icon::png(&icon::app_icon(size * 2)),
        )?;
    }
    write("spool.png", icon::png(&icon::app_icon(1024)))?;
    let sizes = [16, 20, 24, 32, 40, 48, 64, 256];
    let images: Vec<icon::Image> = sizes.into_iter().map(icon::app_icon).collect();
    write("spool.ico", icon::ico(&images))?;
    print(&format!("wrote the icons to {}\n", dir.display()))
}

fn print(text: &str) -> Result<(), Report<CliError>> {
    std::io::stdout()
        .write_all(text.as_bytes())
        .change_context(CliError::Output)
}
