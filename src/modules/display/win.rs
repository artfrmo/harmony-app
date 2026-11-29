//! Monitors, display modes and mode switching (GDI + DisplayConfig).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Gdi::{
    CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_BADMODE,
    DISP_CHANGE_RESTART, DISP_CHANGE_SUCCESSFUL, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICE_PRIMARY_DEVICE,
    DISPLAY_DEVICEW, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    ENUM_DISPLAY_SETTINGS_FLAGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplayDevicesW, EnumDisplaySettingsExW,
};
use windows::core::HSTRING;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Mode {
    pub w: u32,
    pub h: u32,
    pub hz: u32,
}

impl Mode {
    pub fn res_label(&self) -> String {
        format!("{} × {}", self.w, self.h)
    }
    pub fn label(&self) -> String {
        format!("{} × {} @ {} Hz", self.w, self.h, self.hz)
    }
}

#[derive(Clone)]
pub struct Monitor {
    /// GDI device name, e.g. `\\.\DISPLAY1` (can change between boots).
    pub gdi: String,
    /// Stable identity (monitor device path), used to match saved profiles.
    pub key: String,
    pub name: String,
    pub primary: bool,
    pub current: Mode,
    /// Every supported mode, highest resolution / refresh first.
    pub modes: Vec<Mode>,
}

impl Monitor {
    pub fn resolutions(&self) -> Vec<(u32, u32)> {
        let mut v: Vec<(u32, u32)> = self.modes.iter().map(|m| (m.w, m.h)).collect();
        v.dedup();
        v
    }
    pub fn rates(&self, w: u32, h: u32) -> Vec<u32> {
        self.modes.iter().filter(|m| m.w == w && m.h == h).map(|m| m.hz).collect()
    }
}

fn wstr(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// GDI name -> (friendly monitor name, device path), via DisplayConfig.
fn friendly_names() -> HashMap<String, (String, String)> {
    let mut out = HashMap::new();
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != ERROR_SUCCESS {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None)
            != ERROR_SUCCESS
        {
            return out;
        }
        for p in paths.iter().take(np as usize) {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src.header.adapterId = p.sourceInfo.adapterId;
            src.header.id = p.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0 {
                continue;
            }
            let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            tgt.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            tgt.header.adapterId = p.targetInfo.adapterId;
            tgt.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut tgt.header) != 0 {
                continue;
            }
            out.insert(
                wstr(&src.viewGdiDeviceName),
                (wstr(&tgt.monitorFriendlyDeviceName), wstr(&tgt.monitorDevicePath)),
            );
        }
    }
    out
}

fn devmode() -> DEVMODEW {
    DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() }
}

fn current_devmode(gdi: &str) -> Option<DEVMODEW> {
    let mut dm = devmode();
    unsafe {
        EnumDisplaySettingsExW(&HSTRING::from(gdi), ENUM_CURRENT_SETTINGS, &mut dm, ENUM_DISPLAY_SETTINGS_FLAGS(0))
            .as_bool()
            .then_some(dm)
    }
}

pub fn monitors() -> Vec<Monitor> {
    let names = friendly_names();
    let mut out = Vec::new();
    unsafe {
        let mut i = 0;
        loop {
            let mut dd = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            if !EnumDisplayDevicesW(None, i, &mut dd, 0).as_bool() {
                break;
            }
            i += 1;
            if (dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP).0 == 0 {
                continue;
            }
            let gdi = wstr(&dd.DeviceName);
            let Some(cur) = current_devmode(&gdi) else { continue };
            let current = Mode { w: cur.dmPelsWidth, h: cur.dmPelsHeight, hz: cur.dmDisplayFrequency };

            let mut modes = Vec::new();
            let mut m = 0u32;
            loop {
                let mut dm = devmode();
                if !EnumDisplaySettingsExW(&HSTRING::from(gdi.as_str()), ENUM_DISPLAY_SETTINGS_MODE(m), &mut dm, ENUM_DISPLAY_SETTINGS_FLAGS(0))
                    .as_bool()
                {
                    break;
                }
                m += 1;
                if dm.dmBitsPerPel >= 24 && dm.dmDisplayFrequency > 1 {
                    modes.push(Mode { w: dm.dmPelsWidth, h: dm.dmPelsHeight, hz: dm.dmDisplayFrequency });
                }
            }
            modes.sort_by(|a, b| (b.w * b.h, b.w, b.hz).cmp(&(a.w * a.h, a.w, a.hz)));
            modes.dedup();
            if !modes.contains(&current) {
                modes.insert(0, current);
            }

            let (name, key) = match names.get(&gdi) {
                Some((n, p)) => (
                    if n.trim().is_empty() { wstr(&dd.DeviceString) } else { n.clone() },
                    if p.is_empty() { gdi.clone() } else { p.clone() },
                ),
                None => (wstr(&dd.DeviceString), gdi.clone()),
            };
            out.push(Monitor {
                gdi,
                key,
                name,
                primary: (dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE).0 != 0,
                current,
                modes,
            });
        }
    }
    out.sort_by_key(|m| (!m.primary, m.gdi.clone()));
    out
}

/// Switch one monitor. `persist` = also save as the Windows default (survives reboot).
pub fn apply(gdi: &str, mode: Mode, persist: bool) -> Result<(), String> {
    let mut dm = current_devmode(gdi).ok_or("monitor not found")?;
    dm.dmPelsWidth = mode.w;
    dm.dmPelsHeight = mode.h;
    dm.dmDisplayFrequency = mode.hz;
    dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    let name = HSTRING::from(gdi);
    unsafe {
        let test = ChangeDisplaySettingsExW(&name, Some(&dm), None, CDS_TEST, None);
        if test != DISP_CHANGE_SUCCESSFUL {
            return Err(if test == DISP_CHANGE_BADMODE {
                format!("{} isn't supported by this monitor", mode.label())
            } else {
                format!("Windows rejected {} (code {})", mode.label(), test.0)
            });
        }
        let flags = if persist { CDS_UPDATEREGISTRY } else { CDS_TYPE(0) };
        match ChangeDisplaySettingsExW(&name, Some(&dm), None, flags, None) {
            r if r == DISP_CHANGE_SUCCESSFUL => Ok(()),
            r if r == DISP_CHANGE_RESTART => Err("Windows needs a restart to apply this mode".into()),
            r => Err(format!("couldn't switch to {} (code {})", mode.label(), r.0)),
        }
    }
}
