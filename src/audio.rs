//! Volume, mute, the live level meter, and one volume per app.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub struct Audio {
    dev: IMMDevice,
    vol: IAudioEndpointVolume,
    meter: IAudioMeterInformation,
    note: Option<IAudioEndpointVolumeCallback>,
}

#[implement(IAudioEndpointVolumeCallback)]
struct Note(isize);

impl IAudioEndpointVolumeCallback_Impl for Note_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        unsafe { PostMessageW(Some(HWND(self.0 as *mut _)), crate::app::WM_VOLUME, WPARAM(0), LPARAM(0)) }
    }
}

fn device(flow: EDataFlow) -> Result<IMMDevice> {
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        e.GetDefaultAudioEndpoint(flow, eMultimedia)
    }
}

pub struct AppVol {
    pub name: String,
    pub vol: f32,
    pub ctl: ISimpleAudioVolume,
}

impl Audio {
    pub fn new(tell: Option<HWND>) -> Option<Audio> {
        unsafe {
            let dev = device(eRender).ok()?;
            let vol: IAudioEndpointVolume = dev.Activate(CLSCTX_INPROC_SERVER, None).ok()?;
            let meter = dev.Activate(CLSCTX_INPROC_SERVER, None).ok()?;
            let note = tell.and_then(|h| {
                let n: IAudioEndpointVolumeCallback = Note(h.0 as isize).into();
                vol.RegisterControlChangeNotify(&n).ok().map(|_| n)
            });
            Some(Audio { dev, vol, meter, note })
        }
    }
    pub fn get(&self) -> (f32, bool) {
        unsafe { (self.vol.GetMasterVolumeLevelScalar().unwrap_or(0.0), self.vol.GetMute().is_ok_and(|m| m.as_bool())) }
    }
    pub fn set(&self, v: f32) {
        unsafe {
            let _ = self.vol.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
            if v > 0.0 {
                let _ = self.vol.SetMute(false, std::ptr::null());
            }
        }
    }
    pub fn mute(&self) {
        unsafe {
            let _ = self.vol.SetMute(!self.get().1, std::ptr::null());
        }
    }
    pub fn peak(&self) -> f32 {
        unsafe { self.meter.GetPeakValue().unwrap_or(0.0) }
    }

    /// Every program with an audio session, one entry each.
    pub fn apps(&self) -> Vec<AppVol> {
        let mut out: Vec<AppVol> = vec![];
        unsafe {
            let Ok(m) = self.dev.Activate::<IAudioSessionManager2>(CLSCTX_INPROC_SERVER, None) else { return out };
            let Ok(e) = m.GetSessionEnumerator() else { return out };
            for i in 0..e.GetCount().unwrap_or(0) {
                let Ok(s) = e.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
                if s.GetState().is_ok_and(|s| s == AudioSessionStateExpired) || s.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let pid = s.GetProcessId().unwrap_or(0);
                let Some(name) = crate::sys::exe_name(pid) else { continue };
                if out.iter().any(|a| a.name == name) {
                    continue;
                }
                let Ok(ctl) = s.cast::<ISimpleAudioVolume>() else { continue };
                out.push(AppVol { name, vol: ctl.GetMasterVolume().unwrap_or(1.0), ctl });
            }
        }
        out
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        if let Some(n) = &self.note {
            unsafe {
                let _ = self.vol.UnregisterControlChangeNotify(n);
            }
        }
    }
}

/// Microphone mute. None when there is no microphone.
pub fn mic(toggle: bool) -> Option<bool> {
    unsafe {
        let v: IAudioEndpointVolume = device(eCapture).ok()?.Activate(CLSCTX_INPROC_SERVER, None).ok()?;
        let m = v.GetMute().ok()?.as_bool();
        if toggle {
            v.SetMute(!m, std::ptr::null()).ok()?;
            return Some(!m);
        }
        Some(m)
    }
}
