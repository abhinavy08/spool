//! The menu bar item and the overlay panel.
//!
//! The overlay is a borderless, non-activating panel at status-window level that
//! ignores the mouse, joins every Space and never takes focus, so it can sit over
//! any app without disturbing it. It belongs to Spool's own (accessory) process,
//! which the window list skips, so Spool never tries to tile it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSBackingStoreType, NSBox,
    NSBoxType, NSColor, NSEvent, NSFont, NSFontWeightMedium, NSFontWeightRegular,
    NSFontWeightSemibold, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSMenu,
    NSMenuItem, NSPanel, NSScreen, NSStatusBar, NSStatusItem, NSStatusWindowLevel, NSTextAlignment,
    NSTextField, NSTitlePosition, NSVariableStatusItemLength, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSData, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use spool_core::{Command, Point, Rect};

use super::{Inbox, Raw};
use crate::icon;
use crate::minimap::{Align, BACKDROP, MapMode, Minimap, Rgb, Rgba, TITLE_ALPHA, Tone, ViewMark};
use crate::ui::{Anchor, FocusBorder, MenuEntry, Overlay, Tray};

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and MenuTarget has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpoolMenuTarget"]
    #[ivars = Rc<Inbox>]
    struct MenuTarget;

    impl MenuTarget {
        /// Every enabled menu item's action; its tag says which command it is.
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSMenuItem) {
            self.ivars().push(Raw::Menu(sender.tag()));
        }
    }

    unsafe impl NSObjectProtocol for MenuTarget {}
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, inbox: Rc<Inbox>) -> Retained<MenuTarget> {
        let this = MenuTarget::alloc(mtm).set_ivars(inbox);
        // SAFETY: NSObject's designated initialiser, called once on a fresh allocation.
        unsafe { msg_send![super(this), init] }
    }
}

/// Spool's icon in the menu bar, with its menu.
pub struct MenuBar {
    mtm: MainThreadMarker,
    item: Retained<NSStatusItem>,
    target: Retained<MenuTarget>,
    /// Menu item tag → command.
    commands: Vec<Command>,
}

impl MenuBar {
    pub fn new(mtm: MainThreadMarker, inbox: Rc<Inbox>) -> MenuBar {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let (Some(button), Some(image)) = (item.button(mtm), template_image()) {
            button.setImage(Some(&image));
        }
        MenuBar {
            mtm,
            item,
            target: MenuTarget::new(mtm, inbox),
            commands: Vec::new(),
        }
    }

    pub fn set(&mut self, tray: &Tray) {
        let menu = NSMenu::new(self.mtm);
        menu.setAutoenablesItems(false);
        self.commands.clear();
        let empty = NSString::from_str("");
        for entry in &tray.entries {
            let item = match entry {
                MenuEntry::Separator => NSMenuItem::separatorItem(self.mtm),
                MenuEntry::Label(text) => {
                    // SAFETY: a plain title; no action.
                    let item = unsafe {
                        NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(self.mtm),
                            &NSString::from_str(text),
                            None,
                            &empty,
                        )
                    };
                    item.setEnabled(false);
                    item
                }
                MenuEntry::Item { label, command } => {
                    // SAFETY: `pick:` is defined on MenuTarget, which outlives the
                    // menu (both are owned by self).
                    let item = unsafe {
                        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                            NSMenuItem::alloc(self.mtm),
                            &NSString::from_str(label),
                            Some(sel!(pick:)),
                            &empty,
                        );
                        let target: &AnyObject = &self.target;
                        item.setTarget(Some(target));
                        item
                    };
                    item.setTag(isize::try_from(self.commands.len()).unwrap_or(isize::MAX));
                    self.commands.push(*command);
                    item
                }
            };
            menu.addItem(&item);
        }
        self.item.setMenu(Some(&menu));
        if let Some(button) = self.item.button(self.mtm) {
            button.setToolTip(Some(&NSString::from_str(&tray.tooltip)));
        }
    }

    /// The command behind a picked item's tag.
    pub fn command(&self, tag: isize) -> Option<Command> {
        usize::try_from(tag)
            .ok()
            .and_then(|i| self.commands.get(i))
            .copied()
    }
}

impl Drop for MenuBar {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

/// The 18pt menu bar glyph, drawn at 2x for Retina.
fn template_image() -> Option<Retained<NSImage>> {
    let data = NSData::with_bytes(&icon::png(&icon::template(36)));
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    image.setSize(NSSize::new(18.0, 18.0));
    image.setTemplate(true);
    Some(image)
}

const PADDING: f64 = 18.0;

/// The floating text panel.
pub struct OverlayPanel {
    mtm: MainThreadMarker,
    panel: Retained<NSPanel>,
    plate: Retained<NSBox>,
    label: Retained<NSTextField>,
}

impl OverlayPanel {
    pub fn new(mtm: MainThreadMarker) -> OverlayPanel {
        let panel = floating_panel(mtm);
        panel.setIgnoresMouseEvents(true);

        let plate = NSBox::new(mtm);
        plate.setBoxType(NSBoxType::Custom);
        plate.setTitlePosition(NSTitlePosition::NoTitle);
        plate.setBorderWidth(0.0);
        plate.setCornerRadius(14.0);
        plate.setFillColor(&NSColor::colorWithWhite_alpha(0.09, 0.97));

        let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        // SAFETY: an immortal framework constant.
        let weight = unsafe { NSFontWeightRegular };
        label.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
            13.0, weight,
        )));
        label.setTextColor(Some(&NSColor::whiteColor()));

        let content = NSView::new(mtm);
        content.addSubview(&plate);
        content.addSubview(&label);
        panel.setContentView(Some(&content));
        OverlayPanel {
            mtm,
            panel,
            plate,
            label,
        }
    }

    pub fn show(&self, overlay: &Overlay) {
        self.label
            .setStringValue(&NSString::from_str(&overlay.text));
        let text = self.label.fittingSize();
        let (w, h) = (text.width + 2.0 * PADDING, text.height + 2.0 * PADDING);
        self.label
            .setFrame(NSRect::new(NSPoint::new(PADDING, PADDING), text));
        self.plate
            .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)));
        let s = overlay.screen;
        let x = s.x + (s.width - w) / 2.0;
        let top = match overlay.anchor {
            Anchor::Center => s.y + (s.height - h) / 2.0,
            Anchor::Bottom => s.max_y() - h - s.height * 0.1,
        };
        // AppKit's y axis points up from the primary display's bottom edge.
        let y = primary_frame(self.mtm).height - top - h;
        self.panel
            .setFrame_display(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), true);
        self.panel.orderFrontRegardless();
    }

    pub fn hide(&self) {
        self.panel.orderOut(None);
    }
}

/// A borderless, non-activating panel above every window, on every Space.
fn floating_panel(mtm: MainThreadMarker) -> Retained<NSPanel> {
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(10.0, 10.0));
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    // SAFETY: a fresh panel we own; it must not release itself on close,
    // because the Retained here owns it.
    let panel = unsafe {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setReleasedWhenClosed(false);
        panel
    };
    panel.setLevel(NSStatusWindowLevel);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel
}

/// The primary display's frame (top-left coordinates, like the rest of Spool).
pub fn primary_frame(mtm: MainThreadMarker) -> Rect {
    NSScreen::screens(mtm)
        .iter()
        .next()
        .map(|s| s.frame().size)
        .map_or(Rect::new(0.0, 0.0, 1280.0, 800.0), |size| {
            Rect::new(0.0, 0.0, size.width, size.height)
        })
}

define_class!(
    // SAFETY: NSView may be subclassed; MapView has no Drop and keeps NSView's
    // initialiser contract (created with `initWithFrame:` below).
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpoolMapView"]
    #[ivars = Rc<Inbox>]
    struct MapView;

    impl MapView {
        /// Top-left origin, like the rest of Spool and the map's layout.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// The panel never becomes key, so without this the first click would
        /// only "activate" it.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        /// Tiles and labels are decoration: every click comes here.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<&NSView> {
            let view: &NSView = self;
            Some(view)
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            self.ivars().push(Raw::MapClick(Point::new(at.x, at.y)));
        }
    }

    unsafe impl NSObjectProtocol for MapView {}
);

impl MapView {
    fn new(mtm: MainThreadMarker, inbox: Rc<Inbox>) -> Retained<MapView> {
        let this = MapView::alloc(mtm).set_ivars(inbox);
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(10.0, 10.0));
        // SAFETY: NSView's designated initialiser, called once on a fresh allocation.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

fn color(rgb: Rgb, alpha: f64) -> Retained<NSColor> {
    let [r, g, b] = rgb.unit();
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, alpha)
}

/// A filled, optionally outlined, rounded rectangle.
fn plate(
    mtm: MainThreadMarker,
    frame: Rect,
    fill: Retained<NSColor>,
    radius: f64,
) -> Retained<NSBox> {
    let plate = NSBox::new(mtm);
    plate.setBoxType(NSBoxType::Custom);
    plate.setTitlePosition(NSTitlePosition::NoTitle);
    plate.setBorderWidth(0.0);
    plate.setCornerRadius(radius);
    plate.setFillColor(&fill);
    plate.setFrame(ns_rect(frame));
    plate
}

fn ns_rect(r: Rect) -> NSRect {
    NSRect::new(NSPoint::new(r.x, r.y), NSSize::new(r.width, r.height))
}

/// `rgba` as an AppKit colour.
fn rgba(c: Rgba) -> Retained<NSColor> {
    color(c.rgb, c.alpha)
}

/// One line of text, cut short with an ellipsis when it doesn't fit, centred
/// vertically in `rect`.
fn text_line(
    mtm: MainThreadMarker,
    text: &str,
    font: &NSFont,
    tint: Rgba,
    align: Align,
    rect: Rect,
) -> Retained<NSView> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    field.setFont(Some(font));
    field.setTextColor(Some(&rgba(tint)));
    field.setAlignment(match align {
        Align::Left => NSTextAlignment::Left,
        Align::Center => NSTextAlignment::Center,
        Align::Right => NSTextAlignment::Right,
    });
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    field.setMaximumNumberOfLines(1);
    let height = field.fittingSize().height.min(rect.height.max(1.0));
    field.setFrame(ns_rect(Rect::new(
        rect.x,
        rect.y + (rect.height - height) / 2.0,
        rect.width,
        height,
    )));
    Retained::into_super(Retained::into_super(field))
}

/// The overview: a map of the strip, clickable when pinned, or the pill that
/// flashes up after moving around.
pub struct MapPanel {
    mtm: MainThreadMarker,
    panel: Retained<NSPanel>,
    view: Retained<MapView>,
    /// Each app's icon, looked up once; `None` for an id with no app bundle.
    icons: RefCell<HashMap<String, Option<Retained<NSImage>>>>,
}

impl MapPanel {
    pub fn new(mtm: MainThreadMarker, inbox: Rc<Inbox>) -> MapPanel {
        let panel = floating_panel(mtm);
        // Dark whatever the system's setting, so the blur matches the tiles.
        // SAFETY: an immortal framework constant.
        let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
        panel.setAppearance(dark.as_deref());
        let view = MapView::new(mtm, inbox);
        panel.setContentView(Some(&view));
        MapPanel {
            mtm,
            panel,
            view,
            icons: RefCell::new(HashMap::new()),
        }
    }

    /// The icon of the app with bundle id `app_id`, as Finder shows it.
    fn icon(&self, app_id: &str) -> Option<Retained<NSImage>> {
        if app_id.is_empty() {
            return None;
        }
        self.icons
            .borrow_mut()
            .entry(app_id.to_owned())
            .or_insert_with(|| {
                let workspace = NSWorkspace::sharedWorkspace();
                let url =
                    workspace.URLForApplicationWithBundleIdentifier(&NSString::from_str(app_id))?;
                let path = url.path()?;
                Some(workspace.iconForFile(&path))
            })
            .clone()
    }

    pub fn show(&self, map: &Minimap) {
        let mtm = self.mtm;
        let k = map.scale;
        let size = Rect::new(0.0, 0.0, map.frame.width, map.frame.height);
        let mut views: Vec<Retained<NSView>> = Vec::new();

        // The backdrop: what's behind, blurred, then darkened a little.
        let blur = NSVisualEffectView::new(mtm);
        blur.setFrame(ns_rect(size));
        blur.setMaterial(NSVisualEffectMaterial::HUDWindow);
        blur.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        blur.setState(NSVisualEffectState::Active);
        blur.setWantsLayer(true);
        if let Some(layer) = blur.layer() {
            // SAFETY: CALayer's own property setters, with plain values; the
            // layer belongs to the view, which we keep below.
            unsafe {
                let _: () = msg_send![&*layer, setCornerRadius: map.radius];
                let _: () = msg_send![&*layer, setMasksToBounds: true];
            }
        }
        views.push(Retained::into_super(blur));
        views.push(Retained::into_super(plate(
            mtm,
            size,
            rgba(Rgba::new(BACKDROP, 0.35)),
            map.radius,
        )));

        let mark = || {
            let mark = plate(
                mtm,
                map.view,
                rgba(map.view_mark.fill()),
                map.view_mark.radius() * k,
            );
            if let Some(edge) = map.view_mark.edge() {
                mark.setBorderWidth(1.0);
                mark.setBorderColor(&rgba(edge));
            }
            Retained::into_super(mark)
        };
        if map.view_mark == ViewMark::Lens {
            views.push(mark());
        }

        // SAFETY: immortal framework constants.
        let (medium, semibold) = unsafe { (NSFontWeightMedium, NSFontWeightSemibold) };
        let name_font = NSFont::systemFontOfSize_weight(12.0 * k, medium);
        let title_font = NSFont::systemFontOfSize(11.0 * k);
        let letter_font = NSFont::systemFontOfSize_weight(11.0 * k, semibold);
        for tile in &map.tiles {
            let fill = plate(mtm, tile.rect, rgba(tile.look.fill()), tile.radius);
            if let Some(ring) = tile.look.ring() {
                fill.setBorderWidth(2.0 * k);
                fill.setBorderColor(&color(ring, 1.0));
            }
            views.push(Retained::into_super(fill));
            let text = tile.look.text();
            if let Some(at) = tile.icon {
                match self.icon(&tile.app_id) {
                    Some(image) => {
                        let icon = NSImageView::imageViewWithImage(&image, mtm);
                        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                        icon.setFrame(ns_rect(at));
                        icon.setAlphaValue(text.alpha);
                        views.push(Retained::into_super(Retained::into_super(icon)));
                    }
                    // No bundle to take an icon from: the app's first letter.
                    None => {
                        views.push(Retained::into_super(plate(
                            mtm,
                            at,
                            rgba(tile.look.chip()),
                            5.0 * k,
                        )));
                        views.push(text_line(
                            mtm,
                            &tile.letter,
                            &letter_font,
                            text,
                            Align::Center,
                            at,
                        ));
                    }
                }
            }
            if !tile.label.is_empty() {
                views.push(text_line(
                    mtm,
                    &tile.label,
                    &name_font,
                    text,
                    Align::Left,
                    tile.name_rect,
                ));
            }
            if let Some(at) = tile.title_rect.filter(|_| !tile.title.is_empty()) {
                let faint = Rgba::new(text.rgb, text.alpha * TITLE_ALPHA);
                views.push(text_line(
                    mtm,
                    &tile.title,
                    &title_font,
                    faint,
                    Align::Left,
                    at,
                ));
            }
        }
        if map.view_mark == ViewMark::Bar {
            views.push(mark());
        }

        for note in &map.notes {
            let (font, tint) = match note.tone {
                Tone::Strong => (
                    NSFont::systemFontOfSize_weight(12.0 * k, medium),
                    Rgba::new(crate::minimap::TEXT, 1.0),
                ),
                Tone::Hint => (NSFont::systemFontOfSize(11.0 * k), crate::minimap::HINT),
            };
            views.push(text_line(
                mtm, &note.text, &font, tint, note.align, note.rect,
            ));
        }
        self.view.setSubviews(&NSArray::from_retained_slice(&views));

        self.panel
            .setIgnoresMouseEvents(map.mode == MapMode::Glance);
        let f = map.frame;
        // AppKit's y axis points up from the primary display's bottom edge.
        let y = primary_frame(mtm).height - f.y - f.height;
        self.panel.setFrame_display(
            NSRect::new(NSPoint::new(f.x, y), NSSize::new(f.width, f.height)),
            true,
        );
        // The shadow follows the rounded backdrop, not the square window.
        self.panel.invalidateShadow();
        self.panel.orderFrontRegardless();
    }

    pub fn hide(&self) {
        self.panel.orderOut(None);
    }
}

/// The frame around the active window: a click-through panel a line's width
/// bigger than the window all round, holding only a rounded outline.
pub struct BorderPanel {
    mtm: MainThreadMarker,
    panel: Retained<NSPanel>,
}

impl BorderPanel {
    pub fn new(mtm: MainThreadMarker) -> BorderPanel {
        let panel = floating_panel(mtm);
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        BorderPanel { mtm, panel }
    }

    pub fn show(&self, border: &FocusBorder) {
        let w = border.width;
        let f = border.frame;
        let size = Rect::new(0.0, 0.0, f.width + 2.0 * w, f.height + 2.0 * w);
        // Rounder than the window by the line's width, so the two curves run
        // parallel around macOS's rounded window corners.
        let outline = plate(self.mtm, size, NSColor::clearColor(), 10.0 + w);
        outline.setBorderWidth(w);
        outline.setBorderColor(&color(border.color, 1.0));
        self.panel.setContentView(Some(&outline));
        // AppKit's y axis points up from the primary display's bottom edge.
        let y = primary_frame(self.mtm).height - (f.y - w) - size.height;
        self.panel.setFrame_display(
            NSRect::new(
                NSPoint::new(f.x - w, y),
                NSSize::new(size.width, size.height),
            ),
            true,
        );
        self.panel.orderFrontRegardless();
    }

    pub fn hide(&self) {
        self.panel.orderOut(None);
    }
}
