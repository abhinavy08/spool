//! The notification-area icon and the overlay window.
//!
//! The overlay is a layered, topmost, click-through tool window that never
//! activates, so it floats over every app without taking focus. It belongs to
//! Spool's own process, which the window list skips, so Spool never tiles it.
//!
//! `unsafe` here is Win32 FFI with plain values and pointers to locals.

use std::ffi::c_void;

use spool_core::Command;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DT_CALCRECT, DT_EXPANDTABS, DT_LEFT, DT_NOPREFIX, DeleteObject, DrawTextW,
    EndPaint, FF_MODERN, FIXED_PITCH, FW_NORMAL, FillRect, GetDC, HDC, HFONT, InvalidateRect,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::WM_SPOOL_TRAY;
use crate::icon;
use crate::ui::{Anchor, MenuEntry, Overlay, Tray};

/// `text` as a NUL-terminated UTF-16 string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Spool's icon in the notification area, with its right-click menu.
pub struct TrayIcon {
    hwnd: HWND,
    icon: Option<HICON>,
    entries: Vec<MenuEntry>,
    tooltip: String,
}

impl TrayIcon {
    /// `hwnd` receives the icon's clicks as [`WM_SPOOL_TRAY`].
    pub fn new(hwnd: HWND) -> TrayIcon {
        let png = icon::png(&icon::app_icon(32));
        // SAFETY: `png` is a complete PNG; Windows copies it into the icon.
        let icon =
            unsafe { CreateIconFromResourceEx(&png, true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR) }
                .ok();
        let tray = TrayIcon {
            hwnd,
            icon,
            entries: Vec::new(),
            tooltip: "Spool".to_owned(),
        };
        tray.notify(NIM_ADD);
        tray
    }

    pub fn set(&mut self, tray: &Tray) {
        self.entries.clone_from(&tray.entries);
        self.tooltip.clone_from(&tray.tooltip);
        self.notify(NIM_MODIFY);
    }

    /// Explorer restarted: the icon has to be added again.
    pub fn readd(&self) {
        self.notify(NIM_ADD);
    }

    fn notify(&self, message: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE) {
        let mut tip = [0u16; 128];
        tip.iter_mut()
            .zip(self.tooltip.encode_utf16().take(127))
            .for_each(|(dst, src)| *dst = src);
        let data = NOTIFYICONDATAW {
            cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_SPOOL_TRAY,
            hIcon: self.icon.unwrap_or_default(),
            szTip: tip,
            ..Default::default()
        };
        // SAFETY: `data` is fully initialised and outlives the call.
        unsafe { _ = Shell_NotifyIconW(message, &data) };
    }

    /// Shows the menu at the pointer and waits for a pick. The menu runs its own
    /// modal loop, which drops thread messages meanwhile; the caller resyncs.
    pub fn pick(&self) -> Option<Command> {
        // SAFETY: a menu we create, show and destroy here; strings outlive each call.
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            for (i, entry) in self.entries.iter().enumerate() {
                _ = match entry {
                    MenuEntry::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()),
                    MenuEntry::Label(text) => {
                        let text = wide(text);
                        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(text.as_ptr()))
                    }
                    MenuEntry::Item { label, .. } => {
                        let text = wide(label);
                        AppendMenuW(menu, MF_STRING, i + 1, PCWSTR(text.as_ptr()))
                    }
                };
            }
            let mut at = POINT::default();
            _ = GetCursorPos(&mut at);
            // Without this, the menu won't close when the user clicks elsewhere.
            _ = SetForegroundWindow(self.hwnd);
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN;
            let picked = TrackPopupMenu(menu, flags, at.x, at.y, None, self.hwnd, None);
            _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            _ = DestroyMenu(menu);
            let index = usize::try_from(picked.0).ok()?.checked_sub(1)?;
            match self.entries.get(index)? {
                MenuEntry::Item { command, .. } => Some(*command),
                _ => None,
            }
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.notify(NIM_DELETE);
        if let Some(icon) = self.icon {
            // SAFETY: created in `new`, no longer used by the shell.
            unsafe { _ = DestroyIcon(icon) };
        }
    }
}

const PADDING: i32 = 18;
const BACKGROUND: COLORREF = COLORREF(0x0018_1818);
const FOREGROUND: COLORREF = COLORREF(0x00FF_FFFF);

/// The floating text panel. Its text lives in the window title, which is where
/// the window procedure reads it when painting.
pub struct OverlayWindow {
    hwnd: Option<HWND>,
}

impl OverlayWindow {
    pub fn new() -> OverlayWindow {
        // SAFETY: a class with a static name and our window procedure, then a
        // popup window of it that we destroy in Drop.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None).ok();
            let class = WNDCLASSW {
                lpfnWndProc: Some(overlay_wndproc),
                hInstance: instance.map(Into::into).unwrap_or_default(),
                lpszClassName: w!("SpoolOverlay"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let ex = WS_EX_LAYERED
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_TRANSPARENT;
            let hwnd = CreateWindowExW(
                ex,
                w!("SpoolOverlay"),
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
                _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 240, LWA_ALPHA);
                let round = DWMWCP_ROUND;
                _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&raw const round).cast::<c_void>(),
                    u32::try_from(size_of_val(&round)).unwrap_or(0),
                );
            }
            hwnd
        };
        OverlayWindow { hwnd }
    }

    pub fn show(&self, overlay: &Overlay) {
        let Some(hwnd) = self.hwnd else { return };
        let text = wide(&overlay.text);
        // SAFETY: plain calls on our own window; buffers outlive them.
        unsafe {
            _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
            let (w, h) = measure(hwnd, &overlay.text);
            let s = overlay.screen;
            let x = s.x + (s.width - f64::from(w)) / 2.0;
            let y = match overlay.anchor {
                Anchor::Center => s.y + (s.height - f64::from(h)) / 2.0,
                Anchor::Bottom => s.max_y() - f64::from(h) - s.height * 0.1,
            };
            _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                super::px(x),
                super::px(y),
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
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

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        if let Some(hwnd) = self.hwnd {
            // SAFETY: created by us on this thread.
            unsafe { _ = DestroyWindow(hwnd) };
        }
    }
}

/// A monospaced font sized for the window's monitor.
fn font(hwnd: HWND) -> HFONT {
    // SAFETY: plain queries; the caller deletes the font.
    unsafe {
        let dpi = i32::try_from(GetDpiForWindow(hwnd)).unwrap_or(96).max(96);
        CreateFontW(
            -(15 * dpi / 96),
            0,
            0,
            0,
            FW_NORMAL.0.try_into().unwrap_or(400),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            u32::from(FIXED_PITCH.0) | u32::from(FF_MODERN.0),
            w!("Consolas"),
        )
    }
}

/// The window size that fits `text` plus padding.
unsafe fn measure(hwnd: HWND, text: &str) -> (i32, i32) {
    let mut buffer: Vec<u16> = text.encode_utf16().collect();
    let mut rect = RECT::default();
    // SAFETY: a screen-compatible DC for our window, released below; the font
    // is selected out again before it is deleted.
    unsafe {
        let dc = GetDC(Some(hwnd));
        let font = font(hwnd);
        let old = SelectObject(dc, font.into());
        DrawTextW(
            dc,
            &mut buffer,
            &mut rect,
            DT_CALCRECT | DT_LEFT | DT_NOPREFIX | DT_EXPANDTABS,
        );
        SelectObject(dc, old);
        _ = DeleteObject(font.into());
        ReleaseDC(Some(hwnd), dc);
    }
    (rect.right + 2 * PADDING, rect.bottom + 2 * PADDING)
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            // SAFETY: the standard paint sequence on our own window.
            unsafe { paint(hwnd) };
            LRESULT(0)
        }
        // Clicks fall through to whatever is underneath.
        WM_NCHITTEST => LRESULT(-1), // HTTRANSPARENT
        // SAFETY: default handling for everything else.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn paint(hwnd: HWND) {
    // SAFETY: Begin/EndPaint bracket the drawing; GDI objects are deleted after
    // being selected out.
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc: HDC = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        _ = GetClientRect(hwnd, &mut client);
        let brush = CreateSolidBrush(BACKGROUND);
        FillRect(dc, &client, brush);
        _ = DeleteObject(brush.into());

        let len = usize::try_from(GetWindowTextLengthW(hwnd)).unwrap_or(0);
        let mut text = vec![0u16; len + 1];
        let copied = usize::try_from(GetWindowTextW(hwnd, &mut text)).unwrap_or(0);
        text.truncate(copied);

        let font = font(hwnd);
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, FOREGROUND);
        let mut area = RECT {
            left: client.left + PADDING,
            top: client.top + PADDING,
            right: client.right - PADDING,
            bottom: client.bottom - PADDING,
        };
        DrawTextW(
            dc,
            &mut text,
            &mut area,
            DT_LEFT | DT_NOPREFIX | DT_EXPANDTABS,
        );
        SelectObject(dc, old);
        _ = DeleteObject(font.into());
        _ = EndPaint(hwnd, &ps);
    }
}
