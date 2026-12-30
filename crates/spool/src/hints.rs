//! The hint bar: hold the shortcut modifiers (`ctrl+alt`) for half a second
//! without pressing a key and a bar of the most used keys shows at the bottom
//! of the screen, until they're let go or a key is pressed. Off unless the
//! `key-hints` setting is on; for learning the keys.

use std::time::{Duration, Instant};

use spool_core::{Command, Modifiers, Rect};

use crate::minimap::{Align, BACKDROP, Rgba, TEXT};
use crate::scene::{Clicks, Lines, Scene, Weight, text_width};
use crate::sheet::{caps_width, keycaps};
use crate::ui::{Shortcuts, modifier_caps};

/// How long the modifiers are held, alone, before the bar shows.
pub const HOLD_FOR: Duration = Duration::from_millis(500);

/// Where the bar is in its little life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hints {
    /// The modifiers aren't held.
    Idle,
    /// Held since a moment ago; shows at this time if nothing else happens.
    Waiting(Instant),
    Shown,
    /// A key was pressed while they were held: not again until let go.
    Spent,
}

impl Hints {
    /// The held modifiers changed. `common` is what every shortcut shares.
    pub fn modifiers(self, held: Modifiers, common: Modifiers, now: Instant) -> Hints {
        match self {
            _ if common.is_empty() || held != common => Hints::Idle,
            Hints::Idle => Hints::Waiting(now + HOLD_FOR),
            other => other,
        }
    }

    /// A shortcut was pressed.
    pub fn key(self) -> Hints {
        match self {
            Hints::Idle => Hints::Idle,
            _ => Hints::Spent,
        }
    }

    pub fn tick(self, now: Instant) -> Hints {
        match self {
            Hints::Waiting(at) if at <= now => Hints::Shown,
            other => other,
        }
    }

    pub fn wakeup(self) -> Option<Instant> {
        match self {
            Hints::Waiting(at) => Some(at),
            _ => None,
        }
    }
}

/// The keys the bar offers, as (commands whose keys go together, what they do).
const OFFERED: [(&[Command], &str); 8] = [
    (
        &[
            Command::FocusLeft,
            Command::FocusDown,
            Command::FocusUp,
            Command::FocusRight,
        ],
        "focus",
    ),
    (&[Command::MoveLeft, Command::MoveRight], "move"),
    (&[Command::GrowWidth, Command::ShrinkWidth], "width"),
    (&[Command::ToggleFullWidth], "full"),
    (&[Command::ToggleFloat], "float"),
    (&[Command::Switcher], "find"),
    (&[Command::ToggleOverview], "map"),
    (&[Command::ShowShortcuts], "all keys"),
];

/// Each offered group's keycaps, sharing a prefix: `⇧ H L` for the two moves.
fn groups(shortcuts: &Shortcuts) -> Vec<(Vec<String>, &'static str)> {
    OFFERED
        .iter()
        .filter_map(|(commands, label)| {
            let caps: Vec<&[String]> = commands
                .iter()
                .filter_map(|&c| shortcuts.caps_for(c))
                .collect();
            let first = caps.first()?;
            let prefix = &first[..first.len().saturating_sub(1)];
            let shared = caps
                .iter()
                .all(|c| c.len() == first.len() && c.starts_with(prefix));
            let joined: Vec<String> = if shared {
                prefix
                    .iter()
                    .cloned()
                    .chain(caps.iter().filter_map(|c| c.last().cloned()))
                    .collect()
            } else {
                first.to_vec()
            };
            Some((joined, *label))
        })
        .collect()
}

/// The bar, centred near the bottom of the display `area`.
pub fn scene(shortcuts: &Shortcuts, area: Rect, k: f64) -> Option<Scene> {
    let common: Vec<String> = modifier_caps(shortcuts.common).collect();
    let groups = groups(shortcuts);
    if common.is_empty() || groups.is_empty() {
        return None;
    }
    let (pad, height, gap, label_gap) = (14.0 * k, 46.0 * k, 18.0 * k, 6.0 * k);
    let size = 12.0 * k;
    // Labels get a little slack: AppKit pads its text fields.
    let label_w = |label: &str| text_width(label, size) + 6.0 * k;
    let width = pad
        + caps_width(&common, k)
        + gap
        + groups
            .iter()
            .map(|(caps, label)| caps_width(caps, k) + label_gap + label_w(label))
            .sum::<f64>()
        + gap * f64::from(u32::try_from(groups.len().saturating_sub(1)).unwrap_or(0))
        + pad;
    let width = width.min(area.width * 0.96);
    let frame = Rect::new(
        area.x + (area.width - width) / 2.0,
        area.max_y() - height - 28.0 * k,
        width,
        height,
    );
    let mut scene = Scene::new(frame, height / 2.0, Clicks::Pass, k);
    let y = (height - 22.0 * k) / 2.0;
    let x = keycaps(&mut scene, &common, pad, y, k, BACKDROP);
    let divider = Rect::new(x + gap / 2.0, height * 0.28, 1.0, height * 0.44);
    scene.shape(divider, Rgba::new(TEXT, 0.25), BACKDROP, 0.0);
    groups.iter().fold(x + gap, |x, (caps, label)| {
        let x = keycaps(&mut scene, caps, x, y, k, BACKDROP) + label_gap;
        let w = label_w(label);
        scene.text(
            Rect::new(x, 0.0, w + 4.0 * k, height),
            *label,
            size,
            Weight::Regular,
            Rgba::new(TEXT, 0.75),
            BACKDROP,
            Align::Left,
            Lines::One,
        );
        x + w + gap
    });
    Some(scene)
}

#[cfg(test)]
mod tests {
    use spool_core::Config;

    use super::*;

    #[test]
    fn holding_the_modifiers_alone_shows_the_bar_until_a_key_or_letting_go() {
        let (common, now) = (Modifiers::CTRL | Modifiers::ALT, Instant::now());
        let held = Hints::Idle.modifiers(Modifiers::CTRL, common, now);
        assert_eq!(held, Hints::Idle, "only ctrl: not yet");
        let held = held.modifiers(common, common, now);
        assert_eq!(held.tick(now), held, "not before half a second");
        let shown = held.tick(now + HOLD_FOR);
        assert_eq!(shown, Hints::Shown);
        assert_eq!(shown.modifiers(common, common, now), Hints::Shown);
        let spent = shown.key();
        assert_eq!(
            spent
                .modifiers(common, common, now)
                .tick(now + HOLD_FOR * 4),
            Hints::Spent
        );
        assert_eq!(
            spent.modifiers(Modifiers::empty(), common, now),
            Hints::Idle
        );
        let shift = shown.modifiers(common | Modifiers::SHIFT, common, now);
        assert_eq!(
            shift,
            Hints::Idle,
            "another modifier: a shortcut is on its way"
        );
    }

    #[test]
    fn the_bar_offers_the_common_keys_and_fits_the_screen() {
        let shortcuts = Shortcuts::new(&Config::default());
        let area = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let bar = scene(&shortcuts, area, 1.0);
        let words: Vec<String> = bar
            .iter()
            .flat_map(|s| &s.items)
            .filter_map(|item| match item {
                crate::scene::Item::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect();
        for word in ["H", "J", "K", "L", "focus", "move", "all keys"] {
            assert!(
                words.iter().any(|w| w == word),
                "{word} missing from {words:?}"
            );
        }
        let frame = bar.map(|s| s.frame).unwrap_or_default();
        assert!(frame.x >= 0.0 && frame.max_x() <= 1440.0 && frame.max_y() <= 900.0);
    }
}
