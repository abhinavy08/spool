//! The overview window: a layered, topmost tool window that never activates.
//! It ignores the mouse while glancing (`WS_EX_TRANSPARENT`) and takes clicks
//! when pinned; a click is posted to the main thread as [`WM_SPOOL_MAP_CLICK`].
//!
//! The window procedure paints from the [`Minimap`] the window owns: its
//! `GWLP_USERDATA` points at a `RefCell` boxed in [`MapWindow`], which outlives
//! the window (Drop destroys the window first). Everything runs on the one UI
//! thread, so the cell is never borrowed twice at once.
//!
//! `unsafe` here is Win32 FFI with plain values and pointers to locals.

use std::cell::RefCell;
use std::ffi::c_void;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen, CreateSolidBrush,
    DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FONT_WEIGHT, FW_NORMAL,
    FW_SEMIBOLD, FillRect, GetStockObject, HDC, HFONT, InvalidateRect, NULL_PEN,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, RoundRect, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::{WM_SPOOL_MAP_CLICK, px};
use crate::minimap::{
    Align, BACKDROP, HINT, MapMode, Minimap, Rgb, Rgba, TEXT, TITLE_ALPHA, Tone, ViewMark,
};

fn colorref(Rgb(r, g, b): Rgb) -> COLORREF {
    COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16))
}

fn win_rect(r: spool_core::Rect) -> RECT {
    RECT {
        left: px(r.x),
        top: px(r.y),
        right: px(r.max_x()),
        bottom: px(r.max_y()),
    }
}

pub struct MapWindow {
    hwnd: Option<HWND>,
    /// What the window paints; boxed so its address is stable for the window.
    map: Box<RefCell<Option<Minimap>>>,
}

impl MapWindow {
    pub fn new() -> MapWindow {
        let map: Box<RefCell<Option<Minimap>>> = Box::new(RefCell::new(None));
        // SAFETY: a class with a static name and our window procedure, then a
        // popup of it, destroyed in Drop before `map` is freed.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None).ok();
            let class = WNDCLASSW {
                lpfnWndProc: Some(map_wndproc),
                hInstance: instance.map(Into::into).unwrap_or_default(),
                lpszClassName: w!("SpoolMap"),
                hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&class);
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(
                ex,
                w!("SpoolMap"),
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                instance.map(Into::into),
                None,
            )
            .ok();
            if let Some(hwnd) = hwnd {
                _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 245, LWA_ALPHA);
                let round = DWMWCP_ROUND;
                _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&raw const round).cast::<c_void>(),
                    u32::try_from(size_of_val(&round)).unwrap_or(0),
                );
                // The slot holds an integer: expose the pointer's provenance so
                // the window procedure can turn it back into a pointer.
                let cell: *const RefCell<Option<Minimap>> = &raw const *map;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cell.expose_provenance().cast_signed());
            }
            hwnd
        };
        MapWindow { hwnd, map }
    }

    pub fn show(&self, map: &Minimap) {
        let Some(hwnd) = self.hwnd else { return };
        if let Ok(mut slot) = self.map.try_borrow_mut() {
            *slot = Some(map.clone());
        }
        let f = win_rect(map.frame);
        // SAFETY: plain calls on our own window.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let transparent = isize::try_from(WS_EX_TRANSPARENT.0).unwrap_or(0);
            let ex = match map.mode {
                MapMode::Glance => ex | transparent,
                MapMode::Pinned => ex & !transparent,
            };
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                f.left,
                f.top,
                f.right - f.left,
                f.bottom - f.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            _ = InvalidateRect(Some(hwnd), None, true);
        }
    }

    pub fn hide(&self) {
        if let Some(hwnd) = self.hwnd {
            // SAFETY: our own window.
            unsafe { _ = ShowWindow(hwnd, SW_HIDE) };
        }
    }
}

impl Drop for MapWindow {
    fn drop(&mut self) {
        if let Some(hwnd) = self.hwnd {
            // SAFETY: created by us on this thread; afterwards nothing reads `map`.
            unsafe { _ = DestroyWindow(hwnd) };
        }
    }
}

unsafe extern "system" fn map_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            // SAFETY: GWLP_USERDATA is 0 or the cell `MapWindow` keeps alive
            // for as long as this window exists.
            let cell = unsafe {
                let slot = GetWindowLongPtrW(hwnd, GWLP_USERDATA).cast_unsigned();
                std::ptr::with_exposed_provenance::<RefCell<Option<Minimap>>>(slot).as_ref()
            };
            // SAFETY: the standard paint sequence on our own window.
            unsafe {
                paint(
                    hwnd,
                    cell.and_then(|c| c.try_borrow().ok())
                        .as_deref()
                        .and_then(Option::as_ref),
                )
            };
            LRESULT(0)
        }
        // Clicking must not take focus from the app being used.
        WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
        WM_LBUTTONDOWN => {
            // Passed on as is: the main loop decodes the client coordinates.
            // SAFETY: posting to our own thread.
            unsafe {
                _ = PostThreadMessageW(GetCurrentThreadId(), WM_SPOOL_MAP_CLICK, WPARAM(0), lparam)
            };
            LRESULT(0)
        }
        // SAFETY: default handling for everything else.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// A Segoe UI font `size` points tall at `scale`; the caller deletes it.
fn font(scale: f64, size: f64, weight: FONT_WEIGHT) -> HFONT {
    // SAFETY: plain font creation.
    unsafe {
        CreateFontW(
            -px(size * scale),
            0,
            0,
            0,
            weight.0.try_into().unwrap_or(400),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        )
    }
}

/// A filled rounded rectangle, outlined in `edge` (colour, width) if given.
///
/// # Safety
/// `dc` is a live device context.
unsafe fn round_rect(
    dc: HDC,
    r: spool_core::Rect,
    fill: Rgb,
    edge: Option<(Rgb, f64)>,
    radius: f64,
) {
    let r = win_rect(r);
    let d = px(2.0 * radius);
    // SAFETY: every object created here is selected out again and deleted.
    unsafe {
        let brush = CreateSolidBrush(colorref(fill));
        let pen = edge.map(|(color, width)| CreatePen(PS_SOLID, px(width).max(1), colorref(color)));
        let old_brush = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, pen.map_or(GetStockObject(NULL_PEN), Into::into));
        _ = RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, d, d);
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        _ = DeleteObject(brush.into());
        if let Some(pen) = pen {
            _ = DeleteObject(pen.into());
        }
    }
}

/// One line of text in `area`, centred vertically, cut short with an ellipsis.
///
/// # Safety
/// `dc` is a live device context.
unsafe fn line(dc: HDC, text: &str, area: spool_core::Rect, font: HFONT, color: Rgb, align: Align) {
    let align: DRAW_TEXT_FORMAT = match align {
        Align::Left => DT_LEFT,
        Align::Center => DT_CENTER,
        Align::Right => DT_RIGHT,
    };
    let mut area = win_rect(area);
    let mut text: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: the font is selected out again before returning.
    unsafe {
        let old = SelectObject(dc, font.into());
        SetTextColor(dc, colorref(color));
        DrawTextW(
            dc,
            &mut text,
            &mut area,
            align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(dc, old);
    }
}

unsafe fn paint(hwnd: HWND, map: Option<&Minimap>) {
    // SAFETY: Begin/EndPaint bracket the drawing; every GDI object we create is
    // selected out again and deleted.
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc: HDC = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        _ = GetClientRect(hwnd, &mut client);
        let background = CreateSolidBrush(colorref(BACKDROP));
        FillRect(dc, &client, background);
        _ = DeleteObject(background.into());
        if let Some(map) = map {
            let k = map.scale;
            SetBkMode(dc, TRANSPARENT);
            let name_font = font(k, 13.0, FW_SEMIBOLD);
            let title_font = font(k, 12.0, FW_NORMAL);
            let hint_font = font(k, 12.0, FW_NORMAL);
            let mark = |dc| {
                round_rect(
                    dc,
                    map.view,
                    map.view_mark.fill().over(BACKDROP),
                    map.view_mark.edge().map(|e| (e.over(BACKDROP), k)),
                    map.view_mark.radius() * k,
                );
            };
            if map.view_mark == ViewMark::Lens {
                mark(dc);
            }
            for tile in &map.tiles {
                let look = tile.look;
                let ring = look.ring().map(|c| (c, 2.0 * k));
                round_rect(dc, tile.rect, look.flat_fill(), ring, tile.radius);
                // No icons from GDI: the app's first letter on a chip instead.
                if let Some(at) = tile.icon {
                    round_rect(dc, at, look.flat_chip(), None, 5.0 * k);
                    line(
                        dc,
                        &tile.letter,
                        at,
                        name_font,
                        look.flat_text(),
                        Align::Center,
                    );
                }
                if !tile.label.is_empty() {
                    line(
                        dc,
                        &tile.label,
                        tile.name_rect,
                        name_font,
                        look.flat_text(),
                        Align::Left,
                    );
                }
                if let Some(at) = tile.title_rect.filter(|_| !tile.title.is_empty()) {
                    let faint = Rgba::new(TEXT, look.text().alpha * TITLE_ALPHA);
                    line(
                        dc,
                        &tile.title,
                        at,
                        title_font,
                        faint.over(look.flat_fill()),
                        Align::Left,
                    );
                }
            }
            if map.view_mark == ViewMark::Bar {
                mark(dc);
            }
            for note in &map.notes {
                let (font, color) = match note.tone {
                    Tone::Strong => (name_font, TEXT),
                    Tone::Hint => (hint_font, HINT.over(BACKDROP)),
                };
                line(dc, &note.text, note.rect, font, color, note.align);
            }
            _ = DeleteObject(name_font.into());
            _ = DeleteObject(title_font.into());
            _ = DeleteObject(hint_font.into());
        }
        _ = EndPaint(hwnd, &ps);
    }
}

/// The client point packed in a mouse message's `lParam`: two signed 16-bit
/// words, x low and y high.
pub fn click_point(lparam: LPARAM) -> spool_core::Point {
    let word = |shift: u32| {
        let bits = u16::try_from((lparam.0 >> shift) & 0xFFFF).unwrap_or(0);
        f64::from(bits.cast_signed())
    };
    spool_core::Point::new(word(0), word(16))
}
