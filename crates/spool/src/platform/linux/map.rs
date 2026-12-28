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
    FOCUSED, MapMode, Minimap, OFF_SCREEN, ON_SCREEN, PANEL, Rgb, TEXT, VIEW_FRAME,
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
        let pixels: HashMap<Rgb, u32> = [PANEL, OFF_SCREEN, ON_SCREEN, FOCUSED, TEXT, VIEW_FRAME]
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
            .background_pixel(pixels.get(&PANEL).copied().unwrap_or(screen.black_pixel))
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

    /// Paints the map; also the answer to every Expose.
    pub fn draw(&self, conn: &RustConnection) {
        let Some(map) = &self.map else { return };
        _ = conn.clear_area(false, self.window, 0, 0, 0, 0);
        for tile in &map.tiles {
            let r = rectangle(tile.rect);
            let fill = self.pixel(tile.look.fill());
            _ = conn.change_gc(self.gc, &ChangeGCAux::new().foreground(fill));
            _ = conn.poly_fill_rectangle(self.window, self.gc, &[r]);
            let room =
                usize::try_from((i32::from(r.width) - 6) / i32::from(self.advance)).unwrap_or(0);
            // The app's name, and under it the window's title when there is one.
            let lines: Vec<String> = [&tile.label, &tile.title]
                .into_iter()
                .filter(|text| !text.is_empty())
                .map(|text| fit(text, room, self.glyphs))
                .filter(|text| !text.is_empty())
                .collect();
            let colors = ChangeGCAux::new()
                .foreground(self.pixel(tile.look.text()))
                .background(fill);
            _ = conn.change_gc(self.gc, &colors);
            let block = i16::try_from(lines.len())
                .unwrap_or(1)
                .saturating_mul(self.line_height);
            let top = r.y + (i16::try_from(r.height).unwrap_or(0) - block) / 2;
            for (row, text) in (0i16..).zip(&lines) {
                let chars = encode(text, self.glyphs);
                let width = i16::try_from(chars.len())
                    .unwrap_or(0)
                    .saturating_mul(self.advance);
                let x = r.x + (i16::try_from(r.width).unwrap_or(0) - width) / 2;
                let y = top + row * self.line_height + self.ascent;
                _ = conn.image_text16(self.window, self.gc, x, y, &chars);
            }
        }
        let frame = rectangle(map.view);
        _ = conn.change_gc(
            self.gc,
            &ChangeGCAux::new().foreground(self.pixel(VIEW_FRAME)),
        );
        _ = conn.poly_rectangle(self.window, self.gc, &[frame]);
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
