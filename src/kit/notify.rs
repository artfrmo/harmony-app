//! Activity log + toast notifications shared by every module.

use super::theme::*;
use eframe::egui::Color32;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Info,
    Success,
    Warn,
    Error,
}

impl Kind {
    pub fn color(self) -> Color32 {
        match self {
            Kind::Info => PRIMARY_LIGHT,
            Kind::Success => GREEN,
            Kind::Warn => AMBER,
            Kind::Error => RED,
        }
    }
}

pub struct LogEntry {
    pub time: String,
    pub kind: Kind,
    pub source: &'static str,
    pub text: String,
}

pub struct Toast {
    pub text: String,
    pub kind: Kind,
    pub born: Instant,
}

pub const TOAST_SECS: f32 = 4.2;

#[derive(Default)]
pub struct Notifier {
    pub log: Vec<LogEntry>,
    pub toasts: Vec<Toast>,
    pub in_app: bool,
}

impl Notifier {
    /// Activity log only.
    pub fn log(&mut self, source: &'static str, kind: Kind, text: impl Into<String>) {
        self.log.push(LogEntry { time: super::widgets::now_hms(), kind, source, text: text.into() });
        if self.log.len() > 1000 {
            self.log.remove(0);
        }
    }

    /// Activity log + pop-up.
    pub fn notify(&mut self, source: &'static str, kind: Kind, text: impl Into<String>) {
        let text = text.into();
        self.log(source, kind, text.clone());
        if self.in_app || kind == Kind::Error {
            self.toasts.push(Toast { text, kind, born: Instant::now() });
            if self.toasts.len() > 4 {
                self.toasts.remove(0);
            }
        }
    }

    pub fn expire(&mut self) {
        self.toasts.retain(|t| t.born.elapsed().as_secs_f32() < TOAST_SECS);
    }
}
