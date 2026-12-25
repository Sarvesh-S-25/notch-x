//! Load figures, battery, power, brightness and the other switches Windows offers.

use std::collections::HashMap;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn exe_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 520];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(pretty(&String::from_utf16_lossy(&b[..n as usize])))
    }
}

fn pretty(path: &str) -> String {
    let s = path.rsplit('\\').next().unwrap_or(path);
    let s = s.strip_suffix(".exe").or(s.strip_suffix(".EXE")).unwrap_or(s);
    match s.to_lowercase().as_str() {
        "applemusic" | "amplibraryagent" => "Apple Music".into(),
        "msedge" => "Edge".into(),
        "msedgewebview2" => "WebView".into(),
        "msmpeng" => "Defender".into(),
        _ => {
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

pub const HIST: usize = 40;

/// One running process.
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    session: u32,
    born: u64,
    ran: u64,
    mem: u64,
    pub name: String,
}

/// An app with everything that belongs to it: every process of the same program.
#[derive(Clone)]
pub struct Group {
    pub name: String,
    pub cpu: f32,
    pub mem: u64,
    /// Process numbers with their starting time, because Windows uses the numbers again.
    pub pids: Vec<(u32, u64)>,
    /// How many processes there are, other people's included.
    pub count: u32,
    /// It has a window of its own, so it can be asked to close.
    pub window: bool,
    /// Part of Windows, somebody else's, or this program: not to be ended from here.
    pub locked: bool,
    pub path: Option<String>,
}

/// Parts of Windows that would take the desktop, the sign-in or the security with them.
const VITAL: [&str; 24] = [
    "system", "registry", "smss", "csrss", "wininit", "winlogon", "services", "lsass", "lsaiso", "svchost", "dwm", "fontdrvhost", "explorer", "sihost", "taskhostw", "logonui", "ctfmon", "conhost", "audiodg", "msmpeng",
    "securityhealthservice", "secure system", "spoolsv", "notch",
];
/// Lives in the Windows folder, but is an app like any other.
const TOOLS: [&str; 14] = ["notepad", "mspaint", "calc", "cmd", "powershell", "wscript", "cscript", "regedit", "taskmgr", "mmc", "charmap", "snippingtool", "magnify", "osk"];

pub fn processes() -> Vec<Process> {
    let mut v = vec![];
    unsafe { each_process(|p| v.push(p)) };
    v
}

unsafe fn each_process(mut f: impl FnMut(Process)) {
    // Straight from Windows and straight back: from the heap, half a megabyte would stay for good.
    struct Pages(*mut std::ffi::c_void);
    impl Drop for Pages {
        fn drop(&mut self) {
            unsafe {
                let _ = VirtualFree(self.0, 0, MEM_RELEASE);
            }
        }
    }
    let mut len = 1 << 20;
    let buf = loop {
        let b = Pages(VirtualAlloc(None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE));
        let mut need = 0;
        if b.0.is_null() {
            return;
        }
        match NtQuerySystemInformation(5, b.0 as *mut u8, len as u32, &mut need) {
            0 => break b,
            // STATUS_INFO_LENGTH_MISMATCH
            e if e == 0xC0000004u32 as i32 && len < 32 << 20 => len = need as usize + (128 << 10),
            _ => return,
        }
    };
    let base = buf.0 as *const u8;
    let mut at = 0usize;
    loop {
        let p = base.add(at);
        let rd = |o: usize| (p.add(o) as *const u64).read_unaligned();
        let len = (p.add(56) as *const u16).read_unaligned() as usize / 2;
        let ptr = rd(64) as *const u16;
        if rd(80) != 0 && !ptr.is_null() && len > 0 {
            f(Process {
                pid: rd(80) as u32,
                parent: rd(88) as u32,
                session: (p.add(100) as *const u32).read_unaligned(),
                born: rd(32),
                ran: rd(40) + rd(48),
                mem: rd(8),
                name: String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)),
            });
        }
        match (p as *const u32).read_unaligned() as usize {
            0 => break,
            next => at += next,
        }
    }
}

/// Windows that belong in the taskbar, with the process that is behind each.
pub fn windows() -> Vec<(isize, u32)> {
    unsafe extern "system" fn inner(h: HWND, l: LPARAM) -> BOOL {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let p = &mut *(l.0 as *mut (u32, u32));
        if pid != p.0 {
            p.1 = pid;
            return false.into();
        }
        true.into()
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let mut cloaked = 0u32;
        let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(h, windows::Win32::Graphics::Dwm::DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        let tool = GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        // 2 means Windows itself hid it: a suspended app or one on another desktop still counts.
        if !IsWindowVisible(h).as_bool() || tool || GetWindowTextLengthW(h) == 0 || cloaked & 1 != 0 {
            return true.into();
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut c = [0u16; 32];
        let n = GetClassNameW(h, &mut c).max(0) as usize;
        // Store apps live inside a frame that belongs to Windows.
        if String::from_utf16_lossy(&c[..n]) == "ApplicationFrameWindow" {
            let mut p = (pid, 0u32);
            let _ = EnumChildWindows(Some(h), Some(inner), LPARAM(&mut p as *mut _ as isize));
            if p.1 == 0 {
                return true.into();
            }
            pid = p.1;
        }
        (*(l.0 as *mut Vec<(isize, u32)>)).push((h.0 as isize, pid));
        true.into()
    }
    let mut v: Vec<(isize, u32)> = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn path_of(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 520];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&b[..n as usize]))
    }
}

/// Whether an app may be ended from here. Anything unknown is left alone.
fn keep_out(name: &str, path: Option<&str>, own_session: bool) -> bool {
    let n = name.to_lowercase();
    let n = n.strip_suffix(".exe").unwrap_or(&n);
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()).to_lowercase() + "\\";
    !own_session || VITAL.contains(&n) || path.is_none_or(|p| p.to_lowercase().starts_with(&root) && !TOOLS.contains(&n))
}

/// Asks every window of an app to close, as the X in its corner does. The app may still ask to save.
pub fn close_app(g: &Group) -> usize {
    let mut n = 0;
    for w in windows().iter().filter(|w| g.pids.iter().any(|p| p.0 == w.1)) {
        n += unsafe { PostMessageW(Some(HWND(w.0 as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok() as usize;
    }
    n
}

/// Ends an app at once, unsaved work included. Says how many processes went and how many didn't.
pub fn end_app(g: &Group) -> (usize, usize) {
    let (mut gone, mut left) = (0, 0);
    if g.locked {
        return (0, g.pids.len());
    }
    for (pid, born) in &g.pids {
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, *pid) else {
                // Already gone with its parent, or out of our reach.
                left += path_of(*pid).is_some() as usize;
                continue;
            };
            let (mut c, mut a, mut b, mut d) = Default::default();
            let same = GetProcessTimes(h, &mut c, &mut a, &mut b, &mut d).is_ok() && ((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64) == *born;
            if same {
                if TerminateProcess(h, 1).is_ok() { gone += 1 } else { left += 1 }
            }
            let _ = CloseHandle(h);
        }
    }
    (gone, left)
}

#[derive(Default)]
pub struct Load {
    pub cpu: Vec<f32>,
    pub mem: Vec<f32>,
    pub down: Vec<f32>,
    pub up: Vec<f32>,
    pub mem_used: u64,
    pub mem_all: u64,
    pub disk_free: u64,
    pub disk_all: u64,
    /// Every app, in no particular order.
    pub apps: Vec<Group>,
    known: HashMap<String, (bool, Option<String>)>,
    last: Option<(u64, u64)>,
    net: Option<(u64, u64, std::time::Instant)>,
    procs: HashMap<u32, u64>,
    procs_at: Option<std::time::Instant>,
}

fn push(v: &mut Vec<f32>, x: f32) {
    if v.len() >= HIST {
        v.remove(0);
    }
    v.push(x);
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, buf: *mut u8, len: u32, ret: *mut u32) -> i32;
}

impl Load {
    pub fn sample(&mut self) {
        unsafe {
            let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            if GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).is_ok() {
                let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
                let (idle, all) = (f(i), f(k) + f(u));
                if let Some((li, la)) = self.last {
                    if all > la {
                        push(&mut self.cpu, 1.0 - (idle.saturating_sub(li)) as f32 / (all - la) as f32);
                    }
                }
                self.last = Some((idle, all));
            }
            let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            if GlobalMemoryStatusEx(&mut m).is_ok() {
                self.mem_all = m.ullTotalPhys;
                self.mem_used = m.ullTotalPhys - m.ullAvailPhys;
                push(&mut self.mem, m.dwMemoryLoad as f32 / 100.0);
            }
            let _ = GetDiskFreeSpaceExW(w!("C:\\"), Some(&mut self.disk_free), Some(&mut self.disk_all), None);
            self.net();
            self.procs();
        }
    }

    unsafe fn net(&mut self) {
        let mut t = std::ptr::null_mut();
        if GetIfTable2(&mut t).is_err() || t.is_null() {
            return;
        }
        let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
        // Hardware only: virtual adapters would count the same bytes again.
        let (mut d, mut u) = (0u64, 0u64);
        for r in rows.iter().filter(|r| r.InterfaceAndOperStatusFlags._bitfield & 1 != 0) {
            d += r.InOctets;
            u += r.OutOctets;
        }
        FreeMibTable(t as *const _);
        let now = std::time::Instant::now();
        if let Some((ld, lu, at)) = self.net {
            let s = now.duration_since(at).as_secs_f32().max(0.05);
            push(&mut self.down, d.saturating_sub(ld) as f32 / s);
            push(&mut self.up, u.saturating_sub(lu) as f32 / s);
        }
        self.net = Some((d, u, now));
    }

    unsafe fn procs(&mut self) {
        let now = std::time::Instant::now();
        let span = self.procs_at.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(0.0);
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f32;
        let me = std::process::id();
        let mut session = 0;
        let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(me, &mut session);
        let wins = windows();
        let mut seen = HashMap::with_capacity(self.procs.len() + 16);
        let mut all: HashMap<String, Group> = HashMap::new();
        let (old, known) = (&self.procs, &mut self.known);
        each_process(|p| {
            if p.name == "Memory Compression" {
                return;
            }
            let cpu = match old.get(&p.pid) {
                Some(o) if span > 0.05 => p.ran.saturating_sub(*o) as f32 / 1e7 / span / cores,
                _ => 0.0,
            };
            seen.insert(p.pid, p.ran);
            let g = all.entry(pretty(&p.name)).or_insert_with_key(|name| {
                let (locked, path) = known
                    .entry(name.clone())
                    .or_insert_with(|| {
                        let path = path_of(p.pid);
                        (keep_out(&p.name, path.as_deref(), p.session == session), path)
                    })
                    .clone();
                Group { name: name.clone(), cpu: 0.0, mem: 0, pids: vec![], count: 0, window: false, locked, path }
            });
            g.count += 1;
            g.cpu += cpu;
            g.mem += p.mem;
            g.window |= wins.iter().any(|w| w.1 == p.pid);
            // The same program run by somebody else stays out of it.
            if p.session == session && p.pid != me {
                g.pids.push((p.pid, p.born));
            }
        });
        self.procs = seen;
        self.procs_at = Some(now);
        self.apps = all.into_values().collect();
    }
}

/// Charge from 0 to 100 and whether it is plugged in. None on a desktop PC.
pub fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    (s.BatteryFlag & 128 == 0 && s.BatteryLifePercent <= 100).then_some((s.BatteryLifePercent, s.ACLineStatus == 1))
}

pub fn keep_awake(on: bool) {
    unsafe {
        SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS });
    }
}

fn lcd(code: u32, input: Option<&[u8]>, out: &mut [u8]) -> Option<u32> {
    unsafe {
        let h = CreateFileW(w!("\\\\.\\LCD"), (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None).ok()?;
        let mut n = 0;
        let r = windows::Win32::System::IO::DeviceIoControl(h, code, input.map(|i| i.as_ptr() as *const _), input.map_or(0, |i| i.len() as u32), Some(out.as_mut_ptr() as *mut _), out.len() as u32, Some(&mut n), None);
        let _ = CloseHandle(h);
        r.ok().map(|_| n)
    }
}

/// Built-in screens only.
pub fn brightness() -> Option<f32> {
    let mut b = [0u8; 3];
    lcd(0x230498, None, &mut b).filter(|n| *n >= 3)?;
    Some(if battery().is_none_or(|b| b.1) { b[1] } else { b[2] } as f32 / 100.0)
}

pub fn set_brightness(v: f32) {
    let p = (v.clamp(0.01, 1.0) * 100.0) as u8;
    let _ = lcd(0x23049C, Some(&[3, p, p]), &mut []);
}

const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn dark() -> bool {
    let (mut v, mut n) = (1u32, 4u32);
    unsafe {
        let _ = RegGetValueW(HKEY_CURRENT_USER, PERSONALIZE, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut n));
    }
    v == 0
}

pub fn set_dark(on: bool) {
    let v = (!on as u32).to_le_bytes();
    unsafe {
        for n in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, PERSONALIZE, n, REG_DWORD.0, Some(v.as_ptr() as *const _), 4);
        }
        // Posted, so one frozen window can't hold this up.
        let _ = SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(w!("ImmersiveColorSet").as_ptr() as isize));
    }
}

/// Plays one of the sounds of your Windows sound scheme, start to end.
pub fn sound(name: &str) {
    use windows::Win32::Media::Audio::*;
    let n = crate::util::wide(name);
    unsafe {
        let _ = PlaySoundW(PCWSTR(n.as_ptr()), None, SND_ALIAS | SND_NODEFAULT | SND_SYSTEM | SND_SYNC);
    }
}

fn run_line() -> Option<String> {
    std::env::current_exe().ok().map(|e| format!("\"{}\"", e.display()))
}

pub fn autostart() -> bool {
    let mut b = [0u16; 600];
    let mut n = (b.len() * 2) as u32;
    let ok = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, w!("Notch"), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as *mut _), Some(&mut n)) }.is_ok();
    let got = String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)]);
    ok && run_line().is_some_and(|l| l.eq_ignore_ascii_case(&got))
}

pub fn set_autostart(on: bool) {
    unsafe {
        if on {
            let Some(l) = run_line() else { return };
            let w = crate::util::wide(&l);
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("Notch"), REG_SZ.0, Some(w.as_ptr() as *const _), (w.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("Notch"));
        }
    }
}

/// A game, film or presentation is filling the screen the pointer is on.
pub fn fullscreen() -> bool {
    unsafe {
        let f = GetForegroundWindow();
        let mut c = [0u16; 32];
        let n = GetClassNameW(f, &mut c).max(0) as usize;
        let c = String::from_utf16_lossy(&c[..n]);
        if f.is_invalid() || ["Progman", "WorkerW", "NotchMainWindow", "NotchTestWindow", "XamlExplorerHostIslandWindow"].contains(&c.as_str()) {
            return false;
        }
        let mut r = RECT::default();
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetWindowRect(f, &mut r).is_err() || !GetMonitorInfoW(MonitorFromWindow(f, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() {
            return false;
        }
        let s = GetWindowLongW(f, GWL_STYLE) as u32;
        // A maximized window with a hidden taskbar also covers the screen, but keeps its caption.
        s & WS_CAPTION.0 != WS_CAPTION.0 && r.left <= m.rcMonitor.left && r.top <= m.rcMonitor.top && r.right >= m.rcMonitor.right && r.bottom >= m.rcMonitor.bottom
    }
}

/// Bytes of private working set, the number Task Manager shows.
/// Hands memory that is free inside our heaps back to Windows.
pub fn tidy() {
    // HEAP_OPTIMIZE_RESOURCES_INFORMATION, version 1
    let how = [1u32, 0];
    unsafe {
        let _ = HeapSetInformation(None, HEAP_INFORMATION_CLASS(3), Some(how.as_ptr() as *const _), 8);
        if let Ok(h) = GetProcessHeap() {
            HeapCompact(h, HEAP_FLAGS(0));
        }
    }
}

pub fn trim() {
    unsafe {
        let _ = windows::Win32::System::ProcessStatus::EmptyWorkingSet(GetCurrentProcess());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_itself_is_out_of_bounds() {
        let sys = |n: &str| keep_out(n, Some(&format!("C:\\Windows\\System32\\{n}")), true);
        for n in ["svchost.exe", "explorer.exe", "lsass.exe", "dwm.exe", "RuntimeBroker.exe", "SearchHost.exe"] {
            assert!(sys(n), "{n}");
        }
        assert!(!sys("cmd.exe") && !sys("Taskmgr.exe"));
        assert!(!keep_out("chrome.exe", Some("C:\\Program Files\\Google\\chrome.exe"), true));
        assert!(keep_out("chrome.exe", Some("C:\\Program Files\\Google\\chrome.exe"), false));
        assert!(keep_out("guard.exe", None, true));
        assert!(keep_out("Notch.exe", Some("C:\\x\\Notch.exe"), true));
    }

    #[test]
    fn ends_only_what_it_was_told_to() {
        let mut c = std::process::Command::new("cmd").args(["/c", "ping -n 30 127.0.0.1 >nul"]).spawn().unwrap();
        let p = processes().into_iter().find(|p| p.pid == c.id()).unwrap();
        assert_eq!(p.parent, std::process::id());
        let g = |born: u64, locked: bool| Group { name: "x".into(), cpu: 0.0, mem: 0, pids: vec![(p.pid, born)], count: 1, window: false, locked, path: None };
        // Somebody else got the number since: hands off.
        assert_eq!(end_app(&g(p.born + 1, false)), (0, 0));
        assert_eq!(end_app(&g(p.born, true)), (0, 1));
        assert!(c.try_wait().unwrap().is_none());
        for k in processes().iter().filter(|q| q.parent == p.pid) {
            assert_eq!(end_app(&Group { pids: vec![(k.pid, k.born)], ..g(0, false) }).1, 0);
        }
        let _ = end_app(&g(p.born, false));
        assert!(c.wait().is_ok());
    }
}
