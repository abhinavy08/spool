//! Spool's panels on X11 (overview, shortcut sheet, hint bar...):
//! override-redirect windows (the window manager leaves them alone, and they
//! are never in `_NET_CLIENT_LIST`, so Spool doesn't tile them), drawn with
//! core X requests and the same core font as the overlay. One that takes no
//! clicks has an empty input shape, so clicks fall through to the window
//! underneath.

use std::collections::HashMap;

use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    ChangeGCAux, ClipOrdering, Colormap, ConfigureWindowAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, EventMask, Gcontext, Rectangle, StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::chrome::{Glyphs, encode, open_font};
use super::px;
use crate::minimap::{Align, BACKDROP, Rgb};
use crate::scene::{Clicks, Item, Lines, Scene};

/// What it shows, kept to redraw on Expose and to find the window under a click.
pub struct SceneWindow {
    window: Window,
    gc: Gcontext,
    glyphs: Glyphs,
    advance: i16,
    ascent: i16,
    line_height: i16,
    colormap: Colormap,
    /// Each colour's pixel, allocated the first time a scene uses it.
    pixels: HashMap<Rgb, u32>,
    fallback: u32,
    scene: Option<Scene>,
}

fn rectangle(r: spool_core::Rect) -> Rectangle {
    let (x, y) = (px(r.x), px(r.y));
    Rectangle {
        x: i16::try_from(x).unwrap_or(0),
        y: i16::try_from(y).unwrap_or(0),
        width: u16::try_from(px(r.max_x()) - x).unwrap_or(1).max(1),
        height: u16::try_from(px(r.max_y()) - y).unwrap_or(1).max(1),
    }
}

/// Every flat colour a scene paints with.
fn colors(scene: &Scene) -> impl Iterator<Item = Rgb> + '_ {
    std::iter::once(BACKDROP).chain(scene.items.iter().flat_map(|item| {
        match item {
            Item::Shape(s) => vec![Some(s.fill.flat), s.edge.map(|(p, _)| p.flat)],
            Item::Text(t) => vec![Some(t.color.flat), Some(t.under)],
            Item::Icon(i) => vec![Some(i.chip.flat), Some(i.ink.flat)],
        }
        .into_iter()
        .flatten()
    }))
}

impl SceneWindow {
    pub fn create(conn: &RustConnection, root: Window) -> Option<SceneWindow> {
        let screen = conn.setup().roots.first()?;
        let (font, glyphs) = open_font(conn)?;
        let metrics = conn.query_font(font).ok()?.reply().ok()?;
        let window = conn.generate_id().ok()?;
        let mut this = SceneWindow {
            window,
            gc: 0,
            glyphs,
            advance: metrics.max_bounds.character_width.max(1),
            ascent: metrics.font_ascent,
            line_height: metrics.font_ascent + metrics.font_descent,
            colormap: screen.default_colormap,
            pixels: HashMap::new(),
            fallback: screen.black_pixel,
            scene: None,
        };
        this.allocate(conn, [BACKDROP].into_iter());
        let aux = CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(this.pixel(BACKDROP))
            .event_mask(EventMask::EXPOSURE | EventMask::BUTTON_PRESS);
        conn.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &aux,
        )
        .ok()?;
        this.gc = conn.generate_id().ok()?;
        conn.create_gc(
            this.gc,
            window,
            &CreateGCAux::new().font(font).line_width(2),
        )
        .ok()?;
        _ = conn.close_font(font);
        Some(this)
    }

    /// Pixels for colours not seen before; one round trip each, once.
    fn allocate(&mut self, conn: &RustConnection, colors: impl Iterator<Item = Rgb>) {
        for rgb @ Rgb(r, g, b) in colors {
            if self.pixels.contains_key(&rgb) {
                continue;
            }
            let pixel = conn
                .alloc_color(
                    self.colormap,
                    u16::from(r) << 8,
                    u16::from(g) << 8,
                    u16::from(b) << 8,
                )
                .ok()
                .and_then(|c| c.reply().ok())
                .map_or(self.fallback, |c| c.pixel);
            self.pixels.insert(rgb, pixel);
        }
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn shown(&self) -> Option<&Scene> {
        self.scene.as_ref()
    }

    pub fn show(&mut self, conn: &RustConnection, scene: &Scene) {
        let wanted: Vec<Rgb> = colors(scene).collect();
        self.allocate(conn, wanted.into_iter());
        match scene.clicks {
            Clicks::Pass => {
                _ = conn.shape_rectangles(
                    shape::SO::SET,
                    shape::SK::INPUT,
                    ClipOrdering::UNSORTED,
                    self.window,
                    0,
                    0,
                    &[],
                );
            }
            // No mask: the input shape is the whole window again.
            Clicks::Take => {
                _ = conn.shape_mask(
                    shape::SO::SET,
                    shape::SK::INPUT,
                    self.window,
                    0,
                    0,
                    x11rb::NONE,
                );
            }
        }
        let f = rectangle(scene.frame);
        let aux = ConfigureWindowAux::new()
            .x(i32::from(f.x))
            .y(i32::from(f.y))
            .width(u32::from(f.width))
            .height(u32::from(f.height))
            .stack_mode(StackMode::ABOVE);
        _ = conn.configure_window(self.window, &aux);
        _ = conn.map_window(self.window);
        self.scene = Some(scene.clone());
        self.draw(conn);
    }

    pub fn hide(&mut self, conn: &RustConnection) {
        _ = conn.unmap_window(self.window);
        self.scene = None;
    }

    fn pixel(&self, rgb: Rgb) -> u32 {
        self.pixels.get(&rgb).copied().unwrap_or(self.fallback)
    }

    fn fill(&self, conn: &RustConnection, r: spool_core::Rect, color: Rgb) {
        _ = conn.change_gc(self.gc, &ChangeGCAux::new().foreground(self.pixel(color)));
        _ = conn.poly_fill_rectangle(self.window, self.gc, &[rectangle(r)]);
    }

    fn outline(&self, conn: &RustConnection, r: spool_core::Rect, color: Rgb, width: u32) {
        let aux = ChangeGCAux::new()
            .foreground(self.pixel(color))
            .line_width(width.max(1));
        _ = conn.change_gc(self.gc, &aux);
        _ = conn.poly_rectangle(self.window, self.gc, &[rectangle(r)]);
    }

    /// One line of text in `area` over `under`, centred vertically and cut to fit.
    fn line(
        &self,
        conn: &RustConnection,
        text: &str,
        area: spool_core::Rect,
        color: Rgb,
        under: Rgb,
        align: Align,
    ) {
        let r = rectangle(area);
        let text = fit(text, self.room(area), self.glyphs);
        if text.is_empty() {
            return;
        }
        let chars = encode(&text, self.glyphs);
        let width = i16::try_from(chars.len())
            .unwrap_or(0)
            .saturating_mul(self.advance);
        let spare = i16::try_from(r.width).unwrap_or(0) - width;
        let x = match align {
            Align::Left => r.x,
            Align::Center => r.x + spare / 2,
            Align::Right => r.x + spare,
        };
        let y = r.y + (i16::try_from(r.height).unwrap_or(0) - self.line_height) / 2 + self.ascent;
        let colors = ChangeGCAux::new()
            .foreground(self.pixel(color))
            .background(self.pixel(under));
        _ = conn.change_gc(self.gc, &colors);
        _ = conn.image_text16(self.window, self.gc, x, y, &chars);
    }

    /// How many characters of the fixed-width font fit across `area`.
    fn room(&self, area: spool_core::Rect) -> usize {
        usize::try_from(i32::from(rectangle(area).width) / i32::from(self.advance)).unwrap_or(0)
    }

    /// Paints the scene; also the answer to every Expose. Core X has no
    /// rounded corners, alpha or font sizes, so this is the same picture with
    /// square corners, the colours already blended and one font.
    pub fn draw(&self, conn: &RustConnection) {
        let Some(scene) = &self.scene else { return };
        _ = conn.clear_area(false, self.window, 0, 0, 0, 0);
        for item in &scene.items {
            match item {
                Item::Shape(shape) => {
                    self.fill(conn, shape.rect, shape.fill.flat);
                    if let Some((edge, width)) = shape.edge {
                        let width = u32::try_from(px(width)).unwrap_or(1);
                        self.outline(conn, shape.rect, edge.flat, width);
                    }
                }
                Item::Text(text) => {
                    let (color, under) = (text.color.flat, text.under);
                    match text.lines {
                        Lines::One => {
                            self.line(conn, &text.text, text.rect, color, under, text.align);
                        }
                        Lines::Two => {
                            let lines = wrap(&text.text, self.room(text.rect));
                            let height = text.rect.height / 2.0;
                            for (i, line) in (0u32..).zip(&lines) {
                                let n = f64::from(u32::try_from(lines.len()).unwrap_or(1));
                                let top = text.rect.y + (text.rect.height - n * height) / 2.0;
                                let area = spool_core::Rect::new(
                                    text.rect.x,
                                    top + f64::from(i) * height,
                                    text.rect.width,
                                    height,
                                );
                                self.line(conn, line, area, color, under, text.align);
                            }
                        }
                    }
                }
                // No icons from core X: the app's first letter on a chip instead.
                Item::Icon(icon) => {
                    self.fill(conn, icon.rect, icon.chip.flat);
                    let (ink, chip) = (icon.ink.flat, icon.chip.flat);
                    self.line(conn, &icon.letter, icon.rect, ink, chip, Align::Center);
                }
            }
        }
        _ = conn.flush();
    }
}

/// `text` broken at spaces into at most two lines of `room` characters; the
/// second is cut short by [`fit`] when drawn.
fn wrap(text: &str, room: usize) -> Vec<String> {
    if text.chars().count() <= room {
        return vec![text.to_owned()];
    }
    let mut first = String::new();
    let mut words = text.split(' ');
    for word in words.by_ref() {
        let wanted = first.chars().count() + usize::from(!first.is_empty()) + word.chars().count();
        if wanted > room && !first.is_empty() {
            let rest: Vec<&str> = std::iter::once(word).chain(words).collect();
            return vec![first, rest.join(" ")];
        }
        if !first.is_empty() {
            first.push(' ');
        }
        first.push_str(word);
    }
    vec![first]
}

/// `label` cut to `room` characters, marking the cut.
fn fit(label: &str, room: usize, glyphs: Glyphs) -> String {
    let count = label.chars().count();
    if count <= room {
        return label.to_owned();
    }
    let mark = match glyphs {
        Glyphs::Unicode => "…",
        Glyphs::Ascii => ".",
    };
    match room {
        0 | 1 => String::new(),
        n => label.chars().take(n - 1).chain(mark.chars()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_are_cut_to_fit_their_tile() {
        assert_eq!(fit("Terminal", 20, Glyphs::Unicode), "Terminal");
        assert_eq!(fit("Terminal", 5, Glyphs::Unicode), "Term…");
        assert_eq!(fit("Terminal", 5, Glyphs::Ascii), "Term.");
        assert_eq!(fit("Terminal", 1, Glyphs::Unicode), "");
    }

    #[test]
    fn long_text_wraps_at_a_space() {
        assert_eq!(wrap("close it", 20), vec!["close it"]);
        assert_eq!(
            wrap("send every window here to the next display", 20),
            vec!["send every window", "here to the next display"]
        );
    }
}
