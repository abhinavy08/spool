//! A picture for one of Spool's panels: rounded shapes, lines of text and app
//! icons, laid out in pixels, back to front. The overview, the shortcut
//! sheet, the search list, the hint bar and the workspaces overview are each
//! built as a [`Scene`]; a backend only knows how to paint one, so every
//! panel looks the same on every platform.
//!
//! Colours carry alpha for painters that blend (AppKit) and a `flat` version,
//! already blended over what's underneath, for those that don't (GDI, core X).

use spool_core::{Point, Rect, WindowId};

use crate::minimap::{Align, Rgb, Rgba};

/// Where a scene is shown. Each slot is its own window, so the overview, a
/// panel and the hint bar can be up at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// The overview: the pinned map or the glance pill.
    Map,
    /// The shortcut sheet, the search list or the workspaces overview.
    Panel,
    /// The bar of common keys shown while the modifiers are held.
    Hints,
}

impl Slot {
    pub const ALL: [Slot; 3] = [Slot::Map, Slot::Panel, Slot::Hints];

    #[cfg_attr(not(windows), allow(dead_code, reason = "Win32 only"))]
    pub fn index(self) -> usize {
        match self {
            Slot::Map => 0,
            Slot::Panel => 1,
            Slot::Hints => 2,
        }
    }
}

/// Whether a scene takes clicks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clicks {
    /// Clicks fall through to the window underneath.
    Pass,
    /// A click on a target picks its window.
    Take,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    pub color: Rgba,
    /// `color` as it looks over what's under it.
    pub flat: Rgb,
}

impl Paint {
    pub fn new(color: Rgba, under: Rgb) -> Paint {
        Paint {
            color,
            flat: color.over(under),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub rect: Rect,
    pub fill: Paint,
    /// A line just inside the edge: its paint and width.
    pub edge: Option<(Paint, f64)>,
    pub radius: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
}

/// How many lines a text may take before it's cut short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lines {
    One,
    /// Wrapped at word breaks, centred vertically as a block.
    Two,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub rect: Rect,
    pub text: String,
    /// Font size, already scaled.
    pub size: f64,
    pub weight: Weight,
    pub color: Paint,
    /// The flat colour behind the text, for painters that fill it in.
    pub under: Rgb,
    pub align: Align,
    pub lines: Lines,
}

/// An app's icon, or where there is none its first letter on a chip.
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    pub rect: Rect,
    pub app_id: String,
    pub letter: String,
    /// How strongly it shows: dimmed for windows off screen.
    pub alpha: f64,
    pub chip: Paint,
    pub ink: Paint,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Shape(Shape),
    Text(Text),
    Icon(Icon),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    /// Where it goes, in global top-left coordinates.
    pub frame: Rect,
    /// The backdrop's corners.
    pub radius: f64,
    /// Panel-local, back to front.
    pub items: Vec<Item>,
    /// Panel-local areas a click picks a window from.
    pub targets: Vec<(Rect, WindowId)>,
    pub clicks: Clicks,
    /// Screen pixels per point.
    pub scale: f64,
}

impl Scene {
    pub fn new(frame: Rect, radius: f64, clicks: Clicks, scale: f64) -> Scene {
        Scene {
            frame,
            radius,
            items: Vec::new(),
            targets: Vec::new(),
            clicks,
            scale,
        }
    }

    /// The window whose target holds a panel-local point.
    pub fn hit(&self, at: Point) -> Option<WindowId> {
        match self.clicks {
            Clicks::Pass => None,
            Clicks::Take => self
                .targets
                .iter()
                .find(|(rect, _)| rect.contains(at))
                .map(|&(_, window)| window),
        }
    }

    /// A filled rounded rectangle over `under`; returns its flat colour, to
    /// pass as `under` to what goes on top of it.
    pub fn shape(&mut self, rect: Rect, fill: Rgba, under: Rgb, radius: f64) -> Rgb {
        let fill = Paint::new(fill, under);
        self.items.push(Item::Shape(Shape {
            rect,
            fill,
            edge: None,
            radius,
        }));
        fill.flat
    }

    /// [`Scene::shape`] with a line of `width` just inside its edge.
    pub fn edged(
        &mut self,
        rect: Rect,
        fill: Rgba,
        edge: (Rgba, f64),
        under: Rgb,
        radius: f64,
    ) -> Rgb {
        let fill = Paint::new(fill, under);
        self.items.push(Item::Shape(Shape {
            rect,
            fill,
            edge: Some((Paint::new(edge.0, fill.flat), edge.1)),
            radius,
        }));
        fill.flat
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one text's whole look, named at each call"
    )]
    pub fn text(
        &mut self,
        rect: Rect,
        text: impl Into<String>,
        size: f64,
        weight: Weight,
        color: Rgba,
        under: Rgb,
        align: Align,
        lines: Lines,
    ) {
        let text = text.into();
        if text.is_empty() || rect.width <= 0.0 {
            return;
        }
        self.items.push(Item::Text(Text {
            rect,
            text,
            size,
            weight,
            color: Paint::new(color, under),
            under,
            align,
            lines,
        }));
    }

    pub fn icon(&mut self, rect: Rect, app_id: &str, letter: &str, alpha: f64, under: Rgb) {
        let chip = Paint::new(Rgba::new(Rgb(0xff, 0xff, 0xff), 0.16 * alpha), under);
        self.items.push(Item::Icon(Icon {
            rect,
            app_id: app_id.to_owned(),
            letter: letter.to_owned(),
            alpha,
            ink: Paint::new(Rgba::new(crate::minimap::TEXT, alpha), chip.flat),
            chip,
        }));
    }
}

/// What text this wide, at this size, roughly measures; for laying out
/// before a painter measures it for real. Errs wide.
pub fn text_width(text: &str, size: f64) -> f64 {
    let chars = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
    f64::from(chars) * size * 0.58
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clickable_scene_picks_a_window() {
        let mut scene = Scene::new(Rect::new(0.0, 0.0, 100.0, 50.0), 8.0, Clicks::Take, 1.0);
        scene
            .targets
            .push((Rect::new(10.0, 10.0, 20.0, 20.0), WindowId(7)));
        assert_eq!(scene.hit(Point::new(15.0, 15.0)), Some(WindowId(7)));
        assert_eq!(scene.hit(Point::new(50.0, 15.0)), None);
        scene.clicks = Clicks::Pass;
        assert_eq!(scene.hit(Point::new(15.0, 15.0)), None);
    }
}
