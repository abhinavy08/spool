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
use crate::minimap::{Align, BACKDROP, Rgb, Rgba};
use crate::scene::{Clicks, Item, Lines, Scene, Slot, Text, Weight};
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
    #[ivars = ViewIvars]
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
            let ivars = self.ivars();
            ivars.inbox.push(Raw::SceneClick(ivars.slot, Point::new(at.x, at.y)));
        }
    }

    unsafe impl NSObjectProtocol for MapView {}
);

/// Where a panel's clicks go, and which panel it is.
struct ViewIvars {
    inbox: Rc<Inbox>,
    slot: Slot,
}

impl MapView {
    fn new(mtm: MainThreadMarker, ivars: ViewIvars) -> Retained<MapView> {
        let this = MapView::alloc(mtm).set_ivars(ivars);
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

fn font(size: f64, weight: Weight) -> Retained<NSFont> {
    // SAFETY: immortal framework constants.
    let weight = unsafe {
        match weight {
            Weight::Regular => NSFontWeightRegular,
            Weight::Medium => NSFontWeightMedium,
            Weight::Semibold => NSFontWeightSemibold,
        }
    };
    NSFont::systemFontOfSize_weight(size, weight)
}

/// Text cut short with an ellipsis when it doesn't fit, centred vertically
/// in its rectangle.
fn text_view(mtm: MainThreadMarker, text: &Text) -> Retained<NSView> {
    let string = NSString::from_str(&text.text);
    let field = match text.lines {
        Lines::One => NSTextField::labelWithString(&string, mtm),
        Lines::Two => NSTextField::wrappingLabelWithString(&string, mtm),
    };
    field.setFont(Some(&font(text.size, text.weight)));
    field.setTextColor(Some(&rgba(text.color.color)));
    field.setAlignment(match text.align {
        Align::Left => NSTextAlignment::Left,
        Align::Center => NSTextAlignment::Center,
        Align::Right => NSTextAlignment::Right,
    });
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let rect = text.rect;
    match text.lines {
        Lines::One => field.setMaximumNumberOfLines(1),
        Lines::Two => {
            field.setMaximumNumberOfLines(2);
            field.setPreferredMaxLayoutWidth(rect.width);
        }
    }
    let height = field.fittingSize().height.min(rect.height.max(1.0));
    field.setFrame(ns_rect(Rect::new(
        rect.x,
        rect.y + (rect.height - height) / 2.0,
        rect.width,
        height,
    )));
    Retained::into_super(Retained::into_super(field))
}

/// One of Spool's panels: the overview, the shortcut sheet, the search list,
/// the workspaces overview or the hint bar, painted from a [`Scene`].
pub struct ScenePanel {
    mtm: MainThreadMarker,
    panel: Retained<NSPanel>,
    view: Retained<MapView>,
    /// Each app's icon, looked up once; `None` for an id with no app bundle.
    icons: RefCell<HashMap<String, Option<Retained<NSImage>>>>,
}

impl ScenePanel {
    pub fn new(mtm: MainThreadMarker, inbox: Rc<Inbox>, slot: Slot) -> ScenePanel {
        let panel = floating_panel(mtm);
        // Dark whatever the system's setting, so the blur matches the tiles.
        // SAFETY: an immortal framework constant.
        let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
        panel.setAppearance(dark.as_deref());
        let view = MapView::new(mtm, ViewIvars { inbox, slot });
        panel.setContentView(Some(&view));
        ScenePanel {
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

    pub fn show(&self, scene: &Scene) {
        let mtm = self.mtm;
        let size = Rect::new(0.0, 0.0, scene.frame.width, scene.frame.height);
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
                let _: () = msg_send![&*layer, setCornerRadius: scene.radius];
                let _: () = msg_send![&*layer, setMasksToBounds: true];
            }
        }
        views.push(Retained::into_super(blur));
        views.push(Retained::into_super(plate(
            mtm,
            size,
            rgba(Rgba::new(BACKDROP, 0.35)),
            scene.radius,
        )));

        let k = scene.scale;
        for item in &scene.items {
            match item {
                Item::Shape(shape) => {
                    let fill = plate(mtm, shape.rect, rgba(shape.fill.color), shape.radius);
                    if let Some((edge, width)) = shape.edge {
                        fill.setBorderWidth(width);
                        fill.setBorderColor(&rgba(edge.color));
                    }
                    views.push(Retained::into_super(fill));
                }
                Item::Text(text) => views.push(text_view(mtm, text)),
                Item::Icon(icon) => match self.icon(&icon.app_id) {
                    Some(image) => {
                        let view = NSImageView::imageViewWithImage(&image, mtm);
                        view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                        view.setFrame(ns_rect(icon.rect));
                        view.setAlphaValue(icon.alpha);
                        views.push(Retained::into_super(Retained::into_super(view)));
                    }
                    // No bundle to take an icon from: the app's first letter.
                    None => {
                        let chip = plate(mtm, icon.rect, rgba(icon.chip.color), 5.0 * k);
                        views.push(Retained::into_super(chip));
                        views.push(text_view(
                            mtm,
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
                        ));
                    }
                },
            }
        }
        self.view.setSubviews(&NSArray::from_retained_slice(&views));

        self.panel
            .setIgnoresMouseEvents(scene.clicks == Clicks::Pass);
        let f = scene.frame;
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
