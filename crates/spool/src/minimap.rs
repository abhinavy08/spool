//! The overview, in two forms. Opened on purpose (`ctrl+opt+o`) it is a
//! panel at the bottom of the screen: the whole strip to scale, one tile per
//! window (stacked windows split their column) with the app's icon, name and
//! window title, the focused window ringed and the on-screen part lit behind.
//! As a glance after moving around it is a pill at the top: one icon per
//! window, sized by its column, a bar under what is on screen and the focused
//! window's name below.
//!
//! Everything is laid out here, in pixels, so a backend only paints rounded
//! rectangles, icons and text, and all three platforms show the same picture.

use spool_core::{Overview, Rect, Span, WindowId};

use crate::scene::{Clicks, Lines, Scene, Weight};

// The panel, in points.
/// Space around the tiles inside the panel.
const PADDING: f64 = 16.0;
/// The lit on-screen area reaches this far past the tiles it holds.
const LENS_OUTSET: f64 = 6.0;
/// The panel is at most this share of the display wide...
const MAX_WIDTH_SHARE: f64 = 0.8;
/// ...and its tiles at most this tall.
const MAX_TILE_HEIGHT: f64 = 120.0;
/// Space between stacked windows.
const TILE_GAP: f64 = 4.0;
/// Space between columns at minimum, however far the real gap scales down.
const COLUMN_GAP: f64 = 8.0;
/// Space inside a tile around its icon and text.
const TILE_PAD: f64 = 8.0;
const ICON: f64 = 20.0;
/// The row holding the icon and the app's name.
const NAME_LINE: f64 = 20.0;
const TITLE_LINE: f64 = 14.0;
const LINE_GAP: f64 = 4.0;
/// A name narrower than this isn't drawn.
const MIN_LABEL_WIDTH: f64 = 24.0;
const FOOTER: f64 = 16.0;
const FOOTER_GAP: f64 = 14.0;
/// Room for the footer's two hints, however short the strip.
const MIN_PANEL_WIDTH: f64 = 380.0;
const PANEL_RADIUS: f64 = 20.0;
const TILE_RADIUS: f64 = 9.0;
const PANEL_HINT: &str = "click a window to go · esc to close";

// The pill, in points.
/// One screen's width of strip.
const PILL_SCREEN: f64 = 72.0;
/// Every window gets at least this much, so its icon fits.
const PILL_PER_WINDOW: f64 = 30.0;
const PILL_TILE_HEIGHT: f64 = 30.0;
const PILL_COLUMN_GAP: f64 = 6.0;
const PILL_TILE_GAP: f64 = 3.0;
const PILL_PAD_X: f64 = 12.0;
const PILL_PAD_TOP: f64 = 9.0;
const PILL_BAR: f64 = 3.0;
const PILL_BAR_GAP: f64 = 4.0;
const PILL_ICON: f64 = 18.0;
const CAPTION: f64 = 16.0;
const CAPTION_GAP: f64 = 6.0;
/// Room for the focused window's name and title, however short the strip.
const MIN_PILL_WIDTH: f64 = 320.0;
const PILL_RADIUS: f64 = 18.0;
/// Below the top of the usable area.
const PILL_TOP: f64 = 12.0;

/// Whether the map takes clicks, and which form it takes. A glance after
/// moving around must not swallow a click meant for the window underneath; a
/// map opened on purpose is for picking from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapMode {
    /// The pill at the top; clicks pass through.
    Glance,
    /// The panel at the bottom; a click picks a window.
    Pinned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Focused,
    OnScreen,
    OffScreen,
}

impl Look {
    pub fn fill(self) -> Rgba {
        match self {
            Look::Focused => Rgba::new(WHITE, 0.20),
            Look::OnScreen => Rgba::new(WHITE, 0.11),
            Look::OffScreen => Rgba::new(WHITE, 0.06),
        }
    }

    /// The app's name; a window's title is drawn fainter, at [`TITLE_ALPHA`]
    /// of this.
    pub fn text(self) -> Rgba {
        match self {
            Look::OffScreen => Rgba::new(TEXT, 0.62),
            Look::Focused | Look::OnScreen => Rgba::new(TEXT, 1.0),
        }
    }

    /// The ring around the focused window.
    pub fn ring(self) -> Option<Rgb> {
        (self == Look::Focused).then_some(ACCENT)
    }
}

/// How the on-screen part of the strip is marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMark {
    /// A lit area behind the tiles: draw it first.
    Lens,
    /// A bar under the tiles.
    Bar,
}

impl ViewMark {
    pub fn fill(self) -> Rgba {
        match self {
            ViewMark::Lens => Rgba::new(WHITE, 0.08),
            ViewMark::Bar => Rgba::new(TEXT, 0.85),
        }
    }

    /// A hairline around it.
    pub fn edge(self) -> Option<Rgba> {
        match self {
            ViewMark::Lens => Some(Rgba::new(WHITE, 0.18)),
            ViewMark::Bar => None,
        }
    }

    pub fn radius(self) -> f64 {
        match self {
            ViewMark::Lens => 14.0,
            ViewMark::Bar => 1.5,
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

/// A colour and how opaque it is, 0.0–1.0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub rgb: Rgb,
    pub alpha: f64,
}

impl Rgba {
    pub const fn new(rgb: Rgb, alpha: f64) -> Rgba {
        Rgba { rgb, alpha }
    }

    /// The colour as it looks over `under`, for painters without alpha.
    pub fn over(self, under: Rgb) -> Rgb {
        let a = self.alpha.clamp(0.0, 1.0);
        let mix = |u: u8, o: u8| {
            let v = f64::from(u) * (1.0 - a) + f64::from(o) * a;
            // A blend of two bytes is a byte; floats have no TryFrom to ints,
            // and `as` saturates, which is what we want anyway.
            v.clamp(0.0, 255.0).round() as u8
        };
        Rgb(
            mix(under.0, self.rgb.0),
            mix(under.1, self.rgb.1),
            mix(under.2, self.rgb.2),
        )
    }
}

/// Behind everything: dark, and on macOS see-through and blurred.
pub const BACKDROP: Rgb = Rgb(0x1e, 0x1e, 0x22);
pub const ACCENT: Rgb = Rgb(0xf5, 0xb4, 0x3c);
pub const TEXT: Rgb = Rgb(0xf5, 0xf5, 0xf7);
const WHITE: Rgb = Rgb(0xff, 0xff, 0xff);
/// A window's title, as a share of its name's opacity.
pub const TITLE_ALPHA: f64 = 0.72;
/// The panel's footer.
pub const HINT: Rgba = Rgba::new(TEXT, 0.7);

#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    /// Panel-local, top-left origin.
    pub rect: Rect,
    pub radius: f64,
    /// The app's name; empty when the tile has no room for it.
    pub label: String,
    /// The window's title (a browser's tab); empty when there's none or no
    /// room for it.
    pub title: String,
    pub window: WindowId,
    pub look: Look,
    /// For finding the app's icon.
    pub app_id: String,
    /// Stands in for the icon where there is none.
    pub letter: String,
    /// Where the icon goes, if there's room.
    pub icon: Option<Rect>,
    /// One line for the name, left-aligned and centred vertically.
    pub name_rect: Rect,
    /// One line for the title, when the tile is tall enough.
    pub title_rect: Option<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// The pill's caption: medium weight, full strength.
    Strong,
    /// The panel's footer: small and faint.
    Hint,
}

/// A line of text that isn't on a tile.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub rect: Rect,
    pub text: String,
    pub align: Align,
    pub tone: Tone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Minimap {
    /// Where the panel goes, in global top-left coordinates.
    pub frame: Rect,
    /// The backdrop's corners.
    pub radius: f64,
    pub tiles: Vec<Tile>,
    /// The on-screen part of the strip, panel-local.
    pub view: Rect,
    pub view_mark: ViewMark,
    pub notes: Vec<Note>,
    pub mode: MapMode,
    /// Screen pixels per point, for sizing text and lines when drawing.
    pub scale: f64,
}

impl Minimap {
    /// Lays out the map for a strip: the panel when pinned, the pill when
    /// glancing. `ui_scale` is screen pixels per point (2.0 on a 200% Windows
    /// display); sizes above are in points.
    pub fn new(overview: &Overview, mode: MapMode, ui_scale: f64) -> Minimap {
        let k = ui_scale.max(0.5);
        match mode {
            MapMode::Pinned => Minimap::panel(overview, k),
            MapMode::Glance => Minimap::pill(overview, k),
        }
    }

    fn panel(overview: &Overview, k: f64) -> Minimap {
        let (padding, outset, gap) = (PADDING * k, LENS_OUTSET * k, TILE_GAP * k);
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
        // the lit area has room to end between them.
        let gaps = column_gap * count(columns.len().saturating_sub(1));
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
        let content = ruler.x(finish) + padding;
        let width = content.max(MIN_PANEL_WIDTH * k).min(area.width);
        // A short strip sits in the middle of a panel kept wide for the footer.
        let shift = ((width - content) / 2.0).max(0.0);

        let tiles = columns
            .iter()
            .flat_map(|column| {
                let on_screen = overlaps(column.span, view);
                let x = ruler.x(column.span.x) + shift;
                let width = (column.span.width * scale).max(1.0);
                let rows = u32::try_from(column.windows.len()).unwrap_or(1).max(1);
                let height = (tile_height - gap * f64::from(rows - 1)) / f64::from(rows);
                (0u32..).zip(&column.windows).map(move |(row, window)| {
                    let rect =
                        Rect::new(x, padding + f64::from(row) * (height + gap), width, height);
                    tile(window, on_screen, rect, k)
                })
            })
            .collect();

        let footer_y = padding + tile_height + FOOTER_GAP * k;
        let footer = Rect::new(padding, footer_y, width - 2.0 * padding, FOOTER * k);
        let mut notes = Vec::new();
        if overview.workspaces > 1 {
            notes.push(Note {
                rect: footer,
                text: format!(
                    "Workspace {} of {}",
                    overview.workspace + 1,
                    overview.workspaces
                ),
                align: Align::Left,
                tone: Tone::Hint,
            });
        }
        notes.push(Note {
            rect: footer,
            text: PANEL_HINT.to_owned(),
            align: if overview.workspaces > 1 {
                Align::Right
            } else {
                Align::Center
            },
            tone: Tone::Hint,
        });

        let height = footer.max_y() + padding * 0.75;
        let frame = Rect::new(
            (area.x + (area.width - width) / 2.0).round(),
            (area.max_y() - height - area.height * 0.08).round(),
            width.round(),
            height.round(),
        );
        let (left, right) = (ruler.x(view.x) + shift, ruler.x(end(view)) + shift);
        let view = Rect::new(
            left - outset,
            padding - outset,
            right - left + 2.0 * outset,
            tile_height + 2.0 * outset,
        );
        Minimap {
            frame,
            radius: PANEL_RADIUS * k,
            tiles,
            view,
            view_mark: ViewMark::Lens,
            notes,
            mode: MapMode::Pinned,
            scale: k,
        }
    }

    fn pill(overview: &Overview, k: f64) -> Minimap {
        let area = overview.area;
        let screen = overview.view.width.max(1.0);
        let columns = &overview.columns;
        let (column_gap, tile_gap, pad) = (PILL_COLUMN_GAP * k, PILL_TILE_GAP * k, PILL_PAD_X * k);
        // Each column to scale, but wide enough for its windows' icons.
        let natural: Vec<f64> = columns
            .iter()
            .map(|c| {
                let n = count(c.windows.len().max(1));
                (c.span.width / screen * PILL_SCREEN * k)
                    .max(n * PILL_PER_WINDOW * k + (n - 1.0) * tile_gap)
            })
            .collect();
        let gaps = column_gap * count(columns.len().saturating_sub(1));
        let room = area.width * MAX_WIDTH_SHARE - 2.0 * pad - gaps;
        let total: f64 = natural.iter().sum();
        // A very long strip shrinks to fit; its icons drop out once too small.
        let fit = if total > room && total > 0.0 {
            (room / total).max(0.0)
        } else {
            1.0
        };
        let content = 2.0 * pad + gaps + total * fit;
        let width = content.max(MIN_PILL_WIDTH * k).min(area.width);
        let mut x = pad + ((width - content) / 2.0).max(0.0);
        let top = PILL_PAD_TOP * k;
        let height = PILL_TILE_HEIGHT * k;
        let icon = PILL_ICON * k;
        let mut tiles = Vec::new();
        let (mut bar_left, mut bar_right) = (None, 0.0_f64);
        for (column, natural) in columns.iter().zip(&natural) {
            let column_width = natural * fit;
            let on_screen = overlaps(column.span, overview.view);
            if on_screen {
                bar_left.get_or_insert(x);
                bar_right = x + column_width;
            }
            let n = count(column.windows.len().max(1));
            let each = ((column_width - (n - 1.0) * tile_gap) / n).max(1.0);
            for (i, window) in (0u32..).zip(&column.windows) {
                let rect = Rect::new(x + f64::from(i) * (each + tile_gap), top, each, height);
                let mut tile = tile(window, on_screen, rect, k);
                tile.radius = 8.0 * k;
                tile.label = String::new();
                tile.title_rect = None;
                tile.name_rect = Rect::new(rect.x, rect.y, 0.0, 0.0);
                tile.icon = (each >= icon + 4.0 * k).then(|| {
                    Rect::new(
                        rect.x + (each - icon) / 2.0,
                        rect.y + (height - icon) / 2.0,
                        icon,
                        icon,
                    )
                });
                tiles.push(tile);
            }
            x += column_width + column_gap;
        }
        let bar_y = top + height + PILL_BAR_GAP * k;
        let inset = 4.0 * k;
        let view = match bar_left {
            Some(left) => Rect::new(
                left + inset,
                bar_y,
                (bar_right - left - 2.0 * inset).max(PILL_BAR * k),
                PILL_BAR * k,
            ),
            None => Rect::new(pad, bar_y, 0.0, PILL_BAR * k),
        };
        let caption_y = bar_y + PILL_BAR * k + CAPTION_GAP * k;
        let focused = columns.iter().flat_map(|c| &c.windows).find(|w| w.focused);
        let notes = focused
            .map(|w| Note {
                rect: Rect::new(pad, caption_y, width - 2.0 * pad, CAPTION * k),
                text: label(&w.app_name),
                align: Align::Center,
                tone: Tone::Strong,
            })
            .into_iter()
            .collect();
        let frame_height = caption_y + CAPTION * k + PILL_PAD_TOP * k;
        let frame = Rect::new(
            (area.x + (area.width - width) / 2.0).round(),
            (area.y + PILL_TOP * k).round(),
            width.round(),
            frame_height.round(),
        );
        Minimap {
            frame,
            radius: PILL_RADIUS * k,
            tiles,
            view,
            view_mark: ViewMark::Bar,
            notes,
            mode: MapMode::Glance,
            scale: k,
        }
    }
}

impl Minimap {
    /// The map as a picture to paint.
    pub fn scene(&self) -> Scene {
        let k = self.scale;
        let clicks = match self.mode {
            MapMode::Pinned => Clicks::Take,
            MapMode::Glance => Clicks::Pass,
        };
        let mut scene = Scene::new(self.frame, self.radius, clicks, k);
        let mark = |scene: &mut Scene| {
            let (fill, radius) = (self.view_mark.fill(), self.view_mark.radius() * k);
            match self.view_mark.edge() {
                Some(edge) => scene.edged(self.view, fill, (edge, 1.0), BACKDROP, radius),
                None => scene.shape(self.view, fill, BACKDROP, radius),
            }
        };
        let lit = match self.view_mark {
            ViewMark::Lens => mark(&mut scene),
            ViewMark::Bar => BACKDROP,
        };
        for tile in &self.tiles {
            let under = if tile.look == Look::OffScreen {
                BACKDROP
            } else {
                lit
            };
            tile.paint(&mut scene, under, k);
        }
        if self.view_mark == ViewMark::Bar {
            mark(&mut scene);
        }
        for note in &self.notes {
            let (size, weight, color) = match note.tone {
                Tone::Strong => (12.0 * k, Weight::Medium, Rgba::new(TEXT, 1.0)),
                Tone::Hint => (11.0 * k, Weight::Regular, HINT),
            };
            let text = note.text.clone();
            scene.text(
                note.rect,
                text,
                size,
                weight,
                color,
                BACKDROP,
                note.align,
                Lines::One,
            );
        }
        scene
    }
}

impl Tile {
    /// Draws the tile over `under` and makes it a click target.
    pub fn paint(&self, scene: &mut Scene, under: Rgb, k: f64) {
        let look = self.look;
        let fill = match look.ring() {
            Some(ring) => scene.edged(
                self.rect,
                look.fill(),
                (Rgba::new(ring, 1.0), 2.0 * k),
                under,
                self.radius,
            ),
            None => scene.shape(self.rect, look.fill(), under, self.radius),
        };
        let text = look.text();
        if let Some(at) = self.icon {
            scene.icon(at, &self.app_id, &self.letter, text.alpha, fill);
        }
        let name = self.label.clone();
        let (medium, left, one) = (Weight::Medium, Align::Left, Lines::One);
        scene.text(
            self.name_rect,
            name,
            12.0 * k,
            medium,
            text,
            fill,
            left,
            one,
        );
        if let Some(at) = self.title_rect {
            let faint = Rgba::new(text.rgb, text.alpha * TITLE_ALPHA);
            let title = self.title.clone();
            scene.text(at, title, 11.0 * k, Weight::Regular, faint, fill, left, one);
        }
        scene.targets.push((self.rect, self.window));
    }
}

/// A panel tile: the icon and name on one row at the top, the title under
/// them when the tile is tall enough, the name alone when it's very short.
pub fn tile(window: &spool_core::OverviewWindow, on_screen: bool, rect: Rect, k: f64) -> Tile {
    let look = match (window.focused, on_screen) {
        (true, _) => Look::Focused,
        (false, true) => Look::OnScreen,
        (false, false) => Look::OffScreen,
    };
    let name = label(&window.app_name);
    let letter = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    let tight = rect.height < (2.0 * TILE_PAD + NAME_LINE) * k;
    let pad = if tight { 3.0 * k } else { TILE_PAD * k };
    let (icon_size, line) = (ICON * k, NAME_LINE * k);
    let inner = rect.width - 2.0 * pad;
    let has_title = !tight && rect.height >= 2.0 * pad + line + (LINE_GAP + TITLE_LINE) * k;
    // The icon-and-name row, and the title under it, centred as a block.
    let block = line
        + if has_title {
            (LINE_GAP + TITLE_LINE) * k
        } else {
            0.0
        };
    let top = rect.y + ((rect.height - block) / 2.0).max(pad);
    let icon = (!tight && inner >= icon_size + 30.0 * k).then(|| {
        Rect::new(
            rect.x + pad,
            top + (line - icon_size) / 2.0,
            icon_size,
            icon_size,
        )
    });
    let name_x = icon.map_or(rect.x + pad, |i| i.max_x() + 6.0 * k);
    let name_rect = if tight {
        Rect::new(rect.x + pad, rect.y, inner.max(0.0), rect.height)
    } else {
        Rect::new(name_x, top, (rect.max_x() - pad - name_x).max(0.0), line)
    };
    let title_rect = has_title.then(|| {
        Rect::new(
            rect.x + pad,
            top + line + LINE_GAP * k,
            inner.max(0.0),
            TITLE_LINE * k,
        )
    });
    let label = if name_rect.width >= MIN_LABEL_WIDTH * k {
        name
    } else {
        String::new()
    };
    Tile {
        rect,
        radius: TILE_RADIUS.min(rect.width / 2.0).min(rect.height / 2.0) * k,
        title_rect: title_rect.filter(|_| !label.is_empty()),
        label,
        title: String::new(),
        window: window.id,
        look,
        app_id: window.app_id.clone(),
        letter,
        icon,
        name_rect,
    }
}

/// A count as a float, for arithmetic on sizes.
fn count(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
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
    /// Adds each window's title, from `title_of`: on the panel to the tiles
    /// with room for a second line, on the pill to the caption.
    pub fn with_titles(mut self, mut title_of: impl FnMut(WindowId) -> Option<String>) -> Minimap {
        match self.mode {
            MapMode::Pinned => {
                for tile in &mut self.tiles {
                    if tile.title_rect.is_some() {
                        tile.title = title_of(tile.window)
                            .map(|title| tidy_title(&title, &tile.label))
                            .unwrap_or_default();
                    }
                }
            }
            MapMode::Glance => {
                let focused = self.tiles.iter().find(|t| t.look == Look::Focused);
                if let (Some(tile), Some(note)) = (focused, self.notes.first_mut()) {
                    let title = title_of(tile.window)
                        .map(|title| tidy_title(&title, &note.text))
                        .unwrap_or_default();
                    if !title.is_empty() {
                        note.text = format!("{} — {title}", note.text);
                    }
                }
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

    use spool_core::{OverviewColumn, OverviewWindow, Point};

    use super::*;

    fn window(id: u64, name: &str, focused: bool) -> OverviewWindow {
        OverviewWindow {
            id: WindowId(id),
            app_id: format!("app.{name}"),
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
            workspace: 0,
            workspaces: 2,
        }
    }

    #[test]
    fn the_panel_shows_every_window_and_lights_what_is_on_screen() {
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
        assert_eq!(map.tiles[2].app_id, "app.chrome.exe");
        // The lit area holds exactly the on-screen tiles.
        assert_eq!(map.view_mark, ViewMark::Lens);
        assert!(map.view.x < map.tiles[1].rect.x);
        assert!(map.view.max_x() > map.tiles[3].rect.max_x());
        assert!(map.view.max_x() < map.tiles[4].rect.x);
        // Only the focused window is ringed.
        let ringed: Vec<u64> = map
            .tiles
            .iter()
            .filter(|t| t.look.ring().is_some())
            .map(|t| t.window.0)
            .collect();
        assert_eq!(ringed, [2]);
        // The footer says which workspace this is.
        assert_eq!(map.notes[0].text, "Workspace 1 of 2");
    }

    #[test]
    fn a_tile_holds_its_icon_name_and_title_inside_it() {
        let map = Minimap::new(&overview(), MapMode::Pinned, 1.0);
        for tile in &map.tiles {
            let inside = |r: Rect| {
                r.x >= tile.rect.x
                    && r.y >= tile.rect.y
                    && r.max_x() <= tile.rect.max_x() + 0.01
                    && r.max_y() <= tile.rect.max_y() + 0.01
            };
            assert!(tile.icon.is_none_or(inside), "{tile:?}");
            assert!(inside(tile.name_rect), "{tile:?}");
            assert!(tile.title_rect.is_none_or(inside), "{tile:?}");
            if let Some(icon) = tile.icon {
                assert!(
                    tile.name_rect.x >= icon.max_x(),
                    "the name follows the icon"
                );
            }
        }
        // A whole column is tall enough for a title; so is half of one.
        assert!(map.tiles.iter().all(|t| t.title_rect.is_some()));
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
        assert!(map.tiles.iter().all(|t| t.title_rect.is_none()));
        assert_eq!(asked, 0);
    }

    #[test]
    fn the_panel_fits_its_display_and_sits_at_the_bottom() {
        let map = Minimap::new(&overview(), MapMode::Pinned, 1.0);
        assert!(map.frame.width <= 800.0 + 1.0, "{:?}", map.frame);
        assert!(map.frame.x >= 0.0 && map.frame.max_x() <= 1000.0);
        assert!(map.frame.y > 400.0 && map.frame.max_y() < 800.0);
        let inside =
            |r: Rect| r.x >= 0.0 && r.max_x() <= map.frame.width && r.max_y() <= map.frame.height;
        assert!(map.tiles.iter().all(|t| inside(t.rect)) && inside(map.view));
        assert!(map.notes.iter().all(|n| inside(n.rect)));
    }

    #[test]
    fn the_glance_is_a_pill_at_the_top_naming_the_focused_window() {
        let titles = HashMap::from([(2, "~/codes/spool")]);
        let map = Minimap::new(&overview(), MapMode::Glance, 1.0)
            .with_titles(|id| titles.get(&id.0).map(|t| (*t).to_owned()));
        assert!(map.frame.y < 100.0, "{:?}", map.frame);
        assert!(map.frame.x >= 0.0 && map.frame.max_x() <= 1000.0);
        // One icon per window, in strip order, stacked windows side by side.
        let order: Vec<u64> = map.tiles.iter().map(|t| t.window.0).collect();
        assert_eq!(order, [1, 2, 3, 4, 5]);
        assert!(
            map.tiles
                .windows(2)
                .all(|p| p[0].rect.max_x() < p[1].rect.x)
        );
        assert!(
            map.tiles
                .iter()
                .all(|t| t.icon.is_some() && t.label.is_empty())
        );
        // The bar runs under the on-screen columns only.
        assert_eq!(map.view_mark, ViewMark::Bar);
        assert!(map.view.x > map.tiles[0].rect.max_x());
        assert!(map.view.x >= map.tiles[1].rect.x);
        assert!(map.view.max_x() <= map.tiles[3].rect.max_x());
        assert!(map.view.max_x() < map.tiles[4].rect.x);
        assert!(map.view.y > map.tiles[0].rect.max_y());
        assert_eq!(map.notes[0].text, "Terminal — ~/codes/spool");
        let inside = |r: Rect| r.x >= 0.0 && r.max_x() <= map.frame.width;
        assert!(map.tiles.iter().all(|t| inside(t.rect)) && inside(map.view));
    }

    #[test]
    fn a_long_strip_shrinks_the_pill_to_fit_its_display() {
        let mut long = overview();
        long.columns = (0..60u32)
            .map(|i| OverviewColumn {
                span: Span {
                    x: f64::from(i) * 505.0,
                    width: 495.0,
                },
                windows: vec![window(u64::from(i) + 1, "Terminal", i == 0)],
            })
            .collect();
        let map = Minimap::new(&long, MapMode::Glance, 1.0);
        assert!(map.frame.width <= 1000.0, "{:?}", map.frame);
        assert!(map.tiles.iter().all(|t| t.rect.max_x() <= map.frame.width));
    }

    #[test]
    fn a_high_dpi_display_gets_a_bigger_map() {
        let mut big = overview();
        big.area = Rect::new(0.0, 0.0, 2000.0, 1600.0);
        let plain = Minimap::new(&big, MapMode::Pinned, 1.0);
        let scaled = Minimap::new(&big, MapMode::Pinned, 2.0);
        assert!(scaled.frame.height > 1.8 * plain.frame.height);
    }

    #[test]
    fn clicking_a_tile_picks_its_window() {
        let map = Minimap::new(&overview(), MapMode::Pinned, 1.0);
        let centre = |i: usize| map.tiles[i].rect.center();
        let scene = map.scene();
        assert_eq!(scene.hit(centre(4)), Some(WindowId(5)));
        assert_eq!(scene.hit(centre(2)), Some(WindowId(3)));
        assert_eq!(
            scene.hit(Point::new(1.0, 1.0)),
            None,
            "the padding picks nothing"
        );
        let glance = Minimap::new(&overview(), MapMode::Glance, 1.0).scene();
        assert_eq!(glance.hit(centre(4)), None, "the pill lets clicks through");
    }
}
