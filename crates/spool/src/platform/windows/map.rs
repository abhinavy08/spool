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
    DEFAULT_CHARSET, DT_BOTTOM, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_TOP,
    DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FW_NORMAL, FW_SEMIBOLD, FillRect,
    GetStockObject, HDC, HFONT, InvalidateRect, NULL_BRUSH, NULL_PEN, OUT_DEFAULT_PRECIS,
    PAINTSTRUCT, PS_SOLID, RoundRect, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::{WM_SPOOL_MAP_CLICK, px};
use crate::minimap::{MapMode, Minimap, PANEL, Rgb, VIEW_FRAME};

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

/// Which line of a tile's text.
#[derive(Clone, Copy)]
enum Line {
    Name,
    Title,
}

/// The app name's font, or with [`Line::Title`] the smaller, lighter one for
/// the window's title.
fn label_font(scale: f64, line: Line) -> HFONT {
    let (size, weight) = match line {
        Line::Name => (14.0, FW_SEMIBOLD),
        Line::Title => (12.0, FW_NORMAL),
    };
    // SAFETY: plain font creation; the caller deletes it.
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

unsafe fn paint(hwnd: HWND, map: Option<&Minimap>) {
    // SAFETY: Begin/EndPaint bracket the drawing; every GDI object we create is
    // selected out again and deleted.
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc: HDC = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        _ = GetClientRect(hwnd, &mut client);
        let background = CreateSolidBrush(colorref(PANEL));
        FillRect(dc, &client, background);
        _ = DeleteObject(background.into());
        if let Some(map) = map {
            let scale = map.scale;
            let radius = px(8.0 * scale);
            let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
            let font = label_font(scale, Line::Name);
            let title_font = label_font(scale, Line::Title);
            let old_font = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            for tile in &map.tiles {
                let r = win_rect(tile.rect);
                let brush = CreateSolidBrush(colorref(tile.look.fill()));
                let old_brush = SelectObject(dc, brush.into());
                _ = RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, radius, radius);
                SelectObject(dc, old_brush);
                _ = DeleteObject(brush.into());
                if !tile.label.is_empty() {
                    SetTextColor(dc, colorref(tile.look.text()));
                    let inset = px(3.0 * scale);
                    let area = RECT {
                        left: r.left + inset,
                        right: r.right - inset,
                        ..r
                    };
                    let format = DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
                    let draw = |text: &str, mut area: RECT, align| {
                        let mut text: Vec<u16> = text.encode_utf16().collect();
                        DrawTextW(dc, &mut text, &mut area, format | align);
                    };
                    if tile.title.is_empty() {
                        draw(&tile.label, area, DT_VCENTER);
                    } else {
                        // The name just above the middle, the title just below.
                        let middle = (area.top + area.bottom) / 2;
                        draw(
                            &tile.label,
                            RECT {
                                bottom: middle,
                                ..area
                            },
                            DT_BOTTOM,
                        );
                        SelectObject(dc, title_font.into());
                        draw(
                            &tile.title,
                            RECT {
                                top: middle,
                                ..area
                            },
                            DT_TOP,
                        );
                        SelectObject(dc, font.into());
                    }
                }
            }
            let pen = CreatePen(PS_SOLID, px(2.0 * scale), colorref(VIEW_FRAME));
            SelectObject(dc, pen.into());
            let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let v = win_rect(map.view);
            _ = RoundRect(dc, v.left, v.top, v.right, v.bottom, radius + 4, radius + 4);
            SelectObject(dc, old_brush);
            SelectObject(dc, old_font);
            SelectObject(dc, old_pen);
            _ = DeleteObject(font.into());
            _ = DeleteObject(title_font.into());
            _ = DeleteObject(pen.into());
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
