//! Looking through folders inside the notch. A helper lists one folder and ends; the notch keeps
//! only the names it shows, and nothing at all once the page is left.

use crate::util::{self, Say};
use std::cmp::Ordering;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::time::Instant;
use windows::core::*;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows::Win32::UI::Shell::*;

/// More names than this help nobody in a list this small.
const MOST: usize = 400;
const SEP: char = '\u{1f}';

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    /// The whole path among the starting places, otherwise only the name.
    pub name: String,
    pub size: u64,
    pub dir: bool,
}

/// One folder. An empty `at` is where it starts: your own folders and the drives.
#[derive(Default)]
pub struct Files {
    pub at: String,
    pub rows: Vec<Item>,
    /// How many there are, shown or not.
    pub all: usize,
    pub done: bool,
    /// Windows didn't let us in, or it is gone.
    pub shut: bool,
    pub asked: Option<Instant>,
    turn: u32,
}

impl Files {
    pub fn look(&mut self, at: &str) {
        *self = Files { at: at.into(), turn: self.turn.wrapping_add(1), asked: Some(Instant::now()), ..Default::default() };
        util::helper(&["--list", &self.turn.to_string(), at]);
    }

    /// One step up. False at the start.
    pub fn up(&mut self) -> bool {
        let Some(to) = above(&self.at) else { return false };
        self.look(&to);
        true
    }

    /// Forgets the names but not the place, so the page opens where it was left.
    pub fn leave(&mut self) {
        *self = Files { at: std::mem::take(&mut self.at), turn: self.turn.wrapping_add(1), ..Default::default() };
    }

    pub fn told(&mut self, s: &str) {
        let mut l = s.split('\n');
        let head: Vec<&str> = l.next().unwrap_or("").split(SEP).collect();
        let [turn, ok, all] = head[..] else { return };
        if turn != self.turn.to_string() {
            return;
        }
        self.shut = ok != "1";
        self.all = all.parse().unwrap_or(0);
        self.rows = l.filter_map(|r| {
            let mut p = r.splitn(3, SEP);
            Some(Item { dir: p.next()? == "1", size: p.next()?.parse().ok()?, name: p.next()?.into() })
        }).collect();
        self.done = true;
    }

    pub fn path(&self, i: usize) -> Option<String> {
        let n = &self.rows.get(i)?.name;
        Some(if self.at.is_empty() { n.clone() } else { format!("{}\\{n}", self.at.trim_end_matches('\\')) })
    }
}

/// What a place is called in the list and in the heading.
pub fn title(path: &str) -> String {
    match path {
        "" => "Files".into(),
        p if p.len() == 3 && p.ends_with(":\\") => format!("Drive {}", &p[..2]),
        p => util::file_name(p),
    }
}

fn above(at: &str) -> Option<String> {
    let t = at.trim_end_matches('\\');
    match t.rsplit_once('\\') {
        Some((a, _)) if a.ends_with(':') => Some(format!("{a}\\")),
        Some((a, _)) => Some(a.into()),
        None => (!t.is_empty()).then(String::new),
    }
}

/// The order Explorer uses: "2" comes before "10".
fn order(a: &str, b: &str) -> Ordering {
    unsafe { StrCmpLogicalW(PCWSTR(util::wide(a).as_ptr()), PCWSTR(util::wide(b).as_ptr())) }.cmp(&0)
}

fn start() -> Vec<Item> {
    let own = [FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures, FOLDERID_Music, FOLDERID_Videos];
    let mut v: Vec<String> = own.iter().filter_map(|id| unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s
    }).filter(|p| Path::new(p).is_dir()).collect();
    let m = unsafe { GetLogicalDrives() };
    // Removable, fixed, network and disc, but no letters without anything behind them.
    v.extend((0..26).filter(|i| m >> i & 1 == 1).map(|i| format!("{}:\\", (b'A' + i) as char)).filter(|d| (2..=5).contains(&unsafe { GetDriveTypeW(PCWSTR(util::wide(d).as_ptr())) })));
    v.into_iter().map(|name| Item { name, size: 0, dir: true }).collect()
}

/// What is in a folder, folders first, without what Windows hides.
fn list(at: &Path) -> std::io::Result<Vec<Item>> {
    let mut v: Vec<Item> = std::fs::read_dir(at)?.flatten().filter_map(|e| {
        let m = e.metadata().ok()?;
        // Hidden or system
        if m.file_attributes() & 6 != 0 {
            return None;
        }
        // A link to a folder counts as one.
        let dir = m.is_dir() || (m.file_type().is_symlink() && e.path().is_dir());
        // A name that isn't proper text could not be opened by it later.
        Some(Item { name: e.file_name().into_string().ok()?, size: if dir { 0 } else { m.len() }, dir })
    }).collect();
    v.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| order(&a.name, &b.name)));
    Ok(v)
}

/// `--list turn place`
pub fn run(turn: &str, at: &str) {
    let got = if at.is_empty() { Ok(start()) } else { list(Path::new(at)) };
    let (ok, v) = got.map_or((0, vec![]), |v| (1, v));
    let head = format!("{turn}{SEP}{ok}{SEP}{}", v.len());
    let rows = v.iter().take(MOST).map(|r| format!("{}{SEP}{}{SEP}{}", r.dir as u8, r.size, r.name));
    util::say(Say::Listed, &std::iter::once(head).chain(rows).collect::<Vec<_>>().join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn goes_up_to_the_start() {
        assert_eq!(above("C:\\a\\b"), Some("C:\\a".into()));
        assert_eq!(above("C:\\a"), Some("C:\\".into()));
        assert_eq!(above("C:\\"), Some(String::new()));
        assert_eq!(above(""), None);
    }
    #[test]
    fn folders_first_and_numbers_in_order() {
        let d = std::env::temp_dir().join(format!("notch-files-{}", std::process::id()));
        std::fs::create_dir_all(d.join("zoo")).unwrap();
        for n in ["10.txt", "2.txt", "B, c & d.txt"] {
            std::fs::write(d.join(n), "abc").unwrap();
        }
        let v = list(&d).unwrap();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(v.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["zoo", "2.txt", "10.txt", "B, c & d.txt"]);
        assert!(v[0].dir && v[1].size == 3);
        assert!(list(&d).is_err());
    }
    #[test]
    fn listens_only_to_the_last_question() {
        let mut f = Files { at: "C:\\x".into(), turn: 7, ..Default::default() };
        f.told("6\u{1f}1\u{1f}1\n0\u{1f}5\u{1f}old.txt");
        assert!(!f.done && f.rows.is_empty());
        f.told("7\u{1f}1\u{1f}900\n1\u{1f}0\u{1f}sub\n0\u{1f}5\u{1f}a.txt");
        assert!(f.done && !f.shut && f.all == 900 && f.rows.len() == 2);
        assert_eq!(f.path(1).unwrap(), "C:\\x\\a.txt");
        f.leave();
        assert!(f.at == "C:\\x" && f.rows.is_empty() && !f.done);
    }
}
