//! The HUD: a translucent, click-through panel near the bottom of the screen with keyboard focus,
//! or the smaller tag of `hud.position = "adhere"` at the text caret. Both are a `Hud`, at a scale.

use objc2::rc::Retained;
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFont, NSPanel, NSScreen, NSTextAlignment, NSTextField, NSView,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString, ns_string};

use crate::config::HudConfig;
use crate::hud::{
    Appearance, BOTTOM_MARGIN, CARET_GAP, CORNER_RADIUS, HEIGHT, MINI_SCALE, STRIPE, ScreenRect,
    WIDTH, place_at_caret,
};
use crate::state::{Color, Rgb, Snapshot};

/// The gap between the box and the bottom of the screen, in points.
const HUD_BOTTOM_MARGIN: f64 = BOTTOM_MARGIN as f64;
/// `NSStatusWindowLevel`.
const STATUS_WINDOW_LEVEL: isize = 25;

/// How often the HUD's brightness is updated.
pub const FADE_STEP_SECS: f64 = 1.0 / 60.0;

pub struct Hud {
    /// Points per logical pixel of the box: 1 for the box, `MINI_SCALE` for the tag.
    scale: f64,
    panel: Retained<NSPanel>,
    glyph: Retained<NSTextField>,
    /// The stripe on the left, in the input method's colour.
    stripe: Retained<NSView>,
    /// The input method's label on the stripe.
    stripe_label: Retained<NSTextField>,
    /// The current appearance. `Some` while a chain of step timers runs.
    run: Option<Appearance>,
    /// The last brightness, from 0.0 to 1.0.
    level: f32,
}

impl Hud {
    /// The box, drawn at `scale` points per logical pixel: 1 for the box, `MINI_SCALE` for the tag.
    /// Retina screens need nothing more, since AppKit works in points.
    pub fn new(mtm: MainThreadMarker, scale: f64) -> Hud {
        let (width, height, stripe_width) = (
            WIDTH as f64 * scale,
            HEIGHT as f64 * scale,
            STRIPE as f64 * scale,
        );
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height));
        let panel = {
            NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc::<NSPanel>(),
                frame,
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        panel.setLevel(STATUS_WINDOW_LEVEL);
        panel.setOpaque(false);
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        let glyph = label(
            mtm,
            NSRect::new(
                NSPoint::new(stripe_width, (height - 66.0 * scale) / 2.0),
                NSSize::new(width - stripe_width, 66.0 * scale),
            ),
            52.0 * scale,
            true,
            &NSColor::whiteColor(),
        );
        let stripe = NSView::new(mtm);
        stripe.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(stripe_width, height),
        ));
        stripe.setWantsLayer(true);
        let stripe_label = label(
            mtm,
            NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(stripe_width, 60.0 * scale),
            ),
            40.0 * scale,
            true,
            &NSColor::blackColor(),
        );
        if let Some(view) = panel.contentView() {
            view.setWantsLayer(true);
            if let Some(layer) = view.layer() {
                layer.setCornerRadius(CORNER_RADIUS as f64 * scale);
                // Clip the stripe to the rounded corners.
                layer.setMasksToBounds(true);
                layer.setBackgroundColor(Some(&ns_color(Color::Black.fill()).CGColor()));
            }
            view.addSubview(&stripe);
            view.addSubview(&stripe_label);
            view.addSubview(&glyph);
        }
        Hud {
            scale,
            panel,
            glyph,
            stripe,
            stripe_label,
            run: None,
            level: 0.0,
        }
    }

    /// Shows `snapshot` near the bottom of the screen with keyboard focus. The caller starts the
    /// chain of `step` calls unless one runs already.
    pub fn show(&mut self, mtm: MainThreadMarker, config: &HudConfig, snapshot: Snapshot) {
        // The screen of the window with keyboard focus. The first (primary) screen if there is none.
        let screen = NSScreen::mainScreen(mtm).or_else(|| NSScreen::screens(mtm).firstObject());
        let origin = screen.map(|screen| {
            let area = screen.visibleFrame();
            NSPoint::new(
                area.origin.x + (area.size.width - self.panel.frame().size.width) / 2.0,
                area.origin.y + HUD_BOTTOM_MARGIN,
            )
        });
        self.present(config, snapshot, origin);
    }

    /// Shows `snapshot` with its bottom-left corner at `origin`, in Cocoa screen coordinates.
    pub fn show_at(&mut self, config: &HudConfig, snapshot: Snapshot, origin: NSPoint) {
        self.present(config, snapshot, Some(origin));
    }

    /// Hides it at once, and ends its fade.
    pub fn hide(&mut self) {
        self.panel.orderOut(None);
        self.level = 0.0;
        self.run = None;
    }

    /// Whether its fade runs, which is while a chain of `step` calls is due.
    pub fn fading(&self) -> bool {
        self.run.is_some()
    }

    fn present(&mut self, config: &HudConfig, snapshot: Snapshot, origin: Option<NSPoint>) {
        let scale = self.scale;
        let (stripe_width, height) = (STRIPE as f64 * scale, HEIGHT as f64 * scale);
        let style = config.style(snapshot);
        let colors = style.colors;
        if let Some(layer) = self.panel.contentView().and_then(|view| view.layer()) {
            layer.setBackgroundColor(Some(&ns_color(colors.background).CGColor()));
        }
        if let Some(layer) = self.stripe.layer() {
            layer.setBackgroundColor(Some(&ns_color(colors.stripe).CGColor()));
        }
        self.glyph.setTextColor(Some(&ns_color(colors.glyph)));
        self.glyph
            .setStringValue(&NSString::from_str(snapshot.glyph()));
        // A one-character label is bigger than a two-character one. The field is centred on the stripe.
        let size = if style.label.chars().count() > 1 {
            24.0 * scale
        } else {
            34.0 * scale
        };
        let label_height = size * 1.4;
        self.stripe_label
            .setFont(Some(&NSFont::boldSystemFontOfSize(size)));
        self.stripe_label.setFrame(NSRect::new(
            NSPoint::new(0.0, (height - label_height) / 2.0),
            NSSize::new(stripe_width, label_height),
        ));
        self.stripe_label
            .setTextColor(Some(&ns_color(colors.stripe_text)));
        self.stripe_label
            .setStringValue(&NSString::from_str(&style.label));
        if let Some(origin) = origin {
            self.panel.setFrameOrigin(origin);
        }
        // Showing again while still visible carries on from the current brightness.
        let level_now = self.panel.isVisible().then_some(self.level);
        let appearance = Appearance::start(config.fade(), level_now);
        self.level = appearance.level().unwrap_or(0.0);
        self.panel
            .setAlphaValue(config.opacity as f64 * self.level as f64);
        self.panel.orderFrontRegardless();
        self.run = Some(appearance);
    }

    /// One step of the fade: sets the brightness. Returns true when another step is due, and false
    /// when the fade is over and the HUD is hidden.
    pub fn step(&mut self, config: &HudConfig) -> bool {
        let Some(run) = self.run else { return false };
        let Some(level) = run.level() else {
            self.hide();
            return false;
        };
        self.level = level;
        self.panel
            .setAlphaValue(config.opacity as f64 * self.level as f64);
        true
    }
}

/// Where the tag goes for a text caret, in Cocoa screen coordinates (its bottom-left corner).
/// `caret` is in the coordinates of Accessibility: points from the top-left corner of the primary
/// screen, with y growing downwards. `None` when the caret is on no screen or is bogus.
// TODO(mac-test): test on a Mac that the tag sits below and right of the caret on a second screen,
// above or below the primary one, and near the screen edges and the Dock.
pub fn tag_origin(mtm: MainThreadMarker, caret: ScreenRect) -> Option<NSPoint> {
    let screens = NSScreen::screens(mtm);
    // Cocoa measures y upwards from the bottom of the primary screen, Accessibility downwards
    // from its top.
    let primary_top = screens.firstObject()?.frame().size.height;
    let flip = |rect: NSRect| ScreenRect {
        left: rect.origin.x.round() as i32,
        top: (primary_top - rect.origin.y - rect.size.height).round() as i32,
        right: (rect.origin.x + rect.size.width).round() as i32,
        bottom: (primary_top - rect.origin.y).round() as i32,
    };
    let area = screens
        .iter()
        .find(|screen| flip(screen.frame()).contains(caret.left, caret.top))
        .map(|screen| flip(screen.visibleFrame()))?;
    let (width, height) = (
        (WIDTH as f64 * MINI_SCALE).round() as i32,
        (HEIGHT as f64 * MINI_SCALE).round() as i32,
    );
    let (x, y) = place_at_caret(caret, area, width, height, CARET_GAP)?;
    Some(NSPoint::new(x as f64, primary_top - (y + height) as f64))
}

fn label(
    mtm: MainThreadMarker,
    frame: NSRect,
    size: f64,
    bold: bool,
    color: &NSColor,
) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(ns_string!(""), mtm);
    field.setFrame(frame);
    field.setAlignment(NSTextAlignment::Center);
    field.setTextColor(Some(color));
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    field.setFont(Some(&font));
    field
}

fn ns_color([r, g, b]: Rgb) -> Retained<NSColor> {
    let channel = |v: u8| v as f64 / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(channel(r), channel(g), channel(b), 1.0)
}
