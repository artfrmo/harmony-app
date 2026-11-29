//! The Harmony shell: sidebar navigation, home dashboard, global settings, activity log,
//! toasts, system tray, global hotkey routing and persistence. Feature work lives in modules.

use crate::kit::hotkeys::HotkeyService;
use crate::kit::notify::{Kind, Notifier, TOAST_SECS};
use crate::kit::store::{self, Store};
use crate::kit::theme::{icon, sb, *};
use crate::kit::widgets::*;
use crate::kit::{logo, theme, win};
use crate::modules::{self, Cx, Module};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Layout, Margin, RichText, Sense, Stroke, TextureHandle,
    Ui, pos2, vec2,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const HOME: &str = "home";
const ACTIVITY: &str = "activity";
const SETTINGS: &str = "settings";

/// Command-line options: `--autostart`, `--page <home|audio|display|storage|settings|activity>`,
/// and module options such as `--analyze <folder>`.
pub struct LaunchArgs {
    pub autostart: bool,
    pub page: Option<String>,
    pub module_args: Vec<(String, String)>,
}

impl LaunchArgs {
    pub fn parse() -> Self {
        let mut a = Self { autostart: false, page: None, module_args: Vec::new() };
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--autostart" => a.autostart = true,
                "--page" => a.page = it.next(),
                f if f.starts_with("--") => {
                    if let Some(v) = it.next() {
                        a.module_args.push((f.to_string(), v));
                    }
                }
                _ => {}
            }
        }
        a
    }
}

enum TrayTarget {
    Show,
    Quit,
    Module(usize, String),
}

enum TrayMsg {
    Icon(TrayIconEvent),
    Menu(MenuEvent),
}

struct Tray {
    icon: TrayIcon,
    items: Vec<(MenuId, TrayTarget)>,
    signature: Vec<String>,
    rx: Receiver<TrayMsg>,
}

pub struct App {
    modules: Vec<Box<dyn Module>>,
    store: Store,
    notes: Notifier,
    hotkeys: HotkeyService,
    page: String,
    logo: TextureHandle,
    start_with_windows: bool,
    tray: Option<Tray>,
    show_requested: Arc<AtomicBool>,
    hidden: bool,
    quitting: bool,
    autostart: bool,
    frames: u64,
}

/// Run `f` for module `i` with a fresh [`Cx`], then apply what the module asked for.
macro_rules! with_cx {
    ($self:ident, $ctx:expr, $i:expr, |$m:ident, $cx:ident| $body:expr) => {{
        let mut $cx = Cx { ctx: $ctx, notes: &mut $self.notes, hotkeys: &$self.hotkeys, save: false, show_window: false, goto: None };
        let $m = &mut $self.modules[$i];
        let r = $body;
        let (save, show, goto) = ($cx.save, $cx.show_window, $cx.goto);
        $self.after_cx($ctx, save, show, goto);
        r
    }};
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, args: LaunchArgs) -> Self {
        let autostart = args.autostart;
        theme::install(&cc.egui_ctx);
        if let Some(h) = win::hwnd_of(cc) {
            win::style_titlebar(h);
        }
        store::migrate_legacy_autostart();

        let ctx = cc.egui_ctx.clone();
        let mut store = Store::load();
        let mut notes = Notifier { in_app: store.app.notify_in_app, ..Default::default() };
        let hotkeys = HotkeyService::start(ctx.clone());

        let mut modules = modules::all();
        for m in modules.iter_mut() {
            if let Some(v) = store.modules.get(m.id()) {
                m.load(v.clone());
            }
        }
        for m in modules.iter_mut() {
            let mut cx = Cx { ctx: &ctx, notes: &mut notes, hotkeys: &hotkeys, save: false, show_window: false, goto: None };
            m.start(&mut cx);
        }
        notes.log("Harmony", Kind::Info, format!("Harmony started with {} modules", modules.len()));

        let px = logo::render_rgba(128);
        let logo = ctx.load_texture("harmony-logo", egui::ColorImage::from_rgba_unmultiplied([128, 128], &px), egui::TextureOptions::LINEAR);

        let show_requested = Arc::new(AtomicBool::new(false));
        {
            let flag = show_requested.clone();
            let ctx = ctx.clone();
            win::listen_for_show(move || {
                flag.store(true, Ordering::SeqCst);
                ctx.request_repaint();
            });
        }

        let valid = |p: &str| [HOME, ACTIVITY, SETTINGS].contains(&p) || modules.iter().any(|m| m.id() == p);
        let wanted = args.page.clone().unwrap_or_else(|| store.app.last_page.clone());
        let page = if valid(&wanted) { wanted } else { HOME.to_string() };
        store.app.last_page = page.clone();

        let mut app = Self {
            modules,
            store,
            notes,
            hotkeys,
            page,
            logo,
            start_with_windows: store::start_with_windows(),
            tray: None,
            show_requested,
            hidden: false,
            quitting: false,
            autostart,
            frames: 0,
        };
        app.tray = app.build_tray(&ctx);
        for (flag, value) in &args.module_args {
            for i in 0..app.modules.len() {
                let handled = with_cx!(app, &ctx, i, |m, cx| m.handle_arg(flag, value, &mut cx));
                if handled {
                    app.navigate(app.modules[i].id());
                    break;
                }
            }
        }
        app
    }

    // ---------------------------------------------------------------- plumbing

    fn after_cx(&mut self, ctx: &egui::Context, save: bool, show: bool, goto: Option<&'static str>) {
        if save {
            self.persist();
        }
        if show {
            self.show_window(ctx);
        }
        if let Some(p) = goto {
            self.navigate(p);
        }
    }

    fn persist(&mut self) {
        for m in &self.modules {
            let v = m.save();
            if !v.is_null() {
                self.store.modules.insert(m.id().to_string(), v);
            }
        }
        self.store.app.notify_in_app = self.notes.in_app;
        self.store.save();
    }

    fn navigate(&mut self, page: &str) {
        if self.page != page {
            self.page = page.to_string();
            self.store.app.last_page = self.page.clone();
            self.store.save();
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.hidden = false;
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        if self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden = true;
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }

    fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn shutdown(&mut self) {
        for m in self.modules.iter_mut() {
            m.on_exit();
        }
        self.persist();
    }

    // ---------------------------------------------------------------- tray

    fn build_tray(&mut self, ctx: &egui::Context) -> Option<Tray> {
        let (tx, rx) = mpsc::channel();
        {
            let tx = tx.clone();
            let ctx = ctx.clone();
            TrayIconEvent::set_event_handler(Some(move |e| {
                let _ = tx.send(TrayMsg::Icon(e));
                ctx.request_repaint();
            }));
        }
        {
            let ctx = ctx.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
                let _ = tx.send(TrayMsg::Menu(e));
                ctx.request_repaint();
            })));
        }
        let img = tray_icon::Icon::from_rgba(logo::render_rgba(32), 32, 32).ok()?;
        let icon = TrayIconBuilder::new().with_tooltip("Harmony").with_icon(img).with_menu_on_left_click(false).build().ok()?;
        let mut tray = Tray { icon, items: Vec::new(), signature: vec!["<unset>".into()], rx };
        self.refresh_tray_menu(&mut tray);
        Some(tray)
    }

    fn tray_signature(&self) -> Vec<String> {
        self.modules.iter().flat_map(|m| m.tray_actions().into_iter().map(|a| format!("{}:{}:{}", m.id(), a.key, a.label))).collect()
    }

    fn refresh_tray_menu(&self, tray: &mut Tray) {
        let sig = self.tray_signature();
        if sig == tray.signature {
            return;
        }
        let menu = Menu::new();
        let mut items = Vec::new();
        let open = MenuItem::new("Open Harmony", true, None);
        items.push((open.id().clone(), TrayTarget::Show));
        let _ = menu.append(&open);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let mut any = false;
        for (mi, m) in self.modules.iter().enumerate() {
            for a in m.tray_actions() {
                let item = MenuItem::new(&a.label, true, None);
                items.push((item.id().clone(), TrayTarget::Module(mi, a.key)));
                let _ = menu.append(&item);
                any = true;
            }
        }
        if any {
            let _ = menu.append(&PredefinedMenuItem::separator());
        }
        let quit = MenuItem::new("Quit Harmony", true, None);
        items.push((quit.id().clone(), TrayTarget::Quit));
        let _ = menu.append(&quit);
        tray.icon.set_menu(Some(Box::new(menu)));
        tray.items = items;
        tray.signature = sig;
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        let Some(tray) = &self.tray else { return };
        let msgs: Vec<TrayMsg> = tray.rx.try_iter().collect();
        for msg in msgs {
            match msg {
                TrayMsg::Icon(TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. })
                | TrayMsg::Icon(TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }) => self.show_window(ctx),
                TrayMsg::Icon(_) => {}
                TrayMsg::Menu(e) => {
                    let target = self.tray.as_ref().and_then(|t| {
                        t.items.iter().find(|(id, _)| *id == e.id).map(|(_, t)| match t {
                            TrayTarget::Show => TrayTarget::Show,
                            TrayTarget::Quit => TrayTarget::Quit,
                            TrayTarget::Module(i, k) => TrayTarget::Module(*i, k.clone()),
                        })
                    });
                    match target {
                        Some(TrayTarget::Show) => self.show_window(ctx),
                        Some(TrayTarget::Quit) => self.quit(ctx),
                        Some(TrayTarget::Module(i, key)) => with_cx!(self, ctx, i, |m, cx| m.on_tray(&key, &mut cx)),
                        None => {}
                    }
                }
            }
        }
        if let Some(mut tray) = self.tray.take() {
            self.refresh_tray_menu(&mut tray);
            self.tray = Some(tray);
        }
    }

    // ---------------------------------------------------------------- views

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
            paint_logo(ui, &self.logo, r, 1.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(sb("Harmony", 19.0).color(TEXT_STRONG));
                ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).size(11.0).color(MUTED));
            });
        });
        ui.add_space(18.0);

        let mut goto: Option<String> = None;
        if nav_item(ui, icon::HOME, "Home", self.page == HOME, None) {
            goto = Some(HOME.into());
        }
        ui.add_space(8.0);
        ui.label(RichText::new("MODULES").size(10.5).color(MUTED));
        for m in &self.modules {
            if nav_item(ui, m.icon(), m.title(), self.page == m.id(), m.status()) {
                goto = Some(m.id().into());
            }
        }

        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(6.0);
            if nav_item(ui, icon::SETTINGS, "Settings", self.page == SETTINGS, None) {
                goto = Some(SETTINGS.into());
            }
            let errors = self.notes.log.iter().filter(|e| e.kind == Kind::Error).count();
            let badge = (errors > 0).then(|| (errors.to_string(), RED));
            if nav_item(ui, icon::HISTORY, "Activity", self.page == ACTIVITY, badge) {
                goto = Some(ACTIVITY.into());
            }
        });
        if let Some(p) = goto {
            self.navigate(&p);
        }
    }

    fn home(&mut self, ui: &mut Ui) {
        let hour = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }.wHour;
        let greeting = match hour {
            5..=11 => "Good morning",
            12..=17 => "Good afternoon",
            _ => "Good evening",
        };
        page_header(ui, greeting, "Here's everything Harmony is looking after.");

        let ctx = ui.ctx().clone();
        let cols = if ui.available_width() > 860.0 { 2 } else { 1 };
        let n = self.modules.len();
        let mut open: Option<&'static str> = None;
        ui.columns(cols, |columns| {
            for i in 0..n {
                let ui = &mut columns[i % cols];
                let (id, title, ic, status) = {
                    let m = &self.modules[i];
                    (m.id(), m.title(), m.icon(), m.status())
                };
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        avatar(ui, 34.0, ic, SURFACE_2, PRIMARY_LIGHT);
                        ui.label(sb(title, 16.0).color(TEXT_STRONG));
                        if let Some((s, c)) = status {
                            pill(ui, &s, c);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(egui::Button::new(RichText::new("Open  →").color(PRIMARY_LIGHT)).frame(false)).clicked() {
                                open = Some(id);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    with_cx!(self, &ctx, i, |m, cx| m.home_card(ui, &mut cx));
                });
                ui.add_space(8.0);
            }
        });
        if let Some(id) = open {
            self.navigate(id);
        }
    }

    fn activity(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| page_header(ui, "Activity", "Everything Harmony did recently."));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if ghost_button(ui, &format!("{}   Clear", icon::DELETE)).clicked() {
                    self.notes.log.clear();
                }
            });
        });
        card(ui, |ui| {
            if self.notes.log.is_empty() {
                ui.label(RichText::new("Nothing here yet.").color(MUTED));
            }
            for e in self.notes.log.iter().rev() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&e.time).monospace().size(12.0).color(MUTED));
                    dot(ui, e.kind.color());
                    pill(ui, e.source, PRIMARY_LIGHT);
                    ui.add(egui::Label::new(RichText::new(&e.text).color(TEXT)).wrap());
                });
            }
        });
    }

    fn settings(&mut self, ui: &mut Ui) {
        page_header(ui, "Settings", "How Harmony starts and behaves. Each module's own options are on its page.");
        let mut changed = false;
        section(ui, "General");
        card(ui, |ui| {
            let mut sww = self.start_with_windows;
            if setting_row(ui, "Start with Windows", "Launch Harmony when you sign in, so auto-connect, hotkeys and game profiles just work.", &mut sww) {
                match store::set_start_with_windows(sww) {
                    Ok(()) => self.start_with_windows = sww,
                    Err(e) => self.notes.notify("Harmony", Kind::Error, format!("Couldn't change startup setting: {e}")),
                }
            }
            ui.separator();
            changed |= setting_row(ui, "Start in the tray", "When launched at sign-in, start hidden in the system tray.", &mut self.store.app.start_minimized);
            ui.separator();
            changed |= setting_row(
                ui,
                "Close button keeps Harmony running",
                "Closing the window hides Harmony to the tray so hotkeys and auto-connect keep working. Quit from the tray menu.",
                &mut self.store.app.close_to_tray,
            );
            ui.separator();
            changed |= setting_row(ui, "Pop-up notifications", "Show a small pop-up when something happens (connections, profile switches, scans).", &mut self.notes.in_app);
        });

        ui.add_space(12.0);
        section(ui, "Windows shortcuts");
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (ic, label, uri) in [
                    (icon::BLUETOOTH, "Bluetooth & devices", "ms-settings:bluetooth"),
                    (icon::SPEAKER, "Sound", "ms-settings:sound"),
                    (icon::VOLUME, "Volume mixer", "ms-settings:apps-volume"),
                    (icon::DISPLAY, "Display", "ms-settings:display"),
                    (icon::DRIVE, "Storage", "ms-settings:storagesense"),
                ] {
                    if ghost_button(ui, &format!("{ic}   {label}")).clicked() {
                        win::open_uri(uri);
                    }
                }
            });
        });

        ui.add_space(12.0);
        section(ui, "About");
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
                paint_logo(ui, &self.logo, rect, 1.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(sb(format!("Harmony  {}", env!("CARGO_PKG_VERSION")), 16.0).color(TEXT_STRONG));
                    ui.label(RichText::new(format!("{} modules · built in Rust", self.modules.len())).color(MUTED));
                    ui.hyperlink_to("harmony.aseel.page", "https://harmony.aseel.page");
                });
            });
        });
        if changed {
            self.persist();
        }
    }

    fn toasts(&self, ctx: &egui::Context) {
        if self.notes.toasts.is_empty() {
            return;
        }
        egui::Area::new(Id::unique("harmony-toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
                    for t in self.notes.toasts.iter().rev() {
                        let age = t.born.elapsed().as_secs_f32();
                        let alpha = ((TOAST_SECS - age) / 0.4).clamp(0.0, 1.0) * (age / 0.15).clamp(0.0, 1.0);
                        Frame::new()
                            .fill(SURFACE_2.gamma_multiply(alpha))
                            .stroke(Stroke::new(1.0, t.kind.color().gamma_multiply(0.6 * alpha)))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin { left: 14, right: 16, top: 10, bottom: 10 })
                            .shadow(egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha((90.0 * alpha) as u8) })
                            .show(ui, |ui| {
                                ui.set_max_width(380.0);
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

fn nav_item(ui: &mut Ui, ic: &str, label: &str, selected: bool, status: Option<(String, Color32)>) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(r, CornerRadius::same(10), PRIMARY.gamma_multiply(0.20));
        p.rect_filled(egui::Rect::from_min_size(pos2(r.left(), r.top() + 10.0), vec2(3.0, 20.0)), CornerRadius::same(2), PRIMARY_LIGHT);
    } else if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(10), SURFACE_2);
    }
    let fg = if selected { TEXT_STRONG } else { TEXT };
    p.text(pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, ic, FontId::proportional(15.0), if selected { PRIMARY_LIGHT } else { MUTED });
    p.text(pos2(r.left() + 44.0, r.center().y), Align2::LEFT_CENTER, label, FontId::new(14.5, if selected { semibold() } else { egui::FontFamily::Proportional }), fg);
    if let Some((s, c)) = status {
        let font = FontId::proportional(11.0);
        let galley = p.layout_no_wrap(s, font, c);
        let w = galley.size().x + 14.0;
        let pill_r = egui::Rect::from_center_size(pos2(r.right() - 10.0 - w / 2.0, r.center().y), vec2(w, 18.0));
        p.rect_filled(pill_r, CornerRadius::same(9), c.gamma_multiply(0.16));
        p.galley(pill_r.center() - galley.size() / 2.0, galley, c);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frames += 1;
        if self.frames == 1 && self.autostart && self.store.app.start_minimized {
            self.hide_to_tray(ctx);
        }
        if self.show_requested.swap(false, Ordering::SeqCst) {
            self.show_window(ctx);
        }
        self.handle_tray(ctx);

        let presses: Vec<(String, String)> = self.hotkeys.events.try_iter().collect();
        for (owner, key) in presses {
            if let Some(i) = self.modules.iter().position(|m| m.id() == owner) {
                with_cx!(self, ctx, i, |m, cx| m.on_hotkey(&key, &mut cx));
            }
        }

        let mut next = Duration::from_millis(1000);
        for i in 0..self.modules.len() {
            if let Some(d) = with_cx!(self, ctx, i, |m, cx| m.tick(&mut cx)) {
                next = next.min(d);
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            if self.store.app.close_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_to_tray(ctx);
                if !self.store.modules.contains_key("_tray_hint") {
                    self.store.modules.insert("_tray_hint".into(), serde_json::Value::Bool(true));
                    self.store.save();
                    self.notes.log("Harmony", Kind::Info, "Harmony is still running in the tray. Right-click its icon to quit.");
                }
            }
        }

        self.notes.expire();
        if !self.notes.toasts.is_empty() {
            next = next.min(Duration::from_millis(16));
        }
        ctx.request_repaint_after(next);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::Panel::left("sidebar")
            .exact_size(236.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(SIDEBAR).inner_margin(Margin { left: 14, right: 14, top: 16, bottom: 14 }).stroke(Stroke::new(1.0, BORDER)))
            .show(ui, |ui| self.sidebar(ui));

        let module_idx = self.modules.iter().position(|m| m.id() == self.page);
        let scrolls = module_idx.map(|i| self.modules[i].scrolls()).unwrap_or(true);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin { left: 30, right: 16, top: 22, bottom: 16 }))
            .show(ui, |ui| {
                let body = |ui: &mut Ui, this: &mut App| match module_idx {
                    Some(i) => with_cx!(this, &ctx, i, |m, cx| m.page(ui, &mut cx)),
                    None if this.page == ACTIVITY => this.activity(ui),
                    None if this.page == SETTINGS => this.settings(ui),
                    None => this.home(ui),
                };
                if scrolls {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        Frame::new().inner_margin(Margin { left: 1, right: 14, top: 2, bottom: 24 }).show(ui, |ui| body(ui, self));
                    });
                } else {
                    Frame::new().inner_margin(Margin { left: 1, right: 14, top: 2, bottom: 0 }).show(ui, |ui| body(ui, self));
                }
            });

        for i in 0..self.modules.len() {
            with_cx!(self, &ctx, i, |m, cx| m.overlay(&ctx, &mut cx));
        }
        self.toasts(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }
}
