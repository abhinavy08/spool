//! The quick switcher: type part of an app's name or a window's title, pick
//! with the arrows, Enter to go there. Pure state and text; the app layer
//! holds the keys while it's open and draws the text in the overlay panel.

use spool_core::{Key, WindowId, WindowPlace};

/// The most matches shown at once.
const ROWS: usize = 8;
/// Titles are cut to this many characters.
const TITLE_CHARS: usize = 48;
/// App names are padded (or cut) to this many characters.
const APP_CHARS: usize = 16;

/// One window the switcher can go to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub window: WindowId,
    /// The app's name as people know it.
    pub app: String,
    pub title: String,
    pub place: WindowPlace,
}

/// What a key press did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The query or the choice changed: redraw.
    Changed,
    /// Go to this window and close.
    Go(WindowId),
    Close,
    /// A key the switcher has no use for.
    Ignored,
}

#[derive(Clone, Debug)]
pub struct Switcher {
    entries: Vec<Entry>,
    query: String,
    /// Indexes into `entries`, best match first.
    matches: Vec<usize>,
    selected: usize,
}

impl Switcher {
    /// `entries` in the order to offer them when nothing is typed yet.
    pub fn new(entries: Vec<Entry>) -> Switcher {
        let matches = (0..entries.len()).collect();
        Switcher {
            entries,
            query: String::new(),
            matches,
            selected: 0,
        }
    }

    /// The keys the switcher needs while open (no modifiers).
    pub fn keys() -> impl Iterator<Item = Key> {
        Key::ALL
            .iter()
            .copied()
            .filter(|&k| typed(k).is_some() || command(k).is_some())
    }

    pub fn key(&mut self, key: Key) -> Outcome {
        if let Some(c) = typed(key) {
            self.query.push(c);
            self.rematch();
            return Outcome::Changed;
        }
        match command(key) {
            Some(Edit::Erase) => {
                if self.query.pop().is_none() {
                    return Outcome::Ignored;
                }
                self.rematch();
                Outcome::Changed
            }
            Some(Edit::Down) => {
                let shown = self.matches.len().min(ROWS);
                if shown > 0 {
                    self.selected = (self.selected + 1) % shown;
                }
                Outcome::Changed
            }
            Some(Edit::Up) => {
                let shown = self.matches.len().min(ROWS);
                if shown > 0 {
                    self.selected = (self.selected + shown - 1) % shown;
                }
                Outcome::Changed
            }
            Some(Edit::Go) => self
                .matches
                .get(self.selected)
                .and_then(|&i| self.entries.get(i))
                .map_or(Outcome::Close, |e| Outcome::Go(e.window)),
            Some(Edit::Close) => Outcome::Close,
            None => Outcome::Ignored,
        }
    }

    fn rematch(&mut self) {
        let terms: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut scored: Vec<(u32, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| score(&terms, e).map(|s| (s, i)))
            .collect();
        // Stable: equal scores keep the offered order (recent first).
        scored.sort_by_key(|&(s, _)| s);
        self.matches = scored.into_iter().map(|(_, i)| i).collect();
        self.selected = 0;
    }

    /// The panel's text.
    pub fn text(&self) -> String {
        let mut lines = vec![format!("Go to  {}▏", self.query), String::new()];
        let rows = self
            .matches
            .iter()
            .take(ROWS)
            .filter_map(|&i| self.entries.get(i))
            .enumerate()
            .map(|(n, e)| {
                let marker = if n == self.selected { '›' } else { ' ' };
                let place = match e.place {
                    WindowPlace::Strip => "",
                    WindowPlace::OtherWorkspace => "  (other workspace)",
                    WindowPlace::Floating => "  (floating)",
                };
                let app = cut(&e.app, APP_CHARS);
                let title = cut(&e.title, TITLE_CHARS);
                format!("{marker} {app:<APP_CHARS$}  {title}{place}")
                    .trim_end()
                    .to_owned()
            });
        lines.extend(rows);
        if self.matches.is_empty() {
            lines.push("  no window matches".to_owned());
        } else if self.matches.len() > ROWS {
            lines.push(format!("  … {} more", self.matches.len() - ROWS));
        }
        lines.push(String::new());
        lines.push("↑↓ choose · Enter go · Esc close".to_owned());
        lines.join("\n")
    }
}

pub enum Edit {
    Erase,
    Up,
    Down,
    Go,
    Close,
}

/// The character a key types into a search field, if any.
pub fn typed(key: Key) -> Option<char> {
    let name = key.name();
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '/') => Some(c),
        _ if key == Key::Space => Some(' '),
        _ => None,
    }
}

/// What a key does to a search field, if it edits rather than types.
pub fn command(key: Key) -> Option<Edit> {
    match key {
        Key::Backspace | Key::Delete => Some(Edit::Erase),
        Key::Up => Some(Edit::Up),
        Key::Down | Key::Tab => Some(Edit::Down),
        Key::Return => Some(Edit::Go),
        Key::Escape => Some(Edit::Close),
        _ => None,
    }
}

/// Lower is better; `None` when a term doesn't match. Each term (space
/// separated) has to match the app name or the title: best as the start of
/// the app's name, then the start of a word, then anywhere, then as letters
/// in order ("ghty" finds Ghostty).
fn score(terms: &[String], entry: &Entry) -> Option<u32> {
    let app = entry.app.to_lowercase();
    let haystack = format!("{app} {}", entry.title.to_lowercase());
    terms.iter().try_fold(0, |total, term| {
        let s = if app.starts_with(term.as_str()) {
            0
        } else if haystack
            .match_indices(term.as_str())
            .any(|(i, _)| i == 0 || !haystack[..i].ends_with(char::is_alphanumeric))
        {
            1
        } else if haystack.contains(term.as_str()) {
            2
        } else {
            3 + in_order(term, &haystack)?
        };
        Some(total + s)
    })
}

/// How spread out `term`'s letters are in `text` (0 = together), or `None`
/// when they aren't all there in order.
fn in_order(term: &str, text: &str) -> Option<u32> {
    let mut rest = text.chars();
    term.chars()
        .try_fold(0u32, |gaps, c| {
            // Consumes up to and including the match, so letters go in order.
            let skipped = rest.position(|t| t == c)?;
            Some(gaps.saturating_add(u32::try_from(skipped).unwrap_or(u32::MAX)))
        })
        .map(|gaps| gaps.min(50))
}

fn cut(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_owned();
    }
    let kept: String = text.chars().take(chars.saturating_sub(1)).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, app: &str, title: &str) -> Entry {
        Entry {
            window: WindowId(id),
            app: app.to_owned(),
            title: title.to_owned(),
            place: WindowPlace::Strip,
        }
    }

    fn type_in(s: &mut Switcher, text: &str) {
        for c in text.chars() {
            let key = if c == ' ' {
                Key::Space
            } else {
                c.to_string()
                    .parse()
                    .unwrap_or_else(|_| unreachable!("a key"))
            };
            assert_eq!(s.key(key), Outcome::Changed);
        }
    }

    fn switcher() -> Switcher {
        Switcher::new(vec![
            entry(1, "Brave Browser", "Slack pricing - Brave"),
            entry(2, "Ghostty", "~/codes/spool"),
            entry(3, "Slack", "general - Team"),
            entry(4, "Finder", "Downloads"),
        ])
    }

    #[test]
    fn enter_with_nothing_typed_goes_to_the_first_offered_window() {
        let mut s = switcher();
        assert_eq!(s.key(Key::Return), Outcome::Go(WindowId(1)));
    }

    #[test]
    fn an_apps_name_beats_a_title_that_mentions_it() {
        let mut s = switcher();
        type_in(&mut s, "sla");
        assert_eq!(s.key(Key::Return), Outcome::Go(WindowId(3)));
        // Both still listed: the Brave tab about Slack is second.
        assert!(s.text().contains("Slack pricing"));
    }

    #[test]
    fn titles_scattered_letters_and_several_words_all_match() {
        let mut s = switcher();
        type_in(&mut s, "downl");
        assert_eq!(s.key(Key::Return), Outcome::Go(WindowId(4)));

        let mut s = switcher();
        type_in(&mut s, "ghty");
        assert_eq!(s.key(Key::Return), Outcome::Go(WindowId(2)));

        let mut s = switcher();
        type_in(&mut s, "brave pric");
        assert_eq!(s.key(Key::Return), Outcome::Go(WindowId(1)));
    }

    #[test]
    fn arrows_choose_backspace_widens_and_esc_closes() {
        let mut s = switcher();
        type_in(&mut s, "zzz");
        assert!(s.text().contains("no window matches"));
        assert_eq!(s.key(Key::Return), Outcome::Close);
        for _ in 0..3 {
            assert_eq!(s.key(Key::Backspace), Outcome::Changed);
        }
        assert_eq!(s.key(Key::Backspace), Outcome::Ignored);
        s.key(Key::Down);
        s.key(Key::Down);
        assert_eq!(s.key(Key::Return), Outcome::Go(WindowId(3)));
        s.key(Key::Up);
        s.key(Key::Up);
        s.key(Key::Up);
        assert_eq!(s.key(Key::Return), Outcome::Go(WindowId(4)), "wraps around");
        assert_eq!(s.key(Key::Escape), Outcome::Close);
    }
}
