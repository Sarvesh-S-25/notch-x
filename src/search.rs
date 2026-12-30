//! The search box: sums, conversions, commands, apps, files, and the web as a last resort.

use crate::{calc, net, util};
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Copy(String),
    Open(String),
    /// Same names as the command line: `snip`, `ocr`, `timer 300`...
    Do(String),
    None,
}

/// What the search page looks for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Look {
    All,
    Files,
    Folders,
    Docs,
    /// Not a search at all: a question for Claude or Codex.
    Ask,
}

impl Look {
    pub const ALL: [(Look, &'static str); 5] = [(Look::All, "All"), (Look::Files, "Files"), (Look::Folders, "Folders"), (Look::Docs, "Documents"), (Look::Ask, "Ask AI")];
    fn word(self) -> &'static str {
        match self {
            Look::Files => "files",
            Look::Folders => "folders",
            Look::Docs => "docs",
            _ => "all",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub icon: char,
    pub title: String,
    pub sub: String,
    pub act: Act,
    /// Something the shell can draw an icon for.
    pub pic: Option<String>,
    /// The words around what was found inside a document.
    pub note: String,
}

fn hit(icon: char, title: impl Into<String>, sub: impl Into<String>, act: Act) -> Hit {
    Hit { icon, title: title.into(), sub: sub.into(), act, pic: None, note: String::new() }
}

pub const COMMANDS: [(&str, &str, char, &str); 37] = [
    ("Find a document", "search files pdf word contents inside text", '\u{E721}', "docs"),
    ("Find a folder", "search directory", '\u{E8B7}', "folders"),
    ("Find a file", "search files name", '\u{E8A5}', "files"),
    ("Ask Claude or Codex", "ai question chat answer", '\u{E99A}', "ask"),
    ("AI agents", "claude codex gemini hooks notifications", '\u{E99A}', "page agents"),
    ("Choose a moving wallpaper", "live animated background video gif desktop", '\u{E91B}', "wall-choose"),
    ("Turn the moving wallpaper off", "live animated background stop desktop", '\u{E91B}', "wall-off"),
    ("Screenshot", "capture snip region area", '\u{E7A8}', "snip"),
    ("Screenshot of the whole screen", "capture full", '\u{E740}', "full"),
    ("Copy text from the screen", "ocr extract grab text", '\u{E8D2}', "ocr"),
    ("Pick a colour", "color picker eyedropper hex", '\u{EF3C}', "pick"),
    ("Draw on the screen", "annotate pen", '\u{ED63}', "draw"),
    ("Record the screen", "video capture", '\u{E7C8}', "record"),
    ("Keep the screen on", "awake caffeine sleep", '\u{EC32}', "awake"),
    ("Dark mode", "light theme", '\u{E708}', "dark"),
    ("Mute the microphone", "mic", '\u{E720}', "mic"),
    ("Lock the PC", "lock", '\u{E72E}', "lock"),
    ("Look through files", "explorer folders browse drives desktop downloads", '\u{EC50}', "page explorer"),
    ("File shelf", "files drop", '\u{E7B8}', "page shelf"),
    ("Clipboard history", "paste copied", '\u{F0E3}', "page clip"),
    ("Notes", "write todo tasks", '\u{E70B}', "page notes"),
    ("Projects", "status board working on blocks ideas progress", '\u{F168}', "page projects"),
    ("Timer", "countdown pomodoro stopwatch", '\u{E916}', "page timer"),
    ("System monitor", "cpu memory ram network task manager", '\u{E9D9}', "page system"),
    ("Speak and get text", "speech to text dictate voice microphone transcribe talk write", '\u{E720}', "dictate"),
    ("What fills the disk", "space storage full big folders size free clean", '\u{EDA2}', "page disk"),
    ("Atlas file manager", "explorer files folders", '\u{EC50}', "atlas"),
    ("Open folders in Atlas or in Explorer", "file manager default switch", '\u{EC50}', "atlas-switch"),
    ("Notch settings", "options preferences", '\u{E713}', "page settings"),
    ("Apple Music", "play music songs", '\u{EC4F}', "apple"),
    ("Send from your phone", "iphone android airdrop files photos text receive transfer localsend qr", '\u{E8EA}', "page phone"),
    ("Look for updates", "new version upgrade update notch", '\u{E895}', "update"),
    ("Phone Link", "android iphone phone", '\u{E8EA}', "phone"),
    ("Play or pause", "music resume", '\u{E768}', "toggle"),
    ("Next song", "skip music", '\u{E893}', "next"),
    ("Previous song", "back music", '\u{E892}', "prev"),
    ("Quit Notch", "exit close", '\u{E711}', "quit"),
];

pub fn apps_path() -> std::path::PathBuf {
    util::cache_dir("net").with_file_name("apps.tsv")
}

pub fn load_apps() -> Vec<(String, String)> {
    std::fs::read_to_string(apps_path()).unwrap_or_default().lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.into(), b.into())).collect()
}

/// Higher is better; 0 is no match. Whole prefixes beat word starts, which beat loose matches.
pub fn score(name: &str, q: &str) -> i32 {
    let n = name.to_lowercase();
    if q.is_empty() {
        return 0;
    }
    if n == q {
        return 1000;
    }
    if n.starts_with(q) {
        return 800 - n.len().min(100) as i32;
    }
    if n.split([' ', '-', '_', '.', '(']).any(|w| w.starts_with(q)) {
        return 600 - n.len().min(100) as i32;
    }
    let initials: String = n.split([' ', '-', '_']).filter_map(|w| w.chars().next()).collect();
    if q.len() > 1 && initials.starts_with(q) {
        return 500;
    }
    if q.len() > 2 && n.contains(q) {
        return 300 - n.len().min(100) as i32;
    }
    // "vsc" for "Visual Studio Code"
    let mut it = n.chars();
    // Same first letter and not much longer, or half the Start menu would match.
    if q.len() > 2 && n.len() <= q.len() * 3 + 2 && n.chars().next() == q.chars().next() && q.chars().filter(|c| *c != ' ').all(|c| it.any(|x| x == c)) {
        return 60 - n.len() as i32;
    }
    0
}

/// "10 min", "1h 30m", "90" (minutes), "5:00"
pub fn duration(s: &str) -> Option<u32> {
    let s = s.trim().to_lowercase();
    if let Some((m, sec)) = s.split_once(':') {
        return Some(m.trim().parse::<u32>().ok()?.checked_mul(60)? + sec.trim().parse::<u32>().ok().filter(|s| *s < 60)?);
    }
    let (mut total, mut num, mut unit) = (0f64, String::new(), String::new());
    let mut add = |n: &mut String, u: &mut String| -> Option<()> {
        if n.is_empty() {
            return u.trim().is_empty().then_some(());
        }
        let k = match u.trim() {
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
            "" | "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            _ => return None,
        };
        total += n.parse::<f64>().ok()? * k;
        n.clear();
        u.clear();
        Some(())
    };
    for c in s.chars() {
        if c.is_ascii_digit() || c == '.' {
            if !unit.is_empty() {
                add(&mut num, &mut unit)?;
            }
            num.push(c);
        } else if c != ' ' {
            unit.push(c);
        }
    }
    add(&mut num, &mut unit)?;
    (total >= 1.0 && total <= 86400.0).then_some(total as u32)
}

pub fn clock(s: u32) -> String {
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn url(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Everything that can be answered at once. Files follow from `files`.
pub fn run(q: &str, apps: &[(String, String)]) -> Vec<Hit> {
    let q = q.trim();
    let low = q.to_lowercase();
    let mut out = vec![];
    if q.is_empty() {
        return out;
    }
    if let Some(v) = calc::eval(q) {
        let s = calc::show(v);
        out.push(hit('\u{E8EF}', format!("= {s}"), "Enter copies the answer", Act::Copy(s.replace(',', ""))));
    }
    match calc::convert(q) {
        Some(calc::Convert::Unit(v, u)) => {
            let s = calc::show(v);
            out.push(hit('\u{E8AB}', format!("{s} {u}"), "Enter copies the answer", Act::Copy(s.replace(',', ""))));
        }
        Some(calc::Convert::Money(n, a, b)) => {
            if net::stale(&net::rates_path(), 12) {
                static ASKED: AtomicU32 = AtomicU32::new(0);
                if ASKED.swap(1, Ordering::Relaxed) == 0 || net::stale(&net::rates_path(), 24) && ASKED.fetch_add(1, Ordering::Relaxed) < 6 {
                    util::helper(&["--rates"]);
                }
            }
            out.push(match net::exchange(n, &a, &b) {
                Some((v, d)) => {
                    let s = calc::show((v * 100.0).round() / 100.0);
                    hit('\u{E8AB}', format!("{s} {b}"), format!("ECB rate of {d}, Enter copies"), Act::Copy(s.replace(',', "")))
                }
                None => hit('\u{E8AB}', "Looking up the rate…", "From frankfurter.dev", Act::None),
            });
        }
        None => {}
    }
    for p in ["timer ", "countdown ", "start a ", "remind me in "] {
        if let Some(d) = low.strip_prefix(p).and_then(|r| duration(r.trim_end_matches(" timer").trim_start_matches("for "))) {
            out.push(hit('\u{E916}', format!("Start a {} timer", clock(d)), "Counts down in the notch", Act::Do(format!("timer {d}"))));
            break;
        }
    }
    if let Some(c) = low.strip_prefix("weather ").filter(|c| c.len() > 1) {
        let c = &q[q.len() - c.len()..];
        out.push(hit('\u{E753}', format!("Weather for {c}"), "Shown on the home page, from open-meteo.com", Act::Do(format!("weather {c}"))));
    }
    for (p, name, u) in [("yt ", "YouTube", "https://www.youtube.com/results?search_query="), ("g ", "Google", "https://www.google.com/search?q="), ("gh ", "GitHub", "https://github.com/search?q=")] {
        if low.starts_with(p) && q.len() > p.len() {
            out.push(hit('\u{E721}', format!("Search {name} for {}", &q[p.len()..]), "Opens your browser", Act::Open(format!("{u}{}", url(&q[p.len()..])))));
        }
    }
    let mut ranked: Vec<(i32, Hit)> = vec![];
    for (n, k, i, c) in COMMANDS {
        let s = score(n, &low).max(k.split(' ').map(|w| score(w, &low)).max().unwrap_or(0) - 150);
        if s > 0 {
            ranked.push((s, hit(i, n, "Notch", Act::Do(c.into()))));
        }
    }
    for (n, id) in apps {
        let s = score(n, &low);
        if s > 0 {
            let target = format!("shell:AppsFolder\\{id}");
            ranked.push((s + 20, Hit { pic: Some(target.clone()), ..hit('\u{ECAA}', n.as_str(), "App", Act::Open(target)) }));
        }
    }
    ranked.sort_by_key(|r| -r.0);
    out.extend(ranked.into_iter().take(6).map(|r| r.1));
    out
}

pub fn web(q: &str) -> Hit {
    hit('\u{E774}', format!("Search the web for “{}”", q.trim()), "Opens your browser", Act::Open(format!("https://www.google.com/search?q={}", url(q.trim()))))
}

pub fn ask(q: &str, who: &str) -> Hit {
    let q = q.trim();
    let q = q.strip_prefix("ask ").or(q.strip_prefix("Ask ")).unwrap_or(q);
    hit('\u{E99A}', format!("Ask {}: “{q}”", crate::ask::name(who)), "Answers here", Act::Do(format!("ask {q}")))
}

static TURN: AtomicU32 = AtomicU32::new(0);

pub fn cancel_files() {
    TURN.fetch_add(1, Ordering::SeqCst);
}

/// Asks a helper for files and documents. Typing on starts a newer search; this waits a
/// moment so only the last one is run.
pub fn files(q: &str, look: Look) {
    let me = TURN.fetch_add(1, Ordering::SeqCst) + 1;
    let q = q.trim().to_string();
    if look == Look::Ask || q.chars().count() < 2 && !(look != Look::All && q.is_empty()) {
        return;
    }
    let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(if q.is_empty() { 0 } else { 170 }));
        if TURN.load(Ordering::Relaxed) == me {
            util::helper(&["--find", &me.to_string(), look.word(), &q]);
        }
    });
}

/// What the helper found, if it still belongs to the words in the box.
pub fn found(s: &str) -> Option<Vec<Hit>> {
    let mut l = s.split('\n');
    if l.next()?.parse() != Ok(TURN.load(Ordering::Relaxed)) {
        return None;
    }
    let home = util::home();
    Some(l.filter_map(|l| {
        let mut p = l.splitn(3, '\u{1f}');
        let (inside, path, text) = (p.next()? == "1", p.next()?, p.next()?);
        let at = std::path::Path::new(path);
        let dir = at.parent().map(|d| d.strip_prefix(&home).unwrap_or(d).to_string_lossy().into_owned()).unwrap_or_default();
        let folder = !inside && at.is_dir();
        let note = if inside { if text.is_empty() { "The words are in this document".into() } else { text.into() } } else { String::new() };
        Some(Hit { pic: Some(path.into()), note, ..hit(if folder { '\u{E8B7}' } else { '\u{E8A5}' }, util::file_name(path), dir, Act::Open(path.into())) })
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn durations() {
        for (s, d) in [("10 seconds", Some(10)), ("10", Some(600)), ("1h 30m", Some(5400)), ("5:30", Some(330)), ("2.5 min", Some(150)), ("abc", None), ("0", None), ("5 bananas", None), ("99 h", None)] {
            assert_eq!(duration(s), d, "{s}");
        }
    }
    #[test]
    fn ranking() {
        assert!(score("Word", "wo") > score("Password Manager", "wo"));
        assert!(score("Visual Studio Code", "vsc") > 0);
        assert_eq!(score("Paint", "xyz"), 0);
        assert_eq!(score("Node.js command prompt", "spot"), 0);
        assert!(score("Photoshop", "phsp") > 0);
        let apps = vec![("Spotify".to_string(), "x!y".to_string())];
        assert_eq!(run("spot", &apps)[0].act, Act::Open("shell:AppsFolder\\x!y".into()));
        assert_eq!(run("timer 10 seconds", &[])[0].act, Act::Do("timer 10".into()));
        assert_eq!(run("15% of 80", &[])[0].act, Act::Copy("12".into()));
        assert!(run("screenshot", &[]).iter().any(|h| h.act == Act::Do("snip".into())));
    }
}
