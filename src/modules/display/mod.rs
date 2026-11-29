//! Display module: resolution / refresh-rate profiles with global hotkeys, a safe
//! "keep these settings?" revert timer, and automatic per-game switching.

mod procwatch;
mod win;

use super::{Cx, Module, TrayAction};
use crate::kit::hotkeys::Hotkey;
use crate::kit::notify::Kind;
use crate::kit::theme::{icon, sb, *};
use crate::kit::widgets::*;
use eframe::egui::{self, Align, Color32, ComboBox, CornerRadius, Frame, Layout, Margin, RichText, Stroke, Ui, vec2};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use win::{Mode, Monitor};

const SRC: &str = "Display";
const REVERT_SECS: u64 = 15;

#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    key: String,
    name: String,
    mode: Mode,
}

#[derive(Serialize, Deserialize, Clone)]
struct Profile {
    id: u64,
    name: String,
    entries: Vec<Entry>,
    hotkey: Option<Hotkey>,
    /// Confirmed working at least once; tested profiles switch without the revert timer.
    verified: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct GameRule {
    exe: String,
    profile: u64,
    enabled: bool,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct Settings {
    profiles: Vec<Profile>,
    rules: Vec<GameRule>,
    next_id: u64,
}

struct Pending {
    previous: Vec<(String, Mode)>,
    deadline: Instant,
    profile: Option<u64>,
    label: String,
}

struct ActiveGame {
    exe: String,
    restore: Vec<(String, Mode)>,
}

pub struct Display {
    s: Settings,
    monitors: Vec<Monitor>,
    refreshed: Instant,
    pending: Option<Pending>,
    procs: Option<Receiver<BTreeSet<String>>>,
    running: BTreeSet<String>,
    game: Option<ActiveGame>,
    recording: Option<u64>,
    renaming: Option<(u64, String)>,
    editing: Option<u64>,
    sel: HashMap<String, Mode>,
    new_exe: String,
    new_rule_profile: Option<u64>,
}

impl Display {
    pub fn new() -> Self {
        Self {
            s: Settings::default(),
            monitors: Vec::new(),
            refreshed: Instant::now(),
            pending: None,
            procs: None,
            running: BTreeSet::new(),
            game: None,
            recording: None,
            renaming: None,
            editing: None,
            sel: HashMap::new(),
            new_exe: String::new(),
            new_rule_profile: None,
        }
    }

    fn refresh(&mut self) {
        self.monitors = win::monitors();
        self.refreshed = Instant::now();
        for m in &self.monitors {
            self.sel.entry(m.gdi.clone()).or_insert(m.current);
        }
    }

    fn snapshot(&self) -> Vec<(String, Mode)> {
        self.monitors.iter().map(|m| (m.gdi.clone(), m.current)).collect()
    }

    /// Resolve a profile's entries to connected monitors.
    fn targets(&self, p: &Profile) -> Vec<(String, Mode)> {
        p.entries
            .iter()
            .filter_map(|e| {
                self.monitors
                    .iter()
                    .find(|m| m.key == e.key)
                    .or_else(|| self.monitors.iter().find(|m| m.name == e.name))
                    .map(|m| (m.gdi.clone(), e.mode))
            })
            .collect()
    }

    /// Apply modes. With `confirm`, a revert timer starts and the window comes forward.
    fn apply_modes(&mut self, targets: Vec<(String, Mode)>, persist: bool, confirm: Option<(Option<u64>, String)>, cx: &mut Cx) -> bool {
        self.refresh();
        let previous: Vec<(String, Mode)> = targets
            .iter()
            .filter_map(|(g, _)| self.monitors.iter().find(|m| &m.gdi == g).map(|m| (g.clone(), m.current)))
            .collect();
        let mut done: Vec<(String, Mode)> = Vec::new();
        for (gdi, mode) in &targets {
            let cur = self.monitors.iter().find(|m| &m.gdi == gdi).map(|m| m.current);
            if cur == Some(*mode) {
                continue;
            }
            if let Err(e) = win::apply(gdi, *mode, persist) {
                cx.notes.notify(SRC, Kind::Error, format!("Display change failed: {e}"));
                for (g, m) in previous.iter().filter(|(g, _)| done.iter().any(|(d, _)| d == g)) {
                    let _ = win::apply(g, *m, persist);
                }
                self.refresh();
                return false;
            }
            done.push((gdi.clone(), *mode));
        }
        self.refresh();
        if done.is_empty() {
            return true;
        }
        if let Some((profile, label)) = confirm {
            self.pending = Some(Pending { previous, deadline: Instant::now() + Duration::from_secs(REVERT_SECS), profile, label });
            cx.show_window = true;
        }
        true
    }

    fn apply_profile(&mut self, id: u64, cx: &mut Cx) {
        let Some(p) = self.s.profiles.iter().find(|p| p.id == id).cloned() else { return };
        self.refresh();
        let targets = self.targets(&p);
        if targets.is_empty() {
            cx.notes.notify(SRC, Kind::Warn, format!("None of the monitors in “{}” are connected", p.name));
            return;
        }
        let confirm = if p.verified { None } else { Some((Some(p.id), p.name.clone())) };
        if self.apply_modes(targets, true, confirm, cx) && p.verified {
            cx.notes.notify(SRC, Kind::Success, format!("Switched to “{}”", p.name));
        }
    }

    fn revert(&mut self, cx: &mut Cx, why: &str) {
        if let Some(p) = self.pending.take() {
            for (g, m) in &p.previous {
                let _ = win::apply(g, *m, true);
            }
            self.refresh();
            cx.notes.notify(SRC, Kind::Warn, format!("Display settings reverted {why}"));
        }
    }

    fn register_hotkey(&self, p: &Profile, cx: &mut Cx) {
        if let Err(e) = cx.hotkeys.set("display", &p.id.to_string(), p.hotkey) {
            cx.notes.notify(SRC, Kind::Warn, format!("Hotkey for “{}”: {e}", p.name));
        }
    }

    fn save_current_as_profile(&mut self, cx: &mut Cx) {
        self.refresh();
        self.s.next_id += 1;
        let id = self.s.next_id;
        let n = self.s.profiles.len() + 1;
        let main = self.monitors.first().map(|m| m.current.label()).unwrap_or_default();
        self.s.profiles.push(Profile {
            id,
            name: format!("Profile {n} · {main}"),
            entries: self.monitors.iter().map(|m| Entry { key: m.key.clone(), name: m.name.clone(), mode: m.current }).collect(),
            hotkey: None,
            verified: true, // it's the setup you're looking at right now
        });
        cx.save = true;
        cx.notes.notify(SRC, Kind::Success, "Saved your current display setup as a profile");
    }

    fn tick_games(&mut self, cx: &mut Cx) {
        if let Some(rx) = &self.procs {
            if let Some(latest) = rx.try_iter().last() {
                self.running = latest;
            }
        }
        // game closed → restore
        if let Some(g) = &self.game {
            if !self.running.contains(&g.exe) {
                let g = self.game.take().unwrap();
                for (gdi, m) in &g.restore {
                    let _ = win::apply(gdi, *m, false);
                }
                self.refresh();
                cx.notes.notify(SRC, Kind::Info, format!("{} closed — display restored", g.exe));
            }
            return;
        }
        // game started → apply its profile (temporarily; not saved as the Windows default)
        let hit = self.s.rules.iter().find(|r| r.enabled && self.running.contains(&r.exe.to_lowercase())).cloned();
        if let Some(rule) = hit {
            let Some(p) = self.s.profiles.iter().find(|p| p.id == rule.profile).cloned() else { return };
            self.refresh();
            let restore = self.snapshot();
            let targets = self.targets(&p);
            if self.apply_modes(targets, false, None, cx) {
                cx.notes.notify(SRC, Kind::Success, format!("{} started — switched to “{}”", rule.exe, p.name));
            }
            self.game = Some(ActiveGame { exe: rule.exe.to_lowercase(), restore });
        }
    }

    // ------------------------------------------------------------------ views

    fn monitor_card(&mut self, ui: &mut Ui, i: usize, cx: &mut Cx) {
        let m = self.monitors[i].clone();
        card(ui, |ui| {
            ui.horizontal(|ui| {
                avatar(ui, 42.0, icon::DISPLAY, if m.primary { PRIMARY } else { SURFACE_2 }, if m.primary { TEXT_STRONG } else { PRIMARY_LIGHT });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        ui.label(sb(&m.name, 15.5).color(TEXT_STRONG));
                        if m.primary {
                            pill(ui, "Primary", PRIMARY_LIGHT);
                        }
                    });
                    ui.label(RichText::new(format!("Now: {}", m.current.label())).size(12.5).color(MUTED));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let sel = *self.sel.get(&m.gdi).unwrap_or(&m.current);
                    let changed = sel != m.current;
                    if ui.add_enabled_ui(changed, |ui| primary_button(ui, "Apply")).inner.clicked() {
                        let label = format!("{} on {}", sel.label(), m.name);
                        self.apply_modes(vec![(m.gdi.clone(), sel)], true, Some((None, label)), cx);
                    }
                    let mut new_sel = sel;
                    ComboBox::from_id_salt(("hz", &m.gdi))
                        .selected_text(format!("{} Hz", sel.hz))
                        .width(84.0)
                        .show_ui(ui, |ui| {
                            for hz in m.rates(sel.w, sel.h) {
                                ui.selectable_value(&mut new_sel.hz, hz, format!("{hz} Hz"));
                            }
                        });
                    ComboBox::from_id_salt(("res", &m.gdi))
                        .selected_text(sel.res_label())
                        .width(132.0)
                        .show_ui(ui, |ui| {
                            for (w, h) in m.resolutions() {
                                if ui.selectable_label(sel.w == w && sel.h == h, format!("{w} × {h}")).clicked() {
                                    let rates = m.rates(w, h);
                                    let hz = if rates.contains(&sel.hz) { sel.hz } else { rates.first().copied().unwrap_or(60) };
                                    new_sel = Mode { w, h, hz };
                                }
                            }
                        });
                    self.sel.insert(m.gdi.clone(), new_sel);
                });
            });
        });
    }

    fn profile_card(&mut self, ui: &mut Ui, idx: usize, cx: &mut Cx) {
        let p = self.s.profiles[idx].clone();
        let mut delete = false;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                avatar(ui, 42.0, icon::DISPLAY, DEEP, TEXT_STRONG);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let renaming = self.renaming.as_ref().is_some_and(|(id, _)| *id == p.id);
                    if renaming {
                        let (mut commit, mut cancel) = (false, false);
                        ui.horizontal(|ui| {
                            if let Some((_, buf)) = &mut self.renaming {
                                let r = ui.add(egui::TextEdit::singleline(buf).desired_width(220.0));
                                r.request_focus();
                                commit = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            }
                            commit |= small_icon_button(ui, icon::CHECK, "Save").clicked();
                            cancel |= small_icon_button(ui, icon::CLOSE, "Cancel").clicked();
                        });
                        if commit {
                            if let Some((id, name)) = self.renaming.take() {
                                if let Some(pp) = self.s.profiles.iter_mut().find(|x| x.id == id) {
                                    if !name.trim().is_empty() {
                                        pp.name = name.trim().to_string();
                                        cx.save = true;
                                    }
                                }
                            }
                        } else if cancel {
                            self.renaming = None;
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(sb(&p.name, 15.5).color(TEXT_STRONG));
                            if !p.verified {
                                pill(ui, "Not tested yet", AMBER);
                            }
                        });
                    }
                    let connected = self.targets(&p).len();
                    for e in &p.entries {
                        let online = self.monitors.iter().any(|m| m.key == e.key || m.name == e.name);
                        ui.label(
                            RichText::new(format!("{}  {} — {}", if online { "●" } else { "○" }, e.name, e.mode.label()))
                                .size(12.5)
                                .color(if online { TEXT } else { MUTED }),
                        );
                    }
                    if connected == 0 {
                        ui.label(RichText::new("None of these monitors are connected right now").size(12.0).color(AMBER));
                    }
                });

                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    if primary_button(ui, "Apply").clicked() {
                        self.apply_profile(p.id, cx);
                    }
                    // hotkey chip
                    let recording = self.recording == Some(p.id);
                    let chip = if recording {
                        "Press a key combo…".to_string()
                    } else {
                        p.hotkey.map(|h| format!("{}  {}", icon::KEYBOARD, h.label())).unwrap_or_else(|| format!("{}  Set hotkey", icon::KEYBOARD))
                    };
                    let chip_btn = egui::Button::new(RichText::new(chip).color(if recording { AMBER } else if p.hotkey.is_some() { PRIMARY_LIGHT } else { MUTED }))
                        .fill(if recording { AMBER.gamma_multiply(0.12) } else { SURFACE_2 })
                        .stroke(Stroke::new(1.0, if recording { AMBER.gamma_multiply(0.6) } else { BORDER }))
                        .corner_radius(CornerRadius::same(10))
                        .min_size(vec2(0.0, 34.0));
                    if ui.add(chip_btn).on_hover_text("Click, then press e.g. Ctrl + Alt + 1. Esc cancels.").clicked() {
                        if recording {
                            self.recording = None;
                            self.register_hotkey(&p, cx);
                        } else {
                            let _ = cx.hotkeys.set("display", &p.id.to_string(), None);
                            self.recording = Some(p.id);
                        }
                    }
                    if p.hotkey.is_some() && !recording && small_icon_button(ui, icon::CLOSE, "Remove hotkey").clicked() {
                        if let Some(pp) = self.s.profiles.iter_mut().find(|x| x.id == p.id) {
                            pp.hotkey = None;
                        }
                        let _ = cx.hotkeys.set("display", &p.id.to_string(), None);
                        cx.save = true;
                    }
                    if small_icon_button(ui, icon::DELETE, "Delete profile").clicked() {
                        delete = true;
                    }
                    let editing = self.editing == Some(p.id);
                    if small_icon_button(ui, if editing { icon::CHECK } else { icon::SETTINGS }, if editing { "Done editing" } else { "Edit modes" }).clicked() {
                        self.editing = if editing { None } else { Some(p.id) };
                    }
                    if small_icon_button(ui, icon::EDIT, "Rename").clicked() {
                        self.renaming = Some((p.id, p.name.clone()));
                    }
                });
            });

            // inline mode editor
            if self.editing == Some(p.id) {
                ui.add_space(6.0);
                ui.separator();
                for (ei, e) in p.entries.iter().enumerate() {
                    let Some(m) = self.monitors.iter().find(|m| m.key == e.key || m.name == e.name).cloned() else {
                        ui.label(RichText::new(format!("{} isn't connected — can't edit it right now", e.name)).color(MUTED));
                        continue;
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&e.name).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let mut mode = e.mode;
                            ComboBox::from_id_salt(("phz", p.id, ei)).selected_text(format!("{} Hz", mode.hz)).width(84.0).show_ui(ui, |ui| {
                                for hz in m.rates(mode.w, mode.h) {
                                    ui.selectable_value(&mut mode.hz, hz, format!("{hz} Hz"));
                                }
                            });
                            ComboBox::from_id_salt(("pres", p.id, ei)).selected_text(mode.res_label()).width(132.0).show_ui(ui, |ui| {
                                for (w, h) in m.resolutions() {
                                    if ui.selectable_label(mode.w == w && mode.h == h, format!("{w} × {h}")).clicked() {
                                        let rates = m.rates(w, h);
                                        let hz = if rates.contains(&mode.hz) { mode.hz } else { rates.first().copied().unwrap_or(60) };
                                        mode = Mode { w, h, hz };
                                    }
                                }
                            });
                            if mode != e.mode {
                                if let Some(pp) = self.s.profiles.iter_mut().find(|x| x.id == p.id) {
                                    pp.entries[ei].mode = mode;
                                    pp.verified = false;
                                }
                                cx.save = true;
                            }
                        });
                    });
                }
            }
        });

        if delete {
            let _ = cx.hotkeys.set("display", &p.id.to_string(), None);
            self.s.profiles.retain(|x| x.id != p.id);
            self.s.rules.retain(|r| r.profile != p.id);
            cx.save = true;
            cx.notes.log(SRC, Kind::Info, format!("Deleted profile “{}”", p.name));
        }
    }

    fn capture_hotkey(&mut self, ui: &mut Ui, cx: &mut Cx) {
        let Some(id) = self.recording else { return };
        let mut got: Option<Option<Hotkey>> = None;
        ui.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = ev {
                    if *key == egui::Key::Escape {
                        got = Some(None);
                    } else if let Some(hk) = Hotkey::from_egui(*modifiers, *key) {
                        got = Some(Some(hk));
                    }
                }
            }
        });
        let Some(result) = got else { return };
        self.recording = None;
        let Some(p) = self.s.profiles.iter().find(|p| p.id == id).cloned() else { return };
        match result {
            None => self.register_hotkey(&p, cx), // cancelled: restore the old one
            Some(hk) => match cx.hotkeys.set("display", &id.to_string(), Some(hk)) {
                Ok(()) => {
                    if let Some(pp) = self.s.profiles.iter_mut().find(|p| p.id == id) {
                        pp.hotkey = Some(hk);
                    }
                    cx.save = true;
                    cx.notes.notify(SRC, Kind::Success, format!("{} now switches to “{}”", hk.label(), p.name));
                }
                Err(e) => {
                    cx.notes.notify(SRC, Kind::Warn, e);
                    self.register_hotkey(&p, cx);
                }
            },
        }
    }

    fn games_section(&mut self, ui: &mut Ui, cx: &mut Cx) {
        section(ui, "Game profiles");
        card(ui, |ui| {
            ui.label(RichText::new("Switch automatically while a program is running, and switch back when it closes. These changes are temporary and never become your Windows default.").color(MUTED).size(12.5));
            if let Some(g) = &self.game {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    pulse_dot(ui, GREEN);
                    ui.label(RichText::new(format!("{} is running — game profile active", g.exe)).color(GREEN));
                });
            }
            ui.add_space(6.0);

            let mut remove = None;
            let names: Vec<(u64, String)> = self.s.profiles.iter().map(|p| (p.id, p.name.clone())).collect();
            for (ri, rule) in self.s.rules.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::GAME).color(PRIMARY_LIGHT));
                    ui.label(sb(&rule.exe, 14.0).color(TEXT_STRONG));
                    let running = self.running.contains(&rule.exe.to_lowercase());
                    if running {
                        pill(ui, "Running", GREEN);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_icon_button(ui, icon::DELETE, "Remove").clicked() {
                            remove = Some(ri);
                        }
                        if toggle(ui, &mut rule.enabled).changed() {
                            cx.save = true;
                        }
                        let current = names.iter().find(|(id, _)| *id == rule.profile).map(|(_, n)| n.clone()).unwrap_or_else(|| "Choose profile".into());
                        ComboBox::from_id_salt(("rule", ri)).selected_text(current).width(200.0).show_ui(ui, |ui| {
                            for (id, n) in &names {
                                if ui.selectable_value(&mut rule.profile, *id, n).changed() {
                                    cx.save = true;
                                }
                            }
                        });
                        ui.label(RichText::new("→").color(MUTED));
                    });
                });
            }
            if let Some(ri) = remove {
                self.s.rules.remove(ri);
                cx.save = true;
            }

            ui.separator();
            if names.is_empty() {
                ui.label(RichText::new("Save a display profile first, then link it to a game here.").color(MUTED));
                return;
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_exe).hint_text("game.exe").desired_width(170.0));
                ComboBox::from_id_salt("pick-exe").selected_text("Running apps").width(130.0).show_ui(ui, |ui| {
                    ui.set_min_width(240.0);
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for exe in self.running.iter().filter(|e| e.ends_with(".exe")) {
                            if ui.selectable_label(false, exe).clicked() {
                                self.new_exe = exe.clone();
                            }
                        }
                    });
                });
                let pid = self.new_rule_profile.filter(|id| names.iter().any(|(i, _)| i == id)).unwrap_or(names[0].0);
                let mut chosen = pid;
                let pname = names.iter().find(|(i, _)| *i == pid).map(|(_, n)| n.clone()).unwrap_or_default();
                ComboBox::from_id_salt("new-rule-profile").selected_text(pname).width(180.0).show_ui(ui, |ui| {
                    for (id, n) in &names {
                        ui.selectable_value(&mut chosen, *id, n);
                    }
                });
                self.new_rule_profile = Some(chosen);
                let exe = self.new_exe.trim().to_lowercase();
                if ui.add_enabled_ui(!exe.is_empty(), |ui| primary_button(ui, &format!("{}  Add", icon::ADD))).inner.clicked() {
                    let exe = if exe.ends_with(".exe") { exe } else { format!("{exe}.exe") };
                    self.s.rules.push(GameRule { exe, profile: chosen, enabled: true });
                    self.new_exe.clear();
                    cx.save = true;
                }
            });
        });
    }
}

impl Module for Display {
    fn id(&self) -> &'static str {
        "display"
    }
    fn title(&self) -> &'static str {
        "Display"
    }
    fn subtitle(&self) -> &'static str {
        "Resolution and refresh-rate profiles, hotkeys and per-game switching."
    }
    fn icon(&self) -> &'static str {
        icon::DISPLAY
    }

    fn load(&mut self, saved: serde_json::Value) {
        self.s = serde_json::from_value(saved).unwrap_or_default();
    }
    fn save(&self) -> serde_json::Value {
        serde_json::to_value(&self.s).unwrap_or_default()
    }

    fn start(&mut self, cx: &mut Cx) {
        self.refresh();
        for p in self.s.profiles.clone() {
            if p.hotkey.is_some() {
                self.register_hotkey(&p, cx);
            }
        }
        let ctx = cx.ctx.clone();
        self.procs = Some(procwatch::start(move || ctx.request_repaint()));
    }

    fn tick(&mut self, cx: &mut Cx) -> Option<Duration> {
        if self.refreshed.elapsed() > Duration::from_secs(10) {
            self.refresh();
        }
        if self.pending.as_ref().is_some_and(|p| Instant::now() >= p.deadline) {
            self.revert(cx, "(no confirmation)");
        }
        self.tick_games(cx);
        self.pending.as_ref().map(|_| Duration::from_millis(200))
    }

    fn status(&self) -> Option<(String, Color32)> {
        if self.game.is_some() {
            Some(("Game".into(), GREEN))
        } else {
            None
        }
    }

    fn page(&mut self, ui: &mut Ui, cx: &mut Cx) {
        self.capture_hotkey(ui, cx);
        ui.horizontal(|ui| {
            ui.vertical(|ui| page_header(ui, self.title(), self.subtitle()));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if ghost_button(ui, &format!("{}   Refresh", icon::REFRESH)).clicked() {
                    self.refresh();
                }
            });
        });

        section(ui, "Monitors");
        for i in 0..self.monitors.len() {
            self.monitor_card(ui, i, cx);
            ui.add_space(2.0);
        }
        if self.monitors.is_empty() {
            card(ui, |ui| {
                ui.label(RichText::new("No monitors found.").color(MUTED));
            });
        }

        ui.add_space(14.0);
        ui.horizontal(|ui| {
            section(ui, "Profiles");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, &format!("{}   Save current setup", icon::SAVE)).clicked() {
                    self.save_current_as_profile(cx);
                }
            });
        });
        if self.s.profiles.is_empty() {
            card(ui, |ui| {
                ui.label(sb("No profiles yet", 15.0).color(TEXT_STRONG));
                ui.label(
                    RichText::new("Set your monitors the way you like (above), then “Save current setup”. Give it a hotkey and switch with one keypress — even from inside a game.")
                        .color(MUTED),
                );
            });
        }
        for i in 0..self.s.profiles.len() {
            if i < self.s.profiles.len() {
                self.profile_card(ui, i, cx);
                ui.add_space(2.0);
            }
        }

        ui.add_space(14.0);
        self.games_section(ui, cx);
    }

    fn home_card(&mut self, ui: &mut Ui, cx: &mut Cx) {
        for m in &self.monitors {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::DISPLAY).color(if m.primary { PRIMARY_LIGHT } else { MUTED }));
                ui.label(RichText::new(&m.name).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(sb(m.current.label(), 13.5).color(TEXT_STRONG));
                });
            });
        }
        if let Some(g) = &self.game {
            ui.horizontal(|ui| {
                pulse_dot(ui, GREEN);
                ui.label(RichText::new(format!("Game profile active for {}", g.exe)).color(GREEN));
            });
        }
        ui.add_space(4.0);
        let quick: Vec<(u64, String, Option<Hotkey>)> = self.s.profiles.iter().take(4).map(|p| (p.id, p.name.clone(), p.hotkey)).collect();
        if quick.is_empty() {
            ui.label(RichText::new("No profiles yet — save one on the Display page.").color(MUTED));
        }
        ui.horizontal_wrapped(|ui| {
            for (id, name, hk) in quick {
                let r = ghost_button(ui, &name);
                let r = match hk {
                    Some(h) => r.on_hover_text(format!("Hotkey: {}", h.label())),
                    None => r,
                };
                if r.clicked() {
                    self.apply_profile(id, cx);
                }
            }
        });
    }

    fn overlay(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        let Some(p) = &self.pending else { return };
        let left = p.deadline.saturating_duration_since(Instant::now()).as_secs() + 1;
        let label = p.label.clone();
        let (mut keep, mut revert) = (false, false);
        egui::Modal::new(egui::Id::unique("display-revert"))
            .frame(
                Frame::new()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, PRIMARY.gamma_multiply(0.6)))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(24)),
            )
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new(icon::DISPLAY).size(28.0).color(PRIMARY_LIGHT));
                ui.label(sb("Keep these display settings?", 19.0).color(TEXT_STRONG));
                ui.label(RichText::new(&label).color(TEXT));
                ui.add_space(4.0);
                ui.label(RichText::new(format!("Reverting in {left} seconds…")).color(AMBER));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    keep = primary_button(ui, "Keep changes").clicked();
                    revert = ghost_button(ui, "Revert").clicked();
                });
            });
        if keep {
            let p = self.pending.take().unwrap();
            if let Some(id) = p.profile {
                if let Some(pp) = self.s.profiles.iter_mut().find(|x| x.id == id) {
                    pp.verified = true;
                    cx.save = true;
                }
            }
            cx.notes.notify(SRC, Kind::Success, format!("Kept {}", p.label));
        } else if revert {
            self.revert(cx, "");
        }
    }

    fn on_hotkey(&mut self, key: &str, cx: &mut Cx) {
        if let Ok(id) = key.parse::<u64>() {
            self.apply_profile(id, cx);
        }
    }

    fn tray_actions(&self) -> Vec<TrayAction> {
        self.s
            .profiles
            .iter()
            .map(|p| TrayAction { key: p.id.to_string(), label: format!("Display: {}", p.name) })
            .collect()
    }

    fn on_tray(&mut self, key: &str, cx: &mut Cx) {
        self.on_hotkey(key, cx);
    }

    fn on_exit(&mut self) {
        // Leave the desktop as the user expects: undo a temporary game profile.
        if let Some(g) = self.game.take() {
            for (gdi, m) in &g.restore {
                let _ = win::apply(gdi, *m, false);
            }
        }
        if let Some(p) = self.pending.take() {
            for (g, m) in &p.previous {
                let _ = win::apply(g, *m, true);
            }
        }
    }
}
