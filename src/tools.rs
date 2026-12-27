//! The other one-shot helpers: saving shots, OCR, thumbnails, the app list, recording.

use crate::gfx::Img;
use crate::util::{self, Say};
use crate::{clip, img};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Graphics::Imaging::*;
use windows::Media::Ocr::OcrEngine;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::UI::Shell::*;

pub fn hex(c: u32) -> String {
    format!("#{:06X}", c & 0xff_ffff)
}

pub fn known(id: &GUID) -> PathBuf {
    unsafe {
        SHGetKnownFolderPath(id, KF_FLAG_CREATE, None)
            .ok()
            .and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            })
            .map(PathBuf::from)
            .unwrap_or_else(util::home)
    }
}

fn shots_dir() -> PathBuf {
    match std::env::var_os("NOTCH_SHOTS") {
        Some(d) => d.into(),
        None => known(&FOLDERID_Screenshots),
    }
}

/// CF_DIB: what every program that takes pictures understands.
fn dib_bytes(im: &Img) -> Vec<u8> {
    let h = BITMAPINFOHEADER { biSize: 40, biWidth: im.w, biHeight: im.h, biPlanes: 1, biBitCount: 32, biSizeImage: (im.w * im.h * 4) as u32, ..Default::default() };
    let mut b = Vec::with_capacity(40 + im.px.len() * 4);
    b.extend_from_slice(unsafe { std::slice::from_raw_parts(&h as *const _ as *const u8, 40) });
    for row in im.px.chunks_exact(im.w as usize).rev() {
        row.iter().for_each(|p| b.extend_from_slice(&p.to_le_bytes()));
    }
    b
}

fn put_picture(im: &mut Img, png: &[u8], own: bool) {
    let Some(c) = util::Clip::open(None) else { return };
    unsafe {
        let _ = EmptyClipboard();
        c.put(RegisterClipboardFormatW(w!("PNG")), png);
    }
    img::flatten(im);
    c.put(8, &dib_bytes(im));
    if own {
        c.put(util::own_format(), &[1]);
    }
}

pub fn keep_shot(mut im: Img) {
    let dir = shots_dir();
    let _ = std::fs::create_dir_all(&dir);
    let p = util::unique(&dir, &format!("Screenshot {}", util::stamp()), "png");
    let saved = img::encode(&im, "png", 1.0).ok().filter(|b| std::fs::write(&p, b).is_ok());
    match saved {
        Some(b) => {
            put_picture(&mut im, &b, true);
            util::say(Say::Shot, &p.to_string_lossy());
        }
        None => drop(util::say(Say::Failed, "The screenshot couldn't be saved")),
    }
}

/// Saves the picture on the clipboard for the history.
pub fn clip_image() {
    let png = {
        let Some(_c) = util::Clip::open(None) else { return };
        let f = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        clip::read_format(f).filter(|b| b.starts_with(b"\x89PNG")).or_else(|| {
            let d = clip::read_format(8)?;
            // A DIB is a BMP file without its first 14 bytes.
            let u = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
            let (head, bits, comp, used) = (u(0)?, u(12)? >> 16, u(16)?, u(32)?);
            let colours = if bits <= 8 { if used > 0 { used } else { 1 << bits } } else { 0 };
            let off = 14 + head + colours * 4 + if comp == 3 && head == 40 { 12 } else { 0 };
            let mut b = vec![b'B', b'M'];
            b.extend_from_slice(&(d.len() as u32 + 14).to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(&off.to_le_bytes());
            b.extend_from_slice(&d);
            let mut im = img::from_bytes(&b, img::Fit::Full).ok()?;
            if im.px.iter().all(|p| p >> 24 == 0) {
                im.px.iter_mut().for_each(|p| *p |= 0xff000000);
            }
            img::encode(&im, "png", 1.0).ok()
        })
    };
    let Some(png) = png else { return };
    let dir = util::cache_dir("clip");
    let p = dir.join(format!("{:016x}.png", png.iter().step_by(1 + png.len() / 5000).fold(png.len() as u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))));
    if p.exists() || std::fs::write(&p, &png).is_ok() {
        util::say(Say::ClipImage, &p.to_string_lossy());
    }
}

pub fn put_image(path: &str) {
    if let Ok(mut im) = img::load(path, img::Fit::Full) {
        let png = std::fs::read(path).ok().filter(|b| b.starts_with(b"\x89PNG")).or_else(|| img::encode(&im, "png", 1.0).ok()).unwrap_or_default();
        put_picture(&mut im, &png, true);
    }
}

fn enlarge(im: &Img, k: i32) -> Img {
    let (w, h) = (im.w * k, im.h * k);
    let mut out = Img { w, h, px: vec![0; (w * h) as usize] };
    let mut cv = crate::gfx::Canvas::new(out.px.as_mut_ptr(), w, h, 1.0);
    cv.img(im, 0.0, 0.0, w as f32, h as f32, 0.0);
    out
}

pub fn ocr(im: Img) -> Result<String> {
    // Small print reads far better enlarged.
    let max = OcrEngine::MaxImageDimension()? as i32;
    let k = (1..=3).rev().find(|k| im.w.max(im.h) * k <= max.min(4200)).unwrap_or(1);
    let im = if k > 1 && im.h < 900 { enlarge(&im, k) } else { im };
    // The engine wants some air around the text.
    let (w, h) = ((im.w + 40).min(max), (im.h + 40).min(max));
    let edge = im.px[0];
    let b = SoftwareBitmap::CreateWithAlpha(BitmapPixelFormat::Bgra8, w, h, BitmapAlphaMode::Premultiplied)?;
    {
        let buf = b.LockBuffer(BitmapBufferAccessMode::Write)?;
        let d = buf.GetPlaneDescription(0)?;
        let r = buf.CreateReference()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        unsafe { r.cast::<IMemoryBufferByteAccess>()?.GetBuffer(&mut p, &mut n)? };
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = (x - 20, y - 20);
                let c = if sx >= 0 && sy >= 0 && sx < im.w && sy < im.h { im.px[(sy * im.w + sx) as usize] } else { edge };
                unsafe { (p.add((d.StartIndex + y * d.Stride + x * 4) as usize) as *mut u32).write_unaligned(c | 0xff000000) };
            }
        }
        r.Close()?;
        buf.Close()?;
    }
    drop(im);
    let e = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let r = e.RecognizeAsync(&b)?.join()?;
    let v: Vec<String> = r.Lines()?.into_iter().filter_map(|l| l.Text().ok()).map(|t| t.to_string_lossy()).collect();
    Ok(v.join("\r\n"))
}

pub fn thumb_path(item: &str, px: u32) -> PathBuf {
    // The time stamp keeps an edited file from showing its old picture.
    let t = std::fs::metadata(item).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    util::cache_dir("thumbs").join(format!("{:016x}.img", util::hash(&format!("{item}|{t}|{px}"))))
}

pub fn thumbs(px: u32, items: &[String]) {
    for it in items {
        if let Some(im) = shell_image(it, px) {
            let _ = im.save(&thumb_path(it, px));
        } else {
            // An empty stand-in, so a file without a picture isn't asked for again and again.
            let _ = Img { w: 1, h: 1, px: vec![0] }.save(&thumb_path(it, px));
        }
        util::say(Say::Thumb, it);
    }
}

fn shell_image(item: &str, px: u32) -> Option<Img> {
    if ["png", "jpg", "jpeg", "bmp", "gif", "webp"].contains(&util::ext(item).as_str()) {
        if let Ok(i) = img::load(item, img::Fit::Square(px)) {
            return Some(i);
        }
    }
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(item), None).ok()?;
        let b = f.GetImage(SIZE { cx: px as i32, cy: px as i32 }, SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK).ok()?;
        let mut bm = BITMAP::default();
        GetObjectW(b.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        let mut v = vec![0u32; (w * h) as usize];
        let mut bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let dc = CreateCompatibleDC(None);
        GetDIBits(dc, b, 0, h as u32, Some(v.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(b.into());
        if v.iter().all(|p| p >> 24 == 0) {
            v.iter_mut().for_each(|p| *p |= 0xff000000);
        }
        let mut im = Img { w, h, px: v };
        if w > px as i32 || h > px as i32 {
            let png = img::encode(&im, "png", 1.0).ok()?;
            im = img::from_bytes(&png, img::Fit::Inside(px, px)).ok()?;
        }
        Some(im)
    }
}

/// Every app in the Start menu, desktop and Store alike.
pub fn apps() -> Result<()> {
    unsafe {
        let root: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)?;
        let e: IEnumShellItems = root.BindToHandler(None, &BHID_EnumItems)?;
        // PKEY_AppUserModel_ID
        let key = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };
        let mut v = vec![];
        loop {
            let mut it = [None];
            let mut n = 0;
            if e.Next(&mut it, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(i) = it[0].take() else { break };
            let take = |p: PWSTR| {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            };
            let name = i.GetDisplayName(SIGDN_NORMALDISPLAY).map(take).unwrap_or_default();
            let id = i.cast::<IShellItem2>().and_then(|i| i.GetString(&key)).map(take).unwrap_or_default();
            if !name.is_empty() && !id.is_empty() && !name.to_lowercase().starts_with("uninstall") {
                v.push(format!("{}\t{id}", name.replace('\t', " ")));
            }
        }
        v.sort_by_key(|s| s.to_lowercase());
        crate::store::write_to(&crate::search::apps_path(), v.join("\n").as_bytes());
        util::say(Say::Apps, "");
        Ok(())
    }
}

pub fn find_exe(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

pub fn ffmpeg() -> Option<PathBuf> {
    if std::env::var_os("NOTCH_NO_FFMPEG").is_some() {
        return None;
    }
    find_exe("ffmpeg.exe")
}

pub const STOP: PCWSTR = w!("Local\\NotchStopRecording");

/// Records until the notch signals the stop event.
pub fn record(r: RECT) {
    let Some(ff) = ffmpeg() else {
        util::say(Say::Failed, "Recording needs ffmpeg. Install it with: winget install ffmpeg");
        return;
    };
    let dir = std::env::var_os("NOTCH_SHOTS").map(PathBuf::from).unwrap_or_else(|| known(&FOLDERID_Videos).join("Notch"));
    let _ = std::fs::create_dir_all(&dir);
    let out = util::unique(&dir, &format!("Recording {}", util::stamp()), "mp4");
    // H.264 needs even sides.
    let (w, h) = ((r.right - r.left) & !1, (r.bottom - r.top) & !1);
    let Ok(ev) = (unsafe { CreateEventW(None, true, false, STOP) }) else { return };
    unsafe {
        let _ = ResetEvent(ev);
    }
    let child = std::process::Command::new(ff)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "gdigrab", "-framerate", "30", "-offset_x", &r.left.to_string(), "-offset_y", &r.top.to_string(), "-video_size", &format!("{w}x{h}"), "-i", "desktop"])
        .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "23", "-pix_fmt", "yuv420p", "-movflags", "+faststart"])
        .arg(&out)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn();
    let Ok(mut c) = child else {
        util::say(Say::Failed, "ffmpeg didn't start");
        return;
    };
    util::say(Say::Toast, "recording");
    let failed = loop {
        if unsafe { WaitForSingleObject(ev, 300) } == WAIT_OBJECT_0 {
            break false;
        }
        // The notch went away or ffmpeg gave up.
        if c.try_wait().is_ok_and(|s| s.is_some()) {
            break true;
        }
        if util::main_window().is_none() {
            break false;
        }
    };
    if let Some(mut i) = c.stdin.take() {
        use std::io::Write;
        let _ = i.write_all(b"q");
    }
    let ok = c.wait().is_ok_and(|s| s.success()) && !failed;
    util::say(Say::Toast, "recorded");
    if ok && Path::new(&out).exists() {
        util::say(Say::Converted, &out.to_string_lossy());
    } else {
        util::say(Say::Failed, "The recording didn't work");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dib_is_bottom_up() {
        let b = dib_bytes(&Img { w: 1, h: 2, px: vec![0xff0000ff, 0xff00ff00] });
        assert_eq!((b.len(), &b[40..44]), (48, &0xff00ff00u32.to_le_bytes()[..]));
    }
    #[test]
    fn colours() {
        assert_eq!(hex(0xff0a0b0c), "#0A0B0C");
    }
}
