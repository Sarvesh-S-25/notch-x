//! Speech to text. `notch-voice.exe` beside this program does the listening and the writing;
//! it only runs while somebody dictates. Here is what it has written so far.

use crate::util::{self, Say};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Child;
use std::time::Instant;
use windows::Win32::Foundation::HWND;

const SEP: char = '\u{1f}';
const MOST: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum State {
    #[default]
    Off,
    /// The model is on its way, this much of it is here.
    Load(f32),
    Start,
    On,
    /// The microphone is off, the last words are still being written.
    End,
}

#[derive(Default)]
pub struct Voice {
    pub state: State,
    pub text: String,
    /// A first guess at what is being said right now.
    pub part: String,
    pub level: f32,
    pub since: Option<Instant>,
    pub lang: String,
    pub problem: Option<String>,
    pub ready: bool,
    pub lines: Vec<String>,
    /// How many of the lines are settled; the rest is a guess.
    pub firm: usize,
    turn: u32,
    child: Option<Child>,
    ended: Option<Instant>,
}

#[derive(PartialEq, Debug)]
pub enum News {
    Nothing,
    Text,
    Done,
    Got,
    Problem,
}

fn model() -> PathBuf {
    util::data_dir().join("voice").join("small")
}

fn program() -> Option<PathBuf> {
    std::env::current_exe().ok().map(|e| e.with_file_name("notch-voice.exe")).filter(|e| e.is_file())
}

impl Voice {
    pub fn look(&mut self) {
        self.ready = ["gguf", "head"].iter().all(|e| model().with_extension(e).is_file());
    }

    /// Somebody is being listened to, or was a moment ago.
    pub fn busy(&self) -> bool {
        matches!(self.state, State::Start | State::On | State::End)
    }

    fn launch(&mut self, what: &str, window: HWND, state: State) {
        self.problem = None;
        self.turn = self.turn.wrapping_add(1);
        let Some(p) = program() else {
            self.problem = Some("notch-voice.exe is missing. It belongs in the same folder as Notch.exe".into());
            return;
        };
        let a = [what.to_string(), (window.0 as isize).to_string(), (Say::Voice as usize).to_string(), self.turn.to_string()];
        match std::process::Command::new(p).args(a).arg(model()).creation_flags(util::NO_WINDOW).spawn() {
            Ok(c) => {
                self.child = Some(c);
                self.ended = None;
                self.state = state;
            }
            Err(_) => self.problem = Some("Speech to text didn't start".into()),
        }
    }

    pub fn fetch(&mut self, window: HWND) {
        if self.state == State::Off {
            self.launch("--fetch", window, State::Load(0.0));
        }
    }

    pub fn start(&mut self, window: HWND) {
        if self.state == State::Off {
            self.part.clear();
            self.level = 0.0;
            self.since = None;
            self.launch("--listen", window, State::Start);
        }
    }

    /// True once, if the helper is gone without having said so.
    pub fn lost(&mut self) -> bool {
        if self.state == State::Off || !self.child.as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None))) {
            return false;
        }
        // Its last message may still be waiting.
        if self.ended.get_or_insert_with(Instant::now).elapsed().as_millis() < 800 {
            return false;
        }
        self.state = State::Off;
        self.part.clear();
        self.child = None;
        self.problem = Some("Speech to text stopped by itself".into());
        true
    }

    /// The helper hears of this with its next message.
    pub fn stop(&mut self) {
        match self.state {
            State::Load(_) => {
                self.turn = self.turn.wrapping_add(1);
                self.state = State::Off;
            }
            State::Start | State::On => self.state = State::End,
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.part.clear();
        self.lines.clear();
        self.firm = 0;
        self.problem = None;
    }

    /// News from the helper, and whether it is to go on.
    pub fn told(&mut self, s: &str) -> (bool, News) {
        let v: Vec<&str> = s.splitn(3, SEP).collect();
        let [turn, what, s] = v[..] else { return (false, News::Nothing) };
        if turn != self.turn.to_string() || self.state == State::Off {
            return (false, News::Nothing);
        }
        let mut news = News::Nothing;
        match what {
            "load" => self.state = State::Load(s.parse().unwrap_or(0.0)),
            "got" => {
                self.state = State::Off;
                self.look();
                news = News::Got;
            }
            "on" if self.state == State::Start => {
                self.state = State::On;
                self.since = Some(Instant::now());
            }
            "level" => self.level = s.parse::<f32>().unwrap_or(0.0).clamp(0.0, 1.0),
            "part" => {
                self.part = s.into();
                news = News::Text;
            }
            "text" => {
                let (lang, s) = s.split_once(SEP).unwrap_or(("", s));
                self.part.clear();
                if !s.is_empty() && self.text.len() < MOST {
                    if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
                        self.text.push(' ');
                    }
                    self.text.push_str(s);
                    self.lang = lang.into();
                }
                news = News::Text;
            }
            "error" => {
                self.state = State::Off;
                self.problem = Some(s.into());
                news = News::Problem;
            }
            "end" => {
                self.state = State::Off;
                self.part.clear();
                news = News::Done;
            }
            _ => {}
        }
        (matches!(self.state, State::Load(_) | State::Start | State::On), news)
    }

    /// The text with the guess behind it.
    pub fn all(&self) -> String {
        match (self.text.is_empty(), self.part.is_empty()) {
            (_, true) => self.text.clone(),
            (true, _) => self.part.clone(),
            _ => format!("{} {}", self.text, self.part),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_phrases_together() {
        let mut v = Voice { state: State::Start, turn: 3, ..Default::default() };
        let say = |v: &mut Voice, t: &str| v.told(&t.replace('|', "\u{1f}"));
        assert_eq!(say(&mut v, "2|on|"), (false, News::Nothing));
        assert_eq!((say(&mut v, "3|on|"), v.state), ((true, News::Nothing), State::On));
        assert_eq!((say(&mut v, "3|level|0.5"), v.level), ((true, News::Nothing), 0.5));
        say(&mut v, "3|part|Hello wor");
        assert_eq!((v.all().as_str(), v.text.as_str()), ("Hello wor", ""));
        say(&mut v, "3|text|en|Hello world.");
        say(&mut v, "3|part|How");
        assert_eq!((v.all().as_str(), v.lang.as_str()), ("Hello world. How", "en"));
        v.stop();
        // The last words still arrive after the microphone is off.
        assert_eq!(say(&mut v, "3|level|0"), (false, News::Nothing));
        assert_eq!(say(&mut v, "3|text|en|How are you?"), (false, News::Text));
        assert_eq!((say(&mut v, "3|end|"), v.state, v.text.as_str()), ((false, News::Done), State::Off, "Hello world. How are you?"));
        assert_eq!(say(&mut v, "3|text|en|Late"), (false, News::Nothing));
        // Noise in between leaves no gap.
        v.state = State::On;
        say(&mut v, "3|text|en|");
        assert_eq!(v.text, "Hello world. How are you?");
        assert_eq!((say(&mut v, "3|error|No microphone was found"), v.problem.as_deref()), ((false, News::Problem), Some("No microphone was found")));
    }
}
