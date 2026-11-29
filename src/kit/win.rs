//! Small Win32 helpers: window chrome, single instance, folder picker, Explorer.

use windows::Win32::Foundation::{COLORREF, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use windows::core::{BOOL, HSTRING, w};

/// Dark caption + Harmony navy title bar and border (Windows 11; harmless elsewhere).
pub fn style_titlebar(hwnd: isize) {
    unsafe {
        let hwnd = HWND(hwnd as *mut _);
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), &dark as *const _ as _, 4);
        let caption = COLORREF(0x001C0D08); // #080D1C as 0x00BBGGRR
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(35), &caption as *const _ as _, 4);
        let border = COLORREF(0x004B2E23); // #232E4B
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(34), &border as *const _ as _, 4);
    }
}

pub fn hwnd_of(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Returns `false` if Harmony is already running (and asks that instance to show itself).
pub fn claim_single_instance() -> bool {
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Local\\Harmony.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, w!("Local\\Harmony.Show")) {
                let _ = SetEvent(ev);
            }
            return false;
        }
        // Keep the mutex for the lifetime of the process.
        std::mem::forget(_mutex);
        true
    }
}

/// Calls `on_show` whenever a second launch asks this instance to come forward.
pub fn listen_for_show(on_show: impl Fn() + Send + 'static) {
    unsafe {
        let Ok(ev) = CreateEventW(None, false, false, w!("Local\\Harmony.Show")) else { return };
        let raw = ev.0 as isize;
        std::thread::spawn(move || {
            let ev = HANDLE(raw as *mut _);
            loop {
                WaitForSingleObject(ev, INFINITE);
                on_show();
            }
        });
    }
}

pub fn pick_folder() -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog.SetOptions(opts | FOS_PICKFOLDERS).ok()?;
        let _ = dialog.SetTitle(w!("Choose a folder to analyze"));
        dialog.Show(None).ok()?;
        let item = dialog.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s
    }
}

pub fn show_in_explorer(path: &str) {
    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{path}")).spawn();
}

pub fn open_uri(uri: &str) {
    let _ = std::process::Command::new("explorer.exe").arg(uri).spawn();
}

#[allow(dead_code)]
pub fn hstring(s: &str) -> HSTRING {
    HSTRING::from(s)
}
