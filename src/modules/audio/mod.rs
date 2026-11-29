//! Audio module: receive audio from paired phones/tablets over Bluetooth (A2DP sink).

mod bt;
mod output;

use super::{Cx, Module};
use crate::kit::notify::Kind;
use crate::kit::theme::{icon, sb, *};
use crate::kit::widgets::*;
use crate::kit::win::open_uri;
use eframe::egui::{self, Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const SRC: &str = "Audio";

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Settings {
    favorites: HashSet<String>,
    nicknames: HashMap<String, String>,
    auto_reconnect: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { favorites: HashSet::new(), nicknames: HashMap::new(), auto_reconnect: true }
    }
}

#[derive(Clone, PartialEq)]
enum Status {
    Idle,
    Connecting,
    Streaming(Instant),
    Retrying(Instant),
    Failed(String),
}

struct Device {
    id: String,
    name: String,
    status: Status,
    wanted: bool,
    attempts: u32,
}

pub struct Audio {
    settings: Settings,
    backend: Option<(bt::Backend, Receiver<bt::Event>)>,
    devices: Vec<Device>,
    enumerated: bool,
    radio: Option<Option<bool>>,
    unsupported: Option<String>,
    output: Option<output::Output>,
    output_checked: Instant,
    volume: f32,
    muted: bool,
    bars: [f32; 32],
    search: String,
    renaming: Option<(String, String)>,
}

impl Audio {
    pub fn new() -> Self {
        Self {
            settings: Settings::default(),
            backend: None,
            devices: Vec::new(),
            enumerated: false,
            radio: None,
            unsupported: None,
            output: None,
            output_checked: Instant::now(),
            volume: 0.5,
            muted: false,
            bars: [0.0; 32],
            search: String::new(),
            renaming: None,
        }
    }

    fn send(&self, cmd: bt::Cmd) {
        if let Some((b, _)) = &self.backend {
            b.send(cmd);
        }
    }

    fn display_name<'a>(&'a self, d: &'a Device) -> &'a str {
        self.settings.nicknames.get(&d.id).map(String::as_str).unwrap_or(&d.name)
    }

    fn name_of(&self, id: &str) -> String {
        self.devices.iter().find(|d| d.id == id).map(|d| self.display_name(d).to_string()).unwrap_or_else(|| "Device".into())
    }

    fn device_mut(&mut self, id: &str) -> Option<&mut Device> {
        self.devices.iter_mut().find(|d| d.id == id)
    }

    fn streaming(&self) -> Vec<(String, String, Instant)> {
        self.devices
            .iter()
            .filter_map(|d| match d.status {
                Status::Streaming(since) => Some((d.id.clone(), self.display_name(d).to_string(), since)),
                _ => None,
            })
            .collect()
    }

    fn connect(&mut self, id: &str) {
        if let Some(d) = self.device_mut(id) {
            d.wanted = true;
            d.attempts = 0;
            d.status = Status::Connecting;
        }
        self.send(bt::Cmd::Connect(id.to_string()));
    }

    fn disconnect(&mut self, id: &str) {
        if let Some(d) = self.device_mut(id) {
            d.wanted = false;
            if matches!(d.status, Status::Retrying(_) | Status::Failed(_)) {
                d.status = Status::Idle;
            }
        }
        self.send(bt::Cmd::Disconnect(id.to_string()));
    }

    fn retry_at(&self, d: &Device) -> Option<Instant> {
        if self.settings.favorites.contains(&d.id) {
            let secs = (5u64 << d.attempts.min(4)).min(60);
            Some(Instant::now() + Duration::from_secs(secs))
        } else if self.settings.auto_reconnect && d.wanted && d.attempts < 5 {
            Some(Instant::now() + Duration::from_secs(3 + 3 * d.attempts as u64))
        } else {
            None
        }
    }

    fn handle(&mut self, ev: bt::Event, cx: &mut Cx) {
        use bt::Event as E;
        match ev {
            E::DeviceAdded { id, name } => {
                if self.devices.iter().any(|d| d.id == id) {
                    return;
                }
                cx.notes.log(SRC, Kind::Info, format!("Found paired device “{name}”"));
                self.devices.push(Device { id: id.clone(), name, status: Status::Idle, wanted: false, attempts: 0 });
                if self.settings.favorites.contains(&id) && self.radio != Some(Some(false)) {
                    self.connect(&id);
                }
            }
            E::DeviceUpdated { .. } => {}
            E::DeviceRemoved { id } => {
                let name = self.name_of(&id);
                self.devices.retain(|d| d.id != id);
                cx.notes.log(SRC, Kind::Info, format!("“{name}” was unpaired"));
            }
            E::EnumerationCompleted => {
                self.enumerated = true;
                let n = self.devices.len();
                cx.notes.log(SRC, Kind::Info, format!("{n} paired audio source{} found", if n == 1 { "" } else { "s" }));
            }
            E::Connecting { id } => {
                if let Some(d) = self.device_mut(&id) {
                    d.status = Status::Connecting;
                }
            }
            E::Connected { id } => {
                if let Some(d) = self.device_mut(&id) {
                    d.status = Status::Streaming(Instant::now());
                    d.attempts = 0;
                    d.wanted = true;
                }
                let name = self.name_of(&id);
                cx.notes.notify(SRC, Kind::Success, format!("Connected to {name} — play something on it!"));
            }
            E::ConnectFailed { id, reason } => {
                let name = self.name_of(&id);
                let retry = self.devices.iter().find(|d| d.id == id).and_then(|d| self.retry_at(d));
                let quiet = self.devices.iter().find(|d| d.id == id).is_some_and(|d| d.attempts > 0);
                if let Some(d) = self.device_mut(&id) {
                    d.status = match retry {
                        Some(at) => Status::Retrying(at),
                        None => Status::Failed(reason.clone()),
                    };
                }
                if quiet {
                    cx.notes.log(SRC, Kind::Warn, format!("Couldn't reach {name}: {reason}"));
                } else {
                    cx.notes.notify(SRC, Kind::Warn, format!("Couldn't connect to {name}: {reason}"));
                }
            }
            E::Disconnected { id, by_user } => {
                let name = self.name_of(&id);
                if by_user {
                    if let Some(d) = self.device_mut(&id) {
                        d.status = Status::Idle;
                        d.wanted = false;
                    }
                    cx.notes.notify(SRC, Kind::Info, format!("Disconnected from {name}"));
                } else {
                    let retry = self.devices.iter().find(|d| d.id == id).and_then(|d| self.retry_at(d));
                    if let Some(d) = self.device_mut(&id) {
                        d.status = match retry {
                            Some(at) => Status::Retrying(at),
                            None => Status::Idle,
                        };
                    }
                    let tail = if retry.is_some() { " — reconnecting…" } else { "" };
                    cx.notes.notify(SRC, Kind::Warn, format!("Lost connection to {name}{tail}"));
                }
            }
            E::Radio(state) => {
                let was = self.radio;
                self.radio = Some(state);
                if let (Some(Some(prev)), Some(now)) = (was, state) {
                    if prev != now {
                        cx.notes.notify(SRC, Kind::Info, format!("Bluetooth turned {}", if now { "on" } else { "off" }));
                    }
                }
                if state == Some(true) && was == Some(Some(false)) {
                    let favs: Vec<String> = self
                        .devices
                        .iter()
                        .filter(|d| {
                            self.settings.favorites.contains(&d.id)
                                && !matches!(d.status, Status::Streaming(_) | Status::Connecting)
                        })
                        .map(|d| d.id.clone())
                        .collect();
                    for id in favs {
                        self.connect(&id);
                    }
                }
            }
            E::Error(e) => cx.notes.notify(SRC, Kind::Error, e),
            E::Unsupported(e) => {
                cx.notes.log(SRC, Kind::Error, e.clone());
                self.unsupported = Some(e);
                self.enumerated = true;
            }
        }
    }

    fn tick_retries(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = self
            .devices
            .iter()
            .filter(|d| matches!(d.status, Status::Retrying(at) if at <= now))
            .map(|d| d.id.clone())
            .collect();
        for id in due {
            if self.radio == Some(Some(false)) {
                continue;
            }
            if let Some(d) = self.device_mut(&id) {
                d.attempts += 1;
                d.status = Status::Connecting;
            }
            self.send(bt::Cmd::Connect(id));
        }
    }

    fn tick_audio(&mut self, ctx: &egui::Context) {
        if self.output.is_none() || self.output_checked.elapsed() > Duration::from_secs(3) {
            self.output_checked = Instant::now();
            if let Some(o) = output::Output::open_default() {
                self.output = Some(o);
            }
        }
        let streaming = self.devices.iter().any(|d| matches!(d.status, Status::Streaming(_)));
        let peak = match &self.output {
            Some(o) => {
                if !ctx.egui_is_using_pointer() {
                    self.volume = o.volume();
                    self.muted = o.muted();
                }
                if streaming { o.peak() } else { 0.0 }
            }
            None => 0.0,
        };
        let level = if self.muted { 0.0 } else { peak.sqrt() };
        let t = ctx.input(|i| i.time) as f32;
        let n = self.bars.len() as f32;
        for (i, b) in self.bars.iter_mut().enumerate() {
            let fi = i as f32;
            let wobble = ((t * (2.1 + fi * 0.31) + fi * 1.7).sin() * 0.5 + 0.5) * 0.6
                + ((t * (3.7 - fi * 0.05) + fi * 0.9).sin() * 0.5 + 0.5) * 0.4;
            let envelope = 0.55 + 0.45 * (std::f32::consts::PI * (fi + 0.5) / n).sin();
            let target = (level * envelope * (0.3 + 0.7 * wobble)).clamp(0.0, 1.0);
            let k = if target > *b { 0.45 } else { 0.12 };
            *b += (target - *b) * k;
        }
    }

    // ------------------------------------------------------------------ views

    fn hero(&mut self, ui: &mut Ui) {
        let live = self.streaming();
        let frame = Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, if live.is_empty() { BORDER } else { PRIMARY.gamma_multiply(0.55) }))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(Margin::same(22));
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            let r = ui.max_rect();
            let p = ui.painter().with_clip_rect(r.expand2(vec2(20.0, 20.0)));
            for (k, a) in [(150.0, 10u8), (100.0, 14), (60.0, 18)] {
                p.circle_filled(pos2(r.right() - 40.0, r.top() + 20.0), k, Color32::from_rgba_unmultiplied(59, 110, 246, a));
            }

            if let Some((id, name, since)) = live.first().cloned() {
                ui.horizontal(|ui| {
                    avatar(ui, 58.0, icon::MUSIC, PRIMARY, TEXT_STRONG);
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            pulse_dot(ui, GREEN);
                            ui.label(sb("NOW RECEIVING", 11.5).color(GREEN));
                        });
                        ui.label(sb(&name, 24.0).color(TEXT_STRONG));
                        let extra = if live.len() > 1 { format!("  ·  +{} more", live.len() - 1) } else { String::new() };
                        ui.label(RichText::new(format!("Streaming for {}{extra}", fmt_dur(since.elapsed()))).color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ghost_button(ui, &format!("{}   Disconnect", icon::CLOSE)).clicked() {
                            self.disconnect(&id);
                        }
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    avatar(ui, 58.0, icon::BLUETOOTH, SURFACE_2, PRIMARY_LIGHT);
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(sb("READY", 11.5).color(PRIMARY_LIGHT));
                        ui.label(sb("Ready to receive audio", 22.0).color(TEXT_STRONG));
                        ui.label(
                            RichText::new("Connect a paired phone or tablet below, then press play on it — the sound comes out of this PC.")
                                .color(MUTED),
                        );
                    });
                });
            }
            ui.add_space(14.0);
            self.equalizer(ui, 54.0);
            ui.add_space(12.0);
            self.volume_row(ui);
        });
    }

    fn equalizer(&self, ui: &mut Ui, height: f32) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let p = ui.painter_at(rect);
        let n = self.bars.len();
        let gap = 5.0;
        let w = ((rect.width() - gap * (n as f32 - 1.0)) / n as f32).max(2.0);
        for (i, &b) in self.bars.iter().enumerate() {
            let h = 5.0 + b * (rect.height() - 5.0);
            let x = rect.left() + i as f32 * (w + gap);
            let bar = Rect::from_min_size(pos2(x, rect.bottom() - h), vec2(w, h));
            p.rect_filled(bar, CornerRadius::same((w / 2.0).min(6.0) as u8), lerp_color(SURFACE_3, PRIMARY_LIGHT, (b * 1.6).min(1.0)));
        }
    }

    fn volume_row(&mut self, ui: &mut Ui) {
        Frame::new()
            .fill(Color32::from_rgb(11, 17, 34))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin { left: 12, right: 14, top: 8, bottom: 8 })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let ic = if self.muted || self.volume <= 0.001 { icon::MUTE } else { icon::VOLUME };
                    let mute_btn = egui::Button::new(RichText::new(ic).size(16.0).color(if self.muted { RED } else { TEXT_STRONG }))
                        .fill(SURFACE_2)
                        .corner_radius(CornerRadius::same(8))
                        .min_size(vec2(34.0, 30.0));
                    if ui.add(mute_btn).on_hover_text(if self.muted { "Unmute" } else { "Mute" }).clicked() {
                        self.muted = !self.muted;
                        if let Some(o) = &self.output {
                            o.set_muted(self.muted);
                        }
                    }
                    let out_name = self.output.as_ref().map(|o| o.name.clone()).unwrap_or_else(|| "No output device".into());
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new("PC volume").size(11.5).color(MUTED));
                        ui.label(RichText::new(format!("{}  {}", icon::SPEAKER, out_name)).size(13.0).color(TEXT));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_sized(
                            vec2(40.0, 20.0),
                            egui::Label::new(sb(format!("{}%", (self.volume * 100.0).round() as i32), 14.0).color(TEXT_STRONG)),
                        );
                        ui.spacing_mut().slider_width = (ui.available_width() - 16.0).clamp(80.0, 420.0);
                        if ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false)).changed() {
                            if let Some(o) = &self.output {
                                o.set_volume(self.volume);
                                if self.muted {
                                    o.set_muted(false);
                                    self.muted = false;
                                }
                            }
                        }
                    });
                });
            });
    }

    fn device_row(&mut self, ui: &mut Ui, i: usize, cx: &mut Cx) {
        let (id, status) = (self.devices[i].id.clone(), self.devices[i].status.clone());
        let name = self.display_name(&self.devices[i]).to_string();
        let real_name = self.devices[i].name.clone();
        let fav = self.settings.favorites.contains(&id);
        let streaming = matches!(status, Status::Streaming(_));

        let frame = Frame::new()
            .fill(if streaming { Color32::from_rgb(17, 28, 60) } else { SURFACE })
            .stroke(Stroke::new(1.0, if streaming { PRIMARY.gamma_multiply(0.6) } else { BORDER }))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin { left: 14, right: 14, top: 12, bottom: 12 });

        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (bg, fg) = if streaming { (PRIMARY, TEXT_STRONG) } else { (SURFACE_2, PRIMARY_LIGHT) };
                avatar(ui, 42.0, icon::PHONE, bg, fg);
                ui.add_space(4.0);

                let renaming_this = self.renaming.as_ref().is_some_and(|(rid, _)| *rid == id);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if renaming_this {
                        let (mut commit, mut cancel) = (false, false);
                        ui.horizontal(|ui| {
                            if let Some((_, buf)) = &mut self.renaming {
                                let r = ui.add(egui::TextEdit::singleline(buf).desired_width(200.0).hint_text(&real_name));
                                r.request_focus();
                                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    commit = true;
                                }
                                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                    cancel = true;
                                }
                            }
                            commit |= small_icon_button(ui, icon::CHECK, "Save").clicked();
                            cancel |= small_icon_button(ui, icon::CLOSE, "Cancel").clicked();
                        });
                        if commit {
                            if let Some((rid, buf)) = self.renaming.take() {
                                let t = buf.trim().to_string();
                                if t.is_empty() || t == real_name {
                                    self.settings.nicknames.remove(&rid);
                                } else {
                                    self.settings.nicknames.insert(rid, t);
                                }
                                cx.save = true;
                            }
                        } else if cancel {
                            self.renaming = None;
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(sb(&name, 15.5).color(TEXT_STRONG));
                            if fav {
                                pill(ui, "Auto-connect", PRIMARY_LIGHT);
                            }
                        });
                    }
                    let (col, text) = match &status {
                        Status::Idle => (MUTED, "Paired · ready to connect".to_string()),
                        Status::Connecting => (PRIMARY_LIGHT, "Connecting…".to_string()),
                        Status::Streaming(s) => (GREEN, format!("Streaming · {}", fmt_dur(s.elapsed()))),
                        Status::Retrying(at) => {
                            let secs = at.saturating_duration_since(Instant::now()).as_secs() + 1;
                            (AMBER, format!("Out of reach · retrying in {secs}s"))
                        }
                        Status::Failed(r) => (RED, format!("Couldn't connect: {r}")),
                    };
                    ui.horizontal(|ui| {
                        dot(ui, col);
                        ui.label(RichText::new(text).size(12.5).color(col));
                    });
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match status {
                        Status::Streaming(_) => {
                            if ghost_button(ui, "Disconnect").clicked() {
                                self.disconnect(&id);
                            }
                        }
                        Status::Connecting | Status::Retrying(_) => {
                            if ghost_button(ui, "Cancel").clicked() {
                                self.disconnect(&id);
                            }
                            ui.add(egui::Spinner::new().size(16.0));
                        }
                        _ => {
                            let enabled = self.radio != Some(Some(false)) && self.unsupported.is_none();
                            if ui.add_enabled_ui(enabled, |ui| primary_button(ui, "Connect")).inner.clicked() {
                                self.connect(&id);
                            }
                        }
                    }
                    let star = if fav { icon::STAR_FILL } else { icon::STAR };
                    let tip = if fav { "Stop auto-connecting" } else { "Auto-connect whenever in range" };
                    let r = ui.add(
                        egui::Button::new(RichText::new(star).size(15.0).color(if fav { AMBER } else { MUTED }))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .min_size(vec2(32.0, 30.0)),
                    );
                    if r.on_hover_text(tip).clicked() {
                        if fav {
                            self.settings.favorites.remove(&id);
                        } else {
                            self.settings.favorites.insert(id.clone());
                        }
                        cx.save = true;
                    }
                    if !renaming_this && small_icon_button(ui, icon::EDIT, "Rename").clicked() {
                        self.renaming = Some((id.clone(), name.clone()));
                    }
                });
            });
        });
    }

    fn empty_state(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new(icon::BLUETOOTH).size(34.0).color(PRIMARY_LIGHT));
                ui.label(sb("No audio devices paired yet", 18.0).color(TEXT_STRONG));
                ui.label(RichText::new("Pair your phone with this PC once, and it'll show up here.").color(MUTED));
                ui.add_space(8.0);
            });
            for (n, step) in [
                "Click “Pair new device” — Windows' Bluetooth settings open and this PC becomes discoverable.",
                "On your phone, open Bluetooth and tap this PC's name. Confirm the code on both screens.",
                "Come back here and press Connect. Play anything on your phone — it comes out of your PC.",
            ]
            .iter()
            .enumerate()
            {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 12.0, DEEP);
                    ui.painter().text(
                        r.center(),
                        egui::Align2::CENTER_CENTER,
                        (n + 1).to_string(),
                        egui::FontId::new(12.5, semibold()),
                        TEXT_STRONG,
                    );
                    ui.label(RichText::new(*step).color(TEXT));
                });
            }
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                if primary_button(ui, &format!("{}   Open Bluetooth settings", icon::BLUETOOTH)).clicked() {
                    open_uri("ms-settings:bluetooth");
                }
            });
        });
    }

    fn radio_pill(&mut self, ui: &mut Ui) {
        Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(255))
            .inner_margin(Margin { left: 14, right: 10, top: 5, bottom: 5 })
            .show(ui, |ui| {
                ui.horizontal(|ui| match self.radio {
                    Some(Some(on)) => {
                        ui.label(RichText::new(icon::BLUETOOTH).color(if on { PRIMARY_LIGHT } else { MUTED }).size(15.0));
                        ui.label(RichText::new(if on { "Bluetooth on" } else { "Bluetooth off" }).color(TEXT));
                        let mut v = on;
                        if toggle(ui, &mut v).changed() {
                            self.send(bt::Cmd::SetRadio(v));
                        }
                    }
                    Some(None) => {
                        ui.label(RichText::new(icon::WARNING).color(AMBER));
                        ui.label("No Bluetooth adapter");
                    }
                    None => {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label(RichText::new("Checking Bluetooth…").color(MUTED));
                    }
                });
            });
    }
}

impl Module for Audio {
    fn id(&self) -> &'static str {
        "audio"
    }
    fn title(&self) -> &'static str {
        "Audio"
    }
    fn subtitle(&self) -> &'static str {
        "Play your phone's audio through this PC over Bluetooth."
    }
    fn icon(&self) -> &'static str {
        icon::MUSIC
    }

    fn load(&mut self, saved: serde_json::Value) {
        self.settings = serde_json::from_value(saved).unwrap_or_default();
    }
    fn save(&self) -> serde_json::Value {
        serde_json::to_value(&self.settings).unwrap_or_default()
    }

    fn start(&mut self, cx: &mut Cx) {
        let ctx = cx.ctx.clone();
        self.backend = Some(bt::Backend::start(move || ctx.request_repaint()));
        self.output = output::Output::open_default();
        if let Some(o) = &self.output {
            self.volume = o.volume();
            self.muted = o.muted();
        }
    }

    fn tick(&mut self, cx: &mut Cx) -> Option<Duration> {
        let events: Vec<bt::Event> = match &self.backend {
            Some((_, rx)) => rx.try_iter().collect(),
            None => Vec::new(),
        };
        for ev in events {
            self.handle(ev, cx);
        }
        self.tick_retries();
        self.tick_audio(cx.ctx);

        let streaming = self.devices.iter().any(|d| matches!(d.status, Status::Streaming(_)));
        let animating = self.bars.iter().any(|b| *b > 0.002);
        let busy = self.devices.iter().any(|d| matches!(d.status, Status::Connecting | Status::Retrying(_)));
        if streaming || animating {
            Some(Duration::from_millis(16))
        } else if busy {
            Some(Duration::from_millis(250))
        } else {
            None
        }
    }

    fn status(&self) -> Option<(String, Color32)> {
        let live = self.devices.iter().filter(|d| matches!(d.status, Status::Streaming(_))).count();
        if live > 0 {
            Some(("Live".into(), GREEN))
        } else if self.devices.iter().any(|d| matches!(d.status, Status::Connecting)) {
            Some(("…".into(), PRIMARY_LIGHT))
        } else {
            None
        }
    }

    fn page(&mut self, ui: &mut Ui, cx: &mut Cx) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| page_header(ui, self.title(), self.subtitle()));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if primary_button(ui, &format!("{}   Pair new device", icon::ADD)).clicked() {
                    open_uri("ms-settings:bluetooth");
                }
                self.radio_pill(ui);
            });
        });

        if let Some(msg) = self.unsupported.clone() {
            banner(ui, RED, icon::WARNING, "This PC can't receive Bluetooth audio", &msg, None);
            ui.add_space(10.0);
        }
        if self.radio == Some(Some(false)) {
            if banner(ui, AMBER, icon::BLUETOOTH, "Bluetooth is turned off", "Turn it on to connect your devices.", Some("Turn on")) {
                self.send(bt::Cmd::SetRadio(true));
            }
            ui.add_space(10.0);
        }

        self.hero(ui);
        ui.add_space(18.0);

        ui.horizontal(|ui| {
            ui.label(sb("Your devices", 17.0).color(TEXT_STRONG));
            if !self.enumerated {
                ui.add(egui::Spinner::new().size(14.0));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                Frame::new()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin { left: 10, right: 6, top: 2, bottom: 2 })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon::SEARCH).color(MUTED).size(13.0));
                            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search devices").frame(Frame::NONE).desired_width(170.0));
                        });
                    });
            });
        });
        ui.add_space(6.0);

        if self.devices.is_empty() {
            if self.enumerated && self.unsupported.is_none() {
                self.empty_state(ui);
            } else if !self.enumerated {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(18.0));
                        ui.label(RichText::new("Looking for paired audio devices…").color(MUTED));
                    });
                });
            }
        } else {
            let q = self.search.trim().to_lowercase();
            let mut order: Vec<usize> = (0..self.devices.len())
                .filter(|&i| q.is_empty() || self.display_name(&self.devices[i]).to_lowercase().contains(&q))
                .collect();
            order.sort_by_key(|&i| {
                let d = &self.devices[i];
                let rank = match d.status {
                    Status::Streaming(_) => 0,
                    Status::Connecting | Status::Retrying(_) => 1,
                    _ if self.settings.favorites.contains(&d.id) => 2,
                    _ => 3,
                };
                (rank, self.display_name(d).to_lowercase())
            });
            if order.is_empty() {
                ui.label(RichText::new(format!("No devices match “{}”.", self.search)).color(MUTED));
            }
            for i in order {
                self.device_row(ui, i, cx);
                ui.add_space(2.0);
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!("{}  Tip: star a device to have it connect automatically whenever it's in range.", icon::INFO))
                    .color(MUTED)
                    .size(12.5),
            );
        }

        ui.add_space(18.0);
        section(ui, "Audio settings");
        card(ui, |ui| {
            if setting_row(
                ui,
                "Auto-reconnect",
                "If a stream drops unexpectedly, try to reconnect a few times.",
                &mut self.settings.auto_reconnect,
            ) {
                cx.save = true;
            }
        });
    }

    fn home_card(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let live = self.streaming();
        if let Some((_, name, since)) = live.first() {
            ui.horizontal(|ui| {
                pulse_dot(ui, GREEN);
                ui.label(sb(format!("Receiving from {name}"), 15.0).color(TEXT_STRONG));
            });
            ui.label(RichText::new(format!("Streaming for {}", fmt_dur(since.elapsed()))).color(MUTED));
            ui.add_space(6.0);
            self.equalizer(ui, 34.0);
        } else {
            let n = self.devices.len();
            ui.label(sb("Not receiving", 15.0).color(TEXT_STRONG));
            ui.label(
                RichText::new(match self.radio {
                    Some(Some(false)) => "Bluetooth is off".to_string(),
                    Some(None) => "No Bluetooth adapter".to_string(),
                    _ => format!("{n} paired device{} ready", if n == 1 { "" } else { "s" }),
                })
                .color(MUTED),
            );
            ui.add_space(6.0);
            let quick: Vec<(String, String)> = self
                .devices
                .iter()
                .filter(|d| matches!(d.status, Status::Idle | Status::Failed(_)))
                .take(3)
                .map(|d| (d.id.clone(), self.display_name(d).to_string()))
                .collect();
            ui.horizontal_wrapped(|ui| {
                for (id, name) in quick {
                    if ghost_button(ui, &format!("{}  {name}", icon::PHONE)).on_hover_text("Connect").clicked() {
                        self.connect(&id);
                        cx.notes.log(SRC, Kind::Info, format!("Connecting to {name}…"));
                    }
                }
            });
        }
    }
}
