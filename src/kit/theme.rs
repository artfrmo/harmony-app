//! Harmony brand palette (from harmony.aseel.page), fonts and egui styling.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke, TextStyle,
    Vec2,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(8, 13, 28); // #080D1C
pub const SIDEBAR: Color32 = Color32::from_rgb(11, 17, 34);
pub const SURFACE: Color32 = Color32::from_rgb(15, 22, 41); // #0F1629
pub const SURFACE_2: Color32 = Color32::from_rgb(22, 32, 58);
pub const SURFACE_3: Color32 = Color32::from_rgb(30, 42, 74);
pub const BORDER: Color32 = Color32::from_rgb(35, 46, 75); // #232E4B
pub const TEXT: Color32 = Color32::from_rgb(212, 217, 229); // #D4D9E5
pub const TEXT_STRONG: Color32 = Color32::from_rgb(244, 246, 251);
pub const MUTED: Color32 = Color32::from_rgb(130, 141, 168);
pub const PRIMARY: Color32 = Color32::from_rgb(59, 110, 246); // #3B6EF6
pub const PRIMARY_LIGHT: Color32 = Color32::from_rgb(96, 144, 250); // #6090FA
#[allow(dead_code)]
pub const PRIMARY_DARK: Color32 = Color32::from_rgb(37, 83, 235); // #2553EB
pub const DEEP: Color32 = Color32::from_rgb(30, 49, 138); // #1E318A
pub const GREEN: Color32 = Color32::from_rgb(52, 211, 153);
pub const AMBER: Color32 = Color32::from_rgb(251, 191, 36);
pub const RED: Color32 = Color32::from_rgb(248, 113, 113);

/// Segoe Fluent Icons / MDL2 Assets code points.
pub mod icon {
    pub const BLUETOOTH: &str = "\u{E702}";
    pub const PHONE: &str = "\u{E8EA}";
    pub const VOLUME: &str = "\u{E767}";
    pub const MUTE: &str = "\u{E74F}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const ADD: &str = "\u{E710}";
    pub const STAR: &str = "\u{E734}";
    pub const STAR_FILL: &str = "\u{E735}";
    pub const EDIT: &str = "\u{E70F}";
    pub const SEARCH: &str = "\u{E721}";
    pub const SPEAKER: &str = "\u{E7F5}";
    pub const HISTORY: &str = "\u{E81C}";
    pub const CHECK: &str = "\u{E73E}";
    pub const CLOSE: &str = "\u{E711}";
    pub const WARNING: &str = "\u{E7BA}";
    pub const INFO: &str = "\u{E946}";
    pub const MUSIC: &str = "\u{E8D6}";
    pub const DELETE: &str = "\u{E74D}";
    pub const HOME: &str = "\u{E80F}";
    pub const DISPLAY: &str = "\u{E7F4}";
    pub const DRIVE: &str = "\u{EDA2}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const FILE: &str = "\u{E8A5}";
    pub const KEYBOARD: &str = "\u{E92E}";
    pub const GAME: &str = "\u{E7FC}";
    pub const OPEN: &str = "\u{E8A7}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const SAVE: &str = "\u{E74E}";
    pub const UP: &str = "\u{E74A}";
    pub const CHART: &str = "\u{E9D2}";
    pub const TAG: &str = "\u{E8EC}";
    pub const STOP: &str = "\u{E71A}";
}

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn sb(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(semibold()).size(size)
}

fn load_font(defs: &mut FontDefinitions, key: &str, files: &[&str]) -> bool {
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    for f in files {
        if let Ok(bytes) = std::fs::read(format!(r"{dir}\Fonts\{f}")) {
            defs.font_data.insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
            return true;
        }
    }
    false
}

pub fn install(ctx: &egui::Context) {
    // ---- fonts: Segoe UI (+ semibold) with the Windows icon font as a glyph fallback ----
    let mut defs = FontDefinitions::default();
    let has_ui = load_font(&mut defs, "segoe", &["segoeui.ttf"]);
    let has_sb = load_font(&mut defs, "segoe-sb", &["seguisb.ttf", "segoeuib.ttf"]);
    let has_icons = load_font(&mut defs, "icons", &["SegoeIcons.ttf", "segmdl2.ttf"]);

    let base = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut prop = Vec::new();
    if has_ui {
        prop.push("segoe".to_owned());
    }
    if has_icons {
        prop.push("icons".to_owned());
    }
    prop.extend(base.iter().cloned());
    let mut bold = Vec::new();
    if has_sb {
        bold.push("segoe-sb".to_owned());
    }
    bold.extend(prop.iter().cloned());
    defs.families.insert(FontFamily::Proportional, prop);
    defs.families.insert(semibold(), bold);
    if has_icons {
        if let Some(mono) = defs.families.get_mut(&FontFamily::Monospace) {
            mono.push("icons".to_owned());
        }
    }
    ctx.set_fonts(defs);

    // ---- style ----
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.text_styles = [
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Heading, FontId::new(22.0, semibold())),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(14.0, 7.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.slider_rail_height = 6.0;

        let v = &mut s.visuals;
        v.dark_mode = true;
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.extreme_bg_color = Color32::from_rgb(11, 17, 34);
        v.faint_bg_color = SURFACE;
        v.override_text_color = Some(TEXT);
        v.hyperlink_color = PRIMARY_LIGHT;
        v.selection.bg_fill = PRIMARY.gamma_multiply(0.55);
        v.selection.stroke = Stroke::new(1.0, PRIMARY_LIGHT);
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Circle;

        let r = CornerRadius::same(8);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = SURFACE;
        w.noninteractive.weak_bg_fill = SURFACE;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = r;

        w.inactive.bg_fill = SURFACE_3;
        w.inactive.weak_bg_fill = SURFACE_2;
        w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.corner_radius = r;

        w.hovered.bg_fill = PRIMARY_LIGHT;
        w.hovered.weak_bg_fill = SURFACE_3;
        w.hovered.bg_stroke = Stroke::new(1.0, PRIMARY.gamma_multiply(0.7));
        w.hovered.fg_stroke = Stroke::new(1.5, TEXT_STRONG);
        w.hovered.corner_radius = r;
        w.hovered.expansion = 0.0;

        w.active.bg_fill = PRIMARY_LIGHT;
        w.active.weak_bg_fill = DEEP;
        w.active.bg_stroke = Stroke::new(1.0, PRIMARY_LIGHT);
        w.active.fg_stroke = Stroke::new(1.5, TEXT_STRONG);
        w.active.corner_radius = r;
        w.active.expansion = 0.0;

        w.open = w.active;
    });
}
