//! Finds documents by their name and by what is written in them. Runs in a helper process that
//! ends when it is done, so searching costs the notch nothing.
//!
//! Files and folders outside your own folders aren't in the index, so for those the drives are
//! walked, on several threads and only for a few seconds.
//!
//! Windows keeps an index of your files anyway; asking it takes a few milliseconds. Where the
//! index is switched off, the files themselves are read, through the same text filters.

use crate::convert::Obj;
use crate::film::sym;
use crate::util::{self, Say};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use windows::core::*;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows::Win32::Storage::IndexServer::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::PropertiesSystem::IInitializeWithStream;
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;

pub const DOCS: [&str; 24] = [
    "pdf", "docx", "doc", "docm", "rtf", "odt", "pptx", "ppt", "pptm", "odp", "xlsx", "xls", "xlsm", "ods", "csv", "txt", "md", "html", "htm", "epub", "one", "eml", "msg", "xps",
];

/// Folders full of files nobody wrote by hand.
const JUNK: [&str; 13] = ["node_modules", "target", "__pycache__", "venv", "site-packages", "appdata", "$recycle.bin", "vendor", "dist-packages", "bower_components", "obj", "windowsapps", "packages"];

fn junk(path: &str) -> bool {
    let p = path.to_lowercase();
    let mut parts = p.split(['\\', '/']).skip(1).peekable();
    while let Some(s) = parts.next() {
        let last = parts.peek().is_none();
        if s.starts_with('.') || s.starts_with("~$") || (!last && JUNK.contains(&s)) || (last && (s.ends_with(".lnk") || s.ends_with(".url") || s == "desktop.ini")) {
            return true;
        }
    }
    false
}

/// What was asked for: words to look for, and perhaps a kind of file ("invoice pdf").
#[derive(Debug, PartialEq)]
struct Ask {
    words: Vec<String>,
    kinds: Vec<&'static str>,
    /// "photos folder"
    folder: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    All,
    Docs,
    Files,
    Folders,
}

fn ask(q: &str) -> Ask {
    let clean: String = q.to_lowercase().chars().map(|c| if c.is_alphanumeric() || "-_.@+&#".contains(c) { c } else { ' ' }).collect();
    let mut words: Vec<String> = clean.split_whitespace().map(|w| w.trim_matches(['.', '-', '_']).to_string()).filter(|w| !w.is_empty()).take(8).collect();
    let (mut kinds, mut folder) = (vec![], false);
    if words.len() > 1 {
        words.retain(|w| {
            if ["folder", "folders", "directory"].contains(&w.as_str()) {
                folder = true;
                return false;
            }
            let k: &[&str] = match w.as_str() {
                "pdf" | "pdfs" => &["pdf"],
                "word" | "docx" => &["docx", "doc", "docm", "rtf", "odt"],
                "excel" | "xlsx" | "spreadsheet" => &["xlsx", "xls", "xlsm", "ods", "csv"],
                "powerpoint" | "ppt" | "pptx" | "slides" | "presentation" => &["pptx", "ppt", "pptm", "odp"],
                "photo" | "photos" | "picture" | "pictures" | "image" | "images" | "screenshot" => &["jpg", "jpeg", "png", "heic", "webp", "gif", "bmp"],
                "video" | "videos" => &["mp4", "mov", "mkv", "webm", "avi", "m4v", "wmv"],
                _ => return true,
            };
            kinds.extend_from_slice(k);
            false
        });
        if words.is_empty() {
            return Ask { words: clean.split_whitespace().take(1).map(String::from).collect(), kinds: vec![], folder: false };
        }
    }
    Ask { words, kinds, folder }
}

struct Found {
    path: String,
    inside: bool,
    text: String,
}

/// `--find turn docs|files|folders|all words…`
pub fn run(turn: &str, want: &str, q: &str) {
    let a = ask(q);
    let want = match want {
        "docs" => Want::Docs,
        "files" => Want::Files,
        "folders" => Want::Folders,
        _ if a.folder => Want::Folders,
        _ => Want::All,
    };
    let docs = want == Want::Docs;
    let list = |v: &[Found]| {
        let row = |f: &Found| format!("{}\u{1f}{}\u{1f}{}", f.inside as u8, f.path, f.text);
        util::say(Say::Found, &std::iter::once(turn.to_string()).chain(v.iter().map(row)).collect::<Vec<_>>().join("\n"));
    };
    if a.words.is_empty() && want == Want::All {
        return list(&[]);
    }
    if matches!(want, Want::Files | Want::Folders) {
        return names(&a, want, 30, 4000, &list);
    }
    let most = if docs { 24 } else { 8 };
    let index = if cfg!(feature = "dev") && std::env::var_os("NOTCH_NO_INDEX").is_some() { Err(Error::empty()) } else { indexed(&a, docs, most) };
    let mut v = match index {
        Ok(v) => v,
        Err(_) => return walked(&a, docs, most, &list),
    };
    list(&v);
    // Little by that name in your own folders: it may be somewhere else on the drives.
    if !docs && v.iter().filter(|f| !f.inside).count() < 3 && a.words.iter().any(|w| w.chars().count() > 2) {
        let more = Mutex::new(vec![]);
        names(&a, Want::All, 3, 1500, &|n| *more.lock().unwrap() = n.iter().map(|f| f.path.clone()).collect());
        let at = v.iter().filter(|f| !f.inside).count();
        for p in more.into_inner().unwrap().into_iter().rev() {
            if !v.iter().any(|f| f.path.eq_ignore_ascii_case(&p)) {
                v.insert(at, Found { path: p, inside: false, text: String::new() });
            }
        }
        list(&v);
    }
    // Then the lines around the words, which means opening the files.
    let start = Instant::now();
    let mut some = false;
    for f in v.iter_mut().filter(|f| f.inside).take(12) {
        if start.elapsed().as_millis() > 2500 {
            break;
        }
        if let Some(t) = passage(&f.path, &a.words, Duration::from_millis(700)) {
            f.text = t;
            some = true;
        }
    }
    if some {
        list(&v);
    }
}

// ---- files and folders by name, everywhere ----

/// Windows, the programs and other people's files: nothing in there is looked for by name.
const SYSTEM: [&str; 13] = ["windows", "program files", "program files (x86)", "programdata", "users", "recovery", "perflogs", "config.msi", "msocache", "windows.old", "$windows.~bt", "system volume information", "onedrivetemp"];

fn drives() -> Vec<PathBuf> {
    let set = unsafe { GetLogicalDrives() };
    // DRIVE_REMOVABLE and DRIVE_FIXED; a network that doesn't answer would hold up everything.
    (0..26).filter(|i| set >> i & 1 == 1).map(|i| format!("{}:\\", (b'A' + i as u8) as char)).filter(|d| matches!(unsafe { GetDriveTypeW(&HSTRING::from(d.as_str())) }, 2 | 3)).map(PathBuf::from).collect()
}

/// Newest and best first, from the index at once and then from the drives themselves.
fn names(a: &Ask, want: Want, most: usize, ms: u64, list: &dyn Fn(&[Found])) {
    let fits = |p: &str, dir: bool| match want {
        Want::Folders => dir,
        Want::Files => !dir && (a.kinds.is_empty() || a.kinds.contains(&util::ext(p).as_str())),
        _ => if a.kinds.is_empty() { true } else { !dir && a.kinds.contains(&util::ext(p).as_str()) },
    };
    let show = |v: &mut Vec<(i32, String)>| {
        v.sort_by_key(|n| -n.0);
        list(&v.iter().take(most).map(|n| Found { path: n.1.clone(), inside: false, text: String::new() }).collect::<Vec<_>>());
    };
    let mut had: HashSet<String> = HashSet::new();
    let mut got: Vec<(i32, String)> = vec![];
    let quick = if cfg!(feature = "dev") && std::env::var_os("NOTCH_NO_INDEX").is_some() { Err(Error::empty()) } else { by_index(a, want) };
    let known = quick.is_ok();
    for (i, p) in quick.unwrap_or_default().into_iter().enumerate() {
        if !junk(&p) && fits(&p, Path::new(&p).is_dir()) && had.insert(p.to_lowercase()) {
            // Without words they come newest first, and stay that way.
            got.push((if a.words.is_empty() { -(i as i32) } else { name_score(&p, &a.words) }, p));
        }
    }
    show(&mut got);
    if a.words.is_empty() {
        return;
    }
    let mut roots: VecDeque<PathBuf> = VecDeque::new();
    if !known {
        roots.push_back(util::home());
    }
    for d in drives() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if SYSTEM.contains(&n.as_str()) || n.starts_with(['$', '.']) {
                continue;
            }
            let dir = e.file_type().is_ok_and(|t| t.is_dir());
            let p = e.path().to_string_lossy().into_owned();
            if a.words.iter().all(|w| n.contains(w.as_str())) && fits(&p, dir) && had.insert(p.to_lowercase()) {
                got.push((name_score(&p, &a.words), p));
            }
            if dir {
                roots.push_back(e.path());
            }
        }
    }
    show(&mut got);
    let more: Mutex<Vec<String>> = Mutex::new(vec![]);
    let all = Mutex::new((had, got));
    let take = || {
        let new = std::mem::take(&mut *more.lock().unwrap());
        let mut g = all.lock().unwrap();
        let (had, got) = &mut *g;
        let n = got.len();
        for p in new {
            if !junk(&p) && had.insert(p.to_lowercase()) {
                got.push((name_score(&p, &a.words), p));
            }
        }
        if got.len() > n {
            show(got);
        }
    };
    walk(roots, 6, Duration::from_millis(ms), &take, &|p, n, dir| {
        if a.words.iter().all(|w| n.contains(w.as_str())) && fits(p, dir) {
            let mut m = more.lock().unwrap();
            // One word may be in a hundred thousand names; this is plenty to choose from.
            if m.len() < 4000 {
                m.push(p.to_string());
            }
        }
    });
    take();
}

/// Goes through folders on several threads, widest first, until the time is up. Now and then it
/// lets the caller show what there is so far.
fn walk(roots: VecDeque<PathBuf>, threads: usize, time: Duration, now: &dyn Fn(), each: &(dyn Fn(&str, &str, bool) + Sync)) {
    let start = Instant::now();
    let open = AtomicUsize::new(roots.len());
    let todo = Mutex::new(roots);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while open.load(Ordering::Acquire) > 0 && start.elapsed() < time {
                    let Some(d) = todo.lock().unwrap().pop_front() else {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    };
                    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                        let Ok(t) = e.file_type() else { continue };
                        let n = e.file_name().to_string_lossy().to_lowercase();
                        let dir = t.is_dir();
                        each(&e.path().to_string_lossy(), &n, dir);
                        // Links to other folders are neither files nor folders here, so nothing goes round in circles.
                        if dir && !n.starts_with(['.', '$']) && !JUNK.contains(&n.as_str()) {
                            open.fetch_add(1, Ordering::AcqRel);
                            todo.lock().unwrap().push_back(e.path());
                        }
                    }
                    open.fetch_sub(1, Ordering::AcqRel);
                }
            });
        }
        let mut last = 0;
        while open.load(Ordering::Acquire) > 0 && start.elapsed() < time {
            std::thread::sleep(Duration::from_millis(20));
            if start.elapsed().as_millis() / 350 > last {
                last = start.elapsed().as_millis() / 350;
                now();
            }
        }
    });
}

fn by_index(a: &Ask, want: Want) -> Result<Vec<String>> {
    let ix = Index::open()?;
    let only = if want == Want::Folders { "AND System.ItemType='Directory'".into() } else { kinds(&a.kinds) };
    let newest = "System.DateModified DESC";
    if a.words.is_empty() {
        return ix.paths(300, &only, newest);
    }
    let mut v = ix.paths(200, &format!("AND CONTAINS(System.FileName,'{}') {only}", contains(&a.words)), newest)?;
    let like: String = a.words.iter().map(|w| format!("AND System.FileName LIKE '%{}%' ", w.replace(['%', '_'], ""))).collect();
    v.extend(ix.paths(120, &format!("{like} {only}"), newest)?);
    Ok(v)
}

// ---- the index ----

struct Index(Obj);

impl Index {
    fn open() -> Result<Index> {
        let c = Obj::here("ADODB.Connection")?;
        c.call("Open", &["Provider=Search.CollatorDSO;Extended Properties='Application=Windows';".into()])?;
        Ok(Index(c))
    }
    /// Paths only; everything else is read from the files that are shown.
    fn paths(&self, most: usize, filter: &str, order: &str) -> Result<Vec<String>> {
        let sql = format!("SELECT TOP {most} System.ItemPathDisplay FROM SystemIndex WHERE SCOPE='file:' {filter} ORDER BY {order}");
        let r = self.0.obj("Execute", &[sql.as_str().into()])?;
        let f = r.obj("Fields", &[])?.obj("Item", &[VARIANT::from(0i32)])?;
        let mut v = vec![];
        while !bool::try_from(&r.call("EOF", &[])?)? {
            if let Ok(s) = BSTR::try_from(&f.call("Value", &[])?) {
                v.push(s.to_string());
            }
            r.call("MoveNext", &[])?;
        }
        Ok(v)
    }
}

fn kinds(k: &[&str]) -> String {
    if k.is_empty() {
        return String::new();
    }
    format!("AND ({})", k.iter().map(|k| format!("System.FileExtension='.{k}'")).collect::<Vec<_>>().join(" OR "))
}

/// Words made safe for the search language: letters, digits and a few signs are all that is left.
fn contains(words: &[String]) -> String {
    words.iter().map(|w| format!("\"{w}*\"")).collect::<Vec<_>>().join(" AND ")
}

fn indexed(a: &Ask, docs: bool, most: usize) -> Result<Vec<Found>> {
    let ix = Index::open()?;
    let only = if !a.kinds.is_empty() { kinds(&a.kinds) } else if docs { kinds(&DOCS) } else { String::new() };
    let newest = "System.DateModified DESC";
    let keep = |v: Vec<String>, inside: bool, n: usize, had: &mut HashSet<String>| -> Vec<Found> { v.into_iter().filter(|p| !junk(p) && had.insert(p.to_lowercase())).take(n).map(|path| Found { path, inside, text: String::new() }).collect() };
    let mut had = HashSet::new();
    if a.words.is_empty() {
        return Ok(keep(ix.paths(200, &only, newest)?, false, most, &mut had));
    }
    let c = contains(&a.words);
    let mut names = ix.paths(120, &format!("AND CONTAINS(System.FileName,'{c}') {only}"), newest)?;
    if names.iter().filter(|p| !junk(p)).count() < 4 {
        // The index knows whole words; this also finds "port" in "Report".
        let like: String = a.words.iter().map(|w| format!("AND System.FileName LIKE '%{}%' ", w.replace(['%', '_'], ""))).collect();
        names.extend(ix.paths(60, &format!("{like} {only}"), newest)?);
    }
    names.sort_by_key(|p| -name_score(p, &a.words));
    let mut out = keep(names, false, if docs { most * 2 / 3 } else { 4 }, &mut had);
    let inside = if a.kinds.is_empty() { kinds(&DOCS) } else { only };
    if a.words.iter().any(|w| w.chars().count() > 2) {
        out.extend(keep(ix.paths(80, &format!("AND CONTAINS(System.Search.Contents,'{c}') {inside}"), "System.Search.Rank DESC")?, true, most - out.len().min(most - 4), &mut had));
    }
    Ok(out)
}

/// What lies deep inside a program's folders is rarely what is meant.
fn depth(path: &str) -> i32 {
    let n = path.matches('\\').count() as i32;
    let home = path.to_lowercase().starts_with(&util::home().to_string_lossy().to_lowercase());
    if home { (n - 3).max(0) * 3 } else { (n - 1).max(0) * 35 }
}

fn name_score(path: &str, words: &[String]) -> i32 {
    let n = util::file_name(path).to_lowercase();
    let stem = n.rsplit_once('.').map_or(n.as_str(), |x| x.0);
    let mut s = -(n.chars().count().min(60) as i32) / 2;
    if stem == words.join(" ") {
        s += 80;
    }
    if words.first().is_some_and(|w| n.starts_with(w.as_str())) {
        s += 40;
    }
    s += 25 * words.iter().filter(|w| stem.split(|c: char| !c.is_alphanumeric()).any(|p| p == w.as_str())).count() as i32;
    if DOCS.contains(&util::ext(path).as_str()) {
        s += 30;
    }
    let age = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).map_or(999, |d| d.as_secs() / 86_400);
    s + if age < 7 { 25 } else if age < 60 { 12 } else { 0 } - depth(path)
}

// ---- without the index ----

fn walked(a: &Ask, docs: bool, most: usize, list: &dyn Fn(&[Found])) {
    let start = Instant::now();
    let h = util::home();
    let mut dirs: VecDeque<(PathBuf, u8)> = ["Desktop", "Documents", "Downloads", "OneDrive", "Pictures", "Videos", "Music"].iter().map(|d| (h.join(d), 0)).collect();
    let (mut names, mut read): (Vec<(i32, String)>, Vec<(SystemTime, String)>) = (vec![], vec![]);
    let fits = |e: &str| if !a.kinds.is_empty() { a.kinds.contains(&e) } else { !docs || DOCS.contains(&e) };
    while let Some((d, deep)) = dirs.pop_front() {
        if start.elapsed().as_millis() > 3000 {
            break;
        }
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = e.path().to_string_lossy().into_owned();
            let Ok(t) = e.file_type() else { continue };
            if junk(&path) || (t.is_dir() && JUNK.contains(&e.file_name().to_string_lossy().to_lowercase().as_str())) {
                continue;
            }
            let (n, x) = (e.file_name().to_string_lossy().to_lowercase(), util::ext(&path));
            if a.words.iter().all(|w| n.contains(w.as_str())) && (fits(&x) || (t.is_dir() && !docs && a.kinds.is_empty())) {
                names.push((name_score(&path, &a.words), path));
            } else if t.is_file() && DOCS.contains(&x.as_str()) && fits(&x) {
                read.push((e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH), path));
            }
            if t.is_dir() && deep < 7 {
                dirs.push_back((e.path(), deep + 1));
            }
        }
    }
    names.sort_by_key(|n| -n.0);
    let mut out: Vec<Found> = names.into_iter().take(if docs { most * 2 / 3 } else { 4 }).map(|n| Found { path: n.1, inside: false, text: String::new() }).collect();
    list(&out);
    if !a.words.iter().any(|w| w.chars().count() > 2) {
        return;
    }
    // Newest first: what is being looked for was usually worked on lately.
    read.sort_by_key(|r| std::cmp::Reverse(r.0));
    for (_, path) in read {
        if start.elapsed().as_secs() > 9 || out.len() >= most {
            break;
        }
        if let Some(text) = passage(&path, &a.words, Duration::from_millis(400)) {
            out.push(Found { path, inside: true, text });
            list(&out);
        }
    }
}

// ---- reading documents ----

fn class(key: &str) -> Result<GUID> {
    let mut b = [0u16; 64];
    let mut n = size_of_val(&b) as u32;
    unsafe {
        RegGetValueW(HKEY_CLASSES_ROOT, &HSTRING::from(key), None, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as *mut _), Some(&mut n)).ok()?;
        CLSIDFromString(PCWSTR(b.as_ptr()))
    }
}

/// The text filter Windows has for this kind of file.
unsafe fn filter(path: &str) -> Result<IFilter> {
    type Load = unsafe extern "system" fn(PCWSTR, *mut std::ffi::c_void, *mut *mut std::ffi::c_void) -> HRESULT;
    let load: Load = sym(w!("query.dll"), s!("LoadIFilter"))?;
    let (name, mut p) = (HSTRING::from(path), std::ptr::null_mut());
    if load(PCWSTR(name.as_ptr()), std::ptr::null_mut(), &mut p).is_ok() {
        return Ok(IFilter::from_raw(p));
    }
    // The one for PDF is only handed out to the indexer that way. It wants the contents, not a name.
    let h = class(&format!(".{}\\PersistentHandler", util::ext(path)))?;
    let f: IFilter = CoCreateInstance(&class(&format!("CLSID\\{{{h:?}}}\\PersistentAddinsRegistered\\{{89BCB740-6119-101A-BCB7-00DD010655AF}}"))?, None, CLSCTX_INPROC_SERVER)?;
    f.cast::<IInitializeWithStream>()?.Initialize(&SHCreateStreamOnFileEx(&name, 0x40, 0, false, None)?, 0)?;
    Ok(f)
}

/// The part of a document that holds the words. Uses the text filters Windows has for PDF,
/// Office, web pages and plain text; other programs may add more.
fn passage(path: &str, words: &[String], time: Duration) -> Option<String> {
    let start = Instant::now();
    let mut text = String::new();
    let mut done = |t: &str, last: bool| -> Option<Option<String>> {
        text.push_str(t);
        if text.len() > 6_000_000 || start.elapsed() > time {
            return Some(around(&text, words));
        }
        // Enough after the words to show some of what follows.
        (last || (text.len() > 400 && spot(&text[..floor(&text, text.len() - 300)], words).is_some())).then(|| around(&text, words))
    };
    if ["txt", "md", "csv", "html", "htm"].contains(&util::ext(path).as_str()) {
        let mut b = vec![];
        std::io::Read::read_to_end(&mut std::io::Read::take(std::fs::File::open(path).ok()?, 3 << 20), &mut b).ok()?;
        let t = if b.starts_with(&[0xff, 0xfe]) { crate::clip::utf16(&b[2..]) } else { String::from_utf8_lossy(&b).into_owned() };
        return done(&t, true)?;
    }
    unsafe {
        let f = filter(path).ok()?;
        let mut flags = 0;
        // Plain paragraphs, spaces and hyphens; the contents, not the properties.
        if f.Init(1 | 2 | 4 | 8, &[], &mut flags) != 0 {
            return None;
        }
        loop {
            let mut c = STAT_CHUNK::default();
            let r = f.GetChunk(&mut c);
            // No access or an embedded thing without a filter: the next chunk may be fine.
            if r == 0x8004170Bu32 as i32 || r == 0x80041707u32 as i32 {
                continue;
            }
            if r < 0 {
                return done("", true)?;
            }
            if c.flags.0 & CHUNK_TEXT.0 == 0 {
                continue;
            }
            if c.breakType != CHUNK_NO_BREAK {
                if let Some(r) = done(" ", false) {
                    return r;
                }
            }
            let mut b = [0u16; 4096];
            loop {
                let mut n = b.len() as u32;
                let r = f.GetText(&mut n, PWSTR(b.as_mut_ptr()));
                if r < 0 {
                    break;
                }
                let t = String::from_utf16_lossy(&b[..(n as usize).min(b.len())]);
                if let Some(r) = done(t.trim_end_matches('\0'), false) {
                    return r;
                }
                // FILTER_S_LAST_TEXT
                if r == 0x00041709 {
                    break;
                }
            }
        }
    }
}

fn floor(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Where a word begins that starts with the given one, ignoring case.
fn find_word(text: &str, w: &str) -> Option<usize> {
    let first = w.chars().next()?;
    let mut fresh = true;
    for (i, c) in text.char_indices() {
        if fresh && (c == first || c.to_lowercase().next() == Some(first)) {
            let mut a = text[i..].chars().flat_map(char::to_lowercase);
            if w.chars().all(|x| a.next() == Some(x)) {
                return Some(i);
            }
        }
        fresh = !c.is_alphanumeric();
    }
    None
}

/// Every word has to be there; the longest one says where to look.
fn spot(text: &str, words: &[String]) -> Option<usize> {
    let mut at = None;
    let mut long = 0;
    for w in words {
        let i = find_word(text, w)?;
        if w.len() > long {
            (long, at) = (w.len(), Some(i));
        }
    }
    at
}

fn around(text: &str, words: &[String]) -> Option<String> {
    let at = spot(text, words)?;
    let mut from = text[..at].char_indices().rev().nth(34).map_or(0, |c| c.0);
    if from > 0 {
        // Begin with a whole word.
        from += text[from..at].find(char::is_whitespace).map_or(0, |i| i + 1);
        from = floor(text, from.min(at));
    }
    let to = text[at..].char_indices().nth(130).map_or(text.len(), |c| at + c.0);
    let s = text[from..to].split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    Some(if from > 0 { format!("…{s}") } else { s })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn understands_what_is_asked() {
        assert_eq!(ask("Invoice March PDF"), Ask { words: w("invoice march"), kinds: vec!["pdf"], folder: false });
        assert_eq!(ask("pdf"), Ask { words: w("pdf"), kinds: vec![], folder: false });
        assert_eq!(ask("slides photos").words, w("slides"));
        assert_eq!(ask("tax folder"), Ask { words: w("tax"), kinds: vec![], folder: true });
        assert_eq!(ask("folder").words, w("folder"));
        // Nothing that could end the quoted words of the search language gets through.
        assert_eq!(contains(&ask("a'b\" OR 1=1) -- x").words), "\"a*\" AND \"b*\" AND \"or*\" AND \"1*\" AND \"1*\" AND \"x*\"");
    }

    #[test]
    fn leaves_machine_made_files_out() {
        assert!(junk("C:\\Users\\x\\app\\node_modules\\a\\readme.md") && junk("C:\\Users\\x\\.git\\notes.txt") && junk("C:\\x\\~$plan.docx") && junk("C:\\x\\App.lnk"));
        assert!(!junk("C:\\Users\\x\\Documents\\Plan.docx") && !junk("C:\\Users\\x\\Desktop\\target"));
    }

    #[test]
    fn walks_everything_once() {
        let d = std::env::temp_dir().join(format!("notch-walk-{}", std::process::id()));
        for i in 0..40 {
            std::fs::create_dir_all(d.join(format!("a{i}\\b\\c"))).unwrap();
            std::fs::write(d.join(format!("a{i}\\b\\Plan {i}.txt")), "x").unwrap();
        }
        std::fs::create_dir_all(d.join("node_modules\\plan")).unwrap();
        let seen = Mutex::new(vec![]);
        walk([d.clone()].into(), 4, Duration::from_secs(10), &|| {}, &|p, n, dir| if n.contains("plan") { seen.lock().unwrap().push((p.to_string(), dir)) });
        let mut v = seen.into_inner().unwrap();
        v.sort();
        v.dedup();
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(v.len(), 40);
        assert!(v.iter().all(|x| !x.1));
    }

    #[test]
    fn shows_the_words_in_their_place() {
        let t = "First some words that nobody asked for.\r\n\tThe Zürich invoice of March is due in April, all 1,200 of it.";
        assert_eq!(around(t, &w("invoice march")).unwrap(), "…nobody asked for. The Zürich invoice of March is due in April, all 1,200 of it.");
        assert_eq!(around(t, &w("zürich")).unwrap(), "…that nobody asked for. The Zürich invoice of March is due in April, all 1,200 of it.");
        assert_eq!(around(t, &w("voice")), None);
        assert_eq!(around("Invoice", &w("inv")).unwrap(), "Invoice");
        assert_eq!(around(t, &w("invoice june")), None);
    }
}
