//! Harmony is a shell plus a list of modules. Each module owns its page, its dashboard card,
//! its saved settings and any background work. To add an integration, implement [`Module`]
//! in a new folder here and add it to [`all`].

pub mod audio;
pub mod display;
pub mod storage;

use crate::kit::hotkeys::HotkeyService;
use crate::kit::notify::Notifier;
use eframe::egui::{self, Color32, Ui};
use std::time::Duration;

/// Shared services handed to modules on every call.
pub struct Cx<'a> {
    pub ctx: &'a egui::Context,
    pub notes: &'a mut Notifier,
    pub hotkeys: &'a HotkeyService,
    /// Set to true when the module's settings changed and should be written to disk.
    pub save: bool,
    /// Set to true to bring the Harmony window to the front.
    pub show_window: bool,
    /// Set to navigate to another page (module id).
    pub goto: Option<&'static str>,
}

pub struct TrayAction {
    pub key: String,
    pub label: String,
}

pub trait Module {
    fn id(&self) -> &'static str;
    fn title(&self) -> &'static str;
    fn subtitle(&self) -> &'static str;
    fn icon(&self) -> &'static str;

    /// Restore saved settings (called once, before `start`).
    fn load(&mut self, _saved: serde_json::Value) {}
    fn save(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
    /// Start background work. Called once after `load`.
    fn start(&mut self, _cx: &mut Cx) {}

    /// Called every frame (also while the window is hidden). Return how soon the module
    /// needs another tick, if it is animating or waiting on a timer.
    fn tick(&mut self, _cx: &mut Cx) -> Option<Duration> {
        None
    }

    /// A short live status for the sidebar (e.g. "Streaming").
    fn status(&self) -> Option<(String, Color32)> {
        None
    }

    fn page(&mut self, ui: &mut Ui, cx: &mut Cx);
    /// Whether the shell should wrap `page` in a vertical scroll area.
    fn scrolls(&self) -> bool {
        true
    }
    fn home_card(&mut self, ui: &mut Ui, cx: &mut Cx);
    /// Drawn on top of every page (modals, confirmations).
    fn overlay(&mut self, _ctx: &egui::Context, _cx: &mut Cx) {}

    fn on_hotkey(&mut self, _key: &str, _cx: &mut Cx) {}
    fn tray_actions(&self) -> Vec<TrayAction> {
        Vec::new()
    }
    fn on_tray(&mut self, _key: &str, _cx: &mut Cx) {}
    fn on_exit(&mut self) {}
    /// Handle a command-line option meant for this module (e.g. `--analyze <folder>`).
    fn handle_arg(&mut self, _flag: &str, _value: &str, _cx: &mut Cx) -> bool {
        false
    }
}

pub fn all() -> Vec<Box<dyn Module>> {
    vec![
        Box::new(audio::Audio::new()),
        Box::new(display::Display::new()),
        Box::new(storage::Storage::new()),
    ]
}
