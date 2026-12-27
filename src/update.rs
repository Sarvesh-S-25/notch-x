//! New versions from the project's releases on GitHub. `notch --update` looks, fetches the installer
//! and checks it against its fingerprint; the notch runs it once nobody needs the notch.

use crate::json::Json;
use crate::util::{self, Say};
use crate::{net, store};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const REPO: &str = "Sarvesh-S-25/notch-x";
const FILE: &str = "Notch-Setup.exe";
const SEP: char = '\u{1f}';
/// Nobody has touched the PC for this long before the notch restarts by itself.
const AWAY: u32 = 15 * 60_000;
const AGAIN: Duration = Duration::from_secs(12 * 3600);

#[derive(Clone, PartialEq, Debug, Default)]
pub enum State {
    #[default]
    Unknown,
    Looking,
    Latest,
    /// The installer is here and whole.
    Ready(String, PathBuf),
    /// There is one, but this copy wasn't installed, so it can't replace itself.
    Out(String),
    Failed(String),
}

pub struct Update {
    pub state: State,
    next: Instant,
}

pub fn version() -> String {
    #[cfg(feature = "dev")]
    if let Ok(v) = std::env::var("NOTCH_VERSION") {
        return v;
    }
    env!("CARGO_PKG_VERSION").into()
}

/// The installer leaves its remover beside the program. Copies from the zip have none.
fn installed() -> bool {
    std::env::current_exe().is_ok_and(|e| e.with_file_name("Uninstall.exe").is_file())
}

fn folder() -> PathBuf {
    util::cache_dir("update")
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    let mut i = v.trim().trim_start_matches('v').split('.').map(|n| n.parse().ok());
    let r = [i.next()??, i.next()??, i.next()??];
    i.next().is_none().then_some(r)
}

/// Previews and anything else that isn't three plain numbers never count as newer.
fn newer(v: &str, than: &str) -> bool {
    matches!((numbers(v), numbers(than)), (Some(a), Some(b)) if a > b)
}

impl Default for Update {
    fn default() -> Self {
        let soon = if cfg!(feature = "dev") { 2 } else { 120 };
        Update { state: State::Unknown, next: Instant::now() + Duration::from_secs(soon) }
    }
}

impl Update {
    /// What this version replaced, told once. Installers that have done their work are thrown away.
    pub fn begin(&mut self) -> Option<String> {
        let (now, was) = (version(), store::read("version.txt"));
        if was.trim() != now {
            store::write("version.txt", &now);
        }
        for f in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
            let n = f.file_name().to_string_lossy().into_owned();
            if n.strip_prefix("Notch-").and_then(|n| n.strip_suffix(".exe")).is_some_and(|v| !newer(v, &now)) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        newer(&now, was.trim()).then_some(now)
    }

    pub fn look(&mut self) {
        self.next = Instant::now() + AGAIN;
        if self.state != State::Looking {
            self.state = if util::helper(&["--update", if installed() { "fetch" } else { "" }]) { State::Looking } else { State::Failed("Looking for updates didn't start".into()) };
        }
    }

    pub fn due(&self) -> bool {
        Instant::now() >= self.next
    }

    pub fn told(&mut self, s: &str) {
        let v: Vec<&str> = s.split(SEP).collect();
        self.state = match v[..] {
            ["ready", v, p] => State::Ready(v.into(), p.into()),
            ["out", v] => State::Out(v.into()),
            ["latest"] => State::Latest,
            ["failed", why] => State::Failed(why.into()),
            _ => return,
        };
    }

    /// Whether the installer may run by itself. One that was tried and changed nothing isn't tried again.
    pub fn may_run(&self) -> bool {
        matches!(&self.state, State::Ready(v, _) if store::read("tried.txt").trim() != v) && away()
    }

    /// Starts the installer, which ends this notch and starts the new one.
    pub fn run(&mut self) {
        let State::Ready(v, p) = &self.state else { return };
        #[cfg(feature = "dev")]
        let p = &std::env::var_os("NOTCH_UPDATE").map(PathBuf::from).unwrap_or(p.clone());
        store::write("tried.txt", v);
        if std::process::Command::new(p).args(["--quiet", "--updated"]).spawn().is_err() {
            self.state = State::Failed("The update couldn't be started".into());
        }
    }
}

fn away() -> bool {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    if cfg!(feature = "dev") {
        return std::env::var_os("NOTCH_AWAY").is_some();
    }
    let mut i = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe { GetLastInputInfo(&mut i).as_bool() && GetTickCount().wrapping_sub(i.dwTime) > AWAY }
}

struct Found {
    version: String,
    path: String,
    size: u64,
    sha: String,
}

/// The newest release and its installer, if everything about it is as it should be.
fn read(doc: &str) -> Option<Found> {
    let d = Json::parse(doc)?;
    let version = d.text("tag_name")?.trim_start_matches('v').to_string();
    numbers(&version)?;
    let a = d.get("assets")?.list().iter().find(|a| a.text("name") == Some(FILE))?;
    let path = a.text("browser_download_url")?.strip_prefix("https://github.com")?;
    let sha = a.text("digest")?.strip_prefix("sha256:")?.to_lowercase();
    let Json::Raw(size) = a.get("size")? else { return None };
    (path.starts_with(&format!("/{REPO}/releases/download/")) && sha.len() == 64).then_some(Found { version, path: path.into(), size: size.parse().ok()?, sha })
}

fn whole(b: &[u8], f: &Found) -> bool {
    let sum: String = ring::digest::digest(&ring::digest::SHA256, b).as_ref().iter().map(|b| format!("{b:02x}")).collect();
    b.len() as u64 == f.size && sum == f.sha
}

pub fn run(fetch: bool) {
    let s = match search(fetch) {
        Ok(v) => v.join(&SEP.to_string()),
        Err(why) => format!("failed{SEP}{why}"),
    };
    util::say(Say::Update, &s);
}

fn search(fetch: bool) -> std::result::Result<Vec<String>, &'static str> {
    let doc = net::fetch("api.github.com", &format!("/repos/{REPO}/releases/latest"), 2_000_000).and_then(|b| String::from_utf8(b).ok()).ok_or("GitHub couldn't be reached")?;
    let f = read(&doc).ok_or("The newest release has no installer to use")?;
    if !newer(&f.version, &version()) {
        return Ok(vec!["latest".into()]);
    }
    if !fetch {
        return Ok(vec!["out".into(), f.version]);
    }
    let to = folder().join(format!("Notch-{}.exe", f.version));
    if !std::fs::read(&to).is_ok_and(|b| whole(&b, &f)) {
        let b = net::fetch("github.com", &f.path, 100_000_000).ok_or("The update couldn't be downloaded")?;
        if !whole(&b, &f) {
            return Err("The update didn't arrive whole");
        }
        store::write_to(&to, &b);
        if !std::fs::read(&to).is_ok_and(|b| whole(&b, &f)) {
            return Err("The update couldn't be saved");
        }
    }
    Ok(vec!["ready".into(), f.version, to.to_string_lossy().into_owned()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_steps_forward() {
        for (a, b, r) in [("1.1.0", "1.0.0", true), ("v1.0.10", "1.0.9", true), ("2.0.0", "1.9.9", true), ("1.0.0", "1.0.0", false), ("0.9.9", "1.0.0", false), ("1.2.0-beta", "1.0.0", false), ("1.2", "1.0.0", false), ("1.2.3.4", "1.0.0", false), ("", "1.0.0", false), ("1.1.0", "", false)] {
            assert_eq!(newer(a, b), r, "{a} {b}");
        }
    }

    #[test]
    fn takes_only_our_own_installer() {
        let d = |tag: &str, name: &str, url: &str, dig: &str| format!(r#"{{"tag_name":"{tag}","assets":[{{"name":"SHA256.txt"}},{{"name":"{name}","size":3,"digest":{dig},"browser_download_url":"{url}"}}]}}"#);
        let url = "https://github.com/Sarvesh-S-25/notch-x/releases/download/v1.2.0/Notch-Setup.exe";
        // The fingerprint of "abc".
        let sha = "\"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\"";
        let f = read(&d("v1.2.0", FILE, url, sha)).unwrap();
        assert_eq!((f.version.as_str(), whole(b"abc", &f), whole(b"abd", &f), whole(b"ab", &f)), ("1.2.0", true, false, false));
        for bad in [d("v1.2.0", FILE, "https://evil.example/Notch-Setup.exe", sha), d("v1.2.0", FILE, "https://github.com.evil.example/x", sha), d("v1.2.0", FILE, "https://github.com/other/x/releases/download/v1/Notch-Setup.exe", sha), d("v1.2.0", FILE, url, "null"), d("v1.2.0", "Other.exe", url, sha), d("..\\\\x", FILE, url, sha), "{}".into(), "rubbish".into()] {
            assert!(read(&bad).is_none(), "{bad}");
        }
    }
}
