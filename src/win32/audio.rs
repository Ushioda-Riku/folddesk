//! Public WASAPI Per-App Audio Telemetry & Weber–Fechner 60 dB Volume Control.
//!
//! Uses strictly documented, public Windows Audio Session APIs (`IMMDeviceEnumerator`,
//! `IAudioSessionManager2`, `ISimpleAudioVolume`, `IAudioMeterInformation`).
//! Undocumented `IPolicyConfig` vtable hacks have been intentionally removed for OS resilience.

use std::collections::HashMap;

use windows::core::{GUID, Interface};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};

use crate::core::model::WindowAudio;

pub const HUD_EVENT_CONTEXT: GUID = GUID::from_u128(0x9f2c_8a10_4b6e_4d72_a5c1_f01d_de5c_0001);

/// Weber–Fechner 60 dB psychoacoustic volume taper.
#[derive(Debug, Clone, Copy)]
pub struct VolumeTaper {
    pub dynamic_range_db: f32,
}

impl Default for VolumeTaper {
    fn default() -> Self {
        Self {
            dynamic_range_db: 60.0,
        }
    }
}

impl VolumeTaper {
    #[inline]
    pub fn ui_to_scalar(self, u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        if u <= 0.001 {
            0.0
        } else {
            10.0_f32.powf(-self.dynamic_range_db * (1.0 - u) / 20.0)
        }
    }

    #[inline]
    pub fn scalar_to_ui(self, v: f32) -> f32 {
        let v = v.clamp(0.0, 1.0);
        if v <= 1e-4 {
            0.0
        } else {
            (1.0 + 20.0 * v.log10() / self.dynamic_range_db).clamp(0.0, 1.0)
        }
    }

    #[inline]
    pub fn step_scalar(self, current_scalar: f32, notches: f32) -> f32 {
        let step_u = 2.0 / self.dynamic_range_db;
        let cur_u = self.scalar_to_ui(current_scalar);
        let next_u = (cur_u + notches * step_u).clamp(0.0, 1.0);
        self.ui_to_scalar(next_u)
    }
}

/// Queries per-PID live audio status (session presence, mute state, peak meter, linear volume).
pub fn query_process_audio_map() -> HashMap<u32, WindowAudio> {
    let mut map: HashMap<u32, WindowAudio> = HashMap::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return map;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return map;
        };
        let Ok(mgr): windows::core::Result<IAudioSessionManager2> =
            device.Activate(CLSCTX_ALL, None)
        else {
            return map;
        };
        let Ok(session_enum) = mgr.GetSessionEnumerator() else {
            return map;
        };
        let count = session_enum.GetCount().unwrap_or(0);
        for i in 0..count {
            let Ok(ctrl) = session_enum.GetSession(i) else {
                continue;
            };
            let Ok(ctrl2): windows::core::Result<IAudioSessionControl2> = ctrl.cast() else {
                continue;
            };
            let pid = ctrl2.GetProcessId().unwrap_or(0);
            if pid == 0 {
                continue;
            }
            let (muted, volume) = ctrl
                .cast::<ISimpleAudioVolume>()
                .ok()
                .map(|v| {
                    let m = v.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    let vol = v.GetMasterVolume().unwrap_or(1.0).clamp(0.0, 1.0);
                    (m, vol)
                })
                .unwrap_or((false, 1.0));
            let peak = ctrl
                .cast::<IAudioMeterInformation>()
                .ok()
                .and_then(|m| m.GetPeakValue().ok())
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);

            let entry = map.entry(pid).or_insert(WindowAudio {
                has_session: true,
                muted: false,
                peak: 0.0,
                volume,
            });
            entry.has_session = true;
            entry.muted |= muted;
            entry.peak = entry.peak.max(peak);
            entry.volume = volume;
        }
    }
    map
}

/// Toggles mute on all active WASAPI audio sessions belonging to `target_pid`.
pub fn toggle_pid_mute(target_pid: u32) -> Option<bool> {
    if target_pid == 0 {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let mgr: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
        let session_enum = mgr.GetSessionEnumerator().ok()?;
        let count = session_enum.GetCount().ok()?;
        let mut new_mute: Option<bool> = None;
        for i in 0..count {
            let Ok(ctrl) = session_enum.GetSession(i) else {
                continue;
            };
            let Ok(ctrl2): windows::core::Result<IAudioSessionControl2> = ctrl.cast() else {
                continue;
            };
            if ctrl2.GetProcessId().unwrap_or(0) != target_pid {
                continue;
            }
            if let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() {
                let target_state = new_mute
                    .unwrap_or_else(|| !vol.GetMute().map(|b| b.as_bool()).unwrap_or(false));
                if vol.SetMute(target_state, &HUD_EVENT_CONTEXT).is_ok() {
                    new_mute = Some(target_state);
                }
            }
        }
        new_mute
    }
}

/// Adjusts per-app volume by `delta_notches` using the 60 dB Weber–Fechner perceptual taper.
/// Auto-unmutes when scrolling up.
pub fn adjust_pid_volume(target_pid: u32, delta_notches: f32) -> Option<f32> {
    if target_pid == 0 || delta_notches.abs() < 1e-4 {
        return None;
    }
    let taper = VolumeTaper::default();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let mgr: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
        let session_enum = mgr.GetSessionEnumerator().ok()?;
        let count = session_enum.GetCount().ok()?;
        let mut updated: Option<f32> = None;
        for i in 0..count {
            let Ok(ctrl) = session_enum.GetSession(i) else {
                continue;
            };
            let Ok(ctrl2): windows::core::Result<IAudioSessionControl2> = ctrl.cast() else {
                continue;
            };
            if ctrl2.GetProcessId().unwrap_or(0) != target_pid {
                continue;
            }
            if let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() {
                let cur = vol.GetMasterVolume().unwrap_or(1.0).clamp(0.0, 1.0);
                let next = taper.step_scalar(cur, delta_notches);
                if delta_notches > 0.0 && vol.GetMute().map(|b| b.as_bool()).unwrap_or(false) {
                    let _ = vol.SetMute(false, &HUD_EVENT_CONTEXT);
                }
                if vol.SetMasterVolume(next, &HUD_EVENT_CONTEXT).is_ok() {
                    updated = Some(next);
                }
            }
        }
        updated
    }
}
