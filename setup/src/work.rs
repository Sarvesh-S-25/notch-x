//! What installing and removing really does. No windows in here.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const DEV: bool = cfg!(feature = "dev");
/// As people see it, and as Windows lists it. A test build is another program altogether.
pub const NAME: &str = if DEV { "Notch Test" } else { "Notch" };
const KEY: &str = if DEV { "NotchTest" } else { "Notch" };
const WINDOW: PCWSTR = if DEV { w!("NotchTestWindow") } else { w!("NotchMainWindow") };
const WALL: PCWSTR = if DEV { w!("NotchTestWall") } else { w!("NotchWall") };
const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static FILES: [(&str, &[u8]); 2] = [("Notch.exe", include_bytes!(concat!(env!("OUT_DIR"), "/notch.z"))), ("notch-voice.exe", include_bytes!(concat!(env!("OUT_DIR"), "/voice.z")))];
const SIZES: [usize; 2] = include!(concat!(env!("OUT_DIR"), "/sizes.rs"));
const REMOVER: &str = "Uninstall.exe";

pub type Done = std::result::Result<(), String>;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn known(id: &GUID) -> std::result::Result<PathBuf, String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|_| "Windows didn't say where its folders are".to_string())?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(PathBuf::from(s))
    }
}

/// Where it goes: your own programs folder, which needs no administrator.
pub fn folder() -> std::result::Result<PathBuf, String> {
    if let Some(d) = std::env::var_os("NOTCH_SETUP_DIR").filter(|_| DEV) {
        return Ok(d.into());
    }
    Ok(known(&FOLDERID_LocalAppData)?.join("Programs").join(NAME))
}

/// Settings, notes and all else the notch keeps.
fn data() -> std::result::Result<PathBuf, String> {
    if let Some(d) = std::env::var_os("NOTCH_DATA").filter(|_| DEV) {
        return Ok(d.into());
    }
    Ok(known(&FOLDERID_LocalAppData)?.join(NAME))
}

pub fn installed() -> bool {
    folder().is_ok_and(|d| d.join("Notch.exe").is_file())
}

pub fn too_old() -> bool {
    let mut b = [0u16; 16];
    let mut n = 32u32;
    let k = wide("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(k.as_ptr()), w!("CurrentBuildNumber"), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as *mut _), Some(&mut n)) }.is_ok();
    // 1809, the first one that tells which song is playing.
    ok && String::from_utf16_lossy(&b).trim_end_matches('\0').parse::<u32>().is_ok_and(|v| v < 17763)
}

/// About how much room it takes, in bytes.
pub fn size() -> usize {
    SIZES[0] + SIZES[1] + std::env::current_exe().and_then(|e| e.metadata()).map_or(0, |m| m.len() as usize)
}

// ---- programs that are running ----

fn path_of(pid: u32) -> Option<PathBuf> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&b[..n as usize])))
    }
}

/// Everything that runs from our folder, this program aside.
fn running(dir: &Path) -> Vec<u32> {
    let mut v = vec![];
    let dir = dir.to_string_lossy().to_lowercase() + "\\";
    unsafe {
        let Ok(s) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return v };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(s, &mut e).is_ok();
        while more {
            let name = String::from_utf16_lossy(&e.szExeFile).to_lowercase();
            if name.starts_with("notch") && e.th32ProcessID != GetCurrentProcessId() && path_of(e.th32ProcessID).is_some_and(|p| p.to_string_lossy().to_lowercase().starts_with(&dir)) {
                v.push(e.th32ProcessID);
            }
            more = Process32NextW(s, &mut e).is_ok();
        }
        let _ = CloseHandle(s);
    }
    v
}

fn wait_for(what: impl Fn() -> bool, s: u64) -> bool {
    let t = Instant::now();
    while !what() {
        if t.elapsed() > Duration::from_secs(s) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    true
}

/// Asks a running notch to save and end, wherever it was started from. `with` is any Notch.exe.
fn quit(with: &Path, dir: &Path) -> Done {
    let there = || unsafe { FindWindowW(WINDOW, None) }.is_ok();
    if there() {
        let _ = Command::new(with).arg("--quit").creation_flags(CREATE_NO_WINDOW.0).status();
    }
    if let Ok(h) = unsafe { FindWindowW(WALL, None) } {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    // Something it is still busy with, a recording perhaps, may take a moment.
    if !wait_for(|| !there(), 8) || !wait_for(|| running(dir).is_empty(), 12) {
        return Err("Notch is still busy. Wait until it has finished, then try again".into());
    }
    Ok(())
}

// ---- registry ----

fn put(key: &str, name: &str, v: &str) -> bool {
    let (k, n, v) = (wide(key), wide(name), wide(v));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), REG_SZ.0, Some(v.as_ptr() as *const _), (v.len() * 2) as u32) }.is_ok()
}

fn put_number(key: &str, name: &str, v: u32) {
    let (k, n) = (wide(key), wide(name));
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), REG_DWORD.0, Some(&v as *const _ as *const _), 4);
    }
}

fn text(key: &str, name: &str) -> Option<String> {
    let (k, n) = (wide(key), wide(name));
    let mut b = vec![0u16; 2048];
    let mut len = (b.len() * 2) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as *mut _), Some(&mut len)) }.ok().ok()?;
    Some(String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0)?]))
}

fn listed() -> String {
    format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{KEY}")
}

/// Whether a notch starts with Windows now; nothing if there never was one.
pub fn autostart() -> Option<bool> {
    installed().then(|| text(RUN, KEY).is_some())
}

fn no_autostart(dir: &Path) {
    // Only our own line: another copy may be started from somewhere else.
    if text(RUN, KEY).is_some_and(|l| l.to_lowercase().contains(&dir.to_string_lossy().to_lowercase())) {
        let (k, n) = (wide(RUN), wide(KEY));
        unsafe {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()));
        }
    }
}

// ---- shortcuts ----

fn links() -> std::result::Result<[PathBuf; 2], String> {
    let n = format!("{NAME}.lnk");
    Ok([known(&FOLDERID_Programs)?.join(&n), known(&FOLDERID_Desktop)?.join(&n)])
}

pub fn on_desktop() -> bool {
    links().is_ok_and(|l| l[1].is_file())
}

fn link(at: &Path, to: &Path) -> Result<()> {
    let s = |p: &Path| HSTRING::from(p.as_os_str());
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&s(to))?;
        l.SetArguments(w!("--open"))?;
        l.SetWorkingDirectory(&s(to.parent().unwrap_or(to)))?;
        l.SetDescription(w!("Open the notch"))?;
        l.cast::<IPersistFile>()?.Save(&s(at), true)
    }
}

/// Where a shortcut leads.
fn target(at: &Path) -> Option<PathBuf> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(at.as_os_str()), STGM_READ).ok()?;
        let mut b = [0u16; 1024];
        l.GetPath(&mut b, &mut WIN32_FIND_DATAW::default(), SLGP_RAWPATH.0 as u32).ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0)?])))
    }
}

/// Takes a shortcut away if it leads into our folder.
fn unlink(at: &Path, dir: &Path) {
    // The Start menu looks at new shortcuts and holds on to them for a moment.
    wait_for(|| !at.exists() || target(at).is_some_and(|t| !t.starts_with(dir) || std::fs::remove_file(at).is_ok()), 5);
}

// ---- the two jobs ----

#[derive(Clone, Copy)]
pub struct Wish {
    pub autostart: bool,
    pub desktop: bool,
    pub open: bool,
    /// The notch updates itself: it comes back without showing itself.
    pub updated: bool,
}

fn full(e: std::io::Error, what: &str) -> String {
    match e.raw_os_error() {
        Some(112) => "There isn't enough room on the drive".into(),
        Some(5) => format!("{what} couldn't be written. A virus scanner may be holding it back"),
        _ => format!("{what} couldn't be written: {e}"),
    }
}

/// `step` hears how far it is, from 0 to 1.
pub fn install(wish: Wish, step: &dyn Fn(f32)) -> Done {
    let dir = folder()?;
    let new = dir.join("new");
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(&new).map_err(|e| full(e, "The folder"))?;
    let was = !running(&dir).is_empty();
    let r = lay(&dir, &new, wish, step);
    let _ = std::fs::remove_dir_all(&new);
    if r.is_err() && was && running(&dir).is_empty() {
        // It ran before, so it runs again.
        if wish.updated { start(&dir) } else { open(&dir) }
    }
    r?;
    if wish.updated {
        start(&dir);
    } else if wish.open {
        open(&dir);
    }
    step(1.0);
    Ok(())
}

fn lay(dir: &Path, new: &Path, wish: Wish, step: &dyn Fn(f32)) -> Done {
    // All new files first, whole and checked. Until they are, an older version stays as it is.
    for (i, (name, z)) in FILES.iter().enumerate() {
        let b = miniz_oxide::inflate::decompress_to_vec_with_limit(z, SIZES[i]).ok().filter(|b| b.len() == SIZES[i]).ok_or("This installer is damaged. Download it again")?;
        std::fs::write(new.join(name), &b).map_err(|e| full(e, name))?;
        if std::fs::read(new.join(name)).ok().as_deref() != Some(&b) {
            return Err(format!("{name} didn't arrive whole. A virus scanner may have changed it"));
        }
        step(0.15 + 0.25 * i as f32);
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::copy(&me, new.join(REMOVER)).map_err(|e| full(e, REMOVER))?;
    step(0.5);
    quit(&new.join("Notch.exe"), dir)?;
    step(0.7);
    for name in [FILES[0].0, FILES[1].0, REMOVER] {
        // Right after it ended, Windows or a scanner may still have a hand on it.
        let mut last = None;
        if !wait_for(|| std::fs::rename(new.join(name), dir.join(name)).is_ok(), 6) {
            last = std::fs::rename(new.join(name), dir.join(name)).err();
        }
        if let Some(e) = last {
            return Err(full(e, name));
        }
    }
    step(0.85);
    let exe = dir.join("Notch.exe");
    let [menu, desk] = links()?;
    link(&menu, &exe).map_err(|e| format!("No place in the Start menu: {}", e.message()))?;
    if wish.desktop {
        let _ = link(&desk, &exe);
    } else {
        unlink(&desk, dir);
    }
    if wish.autostart {
        put(RUN, KEY, &format!("\"{}\"", exe.display()));
    } else {
        no_autostart(dir);
    }
    let k = listed();
    let gone = format!("\"{}\" --remove", dir.join(REMOVER).display());
    for (n, v) in [("DisplayName", NAME), ("DisplayVersion", VERSION), ("Publisher", "Notch"), ("DisplayIcon", &exe.display().to_string()), ("InstallLocation", &dir.display().to_string()), ("UninstallString", &gone), ("QuietUninstallString", &format!("{gone} --quiet"))] {
        if !put(&k, n, v) {
            return Err("Windows wouldn't put Notch on its list of apps".into());
        }
    }
    put_number(&k, "NoModify", 1);
    put_number(&k, "NoRepair", 1);
    put_number(&k, "EstimatedSize", (size() / 1024) as u32);
    Ok(())
}

/// As at logon, out of sight. Only for updates, which the notch itself starts and never as an administrator.
fn start(dir: &Path) {
    let _ = Command::new(dir.join("Notch.exe")).current_dir(dir).spawn();
}

/// Through Explorer, so it runs as you even if the installer was started as an administrator.
pub fn open(dir: &Path) {
    let direct = || drop(Command::new(dir.join("Notch.exe")).arg("--open").spawn());
    // Explorer hands no environment on, and the test build lives from that.
    match links() {
        Ok([menu, _]) if !DEV && menu.is_file() => {
            if Command::new("explorer.exe").arg(menu).spawn().is_err() {
                direct();
            }
        }
        _ => direct(),
    }
}

pub fn remove(everything: bool, step: &dyn Fn(f32)) -> Done {
    let dir = folder()?;
    let exe = dir.join("Notch.exe");
    if exe.is_file() {
        // Another copy, started from somewhere else, may stay.
        if !running(&dir).is_empty() {
            quit(&exe, &dir)?;
        }
        step(0.3);
        // No agent may go on starting a program that isn't there any more.
        let _ = Command::new(&exe).arg("--unhook").creation_flags(CREATE_NO_WINDOW.0).status();
    }
    step(0.5);
    no_autostart(&dir);
    for l in links()? {
        unlink(&l, &dir);
    }
    // Only what we put there; anything else in the folder isn't ours.
    for name in [FILES[1].0, REMOVER, FILES[0].0] {
        let f = dir.join(name);
        if !wait_for(|| !f.exists() || std::fs::remove_file(&f).is_ok(), 6) {
            return Err(format!("{name} is still in use. Try again in a moment"));
        }
    }
    let _ = std::fs::remove_dir_all(dir.join("new"));
    let _ = std::fs::remove_dir(&dir);
    step(0.8);
    let d = data()?;
    if everything {
        let _ = std::fs::remove_dir_all(&d);
    } else {
        // The speech model is big and can be downloaded again.
        for sub in ["voice", "cache"] {
            let _ = std::fs::remove_dir_all(d.join(sub));
        }
        let _ = std::fs::remove_dir(&d);
    }
    let k = wide(&listed());
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()));
    }
    step(1.0);
    Ok(())
}

/// A program can't delete itself, so a copy outside does it. The copy's own file goes with the
/// last handle to it, which it inherits and `last_words` hands on.
pub fn from_outside(args: &[String]) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    let (Ok(me), Ok(dir)) = (std::env::current_exe(), folder()) else { return false };
    if !me.starts_with(&dir) {
        return false;
    }
    let to = std::env::temp_dir().join(format!("{KEY}-uninstall-{}.exe", std::process::id()));
    if std::fs::copy(&me, &to).is_err() {
        return false;
    }
    // FILE_FLAG_DELETE_ON_CLOSE needs DELETE, and starting it needs the file shared.
    let h = std::fs::OpenOptions::new().read(true).access_mode(0x8000_0000 | 0x0001_0000).share_mode(1 | 4).custom_flags(0x0400_0000).open(&to);
    if let Ok(h) = &h {
        unsafe {
            let _ = SetHandleInformation(HANDLE(h.as_raw_handle()), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT);
        }
    }
    Command::new(&to).args(args).spawn().is_ok()
}

/// While the copy still runs its file can't go. Something of Windows' own that ends two seconds
/// later keeps the handle until then.
pub fn last_words() {
    if std::env::current_exe().is_ok_and(|e| e.starts_with(std::env::temp_dir())) {
        let _ = Command::new("ping.exe").args(["-n", "3", "127.0.0.1"]).creation_flags(CREATE_NO_WINDOW.0).spawn();
    }
}
