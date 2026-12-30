//! The shortcut sheet (`ctrl+alt+/`): every key Spool knows, in sections of
//! keycaps. Typing turns it into a search over the commands, and Enter runs
//! the chosen one, so a key never has to be remembered to be used.
//!
//! Layout only: [`sheet`] and [`search`] build [`Scene`]s; the app layer
//! holds the keys while the sheet is open and feeds them to [`Sheet::key`].

use spool_core::{Key, Rect, Section};

use crate::minimap::{Align, BACKDROP, HINT, Rgb, Rgba, TEXT};
use crate::scene::{Clicks, Lines, Scene, Weight, text_width};
use crate::switcher::{Edit, command, typed};
use crate::ui::{Group, Run, Shortcut, Shortcuts, modifier_caps};

/// The most matches the search list shows.
const ROWS: usize = 8;

/// A group's colour: its dot on the sheet and in the search list.
pub fn tint(group: Group) -> Rgb {
    match group {
        Group::Section(Section::Navigate) => Rgb(0x0a, 0x84, 0xff),
        Group::Section(Section::Arrange) => Rgb(0xff, 0x9f, 0x0a),
        Group::Section(Section::Window) => Rgb(0xff, 0x45, 0x3a),
        Group::Section(Section::Resize) => Rgb(0xbf, 0x5a, 0xf2),
        Group::Apps => Rgb(0xff, 0xd6, 0x0a),
        Group::Section(Section::Spool) => Rgb(0x98, 0x98, 0x9d),
    }
}

const WHITE: Rgb = Rgb(0xff, 0xff, 0xff);

/// What a key press did to the sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Redraw.
    Changed,
    /// Close the sheet and run this.
    Run(Run),
    Close,
    Ignored,
}

/// One runnable shortcut, as the search offers it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Hit {
    group: Group,
    description: String,
    /// The whole combo's keycaps.
    caps: Vec<String>,
    /// Lowercased words to match against.
    haystack: String,
    run: Run,
}

/// The open sheet: browsing while nothing is typed, searching after.
#[derive(Clone, Debug)]
pub struct Sheet {
    shortcuts: Shortcuts,
    hits: Vec<Hit>,
    query: String,
    /// Indexes into `hits`, best first.
    matches: Vec<usize>,
    selected: usize,
    /// The first-run welcome: an introduction above the keys.
    pub welcome: bool,
}

impl Sheet {
    pub fn new(shortcuts: Shortcuts, welcome: bool) -> Sheet {
        let hits: Vec<Hit> = shortcuts
            .groups
            .iter()
            .flat_map(|(group, list)| list.iter().map(move |s| (*group, s)))
            .filter_map(|(group, s): (Group, &Shortcut)| {
                let run = s.run.clone()?;
                let keys: Vec<&str> = s.keys.iter().map(|k| k.text.as_str()).collect();
                Some(Hit {
                    group,
                    description: s.description.clone(),
                    caps: s.keys.first().map(|k| k.full.clone()).unwrap_or_default(),
                    haystack: format!("{} {} {}", s.description, group.title(), keys.join(" "))
                        .to_lowercase(),
                    run,
                })
            })
            .collect();
        Sheet {
            shortcuts,
            hits,
            query: String::new(),
            matches: Vec::new(),
            selected: 0,
            welcome,
        }
    }

    pub fn searching(&self) -> bool {
        !self.query.is_empty()
    }

    pub fn key(&mut self, key: Key) -> Outcome {
        if let Some(c) = typed(key) {
            self.query.push(c);
            self.rematch();
            return Outcome::Changed;
        }
        // Browsing, nothing is chosen: only Esc does anything.
        let shown = if self.searching() {
            self.matches.len().min(ROWS)
        } else {
            0
        };
        match command(key) {
            Some(Edit::Erase) if self.query.pop().is_some() => {
                self.rematch();
                Outcome::Changed
            }
            Some(Edit::Down) if shown > 0 => {
                self.selected = (self.selected + 1) % shown;
                Outcome::Changed
            }
            Some(Edit::Up) if shown > 0 => {
                self.selected = (self.selected + shown - 1) % shown;
                Outcome::Changed
            }
            Some(Edit::Go) if shown > 0 => self
                .matches
                .get(self.selected)
                .and_then(|&i| self.hits.get(i))
                .map_or(Outcome::Ignored, |hit| Outcome::Run(hit.run.clone())),
            Some(Edit::Close) => Outcome::Close,
            _ => Outcome::Ignored,
        }
    }

    fn rematch(&mut self) {
        let terms: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut scored: Vec<(u32, usize)> = self
            .hits
            .iter()
            .enumerate()
            .filter_map(|(i, hit)| score(&terms, &hit.haystack).map(|s| (s, i)))
            .collect();
        // Stable: equal scores keep the sheet's order.
        scored.sort_by_key(|&(s, _)| s);
        self.matches = scored.into_iter().map(|(_, i)| i).collect();
        self.selected = 0;
    }

    /// The sheet or, while typing, the search list, on the display `area`.
    pub fn scene(&self, area: Rect, k: f64) -> Scene {
        if self.searching() {
            self.search(area, k)
        } else {
            sheet(&self.shortcuts, area, k, self.welcome)
        }
    }

    fn search(&self, area: Rect, k: f64) -> Scene {
        let (pad, field, row, footer) = (20.0 * k, 54.0 * k, 44.0 * k, 34.0 * k);
        let width = (680.0 * k).min(area.width * 0.9);
        let rows = self.matches.len().clamp(1, ROWS);
        let height = field + 1.0 + 8.0 * k + count(rows) * row + 8.0 * k + footer;
        let frame = Rect::new(
            area.x + (area.width - width) / 2.0,
            area.y + area.height * 0.16,
            width,
            height,
        );
        let mut scene = Scene::new(frame, 16.0 * k, Clicks::Take, k);
        let one = Lines::One;
        let strong = Rgba::new(TEXT, 1.0);
        let faint = Rgba::new(TEXT, 0.55);
        scene.text(
            Rect::new(pad, 0.0, width - 2.0 * pad - 90.0 * k, field),
            self.query.clone(),
            17.0 * k,
            Weight::Regular,
            strong,
            BACKDROP,
            Align::Left,
            one,
        );
        let shown = format!("{} of {}", self.matches.len(), self.hits.len());
        scene.text(
            Rect::new(width - pad - 90.0 * k, 0.0, 90.0 * k, field),
            shown,
            11.0 * k,
            Weight::Regular,
            faint,
            BACKDROP,
            Align::Right,
            one,
        );
        scene.shape(
            Rect::new(0.0, field, width, 1.0),
            Rgba::new(WHITE, 0.10),
            BACKDROP,
            0.0,
        );
        let top = field + 1.0 + 8.0 * k;
        if self.matches.is_empty() {
            scene.text(
                Rect::new(pad, top, width - 2.0 * pad, row),
                "No command matches",
                13.0 * k,
                Weight::Regular,
                faint,
                BACKDROP,
                Align::Center,
                one,
            );
        }
        let hits = self.matches.iter().filter_map(|&i| self.hits.get(i));
        for (n, hit) in hits.take(ROWS).enumerate() {
            let y = top + count(n) * row;
            let under = if n == self.selected {
                let band = Rect::new(8.0 * k, y + 2.0 * k, width - 16.0 * k, row - 4.0 * k);
                scene.shape(band, Rgba::new(WHITE, 0.12), BACKDROP, 9.0 * k)
            } else {
                BACKDROP
            };
            let dot = 8.0 * k;
            let dot_rect = Rect::new(pad, y + (row - dot) / 2.0, dot, dot);
            scene.shape(dot_rect, Rgba::new(tint(hit.group), 1.0), under, dot / 2.0);
            let caps_width = caps_width(&hit.caps, k);
            let caps_x = width - pad - caps_width;
            keycaps(
                &mut scene,
                &hit.caps,
                caps_x,
                y + (row - cap_height(k)) / 2.0,
                k,
                under,
            );
            let section_w = 92.0 * k;
            let section_x = caps_x - 14.0 * k - section_w;
            scene.text(
                Rect::new(section_x, y, section_w, row),
                hit.group.title(),
                11.0 * k,
                Weight::Regular,
                faint,
                under,
                Align::Right,
                one,
            );
            let text_x = pad + dot + 12.0 * k;
            scene.text(
                Rect::new(text_x, y, section_x - 10.0 * k - text_x, row),
                hit.description.clone(),
                13.0 * k,
                Weight::Regular,
                strong,
                under,
                Align::Left,
                one,
            );
        }
        scene.text(
            Rect::new(pad, height - footer, width - 2.0 * pad, footer - 6.0 * k),
            "↑ ↓ choose · Enter run it now · Backspace back to all keys · Esc close",
            11.0 * k,
            Weight::Regular,
            HINT,
            BACKDROP,
            Align::Center,
            one,
        );
        scene
    }
}

/// Lower is better; `None` when a term doesn't match. Each term has to be in
/// the haystack: best at the start of the description, then at the start of
/// a word, then anywhere.
fn score(terms: &[String], haystack: &str) -> Option<u32> {
    terms.iter().try_fold(0, |total, term| {
        let s = if haystack.starts_with(term.as_str()) {
            0
        } else if haystack
            .match_indices(term.as_str())
            .any(|(i, _)| !haystack[..i].ends_with(char::is_alphanumeric))
        {
            1
        } else if haystack.contains(term.as_str()) {
            2
        } else {
            return None;
        };
        Some(total + s)
    })
}

fn count(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

fn cap_height(k: f64) -> f64 {
    22.0 * k
}

fn cap_width(label: &str, k: f64) -> f64 {
    let h = cap_height(k);
    match label.chars().count() {
        0 | 1 => h,
        _ => (text_width(label, 11.0 * k) + 12.0 * k).max(h),
    }
}

/// How wide a row of keycaps is.
pub fn caps_width(caps: &[String], k: f64) -> f64 {
    let gap = 4.0 * k;
    let n = count(caps.len().saturating_sub(1));
    caps.iter().map(|c| cap_width(c, k)).sum::<f64>() + n * gap
}

/// Keycaps left to right from (`x`, `y`); returns where they end.
pub fn keycaps(scene: &mut Scene, caps: &[String], x: f64, y: f64, k: f64, under: Rgb) -> f64 {
    let (h, gap) = (cap_height(k), 4.0 * k);
    caps.iter().fold(x, |x, cap| {
        let w = cap_width(cap, k);
        let rect = Rect::new(x, y, w, h);
        let chip = scene.shape(rect, Rgba::new(WHITE, 0.13), under, 5.0 * k);
        scene.text(
            rect,
            cap.clone(),
            11.5 * k,
            Weight::Medium,
            Rgba::new(TEXT, 1.0),
            chip,
            Align::Center,
            Lines::One,
        );
        x + w + gap
    }) - gap
}

/// Rows each group takes on the sheet: its title, then one per shortcut.
fn group_height(n: usize, title: f64, row: f64) -> f64 {
    title + count(n) * row
}

/// Splits the groups, in order, into three columns as evenly as possible.
fn columns(heights: &[f64], gap: f64) -> Vec<std::ops::Range<usize>> {
    let n = heights.len();
    let height = |r: &std::ops::Range<usize>| {
        heights[r.clone()].iter().sum::<f64>() + count(r.len().saturating_sub(1)) * gap
    };
    let mut best: Option<(f64, Vec<std::ops::Range<usize>>)> = None;
    for a in 0..=n {
        for b in a..=n {
            let split = vec![0..a, a..b, b..n];
            let tallest = split.iter().map(height).fold(0.0, f64::max);
            if best.as_ref().is_none_or(|(t, _)| tallest < *t - 0.5) {
                best = Some((tallest, split));
            }
        }
    }
    best.map(|(_, split)| split).unwrap_or_default()
}

/// Every shortcut in three columns of sections, keys as keycaps.
pub fn sheet(shortcuts: &Shortcuts, area: Rect, k: f64, welcome: bool) -> Scene {
    let (pad, header, col_gap, group_gap) = (24.0 * k, 44.0 * k, 28.0 * k, 14.0 * k);
    let intro = if welcome { 66.0 * k } else { 0.0 };
    let (mut row, mut title) = (26.0 * k, 30.0 * k);
    let heights = |row: f64, title: f64| -> Vec<f64> {
        shortcuts
            .groups
            .iter()
            .map(|(_, list)| group_height(list.len(), title, row))
            .collect()
    };
    let split = columns(&heights(row, title), group_gap);
    let tallest = |row: f64, title: f64| {
        let h = heights(row, title);
        split
            .iter()
            .map(|r| {
                h[r.clone()].iter().sum::<f64>() + count(r.len().saturating_sub(1)) * group_gap
            })
            .fold(0.0, f64::max)
    };
    // A short screen squeezes the rows, never below three quarters.
    let room = area.height * 0.94 - 2.0 * pad - header - intro;
    let needed = tallest(row, title);
    if needed > room {
        let squeeze = (room / needed).max(0.75);
        row *= squeeze;
        title *= squeeze;
    }
    let width = (1320.0 * k).min(area.width * 0.94);
    let col_w = (width - 2.0 * pad - 2.0 * col_gap) / 3.0;
    let keys_w = shortcuts
        .groups
        .iter()
        .flat_map(|(_, list)| list)
        .filter_map(|s| s.keys.first())
        .map(|keys| caps_width(&keys.caps, k))
        .fold(0.0, f64::max)
        .min(col_w * 0.42);
    let height = 2.0 * pad + header + intro + tallest(row, title);
    let frame = Rect::new(
        area.x + (area.width - width) / 2.0,
        area.y + (area.height - height) / 2.0,
        width,
        height,
    );
    let mut scene = Scene::new(frame, 20.0 * k, Clicks::Take, k);
    let strong = Rgba::new(TEXT, 1.0);
    let one = Lines::One;

    // Header: "Hold ⌃ ⌥ and press", and how to search on the right.
    let y = pad + (header - cap_height(k)) / 2.0 - 8.0 * k;
    let words = |scene: &mut Scene, x: f64, text: &str| {
        // A little slack: AppKit pads its text fields.
        let w = text_width(text, 13.0 * k) + 6.0 * k;
        let rect = Rect::new(x, y, w, cap_height(k));
        scene.text(
            rect,
            text,
            13.0 * k,
            Weight::Medium,
            strong,
            BACKDROP,
            Align::Left,
            one,
        );
        x + w
    };
    let common: Vec<String> = modifier_caps(shortcuts.common).collect();
    if common.is_empty() {
        words(&mut scene, pad, "Shortcuts");
    } else {
        let x = words(&mut scene, pad, "Hold") + 8.0 * k;
        let x = keycaps(&mut scene, &common, x, y, k, BACKDROP) + 8.0 * k;
        words(&mut scene, x, "and press");
    }
    let hint_w = 320.0 * k;
    scene.text(
        Rect::new(width - pad - hint_w, y, hint_w, cap_height(k)),
        "type to search · esc to close",
        11.0 * k,
        Weight::Regular,
        HINT,
        BACKDROP,
        Align::Right,
        one,
    );
    if welcome {
        let top = pad + header - 6.0 * k;
        scene.text(
            Rect::new(pad, top, width - 2.0 * pad, 24.0 * k),
            "Welcome to Spool",
            18.0 * k,
            Weight::Semibold,
            strong,
            BACKDROP,
            Align::Left,
            one,
        );
        scene.text(
            Rect::new(pad, top + 24.0 * k, width - 2.0 * pad, 34.0 * k),
            "Your windows now sit side by side in a strip that scrolls; new ones open next to \
             the focused one. Pause and quit are in the menu bar / tray icon too.",
            12.5 * k,
            Weight::Regular,
            Rgba::new(TEXT, 0.75),
            BACKDROP,
            Align::Left,
            Lines::Two,
        );
    }

    let top = pad + header + intro;
    for (c, range) in (0u32..).zip(&split) {
        let x = pad + f64::from(c) * (col_w + col_gap);
        let mut y = top;
        for (group, list) in shortcuts.groups.get(range.clone()).unwrap_or_default() {
            let dot = 8.0 * k;
            let dot_rect = Rect::new(x, y + (title - dot) / 2.0, dot, dot);
            scene.shape(dot_rect, Rgba::new(tint(*group), 1.0), BACKDROP, dot / 2.0);
            scene.text(
                Rect::new(x + dot + 8.0 * k, y, col_w - dot - 8.0 * k, title),
                group.title(),
                13.0 * k,
                Weight::Semibold,
                strong,
                BACKDROP,
                Align::Left,
                one,
            );
            y += title;
            for shortcut in list {
                let cap_y = y + (row - cap_height(k)) / 2.0;
                // The best key, then others while they fit.
                let mut end = x;
                for (i, keys) in shortcut.keys.iter().enumerate() {
                    let start = if i == 0 { x } else { end + 10.0 * k };
                    if i > 0 && start + caps_width(&keys.caps, k) > x + keys_w {
                        break;
                    }
                    end = keycaps(&mut scene, &keys.caps, start, cap_y, k, BACKDROP);
                }
                let text_x = x + keys_w + 12.0 * k;
                scene.text(
                    Rect::new(text_x, y, x + col_w - text_x, row),
                    shortcut.description.clone(),
                    12.5 * k,
                    Weight::Regular,
                    Rgba::new(TEXT, 0.85),
                    BACKDROP,
                    Align::Left,
                    one,
                );
                y += row;
            }
            y += group_gap;
        }
    }
    scene
}

#[cfg(test)]
mod tests {
    use spool_core::{Command, Config};

    use super::*;
    use crate::scene::Item;

    fn screen() -> Rect {
        Rect::new(0.0, 0.0, 1600.0, 1000.0)
    }

    fn texts(scene: &Scene) -> Vec<&str> {
        scene
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_sheet_shows_every_section_in_three_columns_on_screen() {
        let shortcuts = Shortcuts::new(&Config::default());
        let scene = sheet(&shortcuts, screen(), 1.0, false);
        let words = texts(&scene);
        for title in ["Move around", "Rearrange", "Resize", "Windows", "Spool"] {
            assert!(words.contains(&title), "{title} missing");
        }
        assert!(words.contains(&"focus the column on the left"));
        assert!(words.contains(&"H"), "keys are keycaps");
        let f = scene.frame;
        assert!(f.x >= 0.0 && f.max_x() <= 1600.0 && f.y >= 0.0 && f.max_y() <= 1000.0);
        let lefts: std::collections::BTreeSet<i64> = scene
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text(t) if t.weight == Weight::Semibold => Some(t.rect.x.round() as i64),
                _ => None,
            })
            .collect();
        assert_eq!(lefts.len(), 3, "section titles start three columns");
    }

    #[test]
    fn a_short_screen_squeezes_the_sheet_to_fit() {
        let shortcuts = Shortcuts::new(&Config::default());
        let small = Rect::new(0.0, 0.0, 1280.0, 640.0);
        let scene = sheet(&shortcuts, small, 1.0, true);
        assert!(scene.frame.height <= 640.0, "{:?}", scene.frame);
    }

    #[test]
    fn typing_searches_and_enter_runs_the_best_match() {
        let mut sheet = Sheet::new(Shortcuts::new(&Config::default()), false);
        for key in [Key::W, Key::I, Key::D] {
            assert_eq!(sheet.key(key), Outcome::Changed);
        }
        assert!(sheet.searching());
        let scene = sheet.scene(screen(), 1.0);
        assert!(
            texts(&scene).iter().any(|t| t.contains("width")),
            "{:?}",
            texts(&scene)
        );
        assert!(
            !texts(&scene).contains(&"Move around"),
            "the sheet gave way to the list"
        );
        sheet.key(Key::Down);
        let picked = sheet.key(Key::Return);
        assert!(
            matches!(picked, Outcome::Run(Run::Command(c)) if c.description().contains("width")),
            "{picked:?}"
        );
    }

    #[test]
    fn erasing_the_search_goes_back_to_every_key() {
        let mut sheet = Sheet::new(Shortcuts::new(&Config::default()), false);
        sheet.key(Key::Q);
        assert_eq!(
            sheet.key(Key::Return),
            Outcome::Run(Run::Command(Command::Quit))
        );
        sheet.key(Key::Backspace);
        assert!(!sheet.searching());
        assert_eq!(
            sheet.key(Key::Return),
            Outcome::Ignored,
            "nothing chosen yet"
        );
        assert_eq!(sheet.key(Key::Escape), Outcome::Close);
    }

    #[test]
    fn three_columns_balance_their_heights() {
        let split = columns(&[10.0, 4.0, 4.0, 3.0, 3.0, 2.0], 0.0);
        assert_eq!(split, vec![0..1, 1..3, 3..6]);
    }
}
