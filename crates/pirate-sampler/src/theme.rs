use std::sync::atomic::{AtomicBool, Ordering};

use nih_plug_egui::egui::{self, Color32, CornerRadius, FontId, Margin, Stroke, Visuals};

/// Runtime theme switch, bound to `t`. The vintage artwork theme is the default;
/// the alternate palette is the original pure-monochrome look.
static MONOCHROME: AtomicBool = AtomicBool::new(false);

/// Whether the black-and-white theme is currently selected.
pub fn is_monochrome() -> bool {
    MONOCHROME.load(Ordering::Relaxed)
}

/// Swap between the vintage and black-and-white themes.
pub fn toggle() {
    MONOCHROME.fetch_xor(true, Ordering::Relaxed);
}

struct Palette {
    bg: Color32,
    panel: Color32,
    card: Color32,
    stroke: Color32,
    text: Color32,
    muted: Color32,
    disabled_text: Color32,
    accent: Color32,
    accent_hover: Color32,
    danger: Color32,
    hover_fill: Color32,
    track_fill: Color32,
    disabled_stroke: Color32,
    plot_bg: Color32,
}

/// 70s Silver Lab: satin brushed aluminum faceplate, dark engraved legends, red LED accents.
const VINTAGE: Palette = Palette {
    bg: Color32::from_rgb(0x11, 0x14, 0x18),
    panel: Color32::from_rgb(0xC2, 0xC6, 0xCC),
    card: Color32::from_rgb(0x28, 0x2C, 0x33),
    stroke: Color32::from_rgb(0x6E, 0x76, 0x82),
    text: Color32::from_rgb(0x1C, 0x20, 0x26),
    muted: Color32::from_rgb(0x46, 0x4E, 0x5A),
    disabled_text: Color32::from_rgb(0x6D, 0x75, 0x82),
    accent: Color32::from_rgb(0x34, 0xD3, 0x99),
    accent_hover: Color32::from_rgb(0x6E, 0xE7, 0xB7),
    danger: Color32::from_rgb(0xEF, 0x44, 0x44),
    hover_fill: Color32::from_rgb(0x36, 0x3C, 0x46),
    track_fill: Color32::from_rgb(0x16, 0x19, 0x1E),
    disabled_stroke: Color32::from_rgb(0x88, 0x90, 0x9B),
    plot_bg: Color32::from_rgb(0x09, 0x0C, 0x0E),
};

/// Pure monochrome greyscale palette — zero hue anywhere.
const MONOCHROME_PALETTE: Palette = Palette {
    bg: Color32::from_rgb(0x00, 0x00, 0x00),
    panel: Color32::from_rgb(0x0B, 0x0B, 0x0B),
    card: Color32::from_rgb(0x14, 0x14, 0x14),
    stroke: Color32::from_rgb(0x2E, 0x2E, 0x2E),
    text: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    muted: Color32::from_rgb(0x9A, 0x9A, 0x9A),
    disabled_text: Color32::from_rgb(0x6A, 0x6A, 0x6A),
    accent: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    accent_hover: Color32::from_rgb(0xE8, 0xE8, 0xE8),
    danger: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    hover_fill: Color32::from_rgb(0x1A, 0x1A, 0x1A),
    track_fill: Color32::from_rgb(0x2A, 0x2A, 0x2A),
    disabled_stroke: Color32::from_rgb(0x3A, 0x3A, 0x3A),
    plot_bg: Color32::from_rgb(0x00, 0x00, 0x00),
};

fn palette() -> &'static Palette {
    if is_monochrome() {
        &MONOCHROME_PALETTE
    } else {
        &VINTAGE
    }
}

pub fn bg() -> Color32 {
    palette().bg
}

pub fn panel() -> Color32 {
    palette().panel
}

pub fn stroke() -> Color32 {
    palette().stroke
}

pub fn text() -> Color32 {
    palette().text
}

pub fn muted() -> Color32 {
    palette().muted
}

pub fn disabled_text() -> Color32 {
    palette().disabled_text
}

pub fn accent() -> Color32 {
    palette().accent
}

pub fn accent_hover() -> Color32 {
    palette().accent_hover
}

pub fn danger() -> Color32 {
    palette().danger
}

pub fn hover_fill() -> Color32 {
    palette().hover_fill
}

pub fn track_fill() -> Color32 {
    palette().track_fill
}

pub fn disabled_stroke() -> Color32 {
    palette().disabled_stroke
}

/// Backing colour of the waveform plot.
pub fn plot_bg() -> Color32 {
    palette().plot_bg
}

// Geometry tokens (hard-edged instrument panel: every corner is square)
pub const CARD_RADIUS: u8 = 0;
pub const CONTROL_RADIUS: u8 = 0;
pub const PAD_SM: i8 = 8;
pub const PAD_MD: i8 = 10;

// Typography hierarchy (built-in font only)
pub fn font_title() -> FontId {
    FontId::proportional(15.0)
}

pub fn font_body() -> FontId {
    FontId::proportional(12.5)
}

pub fn font_small() -> FontId {
    FontId::proportional(11.0)
}

pub fn font_tiny() -> FontId {
    FontId::proportional(10.0)
}

pub fn apply(ctx: &egui::Context) {
    let pal = palette();
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.window_margin = Margin::same(PAD_SM);
    style.spacing.slider_width = 140.0;

    let mut visuals = Visuals::dark();
    visuals.override_text_color = Some(pal.text);
    visuals.slider_trailing_fill = true;
    visuals.panel_fill = pal.bg;
    visuals.window_fill = pal.panel;
    visuals.extreme_bg_color = pal.bg;
    visuals.faint_bg_color = pal.panel;
    visuals.window_corner_radius = CornerRadius::same(CARD_RADIUS);
    visuals.window_stroke = Stroke::new(1.0_f32, pal.stroke);

    let ctrl_radius = CornerRadius::same(CONTROL_RADIUS);

    visuals.widgets.noninteractive.bg_fill = pal.card;
    visuals.widgets.noninteractive.weak_bg_fill = pal.panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.stroke);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.muted);
    visuals.widgets.noninteractive.corner_radius = ctrl_radius;

    visuals.widgets.inactive.bg_fill = pal.card;
    visuals.widgets.inactive.weak_bg_fill = pal.card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.stroke);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text);
    visuals.widgets.inactive.corner_radius = ctrl_radius;

    visuals.widgets.hovered.bg_fill = pal.hover_fill;
    visuals.widgets.hovered.weak_bg_fill = pal.hover_fill;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent_hover);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, pal.text);
    visuals.widgets.hovered.corner_radius = ctrl_radius;

    // Illuminated pressed controls
    visuals.widgets.active.bg_fill = pal.accent;
    visuals.widgets.active.weak_bg_fill = pal.accent;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, pal.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, pal.bg);
    visuals.widgets.active.corner_radius = ctrl_radius;

    visuals.widgets.open.bg_fill = pal.hover_fill;
    visuals.widgets.open.weak_bg_fill = pal.hover_fill;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, pal.accent_hover);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, pal.text);
    visuals.widgets.open.corner_radius = ctrl_radius;

    visuals.selection.bg_fill = if is_monochrome() {
        Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 40)
    } else {
        Color32::from_rgba_unmultiplied(0xDB, 0x9D, 0x44, 40)
    };
    visuals.selection.stroke = Stroke::new(1.0_f32, pal.accent);

    style.visuals = visuals;
    ctx.set_style(style);
}
