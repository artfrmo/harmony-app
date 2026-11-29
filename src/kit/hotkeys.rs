//! System-wide hotkeys (RegisterHotKey) on a dedicated message-loop thread.
//!
//! Modules register hotkeys under (owner, key) names and receive presses as events,
//! even while Harmony is minimized or hidden in the tray.

use eframe::egui::{self, Key, Modifiers};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY,
};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    #[serde(default)]
    pub win: bool,
    pub vk: u32,
}

const KEYS: &[(Key, u32, &str)] = &[
    (Key::A, 0x41, "A"), (Key::B, 0x42, "B"), (Key::C, 0x43, "C"), (Key::D, 0x44, "D"), (Key::E, 0x45, "E"),
    (Key::F, 0x46, "F"), (Key::G, 0x47, "G"), (Key::H, 0x48, "H"), (Key::I, 0x49, "I"), (Key::J, 0x4A, "J"),
    (Key::K, 0x4B, "K"), (Key::L, 0x4C, "L"), (Key::M, 0x4D, "M"), (Key::N, 0x4E, "N"), (Key::O, 0x4F, "O"),
    (Key::P, 0x50, "P"), (Key::Q, 0x51, "Q"), (Key::R, 0x52, "R"), (Key::S, 0x53, "S"), (Key::T, 0x54, "T"),
    (Key::U, 0x55, "U"), (Key::V, 0x56, "V"), (Key::W, 0x57, "W"), (Key::X, 0x58, "X"), (Key::Y, 0x59, "Y"),
    (Key::Z, 0x5A, "Z"),
    (Key::Num0, 0x30, "0"), (Key::Num1, 0x31, "1"), (Key::Num2, 0x32, "2"), (Key::Num3, 0x33, "3"),
    (Key::Num4, 0x34, "4"), (Key::Num5, 0x35, "5"), (Key::Num6, 0x36, "6"), (Key::Num7, 0x37, "7"),
    (Key::Num8, 0x38, "8"), (Key::Num9, 0x39, "9"),
    (Key::F1, 0x70, "F1"), (Key::F2, 0x71, "F2"), (Key::F3, 0x72, "F3"), (Key::F4, 0x73, "F4"),
    (Key::F5, 0x74, "F5"), (Key::F6, 0x75, "F6"), (Key::F7, 0x76, "F7"), (Key::F8, 0x77, "F8"),
    (Key::F9, 0x78, "F9"), (Key::F10, 0x79, "F10"), (Key::F11, 0x7A, "F11"), (Key::F12, 0x7B, "F12"),
    (Key::F13, 0x7C, "F13"), (Key::F14, 0x7D, "F14"), (Key::F15, 0x7E, "F15"), (Key::F16, 0x7F, "F16"),
    (Key::F17, 0x80, "F17"), (Key::F18, 0x81, "F18"), (Key::F19, 0x82, "F19"), (Key::F20, 0x83, "F20"),
    (Key::ArrowLeft, 0x25, "Left"), (Key::ArrowUp, 0x26, "Up"), (Key::ArrowRight, 0x27, "Right"),
    (Key::ArrowDown, 0x28, "Down"), (Key::Home, 0x24, "Home"), (Key::End, 0x23, "End"),
    (Key::PageUp, 0x21, "PgUp"), (Key::PageDown, 0x22, "PgDn"), (Key::Insert, 0x2D, "Ins"),
    (Key::Delete, 0x2E, "Del"), (Key::Space, 0x20, "Space"), (Key::Minus, 0xBD, "-"),
    (Key::Equals, 0xBB, "="), (Key::Comma, 0xBC, ","), (Key::Period, 0xBE, "."),
];

impl Hotkey {
    /// Build from a key press inside the app. Requires at least one modifier (or an F-key).
    pub fn from_egui(mods: Modifiers, key: Key) -> Option<Self> {
        let vk = KEYS.iter().find(|(k, _, _)| *k == key)?.1;
        let is_fkey = (0x70..=0x87).contains(&vk);
        if !(mods.ctrl || mods.alt || mods.shift || is_fkey) {
            return None;
        }
        Some(Self { ctrl: mods.ctrl, alt: mods.alt, shift: mods.shift, win: false, vk })
    }

    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        let key = KEYS.iter().find(|(_, v, _)| *v == self.vk).map(|(_, _, n)| *n).unwrap_or("?");
        parts.push(key);
        parts.join(" + ")
    }

    fn modifiers(&self) -> HOT_KEY_MODIFIERS {
        let mut m = MOD_NOREPEAT;
        if self.ctrl {
            m |= MOD_CONTROL;
        }
        if self.alt {
            m |= MOD_ALT;
        }
        if self.shift {
            m |= MOD_SHIFT;
        }
        if self.win {
            m |= MOD_WIN;
        }
        m
    }
}

struct Req {
    owner: String,
    key: String,
    hotkey: Option<Hotkey>,
    reply: Sender<Result<(), String>>,
}

pub struct HotkeyService {
    thread_id: u32,
    tx: Sender<Req>,
    pub events: Receiver<(String, String)>,
}

impl HotkeyService {
    pub fn start(ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel::<Req>();
        let (etx, erx) = mpsc::channel();
        let (idtx, idrx) = mpsc::channel();
        std::thread::Builder::new()
            .name("hotkeys".into())
            .spawn(move || unsafe {
                let mut msg = MSG::default();
                // Force creation of this thread's message queue before anyone posts to it.
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                let _ = idtx.send(GetCurrentThreadId());

                let mut next_id: i32 = 1;
                let mut by_name: HashMap<(String, String), i32> = HashMap::new();
                let mut by_id: HashMap<i32, (String, String)> = HashMap::new();

                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.message == WM_HOTKEY {
                        if let Some(name) = by_id.get(&(msg.wParam.0 as i32)) {
                            let _ = etx.send(name.clone());
                            ctx.request_repaint();
                        }
                    } else if msg.message == WM_APP {
                        while let Ok(req) = rx.try_recv() {
                            let name = (req.owner, req.key);
                            if let Some(id) = by_name.remove(&name) {
                                let _ = UnregisterHotKey(None, id);
                                by_id.remove(&id);
                            }
                            let result = match req.hotkey {
                                None => Ok(()),
                                Some(hk) => {
                                    let id = next_id;
                                    next_id += 1;
                                    match RegisterHotKey(None, id, hk.modifiers(), hk.vk) {
                                        Ok(()) => {
                                            by_name.insert(name.clone(), id);
                                            by_id.insert(id, name);
                                            Ok(())
                                        }
                                        Err(_) => Err(format!("{} is already used by another app", hk.label())),
                                    }
                                }
                            };
                            let _ = req.reply.send(result);
                        }
                    }
                }
            })
            .expect("spawn hotkey thread");
        let thread_id = idrx.recv().unwrap_or(0);
        Self { thread_id, tx, events: erx }
    }

    /// Register (`Some`) or remove (`None`) the hotkey named `owner`/`key`.
    pub fn set(&self, owner: &str, key: &str, hotkey: Option<Hotkey>) -> Result<(), String> {
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(Req { owner: owner.into(), key: key.into(), hotkey, reply: rtx })
            .map_err(|_| "hotkey service stopped".to_string())?;
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_APP, WPARAM(0), LPARAM(0));
        }
        rrx.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| Err("hotkey service didn't respond".into()))
    }
}
