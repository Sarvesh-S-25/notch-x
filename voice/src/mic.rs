//! The microphone, as 16,000 numbers a second.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

pub struct Mic {
    client: IAudioClient,
    take: IAudioCaptureClient,
}

impl Mic {
    pub fn open() -> std::result::Result<Mic, String> {
        Self::new().map_err(|e| match e.code() {
            E_ACCESSDENIED => "Windows doesn't let apps use the microphone. Switch it on in Settings, Privacy, Microphone".into(),
            c if c.0 as u32 == 0x80070490 => "No microphone was found".into(),
            AUDCLNT_E_DEVICE_IN_USE => "Another app keeps the microphone to itself".into(),
            c => format!("The microphone didn't start ({:08x})", c.0),
        })
    }

    fn new() -> Result<Mic> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
            let client: IAudioClient = e.GetDefaultAudioEndpoint(eCapture, eConsole)?.Activate(CLSCTX_INPROC_SERVER, None)?;
            // Windows turns whatever the microphone gives into this.
            let f = WAVEFORMATEX { wFormatTag: 3, nChannels: 1, nSamplesPerSec: 16_000, nAvgBytesPerSec: 64_000, nBlockAlign: 4, wBitsPerSample: 32, cbSize: 0 };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 10_000_000, 0, &f, None)?;
            let take = client.GetService()?;
            client.Start()?;
            Ok(Mic { client, take })
        }
    }

    /// Everything heard since the last time.
    pub fn read(&self, out: &mut Vec<f32>) -> Result<()> {
        unsafe {
            while self.take.GetNextPacketSize()? > 0 {
                let (mut p, mut n, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.take.GetBuffer(&mut p, &mut n, &mut flags, None, None)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || p.is_null() {
                    out.resize(out.len() + n as usize, 0.0);
                } else {
                    out.extend_from_slice(std::slice::from_raw_parts(p as *const f32, n as usize));
                }
                self.take.ReleaseBuffer(n)?;
            }
        }
        Ok(())
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
