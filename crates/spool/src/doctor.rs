//! `spool doctor`: checks what Spool needs and what fights it, and says how to
//! fix each problem.

use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    /// Works, but something will get in the way.
    Warn,
    /// Spool can't work until this is fixed.
    Fail,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub level: Level,
    pub text: String,
    pub fix: Option<String>,
}

impl Check {
    pub fn ok(text: impl Into<String>) -> Check {
        Check {
            level: Level::Ok,
            text: text.into(),
            fix: None,
        }
    }

    pub fn warn(text: impl Into<String>, fix: impl Into<String>) -> Check {
        Check {
            level: Level::Warn,
            text: text.into(),
            fix: Some(fix.into()),
        }
    }

    pub fn fail(text: impl Into<String>, fix: impl Into<String>) -> Check {
        Check {
            level: Level::Fail,
            text: text.into(),
            fix: Some(fix.into()),
        }
    }
}

/// The checks as text, with a summary line.
pub fn report(checks: &[Check]) -> String {
    let mut out = String::new();
    for check in checks {
        let mark = match check.level {
            Level::Ok => "✓",
            Level::Warn => "⚠",
            Level::Fail => "✗",
        };
        _ = writeln!(out, "{mark} {}", check.text);
        if let Some(fix) = &check.fix {
            _ = writeln!(out, "    fix: {fix}");
        }
    }
    let count = |level| checks.iter().filter(|c| c.level == level).count();
    let (fails, warns) = (count(Level::Fail), count(Level::Warn));
    let verdict = match (fails, warns) {
        (0, 0) => "all good".to_owned(),
        (0, w) => format!("{w} warning(s): Spool works, but see above"),
        (f, _) => format!("{f} problem(s) to fix before Spool can work"),
    };
    _ = writeln!(out, "\n{verdict}");
    out
}

/// Every key combo the config binds that the OS refused.
pub fn shortcut_checks(refused: &[spool_core::KeyCombo]) -> Vec<Check> {
    if refused.is_empty() {
        return vec![Check::ok("every shortcut is free")];
    }
    refused
        .iter()
        .map(|combo| {
            Check::warn(
                format!("{} is taken by another app", crate::ui::combo_text(*combo)),
                "free it in that app, or rebind it in Spool's config",
            )
        })
        .collect()
}
