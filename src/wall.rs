//! A moving desktop wallpaper behind the icons: your own video or GIF, or your own pictures
//! turned into a slow, seamless drift. Two helper processes share the work: one gets the film
//! ready and ends, the other plays it on the graphics card and stands still whenever a window
//! hides the desktop.
//!
//! The player holds one decoded picture at a time and hands it straight from the decoder to the
//! screen, which keeps it at about the size of the notch itself.

use crate::convert::{ff, kind, Kind};
use crate::film::{self, Film, Look};
use crate::gfx::Img;
use crate::util::{self, Say};
use crate::{img, tools};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
#[cfg(feature = "dev")]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

type Res<T> = std::result::Result<T, String>;

const CLASS: PCWSTR = if cfg!(feature = "dev") { w!("NotchTestWall") } else { w!("NotchWall") };
const FILMS: &str = "*.mp4;*.mov;*.m4v;*.mkv;*.webm;*.avi;*.wmv;*.gif";
const PICTURES: &str = "*.jpg;*.jpeg;*.png;*.webp;*.heic;*.bmp;*.tif;*.tiff";
/// Wide enough for a background; every extra pixel costs graphics memory all day.
const WIDE: i32 = 1920;
const FPS: usize = 30;

// ---- getting the film ready ----

pub fn folder() -> PathBuf {
    let d = util::data_dir().join("wallpaper");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Asks for a file, then prepares it.
pub fn choose() {
    match pick() {
        Ok(f) if !f.is_empty() => make(&f),
        _ => {}
    }
}

fn pick() -> Result<Vec<String>> {
    unsafe {
        // An owner of our own, so the dialog comes to the front and shows up in the taskbar.
        let own = crate::overlay::popup(w!("NotchPick"), Some(plain), WINDOW_EX_STYLE(0), RECT::default())?;
        let _ = SetForegroundWindow(own);
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let (all, films, pics) = (HSTRING::from(format!("{FILMS};{PICTURES}")), HSTRING::from(FILMS), HSTRING::from(PICTURES));
        let spec = |n: PCWSTR, s: &HSTRING| COMDLG_FILTERSPEC { pszName: n, pszSpec: PCWSTR(s.as_ptr()) };
        d.SetFileTypes(&[spec(w!("Videos, GIFs and pictures"), &all), spec(w!("Videos and GIFs"), &films), spec(w!("Pictures"), &pics)])?;
        d.SetTitle(w!("Choose a video, a GIF, or one or more pictures"))?;
        d.SetOptions(d.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)?;
        d.Show(Some(own))?;
        let r = d.GetResults()?;
        let mut v = vec![];
        for i in 0..r.GetCount()? {
            let p = r.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            v.push(p.to_string().unwrap_or_default());
            CoTaskMemFree(Some(p.0 as *const _));
        }
        let _ = DestroyWindow(own);
        Ok(v)
    }
}

unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

pub fn make(files: &[String]) {
    util::say(Say::Progress, "0");
    match prepare(files) {
        Ok(p) => util::say(Say::Wall, &p.to_string_lossy()),
        Err(e) => util::say(Say::Failed, &e),
    };
}

fn is_gif(f: &str) -> bool {
    util::ext(f) == "gif"
}

fn prepare(files: &[String]) -> Res<PathBuf> {
    let first = files.first().ok_or("Nothing was chosen")?;
    film::start().map_err(|e| format!("Windows' video parts are missing: {}", e.message()))?;
    if files.iter().all(|f| kind(f) == Some(Kind::Picture) && !is_gif(f)) {
        return written(&files[0], |out| drift(files, out));
    }
    if files.len() > 1 {
        return Err("Choose one video or GIF, or only pictures".into());
    }
    if is_gif(first) {
        return written(first, |out| gif(first, out));
    }
    if kind(first) != Some(Kind::Video) {
        return Err("Choose a video, a GIF or pictures".into());
    }
    let look = film::look(first).ok();
    if let Some(l) = &look {
        if easy(l) {
            return Ok(first.into());
        }
        if let Ok(p) = written(first, |out| upright(first, l, out)) {
            return Ok(p);
        }
    }
    // Only for films Windows itself can't read, and only if it happens to be there.
    if tools::ffmpeg().is_none() {
        return Err("Windows has no codec for that video. Installing ffmpeg adds it".into());
    }
    let vf = format!("fps={FPS},scale='trunc(min({WIDE},iw)/2)*2':-2:flags=lanczos,format=yuv420p");
    let args: Vec<String> = ["-an", "-sn", "-vf", &vf, "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-refs", "1", "-bf", "0", "-g", "60"].iter().map(|s| s.to_string()).collect();
    ff(&["-i".into(), first.clone()], &fresh(first), &args, None, 0, 1)
}

/// Any graphics chip plays this as it is, and it isn't larger than it needs to be.
fn easy(l: &Look) -> bool {
    l.plain && l.turn == 0 && l.w <= WIDE as u32 && l.fps <= 31.0 && l.w >= 64
}

/// Leaves nothing half-written behind.
fn written(from: &str, f: impl FnOnce(&str) -> Res<()>) -> Res<PathBuf> {
    let out = fresh(from);
    match f(&out.to_string_lossy()) {
        Ok(()) if std::fs::metadata(&out).is_ok_and(|m| m.len() > 0) => Ok(out),
        r => {
            let _ = std::fs::remove_file(&out);
            Err(r.err().unwrap_or_else(|| "The wallpaper couldn't be written".into()))
        }
    }
}

/// The size on screen, once upright.
fn shape(l: &Look) -> (u32, u32) {
    let (w, h) = if l.turn % 180 == 90 { (l.h, l.w) } else { (l.w, l.h) };
    let k = (WIDE as f32 / w as f32).min(1.0);
    let even = |x: u32| ((x as f32 * k / 2.0).round() as u32 * 2).max(64);
    (even(w), even(h))
}

fn upright(file: &str, l: &Look, out: &str) -> Res<()> {
    let (w, h) = shape(l);
    // For a turned film the converter swaps the sides itself. Should one not do so, there would be
    // black bars, so the result is measured.
    for (a, b) in if l.turn % 180 == 90 { vec![(h, w), (w, h)] } else { vec![(w, h)] } {
        let _ = std::fs::remove_file(out);
        shrink(file, l.fps, a, b, out).map_err(|e| e.message())?;
        let is = film::look(out).map_err(|e| e.message())?;
        if (is.w as f32 / is.h as f32 / (w as f32 / h as f32) - 1.0).abs() < 0.03 {
            return Ok(());
        }
    }
    Err("The video couldn't be turned".into())
}

/// Windows' own converter: smaller, 30 pictures a second, upright, without sound.
fn shrink(file: &str, fps: f32, w: u32, h: u32, out: &str) -> Result<()> {
    use windows_future::AsyncActionProgressHandler;
    use windows::Media::MediaProperties::*;
    use windows::Media::Transcoding::MediaTranscoder;
    use windows::Storage::{CreationCollisionOption, StorageFile, StorageFolder};
    let fps = fps.clamp(1.0, FPS as f32);
    let p = MediaEncodingProfile::CreateMp4(VideoEncodingQuality::HD1080p)?;
    p.SetAudio(None)?;
    let v = p.Video()?;
    v.SetWidth(w)?;
    v.SetHeight(h)?;
    v.FrameRate()?.SetNumerator((fps * 1000.0) as u32)?;
    v.FrameRate()?.SetDenominator(1000)?;
    v.SetBitrate(((w * h) as f32 * fps * 0.14).max(800_000.0) as u32)?;
    let out = Path::new(out);
    let src = StorageFile::GetFileFromPathAsync(&HSTRING::from(file))?.join()?;
    let dir = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(out.parent().unwrap_or(out)))?.join()?;
    let dst = dir.CreateFileAsync(&HSTRING::from(out.file_name().unwrap_or_default()), CreationCollisionOption::FailIfExists)?.join()?;
    let r = MediaTranscoder::new()?.PrepareFileTranscodeAsync(&src, &dst, &p)?.join()?;
    if !r.CanTranscode()? {
        return Err(E_FAIL.into());
    }
    let go = r.TranscodeAsync()?;
    let last = std::sync::Mutex::new(std::time::Instant::now());
    go.SetProgress(&AsyncActionProgressHandler::new(move |_, p| {
        let mut l = last.lock().unwrap();
        if l.elapsed().as_millis() > 200 {
            *l = std::time::Instant::now();
            util::say(Say::Progress, &format!("{:.3}", *p / 100.0));
        }
        Ok(())
    }))?;
    go.join()
}

/// Draws the pictures of a GIF one over the other, as it asks for, and keeps its own timing.
fn gif(file: &str, out: &str) -> Res<()> {
    let bad = |e: Error| format!("That GIF couldn't be read: {}", e.message());
    let g = img::Gif::open(file).map_err(bad)?;
    let (gw, gh) = (g.w, g.h);
    // Encoders want even sides of a certain length. The player scales the rest.
    let up = (320.0 / gw.min(gh) as f32).ceil().max(1.0);
    let k = up.min(WIDE as f32 / gw as f32);
    let (w, h) = (((gw as f32 * k) as i32 / 2 * 2).max(64), ((gh as f32 * k) as i32 / 2 * 2).max(64));
    let mut film = Film::new(out, w as u32, h as u32, FPS as u32).map_err(|e| e.message())?;
    let mut canvas = Img { w: gw, h: gh, px: vec![0; (gw * gh) as usize] };
    let mut big = vec![0u32; (w * h) as usize];
    let mut yuv = vec![];
    // One look around a still picture is enough to make a film of it.
    let rounds = if g.count == 1 { 30 } else { 1 };
    for _ in 0..rounds {
        for i in 0..g.count {
            let f = g.frame(i).map_err(bad)?;
            let before = (f.after == 3).then(|| canvas.px.clone());
            f.lay(&mut canvas);
            lay(&mut big, 0, (w, h), &canvas, [0.0, 0.0, 1.0, 1.0], 1.0);
            film::nv12(&big, w as usize, h as usize, &mut yuv);
            film.add(&yuv, f.long).map_err(|e| e.message())?;
            match (f.after, before) {
                (2, _) => f.clear(&mut canvas),
                (3, Some(b)) => canvas.px = b,
                _ => {}
            }
            if i % 8 == 0 {
                util::say(Say::Progress, &format!("{:.3}", i as f32 / g.count as f32));
            }
        }
    }
    film.finish().map_err(|e| e.message())
}

fn fresh(from: &str) -> PathBuf {
    let stem = Path::new(from).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "wallpaper".into());
    util::unique(&folder(), &stem, "mp4")
}

// ---- pictures that drift ----

/// Seconds each picture is there, and how much of that is shared with the next one.
const EACH: f32 = 11.0;
const FADE: f32 = 2.0;
const ALONE: f32 = 18.0;

/// Which pictures show in frame `g`, back to front: index, its own time from 0 to 1, opacity.
/// The film is a ring, so its last frame runs into its first.
fn layers(g: usize, n: usize) -> Vec<(usize, f32, f32)> {
    let t = g as f32 / FPS as f32;
    if n == 1 {
        return vec![(0, t / ALONE, 1.0)];
    }
    let step = EACH - FADE;
    let ring = step * n as f32;
    let mut v: Vec<(usize, f32, f32)> = (0..n)
        .filter_map(|i| {
            let own = (t - i as f32 * step).rem_euclid(ring);
            (own < EACH).then(|| (i, own / EACH, (own / FADE).min(1.0)))
        })
        .collect();
    // The one that came in last lies on top.
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v.iter_mut().for_each(|l| l.2 = l.2 * l.2 * (3.0 - 2.0 * l.2));
    if let Some(l) = v.first_mut() {
        l.2 = 1.0;
    }
    v
}

fn frames(n: usize) -> usize {
    let s = if n == 1 { ALONE } else { (EACH - FADE) * n as f32 };
    (s * FPS as f32).round() as usize
}

/// The part of a picture that is seen: left, top and size, as shares of the whole.
fn window(i: usize, t: f32, im: (i32, i32), out: (i32, i32)) -> [f32; 4] {
    let turn = std::f32::consts::TAU * t;
    // Never closer than 6 % to the edge, so there is always room to move.
    let zoom = 1.11 - 0.05 * turn.cos();
    let (iw, ih, ow, oh) = (im.0 as f32, im.1 as f32, out.0 as f32, out.1 as f32);
    let k = (iw / ow).min(ih / oh) / zoom;
    let (w, h) = (ow * k / iw, oh * k / ih);
    let (dx, dy) = [(1.0, 0.4), (-0.8, 0.7), (0.5, -1.0), (-1.0, -0.4)][i % 4];
    let s = turn.sin() * 0.42;
    [(1.0 - w) * (0.5 + s * dx), (1.0 - h) * (0.5 + s * dy), w, h]
}

/// Draws one layer into a band of rows, with sub-pixel positions so slow movement stays smooth.
fn lay(band: &mut [u32], y0: usize, out: (i32, i32), im: &Img, v: [f32; 4], alpha: f32) {
    let (ow, oh) = (out.0 as usize, out.1 as f32);
    let (iw, ih) = (im.w as f32, im.h as f32);
    let a = (alpha * 256.0) as u32;
    let sx = v[2] * iw / ow as f32;
    for (j, row) in band.chunks_exact_mut(ow).enumerate() {
        let y = ((v[1] + v[3] * ((y0 + j) as f32 + 0.5) / oh) * ih - 0.5).clamp(0.0, ih - 1.001);
        let (iy, fy) = (y as usize, ((y.fract()) * 256.0) as u32);
        let r0 = &im.px[iy * im.w as usize..][..im.w as usize];
        let r1 = &im.px[(iy + 1).min(im.h as usize - 1) * im.w as usize..][..im.w as usize];
        let mut x = v[0] * iw + sx * 0.5 - 0.5;
        for p in row {
            let c = x.clamp(0.0, iw - 1.001);
            let (ix, fx) = (c as usize, (c.fract() * 256.0) as u32);
            // Two colours at a time in one number: red with blue, and green on its own.
            let mixp = |p: u32, q: u32, f: u32| {
                let rb = ((p & 0xff00ff) * (256 - f) + (q & 0xff00ff) * f) >> 8 & 0xff00ff;
                let g = ((p & 0xff00) * (256 - f) + (q & 0xff00) * f) >> 8 & 0xff00;
                rb | g
            };
            let c = mixp(mixp(r0[ix], r0[ix + 1], fx), mixp(r1[ix], r1[ix + 1], fx), fy);
            *p = if a >= 256 { c } else { mixp(*p, c, a) };
            x += sx;
        }
    }
}

/// Makes a seamless film out of still pictures.
fn drift(files: &[String], out: &str) -> Res<()> {
    let files = &files[..files.len().min(24)];
    let n = files.len();
    let (mon, _) = crate::overlay::monitor_at_cursor();
    let (sw, sh) = ((mon.right - mon.left).max(640), (mon.bottom - mon.top).max(360));
    let w = sw.min(WIDE) & !1;
    let h = ((w as i64 * sh as i64 / sw as i64) as i32) & !1;
    let mut film = Film::new(out, w as u32, h as u32, FPS as u32).map_err(|e| e.message())?;
    let mut have: Vec<(usize, Img)> = vec![];
    let mut px = vec![0u32; (w * h) as usize];
    let mut yuv = vec![];
    let all = frames(n);
    // Half the processors at most; the other half stays free for whoever is working.
    let hands = std::thread::available_parallelism().map_or(2, |p| p.get() / 2).clamp(1, 6);
    let rows = (h as usize).div_ceil(hands);
    for g in 0..all {
        let ls = layers(g, n);
        have.retain(|x| ls.iter().any(|l| l.0 == x.0));
        for l in &ls {
            if !have.iter().any(|x| x.0 == l.0) {
                // A little larger than the film, so zooming in stays sharp.
                let i = img::load(&files[l.0], img::Fit::Cover((w as f32 * 1.16) as u32, (h as f32 * 1.16) as u32)).map_err(|_| format!("{} couldn't be read", util::file_name(&files[l.0])))?;
                have.push((l.0, i));
            }
        }
        std::thread::scope(|s| {
            for (k, band) in px.chunks_mut(rows * w as usize).enumerate() {
                let (ls, have) = (&ls, &have);
                s.spawn(move || {
                    for (i, t, a) in ls {
                        let im = &have.iter().find(|x| x.0 == *i).unwrap().1;
                        lay(band, k * rows, (w, h), im, window(*i, *t, (im.w, im.h), (w, h)), *a);
                    }
                });
            }
        });
        film::nv12(&px, w as usize, h as usize, &mut yuv);
        film.add(&yuv, 10_000_000 / FPS as i64).map_err(|e| e.message())?;
        if g % 15 == 0 {
            util::say(Say::Progress, &format!("{:.3}", g as f32 / all as f32));
        }
    }
    film.finish().map_err(|e| e.message())
}

// ---- playing it ----

/// What the window thread and the playing thread tell each other.
struct Link {
    play: AtomicBool,
    quit: AtomicBool,
    wake: isize,
}

impl Link {
    fn wake(&self) {
        unsafe {
            let _ = SetEvent(HANDLE(self.wake as *mut _));
        }
    }
}

#[cfg(feature = "dev")]
static SEEN: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

/// One screen's share of the picture.
struct View {
    chain: IDXGISwapChain1,
    vp: ID3D11VideoProcessor,
    en: ID3D11VideoProcessorEnumerator,
    out: ID3D11VideoProcessorOutputView,
}

struct Player {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vd: ID3D11VideoDevice,
    vc: ID3D11VideoContext,
    reader: IMFSourceReader,
    /// Size of the visible film.
    size: (u32, u32),
    views: Vec<View>,
    /// For pictures that were decoded by the processor.
    copy: Option<ID3D11Texture2D>,
}

impl Player {
    unsafe fn new(file: &str, screens: &[(isize, i32, i32)]) -> Result<Player> {
        let create: unsafe extern "system" fn(*mut c_void, i32, isize, u32, *const u32, u32, u32, *mut *mut c_void, *mut u32, *mut *mut c_void) -> HRESULT = film::sym(w!("d3d11.dll"), s!("D3D11CreateDevice"))?;
        let (mut d, mut c) = (std::ptr::null_mut(), std::ptr::null_mut());
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT.0 | D3D11_CREATE_DEVICE_VIDEO_SUPPORT.0;
        create(std::ptr::null_mut(), 1, 0, flags, std::ptr::null(), 0, D3D11_SDK_VERSION, &mut d, std::ptr::null_mut(), &mut c).ok()?;
        let (dev, ctx) = (ID3D11Device::from_raw(d), ID3D11DeviceContext::from_raw(c));
        // The decoder draws from its own threads.
        let _ = dev.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let make: unsafe extern "system" fn(*mut u32, *mut *mut c_void) -> HRESULT = film::sym(w!("mfplat.dll"), s!("MFCreateDXGIDeviceManager"))?;
        let (mut token, mut m) = (0, std::ptr::null_mut());
        make(&mut token, &mut m).ok()?;
        let m = IMFDXGIDeviceManager::from_raw(m);
        m.ResetDevice(&dev, token)?;
        let a = film::attributes()?;
        a.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &m)?;
        // Hand pictures over one at a time instead of keeping several ready.
        a.SetUINT32(&MF_LOW_LATENCY, 1)?;
        #[cfg(feature = "dev")]
        if util::data_dir().join("wall-processor").exists() {
            a.SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 1)?;
        }
        let reader = film::reader(file, &a)?;
        reader.SetCurrentMediaType(film::VIDEO, None, &film::video_type(&MFVideoFormat_NV12)?)?;
        let mut p = Player { vd: dev.cast()?, vc: ctx.cast()?, dev, ctx, reader, size: (0, 0), views: vec![], copy: None };
        p.fit(screens)?;
        Ok(p)
    }

    /// Works out what part of the film each screen shows. Runs again if the film changes its size.
    unsafe fn fit(&mut self, screens: &[(isize, i32, i32)]) -> Result<()> {
        let t = self.reader.GetCurrentMediaType(film::VIDEO)?;
        let size = film::size(&t)?;
        if size.0 == 0 || size.1 == 0 {
            return Err(E_FAIL.into());
        }
        if self.size == size && !self.views.is_empty() {
            return Ok(());
        }
        self.size = size;
        self.copy = None;
        let hd = t.GetUINT32(&MF_MT_YUV_MATRIX).map_or(size.1 >= 720, |m| m == MFVideoTransferMatrix_BT709.0 as u32);
        let full_range = t.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).is_ok_and(|r| r == MFNominalRange_0_255.0 as u32);
        let dx: IDXGIDevice1 = self.dev.cast()?;
        dx.SetMaximumFrameLatency(1)?;
        let factory: IDXGIFactory2 = dx.GetAdapter()?.GetParent()?;
        let old = std::mem::take(&mut self.views);
        for (i, (h, sw, sh)) in screens.iter().enumerate() {
            let [l, t, r, b] = cover(size.0 as f32 / size.1 as f32, *sw as f32 / *sh as f32);
            let part = RECT { left: (l * size.0 as f32) as i32, top: (t * size.1 as f32) as i32, right: (r * size.0 as f32).round() as i32, bottom: (b * size.1 as f32).round() as i32 };
            // Never more pixels than the film has: the desktop stretches them for free.
            let (w, hh) = (((part.right - part.left) as u32).clamp(8, *sw as u32), ((part.bottom - part.top) as u32).clamp(8, *sh as u32));
            let chain = match old.get(i) {
                // A window can only ever have one of these.
                Some(v) => v.chain.clone(),
                None => factory.CreateSwapChainForHwnd(&self.dev, HWND(*h as *mut _), &DXGI_SWAP_CHAIN_DESC1 { Width: w, Height: hh, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2, Scaling: DXGI_SCALING_STRETCH, SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD, AlphaMode: DXGI_ALPHA_MODE_IGNORE, ..Default::default() }, None, None)?,
            };
            let made = chain.GetDesc1()?;
            let rate = DXGI_RATIONAL { Numerator: 30, Denominator: 1 };
            let en = self.vd.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC { InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, InputFrameRate: rate, InputWidth: size.0, InputHeight: size.1, OutputFrameRate: rate, OutputWidth: made.Width, OutputHeight: made.Height, Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED })?;
            let vp = self.vd.CreateVideoProcessor(&en, 0)?;
            let back: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut out = None;
            self.vd.CreateVideoProcessorOutputView(&back, &en, &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() }, Some(&mut out))?;
            // Bit 2: BT.709 instead of 601. Bits 4 and 5: 1 is 16 to 235, 2 is 0 to 255.
            self.vc.VideoProcessorSetStreamColorSpace(&vp, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: if hd { 4 } else { 0 } | if full_range { 0x20 } else { 0x10 } });
            self.vc.VideoProcessorSetOutputColorSpace(&vp, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0x20 });
            // No sharpening or other "improvements" from the driver.
            self.vc.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            self.vc.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&part));
            self.views.push(View { chain, vp, en, out: out.ok_or(E_FAIL)? });
        }
        Ok(())
    }

    /// The picture as a texture on the graphics card, and its place in a set of them.
    unsafe fn texture(&mut self, s: &IMFSample) -> Result<(ID3D11Texture2D, u32)> {
        let b = s.GetBufferByIndex(0)?;
        if let Ok(d) = b.cast::<IMFDXGIBuffer>() {
            let mut p = std::ptr::null_mut();
            d.GetResource(&ID3D11Texture2D::IID, &mut p)?;
            return Ok((ID3D11Texture2D::from_raw(p), d.GetSubresourceIndex()?));
        }
        let full = self.reader.GetCurrentMediaType(film::VIDEO)?.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (w, h) = ((full >> 32) as u32, full as u32);
        if self.copy.is_none() {
            self.dev.CreateTexture2D(&D3D11_TEXTURE2D_DESC { Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_DECODER.0 as u32, ..Default::default() }, None, Some(&mut self.copy))?;
        }
        let t = self.copy.clone().ok_or(E_FAIL)?;
        let b = s.ConvertToContiguousBuffer()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0);
        b.Lock(&mut p, None, Some(&mut len))?;
        // Contiguous NV12: the rows of brightness, then half as many of colour.
        if len as usize >= (w * h * 3 / 2) as usize {
            self.ctx.UpdateSubresource(&t, 0, None, p as *const _, w, 0);
        }
        b.Unlock()?;
        Ok((t, 0))
    }

    unsafe fn show(&mut self, s: &IMFSample) -> Result<()> {
        let (tex, slice) = self.texture(s)?;
        for (i, v) in self.views.iter().enumerate() {
            let mut iv = None;
            self.vd.CreateVideoProcessorInputView(&tex, &v.en, &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { FourCC: 0, ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: slice } } }, Some(&mut iv))?;
            let mut st = [D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(iv), ..Default::default() }];
            let r = self.vc.VideoProcessorBlt(&v.vp, &v.out, 0, &st);
            ManuallyDrop::drop(&mut st[0].pInputSurface);
            r?;
            // Only the first screen waits for its refresh, or two would halve the speed.
            v.chain.Present((i == 0) as u32, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

/// Decodes a picture, waits for its moment, shows it, and lets go of it again.
unsafe fn run(file: &str, screens: &[(isize, i32, i32)], link: &Link, ctl: isize) -> Result<()> {
    CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    let mut p = Player::new(file, screens)?;
    let wake = HANDLE(link.wake as *mut _);
    // Ordinary timers are up to 15 ms late, which would show as judder.
    let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)?;
    let mut zero = Instant::now();
    let (mut shown, mut last, mut empty) = (0u32, 0i64, 0);
    let step = |a: i64| Duration::from_nanos(a.max(0) as u64 * 100);
    while !link.quit.load(Relaxed) {
        let (mut flags, mut at, mut s) = (0u32, 0i64, None);
        p.reader.ReadSample(film::VIDEO, 0, None, Some(&mut flags), Some(&mut at), Some(&mut s))?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err(E_FAIL.into());
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            p.fit(screens)?;
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            empty += 1;
            if empty > 3 {
                return Err(E_FAIL.into());
            }
            // The first picture follows the last one as if it were the next.
            p.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64))?;
            zero += step(last + 333_333);
            last = 0;
            continue;
        }
        let Some(s) = s else { continue };
        empty = 0;
        if shown == 0 {
            zero = Instant::now() - step(at);
        }
        loop {
            if link.quit.load(Relaxed) {
                return Ok(());
            }
            if !link.play.load(Relaxed) && shown > 0 {
                #[cfg(feature = "dev")]
                SEEN[2].store(1, Relaxed);
                crate::sys::trim();
                WaitForSingleObject(wake, INFINITE);
                zero = Instant::now() - step(at);
                continue;
            }
            let due = zero + step(at);
            let now = Instant::now();
            if due <= now {
                // Far behind, after sleep for instance: go on from here instead of racing.
                if now - due > Duration::from_millis(250) {
                    zero = now - step(at);
                }
                break;
            }
            SetWaitableTimer(timer, &-(((due - now).as_nanos() / 100) as i64), 0, None, None, false)?;
            WaitForMultipleObjects(&[wake, timer], false, INFINITE);
        }
        p.show(&s)?;
        last = at;
        shown = shown.wrapping_add(1).max(1);
        #[cfg(feature = "dev")]
        {
            SEEN[0].store((at / 10_000) as u32, Relaxed);
            SEEN[1].store(shown, Relaxed);
            SEEN[2].store(0, Relaxed);
            SEEN[3].store(p.size.0 << 16 | p.size.1, Relaxed);
        }
        match shown {
            1 => drop(PostMessageW(Some(HWND(ctl as *mut _)), WM_SHOWN, WPARAM(0), LPARAM(0))),
            // Starting a graphics driver needs far more memory than playing does.
            45 | 400 => crate::sys::trim(),
            _ => {}
        }
    }
    Ok(())
}

struct Wall {
    file: String,
    ctl: HWND,
    screens: Vec<(HWND, RECT)>,
    link: Arc<Link>,
    thread: Option<std::thread::JoinHandle<()>>,
    born: Instant,
    locked: bool,
    dark: bool,
    lonely: u32,
    tray: u32,
}

impl Wall {
    fn end(&mut self) {
        self.link.quit.store(true, Relaxed);
        self.link.wake();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        for s in self.screens.drain(..) {
            unsafe {
                let _ = DestroyWindow(s.0);
            }
        }
    }

    /// Once a second: play what can be seen, rest otherwise.
    unsafe fn look(&mut self) {
        self.lonely = if util::main_window().is_some() { 0 } else { self.lonely + 1 };
        if self.lonely > 4 || self.screens.iter().any(|s| !IsWindow(Some(s.0)).as_bool()) {
            // The notch is gone, or Explorer restarted and took our windows with it.
            if self.lonely <= 4 {
                again(&self.file);
            }
            let _ = DestroyWindow(self.ctl);
            return;
        }
        let rest = self.locked || self.dark || saver();
        let hid = |m: &RECT, v: &[RECT]| v.iter().any(|r| r.left <= m.left + 8 && r.top <= m.top + 8 && r.right >= m.right - 8 && r.bottom >= m.bottom - 120);
        #[allow(unused_mut)]
        let mut play = !rest && {
            let v = big_windows();
            self.screens.iter().any(|s| !hid(&s.1, &v))
        };
        // Lets a test measure playback while other windows are open. Never in a release.
        #[cfg(feature = "dev")]
        {
            play |= util::data_dir().join("wall-always").exists();
        }
        if self.link.play.swap(play, Relaxed) != play {
            self.link.wake();
        }
    }
}

const WM_SHOWN: u32 = WM_APP + 1;
const WM_FAILED: u32 = WM_APP + 2;
const T_LOOK: usize = 1;
const T_AGAIN: usize = 2;

/// Where a wallpaper belongs: its parent, and the window it lies directly beneath, if any.
unsafe fn host() -> Option<(HWND, Option<HWND>)> {
    let pm = FindWindowW(w!("Progman"), None).ok()?;
    // Asks the desktop to split its icons from its picture.
    let mut r = 0;
    SendMessageTimeoutW(pm, 0x052C, WPARAM(0xD), LPARAM(1), SMTO_NORMAL, 1000, Some(&mut r));
    if let Ok(icons) = FindWindowExW(Some(pm), None, w!("SHELLDLL_DefView"), None) {
        // Since 24H2 both live inside the same window, icons above, picture below.
        return Some((pm, Some(icons)));
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        if FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), None).is_ok() {
            if let Ok(w) = FindWindowExW(None, Some(h), w!("WorkerW"), None) {
                *(l.0 as *mut HWND) = w;
            }
        }
        true.into()
    }
    let mut w = HWND::default();
    let _ = EnumWindows(Some(each), LPARAM(&mut w as *mut _ as isize));
    Some((if w.is_invalid() { pm } else { w }, None))
}

fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn each(_: HMONITOR, _: HDC, r: *mut RECT, l: LPARAM) -> BOOL {
        (*(l.0 as *mut Vec<RECT>)).push(*r);
        true.into()
    }
    let mut v: Vec<RECT> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// The part of the film to show, as shares of its width and height.
fn cover(film: f32, screen: f32) -> [f32; 4] {
    if film > screen {
        let k = screen / film;
        [(1.0 - k) / 2.0, 0.0, (1.0 + k) / 2.0, 1.0]
    } else {
        let k = film / screen;
        [0.0, (1.0 - k) / 2.0, 1.0, (1.0 + k) / 2.0]
    }
}

fn saver() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.SystemStatusFlag == 1
}

/// Windows large enough to hide a desktop. Only solid ones count: many tools lay an
/// invisible sheet over the whole screen.
fn big_windows() -> Vec<RECT> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || ex & (WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOREDIRECTIONBITMAP.0) != 0 && !IsZoomed(h).as_bool() {
            return true.into();
        }
        if ex & WS_EX_LAYERED.0 != 0 {
            let (mut a, mut f) = (255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            if GetLayeredWindowAttributes(h, None, Some(&mut a), Some(&mut f)).is_err() || (f & LWA_ALPHA == LWA_ALPHA && a < 250) {
                return true.into();
            }
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        let mut c = [0u16; 24];
        let n = GetClassNameW(h, &mut c).max(0) as usize;
        let mut r = RECT::default();
        if cloaked == 0 && !["Progman", "WorkerW"].contains(&String::from_utf16_lossy(&c[..n]).as_str()) && DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32).is_ok() {
            (*(l.0 as *mut Vec<RECT>)).push(r);
        }
        true.into()
    }
    let mut v: Vec<RECT> = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn again(file: &str) {
    util::helper(&["--wall-play", file]);
}

pub fn running() -> Option<HWND> {
    unsafe { FindWindowW(CLASS, None).ok() }
}

/// Ends the player, if there is one, and waits for it to be gone.
pub fn stop() {
    if let Some(h) = running() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn play(file: &str) -> Result<()> {
    for _ in 0..40 {
        if running().is_none() {
            break;
        }
        stop();
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    let r = unsafe { stage(file) };
    if let Err(e) = &r {
        util::say(Say::Wall, "");
        util::say(Say::Failed, &format!("The wallpaper couldn't be played: {}", e.message()));
    }
    r
}

unsafe fn stage(file: &str) -> Result<()> {
    film::start()?;
    let inst = GetModuleHandleW(None)?;
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: CLASS, ..Default::default() });
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: inst.into(), lpszClassName: w!("NotchWallScreen"), ..Default::default() });
    let ctl = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, w!("Notch wallpaper"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst.into()), None)?;
    let (parent, icons) = host().ok_or_else(Error::from_thread)?;
    let mut screens = vec![];
    for m in monitors() {
        let mut at = [POINT { x: m.left, y: m.top }];
        MapWindowPoints(None, Some(parent), &mut at);
        let (w, h) = (m.right - m.left, m.bottom - m.top);
        let ex = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | if icons.is_some() { WS_EX_LAYERED } else { WINDOW_EX_STYLE(0) };
        let hwnd = CreateWindowExW(ex, w!("NotchWallScreen"), w!(""), WS_CHILD, at[0].x, at[0].y, w, h, Some(parent), None, Some(inst.into()), None)?;
        if icons.is_some() {
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
        }
        SetWindowPos(hwnd, icons, at[0].x, at[0].y, w, h, SWP_NOACTIVATE)?;
        screens.push((hwnd, m));
    }
    let link = Arc::new(Link { play: AtomicBool::new(true), quit: AtomicBool::new(false), wake: CreateEventW(None, false, false, None)?.0 as isize });
    let mut wall = Box::new(Wall { file: file.into(), ctl, screens, link: link.clone(), thread: None, born: Instant::now(), locked: false, dark: false, lonely: 0, tray: RegisterWindowMessageW(w!("TaskbarCreated")) });
    // The windows belong to the desktop, so their thread must never be kept waiting by a decoder.
    let (f, c) = (file.to_string(), ctl.0 as isize);
    let list: Vec<(isize, i32, i32)> = wall.screens.iter().map(|s| (s.0 .0 as isize, s.1.right - s.1.left, s.1.bottom - s.1.top)).collect();
    wall.thread = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
        if let Err(e) = run(&f, &list, &link, c) {
            let _ = PostMessageW(Some(HWND(c as *mut _)), WM_FAILED, WPARAM(e.code().0 as u32 as usize), LPARAM(0));
        }
    }).ok();
    SetWindowLongPtrW(ctl, GWLP_USERDATA, &mut *wall as *mut _ as isize);
    if let Ok(f) = film::sym::<unsafe extern "system" fn(HWND, u32) -> i32>(w!("wtsapi32.dll"), s!("WTSRegisterSessionNotification")) {
        f(ctl, 0);
    }
    let _ = RegisterPowerSettingNotification(HANDLE(ctl.0), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
    SetCoalescableTimer(Some(ctl), T_LOOK, 1000, None, 250);
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() {
        DispatchMessageW(&m);
    }
    Ok(())
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Wall;
    if p.is_null() {
        return DefWindowProcW(h, m, w, l);
    }
    let a = &mut *p;
    match m {
        WM_TIMER if w.0 == T_LOOK => a.look(),
        WM_TIMER if w.0 == T_AGAIN => {
            let _ = KillTimer(Some(h), T_AGAIN);
            again(&a.file);
        }
        // Screens were added, removed or resized. Wait for the last of several such messages.
        WM_DISPLAYCHANGE => {
            SetTimer(Some(h), T_AGAIN, 1500, None);
        }
        WM_WTSSESSION_CHANGE if w.0 == 7 || w.0 == 8 => {
            a.locked = w.0 == 7;
            a.look();
        }
        WM_POWERBROADCAST if w.0 as u32 == PBT_POWERSETTINGCHANGE && l.0 != 0 => {
            let s = &*(l.0 as *const POWERBROADCAST_SETTING);
            if s.PowerSetting == GUID_CONSOLE_DISPLAY_STATE {
                a.dark = s.Data[0] == 0;
                a.look();
            }
            return LRESULT(1);
        }
        // The first picture is ready, so nothing black is ever seen.
        WM_SHOWN => {
            for s in &a.screens {
                let _ = ShowWindow(s.0, SW_SHOWNA);
            }
        }
        WM_FAILED => {
            // A graphics driver that restarts takes everything with it. Once things have run, just start over.
            if a.born.elapsed().as_secs() > 10 {
                SetTimer(Some(h), T_AGAIN, 2000, None);
            } else {
                util::say(Say::Wall, "");
                util::say(Say::Failed, "Windows can't play that video as a wallpaper");
                let _ = DestroyWindow(h);
            }
        }
        #[cfg(feature = "dev")]
        WM_APP => {
            let g = |i: usize| SEEN[i].load(Relaxed);
            let mut s = String::new();
            for x in &a.screens {
                let (mut r, mut c) = (RECT::default(), [0u16; 32]);
                let _ = GetWindowRect(x.0, &mut r);
                let n = GetClassNameW(GetWindow(x.0, GW_HWNDPREV).unwrap_or_default(), &mut c).max(0) as usize;
                s += &format!("time={:.2} paused={} shown={} film={}x{} rect={},{},{},{} visible={} above={}\n", g(0) as f32 / 1000.0, g(2) == 1, g(1), g(3) >> 16, g(3) & 0xffff, r.left, r.top, r.right, r.bottom, IsWindowVisible(x.0).as_bool(), String::from_utf16_lossy(&c[..n]));
            }
            let _ = std::fs::write(util::data_dir().join("wall-state.txt"), s);
        }
        WM_CLOSE => {
            let _ = DestroyWindow(h);
        }
        WM_DESTROY => {
            a.end();
            PostQuitMessage(0);
        }
        m if m == a.tray && m != 0 => {
            // Explorer is back: start over inside the new desktop.
            SetTimer(Some(h), T_AGAIN, 1500, None);
        }
        _ => return DefWindowProcW(h, m, w, l),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_plays_as_it_is() {
        let l = Look { w: 1920, h: 1080, fps: 29.97, secs: 12.0, turn: 0, plain: true };
        assert!(easy(&l));
        assert!(!easy(&Look { fps: 60.0, ..l }) && !easy(&Look { w: 3840, ..l }) && !easy(&Look { turn: 180, ..l }) && !easy(&Look { plain: false, ..l }));
    }

    #[test]
    fn upright_sizes() {
        let l = Look { w: 3840, h: 2160, fps: 30.0, secs: 5.0, turn: 0, plain: true };
        assert_eq!(shape(&l), (1920, 1080));
        assert_eq!(shape(&Look { turn: 180, ..l }), (1920, 1080));
        assert_eq!(shape(&Look { turn: 90, ..l }), (1920, 3414));
        assert_eq!(shape(&Look { turn: 270, w: 1920, h: 1080, ..l }), (1080, 1920));
    }

    #[test]
    fn the_film_is_a_ring() {
        for n in [1usize, 2, 3, 7] {
            let all = frames(n);
            for g in 0..all {
                let l = layers(g, n);
                assert!(!l.is_empty() && l.len() <= 2 && l[0].2 == 1.0, "{n} {g} {l:?}");
            }
            // One step across the seam changes no more than any other step.
            let at = |g: usize| layers(g, n).iter().map(|l| (l.0, window(l.0, l.1, (3000, 2000), (1920, 1200)), l.2)).collect::<Vec<_>>();
            let (a, b) = (at(all - 1), at(0));
            assert_eq!(a.last().unwrap().0, if n == 1 { 0 } else { n - 1 });
            let same = a.iter().find(|x| x.0 == a.last().unwrap().0).unwrap();
            let next = b.iter().find(|x| x.0 == same.0).unwrap();
            assert!(same.1.iter().zip(next.1).all(|(p, q)| (p - q).abs() < 0.002), "{n}");
        }
    }

    #[test]
    fn the_view_stays_inside_the_picture() {
        for im in [(3000, 2000), (1000, 4000), (5000, 900)] {
            for k in 0..200 {
                for i in 0..4 {
                    let [x, y, w, h] = window(i, k as f32 / 200.0, im, (1920, 1200));
                    assert!(x >= 0.0 && y >= 0.0 && x + w <= 1.0001 && y + h <= 1.0001);
                    let shape = (w * im.0 as f32) / (h * im.1 as f32);
                    assert!((shape - 1.6).abs() < 0.01);
                }
            }
        }
    }

    #[test]
    fn fills_without_stretching() {
        assert_eq!(cover(2.0, 1.0), [0.25, 0.0, 0.75, 1.0]);
        assert_eq!(cover(1.0, 2.0), [0.0, 0.25, 1.0, 0.75]);
        assert_eq!(cover(1.6, 1.6), [0.0, 0.0, 1.0, 1.0]);
    }
}
