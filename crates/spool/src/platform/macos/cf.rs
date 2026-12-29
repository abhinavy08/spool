//! Safe wrappers over `sys`: an owned CoreFoundation reference, AX elements and
//! per-app AX observers.

use std::ffi::{c_char, c_void};
use std::ptr::{self, NonNull};
use std::rc::Rc;

use spool_core::{Rect, WindowId};

use super::sys::*;
use super::{AxNote, Inbox, Raw};

/// An owned (+1) CoreFoundation reference, released on drop.
pub struct Cf(NonNull<c_void>);

impl Cf {
    /// Takes ownership of a reference from a Create or Copy function.
    ///
    /// # Safety
    /// `ptr` must be null or a CF object the caller owns a reference to.
    pub unsafe fn owned(ptr: CFTypeRef) -> Option<Cf> {
        NonNull::new(ptr.cast_mut()).map(Cf)
    }

    /// Retains a borrowed reference from a Get function.
    ///
    /// # Safety
    /// `ptr` must be null or a live CF object.
    pub unsafe fn retained(ptr: CFTypeRef) -> Option<Cf> {
        // SAFETY: ptr is a live CF object per the contract; the retain is balanced by Drop.
        NonNull::new(ptr.cast_mut()).map(|p| unsafe {
            CFRetain(p.as_ptr());
            Cf(p)
        })
    }

    pub fn as_ptr(&self) -> CFTypeRef {
        self.0.as_ptr().cast_const()
    }

    pub fn string(text: &str) -> Option<Cf> {
        let len = CFIndex::try_from(text.len()).ok()?;
        // SAFETY: bytes/len describe a valid UTF-8 buffer; the result is +1 (Create rule).
        unsafe {
            Cf::owned(CFStringCreateWithBytes(
                ptr::null(),
                text.as_ptr(),
                len,
                kCFStringEncodingUTF8,
                0,
            ))
        }
    }

    fn has_type(&self, type_id: CFTypeID) -> bool {
        // SAFETY: self is a live CF object.
        unsafe { CFGetTypeID(self.as_ptr()) == type_id }
    }

    pub fn to_bool(&self) -> Option<bool> {
        // SAFETY: type checked before reading.
        unsafe {
            self.has_type(CFBooleanGetTypeID())
                .then(|| CFBooleanGetValue(self.as_ptr()) != 0)
        }
    }

    pub fn to_string_lossy(&self) -> Option<String> {
        // SAFETY: type checked; the buffer is sized by CFStringGetMaximumSizeForEncoding + NUL.
        unsafe {
            if !self.has_type(CFStringGetTypeID()) {
                return None;
            }
            let max = CFStringGetMaximumSizeForEncoding(
                CFStringGetLength(self.as_ptr()),
                kCFStringEncodingUTF8,
            ) + 1;
            let mut buf = vec![0u8; usize::try_from(max).ok()?];
            if CFStringGetCString(
                self.as_ptr(),
                buf.as_mut_ptr().cast::<c_char>(),
                max,
                kCFStringEncodingUTF8,
            ) == 0
            {
                return None;
            }
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            buf.truncate(end);
            String::from_utf8(buf).ok()
        }
    }

    /// Whether this is an AX element (a missing AX attribute comes back as an
    /// AXValue holding an error instead).
    pub fn is_element(&self) -> bool {
        // SAFETY: a type id query on a live object.
        self.has_type(unsafe { AXUIElementGetTypeID() })
    }

    /// The value of an integer CFNumber.
    pub fn to_i64(&self) -> Option<i64> {
        let mut out: i64 = 0;
        // SAFETY: type checked; `out` is a live i64, the size kCFNumberSInt64Type writes.
        unsafe {
            (self.has_type(CFNumberGetTypeID())
                && CFNumberGetValue(self.as_ptr(), kCFNumberSInt64Type, (&raw mut out).cast()) != 0)
                .then_some(out)
        }
    }

    /// A CFDictionary's value for `key`, retained (None for a missing key or a
    /// non-dictionary).
    pub fn dict_value(&self, key: &Cf) -> Option<Cf> {
        // SAFETY: type checked; the value is Get-rule borrowed and retained here.
        unsafe {
            if !self.has_type(CFDictionaryGetTypeID()) {
                return None;
            }
            Cf::retained(CFDictionaryGetValue(self.as_ptr(), key.as_ptr()))
        }
    }

    /// The items of a CFArray (empty for anything else), each retained.
    pub fn array_items(&self) -> Vec<Cf> {
        // SAFETY: type checked; indices are within CFArrayGetCount; items are Get-rule borrowed.
        unsafe {
            if !self.has_type(CFArrayGetTypeID()) {
                return Vec::new();
            }
            (0..CFArrayGetCount(self.as_ptr()))
                .filter_map(|i| Cf::retained(CFArrayGetValueAtIndex(self.as_ptr(), i)))
                .collect()
        }
    }

    pub fn array(items: &[CFTypeRef]) -> Option<Cf> {
        let count = CFIndex::try_from(items.len()).ok()?;
        // SAFETY: items are live CF objects; kCFTypeArrayCallBacks retains them; +1 result.
        unsafe {
            Cf::owned(CFArrayCreate(
                ptr::null(),
                items.as_ptr(),
                count,
                &raw const kCFTypeArrayCallBacks,
            ))
        }
    }
}

impl Clone for Cf {
    fn clone(&self) -> Self {
        // SAFETY: self is live; the new reference is balanced by its own Drop.
        unsafe { CFRetain(self.as_ptr()) };
        Cf(self.0)
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: we own exactly one reference.
        unsafe { CFRelease(self.as_ptr()) }
    }
}

/// What one round trip tells us about a window.
pub struct WindowSnapshot {
    pub role: Option<String>,
    pub subrole: Option<String>,
    pub minimized: bool,
    pub fullscreen: bool,
    pub frame: Option<Rect>,
    /// Blocks its app until answered.
    pub modal: bool,
    /// Has any of the close, minimise, zoom or full-screen buttons.
    pub has_title_buttons: bool,
}

impl WindowSnapshot {
    /// A normal window, as opposed to a panel, sheet, minimised or full-screen one.
    /// A dialog-like window: modal, or with no title-bar buttons at all
    /// (sheets, pickers and panels drawn without a standard title bar).
    pub fn looks_like_dialog(&self) -> bool {
        self.modal || !self.has_title_buttons
    }

    pub fn is_tileable(&self) -> bool {
        self.role.as_deref() == Some("AXWindow")
            && self.subrole.as_deref() == Some("AXStandardWindow")
            && !self.minimized
            && !self.fullscreen
            && self.frame.is_some()
    }
}

/// An AXUIElement: an application or a window.
#[derive(Clone)]
pub struct Element(Cf);

impl Element {
    pub fn application(pid: Pid) -> Option<Element> {
        // SAFETY: Create rule, +1.
        unsafe { Cf::owned(AXUIElementCreateApplication(pid)).map(Element) }
    }

    /// Bounds how long a hung app can block us, for every AX call.
    pub fn set_global_timeout(seconds: f32) {
        // SAFETY: the system-wide element is +1 and released by Cf.
        if let Some(system) = unsafe { Cf::owned(AXUIElementCreateSystemWide()) } {
            unsafe { AXUIElementSetMessagingTimeout(system.as_ptr(), seconds) };
        }
    }

    /// # Safety
    /// `ptr` must be a live AXUIElement (as passed to an observer callback).
    pub unsafe fn from_borrowed(ptr: CFTypeRef) -> Option<Element> {
        // SAFETY: per the contract.
        unsafe { Cf::retained(ptr).map(Element) }
    }

    pub fn same_as(&self, other: &Element) -> bool {
        // SAFETY: both live.
        unsafe { CFEqual(self.0.as_ptr(), other.0.as_ptr()) != 0 }
    }

    fn copy(&self, attribute: &str) -> Option<Cf> {
        let name = Cf::string(attribute)?;
        let mut value: CFTypeRef = ptr::null();
        // SAFETY: on success `value` is +1 (Copy rule).
        let err =
            unsafe { AXUIElementCopyAttributeValue(self.0.as_ptr(), name.as_ptr(), &mut value) };
        if err == kAXErrorSuccess {
            unsafe { Cf::owned(value) }
        } else {
            None
        }
    }

    pub fn text(&self, attribute: &str) -> Option<String> {
        self.copy(attribute)?.to_string_lossy()
    }

    pub fn bool(&self, attribute: &str) -> Option<bool> {
        self.copy(attribute)?.to_bool()
    }

    pub fn element(&self, attribute: &str) -> Option<Element> {
        // SAFETY: AXUIElementGetTypeID is a pure query.
        let value = self.copy(attribute)?;
        (unsafe { CFGetTypeID(value.as_ptr()) == AXUIElementGetTypeID() }).then_some(Element(value))
    }

    pub fn elements(&self, attribute: &str) -> Vec<Element> {
        let Some(array) = self.copy(attribute) else {
            return Vec::new();
        };
        // SAFETY: AXUIElementGetTypeID is a pure query.
        let ax_type = unsafe { AXUIElementGetTypeID() };
        array
            .array_items()
            .into_iter()
            .filter(|cf| cf.has_type(ax_type))
            .map(Element)
            .collect()
    }

    pub fn window_id(&self) -> Option<WindowId> {
        let mut id: u32 = 0;
        // SAFETY: self is live; `id` is a valid out-pointer.
        let err = unsafe { _AXUIElementGetWindow(self.0.as_ptr(), &mut id) };
        (err == kAXErrorSuccess && id != 0).then(|| WindowId(u64::from(id)))
    }

    /// Role, subrole, minimised, full-screen, position and size in one IPC round trip.
    pub fn snapshot(&self) -> WindowSnapshot {
        let names = [
            "AXRole",
            "AXSubrole",
            "AXMinimized",
            "AXFullScreen",
            "AXPosition",
            "AXSize",
            "AXModal",
            "AXCloseButton",
            "AXMinimizeButton",
            "AXZoomButton",
            "AXFullScreenButton",
        ];
        let empty = WindowSnapshot {
            role: None,
            subrole: None,
            minimized: false,
            fullscreen: false,
            frame: None,
            modal: false,
            has_title_buttons: true,
        };
        let Some(cfs) = names
            .iter()
            .map(|n| Cf::string(n))
            .collect::<Option<Vec<Cf>>>()
        else {
            return empty;
        };
        let ptrs: Vec<CFTypeRef> = cfs.iter().map(Cf::as_ptr).collect();
        let Some(attributes) = Cf::array(&ptrs) else {
            return empty;
        };
        let mut values: CFTypeRef = ptr::null();
        // SAFETY: on success `values` is a +1 CFArray, one item per attribute (an
        // AXValue holding an error for attributes the window lacks).
        let err = unsafe {
            AXUIElementCopyMultipleAttributeValues(
                self.0.as_ptr(),
                attributes.as_ptr(),
                0,
                &mut values,
            )
        };
        let Some(values) = (if err == kAXErrorSuccess {
            unsafe { Cf::owned(values) }
        } else {
            None
        }) else {
            return empty;
        };
        let v = values.array_items();
        let frame = match (v.get(4).and_then(ax_point), v.get(5).and_then(ax_size)) {
            (Some(p), Some(s)) => Some(Rect::new(p.x, p.y, s.width, s.height)),
            _ => None,
        };
        WindowSnapshot {
            role: v.first().and_then(Cf::to_string_lossy),
            subrole: v.get(1).and_then(Cf::to_string_lossy),
            minimized: v.get(2).and_then(Cf::to_bool).unwrap_or(false),
            fullscreen: v.get(3).and_then(Cf::to_bool).unwrap_or(false),
            frame,
            modal: v.get(6).and_then(Cf::to_bool).unwrap_or(false),
            // A missing attribute comes back as an AXValue holding an error.
            has_title_buttons: v
                .get(7..=10)
                .is_some_and(|buttons| buttons.iter().any(Cf::is_element)),
        }
    }

    pub fn frame(&self) -> Option<Rect> {
        let p = ax_point(&self.copy("AXPosition")?)?;
        let s = ax_size(&self.copy("AXSize")?)?;
        Some(Rect::new(p.x, p.y, s.width, s.height))
    }

    pub fn is_settable(&self, attribute: &str) -> bool {
        let Some(name) = Cf::string(attribute) else {
            return false;
        };
        let mut settable: Boolean = 0;
        // SAFETY: valid out-pointer.
        let err = unsafe {
            AXUIElementIsAttributeSettable(self.0.as_ptr(), name.as_ptr(), &mut settable)
        };
        err == kAXErrorSuccess && settable != 0
    }

    fn set(&self, attribute: &str, value: CFTypeRef) -> bool {
        let Some(name) = Cf::string(attribute) else {
            return false;
        };
        // SAFETY: value is a live CF object for the duration of the call.
        unsafe {
            AXUIElementSetAttributeValue(self.0.as_ptr(), name.as_ptr(), value) == kAXErrorSuccess
        }
    }

    pub fn set_bool(&self, attribute: &str, value: bool) -> bool {
        // SAFETY: the CFBoolean constants are immortal.
        let cf = unsafe {
            if value {
                kCFBooleanTrue
            } else {
                kCFBooleanFalse
            }
        };
        self.set(attribute, cf)
    }

    pub fn set_position(&self, x: f64, y: f64) -> bool {
        let p = CGPoint { x, y };
        // SAFETY: AXValueCreate copies the point; +1 result.
        let value = unsafe { Cf::owned(AXValueCreate(kAXValueTypeCGPoint, (&raw const p).cast())) };
        value.is_some_and(|v| self.set("AXPosition", v.as_ptr()))
    }

    pub fn set_size(&self, width: f64, height: f64) -> bool {
        let s = CGSize { width, height };
        // SAFETY: AXValueCreate copies the size; +1 result.
        let value = unsafe { Cf::owned(AXValueCreate(kAXValueTypeCGSize, (&raw const s).cast())) };
        value.is_some_and(|v| self.set("AXSize", v.as_ptr()))
    }

    pub fn perform(&self, action: &str) -> bool {
        let Some(name) = Cf::string(action) else {
            return false;
        };
        // SAFETY: both live.
        unsafe { AXUIElementPerformAction(self.0.as_ptr(), name.as_ptr()) == kAXErrorSuccess }
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0.as_ptr()
    }
}

fn ax_point(value: &Cf) -> Option<CGPoint> {
    let mut p = CGPoint::default();
    // SAFETY: type checked; `p` matches kAXValueTypeCGPoint.
    let ok = unsafe {
        value.has_type(AXValueGetTypeID())
            && AXValueGetValue(value.as_ptr(), kAXValueTypeCGPoint, (&raw mut p).cast()) != 0
    };
    ok.then_some(p)
}

fn ax_size(value: &Cf) -> Option<CGSize> {
    let mut s = CGSize::default();
    // SAFETY: type checked; `s` matches kAXValueTypeCGSize.
    let ok = unsafe {
        value.has_type(AXValueGetTypeID())
            && AXValueGetValue(value.as_ptr(), kAXValueTypeCGSize, (&raw mut s).cast()) != 0
    };
    ok.then_some(s)
}

/// Apps with AXEnhancedUserInterface on (VoiceOver and some tools set it) animate
/// every frame change and drop rapid ones. Turn it off while we move their windows.
pub fn with_enhanced_ui_off(app: &Element, body: impl FnOnce()) {
    let enhanced = app.bool(ENHANCED_UI) == Some(true);
    if enhanced {
        app.set_bool(ENHANCED_UI, false);
    }
    body();
    if enhanced {
        app.set_bool(ENHANCED_UI, true);
    }
}

/// Chromium and Electron apps turn this on for assistive apps; while it's on,
/// moving their windows is slow and can animate on its own.
pub const ENHANCED_UI: &str = "AXEnhancedUserInterface";

/// Asks the user to grant the Accessibility permission if missing.
pub fn is_trusted(prompt: bool) -> bool {
    // SAFETY: the key and CFBoolean constants are immortal; the dictionary is +1.
    unsafe {
        let key = kAXTrustedCheckOptionPrompt;
        let value = if prompt {
            kCFBooleanTrue
        } else {
            kCFBooleanFalse
        };
        let options = Cf::owned(CFDictionaryCreate(
            ptr::null(),
            &key,
            &value,
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        ));
        AXIsProcessTrustedWithOptions(options.as_ref().map_or(ptr::null(), Cf::as_ptr)) != 0
    }
}

// ---- observers ----

const APP_NOTES: [&str; 2] = ["AXWindowCreated", "AXFocusedWindowChanged"];
const WINDOW_NOTES: [&str; 5] = [
    "AXUIElementDestroyed",
    "AXWindowMoved",
    "AXWindowResized",
    "AXWindowMiniaturized",
    "AXWindowDeminiaturized",
];

/// The callback's context. Boxed so its address is stable while the observer lives.
struct Refcon {
    pid: Pid,
    inbox: Rc<Inbox>,
}

/// One app's AX notifications, delivered on the main run loop into the inbox.
pub struct Observer {
    observer: Cf,
    source: Cf,
    refcon: Box<Refcon>,
}

impl Observer {
    /// Fails with the AX error while the app is still launching (`kAXErrorCannotComplete`).
    pub fn new(pid: Pid, app: &Element, inbox: Rc<Inbox>) -> Result<Observer, AXError> {
        let mut raw: CFTypeRef = ptr::null();
        // SAFETY: on success `raw` is a +1 AXObserver.
        let err = unsafe { AXObserverCreate(pid, observer_callback, &mut raw) };
        let observer = (err == kAXErrorSuccess)
            .then(|| unsafe { Cf::owned(raw) })
            .flatten()
            .ok_or(err)?;
        // SAFETY: Get rule: the source belongs to the observer; we retain our own reference.
        let source =
            unsafe { Cf::retained(AXObserverGetRunLoopSource(observer.as_ptr())) }.ok_or(err)?;
        let mut refcon = Box::new(Refcon { pid, inbox });
        let ptr: *mut Refcon = &mut *refcon;
        for note in APP_NOTES {
            let name = Cf::string(note).ok_or(err)?;
            // SAFETY: refcon outlives the observer (dropped after it, see Drop).
            let err = unsafe {
                AXObserverAddNotification(
                    observer.as_ptr(),
                    app.as_ptr(),
                    name.as_ptr(),
                    ptr.cast(),
                )
            };
            if err != kAXErrorSuccess && err != kAXErrorNotificationAlreadyRegistered {
                return Err(err);
            }
        }
        // SAFETY: main run loop and the common-modes constant are immortal.
        unsafe { CFRunLoopAddSource(CFRunLoopGetMain(), source.as_ptr(), kCFRunLoopCommonModes) };
        Ok(Observer {
            observer,
            source,
            refcon,
        })
    }

    pub fn watch(&mut self, window: &Element) {
        let ptr: *mut Refcon = &mut *self.refcon;
        for note in WINDOW_NOTES {
            if let Some(name) = Cf::string(note) {
                // SAFETY: as in `new`.
                unsafe {
                    AXObserverAddNotification(
                        self.observer.as_ptr(),
                        window.as_ptr(),
                        name.as_ptr(),
                        ptr.cast(),
                    )
                };
            }
        }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        // Stop deliveries before the refcon box is freed.
        // SAFETY: the source was added to the main run loop in `new`.
        unsafe {
            CFRunLoopRemoveSource(
                CFRunLoopGetMain(),
                self.source.as_ptr(),
                kCFRunLoopCommonModes,
            )
        };
    }
}

unsafe extern "C" fn observer_callback(
    _observer: CFTypeRef,
    element: CFTypeRef,
    notification: CFTypeRef,
    refcon: *mut c_void,
) {
    // SAFETY: refcon is the Box<Refcon> registered with this observer, alive until
    // the source is removed from the run loop (which happens before it is freed).
    let Some(refcon) = (unsafe { refcon.cast::<Refcon>().as_ref() }) else {
        return;
    };
    // SAFETY: AX passes a live CFString and element for the duration of the call.
    let note = unsafe { Cf::retained(notification) }.and_then(|n| n.to_string_lossy());
    let Some(note) = note.as_deref().and_then(AxNote::parse) else {
        return;
    };
    if let Some(element) = unsafe { Element::from_borrowed(element) } {
        refcon.inbox.push(Raw::Ax {
            pid: refcon.pid,
            note,
            element,
        });
    }
}

/// The window's WindowServer level: 0 for ordinary windows, above 0 for
/// always-on-top ones (picture-in-picture, floating panels, HUDs).
pub fn window_layer(window: WindowId) -> Option<i64> {
    let id = u32::try_from(window.0).ok()?;
    // SAFETY: a plain query; the result is a +1 CFArray (or null) holding one
    // dictionary per window, here at most the one asked for.
    let list = unsafe {
        Cf::owned(CGWindowListCopyWindowInfo(
            kCGWindowListOptionIncludingWindow,
            id,
        ))
    }?;
    // The value of the kCGWindowLayer constant is its own name.
    let key = Cf::string("kCGWindowLayer")?;
    list.array_items().first()?.dict_value(&key)?.to_i64()
}
