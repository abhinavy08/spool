//! Global hotkeys (Carbon `RegisterEventHotKey`: no extra permission, and the
//! keystroke never reaches the focused app) and the modifier+scroll event tap.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::rc::Rc;

use spool_core::{Key, KeyCombo, Modifiers, Point};

use super::cf::Cf;
use super::sys::*;
use super::{Inbox, Raw};

const SIGNATURE: u32 = u32::from_be_bytes(*b"SPOL");

struct HotKeyContext {
    inbox: Rc<Inbox>,
    combos: RefCell<HashMap<u32, KeyCombo>>,
}

pub struct HotKeys {
    context: Box<HotKeyContext>,
    handler: *mut c_void,
    registered: Vec<*mut c_void>,
}

impl HotKeys {
    pub fn new(inbox: Rc<Inbox>) -> HotKeys {
        let mut context = Box::new(HotKeyContext {
            inbox,
            combos: RefCell::new(HashMap::new()),
        });
        let spec = EventTypeSpec {
            event_class: kEventClassKeyboard,
            event_kind: kEventHotKeyPressed,
        };
        let mut handler = ptr::null_mut();
        let info: *mut HotKeyContext = &mut *context;
        // SAFETY: the context box outlives the handler, which Drop removes first.
        let status = unsafe {
            InstallEventHandler(
                GetApplicationEventTarget(),
                hotkey_handler,
                1,
                &spec,
                info.cast(),
                &mut handler,
            )
        };
        if status != noErr {
            tracing::error!(
                status,
                "could not install the hotkey handler; shortcuts won't work"
            );
        }
        HotKeys {
            context,
            handler,
            registered: Vec::new(),
        }
    }

    /// Replaces every registration; returns the combos macOS refused.
    pub fn bind(&mut self, combos: &[KeyCombo]) -> Vec<KeyCombo> {
        self.unbind_all();
        let mut refused = Vec::new();
        let mut map = HashMap::new();
        for (id, combo) in (1u32..).zip(combos) {
            let mut hotkey = ptr::null_mut();
            let hotkey_id = EventHotKeyID {
                signature: SIGNATURE,
                id,
            };
            // SAFETY: valid out-pointer; the target is the app's event target.
            let status = unsafe {
                RegisterEventHotKey(
                    key_code(combo.key),
                    carbon_modifiers(combo.modifiers),
                    hotkey_id,
                    GetApplicationEventTarget(),
                    0,
                    &mut hotkey,
                )
            };
            if status == noErr && !hotkey.is_null() {
                self.registered.push(hotkey);
                map.insert(id, *combo);
            } else {
                refused.push(*combo);
            }
        }
        *self.context.combos.borrow_mut() = map;
        refused
    }

    fn unbind_all(&mut self) {
        // SAFETY: each ref came from a successful RegisterEventHotKey.
        self.registered
            .drain(..)
            .for_each(|hotkey| unsafe { _ = UnregisterEventHotKey(hotkey) });
    }
}

impl Drop for HotKeys {
    fn drop(&mut self) {
        self.unbind_all();
        if !self.handler.is_null() {
            // SAFETY: installed in `new`.
            unsafe { RemoveEventHandler(self.handler) };
        }
    }
}

unsafe extern "C" fn hotkey_handler(
    _next: *mut c_void,
    event: *mut c_void,
    info: *mut c_void,
) -> OSStatus {
    let mut id = EventHotKeyID::default();
    // SAFETY: Carbon passes a live event; `id` is the size we declare.
    let status = unsafe {
        GetEventParameter(
            event,
            kEventParamDirectObject,
            typeEventHotKeyID,
            ptr::null_mut(),
            size_of::<EventHotKeyID>(),
            ptr::null_mut(),
            (&raw mut id).cast(),
        )
    };
    // SAFETY: info is the HotKeyContext box, alive while the handler is installed.
    let Some(context) = (unsafe { info.cast::<HotKeyContext>().as_ref() }) else {
        return status;
    };
    if status == noErr && id.signature == SIGNATURE {
        let combo = context
            .combos
            .try_borrow()
            .ok()
            .and_then(|m| m.get(&id.id).copied());
        if let Some(combo) = combo {
            context.inbox.push(Raw::Hotkey(combo));
        }
    }
    status
}

fn carbon_modifiers(m: Modifiers) -> u32 {
    [
        (Modifiers::CTRL, controlKey),
        (Modifiers::ALT, optionKey),
        (Modifiers::SHIFT, shiftKey),
        (Modifiers::SUPER, cmdKey),
    ]
    .into_iter()
    .filter(|(m2, _)| m.contains(*m2))
    .fold(0, |acc, (_, bit)| acc | bit)
}

/// macOS virtual key codes (HIToolbox Events.h, ANSI layout).
fn key_code(key: Key) -> u32 {
    use Key::*;
    match key {
        A => 0,
        S => 1,
        D => 2,
        F => 3,
        H => 4,
        G => 5,
        Z => 6,
        X => 7,
        C => 8,
        V => 9,
        B => 11,
        Q => 12,
        W => 13,
        E => 14,
        R => 15,
        Y => 16,
        T => 17,
        Num1 => 18,
        Num2 => 19,
        Num3 => 20,
        Num4 => 21,
        Num6 => 22,
        Num5 => 23,
        Equal => 24,
        Num9 => 25,
        Num7 => 26,
        Minus => 27,
        Num8 => 28,
        Num0 => 29,
        RightBracket => 30,
        O => 31,
        U => 32,
        LeftBracket => 33,
        I => 34,
        P => 35,
        Return => 36,
        L => 37,
        J => 38,
        Quote => 39,
        K => 40,
        Semicolon => 41,
        Backslash => 42,
        Comma => 43,
        Slash => 44,
        N => 45,
        M => 46,
        Period => 47,
        Tab => 48,
        Space => 49,
        Grave => 50,
        Backspace => 51,
        Escape => 53,
        F5 => 96,
        F6 => 97,
        F7 => 98,
        F3 => 99,
        F8 => 100,
        F9 => 101,
        F11 => 103,
        F10 => 109,
        F12 => 111,
        Home => 115,
        PageUp => 116,
        Delete => 117,
        F4 => 118,
        End => 119,
        F2 => 120,
        PageDown => 121,
        F1 => 122,
        Left => 123,
        Right => 124,
        Down => 125,
        Up => 126,
    }
}

// ---- scrolling and modifier keys ----

/// What an [`EventTap`] is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watch {
    /// Swallow scrolling while these modifiers are held, as strip scrolling.
    Scroll(Modifiers),
    /// Report every change of the held modifier keys, swallowing nothing.
    Modifiers,
}

struct TapContext {
    inbox: Rc<Inbox>,
    watch: Watch,
    port: Cell<CFTypeRef>,
}

/// A Quartz event tap on the session's input. Taps need the Accessibility
/// permission, which Spool has.
pub struct EventTap {
    context: Box<TapContext>,
    port: Cf,
    source: Cf,
}

impl EventTap {
    pub fn new(inbox: Rc<Inbox>, watch: Watch) -> Option<EventTap> {
        let (option, mask) = match watch {
            Watch::Scroll(_) => (kCGEventTapOptionDefault, 1 << kCGEventScrollWheel),
            // Listen-only: it can't hold up typing, and needs no reply.
            Watch::Modifiers => (kCGEventTapOptionListenOnly, 1 << kCGEventFlagsChanged),
        };
        let mut context = Box::new(TapContext {
            inbox,
            watch,
            port: Cell::new(ptr::null()),
        });
        let info: *mut TapContext = &mut *context;
        // SAFETY: the context box outlives the tap (Drop disables and removes it first).
        let port = unsafe {
            Cf::owned(CGEventTapCreate(
                kCGSessionEventTap,
                kCGHeadInsertEventTap,
                option,
                mask,
                tap_callback,
                info.cast(),
            ))
        }?;
        context.port.set(port.as_ptr());
        // SAFETY: +1 source for a live port, added to the main run loop.
        let source =
            unsafe { Cf::owned(CFMachPortCreateRunLoopSource(ptr::null(), port.as_ptr(), 0)) }?;
        unsafe {
            CFRunLoopAddSource(CFRunLoopGetMain(), source.as_ptr(), kCFRunLoopCommonModes);
            CGEventTapEnable(port.as_ptr(), true);
        }
        Some(EventTap {
            context,
            port,
            source,
        })
    }
}

impl Drop for EventTap {
    fn drop(&mut self) {
        // SAFETY: both were set up in `new`.
        unsafe {
            CGEventTapEnable(self.port.as_ptr(), false);
            CFRunLoopRemoveSource(
                CFRunLoopGetMain(),
                self.source.as_ptr(),
                kCFRunLoopCommonModes,
            );
        }
        self.context.port.set(ptr::null());
    }
}

unsafe extern "C" fn tap_callback(
    _proxy: *mut c_void,
    kind: u32,
    event: CFTypeRef,
    info: *mut c_void,
) -> CFTypeRef {
    // SAFETY: info is the TapContext box, alive while the tap is installed.
    let Some(context) = (unsafe { info.cast::<TapContext>().as_ref() }) else {
        return event;
    };
    if kind == kCGEventTapDisabledByTimeout || kind == kCGEventTapDisabledByUserInput {
        let port = context.port.get();
        if !port.is_null() {
            // SAFETY: the port is live while the context is.
            unsafe { CGEventTapEnable(port, true) };
        }
        return event;
    }
    // SAFETY: CG passes a live event for the duration of the call.
    let flags = unsafe { CGEventGetFlags(event) };
    let wanted = match context.watch {
        Watch::Modifiers => {
            if kind == kCGEventFlagsChanged {
                context.inbox.push(Raw::Modifiers(held_modifiers(flags)));
            }
            return event;
        }
        Watch::Scroll(modifiers) => modifiers,
    };
    if kind != kCGEventScrollWheel || held_modifiers(flags) != wanted {
        return event;
    }
    let (dx, dy, at) = unsafe {
        (
            CGEventGetDoubleValueField(event, kCGScrollWheelEventPointDeltaAxis2),
            CGEventGetDoubleValueField(event, kCGScrollWheelEventPointDeltaAxis1),
            CGEventGetLocation(event),
        )
    };
    let delta = if dx.abs() >= dy.abs() { dx } else { dy };
    if delta != 0.0 {
        context.inbox.push(Raw::Scroll {
            delta,
            at: Point::new(at.x, at.y),
        });
    }
    ptr::null() // swallowed: the app under the pointer never sees it
}

fn held_modifiers(flags: u64) -> Modifiers {
    [
        (kCGEventFlagMaskControl, Modifiers::CTRL),
        (kCGEventFlagMaskAlternate, Modifiers::ALT),
        (kCGEventFlagMaskShift, Modifiers::SHIFT),
        (kCGEventFlagMaskCommand, Modifiers::SUPER),
    ]
    .into_iter()
    .filter(|(mask, _)| flags & mask != 0)
    .fold(Modifiers::empty(), |acc, (_, m)| acc | m)
}
