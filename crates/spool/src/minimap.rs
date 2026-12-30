//! The overview: a small map of the whole strip, drawn to scale. One tile per
//! window (stacked windows split their column), the focused one in amber, and
//! a frame around the part that is on screen.
//!
//! Everything is laid out here, in pixels, so a backend only paints rectangles
//! and labels, and all three platforms show the same picture.

use spool_core::{Overview, Point, Rect, Span, WindowId};

/// Space around the map inside the panel; also room for the view frame.
const PADDING: f64 = 14.0;
/// The view frame sits this far outside the tiles it surrounds.
const FRAME_OUTSET: f64 = 4.0;
/// The panel is at most this share of the display wide...
const MAX_WIDTH_SHARE: f64 = 0.8;
/// ...and its tiles at most this tall.
const MAX_TILE_HEIGHT: f64 = 130.0;
/// Space between stacked windows.
const TILE_GAP: f64 = 2.0;
/// Space between columns at minimum, however far the real gap scales down.
const COLUMN_GAP: f64 = 10.0;
/// Narrower tiles get no label.
const MIN_LABEL_WIDTH: f64 = 24.0;
/// Tiles shorter than this show only the app's name, not the window's title.
const MIN_TITLE_HEIGHT: f64 = 32.0;

/// Whether the map takes clicks. A glance after moving around must not swallow
/// a click meant for the window underneath; a map opened on purpose is for
/// picking from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapMode {
    Glance,
    Pinned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Focused,
    OnScreen,
    OffScreen,
}

impl Look {
    pub fn fill(self) -> Rgb {
        match self {
            Look::Focused => FOCUSED,
            Look::OnScreen => ON_SCREEN,
            Look::OffScreen => OFF_SCREEN,
        }
    }

    pub fn text(self) -> Rgb {
        match self {
            Look::Focused => PANEL,
            Look::OnScreen | Look::OffScreen => TEXT,
        }
    }
}

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Each channel as 0.0–1.0, for APIs that take floats.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "AppKit only"))]
    pub fn unit(self) -> [f64; 3] {
        [self.0, self.1, self.2].map(|c| f64::from(c) / 255.0)
    }
}

pub const PANEL: Rgb = Rgb(0x1c, 0x1c, 0x1e);
pub const OFF_SCREEN: Rgb = Rgb(0x3a, 0x3a, 0x3e);
pub const ON_SCREEN: Rgb = Rgb(0x62, 0x62, 0x68);
pub const FOCUSED: Rgb = Rgb(0xf5, 0xb4, 0x3c);
pub const TEXT: Rgb = Rgb(0xf2, 0xf2, 0xf2);
pub const VIEW_FRAME: Rgb = Rgb(0xff, 0xff, 0xff);

#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    /// Panel-local, top-left origin.
    pub rect: Rect,
    /// Empty when the tile is too narrow to hold one.
    pub label: String,
    /// The window's title (a browser's tab), shown under the label; empty
    /// when there's none or the tile is too short for a second line.
    pub title: String,
    pub window: WindowId,
    pub look: Look,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Minimap {
    /// Where the panel goes, in global top-left coordinates.
    pub frame: Rect,
    pub tiles: Vec<Tile>,
    /// The on-screen part of the strip, panel-local: draw as an outline.
    pub view: Rect,
    pub mode: MapMode,
    /// Screen pixels per point, for sizing text and lines when drawing.
    pub scale: f64,
}

impl Minimap {
    /// Lays out the map for a strip, at the bottom of its display. `ui_scale`
    /// is screen pixels per point (2.0 on a 200% Windows display); sizes below
    /// are in points.
    pub fn new(overview: &Overview, mode: MapMode, ui_scale: f64) -> Minimap {
        let k = ui_scale.max(0.5);
        let (padding, outset, gap) = (PADDING * k, FRAME_OUTSET * k, TILE_GAP * k);
        let column_gap = COLUMN_GAP * k;
        let area = overview.area;
        let view = overview.view;
        let columns = &overview.columns;
        let strip_end = columns.last().map_or(0.0, |c| end(c.span));
        // The map covers the whole strip and the view, even when the view
        // hangs past either end.
        let start = view.x.min(0.0);
        let finish = strip_end.max(end(view));
        let length = (finish - start).max(1.0);
        // Columns are drawn to scale, but always at least `column_gap` apart, so
        // the view frame has room to sit between them.
        let gaps =
            column_gap * f64::from(u32::try_from(columns.len().saturating_sub(1)).unwrap_or(0));
        let scale = ((area.width * MAX_WIDTH_SHARE - 2.0 * padding - gaps) / length)
            .max(0.0)
            .min(MAX_TILE_HEIGHT * k / area.height.max(1.0));
        let tile_height = (area.height * scale).max(8.0 * k);
        let ruler = Ruler::new(
            columns.iter().map(|c| c.span),
            start,
            scale,
            padding,
            column_gap,
        );

        let tiles = columns
            .iter()
            .flat_map(|column| {
                let on_screen = overlaps(column.span, view);
                let x = ruler.x(column.span.x);
                let width = (column.span.width * scale).max(1.0);
                let rows = u32::try_from(column.windows.len()).unwrap_or(1).max(1);
                let height = (tile_height - gap * f64::from(rows - 1)) / f64::from(rows);
                (0u32..).zip(&column.windows).map(move |(row, window)| {
                    let look = match (window.focused, on_screen) {
                        (true, _) => Look::Focused,
                        (false, true) => Look::OnScreen,
                        (false, false) => Look::OffScreen,
                    };
                    let label = if width >= MIN_LABEL_WIDTH * k {
                        label(&window.app_name)
                    } else {
                        String::new()
                    };
                    Tile {
                        rect: Rect::new(
                            x,
                            padding + f64::from(row) * (height + gap),
                            width,
                            height,
                        ),
                        label,
                        title: String::new(),
                        window: window.id,
                        look,
                    }
                })
            })
            .collect();

        let size = (ruler.x(finish) + padding, tile_height + 2.0 * padding);
        let frame = Rect::new(
            (area.x + (area.width - size.0) / 2.0).round(),
            (area.max_y() - size.1 - area.height * 0.08).round(),
            size.0.round(),
            size.1.round(),
        );
        let (left, right) = (ruler.x(view.x), ruler.x(end(view)));
        let view = Rect::new(
            left - outset,
            padding - outset,
            right - left + 2.0 * outset,
            tile_height + 2.0 * outset,
        );
        Minimap {
            frame,
            tiles,
            view,
            mode,
            scale: k,
        }
    }

    /// The window whose tile holds a panel-local point.
    pub fn hit(&self, at: Point) -> Option<WindowId> {
        self.tiles
            .iter()
            .find(|tile| tile.rect.contains(at))
            .map(|tile| tile.window)
    }
}

/// Maps strip coordinates to map pixels: to scale inside columns, with each
/// gap between columns widened to at least the minimum.
struct Ruler {
    /// Each column's span, and where its left edge lands on the map.
    marks: Vec<(Span, f64)>,
    start: f64,
    scale: f64,
    padding: f64,
}

impl Ruler {
    fn new(
        spans: impl Iterator<Item = Span>,
        start: f64,
        scale: f64,
        padding: f64,
        min_gap: f64,
    ) -> Ruler {
        let mut marks: Vec<(Span, f64)> = Vec::new();
        for span in spans {
            let x = match marks.last() {
                Some(&(prev, prev_x)) => {
                    prev_x + prev.width * scale + ((span.x - end(prev)) * scale).max(min_gap)
                }
                None => padding + (span.x - start) * scale,
            };
            marks.push((span, x));
        }
        Ruler {
            marks,
            start,
            scale,
            padding,
        }
    }

    fn x(&self, at: f64) -> f64 {
        let s = self.scale;
        // The last column starting at or before `at`.
        match self.marks.iter().rposition(|(span, _)| span.x <= at) {
            None => match self.marks.first() {
                Some(&(span, x)) => x - (span.x - at) * s,
                None => self.padding + (at - self.start) * s,
            },
            Some(i) => {
                let (span, x) = self.marks[i];
                if at <= end(span) {
                    return x + (at - span.x) * s;
                }
                let tile_end = x + span.width * s;
                match self.marks.get(i + 1) {
                    // In a gap: spread over the widened gap.
                    Some(&(next, next_x)) => {
                        let t = (at - end(span)) / (next.x - end(span)).max(f64::EPSILON);
                        tile_end + t * (next_x - tile_end)
                    }
                    None => tile_end + (at - end(span)) * s,
                }
            }
        }
    }
}

fn end(span: Span) -> f64 {
    span.x + span.width
}

fn overlaps(a: Span, b: Span) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x
}

impl Minimap {
    /// Adds each window's title, from `title_of`, to the tiles with room for
    /// a second line.
    pub fn with_titles(mut self, mut title_of: impl FnMut(WindowId) -> Option<String>) -> Minimap {
        let min_height = MIN_TITLE_HEIGHT * self.scale;
        for tile in &mut self.tiles {
            if !tile.label.is_empty() && tile.rect.height >= min_height {
                tile.title = title_of(tile.window)
                    .map(|title| tidy_title(&title, &tile.label))
                    .unwrap_or_default();
            }
        }
        self
    }
}

/// A title without the app's name, which the label already shows:
/// "Inbox - Google Chrome" → "Inbox". Empty when nothing else is left.
pub fn tidy_title(title: &str, app: &str) -> String {
    let title = title.trim();
    let app = app.to_lowercase();
    let names_app = |part: &str| {
        let part = part.trim().to_lowercase();
        !part.is_empty() && (part.contains(&app) || app.contains(&part))
    };
    let cut = [" - ", " — ", " – "]
        .iter()
        .filter_map(|sep| title.rfind(sep).map(|i| (i, sep.len())))
        .max_by_key(|&(i, _)| i)
        .filter(|&(i, len)| names_app(&title[i + len..]));
    let title = cut.map_or(title, |(i, _)| title[..i].trim());
    if names_app(title) && title.len() <= app.len() {
        String::new()
    } else {
        title.to_owned()
    }
}

/// The app's name as people say it: `chrome.exe` → `chrome`.
pub fn label(app_name: &str) -> String {
    let len = app_name.len();
    let name = match app_name.get(len.saturating_sub(4)..) {
        Some(ext) if ext.eq_ignore_ascii_case(".exe") => &app_name[..len - 4],
        _ => app_name,
    };
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use spool_core::{OverviewColumn, OverviewWindow};

    use super::*;

    fn window(id: u64, name: &str, focused: bool) -> OverviewWindow {
        OverviewWindow {
            id: WindowId(id),
            app_name: name.to_owned(),
            focused,
        }
    }

    /// Four columns on a 1000×800 display; the view shows the middle two.
    fn overview() -> Overview {
        let column = |x: f64, windows| OverviewColumn {
            span: Span { x, width: 495.0 },
            windows,
        };
        Overview {
            area: Rect::new(0.0, 0.0, 1000.0, 800.0),
            columns: vec![
                column(0.0, vec![window(1, "Slack", false)]),
                column(
                    505.0,
                    vec![window(2, "Terminal", true), window(3, "chrome.exe", false)],
                ),
                column(1010.0, vec![window(4, "Notes", false)]),
                column(1515.0, vec![window(5, "Mail", false)]),
            ],
            view: Span {
                x: 505.0,
                width: 1000.0,
            },
        }
    }

    #[test]
    fn the_map_shows_every_window_and_marks_what_is_on_screen() {
        let map = Minimap::new(&overview(), MapMode::Pinned, 1.0);
        let looks: Vec<(u64, Look)> = map.tiles.iter().map(|t| (t.window.0, t.look)).collect();
        assert_eq!(
            looks,
            [
                (1, Look::OffScreen),
                (2, Look::Focused),
                (3, Look::OnScreen),
                (4, Look::OnScreen),
                (5, Look::OffScreen),
            ]
        );
        // Stacked windows share their column, one above the other.
        let (top, bottom) = (map.tiles[1].rect, map.tiles[2].rect);
        assert_eq!(top.x, bottom.x);
        assert!(top.max_y() < bottom.y);
        assert_eq!(map.tiles[2].label, "chrome");
        // The view frame surrounds exactly the on-screen tiles.
        assert!(map.view.x < map.tiles[1].rect.x);
        assert!(map.view.max_x() > map.tiles[3].rect.max_x());
        assert!(map.view.max_x() < map.tiles[4].rect.x);
    }

    #[test]
    fn titles_show_without_the_app_name_where_there_is_room() {
        let titles = HashMap::from([
            (1, "general | Acme - Slack"),
            (2, "~/codes/spool"),
            (3, "Inbox (3) - Google Chrome"),
            (4, "Notes"),
        ]);
        let map = Minimap::new(&overview(), MapMode::Pinned, 1.0)
            .with_titles(|id| titles.get(&id.0).map(|t| (*t).to_owned()));
        let shown: Vec<&str> = map.tiles.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            shown,
            ["general | Acme", "~/codes/spool", "Inbox (3)", "", ""],
            "the app's own name is dropped; no title, no line"
        );

        // A dash inside the title stays.
        assert_eq!(tidy_title("Rust - the book", "Safari"), "Rust - the book");

        // On a narrow display the tiles are too small for a second line:
        // titles aren't even asked for.
        let narrow = Overview {
            area: Rect::new(0.0, 0.0, 150.0, 800.0),
            ..overview()
        };
        let mut asked = 0;
        let map = Minimap::new(&narrow, MapMode::Pinned, 1.0).with_titles(|_| {
            asked += 1;
            Some("title".to_owned())
        });
        assert!(map.tiles.iter().all(|t| t.rect.height < MIN_TITLE_HEIGHT));
        assert_eq!(asked, 0);
    }

    #[test]
    fn the_map_fits_its_display_and_sits_at_the_bottom() {
        let map = Minimap::new(&overview(), MapMode::Glance, 1.0);
        assert!(map.frame.width <= 800.0 + 1.0, "{:?}", map.frame);
        assert!(map.frame.x >= 0.0 && map.frame.max_x() <= 1000.0);
        assert!(map.frame.y > 400.0 && map.frame.max_y() < 800.0);
        let inside = |r: Rect| r.x >= 0.0 && r.max_x() <= map.frame.width;
        assert!(map.tiles.iter().all(|t| inside(t.rect)) && inside(map.view));
    }

    #[test]
    fn a_high_dpi_display_gets_a_bigger_map() {
        let mut big = overview();
        big.area = Rect::new(0.0, 0.0, 2000.0, 1600.0);
        let plain = Minimap::new(&big, MapMode::Glance, 1.0);
        let scaled = Minimap::new(&big, MapMode::Glance, 2.0);
        assert!(scaled.frame.height > 1.8 * plain.frame.height);
    }

    #[test]
    fn clicking_a_tile_picks_its_window() {
        let map = Minimap::new(&overview(), MapMode::Pinned, 1.0);
        let centre = |i: usize| map.tiles[i].rect.center();
        assert_eq!(map.hit(centre(4)), Some(WindowId(5)));
        assert_eq!(map.hit(centre(2)), Some(WindowId(3)));
        assert_eq!(
            map.hit(Point::new(1.0, 1.0)),
            None,
            "the padding picks nothing"
        );
    }
}
