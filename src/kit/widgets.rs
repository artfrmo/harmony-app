//! Reusable Harmony-styled widgets and formatting helpers.

use super::theme::*;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, TextureHandle, Ui, pos2, vec2,
};
use std::time::Duration;

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    })
    .inner
}

pub fn card_frame() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(18))
}

pub fn section(ui: &mut Ui, title: &str) {
    ui.label(sb(title.to_uppercase(), 11.5).color(PRIMARY_LIGHT));
    ui.add_space(2.0);
}

pub fn page_header(ui: &mut Ui, title: &str, subtitle: &str) {
    ui.label(sb(title, 26.0).color(TEXT_STRONG));
    ui.label(RichText::new(subtitle).color(MUTED));
    ui.add_space(12.0);
}

pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(sb(text, 14.0).color(Color32::WHITE))
            .fill(PRIMARY)
            .stroke(Stroke::new(1.0, PRIMARY_LIGHT.gamma_multiply(0.5)))
            .corner_radius(CornerRadius::same(10))
            .min_size(vec2(96.0, 34.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn ghost_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(TEXT_STRONG))
            .fill(SURFACE_2)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(10))
            .min_size(vec2(0.0, 34.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn small_icon_button(ui: &mut Ui, ic: &str, tip: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(ic).size(14.0).color(MUTED))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .min_size(vec2(30.0, 30.0)),
    )
    .on_hover_text(tip)
}

pub fn pill(ui: &mut Ui, text: &str, color: Color32) {
    Frame::new()
        .fill(color.gamma_multiply(0.14))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin { left: 8, right: 8, top: 1, bottom: 1 })
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).color(color));
        });
}

pub fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 3.5, color);
}

pub fn pulse_dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(12.0, 14.0), Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    let k = (t * 2.0).fract();
    ui.painter().circle_filled(r.center(), 3.5 + k * 4.0, color.gamma_multiply(0.35 * (1.0 - k)));
    ui.painter().circle_filled(r.center(), 3.5, color);
}

pub fn avatar(ui: &mut Ui, size: f32, ic: &str, bg: Color32, fg: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let p = ui.painter();
    let cr = CornerRadius::same((size * 0.32) as u8);
    p.rect_filled(r, cr, bg);
    p.rect_stroke(r, cr, Stroke::new(1.0, Color32::from_white_alpha(14)), StrokeKind::Inside);
    p.text(r.center(), Align2::CENTER_CENTER, ic, FontId::proportional(size * 0.42), fg);
}

pub fn paint_logo(ui: &Ui, tex: &TextureHandle, rect: Rect, alpha: f32) {
    let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    ui.painter().image(tex.id(), rect, uv, Color32::WHITE.gamma_multiply(alpha));
}

pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), lerp_color(SURFACE_3, PRIMARY, t));
    p.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0, if *on { PRIMARY_LIGHT.gamma_multiply(0.6) } else { BORDER }),
        StrokeKind::Inside,
    );
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    p.circle_filled(pos2(x, rect.center().y), 8.0, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn setting_row(ui: &mut Ui, title: &str, sub: &str, value: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(sb(title, 15.0).color(TEXT_STRONG));
            ui.label(RichText::new(sub).color(MUTED).size(12.5));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            changed = toggle(ui, value).changed();
        });
    });
    changed
}

/// Coloured notice box; returns true if its button (if any) was clicked.
pub fn banner(ui: &mut Ui, color: Color32, ic: &str, title: &str, body: &str, button: Option<&str>) -> bool {
    let mut clicked = false;
    Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(ic).size(18.0).color(color));
                ui.vertical(|ui| {
                    ui.label(sb(title, 15.0).color(TEXT_STRONG));
                    ui.add(egui::Label::new(RichText::new(body).color(TEXT)).wrap());
                });
                if let Some(b) = button {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        clicked = primary_button(ui, b).clicked();
                    });
                }
            });
        });
    clicked
}

/// A labelled stat used on dashboard cards.
pub fn stat(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(RichText::new(label).size(11.5).color(MUTED));
        ui.label(sb(value, 17.0).color(color));
    });
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn fmt_bytes(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{b} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

pub fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn now_hms() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

/// A thin usage bar (e.g. disk fill, share of parent).
pub fn bar(ui: &mut Ui, width: f32, frac: f32, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(3), SURFACE_3);
    let mut f = r;
    f.set_width((r.width() * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { 3.0 } else { 0.0 }));
    p.rect_filled(f, CornerRadius::same(3), color);
}
