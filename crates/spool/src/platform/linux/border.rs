//! The active-window border on X11: one override-redirect window just bigger
//! than the active window, its shape cut down to a hollow frame so it covers
//! nothing, filled with its background colour, and with no input shape so
//! clicks go straight through.

use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ClipOrdering, ConfigureWindowAux, ConnectionExt as _,
    CreateWindowAux, Rectangle, StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::px;
use crate::minimap::Rgb;
use crate::ui::FocusBorder;

pub struct BorderWindow {
    window: Window,
    colormap: u32,
    /// The colour its background is set to, to skip asking the server again.
    color: Option<Rgb>,
}

impl BorderWindow {
    pub fn create(conn: &RustConnection, root: Window) -> Option<BorderWindow> {
        let screen = conn.setup().roots.first()?;
        let window = conn.generate_id().ok()?;
        let aux = CreateWindowAux::new().override_redirect(1);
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
        // No input shape: never takes a click.
        _ = conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        );
        Some(BorderWindow {
            window,
            colormap: screen.default_colormap,
            color: None,
        })
    }

    pub fn show(&mut self, conn: &RustConnection, border: &FocusBorder) {
        let line = px(border.width).max(1);
        let f = border.frame;
        let (x, y) = (px(f.x) - line, px(f.y) - line);
        let width = px(f.max_x()) + line - x;
        let height = px(f.max_y()) + line - y;
        if self.color != Some(border.color) {
            let Rgb(r, g, b) = border.color;
            let pixel = conn
                .alloc_color(
                    self.colormap,
                    u16::from(r) << 8,
                    u16::from(g) << 8,
                    u16::from(b) << 8,
                )
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|c| c.pixel);
            if let Some(pixel) = pixel {
                let aux = ChangeWindowAttributesAux::new().background_pixel(pixel);
                _ = conn.change_window_attributes(self.window, &aux);
                _ = conn.clear_area(false, self.window, 0, 0, 0, 0);
                self.color = Some(border.color);
            }
        }
        // The visible shape: four bars around the edge.
        let bar = |x: i32, y: i32, w: i32, h: i32| Rectangle {
            x: i16::try_from(x).unwrap_or(0),
            y: i16::try_from(y).unwrap_or(0),
            width: u16::try_from(w).unwrap_or(1).max(1),
            height: u16::try_from(h).unwrap_or(1).max(1),
        };
        let frame = [
            bar(0, 0, width, line),
            bar(0, height - line, width, line),
            bar(0, 0, line, height),
            bar(width - line, 0, line, height),
        ];
        _ = conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::BOUNDING,
            ClipOrdering::UNSORTED,
            self.window,
            0,
            0,
            &frame,
        );
        let aux = ConfigureWindowAux::new()
            .x(x)
            .y(y)
            .width(u32::try_from(width).unwrap_or(1).max(1))
            .height(u32::try_from(height).unwrap_or(1).max(1))
            .stack_mode(StackMode::ABOVE);
        _ = conn.configure_window(self.window, &aux);
        _ = conn.map_window(self.window);
        _ = conn.flush();
    }

    pub fn hide(&self, conn: &RustConnection) {
        _ = conn.unmap_window(self.window);
        _ = conn.flush();
    }
}
