//! Polls the running process list (exe names) for per-game display profiles.

use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

pub fn running_exes() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                let n = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
                out.insert(String::from_utf16_lossy(&pe.szExeFile[..n]).to_lowercase());
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Sends the running-exe set every couple of seconds, but only when it changed.
pub fn start(notify: impl Fn() + Send + 'static) -> Receiver<BTreeSet<String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("procwatch".into())
        .spawn(move || {
            let mut last = BTreeSet::new();
            loop {
                let now = running_exes();
                if now != last {
                    if tx.send(now.clone()).is_err() {
                        return;
                    }
                    notify();
                    last = now;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("spawn procwatch");
    rx
}
