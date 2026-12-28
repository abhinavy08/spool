//! The tray icon (StatusNotifierItem over D-Bus, through `ksni`) and the
//! overlay (an override-redirect X window, which the window manager leaves alone
//! and which is never in `_NET_CLIENT_LIST`, so Spool doesn't tile it).

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use ksni::blocking::{Handle, TrayMethods};
use spool_core::Command;
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Char2b, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, Font, Gcontext, StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use crate::icon;
use crate::ui::{Anchor, MenuEntry, Overlay, Tray};

/// How a tray menu pick reaches the main loop: the command goes down the
/// channel, and a byte on the pipe wakes the loop's `poll`.
#[derive(Clone)]
pub struct Picks {
    pub commands: Sender<Command>,
    pub wake: Arc<OwnedFd>,
}

impl Picks {
    fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            _ = rustix::io::write(&*self.wake, &[1]);
        }
    }
}

pub struct SpoolTray {
    tray: Tray,
    icon: Vec<ksni::Icon>,
    picks: Picks,
}

impl ksni::Tray for SpoolTray {
    fn id(&self) -> String {
        "spool".into()
    }

    fn title(&self) -> String {
        "Spool".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.tray.tooltip.clone(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        self.tray
            .entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Separator => ksni::MenuItem::Separator,
                MenuEntry::Label(text) => ksni::menu::StandardItem {
                    label: text.clone(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                MenuEntry::Item { label, command } => {
                    let command = *command;
                    ksni::menu::StandardItem {
                        label: label.clone(),
                        activate: Box::new(move |this: &mut SpoolTray, _| this.picks.send(command)),
                        ..Default::default()
                    }
                    .into()
                }
            })
            .collect()
    }
}

/// ARGB32 in network byte order, as StatusNotifierItem wants it.
fn sni_icon(size: u32) -> ksni::Icon {
    let image = icon::app_icon(size);
    let data = image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[r, g, b, a]| [a, r, g, b])
        .collect();
    let side = i32::try_from(size).unwrap_or(0);
    ksni::Icon {
        width: side,
        height: side,
        data,
    }
}

pub enum TrayIcon {
    Running(Handle<SpoolTray>),
    /// No tray host (GNOME without the AppIndicator extension, a bare WM):
    /// reported once, then not retried.
    Unavailable,
}

impl TrayIcon {
    pub fn spawn(tray: &Tray, picks: Picks) -> TrayIcon {
        let service = SpoolTray {
            tray: tray.clone(),
            icon: [22, 32, 48, 64].map(sni_icon).to_vec(),
            picks,
        };
        match service.spawn() {
            Ok(handle) => TrayIcon::Running(handle),
            Err(err) => {
                tracing::warn!(
                    "no tray icon: {err} (on GNOME, install the AppIndicator extension); \
                     the shortcuts still work, ctrl+alt+/ lists them"
                );
                TrayIcon::Unavailable
            }
        }
    }

    pub fn set(&self, tray: &Tray) {
        if let TrayIcon::Running(handle) = self {
            let tray = tray.clone();
            handle.update(move |service: &mut SpoolTray| service.tray = tray);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if let TrayIcon::Running(handle) = self {
            // Not waited on: the process is about to exit anyway.
            drop(handle.shutdown());
        }
    }
}

const PADDING: i16 = 16;

/// Fonts to try, best first. Core X fonts: Xft would need another dependency.
const FONTS: [(&str, Glyphs); 3] = [
    (
        "-misc-fixed-medium-r-normal--18-*-*-*-*-*-iso10646-1",
        Glyphs::Unicode,
    ),
    (
        "-*-fixed-medium-r-*-*-18-*-*-*-*-*-iso10646-1",
        Glyphs::Unicode,
    ),
    ("fixed", Glyphs::Ascii),
];

#[derive(Clone, Copy, PartialEq)]
pub enum Glyphs {
    Unicode,
    Ascii,
}

/// The text panel, drawn with a core X font.
pub struct OverlayWindow {
    window: Window,
    gc: Gcontext,
    glyphs: Glyphs,
    advance: i16,
    ascent: i16,
    line_height: i16,
    lines: Vec<Vec<Char2b>>,
}

impl OverlayWindow {
    pub fn create(conn: &RustConnection, root: Window) -> Option<OverlayWindow> {
        let screen = conn.setup().roots.first()?;
        let colormap = screen.default_colormap;
        let pixel = |r: u16, g: u16, b: u16, fallback: u32| {
            conn.alloc_color(colormap, r, g, b)
                .ok()
                .and_then(|c| c.reply().ok())
                .map_or(fallback, |c| c.pixel)
        };
        let background = pixel(0x1800, 0x1800, 0x1800, screen.black_pixel);
        let foreground = pixel(0xffff, 0xffff, 0xffff, screen.white_pixel);
        let (font, glyphs) = open_font(conn)?;
        let metrics = conn.query_font(font).ok()?.reply().ok()?;

        let window = conn.generate_id().ok()?;
        let aux = CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(background)
            .event_mask(EventMask::EXPOSURE);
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
        // An empty input shape: clicks go to whatever is underneath.
        _ = conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        );
        let gc = conn.generate_id().ok()?;
        let gc_aux = CreateGCAux::new()
            .foreground(foreground)
            .background(background)
            .font(font);
        conn.create_gc(gc, window, &gc_aux).ok()?;
        _ = conn.close_font(font);
        Some(OverlayWindow {
            window,
            gc,
            glyphs,
            advance: metrics.max_bounds.character_width.max(1),
            ascent: metrics.font_ascent,
            line_height: metrics.font_ascent + metrics.font_descent,
            lines: Vec::new(),
        })
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn show(&mut self, conn: &RustConnection, overlay: &Overlay) {
        self.lines = overlay
            .text
            .lines()
            .map(|line| encode(line, self.glyphs))
            .collect();
        let columns = self.lines.iter().map(Vec::len).max().unwrap_or(0);
        let columns = i16::try_from(columns).unwrap_or(i16::MAX);
        let rows = i16::try_from(self.lines.len()).unwrap_or(i16::MAX);
        let width = columns
            .saturating_mul(self.advance)
            .saturating_add(2 * PADDING);
        let height = rows
            .saturating_mul(self.line_height)
            .saturating_add(2 * PADDING);
        let s = overlay.screen;
        let (w, h) = (f64::from(width), f64::from(height));
        let x = s.x + (s.width - w) / 2.0;
        let y = match overlay.anchor {
            Anchor::Center => s.y + (s.height - h) / 2.0,
            Anchor::Bottom => s.max_y() - h - s.height * 0.1,
        };
        let aux = ConfigureWindowAux::new()
            .x(super::px(x))
            .y(super::px(y))
            .width(u32::try_from(width).unwrap_or(1))
            .height(u32::try_from(height).unwrap_or(1))
            .stack_mode(StackMode::ABOVE);
        _ = conn.configure_window(self.window, &aux);
        _ = conn.map_window(self.window);
        self.draw(conn);
    }

    pub fn hide(&self, conn: &RustConnection) {
        _ = conn.unmap_window(self.window);
    }

    /// Paints the text; also the answer to every Expose.
    pub fn draw(&self, conn: &RustConnection) {
        for (row, line) in (0i16..).zip(&self.lines) {
            let y = PADDING + self.ascent + row * self.line_height;
            // ImageText16 takes at most 255 characters per request.
            line.chunks(255)
                .zip((0i16..).step_by(255))
                .for_each(|(chunk, col)| {
                    let x = PADDING + col.saturating_mul(self.advance);
                    _ = conn.image_text16(self.window, self.gc, x, y, chunk);
                });
        }
        _ = conn.flush();
    }
}

pub fn open_font(conn: &RustConnection) -> Option<(Font, Glyphs)> {
    FONTS.iter().find_map(|(name, glyphs)| {
        let font = conn.generate_id().ok()?;
        conn.open_font(font, name.as_bytes())
            .ok()?
            .check()
            .ok()
            .map(|()| (font, *glyphs))
    })
}

/// UCS-2 for an iso10646 font; ASCII stand-ins where only Latin-1 is available.
/// The warning sign is replaced either way: the classic fixed fonts lack it.
pub fn encode(line: &str, glyphs: Glyphs) -> Vec<Char2b> {
    let ascii = |c: char| -> &'static str {
        match c {
            '●' => "*",
            '○' => "o",
            '←' => "<",
            '→' => ">",
            '↑' => "^",
            '↓' => "v",
            '…' => "...",
            '“' | '”' => "\"",
            '·' => "-",
            _ => "?",
        }
    };
    let mut text = String::with_capacity(line.len());
    for c in line.chars() {
        match c {
            '⚠' => text.push('!'),
            c if c.is_ascii() || (glyphs == Glyphs::Unicode && u32::from(c) <= 0xFFFF) => {
                text.push(c);
            }
            c => text.push_str(ascii(c)),
        }
    }
    text.encode_utf16()
        .map(|unit| {
            let [byte1, byte2] = unit.to_be_bytes();
            Char2b { byte1, byte2 }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(chars: &[Char2b]) -> String {
        let units: Vec<u16> = chars
            .iter()
            .map(|c| u16::from_be_bytes([c.byte1, c.byte2]))
            .collect();
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn overlay_text_falls_back_to_ascii_without_a_unicode_font() {
        let line = "○ ● ○   2 / 3  ⚠ ←";
        assert_eq!(decode(&encode(line, Glyphs::Ascii)), "o * o   2 / 3  ! <");
        assert_eq!(decode(&encode(line, Glyphs::Unicode)), "○ ● ○   2 / 3  ! ←");
    }
}
