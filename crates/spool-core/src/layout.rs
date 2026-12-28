//! Turning a [`Strip`] into window frames.

use serde::Deserialize;

use crate::geometry::{Rect, WindowId};
use crate::strip::{ColumnWidth, Strip};

/// Where the viewport goes when focus moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FocusMode {
    /// Scroll only as far as needed to show the focused column whole.
    #[default]
    Edge,
    /// Keep the focused column centred.
    Center,
}

/// Which way [`ColumnWidth::cycled`] steps through the presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Forward,
    Backward,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutSettings {
    /// Pixels between columns, and between windows stacked in a column.
    pub gap: f64,
    /// Pixels between the windows and the screen edges.
    pub padding: f64,
    pub focus_mode: FocusMode,
}

impl LayoutSettings {
    pub fn viewport_width(&self, area: &Rect) -> f64 {
        (area.width - 2.0 * self.padding).max(1.0)
    }
}

/// A window's target frame. Not visible means its column lies wholly outside the
/// viewport, and the window should be parked rather than placed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub window: WindowId,
    pub frame: Rect,
    pub visible: bool,
}

/// A column's left edge (strip coordinates) and width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub x: f64,
    pub width: f64,
}

impl Span {
    fn center(&self) -> f64 {
        self.x + self.width / 2.0
    }
}

impl ColumnWidth {
    /// Width in pixels. A fraction is chosen so that columns whose fractions sum to 1
    /// fill the viewport exactly, gaps included: two halves plus one gap = viewport.
    pub fn pixels(self, viewport_width: f64, gap: f64) -> f64 {
        match self {
            ColumnWidth::Fraction(f) => (f * (viewport_width + gap) - gap).max(1.0),
            ColumnWidth::Pixels(p) => p.min(viewport_width).max(1.0),
        }
    }

    /// The next preset wider (or narrower) than this width, wrapping around.
    pub fn cycled(
        self,
        presets: &[f64],
        viewport_width: f64,
        gap: f64,
        direction: Direction,
    ) -> ColumnWidth {
        let mut sorted = presets.to_vec();
        sorted.sort_by(f64::total_cmp);
        let (Some(&first), Some(&last)) = (sorted.first(), sorted.last()) else {
            return self;
        };
        let now = self.pixels(viewport_width, gap);
        let px = |f: f64| ColumnWidth::Fraction(f).pixels(viewport_width, gap);
        let next = match direction {
            Direction::Forward => sorted
                .iter()
                .copied()
                .find(|&f| px(f) > now + 1.0)
                .unwrap_or(first),
            Direction::Backward => sorted
                .iter()
                .rev()
                .copied()
                .find(|&f| px(f) < now - 1.0)
                .unwrap_or(last),
        };
        ColumnWidth::Fraction(next)
    }
}

impl Strip {
    pub fn spans(&self, viewport_width: f64, gap: f64) -> Vec<Span> {
        self.columns()
            .iter()
            .scan(0.0, |x, column| {
                let width = column.width().pixels(viewport_width, gap);
                let span = Span { x: *x, width };
                *x += width + gap;
                Some(span)
            })
            .collect()
    }

    pub fn total_width(&self, viewport_width: f64, gap: f64) -> f64 {
        self.spans(viewport_width, gap)
            .last()
            .map_or(0.0, |s| s.x + s.width)
    }

    /// Scrolls the viewport so the focused column shows, per the focus mode.
    pub fn reveal(&mut self, area: &Rect, s: &LayoutSettings) {
        let vw = s.viewport_width(area);
        let spans = self.spans(vw, s.gap);
        let (Some(f), Some(last)) = (spans.get(self.focused_index()), spans.last()) else {
            self.viewport_x = 0.0;
            return;
        };
        self.viewport_x = match s.focus_mode {
            FocusMode::Center => f.center() - vw / 2.0,
            FocusMode::Edge => {
                let mut v = self.viewport_x;
                if f.x + f.width > v + vw {
                    v = f.x + f.width - vw;
                }
                if f.x < v {
                    v = f.x;
                }
                // No empty space at either end when the columns could fill it.
                v.min((last.x + last.width - vw).max(0.0)).max(0.0)
            }
        };
    }

    /// Centres the focused column once, whatever the focus mode.
    pub fn center_focused(&mut self, area: &Rect, s: &LayoutSettings) {
        let vw = s.viewport_width(area);
        if let Some(f) = self.spans(vw, s.gap).get(self.focused_index()) {
            self.viewport_x = f.center() - vw / 2.0;
        }
    }

    pub fn placements(&self, area: &Rect, s: &LayoutSettings) -> Vec<Placement> {
        let vw = s.viewport_width(area);
        let left = area.x + s.padding;
        let top = area.y + s.padding;
        let height = (area.height - 2.0 * s.padding).max(1.0);

        self.columns()
            .iter()
            .zip(self.spans(vw, s.gap))
            .flat_map(|(column, span)| {
                let x = left + span.x - self.viewport_x;
                let visible = x < area.max_x() && x + span.width > area.x;
                let n = count(column.windows().len());
                let usable = (height - (n - 1.0) * s.gap).max(1.0);
                let gap = s.gap;
                // (top, height) of each row, top to bottom.
                let rows: Vec<(f64, f64)> = column
                    .row_shares()
                    .into_iter()
                    .scan(top, move |y, share| {
                        let h = share * usable;
                        let this = *y;
                        *y += h + gap;
                        Some((this, h))
                    })
                    .collect();
                column
                    .windows()
                    .iter()
                    .zip(rows)
                    .map(move |(&window, (y, h))| Placement {
                        window,
                        frame: Rect::new(x, y, span.width, h.max(1.0)).rounded(),
                        visible,
                    })
            })
            .collect()
    }

    /// The column whose centre is nearest the viewport's centre.
    pub fn nearest_column_to_center(&self, area: &Rect, s: &LayoutSettings) -> Option<usize> {
        let vw = s.viewport_width(area);
        let middle = self.viewport_x + vw / 2.0;
        self.spans(vw, s.gap)
            .iter()
            .enumerate()
            .min_by(|a, b| {
                (a.1.center() - middle)
                    .abs()
                    .total_cmp(&(b.1.center() - middle).abs())
            })
            .map(|(i, _)| i)
    }
}

/// A window count or index as f64 (exact for any count that fits in u32).
pub(crate) fn count(n: usize) -> f64 {
    u32::try_from(n).map_or(f64::from(u32::MAX), f64::from)
}
