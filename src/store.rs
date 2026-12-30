//! Settings and small saved lists. Plain text files, written whole through a temporary file.

use crate::util::data_dir;
use std::path::Path;

macro_rules! settings {
    ($($name:ident : $ty:ty = $def:expr),* $(,)?) => {
        #[derive(Clone, Debug, PartialEq)]
        pub struct Settings { $(pub $name: $ty),* }
        impl Default for Settings { fn default() -> Self { Settings { $($name: $def),* } } }
        impl Settings {
            fn parse(text: &str) -> Self {
                let mut s = Self::default();
                for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
                    match k.trim() { $(stringify!($name) => { s.$name = v.trim().parse().unwrap_or(s.$name.clone()); })*, _ => {} }
                }
                s.dwell_ms = s.dwell_ms.clamp(100, 5000);
                s
            }
            fn text(&self) -> String { let mut o = String::new(); $(o += &format!("{}={}\n", stringify!($name), self.$name);)* o }
        }
    };
}

settings! {
    // How long the mouse rests at the top edge before the notch comes down.
    dwell_ms: u32 = 1500,
    // The small notch: 0 never, 1 while something runs (timer, recording), 2 always
    pill: u8 = 2,
    peek_music: bool = true,
    hud: bool = false,
    clip_history: bool = true,
    lyrics: bool = false,
    sounds: bool = true,
    hotkeys: bool = true,
    quiet_fullscreen: bool = true,
    theme: u8 = 0,
    city: String = String::new(),
    // News from AI agents comes down by itself.
    agents: bool = true,
    // Who answers quick questions: claude or codex.
    ask: String = "claude".into(),
    atlas: bool = true,
    // The film behind the desktop icons, or nothing.
    wall: String = String::new(),
    // Files and text from a phone. Off until somebody wants it: it listens on the network.
    phone: bool = false,
    // New versions install themselves while nobody is at the PC.
    update: bool = true,
}

pub fn read(name: &str) -> String {
    std::fs::read_to_string(data_dir().join(name)).unwrap_or_default()
}

pub fn write(name: &str, text: &str) {
    write_to(&data_dir().join(name), text.as_bytes());
}

/// A crash mid-write leaves the old file, never half of a new one.
pub fn write_to(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

impl Settings {
    pub fn load() -> Self {
        Self::parse(&read("settings.ini"))
    }
    pub fn save(&self) {
        write("settings.ini", &self.text());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_round_trip_and_survive_rubbish() {
        let s = Settings { dwell_ms: 700, hud: true, city: "New Delhi".into(), ..Default::default() };
        assert_eq!(Settings::parse(&s.text()), s);
        assert_eq!(Settings::parse("dwell_ms=abc\nnonsense\npill=9999\nx=1"), Settings::default());
        assert_eq!(Settings::parse("dwell_ms=1").dwell_ms, 100);
    }
}
