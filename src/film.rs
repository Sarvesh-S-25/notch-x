//! Reading and writing films with the codecs that come with Windows. The libraries are loaded
//! when they are first used: linking to them would put them into the notch itself.

use std::ffi::c_void;
use windows::core::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::LibraryLoader::*;

pub unsafe fn sym<T: Copy>(dll: PCWSTR, name: PCSTR) -> Result<T> {
    let m = LoadLibraryW(dll)?;
    let p = GetProcAddress(m, name).ok_or_else(Error::from_thread)?;
    Ok(std::mem::transmute_copy(&p))
}

type Out = *mut *mut c_void;

/// Runs a function that hands back an interface through its last argument.
unsafe fn made<T: Interface>(f: impl FnOnce(Out) -> HRESULT) -> Result<T> {
    let mut p = std::ptr::null_mut();
    f(&mut p).ok()?;
    if p.is_null() { Err(windows::Win32::Foundation::E_POINTER.into()) } else { Ok(T::from_raw(p)) }
}

pub fn start() -> Result<()> {
    unsafe {
        let f: unsafe extern "system" fn(u32, u32) -> HRESULT = sym(w!("mfplat.dll"), s!("MFStartup"))?;
        f(MF_VERSION, MFSTARTUP_LITE).ok()
    }
}

pub fn attributes() -> Result<IMFAttributes> {
    unsafe {
        let f: unsafe extern "system" fn(Out, u32) -> HRESULT = sym(w!("mfplat.dll"), s!("MFCreateAttributes"))?;
        made(|p| f(p, 6))
    }
}

pub fn video_type(sub: &GUID) -> Result<IMFMediaType> {
    unsafe {
        let f: unsafe extern "system" fn(Out) -> HRESULT = sym(w!("mfplat.dll"), s!("MFCreateMediaType"))?;
        let t: IMFMediaType = made(|p| f(p))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        Ok(t)
    }
}

pub const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Opens a film; only its pictures are read, never its sound.
pub fn reader(file: &str, a: &IMFAttributes) -> Result<IMFSourceReader> {
    unsafe {
        let f: unsafe extern "system" fn(PCWSTR, *mut c_void, Out) -> HRESULT = sym(w!("mfreadwrite.dll"), s!("MFCreateSourceReaderFromURL"))?;
        let name = HSTRING::from(file);
        let r: IMFSourceReader = made(|p| f(PCWSTR(name.as_ptr()), a.as_raw(), p))?;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        r.SetStreamSelection(VIDEO, true)?;
        Ok(r)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub w: u32,
    pub h: u32,
    pub fps: f32,
    pub secs: f32,
    /// Degrees the picture has to be turned by: phones film lying down and note how they were held.
    pub turn: u32,
    /// Every graphics chip decodes this without help.
    pub plain: bool,
}

/// The size of the picture. Decoders work in blocks of 16; the last rows may not belong to it.
pub fn size(t: &IMFMediaType) -> Result<(u32, u32)> {
    unsafe {
        let full = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let mut area = MFVideoArea::default();
        let raw = std::slice::from_raw_parts_mut(&mut area as *mut _ as *mut u8, size_of::<MFVideoArea>());
        if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, raw, None).is_ok() && area.Area.cx > 0 && area.Area.cy > 0 {
            return Ok((area.Area.cx as u32, area.Area.cy as u32));
        }
        Ok(((full >> 32) as u32, full as u32))
    }
}

pub fn look(file: &str) -> Result<Look> {
    unsafe {
        let r = reader(file, &attributes()?)?;
        let t = r.GetNativeMediaType(VIDEO, 0)?;
        let (w, h) = size(&t)?;
        let rate = t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(30 << 32 | 1);
        let secs = r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION).ok().and_then(|v| u64::try_from(&v).ok()).unwrap_or(0) as f32 / 1e7;
        let plain = t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_H264 && t.GetUINT32(&MF_MT_MPEG2_PROFILE).unwrap_or(100) <= 100;
        Ok(Look { w, h, fps: (rate >> 32) as f32 / (rate as u32).max(1) as f32, secs, turn: t.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) % 360, plain })
    }
}

/// Colours as a decoder expects them: full brightness detail, half colour detail, BT.709.
pub fn nv12(px: &[u32], w: usize, h: usize, out: &mut Vec<u8>) {
    out.resize(w * h * 3 / 2, 0);
    let (ys, uvs) = out.split_at_mut(w * h);
    let hands = std::thread::available_parallelism().map_or(2, |p| p.get() / 2).clamp(1, 6);
    // Whole pairs of rows, because two rows share their colour.
    let rows = (h / 2).div_ceil(hands).max(1) * 2;
    std::thread::scope(|s| {
        for ((p, y), uv) in px.chunks(rows * w).zip(ys.chunks_mut(rows * w)).zip(uvs.chunks_mut(rows / 2 * w)) {
            s.spawn(move || {
                for (y, p) in y.iter_mut().zip(p) {
                    let (r, g, b) = ((p >> 16 & 255) as i32, (p >> 8 & 255) as i32, (p & 255) as i32);
                    *y = (16 + (11966 * r + 40254 * g + 4064 * b + 32768 >> 16)) as u8;
                }
                for (j, uv) in uv.chunks_exact_mut(w).enumerate() {
                    let (a, b) = (&p[j * 2 * w..][..w], &p[(j * 2 + 1) * w..][..w]);
                    for i in 0..w / 2 {
                        let q = [a[i * 2], a[i * 2 + 1], b[i * 2], b[i * 2 + 1]];
                        let sum = |s: u32| q.iter().map(|c| (c >> s & 255) as i32).sum::<i32>();
                        let (r, g, b) = (sum(16), sum(8), sum(0));
                        uv[i * 2] = (128 + (-6596 * r - 22189 * g + 28784 * b + 131072 >> 18)).clamp(0, 255) as u8;
                        uv[i * 2 + 1] = (128 + (28784 * r - 26145 * g - 2639 * b + 131072 >> 18)).clamp(0, 255) as u8;
                    }
                }
            });
        }
    });
}

/// An MP4 being written, picture by picture.
pub struct Film {
    out: IMFSinkWriter,
    stream: u32,
    at: i64,
}

impl Film {
    pub fn new(path: &str, w: u32, h: u32, fps: u32) -> Result<Film> {
        // The graphics chip encodes fastest, but not every one takes every size.
        Self::open(path, w, h, fps, true).or_else(|_| {
            let _ = std::fs::remove_file(path);
            Self::open(path, w, h, fps, false)
        })
    }

    fn open(path: &str, w: u32, h: u32, fps: u32, chip: bool) -> Result<Film> {
        unsafe {
            let a = attributes()?;
            a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, chip as u32)?;
            let f: unsafe extern "system" fn(PCWSTR, *mut c_void, *mut c_void, Out) -> HRESULT = sym(w!("mfreadwrite.dll"), s!("MFCreateSinkWriterFromURL"))?;
            let name = HSTRING::from(path);
            let out: IMFSinkWriter = made(|p| f(PCWSTR(name.as_ptr()), std::ptr::null_mut(), a.as_raw(), p))?;
            let kind = |sub: &GUID| -> Result<IMFMediaType> {
                let t = video_type(sub)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
                t.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1)?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                Ok(t)
            };
            let t = kind(&MFVideoFormat_H264)?;
            t.SetUINT32(&MF_MT_AVG_BITRATE, ((w * h * fps) as f32 * 0.14).max(800_000.0) as u32)?;
            t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            let stream = out.AddStream(&t)?;
            // No pictures that depend on later ones: the player then keeps only a few in memory.
            let e = attributes()?;
            e.SetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount, 0)?;
            e.SetUINT32(&CODECAPI_AVEncMPVGOPSize, fps * 2)?;
            e.SetUINT32(&CODECAPI_AVEncVideoMaxNumRefFrame, 1)?;
            out.SetInputMediaType(stream, &kind(&MFVideoFormat_NV12)?, &e)?;
            out.BeginWriting()?;
            Ok(Film { out, stream, at: 0 })
        }
    }

    /// `long` in units of 100 nanoseconds.
    pub fn add(&mut self, nv12: &[u8], long: i64) -> Result<()> {
        unsafe {
            let f: unsafe extern "system" fn(u32, Out) -> HRESULT = sym(w!("mfplat.dll"), s!("MFCreateMemoryBuffer"))?;
            let b: IMFMediaBuffer = made(|p| f(nv12.len() as u32, p))?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), p, nv12.len());
            b.Unlock()?;
            b.SetCurrentLength(nv12.len() as u32)?;
            let f: unsafe extern "system" fn(Out) -> HRESULT = sym(w!("mfplat.dll"), s!("MFCreateSample"))?;
            let s: IMFSample = made(|p| f(p))?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(self.at)?;
            s.SetSampleDuration(long)?;
            self.at += long;
            self.out.WriteSample(self.stream, &s)
        }
    }

    pub fn finish(self) -> Result<()> {
        unsafe { self.out.Finalize() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_for_the_encoder() {
        let mut o = vec![];
        for (c, y, u, v) in [(0xff000000u32, 16, 128, 128), (0xffffffff, 235, 128, 128), (0xffff0000, 63, 102, 240), (0xff00ff00, 173, 42, 26), (0xff0000ff, 32, 240, 118)] {
            nv12(&[c; 24], 6, 4, &mut o);
            assert_eq!(o.len(), 36);
            let near = |a: u8, b: i32| (a as i32 - b).abs() <= 1;
            assert!(o[..24].iter().all(|p| near(*p, y)), "{c:x} {:?}", &o[..3]);
            assert!(o[24..].chunks(2).all(|p| near(p[0], u) && near(p[1], v)), "{c:x} {:?}", &o[24..26]);
        }
    }

    /// Says how given films are read: `NOTCH_FILMS="a.mp4|b.mov" cargo test films -- --nocapture`
    #[test]
    fn films() {
        let Ok(v) = std::env::var("NOTCH_FILMS") else { return };
        start().unwrap();
        for f in v.split('|') {
            println!("{f}: {:?}", look(f));
        }
    }
}
