#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod bt;
mod logo;
mod settings;
mod theme;

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Layout, Margin, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, TextureHandle, Ui, pos2, vec2,
};
use theme::{icon, sb, *};

const APP_TITLE: &str = "Harmony Audio";

fn main() -> eframe::Result {
    let autostart = std::env::args().any(|a| a == "--autostart");
    let icon = egui::IconData { rgba: logo::render_rgba(64), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_TITLE)
            .with_inner_size([980.0, 720.0])
            .with_min_inner_size([720.0, 540.0])
            .with_icon(icon),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native(APP_TITLE, options, Box::new(move |cc| Ok(Box::new(App::new(cc, autostart)))))
}

// ------------------------------------------------------------------------------------------------
// state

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
    /// The user asked for this device to be connected (drives auto-reconnect).
    wanted: bool,
    attempts: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Devices,
    Activity,
    Settings,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Info,
    Success,
    Warn,
    Error,
}

impl Kind {
    fn color(self) -> Color32 {
        match self {
            Kind::Info => PRIMARY_LIGHT,
            Kind::Success => GREEN,
            Kind::Warn => AMBER,
            Kind::Error => RED,
        }
    }
}

struct LogEntry {
    time: String,
    kind: Kind,
    text: String,
}

struct Toast {
    text: String,
    kind: Kind,
    born: Instant,
}

struct App {
    backend: bt::Backend,
    events: Receiver<bt::Event>,
    devices: Vec<Device>,
    enumerated: bool,
    /// None = not known yet, Some(None) = no radio, Some(Some(on)).
    radio: Option<Option<bool>>,
    unsupported: Option<String>,
    settings: settings::Settings,
    start_with_windows: bool,

    output: Option<audio::Output>,
    output_checked: Instant,
    volume: f32,
    muted: bool,
    bars: [f32; 32],

    tab: Tab,
    search: String,
    renaming: Option<(String, String)>,
    log: Vec<LogEntry>,
    toasts: Vec<Toast>,
    logo: TextureHandle,

    autostart: bool,
    frames: u32,
    titlebar_styled: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, autostart: bool) -> Self {
        theme::install(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let (backend, events) = bt::Backend::start(move || ctx.request_repaint());

        let px = logo::render_rgba(128);
        let logo = cc.egui_ctx.load_texture(
            "harmony-logo",
            egui::ColorImage::from_rgba_unmultiplied([128, 128], &px),
            egui::TextureOptions::LINEAR,
        );
        let output = audio::Output::open_default();
        let (volume, muted) = output.as_ref().map(|o| (o.volume(), o.muted())).unwrap_or((0.5, false));

        let mut app = Self {
            backend,
            events,
            devices: Vec::new(),
            enumerated: false,
            radio: None,
            unsupported: None,
            settings: settings::Settings::load(),
            start_with_windows: settings::start_with_windows(),
            output,
            output_checked: Instant::now(),
            volume,
            muted,
            bars: [0.0; 32],
            tab: Tab::Devices,
            search: String::new(),
            renaming: None,
            log: Vec::new(),
            toasts: Vec::new(),
            logo,
            autostart,
            frames: 0,
            titlebar_styled: false,
        };
        app.push_log(Kind::Info, "Harmony Audio started. Looking for paired audio devices…");
        app
    }

    // ---------------------------------------------------------------- helpers

    fn display_name<'a>(&'a self, d: &'a Device) -> &'a str {
        self.settings.nicknames.get(&d.id).map(String::as_str).unwrap_or(&d.name)
    }

    fn name_of(&self, id: &str) -> String {
        self.devices
            .iter()
            .find(|d| d.id == id)
            .map(|d| self.display_name(d).to_string())
            .unwrap_or_else(|| "Device".into())
    }

    fn push_log(&mut self, kind: Kind, text: impl Into<String>) {
        self.log.push(LogEntry { time: now_hms(), kind, text: text.into() });
        if self.log.len() > 500 {
            self.log.remove(0);
        }
    }

    fn notify(&mut self, kind: Kind, text: impl Into<String>) {
        let text = text.into();
        self.push_log(kind, text.clone());
        if self.settings.notify_in_app || kind == Kind::Error {
            self.toasts.push(Toast { text, kind, born: Instant::now() });
            if self.toasts.len() > 4 {
                self.toasts.remove(0);
            }
        }
    }

    fn device_mut(&mut self, id: &str) -> Option<&mut Device> {
        self.devices.iter_mut().find(|d| d.id == id)
    }

    fn connect(&mut self, id: &str) {
        if let Some(d) = self.device_mut(id) {
            d.wanted = true;
            d.attempts = 0;
            d.status = Status::Connecting;
        }
        self.backend.send(bt::Cmd::Connect(id.to_string()));
    }

    fn disconnect(&mut self, id: &str) {
        if let Some(d) = self.device_mut(id) {
            d.wanted = false;
            if matches!(d.status, Status::Retrying(_) | Status::Failed(_)) {
                d.status = Status::Idle;
            }
        }
        self.backend.send(bt::Cmd::Disconnect(id.to_string()));
    }

    /// Decide whether a failed/dropped device should be retried, and when.
    fn retry_at(&self, d: &Device) -> Option<Instant> {
        let fav = self.settings.favorites.contains(&d.id);
        if fav {
            let secs = (5u64 << d.attempts.min(4)).min(60);
            Some(Instant::now() + Duration::from_secs(secs))
        } else if self.settings.auto_reconnect && d.wanted && d.attempts < 5 {
            Some(Instant::now() + Duration::from_secs(3 + 3 * d.attempts as u64))
        } else {
            None
        }
    }

    fn handle(&mut self, ev: bt::Event) {
        use bt::Event as E;
        match ev {
            E::DeviceAdded { id, name } => {
                if self.devices.iter().any(|d| d.id == id) {
                    return;
                }
                self.push_log(Kind::Info, format!("Found paired device “{name}”"));
                self.devices.push(Device { id: id.clone(), name, status: Status::Idle, wanted: false, attempts: 0 });
                if self.settings.favorites.contains(&id) && self.radio != Some(Some(false)) {
                    self.connect(&id);
                }
            }
            E::DeviceUpdated { .. } => {}
            E::DeviceRemoved { id } => {
                let name = self.name_of(&id);
                self.devices.retain(|d| d.id != id);
                self.push_log(Kind::Info, format!("“{name}” was unpaired"));
            }
            E::EnumerationCompleted => {
                self.enumerated = true;
                let n = self.devices.len();
                self.push_log(Kind::Info, format!("{n} paired audio source{} found", if n == 1 { "" } else { "s" }));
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
                self.notify(Kind::Success, format!("Connected to {name} — play something on it!"));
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
                    self.push_log(Kind::Warn, format!("Couldn't reach {name}: {reason}"));
                } else {
                    self.notify(Kind::Warn, format!("Couldn't connect to {name}: {reason}"));
                }
            }
            E::Disconnected { id, by_user } => {
                let name = self.name_of(&id);
                if by_user {
                    if let Some(d) = self.device_mut(&id) {
                        d.status = Status::Idle;
                        d.wanted = false;
                    }
                    self.notify(Kind::Info, format!("Disconnected from {name}"));
                } else {
                    let retry = self.devices.iter().find(|d| d.id == id).and_then(|d| self.retry_at(d));
                    if let Some(d) = self.device_mut(&id) {
                        d.status = match retry {
                            Some(at) => Status::Retrying(at),
                            None => Status::Idle,
                        };
                    }
                    let tail = if retry.is_some() { " — reconnecting…" } else { "" };
                    self.notify(Kind::Warn, format!("Lost connection to {name}{tail}"));
                }
            }
            E::Radio(state) => {
                let was = self.radio;
                self.radio = Some(state);
                if let (Some(Some(prev)), Some(now)) = (was, state) {
                    if prev != now {
                        self.notify(Kind::Info, format!("Bluetooth turned {}", if now { "on" } else { "off" }));
                    }
                }
                if state == Some(true) && was == Some(Some(false)) {
                    // Radio came back: kick favourites immediately.
                    let favs: Vec<String> = self
                        .devices
                        .iter()
                        .filter(|d| self.settings.favorites.contains(&d.id) && !matches!(d.status, Status::Streaming(_) | Status::Connecting))
                        .map(|d| d.id.clone())
                        .collect();
                    for id in favs {
                        self.connect(&id);
                    }
                }
            }
            E::Error(e) => self.notify(Kind::Error, e),
            E::Unsupported(e) => {
                self.push_log(Kind::Error, e.clone());
                self.unsupported = Some(e);
                self.enumerated = true;
            }
        }
    }

    fn tick_audio(&mut self, ctx: &egui::Context) {
        // Re-open the default endpoint every few seconds so output switches are picked up.
        if self.output.is_none() || self.output_checked.elapsed() > Duration::from_secs(3) {
            self.output_checked = Instant::now();
            if let Some(o) = audio::Output::open_default() {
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
            self.backend.send(bt::Cmd::Connect(id));
        }
    }

    fn style_titlebar(&mut self) {
        use windows::Win32::Foundation::COLORREF;
        use windows::core::BOOL;
        use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
        use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
        use windows::core::HSTRING;
        unsafe {
            let Ok(hwnd) = FindWindowW(None, &HSTRING::from(APP_TITLE)) else { return };
            if hwnd.is_invalid() {
                return;
            }
            let dark = BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), &dark as *const _ as _, 4);
            let caption = COLORREF(0x001C0D08); // #080D1C as 0x00BBGGRR
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(35), &caption as *const _ as _, 4);
            let border = COLORREF(0x004B2E23); // #232E4B
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(34), &border as *const _ as _, 4);
            self.titlebar_styled = true;
        }
    }
}

// ------------------------------------------------------------------------------------------------
// eframe

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frames += 1;
        if self.frames == 1 && self.autostart && self.settings.start_minimized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if !self.titlebar_styled && self.frames < 120 {
            self.style_titlebar();
        }
        while let Ok(ev) = self.events.try_recv() {
            self.handle(ev);
        }
        self.tick_retries();
        self.tick_audio(ctx);
        self.toasts.retain(|t| t.born.elapsed() < Duration::from_millis(4200));

        let streaming = self.devices.iter().any(|d| matches!(d.status, Status::Streaming(_)));
        let animating = self.bars.iter().any(|b| *b > 0.002);
        let busy = self.devices.iter().any(|d| matches!(d.status, Status::Connecting | Status::Retrying(_)));
        if streaming || animating || !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if busy {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else {
            ctx.request_repaint_after(Duration::from_millis(1000));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("header")
            .frame(Frame::new().fill(BG).inner_margin(Margin { left: 24, right: 24, top: 16, bottom: 10 }))
            .show_separator_line(false)
            .show(ui, |ui| self.header(ui));

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin { left: 24, right: 24, top: 6, bottom: 0 }))
            .show(ui, |ui| {
                self.tabs(ui);
                ui.add_space(10.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    // Leave room for the scrollbar and keep card borders off the clip edge.
                    Frame::new().inner_margin(Margin { left: 1, right: 14, top: 2, bottom: 0 }).show(ui, |ui| {
                        match self.tab {
                            Tab::Devices => self.devices_tab(ui),
                            Tab::Activity => self.activity_tab(ui),
                            Tab::Settings => self.settings_tab(ui),
                        }
                        ui.add_space(24.0);
                    });
                });
            });

        self.toasts_overlay(ui.ctx());
    }
}

// ------------------------------------------------------------------------------------------------
// views

impl App {
    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            paint_logo(ui, &self.logo, rect, 1.0);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(sb("Harmony", 20.0).color(TEXT_STRONG));
                ui.label(sb("AUDIO  RECEIVER", 10.5).color(PRIMARY));
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, &format!("{}   Pair new device", icon::ADD)).clicked() {
                    open_uri("ms-settings:bluetooth");
                }
                ui.add_space(6.0);
                // Bluetooth radio pill
                Frame::new()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(255))
                    .inner_margin(Margin { left: 14, right: 10, top: 5, bottom: 5 })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| match self.radio {
                            Some(Some(on)) => {
                                let col = if on { PRIMARY_LIGHT } else { MUTED };
                                ui.label(RichText::new(icon::BLUETOOTH).color(col).size(15.0));
                                ui.label(RichText::new(if on { "Bluetooth on" } else { "Bluetooth off" }).color(TEXT));
                                let mut v = on;
                                if toggle(ui, &mut v).changed() {
                                    self.backend.send(bt::Cmd::SetRadio(v));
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
            });
        });
    }

    fn tabs(&mut self, ui: &mut Ui) {
        Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let n = self.devices.len();
                    for (tab, ic, label) in [
                        (Tab::Devices, icon::DEVICES, format!("Devices  {n}")),
                        (Tab::Activity, icon::HISTORY, "Activity".to_string()),
                        (Tab::Settings, icon::SETTINGS, "Settings".to_string()),
                    ] {
                        let selected = self.tab == tab;
                        let text = RichText::new(format!("{ic}   {label}"))
                            .color(if selected { TEXT_STRONG } else { MUTED });
                        let btn = egui::Button::new(text)
                            .fill(if selected { PRIMARY } else { Color32::TRANSPARENT })
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(9))
                            .min_size(vec2(118.0, 32.0));
                        if ui.add(btn).clicked() {
                            self.tab = tab;
                        }
                    }
                });
            });
    }

    // ---------------------------------------------------------------- devices tab

    fn devices_tab(&mut self, ui: &mut Ui) {
        if let Some(msg) = self.unsupported.clone() {
            banner(ui, RED, icon::WARNING, "This PC can't receive Bluetooth audio", &msg);
            ui.add_space(10.0);
        }
        if self.radio == Some(Some(false)) {
            let clicked = banner_with_button(
                ui,
                AMBER,
                icon::BLUETOOTH,
                "Bluetooth is turned off",
                "Turn it on to connect your devices.",
                "Turn on",
            );
            if clicked {
                self.backend.send(bt::Cmd::SetRadio(true));
            }
            ui.add_space(10.0);
        }

        self.hero(ui);
        ui.add_space(18.0);

        // ---- list header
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
                            ui.add(
                                egui::TextEdit::singleline(&mut self.search)
                                    .hint_text("Search devices")
                                    .frame(Frame::NONE)
                                    .desired_width(170.0),
                            );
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
            return;
        }

        // order: streaming, connecting, favourites, then name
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
            self.device_row(ui, i);
            ui.add_space(2.0);
        }

        ui.add_space(8.0);
        ui.label(
            RichText::new(format!(
                "{}  Tip: star a device to have it connect automatically whenever it's in range.",
                icon::INFO
            ))
            .color(MUTED)
            .size(12.5),
        );
    }

    fn hero(&mut self, ui: &mut Ui) {
        let live = self
            .devices
            .iter()
            .filter_map(|d| match d.status {
                Status::Streaming(since) => Some((d.id.clone(), self.display_name(d).to_string(), since)),
                _ => None,
            })
            .collect::<Vec<_>>();

        let frame = Frame::new()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0, if live.is_empty() { BORDER } else { PRIMARY.gamma_multiply(0.55) }))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(Margin::same(22));
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            // soft brand glow in the corner
            let r = ui.max_rect();
            // keep the glow inside the card (inner rect + most of the 22px margin)
            let p = ui.painter().with_clip_rect(r.expand2(vec2(20.0, 20.0)).shrink2(vec2(0.0, 0.0)));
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
                        ui.label(
                            RichText::new(format!("Streaming for {}{extra}", fmt_dur(since.elapsed()))).color(MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ghost_button(ui, &format!("{}   Disconnect", icon::CLOSE)).clicked() {
                            self.disconnect(&id);
                        }
                    });
                });
                ui.add_space(14.0);
                self.equalizer(ui);
            } else {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(58.0, 58.0), Sense::hover());
                    paint_logo(ui, &self.logo, rect, 0.9);
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(sb("READY", 11.5).color(PRIMARY_LIGHT));
                        ui.label(sb("Ready to receive audio", 22.0).color(TEXT_STRONG));
                        ui.label(
                            RichText::new(
                                "Connect a paired phone or tablet below, then press play on it — the sound comes out of this PC.",
                            )
                            .color(MUTED),
                        );
                    });
                });
                ui.add_space(14.0);
                self.equalizer(ui);
            }

            ui.add_space(12.0);
            self.volume_row(ui);
        });
    }

    fn equalizer(&self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
        let p = ui.painter_at(rect);
        let n = self.bars.len();
        let gap = 5.0;
        let w = ((rect.width() - gap * (n as f32 - 1.0)) / n as f32).max(2.0);
        for (i, &b) in self.bars.iter().enumerate() {
            let h = 5.0 + b * (rect.height() - 5.0);
            let x = rect.left() + i as f32 * (w + gap);
            let bar = Rect::from_min_size(pos2(x, rect.bottom() - h), vec2(w, h));
            let col = lerp_color(SURFACE_3, PRIMARY_LIGHT, (b * 1.6).min(1.0));
            p.rect_filled(bar, CornerRadius::same((w / 2.0).min(6.0) as u8), col);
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
                        let resp = ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false));
                        if resp.changed() {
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

    fn device_row(&mut self, ui: &mut Ui, i: usize) {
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
                        let mut commit = false;
                        let mut cancel = false;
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
                            if small_icon_button(ui, icon::CHECK, "Save").clicked() {
                                commit = true;
                            }
                            if small_icon_button(ui, icon::CLOSE, "Cancel").clicked() {
                                cancel = true;
                            }
                        });
                        if commit {
                            if let Some((rid, buf)) = self.renaming.take() {
                                let t = buf.trim().to_string();
                                if t.is_empty() || t == real_name {
                                    self.settings.nicknames.remove(&rid);
                                } else {
                                    self.settings.nicknames.insert(rid, t);
                                }
                                self.settings.save();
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
                        self.settings.save();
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
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, (n + 1).to_string(), FontId::new(12.5, theme::semibold()), TEXT_STRONG);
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

    // ---------------------------------------------------------------- activity tab

    fn activity_tab(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(sb("Activity", 17.0).color(TEXT_STRONG));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ghost_button(ui, &format!("{}   Clear", icon::DELETE)).clicked() {
                    self.log.clear();
                }
            });
        });
        ui.add_space(6.0);
        card(ui, |ui| {
            if self.log.is_empty() {
                ui.label(RichText::new("Nothing here yet.").color(MUTED));
            }
            for e in self.log.iter().rev() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&e.time).monospace().size(12.0).color(MUTED));
                    dot(ui, e.kind.color());
                    ui.add(egui::Label::new(RichText::new(&e.text).color(TEXT)).wrap());
                });
            }
        });
    }

    // ---------------------------------------------------------------- settings tab

    fn settings_tab(&mut self, ui: &mut Ui) {
        let mut changed = false;

        section(ui, "Connection");
        card(ui, |ui| {
            changed |= setting_row(
                ui,
                "Auto-reconnect",
                "If a stream drops unexpectedly, try to reconnect a few times.",
                &mut self.settings.auto_reconnect,
            );
            ui.separator();
            changed |= setting_row(
                ui,
                "In-app notifications",
                "Show a small pop-up when devices connect or disconnect.",
                &mut self.settings.notify_in_app,
            );
            ui.separator();
            let favs = self.settings.favorites.len();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(sb("Auto-connect devices", 15.0).color(TEXT_STRONG));
                    ui.label(
                        RichText::new(format!(
                            "{favs} starred device{} connect automatically when in range.",
                            if favs == 1 { "" } else { "s" }
                        ))
                        .color(MUTED)
                        .size(12.5),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled_ui(favs > 0, |ui| ghost_button(ui, "Clear all")).inner.clicked() {
                        self.settings.favorites.clear();
                        changed = true;
                    }
                });
            });
        });

        ui.add_space(12.0);
        section(ui, "Startup");
        card(ui, |ui| {
            let mut sww = self.start_with_windows;
            if setting_row(ui, "Start with Windows", "Launch Harmony Audio when you sign in, so favourites connect on their own.", &mut sww) {
                match settings::set_start_with_windows(sww) {
                    Ok(()) => self.start_with_windows = sww,
                    Err(e) => self.notify(Kind::Error, format!("Couldn't change startup setting: {e}")),
                }
            }
            ui.separator();
            changed |= setting_row(
                ui,
                "Start minimized",
                "When launched at sign-in, start minimized to the taskbar.",
                &mut self.settings.start_minimized,
            );
        });

        ui.add_space(12.0);
        section(ui, "Windows shortcuts");
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ghost_button(ui, &format!("{}   Bluetooth & devices", icon::BLUETOOTH)).clicked() {
                    open_uri("ms-settings:bluetooth");
                }
                if ghost_button(ui, &format!("{}   Sound settings", icon::SPEAKER)).clicked() {
                    open_uri("ms-settings:sound");
                }
                if ghost_button(ui, &format!("{}   Volume mixer", icon::VOLUME)).clicked() {
                    open_uri("ms-settings:apps-volume");
                }
            });
            ui.label(
                RichText::new("Your PC is only discoverable to new phones while Bluetooth settings is open.")
                    .color(MUTED)
                    .size(12.5),
            );
        });

        ui.add_space(12.0);
        section(ui, "About");
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
                paint_logo(ui, &self.logo, rect, 1.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(sb(format!("Harmony Audio  {}", env!("CARGO_PKG_VERSION")), 16.0).color(TEXT_STRONG));
                    ui.label(RichText::new("Bluetooth A2DP receiver for Windows · built in Rust").color(MUTED));
                    ui.hyperlink_to("harmony.aseel.page", "https://harmony.aseel.page");
                });
            });
        });

        if changed {
            self.settings.save();
        }
    }

    // ---------------------------------------------------------------- toasts

    fn toasts_overlay(&self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        egui::Area::new(Id::unique("harmony-toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
                    for t in self.toasts.iter().rev() {
                        let age = t.born.elapsed().as_secs_f32();
                        let alpha = ((4.2 - age) / 0.4).clamp(0.0, 1.0) * (age / 0.15).clamp(0.0, 1.0);
                        Frame::new()
                            .fill(SURFACE_2.gamma_multiply(alpha))
                            .stroke(Stroke::new(1.0, t.kind.color().gamma_multiply(0.6 * alpha)))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin { left: 14, right: 16, top: 10, bottom: 10 })
                            .shadow(egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha((90.0 * alpha) as u8) })
                            .show(ui, |ui| {
                                ui.set_max_width(360.0);
                                ui.horizontal(|ui| {
                                    let ic = match t.kind {
                                        Kind::Success => icon::CHECK,
                                        Kind::Warn | Kind::Error => icon::WARNING,
                                        Kind::Info => icon::INFO,
                                    };
                                    ui.label(RichText::new(ic).color(t.kind.color().gamma_multiply(alpha)));
                                    ui.add(egui::Label::new(RichText::new(&t.text).color(TEXT.gamma_multiply(alpha))).wrap());
                                });
                            });
                        ui.add_space(8.0);
                    }
                });
            });
    }
}

// ------------------------------------------------------------------------------------------------
// widgets

fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn section(ui: &mut Ui, title: &str) {
    ui.label(sb(title.to_uppercase(), 11.5).color(PRIMARY_LIGHT));
    ui.add_space(2.0);
}

fn primary_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(sb(text, 14.0).color(Color32::WHITE))
            .fill(PRIMARY)
            .stroke(Stroke::new(1.0, PRIMARY_LIGHT.gamma_multiply(0.5)))
            .corner_radius(CornerRadius::same(10))
            .min_size(vec2(96.0, 34.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn ghost_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(TEXT_STRONG))
            .fill(SURFACE_2)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(10))
            .min_size(vec2(0.0, 34.0)),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn small_icon_button(ui: &mut Ui, ic: &str, tip: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(ic).size(14.0).color(MUTED))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .min_size(vec2(30.0, 30.0)),
    )
    .on_hover_text(tip)
}

fn pill(ui: &mut Ui, text: &str, color: Color32) {
    Frame::new()
        .fill(color.gamma_multiply(0.14))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin { left: 8, right: 8, top: 1, bottom: 1 })
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).color(color));
        });
}

fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 3.5, color);
}

fn pulse_dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(12.0, 14.0), Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    let k = (t * 2.0).fract();
    ui.painter().circle_filled(r.center(), 3.5 + k * 4.0, color.gamma_multiply(0.35 * (1.0 - k)));
    ui.painter().circle_filled(r.center(), 3.5, color);
}

fn avatar(ui: &mut Ui, size: f32, ic: &str, bg: Color32, fg: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same((size * 0.32) as u8), bg);
    p.rect_stroke(r, CornerRadius::same((size * 0.32) as u8), Stroke::new(1.0, Color32::from_white_alpha(14)), StrokeKind::Inside);
    p.text(r.center(), Align2::CENTER_CENTER, ic, FontId::proportional(size * 0.42), fg);
}

fn paint_logo(ui: &Ui, tex: &TextureHandle, rect: Rect, alpha: f32) {
    let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    ui.painter().image(tex.id(), rect, uv, Color32::WHITE.gamma_multiply(alpha));
}

fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let size = vec2(40.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let bg = lerp_color(SURFACE_3, PRIMARY, t);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), bg);
    p.rect_stroke(rect, CornerRadius::same(11), Stroke::new(1.0, if *on { PRIMARY_LIGHT.gamma_multiply(0.6) } else { BORDER }), StrokeKind::Inside);
    let x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    p.circle_filled(pos2(x, rect.center().y), 8.0, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn setting_row(ui: &mut Ui, title: &str, sub: &str, value: &mut bool) -> bool {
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

fn banner(ui: &mut Ui, color: Color32, ic: &str, title: &str, body: &str) {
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
            });
        });
}

fn banner_with_button(ui: &mut Ui, color: Color32, ic: &str, title: &str, body: &str, button: &str) -> bool {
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
                    ui.label(RichText::new(body).color(TEXT));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    clicked = primary_button(ui, button).clicked();
                });
            });
        });
    clicked
}

// ------------------------------------------------------------------------------------------------
// misc

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn fmt_dur(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn now_hms() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

fn open_uri(uri: &str) {
    let _ = std::process::Command::new("explorer.exe").arg(uri).spawn();
}

