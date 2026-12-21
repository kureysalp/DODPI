//! Fonts and colours.

use std::sync::Arc;

use eframe::egui::{
    Color32, Context, FontData, FontDefinitions, FontFamily, FontId, FontTweak, TextStyle, Theme,
};

const TEXT: &str = "text";
const SEMIBOLD: &str = "semibold";
const FALLBACK: &str = "fallback";

pub fn body_font() -> FontId {
    FontId::proportional(14.0)
}

pub fn button_font() -> FontId {
    FontId::proportional(15.0)
}

pub fn heading_font() -> FontId {
    FontId::new(20.0, FontFamily::Name(SEMIBOLD.into()))
}

pub fn status_font() -> FontId {
    FontId::new(24.0, FontFamily::Name(SEMIBOLD.into()))
}

pub struct Palette {
    pub window: Color32,
    pub card: Color32,
    pub card_border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub error: Color32,
    /// Main button and ticked checkbox: resting, hovered, pressed.
    pub accent: [Color32; 3],
    pub on_accent: Color32,
    /// Secondary button and empty checkbox: resting, hovered, pressed.
    pub control: [Color32; 3],
    pub control_border: Color32,
    pub active: Color32,
    pub warning: Color32,
    /// Drawn on top of `active`, `muted` and `warning`.
    pub on_status: Color32,
}

const LIGHT: Palette = Palette {
    window: Color32::from_rgb(0xF3, 0xF3, 0xF3),
    card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    card_border: Color32::from_rgb(0xE0, 0xE0, 0xE0),
    text: Color32::from_rgb(0x1B, 0x1B, 0x1B),
    muted: Color32::from_rgb(0x60, 0x60, 0x60),
    error: Color32::from_rgb(0xB3, 0x26, 0x1E),
    accent: [
        Color32::from_rgb(0x0F, 0x76, 0x6E),
        Color32::from_rgb(0x0D, 0x68, 0x61),
        Color32::from_rgb(0x0B, 0x5A, 0x54),
    ],
    on_accent: Color32::WHITE,
    control: [
        Color32::from_rgb(0xFF, 0xFF, 0xFF),
        Color32::from_rgb(0xF9, 0xF9, 0xF9),
        Color32::from_rgb(0xEC, 0xEC, 0xEC),
    ],
    control_border: Color32::from_rgb(0x86, 0x86, 0x86),
    active: Color32::from_rgb(0x0F, 0x76, 0x6E),
    warning: Color32::from_rgb(0x9A, 0x5B, 0x00),
    on_status: Color32::WHITE,
};

const DARK: Palette = Palette {
    window: Color32::from_rgb(0x20, 0x20, 0x20),
    card: Color32::from_rgb(0x2B, 0x2B, 0x2B),
    card_border: Color32::from_rgb(0x3A, 0x3A, 0x3A),
    text: Color32::from_rgb(0xF5, 0xF5, 0xF5),
    muted: Color32::from_rgb(0xB4, 0xB4, 0xB4),
    error: Color32::from_rgb(0xFF, 0x9D, 0x94),
    accent: [
        Color32::from_rgb(0x4F, 0xD1, 0xC0),
        Color32::from_rgb(0x46, 0xBD, 0xAD),
        Color32::from_rgb(0x3D, 0xA8, 0x9A),
    ],
    on_accent: Color32::from_rgb(0x05, 0x21, 0x1E),
    control: [
        Color32::from_rgb(0x33, 0x33, 0x33),
        Color32::from_rgb(0x3D, 0x3D, 0x3D),
        Color32::from_rgb(0x2D, 0x2D, 0x2D),
    ],
    control_border: Color32::from_rgb(0x8E, 0x8E, 0x8E),
    active: Color32::from_rgb(0x4F, 0xD1, 0xC0),
    warning: Color32::from_rgb(0xFF, 0xC2, 0x57),
    on_status: Color32::from_rgb(0x20, 0x20, 0x20),
};

pub fn palette(theme: Theme) -> &'static Palette {
    match theme {
        Theme::Light => &LIGHT,
        Theme::Dark => &DARK,
    }
}

pub fn apply(ctx: &Context) {
    ctx.set_fonts(fonts());
    // The window has a fixed size, so zooming would only cut content off.
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
    for theme in [Theme::Light, Theme::Dark] {
        let palette = palette(theme);
        ctx.style_mut_of(theme, |style| {
            style.text_styles.insert(TextStyle::Body, body_font());
            style.visuals.panel_fill = palette.window;
        });
    }
}

/// Segoe UI on Windows, with an embedded font for when it is missing and for
/// other systems.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    let mut add = |name: &str, data: FontData| {
        fonts.font_data.insert(name.into(), Arc::new(data));
    };
    add(
        FALLBACK,
        FontData::from_static(epaint_default_fonts::UBUNTU_LIGHT),
    );
    let system = |file: &str| {
        let windows = std::env::var_os("WINDIR")?;
        let path = std::path::Path::new(&windows).join("Fonts").join(file);
        let data = FontData::from_owned(std::fs::read(path).ok()?);
        // Centres the capitals in the line, so text sits level with icons.
        Some(data.tweak(FontTweak {
            y_offset_factor: -0.06,
            ..Default::default()
        }))
    };
    let mut text = vec![FALLBACK.to_owned()];
    if let Some(data) = system("segoeui.ttf") {
        add(TEXT, data);
        text.insert(0, TEXT.into());
    }
    let mut semibold = text.clone();
    if let Some(data) = system("seguisb.ttf") {
        add(SEMIBOLD, data);
        semibold.insert(0, SEMIBOLD.into());
    }
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), semibold);
    fonts.families.insert(FontFamily::Monospace, text.clone());
    fonts.families.insert(FontFamily::Proportional, text);
    fonts
}
