//! What fills the disk. A helper adds up every folder of one place on several threads and
//! reports as it goes; the notch only keeps the rows it shows.

use crate::util::{self, Say};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;

const MOST: usize = 60;
const SEP: char = '\u{1f}';

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub path: String,
    pub size: u64,
    pub dir: bool,
}

impl Row {
    pub fn name(&self) -> String {
        match util::file_name(&self.path) {
            n if n.eq_ignore_ascii_case("$recycle.bin") => "Recycle Bin".into(),
            _ if self.path.len() == 3 => format!("Drive {}", self.path.trim_end_matches('\\')),
            n => n,
        }
    }
    pub fn bin(&self) -> bool {
        self.path.to_lowercase().ends_with(":\\$recycle.bin")
    }
}

/// One place and what is in it. An empty `at` lists the drives.
#[derive(Default)]
pub struct View {
    pub at: String,
    pub rows: Vec<Row>,
    pub sum: u64,
    /// What Windows says is used on the whole drive, if this is one.
    pub used: u64,
    pub files: u64,
    pub done: bool,
}

#[derive(Default)]
pub struct Disk {
    pub now: View,
    pub before: Vec<View>,
    turn: u32,
    pub sure: Option<(String, Instant)>,
    pub note: Option<(String, Instant)>,
}

impl Disk {
    pub fn look(&mut self, at: &str) {
        self.sure = None;
        let old = std::mem::replace(&mut self.now, View { at: at.into(), ..Default::default() });
        // Half a count is worth nothing later.
        if old.done {
            self.before.push(old);
        }
        self.ask();
    }

    fn ask(&mut self) {
        self.turn = self.turn.wrapping_add(1);
        util::helper(&["--sizes", &self.turn.to_string(), &self.now.at]);
    }

    /// One step up. False if there is none.
    pub fn up(&mut self) -> bool {
        self.sure = None;
        let Some(to) = above(&self.now.at, drives().len()) else { return false };
        self.turn = self.turn.wrapping_add(1);
        match self.before.pop() {
            Some(v) if v.at.eq_ignore_ascii_case(&to) => self.now = v,
            _ => {
                self.before.clear();
                self.now = View { at: to, ..Default::default() };
                self.ask();
            }
        }
        true
    }

    /// Forgets everything; a helper still counting hears that nobody listens.
    pub fn leave(&mut self) {
        *self = Disk { turn: self.turn.wrapping_add(1), ..Default::default() };
    }

    /// News from the helper. False tells it to stop.
    pub fn told(&mut self, s: &str, hold: bool) -> bool {
        let mut l = s.split('\n');
        let head: Vec<&str> = l.next().unwrap_or("").split(SEP).collect();
        let [turn, done, sum, used, files] = head[..] else { return false };
        if turn != self.turn.to_string() {
            return false;
        }
        let n = |s: &str| s.parse().unwrap_or(0);
        let mut rows: Vec<Row> = l.filter_map(|r| r.split_once(SEP).and_then(|(size, r)| r.split_once(SEP).map(|(d, p)| Row { path: p.into(), size: n(size), dir: d == "1" }))).collect();
        // Rows must not swap places under a mouse that is about to click.
        if hold {
            let at = |p: &str| self.now.rows.iter().position(|o| o.path == p).unwrap_or(usize::MAX);
            rows.sort_by_cached_key(|r| at(&r.path));
        }
        self.now = View { at: std::mem::take(&mut self.now.at), rows, sum: n(sum), used: n(used), files: n(files), done: done == "1" };
        true
    }

    /// What became of something on its way to the bin.
    pub fn gone(&mut self, s: &str) {
        let (ok, path) = s.split_once('\n').unwrap_or((s, ""));
        if ok == "1" {
            for v in self.before.iter_mut().chain([&mut self.now]) {
                if let Some(i) = v.rows.iter().position(|r| r.path == path) {
                    let r = v.rows.remove(i);
                    v.sum = v.sum.saturating_sub(r.size);
                }
            }
            // The places above it were counted with it.
            self.before.clear();
            self.note = Some(("In the Recycle Bin. Empty that to get the space back".into(), Instant::now()));
        } else {
            self.note = Some((format!("{} couldn't be moved to the Recycle Bin", util::file_name(path)), Instant::now()));
        }
    }
}

fn above(at: &str, drives: usize) -> Option<String> {
    let t = at.trim_end_matches('\\');
    match t.rsplit_once('\\') {
        Some((a, _)) if a.ends_with(':') => Some(format!("{a}\\")),
        Some((a, _)) => Some(a.into()),
        None if !t.is_empty() && drives > 1 => Some(String::new()),
        None => None,
    }
}

pub fn drives() -> Vec<String> {
    let m = unsafe { GetLogicalDrives() };
    (0..26).filter(|i| m >> i & 1 == 1).map(|i| format!("{}:\\", (b'A' + i) as char)).filter(|d| unsafe { GetDriveTypeW(PCWSTR(util::wide(d).as_ptr())) } == 3).collect()
}

fn used(root: &str) -> u64 {
    let (mut all, mut free) = (0, 0);
    let _ = unsafe { GetDiskFreeSpaceExW(PCWSTR(util::wide(root).as_ptr()), None, Some(&mut all), Some(&mut free)) };
    all - free.min(all)
}

/// May this be thrown away from here? Only things of the user's own: below their folder, none of
/// the folders Windows or programs count on, and nothing that lives in a cloud.
pub fn may_go(path: &str, home: &Path) -> bool {
    let (p, h) = (path.to_lowercase(), home.to_string_lossy().to_lowercase());
    let Some(rest) = p.strip_prefix(h.trim_end_matches('\\')).and_then(|r| r.strip_prefix('\\')) else { return false };
    let parts: Vec<&str> = rest.split('\\').collect();
    if parts.iter().any(|x| x.is_empty() || x.trim_end_matches(['.', ' ']) != *x || x.contains(['/', ':', '*', '?', '\0'])) {
        return false;
    }
    const OWN: [&str; 14] = ["desktop", "documents", "downloads", "music", "pictures", "videos", "saved games", "contacts", "favorites", "links", "searches", "3d objects", "public", "appdata"];
    let first = parts[0];
    if first == "appdata" || first.starts_with(['.', '$']) || first.starts_with("onedrive") || first.starts_with("ntuser") || (parts.len() == 1 && OWN.contains(&first)) {
        return false;
    }
    // Not the notch itself.
    !std::env::current_exe().is_ok_and(|e| (e.to_string_lossy().to_lowercase() + "\\").starts_with(&(p + "\\")))
}

/// `--recycle path`: to the Recycle Bin, never past it without Windows asking.
pub fn recycle(path: &str) {
    use windows::Win32::UI::Shell::*;
    let home = util::home();
    // A link on the way would lead somewhere else.
    let linked = Path::new(path).ancestors().take_while(|a| a.starts_with(&home) && *a != home).any(|a| a.symlink_metadata().map_or(true, |m| m.file_type().is_symlink()));
    let ok = may_go(path, &home) && !linked && {
        let from: Vec<u16> = path.encode_utf16().chain([0, 0]).collect();
        let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: PCWSTR(from.as_ptr()), fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT).0 as u16, ..Default::default() };
        unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() && !Path::new(path).exists() }
    };
    util::say(Say::Binned, &format!("{}\n{path}", ok as u8));
}

/// `--sizes turn place`
pub fn run(turn: &str, at: &str) {
    let tell = |done: bool, sum: u64, all: u64, files: u64, rows: &[Row]| {
        let head = format!("{turn}{SEP}{}{SEP}{sum}{SEP}{all}{SEP}{files}", done as u8);
        util::said(Say::Sizes, &std::iter::once(head).chain(rows.iter().map(|r| format!("{}{SEP}{}{SEP}{}", r.size, r.dir as u8, r.path))).collect::<Vec<_>>().join("\n")) == 2
    };
    if at.is_empty() {
        let mut v: Vec<Row> = drives().into_iter().map(|d| Row { size: used(&d), path: d, dir: true }).collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.size));
        tell(true, v.iter().map(|r| r.size).sum(), 0, 0, &v);
        return;
    }
    let all = if at.len() == 3 { used(at) } else { 0 };
    // Whoever is working on something must not feel this.
    unsafe {
        use windows::Win32::System::Threading::*;
        let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 12);
    count(Path::new(at), threads, &|done, rows, files| {
        let mut v: Vec<Row> = rows.iter().filter(|r| r.size > 0).cloned().collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.size));
        let sum = v.iter().map(|r| r.size).sum();
        v.truncate(MOST);
        tell(done, sum, all, files, &v)
    });
}

#[cfg(feature = "dev")]
pub fn time(at: &str, threads: usize) {
    let t = Instant::now();
    count(Path::new(at), threads, &|done, r, n| {
        if done || t.elapsed().as_secs() > 25 {
            println!("{at} x{threads}: {:.2} s, {n} files, {:.2} GB{}", t.elapsed().as_secs_f32(), r.iter().map(|r| r.size).sum::<u64>() as f64 / 1073741824.0, if done { "" } else { " (stopped)" });
        }
        done || t.elapsed().as_secs() <= 25
    });
}

struct Entry {
    name: Vec<u16>,
    size: u64,
    dir: bool,
    /// Its real size on the disk has to be asked for.
    odd: bool,
}

fn list(dir: &[u16], each: &mut dyn FnMut(Entry)) {
    let pat: Vec<u16> = dir.iter().copied().chain("\\*".encode_utf16()).chain([0]).collect();
    let mut f = WIN32_FIND_DATAW::default();
    unsafe {
        let Ok(h) = FindFirstFileExW(PCWSTR(pat.as_ptr()), FindExInfoBasic, &mut f as *mut _ as *mut _, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH) else { return };
        loop {
            let n = &f.cFileName[..f.cFileName.iter().position(|c| *c == 0).unwrap_or(260)];
            let a = f.dwFileAttributes;
            let dir = a & 0x10 != 0;
            // Links lead to things counted elsewhere. Folders of a cloud drive are marked the same way but are real.
            let link = a & 0x400 != 0 && dir && f.dwReserved0 & 0xffff0fff != 0x9000001a;
            // Files that are only in the cloud take up nothing here.
            let away = !dir && a & (0x1000 | 0x40000 | 0x400000) != 0;
            if n != [46] && n != [46, 46] && !link && !away {
                each(Entry { name: n.to_vec(), size: if dir { 0 } else { (f.nFileSizeHigh as u64) << 32 | f.nFileSizeLow as u64 }, dir, odd: a & (0x200 | 0x800) != 0 });
            }
            if FindNextFileW(h, &mut f).is_err() {
                break;
            }
        }
        let _ = FindClose(h);
    }
}

fn on_disk(path: &[u16], size: u64) -> u64 {
    let p: Vec<u16> = path.iter().copied().chain([0]).collect();
    let mut hi = 0;
    unsafe {
        match GetCompressedFileSizeW(PCWSTR(p.as_ptr()), Some(&mut hi)) {
            u32::MAX if GetLastError() != NO_ERROR => size,
            lo => (hi as u64) << 32 | lo as u64,
        }
    }
}

/// True if the same file has a second name somewhere else.
fn shared(path: &[u16]) -> bool {
    let p: Vec<u16> = path.iter().copied().chain([0]).collect();
    unsafe {
        let Ok(h) = CreateFileW(PCWSTR(p.as_ptr()), 0x80, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, None) else { return false };
        let mut i = BY_HANDLE_FILE_INFORMATION::default();
        let ok = GetFileInformationByHandle(h, &mut i).is_ok();
        let _ = CloseHandle(h);
        ok && i.nNumberOfLinks > 1
    }
}

/// Adds up everything in `at`. `tell` gets the rows now and then, and ends it all by saying false.
fn count(at: &Path, threads: usize, tell: &dyn Fn(bool, &[Row], u64) -> bool) {
    let join = |a: &[u16], b: &[u16]| -> Vec<u16> { a.iter().copied().chain([92]).chain(b.iter().copied()).collect() };
    // With this in front, paths may be longer than 260 characters.
    let root: Vec<u16> = "\\\\?\\".encode_utf16().chain(at.to_string_lossy().trim_end_matches('\\').encode_utf16()).collect();
    let mut rows = vec![];
    let mut todo: Vec<(Vec<u16>, usize, bool)> = vec![];
    list(&root, &mut |e| {
        let p = join(&root, &e.name);
        if e.dir {
            todo.push((p.clone(), rows.len(), false));
        }
        let size = if e.odd && !e.dir { on_disk(&p, e.size) } else { e.size };
        rows.push(Row { path: at.join(PathBuf::from(String::from_utf16_lossy(&e.name))).to_string_lossy().into_owned(), size, dir: e.dir });
    });
    let sizes: Vec<AtomicU64> = rows.iter().map(|r| AtomicU64::new(r.size)).collect();
    let files = AtomicU64::new(rows.iter().filter(|r| !r.dir).count() as u64);
    let open = AtomicUsize::new(todo.len());
    // Windows keeps its parts here and gives most of them a second name in System32.
    let store: Vec<u16> = "\\windows\\winsxs".encode_utf16().collect();
    let is_store = |p: &[u16]| p.len() == store.len() + 6 && String::from_utf16_lossy(&p[6..]).to_lowercase().encode_utf16().eq(store.iter().copied());
    for t in &mut todo {
        t.2 = String::from_utf16_lossy(&t.0).to_lowercase().contains(":\\windows\\winsxs");
    }
    let todo = Mutex::new(VecDeque::from(todo));
    let snap = || rows.iter().zip(&sizes).map(|(r, s)| Row { size: s.load(Ordering::Relaxed), ..r.clone() }).collect::<Vec<_>>();
    let stop = AtomicUsize::new(0);
    std::thread::scope(|s| {
        let (open, todo, stop, sizes, files) = (&open, &todo, &stop, &sizes, &files);
        for i in 0..threads {
            s.spawn(move || {
                while open.load(Ordering::Acquire) > 0 && stop.load(Ordering::Relaxed) == 0 {
                    // Half of them go wide, so every row grows from the start. The others go deep,
                    // which keeps the list of what is left short.
                    let next = {
                        let mut q = todo.lock().unwrap();
                        if i % 2 == 0 && q.len() < 20_000 { q.pop_front() } else { q.pop_back() }
                    };
                    let Some((d, top, twice)) = next else {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    };
                    let (mut sum, mut n, mut more): (u64, u64, Vec<_>) = (0, 0, vec![]);
                    list(&d, &mut |e| {
                        if e.dir {
                            let p = join(&d, &e.name);
                            let t = twice || is_store(&p);
                            more.push((p, top, t));
                        } else {
                            n += 1;
                            sum += match () {
                                _ if e.odd => on_disk(&join(&d, &e.name), e.size),
                                _ if twice && shared(&join(&d, &e.name)) => 0,
                                _ => e.size,
                            };
                        }
                    });
                    sizes[top].fetch_add(sum, Ordering::Relaxed);
                    files.fetch_add(n, Ordering::Relaxed);
                    open.fetch_add(more.len(), Ordering::AcqRel);
                    todo.lock().unwrap().extend(more);
                    open.fetch_sub(1, Ordering::AcqRel);
                }
            });
        }
        let mut last = Instant::now();
        while open.load(Ordering::Acquire) > 0 {
            std::thread::sleep(Duration::from_millis(10));
            if last.elapsed().as_millis() > 400 {
                last = Instant::now();
                if !tell(false, &snap(), files.load(Ordering::Relaxed)) {
                    stop.store(1, Ordering::Relaxed);
                    return;
                }
            }
        }
    });
    if stop.load(Ordering::Relaxed) == 0 {
        tell(true, &snap(), files.load(Ordering::Relaxed));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_everything_up() {
        let d = std::env::temp_dir().join(format!("notch-disk-{}", std::process::id()));
        for i in 0..30 {
            std::fs::create_dir_all(d.join(format!("a\\b{i}\\c"))).unwrap();
            std::fs::write(d.join(format!("a\\b{i}\\c\\x.bin")), vec![1u8; 1000 + i]).unwrap();
        }
        std::fs::create_dir_all(d.join("empty")).unwrap();
        std::fs::write(d.join("one.bin"), vec![1u8; 7]).unwrap();
        // A path longer than Windows usually allows.
        let long = PathBuf::from(format!("\\\\?\\{}\\long\\{}\\{}", d.display(), "l".repeat(120), "m".repeat(120)));
        std::fs::create_dir_all(&long).unwrap();
        std::fs::write(long.join("deep.bin"), vec![1u8; 5000]).unwrap();
        // A link back to the top must not go round in circles.
        let _ = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join("a\\loop")).arg(&d).output();
        let out = Mutex::new((vec![], 0));
        count(&d, 4, &|done, r, n| {
            if done {
                *out.lock().unwrap() = (r.to_vec(), n);
            }
            true
        });
        let (r, n) = out.into_inner().unwrap();
        let _ = std::fs::remove_dir(d.join("a\\loop"));
        std::fs::remove_dir_all(format!("\\\\?\\{}", d.display())).unwrap();
        let size = |n: &str| r.iter().find(|r| r.name() == n).unwrap().size;
        assert_eq!((size("a"), size("one.bin"), size("empty"), size("long"), n), (30_435, 7, 0, 5000, 32));
    }

    #[test]
    fn only_own_things_may_go() {
        let h = Path::new("C:\\Users\\sam");
        for y in ["C:\\Users\\sam\\Downloads\\film.mkv", "c:\\users\\SAM\\Desktop\\old stuff", "C:\\Users\\sam\\projects", "C:\\Users\\sam\\Documents\\a\\b.txt"] {
            assert!(may_go(y, h), "{y}");
        }
        for n in [
            "C:\\Users\\sam", "C:\\Users\\sam\\", "C:\\Users\\sam\\Downloads", "C:\\Users\\sam\\documents", "C:\\Users\\sam\\AppData\\Local\\x", "C:\\Users\\sam\\AppData", "C:\\Users\\sam\\.ssh",
            "C:\\Users\\sam\\.ssh\\id", "C:\\Users\\sam\\OneDrive\\a.txt", "C:\\Users\\sam\\OneDrive - Work\\a", "C:\\Users\\sam\\ntuser.dat", "C:\\Users\\samantha\\x", "C:\\Windows", "C:\\", "",
            "C:\\Users\\sam\\Downloads\\..\\..\\x", "C:\\Users\\sam\\Downloads\\*", "C:\\Users\\sam\\Downloads\\x\\", "C:\\Users\\sam\\Downloads/x", "C:\\Users\\sam\\Downloads.", "D:\\film.mkv",
        ] {
            assert!(!may_go(n, h), "{n}");
        }
    }

    #[test]
    fn goes_up_step_by_step() {
        assert_eq!(above("C:\\Users\\sam", 1).as_deref(), Some("C:\\Users"));
        assert_eq!(above("C:\\Users", 1).as_deref(), Some("C:\\"));
        assert_eq!((above("C:\\", 1), above("C:\\", 2).as_deref(), above("", 2)), (None, Some(""), None));
    }

    #[test]
    fn listens_only_to_the_last_question() {
        let mut d = Disk { turn: 4, now: View { at: "C:\\".into(), ..Default::default() }, ..Default::default() };
        let say = |t: u32, done: u8| format!("{t}{SEP}{done}{SEP}30{SEP}99{SEP}2\n20{SEP}1{SEP}C:\\a\n10{SEP}0{SEP}C:\\b.txt");
        assert!(!d.told(&say(3, 1), false) && d.now.rows.is_empty());
        assert!(d.told(&say(4, 0), false) && !d.now.done);
        assert_eq!((d.now.rows[0].clone(), d.now.sum, d.now.used), (Row { path: "C:\\a".into(), size: 20, dir: true }, 30, 99));
        d.gone("1\nC:\\a");
        assert_eq!((d.now.rows.len(), d.now.sum), (1, 10));
        d.gone("0\nC:\\b.txt");
        assert_eq!(d.now.rows.len(), 1);
    }
}
