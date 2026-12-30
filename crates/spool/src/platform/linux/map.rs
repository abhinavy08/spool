//! The overview window on X11: override-redirect (the window manager leaves it
//! alone, and it is never in `_NET_CLIENT_LIST`, so Spool doesn't tile it),
//! drawn with core X requests and the same core font as the overlay. While
//! glancing its input shape is empty, so clicks fall through to the window
//! underneath; pinned, it takes clicks.

use std::collections::HashMap;

use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    ChangeGCAux, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, EventMask, Gcontext, Rectangle, StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::chrome::{Glyphs, encode, open_font};
use super::px;
use crate::minimap::{
    Align, BACKDROP, HINT, MapMode, Minimap, Rgb, Rgba, TEXT, TITLE_ALPHA, Tone, ViewMark, palette,
};

/// What it shows, kept to redraw on Expose and to find the window under a click.
pub struct MapWindow {
    window: Window,
    gc: Gcontext,
    glyphs: Glyphs,
    advance: i16,
    ascent: i16,
    line_height: i16,
    pixels: HashMap<Rgb, u32>,
    map: Option<Minimap>,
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

impl MapWindow {
    pub fn create(conn: &RustConnection, root: Window) -> Option<MapWindow> {
        let screen = conn.setup().roots.first()?;
        let colormap = screen.default_colormap;
        let pixels: HashMap<Rgb, u32> = palette()
            .into_iter()
            .map(|rgb @ Rgb(r, g, b)| {
                let pixel = conn
                    .alloc_color(
                        colormap,
                        u16::from(r) << 8,
                        u16::from(g) << 8,
                        u16::from(b) << 8,
                    )
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map_or(screen.white_pixel, |c| c.pixel);
                (rgb, pixel)
            })
            .collect();
        let (font, glyphs) = open_font(conn)?;
        let metrics = conn.query_font(font).ok()?.reply().ok()?;
        let window = conn.generate_id().ok()?;
        let aux = CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(pixels.get(&BACKDROP).copied().unwrap_or(screen.black_pixel))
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
        let gc = conn.generate_id().ok()?;
        conn.create_gc(gc, window, &CreateGCAux::new().font(font).line_width(2))
            .ok()?;
        _ = conn.close_font(font);
        Some(MapWindow {
            window,
            gc,
            glyphs,
            advance: metrics.max_bounds.character_width.max(1),
            ascent: metrics.font_ascent,
            line_height: metrics.font_ascent + metrics.font_descent,
            pixels,
            map: None,
        })
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn shown(&self) -> Option<&Minimap> {
        self.map.as_ref()
    }

    pub fn show(&mut self, conn: &RustConnection, map: &Minimap) {
        match map.mode {
            MapMode::Glance => {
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
            MapMode::Pinned => {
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
        let f = rectangle(map.frame);
        let aux = ConfigureWindowAux::new()
            .x(i32::from(f.x))
            .y(i32::from(f.y))
            .width(u32::from(f.width))
            .height(u32::from(f.height))
            .stack_mode(StackMode::ABOVE);
        _ = conn.configure_window(self.window, &aux);
        _ = conn.map_window(self.window);
        self.map = Some(map.clone());
        self.draw(conn);
    }

    pub fn hide(&mut self, conn: &RustConnection) {
        _ = conn.unmap_window(self.window);
        self.map = None;
    }

    fn pixel(&self, rgb: Rgb) -> u32 {
        self.pixels.get(&rgb).copied().unwrap_or(0)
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
        let room = usize::try_from(i32::from(r.width) / i32::from(self.advance)).unwrap_or(0);
        let text = fit(text, room, self.glyphs);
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

    /// Paints the map; also the answer to every Expose. Core X has no rounded
    /// corners or alpha, so this is the same picture with square corners and
    /// the colours already blended.
    pub fn draw(&self, conn: &RustConnection) {
        let Some(map) = &self.map else { return };
        _ = conn.clear_area(false, self.window, 0, 0, 0, 0);
        let k = map.scale;
        let mark = || {
            self.fill(conn, map.view, map.view_mark.fill().over(BACKDROP));
            if let Some(edge) = map.view_mark.edge() {
                self.outline(conn, map.view, edge.over(BACKDROP), 1);
            }
        };
        if map.view_mark == ViewMark::Lens {
            mark();
        }
        for tile in &map.tiles {
            let look = tile.look;
            self.fill(conn, tile.rect, look.flat_fill());
            if let Some(ring) = look.ring() {
                let width = u32::try_from(super::px(2.0 * k)).unwrap_or(2);
                self.outline(conn, tile.rect, ring, width);
            }
            // No icons from core X: the app's first letter on a chip instead.
            if let Some(at) = tile.icon {
                self.fill(conn, at, look.flat_chip());
                let (text, chip) = (look.flat_text(), look.flat_chip());
                self.line(conn, &tile.letter, at, text, chip, Align::Center);
            }
            if !tile.label.is_empty() {
                let (text, fill) = (look.flat_text(), look.flat_fill());
                self.line(conn, &tile.label, tile.name_rect, text, fill, Align::Left);
            }
            if let Some(at) = tile.title_rect.filter(|_| !tile.title.is_empty()) {
                let faint = Rgba::new(TEXT, look.text().alpha * TITLE_ALPHA).over(look.flat_fill());
                self.line(conn, &tile.title, at, faint, look.flat_fill(), Align::Left);
            }
        }
        if map.view_mark == ViewMark::Bar {
            mark();
        }
        for note in &map.notes {
            let color = match note.tone {
                Tone::Strong => TEXT,
                Tone::Hint => HINT.over(BACKDROP),
            };
            self.line(conn, &note.text, note.rect, color, BACKDROP, note.align);
        }
        _ = conn.flush();
    }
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
}
