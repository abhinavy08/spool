//! Raw C declarations for CoreFoundation, Accessibility, CoreGraphics and Carbon.
//!
//! Why hand-written rather than the `objc2-*` framework crates: these are plain,
//! decades-stable C APIs, and declaring exactly the ~50 functions we call keeps the
//! ownership rules (Create/Copy = +1, Get = borrowed) visible in one place. The
//! safe wrappers in `cf.rs` are the only callers. The cost: no compile-time check
//! that a declaration matches Apple's header, so each one is copied from the SDK
//! headers by hand and kept to the simplest pointer-sized types.

#![allow(non_upper_case_globals, non_snake_case, dead_code)]

use std::ffi::{c_char, c_void};

pub type CFTypeRef = *const c_void;
pub type CFIndex = isize;
pub type CFTypeID = usize;
pub type CFOptionFlags = usize;
pub type CFAbsoluteTime = f64;
pub type Boolean = u8;
pub type AXError = i32;
pub type OSStatus = i32;
pub type Pid = i32;

/// `CFFileDescriptorEnableCallBacks`: call back when the descriptor is readable.
pub const kCFFileDescriptorReadCallBack: CFOptionFlags = 1;
pub const kAXErrorSuccess: AXError = 0;
pub const kAXErrorCannotComplete: AXError = -25204;
pub const kAXErrorNotificationAlreadyRegistered: AXError = -25209;

pub const kAXValueTypeCGPoint: u32 = 1;
pub const kAXValueTypeCGSize: u32 = 2;

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
pub const kCFNumberSInt64Type: CFIndex = 4;
pub const kCFRunLoopBeforeWaiting: CFOptionFlags = 1 << 5;

pub const kCGWindowListOptionIncludingWindow: u32 = 1 << 3;
pub const kCGDisplayBeginConfigurationFlag: u32 = 1;
pub const kCGEventSourceStateCombinedSessionState: i32 = 0;

pub const kCGSessionEventTap: u32 = 1;
pub const kCGHeadInsertEventTap: u32 = 0;
pub const kCGEventTapOptionDefault: u32 = 0;
pub const kCGEventScrollWheel: u32 = 22;
pub const kCGEventTapOptionListenOnly: u32 = 1;
pub const kCGEventFlagsChanged: u32 = 12;
pub const kCGEventTapDisabledByTimeout: u32 = 0xFFFF_FFFE;
pub const kCGEventTapDisabledByUserInput: u32 = 0xFFFF_FFFF;
pub const kCGScrollWheelEventPointDeltaAxis1: u32 = 96;
pub const kCGScrollWheelEventPointDeltaAxis2: u32 = 97;
pub const kCGEventFlagMaskShift: u64 = 0x0002_0000;
pub const kCGEventFlagMaskControl: u64 = 0x0004_0000;
pub const kCGEventFlagMaskAlternate: u64 = 0x0008_0000;
pub const kCGEventFlagMaskCommand: u64 = 0x0010_0000;

// Carbon: four-char codes and modifier bits from Events.h / CarbonEvents.h.
pub const kEventClassKeyboard: u32 = u32::from_be_bytes(*b"keyb");
pub const kEventHotKeyPressed: u32 = 5;
pub const kEventParamDirectObject: u32 = u32::from_be_bytes(*b"----");
pub const typeEventHotKeyID: u32 = u32::from_be_bytes(*b"hkid");
pub const cmdKey: u32 = 1 << 8;
pub const shiftKey: u32 = 1 << 9;
pub const optionKey: u32 = 1 << 11;
pub const controlKey: u32 = 1 << 12;
pub const noErr: OSStatus = 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

/// Only ever used by address (the `kCFType*CallBacks` statics).
#[repr(C)]
pub struct Opaque {
    _private: [u8; 0],
}

#[repr(C)]
pub struct CFRunLoopContext {
    pub version: CFIndex,
    pub info: *mut c_void,
    pub retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
    pub release: Option<unsafe extern "C" fn(*const c_void)>,
    pub copy_description: Option<unsafe extern "C" fn(*const c_void) -> CFTypeRef>,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct EventHotKeyID {
    pub signature: u32,
    pub id: u32,
}

#[repr(C)]
pub struct EventTypeSpec {
    pub event_class: u32,
    pub event_kind: u32,
}

pub type ObserverCallback =
    unsafe extern "C" fn(observer: CFTypeRef, activity: CFOptionFlags, info: *mut c_void);
pub type TimerCallback = unsafe extern "C" fn(timer: CFTypeRef, info: *mut c_void);
pub type AXObserverCallback = unsafe extern "C" fn(
    observer: CFTypeRef,
    element: CFTypeRef,
    notification: CFTypeRef,
    refcon: *mut c_void,
);
pub type CGEventTapCallback = unsafe extern "C" fn(
    proxy: *mut c_void,
    event_type: u32,
    event: CFTypeRef,
    info: *mut c_void,
) -> CFTypeRef;
pub type DisplayCallback = unsafe extern "C" fn(display: u32, flags: u32, info: *mut c_void);
pub type EventHandler =
    unsafe extern "C" fn(next: *mut c_void, event: *mut c_void, info: *mut c_void) -> OSStatus;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFBooleanFalse: CFTypeRef;
    pub static kCFRunLoopCommonModes: CFTypeRef;
    pub static kCFRunLoopDefaultMode: CFTypeRef;
    pub static kCFTypeArrayCallBacks: Opaque;
    pub static kCFTypeDictionaryKeyCallBacks: Opaque;
    pub static kCFTypeDictionaryValueCallBacks: Opaque;

    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> Boolean;
    pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    pub fn CFArrayGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetTypeID() -> CFTypeID;
    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFNumberGetTypeID() -> CFTypeID;
    pub fn CFDictionaryGetTypeID() -> CFTypeID;
    pub fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;

    pub fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        callbacks: *const Opaque,
    ) -> CFTypeRef;
    pub fn CFArrayGetCount(array: CFTypeRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(array: CFTypeRef, index: CFIndex) -> CFTypeRef;
    pub fn CFBooleanGetValue(boolean: CFTypeRef) -> Boolean;
    pub fn CFNumberGetValue(number: CFTypeRef, number_type: CFIndex, out: *mut c_void) -> Boolean;
    pub fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> CFTypeRef;
    pub fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        length: CFIndex,
        encoding: u32,
        external: Boolean,
    ) -> CFTypeRef;
    pub fn CFStringGetLength(string: CFTypeRef) -> CFIndex;
    pub fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    pub fn CFStringGetCString(
        string: CFTypeRef,
        buffer: *mut c_char,
        size: CFIndex,
        encoding: u32,
    ) -> Boolean;

    pub fn CFRunLoopGetMain() -> CFTypeRef;
    pub fn CFRunLoopGetCurrent() -> CFTypeRef;
    /// Runs the current thread's run loop for up to `seconds`.
    pub fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, return_after_source: Boolean) -> i32;
    pub fn CFRunLoopAddSource(run_loop: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    pub fn CFFileDescriptorCreate(
        alloc: CFTypeRef,
        fd: i32,
        close_on_invalidate: Boolean,
        callout: unsafe extern "C" fn(CFTypeRef, CFOptionFlags, *mut c_void),
        context: *const CFRunLoopContext,
    ) -> CFTypeRef;
    pub fn CFFileDescriptorEnableCallBacks(descriptor: CFTypeRef, types: CFOptionFlags);
    pub fn CFFileDescriptorCreateRunLoopSource(
        alloc: CFTypeRef,
        descriptor: CFTypeRef,
        order: CFIndex,
    ) -> CFTypeRef;
    pub fn CFRunLoopRemoveSource(run_loop: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    pub fn CFRunLoopObserverCreate(
        alloc: CFTypeRef,
        activities: CFOptionFlags,
        repeats: Boolean,
        order: CFIndex,
        callout: ObserverCallback,
        context: *mut CFRunLoopContext,
    ) -> CFTypeRef;
    pub fn CFRunLoopAddObserver(run_loop: CFTypeRef, observer: CFTypeRef, mode: CFTypeRef);
    pub fn CFRunLoopTimerCreate(
        alloc: CFTypeRef,
        fire_date: CFAbsoluteTime,
        interval: f64,
        flags: CFOptionFlags,
        order: CFIndex,
        callout: TimerCallback,
        context: *mut CFRunLoopContext,
    ) -> CFTypeRef;
    pub fn CFRunLoopAddTimer(run_loop: CFTypeRef, timer: CFTypeRef, mode: CFTypeRef);
    pub fn CFRunLoopTimerSetNextFireDate(timer: CFTypeRef, fire_date: CFAbsoluteTime);
    pub fn CFAbsoluteTimeGetCurrent() -> CFAbsoluteTime;
    pub fn CFMachPortCreateRunLoopSource(
        alloc: CFTypeRef,
        port: CFTypeRef,
        order: CFIndex,
    ) -> CFTypeRef;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub static kAXTrustedCheckOptionPrompt: CFTypeRef;

    pub fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> Boolean;
    pub fn AXUIElementGetTypeID() -> CFTypeID;
    pub fn AXUIElementCreateApplication(pid: Pid) -> CFTypeRef;
    pub fn AXUIElementCreateSystemWide() -> CFTypeRef;
    pub fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementCopyMultipleAttributeValues(
        element: CFTypeRef,
        attributes: CFTypeRef,
        options: u32,
        values: *mut CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementIsAttributeSettable(
        element: CFTypeRef,
        attribute: CFTypeRef,
        settable: *mut Boolean,
    ) -> AXError;
    pub fn AXUIElementPerformAction(element: CFTypeRef, action: CFTypeRef) -> AXError;
    pub fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> AXError;
    pub fn AXObserverCreate(
        pid: Pid,
        callback: AXObserverCallback,
        observer: *mut CFTypeRef,
    ) -> AXError;
    pub fn AXObserverAddNotification(
        observer: CFTypeRef,
        element: CFTypeRef,
        notification: CFTypeRef,
        refcon: *mut c_void,
    ) -> AXError;
    pub fn AXObserverGetRunLoopSource(observer: CFTypeRef) -> CFTypeRef;
    pub fn AXValueGetTypeID() -> CFTypeID;
    pub fn AXValueCreate(value_type: u32, value: *const c_void) -> CFTypeRef;
    pub fn AXValueGetValue(value: CFTypeRef, value_type: u32, out: *mut c_void) -> Boolean;

    /// Private, but stable for over a decade and relied on by every macOS window
    /// manager (yabai, Amethyst, AeroSpace, Hammerspoon): the CGWindowID behind an
    /// AX window. It is the only stable identity a window has.
    pub fn _AXUIElementGetWindow(element: CFTypeRef, window_id: *mut u32) -> AXError;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFTypeRef;
    pub fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallback,
        info: *mut c_void,
    ) -> CFTypeRef;
    pub fn CGEventTapEnable(tap: CFTypeRef, enable: bool);
    pub fn CGEventGetFlags(event: CFTypeRef) -> u64;
    pub fn CGEventGetLocation(event: CFTypeRef) -> CGPoint;
    pub fn CGEventGetDoubleValueField(event: CFTypeRef, field: u32) -> f64;
    pub fn CGDisplayRegisterReconfigurationCallback(
        callback: DisplayCallback,
        info: *mut c_void,
    ) -> i32;
    pub fn CGDisplayRemoveReconfigurationCallback(
        callback: DisplayCallback,
        info: *mut c_void,
    ) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    pub fn GetApplicationEventTarget() -> *mut c_void;
    pub fn InstallEventHandler(
        target: *mut c_void,
        handler: EventHandler,
        type_count: u32,
        types: *const EventTypeSpec,
        info: *mut c_void,
        handler_ref: *mut *mut c_void,
    ) -> OSStatus;
    pub fn RemoveEventHandler(handler_ref: *mut c_void) -> OSStatus;
    pub fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyID,
        target: *mut c_void,
        options: u32,
        hotkey_ref: *mut *mut c_void,
    ) -> OSStatus;
    pub fn UnregisterEventHotKey(hotkey_ref: *mut c_void) -> OSStatus;
    pub fn GetEventParameter(
        event: *mut c_void,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> OSStatus;
}
