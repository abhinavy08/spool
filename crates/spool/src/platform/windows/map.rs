//! Spool's panels (overview, shortcut sheet, hint bar...): each a layered,
//! topmost tool window that never activates. One that takes no clicks ignores
//! the mouse (`WS_EX_TRANSPARENT`); in one that does, a click is posted to the
//! main thread as [`WM_SPOOL_MAP_CLICK`], with the panel's slot in `wParam`.
//!
//! The window procedure paints from the [`Scene`] the window owns: its
//! `GWLP_USERDATA` points at the [`Painted`] boxed in [`SceneWindow`], which
//! outlives the window (Drop destroys the window first). Everything runs on
//! the one UI thread, so the cell is never borrowed twice at once.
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
    DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteObject, DrawTextW,
    EndPaint, FONT_WEIGHT, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, FillRect, GetStockObject, HDC, HFONT,
    InvalidateRect, NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, RoundRect, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::{WM_SPOOL_MAP_CLICK, px};
use crate::minimap::{Align, BACKDROP, Rgb};
use crate::scene::{Clicks, Item, Lines, Scene, Slot, Text, Weight};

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

/// What a panel's window paints, and which panel it is.
struct Painted {
    slot: Slot,
    scene: RefCell<Option<Scene>>,
}

pub struct SceneWindow {
    hwnd: Option<HWND>,
    /// Boxed so its address is stable for the window.
    painted: Box<Painted>,
}

impl SceneWindow {
    pub fn new(slot: Slot) -> SceneWindow {
        let painted = Box::new(Painted {
            slot,
            scene: RefCell::new(None),
        });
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
                let cell: *const Painted = &raw const *painted;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cell.expose_provenance().cast_signed());
            }
            hwnd
        };
        SceneWindow { hwnd, painted }
    }

    pub fn show(&self, scene: &Scene) {
        let Some(hwnd) = self.hwnd else { return };
        if let Ok(mut slot) = self.painted.scene.try_borrow_mut() {
            *slot = Some(scene.clone());
        }
        let f = win_rect(scene.frame);
        // SAFETY: plain calls on our own window.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let transparent = isize::try_from(WS_EX_TRANSPARENT.0).unwrap_or(0);
            let ex = match scene.clicks {
                Clicks::Pass => ex | transparent,
                Clicks::Take => ex & !transparent,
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

impl Drop for SceneWindow {
    fn drop(&mut self) {
        if let Some(hwnd) = self.hwnd {
            // SAFETY: created by us on this thread; afterwards nothing reads `painted`.
            unsafe { _ = DestroyWindow(hwnd) };
        }
    }
}

/// The [`Painted`] behind one of our windows.
///
/// # Safety
/// `hwnd` is a window [`SceneWindow`] made: its GWLP_USERDATA is 0 or the
/// box it keeps alive for as long as the window exists.
unsafe fn painted<'a>(hwnd: HWND) -> Option<&'a Painted> {
    // SAFETY: as the caller promises.
    unsafe {
        let slot = GetWindowLongPtrW(hwnd, GWLP_USERDATA).cast_unsigned();
        std::ptr::with_exposed_provenance::<Painted>(slot).as_ref()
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
            // SAFETY: only our windows use this procedure.
            let painted = unsafe { painted(hwnd) };
            let scene = painted.and_then(|p| p.scene.try_borrow().ok());
            // SAFETY: the standard paint sequence on our own window.
            unsafe { paint(hwnd, scene.as_deref().and_then(Option::as_ref)) };
            LRESULT(0)
        }
        // Clicking must not take focus from the app being used.
        WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
        WM_LBUTTONDOWN => {
            // Passed on as is: the main loop decodes the client coordinates.
            // SAFETY: only our windows use this procedure; posting to our own thread.
            unsafe {
                if let Some(painted) = painted(hwnd) {
                    let slot = WPARAM(painted.slot.index());
                    _ = PostThreadMessageW(GetCurrentThreadId(), WM_SPOOL_MAP_CLICK, slot, lparam);
                }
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

/// Text in its area, cut short with an ellipsis; one line centred
/// vertically, or up to two wrapped lines centred as a block.
///
/// # Safety
/// `dc` is a live device context.
unsafe fn text(dc: HDC, text: &Text) {
    let align: DRAW_TEXT_FORMAT = match text.align {
        Align::Left => DT_LEFT,
        Align::Center => DT_CENTER,
        Align::Right => DT_RIGHT,
    };
    let weight = match text.weight {
        Weight::Regular => FW_NORMAL,
        Weight::Medium => FW_MEDIUM,
        Weight::Semibold => FW_SEMIBOLD,
    };
    // Sizes are already scaled.
    let font = font(1.0, text.size * 1.08, weight);
    let mut area = win_rect(text.rect);
    let mut chars: Vec<u16> = text.text.encode_utf16().collect();
    let format = align | DT_END_ELLIPSIS | DT_NOPREFIX;
    // SAFETY: the font is selected out again and deleted before returning.
    unsafe {
        let old = SelectObject(dc, font.into());
        SetTextColor(dc, colorref(text.color.flat));
        match text.lines {
            Lines::One => {
                DrawTextW(
                    dc,
                    &mut chars,
                    &mut area,
                    format | DT_VCENTER | DT_SINGLELINE,
                );
            }
            Lines::Two => {
                let mut measured = area;
                DrawTextW(
                    dc,
                    &mut chars,
                    &mut measured,
                    format | DT_WORDBREAK | DT_CALCRECT,
                );
                let line = px(text.size * 1.3);
                let height = (measured.bottom - measured.top).min(2 * line);
                area.top += ((area.bottom - area.top) - height).max(0) / 2;
                area.bottom = area.top + height;
                DrawTextW(dc, &mut chars, &mut area, format | DT_WORDBREAK);
            }
        }
        SelectObject(dc, old);
        _ = DeleteObject(font.into());
    }
}

unsafe fn paint(hwnd: HWND, scene: Option<&Scene>) {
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
        if let Some(scene) = scene {
            let k = scene.scale;
            SetBkMode(dc, TRANSPARENT);
            for item in &scene.items {
                match item {
                    Item::Shape(shape) => round_rect(
                        dc,
                        shape.rect,
                        shape.fill.flat,
                        shape.edge.map(|(paint, width)| (paint.flat, width)),
                        shape.radius,
                    ),
                    Item::Text(t) => text(dc, t),
                    // No icons from GDI: the app's first letter on a chip instead.
                    Item::Icon(icon) => {
                        round_rect(dc, icon.rect, icon.chip.flat, None, 5.0 * k);
                        text(
                            dc,
                            &Text {
                                rect: icon.rect,
                                text: icon.letter.clone(),
                                size: icon.rect.height * 0.55,
                                weight: Weight::Semibold,
                                color: icon.ink,
                                under: icon.chip.flat,
                                align: Align::Center,
                                lines: Lines::One,
                            },
                        );
                    }
                }
            }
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
