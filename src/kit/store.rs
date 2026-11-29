//! Persistent settings: %APPDATA%\Harmony\settings.json.
//!
//! Shell settings live under `app`; every module stores its own JSON blob under
//! `modules.<module id>`, so new modules never need changes here.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Harmony";
const LEGACY_RUN_VALUE: &str = "Harmony Audio";

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct AppSettings {
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub notify_in_app: bool,
    pub last_page: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self { start_minimized: true, close_to_tray: true, notify_in_app: true, last_page: "home".into() }
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Store {
    pub app: AppSettings,
    pub modules: BTreeMap<String, serde_json::Value>,
}

fn appdata() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

fn path() -> Option<PathBuf> {
    Some(appdata()?.join("Harmony").join("settings.json"))
}

impl Store {
    pub fn load() -> Self {
        if let Some(s) = path().and_then(|p| std::fs::read_to_string(p).ok()) {
            return serde_json::from_str(&s).unwrap_or_default();
        }
        // First run of Harmony: import settings from the old standalone "Harmony Audio" app.
        let mut store = Store::default();
        if let Some(old) = appdata()
            .map(|a| a.join("Harmony Audio").join("settings.json"))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        {
            store.modules.insert("audio".into(), old);
        }
        store
    }

    pub fn save(&self) {
        if let Some(p) = path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(json) = serde_json::to_string_pretty(self) {
                let tmp = p.with_extension("json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(tmp, p);
                }
            }
        }
    }
}

fn run_key() -> std::io::Result<winreg::RegKey> {
    let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    Ok(key)
}

pub fn start_with_windows() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(RUN_VALUE))
        .is_ok()
}

pub fn set_start_with_windows(on: bool) -> std::io::Result<()> {
    let key = run_key()?;
    if on {
        let exe = std::env::current_exe()?;
        key.set_value(RUN_VALUE, &format!("\"{}\" --autostart", exe.display()))
    } else {
        match key.delete_value(RUN_VALUE) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// The old app registered itself as "Harmony Audio"; carry that choice over to "Harmony".
pub fn migrate_legacy_autostart() {
    if let Ok(key) = run_key() {
        if key.get_value::<String, _>(LEGACY_RUN_VALUE).is_ok() {
            let _ = key.delete_value(LEGACY_RUN_VALUE);
            let _ = set_start_with_windows(true);
        }
    }
}
