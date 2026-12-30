//! Paths, helper processes, the message channel between them, and clipboard writes.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// A test build never meets the one that is in use.
pub const CLASS: PCWSTR = if cfg!(feature = "dev") { w!("NotchTestWindow") } else { w!("NotchMainWindow") };
pub const NO_WINDOW: u32 = 0x0800_0000;

/// What a helper process tells the resident one, over WM_COPYDATA.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(usize)]
pub enum Say {
    Shot = 1,
    Text,
    Colour,
    Converted,
    Failed,
    Progress,
    Thumb,
    Lyrics,
    Rates,
    Apps,
    Open,
    Quit,
    ClipImage,
    Toast,
    Weather,
    Wall,
    Agent,
    Found,
    Answer,
    Sizes,
    Binned,
    Voice,
    Phone,
    Update,
    Listed,
}

impl Say {
    pub fn from(n: usize) -> Option<Say> {
        use Say::*;
        [Shot, Text, Colour, Converted, Failed, Progress, Thumb, Lyrics, Rates, Apps, Open, Quit, ClipImage, Toast, Weather, Wall, Agent, Found, Answer, Sizes, Binned, Voice, Phone, Update, Listed].into_iter().find(|s| *s as usize == n)
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn data_dir() -> PathBuf {
    let d = std::env::var_os("NOTCH_DATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Notch"));
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn cache_dir(sub: &str) -> PathBuf {
    let d = data_dir().join("cache").join(sub);
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
}

/// FNV-1a: stable across runs, unlike the standard hasher's contract.
pub fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// Starts this program again to do one heavy job and exit, so the resident process stays small.
pub fn helper(args: &[&str]) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    std::process::Command::new(exe).args(args).creation_flags(NO_WINDOW).spawn().is_ok()
}

/// Folders open in Atlas, the file manager, where it is installed and wanted.
pub static ATLAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn atlas() -> Option<PathBuf> {
    let at = |v: &str, p: &str| std::env::var_os(v).map(|d| PathBuf::from(d).join(p));
    // The last one is the Store's stand-in, which only this way of looking can see.
    [at("ProgramFiles", "Atlas\\atlas.exe"), at("LOCALAPPDATA", "Programs\\Atlas\\atlas.exe"), at("LOCALAPPDATA", "Microsoft\\WindowsApps\\atlas.exe")].into_iter().flatten().find(|p| p.symlink_metadata().is_ok())
}

/// Opens a file, folder, address or `shell:` name with whatever handles it.
/// Explorer does the work in its own process, so no shell extensions load here.
pub fn open(target: &str) {
    if ATLAS.load(std::sync::atomic::Ordering::Relaxed) && target.get(1..3) == Some(":\\") && std::path::Path::new(target).is_dir() {
        if let Some(a) = atlas() {
            if std::process::Command::new(a).arg(target).spawn().is_ok() {
                return;
            }
        }
    }
    let _ = std::process::Command::new("explorer.exe").arg(target).spawn();
}

/// Opens a file by its path. In quotes, because Explorer takes a comma for the end of a name.
pub fn open_file(path: &str) {
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("\"{path}\"")).spawn();
}

pub fn reveal(path: &str) {
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn();
}

pub fn main_window() -> Option<HWND> {
    unsafe { FindWindowW(CLASS, None).ok() }
}

pub fn say(what: Say, text: &str) -> bool {
    said(what, text) != 0
}

/// The same, with what the notch replied: 0 nobody there, 1 heard, 2 it shows buttons for it.
pub fn said(what: Say, text: &str) -> usize {
    let Some(h) = main_window() else { return 0 };
    let w: Vec<u16> = text.encode_utf16().collect();
    // Started by hand, this process may give its right to the front to the notch.
    if matches!(what, Say::Open) {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
        }
    }
    let cd = COPYDATASTRUCT { dwData: what as usize, cbData: (w.len() * 2) as u32, lpData: w.as_ptr() as *mut _ };
    let mut r = 0;
    unsafe { if SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), LPARAM(&cd as *const _ as isize), SMTO_ABORTIFHUNG, 3000, Some(&mut r)).0 == 0 { 0 } else { r } }
}

pub fn unique(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let name = |n: u32| {
        let s = if n < 2 { stem.to_string() } else { format!("{stem} ({n})") };
        dir.join(if ext.is_empty() { s } else { format!("{s}.{ext}") })
    };
    (1..).map(name).find(|p| !p.exists()).unwrap()
}

pub fn ext(path: &str) -> String {
    Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

pub fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

pub fn now_local() -> SYSTEMTIME {
    unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }
}

pub fn stamp() -> String {
    let t = now_local();
    format!("{:04}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

pub fn bytes_label(b: u64) -> String {
    let b = b as f64;
    match b {
        b if b >= 1e9 => format!("{:.1} GB", b / 1073741824.0),
        b if b >= 1e6 => format!("{:.1} MB", b / 1048576.0),
        b if b >= 1e3 => format!("{:.0} KB", b / 1024.0),
        _ => format!("{b:.0} B"),
    }
}

/// Pulls one string value out of a JSON document. Enough for the two APIs used here.
pub fn json_str(doc: &str, key: &str) -> Option<String> {
    let at = doc.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = doc[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let (mut out, mut it) = (String::new(), rest.chars());
    while let Some(c) = it.next() {
        match c {
            '"' => return Some(out),
            '\\' => match it.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' | 'b' | 'f' => {}
                'u' => {
                    let mut hex = || -> Option<u32> { (0..4).try_fold(0, |v, _| Some(v * 16 + it.next()?.to_digit(16)?)) };
                    let a = hex()?;
                    let v = if (0xD800..0xDC00).contains(&a) {
                        it.next();
                        it.next();
                        let mut hex = || -> Option<u32> { (0..4).try_fold(0, |v, _| Some(v * 16 + it.next()?.to_digit(16)?)) };
                        0x10000 + ((a - 0xD800) << 10) + (hex()?.wrapping_sub(0xDC00) & 0x3ff)
                    } else {
                        a
                    };
                    out.push(char::from_u32(v).unwrap_or('\u{fffd}'));
                }
                c => out.push(c),
            },
            c => out.push(c),
        }
    }
    None
}

pub fn json_num(doc: &str, key: &str) -> Option<f64> {
    let at = doc.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = doc[at..].trim_start().strip_prefix(':')?.trim_start();
    let end = rest.find(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c))).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// A tag we put beside our own clipboard writes, so the history doesn't record them twice.
pub fn own_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Notch.Own")) }
}

pub fn global(bytes: &[u8]) -> Result<HGLOBAL> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            return Err(Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(h)
    }
}

pub struct Clip;

impl Clip {
    pub fn open(owner: Option<HWND>) -> Option<Clip> {
        for _ in 0..12 {
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Some(Clip);
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        None
    }
    pub fn put(&self, format: u32, bytes: &[u8]) {
        unsafe {
            if let Ok(h) = global(bytes) {
                // On success the system owns the memory.
                if SetClipboardData(format, Some(HANDLE(h.0))).is_err() {
                    let _ = GlobalFree(Some(h));
                }
            }
        }
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn as_bytes(w: &[u16]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2) }
}

pub fn copy_text(owner: Option<HWND>, s: &str, tag_own: bool) -> bool {
    // Tests leave the clipboard of whoever is working here alone.
    #[cfg(feature = "dev")]
    if std::env::var_os("NOTCH_NO_CLIP").is_some() {
        return std::fs::write(data_dir().join("clip.txt"), s).is_ok();
    }
    let Some(c) = Clip::open(owner) else { return false };
    unsafe {
        let _ = EmptyClipboard();
    }
    c.put(13, as_bytes(&wide(s)));
    if tag_own {
        c.put(own_format(), &[1]);
    }
    true
}

/// The CF_HDROP payload: a DROPFILES header, then double-null-terminated paths.
pub fn hdrop(paths: &[String]) -> Vec<u8> {
    let mut b = vec![0u8; 20];
    b[0] = 20;
    b[16] = 1;
    for p in paths {
        b.extend_from_slice(as_bytes(&wide(p)));
    }
    b.extend_from_slice(&[0, 0]);
    b
}

pub fn copy_files(owner: Option<HWND>, paths: &[String]) -> bool {
    let Some(c) = Clip::open(owner) else { return false };
    unsafe {
        let _ = EmptyClipboard();
    }
    c.put(15, &hdrop(paths));
    c.put(own_format(), &[1]);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn json_strings_are_unescaped() {
        let d = r#"{"a":1,"syncedLyrics":"[00:01.00] It\u2019s \"on\"\n[00:02.00] caf\u00e9 \ud83c\udfb5","n": -2.5}"#;
        assert_eq!(json_str(d, "syncedLyrics").unwrap(), "[00:01.00] It’s \"on\"\n[00:02.00] café 🎵");
        assert_eq!(json_num(d, "n"), Some(-2.5));
        assert_eq!(json_str(r#"{"syncedLyrics":null}"#, "syncedLyrics"), None);
    }
    #[test]
    fn hdrop_layout() {
        let b = hdrop(&["C:\\a".into()]);
        assert_eq!(b.len(), 20 + 5 * 2 + 2);
        assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 20);
    }
}
