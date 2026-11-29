//! Default output device: master volume, mute, live peak meter and friendly name (WASAPI).

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED, STGM_READ,
};

pub struct Output {
    pub name: String,
    volume: IAudioEndpointVolume,
    meter: IAudioMeterInformation,
}

impl Output {
    pub fn open_default() -> Option<Self> {
        unsafe {
            // The UI thread is usually already an STA (winit calls OleInitialize); ignore "already initialised".
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            let volume: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).ok()?;
            let meter: IAudioMeterInformation = dev.Activate(CLSCTX_ALL, None).ok()?;
            let name = dev
                .OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                .map(|v| v.to_string())
                .unwrap_or_else(|_| "Default output".to_string());
            Some(Self { name, volume, meter })
        }
    }

    pub fn volume(&self) -> f32 {
        unsafe { self.volume.GetMasterVolumeLevelScalar().unwrap_or(0.0) }
    }

    pub fn set_volume(&self, v: f32) {
        unsafe {
            let _ = self.volume.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
        }
    }

    pub fn muted(&self) -> bool {
        unsafe { self.volume.GetMute().map(|b| b.as_bool()).unwrap_or(false) }
    }

    pub fn set_muted(&self, m: bool) {
        unsafe {
            let _ = self.volume.SetMute(m, std::ptr::null());
        }
    }

    pub fn peak(&self) -> f32 {
        unsafe { self.meter.GetPeakValue().unwrap_or(0.0) }
    }
}
