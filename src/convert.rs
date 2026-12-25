//! File converter. Pictures and PDFs use Windows itself, documents use Office when it is
//! installed, sound and video use ffmpeg when present and Windows' own encoder otherwise.
//! Always writes a new file beside the original and never replaces anything.

use crate::gfx::Img;
use crate::util::{self, ext, Say};
use crate::{img, tools};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::DISPID_PROPERTYPUT;
use windows::Win32::System::Variant::VARIANT;

type Res<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Picture,
    Sound,
    Video,
    Doc,
    Sheet,
    Slides,
    Pdf,
}

pub fn kind(path: &str) -> Option<Kind> {
    Some(match ext(path).as_str() {
        "png" | "jpg" | "jpeg" | "jfif" | "bmp" | "gif" | "tif" | "tiff" | "webp" | "heic" | "heif" | "avif" | "ico" | "jxr" | "dng" | "cr2" | "nef" | "arw" => Kind::Picture,
        "mp3" | "m4a" | "wav" | "flac" | "wma" | "aac" | "ogg" | "opus" | "aiff" | "aif" | "amr" => Kind::Sound,
        "mp4" | "mov" | "mkv" | "avi" | "wmv" | "webm" | "m4v" | "3gp" | "mts" | "m2ts" | "mpg" | "mpeg" | "flv" | "ts" => Kind::Video,
        "docx" | "doc" | "docm" | "rtf" | "odt" | "txt" | "htm" | "html" => Kind::Doc,
        "xlsx" | "xls" | "xlsm" | "xlsb" | "ods" | "csv" => Kind::Sheet,
        "pptx" | "ppt" | "pptm" | "ppsx" | "odp" => Kind::Slides,
        "pdf" => Kind::Pdf,
        _ => return None,
    })
}

/// What can be made from these files. All of them must be the same kind; ZIP always works.
pub fn offers(files: &[String], ff: bool, office: bool) -> Vec<&'static str> {
    let first = files.first().and_then(|f| kind(f));
    let k = first.filter(|k| files.iter().all(|f| kind(f) == Some(*k)));
    let mut v: Vec<&str> = match k {
        Some(Kind::Picture) if ff => vec!["PNG", "JPG", "WEBP", "PDF", "ICO", "GIF", "BMP", "TIFF", "Smaller"],
        Some(Kind::Picture) => vec!["PNG", "JPG", "PDF", "ICO", "GIF", "BMP", "TIFF", "Smaller"],
        Some(Kind::Sound) if ff => vec!["MP3", "M4A", "WAV", "FLAC", "OGG", "OPUS"],
        Some(Kind::Sound) => vec!["MP3", "M4A", "WAV", "FLAC"],
        Some(Kind::Video) if ff => vec!["MP4", "MP3", "GIF", "MOV", "MKV", "WEBM", "WAV", "Smaller"],
        Some(Kind::Video) => vec!["MP4", "MP3", "WAV", "Smaller"],
        Some(Kind::Doc) if office => vec!["PDF", "DOCX", "TXT", "RTF"],
        Some(Kind::Sheet) if office => vec!["PDF", "XLSX", "CSV"],
        Some(Kind::Slides) if office => vec!["PDF", "PPTX", "PNG", "JPG"],
        Some(Kind::Pdf) if office => vec!["PNG", "JPG", "DOCX", "TXT"],
        Some(Kind::Pdf) => vec!["PNG", "JPG"],
        _ => vec![],
    };
    let same = |f: &String, to: &str| {
        let e = ext(f).to_uppercase();
        e == to || (to == "JPG" && (e == "JPEG" || e == "JFIF")) || (to == "TIFF" && e == "TIF")
    };
    v.retain(|to| !files.iter().all(|f| same(f, to)));
    if !files.is_empty() {
        v.push("ZIP");
    }
    let one = files.len() == 1;
    if (k == Some(Kind::Picture) && (one || files.iter().all(|f| ext(f) != "gif"))) || (k == Some(Kind::Video) && one) {
        v.push("Wallpaper");
    }
    v
}

pub fn has_office() -> bool {
    unsafe { CLSIDFromProgID(w!("Word.Application")).is_ok() }
}

fn split(p: &str) -> (PathBuf, String) {
    let p = Path::new(p);
    (p.parent().unwrap_or(Path::new(".")).to_path_buf(), p.file_stem().unwrap_or_default().to_string_lossy().into_owned())
}

/// Runs in the helper process.
pub fn run(to: &str, files: &[String]) {
    let mut done: Vec<String> = vec![];
    let mut keep = |p: PathBuf| done.push(p.to_string_lossy().into_owned());
    let made: Res<()> = match to {
        "ZIP" => zip(files).map(&mut keep),
        "PDF" if files.iter().all(|f| kind(f) == Some(Kind::Picture)) => pictures_pdf(files).map(&mut keep),
        _ => files.iter().enumerate().try_for_each(|(i, f)| {
            progress(i as f32 / files.len() as f32);
            one(to, f, i, files.len()).map(&mut keep)
        }),
    };
    // What worked is kept even if a later file didn't. A path can't contain "|".
    if !done.is_empty() {
        util::say(Say::Converted, &done.join("|"));
    }
    if let Err(e) = made {
        util::say(Say::Failed, &e);
    }
}

fn progress(f: f32) {
    util::say(Say::Progress, &format!("{f:.3}"));
}

fn one(to: &str, f: &str, i: usize, n: usize) -> Res<PathBuf> {
    let k = kind(f).ok_or("That kind of file can't be converted")?;
    let (dir, stem) = split(f);
    let e = to.to_lowercase();
    match (k, to) {
        (Kind::Picture, "WEBP") => ffmpeg(f, &util::unique(&dir, &stem, "webp"), &["-frames:v", "1", "-quality", "86"], i, n),
        (Kind::Picture, "ICO") => icon(f, &util::unique(&dir, &stem, "ico")),
        (Kind::Picture, "Smaller") => {
            let mut im = open(f, img::Fit::Inside(2048, 2048))?;
            img::flatten(&mut im);
            let p = util::unique(&dir, &format!("{stem} small"), "jpg");
            save(&p, &im, "jpg", 0.78)
        }
        (Kind::Picture, _) => {
            let mut im = open(f, img::Fit::Full)?;
            if e == "jpg" || e == "bmp" {
                img::flatten(&mut im);
            }
            save(&util::unique(&dir, &stem, &e), &im, &e, 0.93)
        }
        (Kind::Sound | Kind::Video, _) => av(k, to, f, &dir, &stem, i, n),
        (Kind::Pdf, "PNG" | "JPG") => pdf_pages(f, &dir, &stem, &e),
        _ => office(k, f, &dir, &stem, &e),
    }
}

fn open(f: &str, fit: img::Fit) -> Res<Img> {
    img::load(f, fit).map_err(|_| format!("Windows can't read {}", util::file_name(f)))
}

fn save(p: &Path, im: &Img, e: &str, q: f32) -> Res<PathBuf> {
    img::save(&p.to_string_lossy(), im, e, q).map_err(|er| {
        let _ = std::fs::remove_file(p);
        format!("Couldn't write the {} file: {}", e.to_uppercase(), er.message())
    })?;
    Ok(p.into())
}

/// An icon with every size Windows asks for, each stored as PNG.
fn icon(f: &str, p: &Path) -> Res<PathBuf> {
    let src = open(f, img::Fit::Square(256))?;
    let big = img::encode(&src, "png", 1.0).map_err(|e| e.message())?;
    let mut parts = vec![(256u32, big.clone())];
    for s in [128, 64, 48, 32, 16] {
        let im = img::from_bytes(&big, img::Fit::Square(s)).map_err(|e| e.message())?;
        parts.push((s, img::encode(&im, "png", 1.0).map_err(|e| e.message())?));
    }
    let mut b = vec![0, 0, 1, 0, parts.len() as u8, 0];
    let mut off = 6 + 16 * parts.len();
    for (s, d) in &parts {
        b.extend_from_slice(&[*s as u8, *s as u8, 0, 0, 1, 0, 32, 0]);
        b.extend_from_slice(&(d.len() as u32).to_le_bytes());
        b.extend_from_slice(&(off as u32).to_le_bytes());
        off += d.len();
    }
    parts.iter().for_each(|(_, d)| b.extend_from_slice(d));
    std::fs::write(p, b).map_err(|e| e.to_string())?;
    Ok(p.into())
}

/// One JPEG per page.
pub fn write_pdf(pages: &[(i32, i32, Vec<u8>)]) -> Vec<u8> {
    let mut b = b"%PDF-1.4\n".to_vec();
    let mut at = vec![];
    let mut obj = |b: &mut Vec<u8>, s: String, data: Option<&[u8]>| {
        at.push(b.len());
        b.extend_from_slice(format!("{} 0 obj\n{s}", at.len()).as_bytes());
        if let Some(d) = data {
            b.extend_from_slice(b"\nstream\n");
            b.extend_from_slice(d);
            b.extend_from_slice(b"\nendstream");
        }
        b.extend_from_slice(b"\nendobj\n");
    };
    obj(&mut b, "<</Type/Catalog/Pages 2 0 R>>".into(), None);
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 3 + i * 3)).collect();
    obj(&mut b, format!("<</Type/Pages/Count {}/Kids[{}]>>", pages.len(), kids.join(" ")), None);
    for (i, (w, h, jpg)) in pages.iter().enumerate() {
        // Longest side as on A4, so photos don't open metres wide.
        let k = 842.0 / *w.max(h) as f64;
        let (pw, ph) = (*w as f64 * k, *h as f64 * k);
        let n = 3 + i * 3;
        obj(&mut b, format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {pw:.2} {ph:.2}]/Resources<</XObject<</I {} 0 R>>>>/Contents {} 0 R>>", n + 1, n + 2), None);
        obj(&mut b, format!("<</Type/XObject/Subtype/Image/Width {w}/Height {h}/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/DCTDecode/Length {}>>", jpg.len()), Some(jpg));
        let c = format!("q {pw:.2} 0 0 {ph:.2} 0 0 cm /I Do Q");
        obj(&mut b, format!("<</Length {}>>", c.len()), Some(c.as_bytes()));
    }
    let x = b.len();
    let mut t = format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1);
    at.iter().for_each(|o| t += &format!("{o:010} 00000 n \n"));
    t += &format!("trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n", at.len() + 1);
    b.extend_from_slice(t.as_bytes());
    b
}

fn pictures_pdf(files: &[String]) -> Res<PathBuf> {
    let mut pages = vec![];
    for (i, f) in files.iter().enumerate() {
        progress(i as f32 / files.len() as f32);
        let mut im = open(f, img::Fit::Inside(3500, 3500))?;
        img::flatten(&mut im);
        pages.push((im.w, im.h, img::encode(&im, "jpg", 0.9).map_err(|e| e.message())?));
    }
    let (dir, stem) = split(&files[0]);
    let p = util::unique(&dir, &stem, "pdf");
    std::fs::write(&p, write_pdf(&pages)).map_err(|e| e.to_string())?;
    Ok(p)
}

fn zip(files: &[String]) -> Res<PathBuf> {
    let first = Path::new(files.first().ok_or("Nothing to zip")?);
    let (dir, stem) = split(&files[0]);
    // A folder called "v1.2" keeps its whole name.
    let stem = if first.is_dir() { util::file_name(&files[0]) } else { stem };
    let p = util::unique(&dir, &if files.len() > 1 { format!("{stem} and more") } else { stem }, "zip");
    let items: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
    crate::zip::write(&p, &items, &mut progress).map_err(|e| {
        let _ = std::fs::remove_file(&p);
        format!("The ZIP couldn't be made: {e}")
    })?;
    Ok(p)
}

fn av(k: Kind, to: &str, f: &str, dir: &Path, stem: &str, i: usize, n: usize) -> Res<PathBuf> {
    let small = to == "Smaller";
    let e = if small { "mp4".into() } else { to.to_lowercase() };
    let out = util::unique(dir, &if small { format!("{stem} small") } else { stem.into() }, &e);
    if tools::ffmpeg().is_none() {
        return transcode(k, to, f, &out);
    }
    let x264: &[&str] = &["-c:v", "libx264", "-preset", "veryfast", "-crf", "21", "-pix_fmt", "yuv420p", "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"];
    let a: &[&str] = match to {
        "MP3" => &["-vn", "-c:a", "libmp3lame", "-q:a", "2"],
        "M4A" => &["-vn", "-c:a", "aac", "-b:a", "256k"],
        "WAV" => &["-vn", "-c:a", "pcm_s16le"],
        "FLAC" => &["-vn", "-c:a", "flac"],
        "OGG" => &["-vn", "-c:a", "libvorbis", "-q:a", "6"],
        "OPUS" => &["-vn", "-c:a", "libopus", "-b:a", "160k"],
        "GIF" => &["-vf", "fps=15,scale='min(640,iw)':-2:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse"],
        "WEBM" => &["-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0", "-row-mt", "1", "-cpu-used", "5", "-c:a", "libopus"],
        "Smaller" => &["-c:v", "libx264", "-preset", "veryfast", "-crf", "28", "-pix_fmt", "yuv420p", "-vf", "scale=-2:'min(720,trunc(ih/2)*2)'", "-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"],
        _ => x264,
    };
    ffmpeg(f, &out, a, i, n)
}

pub fn seconds(s: &str) -> Option<f32> {
    let mut p = s.trim().split(':');
    let (h, m, s) = (p.next()?.parse::<f32>().ok()?, p.next()?.parse::<f32>().ok()?, p.next()?.parse::<f32>().ok()?);
    Some(h * 3600.0 + m * 60.0 + s)
}

fn ffmpeg(f: &str, out: &Path, args: &[&str], i: usize, n: usize) -> Res<PathBuf> {
    ff(&["-i".into(), f.into()], out, &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), None, i, n)
}

/// Runs ffmpeg and passes its progress on. `secs` is the length of the result, if it isn't that of the source.
pub fn ff(input: &[String], out: &Path, args: &[String], secs: Option<f32>, i: usize, n: usize) -> Res<PathBuf> {
    let ff = tools::ffmpeg().ok_or("That format needs ffmpeg. Install it with: winget install ffmpeg")?;
    let mut c = std::process::Command::new(ff)
        .args(["-hide_banner", "-nostdin", "-n"])
        .args(input)
        .args(args)
        .args(["-progress", "pipe:1", "-nostats"])
        .arg(out)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| e.to_string())?;
    let total = std::sync::Arc::new(std::sync::Mutex::new(secs.unwrap_or(0.0)));
    let t2 = total.clone();
    let err = c.stderr.take().unwrap();
    let log = std::thread::spawn(move || {
        let mut last = String::new();
        for l in BufReader::new(err).lines().map_while(std::result::Result::ok) {
            if let Some(d) = l.trim().strip_prefix("Duration: ").and_then(|d| seconds(d.split(',').next()?)) {
                if secs.is_none() {
                    *t2.lock().unwrap() = d;
                }
            }
            last = l;
        }
        last
    });
    let mut shown = std::time::Instant::now();
    for l in BufReader::new(c.stdout.take().unwrap()).lines().map_while(std::result::Result::ok) {
        if let Some(s) = l.strip_prefix("out_time=").and_then(seconds) {
            let t = *total.lock().unwrap();
            if t > 0.0 && shown.elapsed().as_millis() > 200 {
                shown = std::time::Instant::now();
                progress((i as f32 + (s / t).clamp(0.0, 1.0)) / n as f32);
            }
        }
    }
    let ok = c.wait().is_ok_and(|s| s.success());
    let last = log.join().unwrap_or_default();
    if ok && std::fs::metadata(out).is_ok_and(|m| m.len() > 0) {
        return Ok(out.into());
    }
    let _ = std::fs::remove_file(out);
    Err(format!("ffmpeg: {}", last.chars().take(90).collect::<String>()))
}

/// Windows' own encoder, for PCs without ffmpeg.
fn transcode(k: Kind, to: &str, f: &str, out: &Path) -> Res<PathBuf> {
    use windows::Media::MediaProperties::*;
    use windows::Media::Transcoding::MediaTranscoder;
    use windows::Storage::{CreationCollisionOption, StorageFile, StorageFolder};
    let go = || -> Result<bool> {
        let p = match to {
            "MP4" => MediaEncodingProfile::CreateMp4(VideoEncodingQuality::Auto)?,
            "Smaller" => MediaEncodingProfile::CreateMp4(VideoEncodingQuality::HD720p)?,
            "MP3" => MediaEncodingProfile::CreateMp3(AudioEncodingQuality::High)?,
            "M4A" => MediaEncodingProfile::CreateM4a(AudioEncodingQuality::High)?,
            "FLAC" => MediaEncodingProfile::CreateFlac(AudioEncodingQuality::High)?,
            _ => MediaEncodingProfile::CreateWav(AudioEncodingQuality::High)?,
        };
        let src = StorageFile::GetFileFromPathAsync(&HSTRING::from(f))?.join()?;
        let dir = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(out.parent().unwrap_or(out)))?.join()?;
        let dst = dir.CreateFileAsync(&HSTRING::from(out.file_name().unwrap_or_default()), CreationCollisionOption::FailIfExists)?.join()?;
        let r = MediaTranscoder::new()?.PrepareFileTranscodeAsync(&src, &dst, &p)?.join()?;
        if !r.CanTranscode()? {
            return Ok(false);
        }
        r.TranscodeAsync()?.join()?;
        Ok(true)
    };
    let _ = k;
    match go() {
        Ok(true) => Ok(out.into()),
        r => {
            let _ = std::fs::remove_file(out);
            Err(match r {
                Err(e) => format!("Windows couldn't convert that: {}", e.message()),
                _ => "Windows has no codec for that file. Installing ffmpeg adds most of them.".into(),
            })
        }
    }
}

fn pdf_pages(f: &str, dir: &Path, stem: &str, e: &str) -> Res<PathBuf> {
    use windows::Data::Pdf::*;
    use windows::Storage::Streams::*;
    let go = || -> Result<PathBuf> {
        let file = windows::Storage::StorageFile::GetFileFromPathAsync(&HSTRING::from(f))?.join()?;
        let doc = PdfDocument::LoadFromFileAsync(&file)?.join()?;
        let n = doc.PageCount()?;
        let folder = if n > 1 { util::unique(dir, &format!("{stem} pages"), "") } else { dir.to_path_buf() };
        if n > 1 {
            std::fs::create_dir(&folder).map_err(|_| Error::from_thread())?;
        }
        let digits = n.to_string().len();
        let mut last = folder.clone();
        for i in 0..n {
            progress(i as f32 / n as f32);
            let page = doc.GetPage(i)?;
            let o = PdfPageRenderOptions::new()?;
            // About 200 dots per inch.
            o.SetDestinationWidth((page.Size()?.Width * 2.1) as u32)?;
            let s = InMemoryRandomAccessStream::new()?;
            page.RenderWithOptionsToStreamAsync(&s, &o)?.join()?;
            let r = DataReader::CreateDataReader(&s.GetInputStreamAt(0)?)?;
            let len = r.LoadAsync(s.Size()? as u32)?.join()?;
            let mut b = vec![0u8; len as usize];
            r.ReadBytes(&mut b)?;
            let p = if n > 1 { folder.join(format!("{stem} {:0digits$}.{e}", i + 1)) } else { util::unique(&folder, stem, e) };
            if e == "jpg" {
                let mut im = img::from_bytes(&b, img::Fit::Full)?;
                img::flatten(&mut im);
                img::save(&p.to_string_lossy(), &im, "jpg", 0.92)?;
            } else {
                std::fs::write(&p, &b).map_err(|_| Error::from_thread())?;
            }
            last = p;
        }
        Ok(if n > 1 { folder } else { last })
    };
    go().map_err(|e| format!("That PDF couldn't be read: {}", e.message()))
}

/// Late-bound calls into Office, after PixelPerch's approach (MIT).
pub struct Obj(IDispatch);

impl Obj {
    fn new(prog: &str) -> Result<Obj> {
        unsafe { CoCreateInstance(&CLSIDFromProgID(&HSTRING::from(prog))?, None, CLSCTX_LOCAL_SERVER).map(Obj) }
    }
    /// One that runs inside this process.
    pub fn here(prog: &str) -> Result<Obj> {
        unsafe { CoCreateInstance(&CLSIDFromProgID(&HSTRING::from(prog))?, None, CLSCTX_INPROC_SERVER).map(Obj) }
    }
    fn go(&self, name: &str, flags: DISPATCH_FLAGS, args: &[VARIANT]) -> Result<VARIANT> {
        let mut a: Vec<VARIANT> = args.iter().rev().cloned().collect();
        let mut put = DISPID_PROPERTYPUT;
        let mut p = DISPPARAMS { rgvarg: a.as_mut_ptr(), cArgs: a.len() as u32, ..Default::default() };
        if flags == DISPATCH_PROPERTYPUT {
            p.rgdispidNamedArgs = &mut put;
            p.cNamedArgs = 1;
        }
        let n = HSTRING::from(name);
        let start = std::time::Instant::now();
        loop {
            let (mut id, mut out) = (0, VARIANT::default());
            let r = unsafe { self.0.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(n.as_ptr()), 1, 0, &mut id).and_then(|_| self.0.Invoke(id, &GUID::zeroed(), 0, flags, &p, Some(&mut out), None, None)) };
            match r {
                // Office answers "busy" while it starts up.
                Err(e) if [0x80010001u32, 0x8001010A, 0x800AC472].contains(&(e.code().0 as u32)) && start.elapsed().as_secs() < 40 => std::thread::sleep(std::time::Duration::from_millis(120)),
                r => return r.map(|_| out),
            }
        }
    }
    pub fn call(&self, name: &str, args: &[VARIANT]) -> Result<VARIANT> {
        self.go(name, DISPATCH_METHOD | DISPATCH_PROPERTYGET, args)
    }
    fn set(&self, name: &str, v: impl Into<VARIANT>) {
        let _ = self.go(name, DISPATCH_PROPERTYPUT, &[v.into()]);
    }
    pub fn obj(&self, name: &str, args: &[VARIANT]) -> Result<Obj> {
        IDispatch::try_from(&self.call(name, args)?).map(Obj)
    }
}

fn office(k: Kind, f: &str, dir: &Path, stem: &str, e: &str) -> Res<PathBuf> {
    // Slides become a folder of pictures.
    let pics = k == Kind::Slides && (e == "png" || e == "jpg");
    let out = util::unique(dir, &if pics { format!("{stem} slides") } else { stem.into() }, if pics { "" } else { e });
    let s = |t: &str| VARIANT::from(t);
    let target = out.to_string_lossy().into_owned();
    let go = || -> Result<()> {
        match k {
            Kind::Sheet => {
                let app = Obj::new("Excel.Application")?;
                app.set("DisplayAlerts", false);
                app.set("AutomationSecurity", 3);
                let r = (|| {
                    let b = app.obj("Workbooks", &[])?.obj("Open", &[s(f), 0.into(), true.into()])?;
                    let r = if e == "pdf" { b.call("ExportAsFixedFormat", &[0.into(), s(&target)]) } else { b.call("SaveAs", &[s(&target), (if e == "csv" { 62 } else { 51 }).into()]) };
                    let _ = b.call("Close", &[false.into()]);
                    r.map(|_| ())
                })();
                let _ = app.call("Quit", &[]);
                r
            }
            Kind::Slides => {
                let app = Obj::new("PowerPoint.Application")?;
                let before = app.call("AutomationSecurity", &[]).ok().and_then(|v| i32::try_from(&v).ok()).unwrap_or(1);
                app.set("AutomationSecurity", 3);
                let r = (|| {
                    let p = app.obj("Presentations", &[])?.obj("Open", &[s(f), (-1).into(), 0.into(), 0.into()])?;
                    let r = p.call("SaveAs", &[s(&target), (match e { "pdf" => 32, "png" => 18, "jpg" => 17, _ => 24 }).into()]);
                    let _ = p.call("Close", &[]);
                    r.map(|_| ())
                })();
                // PowerPoint is one shared process: leave it running if you have something open in it.
                let left = app.obj("Presentations", &[]).and_then(|p| i32::try_from(&p.call("Count", &[])?)).unwrap_or(1);
                if left == 0 {
                    let _ = app.call("Quit", &[]);
                } else {
                    app.set("AutomationSecurity", before);
                }
                r
            }
            _ => {
                let app = Obj::new("Word.Application")?;
                app.set("DisplayAlerts", 0);
                app.set("AutomationSecurity", 3);
                let r = (|| {
                    // A made-up password makes a protected file fail instead of asking behind the scenes.
                    let d = app.obj("Documents", &[])?.obj("Open", &[s(f), false.into(), true.into(), false.into(), s("\u{1}")])?;
                    let r = d.call("SaveAs2", &[s(&target), (match e { "pdf" => 17, "txt" => 7, "rtf" => 6, _ => 16 }).into()]);
                    let _ = d.call("Close", &[0.into()]);
                    r.map(|_| ())
                })();
                let _ = app.call("Quit", &[0.into()]);
                r
            }
        }
    };
    let r = go();
    if out.exists() {
        return Ok(out);
    }
    Err(match r {
        Err(e) => format!("Office couldn't convert that: {}", e.message()),
        _ => "Office made no file".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offers_fit_the_files() {
        let v = |f: &[&str]| offers(&f.iter().map(|s| s.to_string()).collect::<Vec<_>>(), true, true);
        assert!(!v(&["a.png"]).contains(&"PNG") && v(&["a.png"]).contains(&"WEBP"));
        assert!(!v(&["a.jpeg"]).contains(&"JPG"));
        assert!(v(&["a.png", "b.jpg"]).contains(&"PNG"));
        assert_eq!(v(&["a.png", "b.mp3"]), ["ZIP"]);
        assert_eq!(v(&["a.xyz"]), ["ZIP"]);
        assert!(v(&[]).is_empty());
        assert!(!offers(&["a.png".into()], false, false).contains(&"WEBP"));
    }
    #[test]
    fn pdf_offsets_point_at_objects() {
        let b = write_pdf(&[(10, 20, vec![1, 2, 3]), (5, 5, vec![9])]);
        let t: String = b.iter().map(|c| *c as char).collect();
        let x: usize = t.split("startxref\n").nth(1).unwrap().lines().next().unwrap().parse().unwrap();
        assert!(t[x..].starts_with("xref\n0 9\n"));
        for (i, l) in t[x..].lines().skip(3).take(8).enumerate() {
            let o: usize = l[..10].parse().unwrap();
            assert!(t[o..].starts_with(&format!("{} 0 obj", i + 1)));
        }
    }
    #[test]
    fn times() {
        assert_eq!(seconds("00:01:02.50"), Some(62.5));
        assert_eq!(seconds("N/A"), None);
    }
}
