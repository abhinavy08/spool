//! One Spool at a time: two would fight over every window. An exclusive lock on
//! a file in the state folder; the OS drops it when the process ends, even on a
//! crash, so a stale lock can't block the next start.

use std::fs::{File, TryLockError};

use crate::config_file;

/// Held for as long as this process is the running Spool.
pub struct Instance {
    _lock: Option<File>,
}

#[derive(Debug, thiserror::Error)]
#[error(
    "Spool is already running. Quit it from its menu bar / tray icon (or with its quit shortcut) first"
)]
pub struct AlreadyRunning;

impl Instance {
    /// Becomes the running instance. Without a state folder there is nothing to
    /// lock, and Spool runs unguarded rather than not at all.
    pub fn acquire() -> Result<Instance, AlreadyRunning> {
        let Some(path) = config_file::state_dir().map(|dir| dir.join("spool.lock")) else {
            return Ok(Instance { _lock: None });
        };
        let Ok(file) = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
        else {
            return Ok(Instance { _lock: None });
        };
        match file.try_lock() {
            Ok(()) => Ok(Instance { _lock: Some(file) }),
            Err(TryLockError::WouldBlock) => Err(AlreadyRunning),
            Err(TryLockError::Error(_)) => Ok(Instance { _lock: None }),
        }
    }

    /// Whether another Spool holds the lock right now.
    pub fn is_running() -> bool {
        Instance::acquire().is_err()
    }
}
