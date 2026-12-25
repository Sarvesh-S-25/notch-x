//! A small text editor over UTF-16, matching the positions DirectWrite works in.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Default, Clone)]
pub struct Edit {
    pub t: Vec<u16>,
    pub caret: usize,
    pub anchor: usize,
    pub multi: bool,
    undo: Vec<(Vec<u16>, usize)>,
}

pub enum Did {
    Nothing,
    Moved,
    Changed,
    Copy(String),
    Cut(String),
    Paste,
}

fn space(c: u16) -> bool {
    c == 32 || c == 10 || c == 9
}

impl Edit {
    pub fn lines() -> Edit {
        Edit { multi: true, ..Default::default() }
    }
    pub fn set(&mut self, s: &str) {
        self.t = s.encode_utf16().collect();
        self.caret = self.t.len();
        self.anchor = self.caret;
        self.undo.clear();
    }
    pub fn text(&self) -> String {
        String::from_utf16_lossy(&self.t)
    }
    pub fn sel(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }
    /// What is marked, or everything if nothing is.
    pub fn chosen(&self) -> String {
        let (a, b) = self.sel();
        if a == b { self.text() } else { String::from_utf16_lossy(&self.t[a..b]).replace('\r', "\n") }
    }
    pub fn insert(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        let s = if self.multi { s } else { s.replace('\n', " ") };
        self.keep();
        let (a, b) = self.sel();
        let new: Vec<u16> = s.encode_utf16().collect();
        self.caret = a + new.len();
        self.anchor = self.caret;
        self.t.splice(a..b, new);
    }
    /// Remembers the text for Ctrl+Z, a word at a time.
    fn keep(&mut self) {
        let grew = self.undo.last().is_none_or(|(t, _)| t.len().abs_diff(self.t.len()) > 8 || self.t.last().is_some_and(|c| space(*c)));
        if grew {
            self.undo.push((self.t.clone(), self.caret));
            if self.undo.len() > 40 {
                self.undo.remove(0);
            }
        }
    }
    fn left(&self, from: usize, word: bool) -> usize {
        let mut i = from;
        if word {
            while i > 0 && space(self.t[i - 1]) {
                i -= 1;
            }
            while i > 0 && !space(self.t[i - 1]) {
                i -= 1;
            }
            return i;
        }
        i = i.saturating_sub(1);
        // Never stop between the halves of a surrogate pair.
        if i > 0 && (0xDC00..0xE000).contains(self.t.get(i).unwrap_or(&0)) {
            i -= 1;
        }
        i
    }
    fn right(&self, from: usize, word: bool) -> usize {
        let n = self.t.len();
        let mut i = from;
        if word {
            while i < n && !space(self.t[i]) {
                i += 1;
            }
            while i < n && space(self.t[i]) {
                i += 1;
            }
            return i;
        }
        i = (i + 1).min(n);
        if i < n && (0xDC00..0xE000).contains(&self.t[i]) {
            i += 1;
        }
        i
    }
    fn delete(&mut self, a: usize, b: usize) -> Did {
        if a == b {
            return Did::Nothing;
        }
        self.keep();
        self.t.drain(a..b);
        self.caret = a;
        self.anchor = a;
        Did::Changed
    }
    pub fn move_to(&mut self, i: usize, extend: bool) {
        self.caret = i.min(self.t.len());
        if !extend {
            self.anchor = self.caret;
        }
    }
    pub fn ch(&mut self, c: char) -> Did {
        if c.is_control() {
            return Did::Nothing;
        }
        self.insert(c.encode_utf8(&mut [0; 4]));
        Did::Changed
    }
    pub fn key(&mut self, vk: VIRTUAL_KEY, ctrl: bool, shift: bool) -> Did {
        let (a, b) = self.sel();
        let line_start = |t: &[u16], i: usize| t[..i].iter().rposition(|c| *c == 10).map_or(0, |p| p + 1);
        let line_end = |t: &[u16], i: usize| t[i..].iter().position(|c| *c == 10).map_or(t.len(), |p| p + i);
        match vk {
            VK_LEFT => {
                let to = if a != b && !shift { a } else { self.left(self.caret, ctrl) };
                self.move_to(to, shift);
                Did::Moved
            }
            VK_RIGHT => {
                let to = if a != b && !shift { b } else { self.right(self.caret, ctrl) };
                self.move_to(to, shift);
                Did::Moved
            }
            VK_HOME => {
                let to = if ctrl { 0 } else { line_start(&self.t, self.caret) };
                self.move_to(to, shift);
                Did::Moved
            }
            VK_END => {
                let to = if ctrl { self.t.len() } else { line_end(&self.t, self.caret) };
                self.move_to(to, shift);
                Did::Moved
            }
            VK_BACK => {
                let from = if a == b { self.left(a, ctrl) } else { a };
                self.delete(from, b)
            }
            VK_DELETE => {
                let to = if a == b { self.right(b, ctrl) } else { b };
                self.delete(a, to)
            }
            VK_RETURN if self.multi => {
                self.insert("\n");
                Did::Changed
            }
            VK_A if ctrl => {
                self.anchor = 0;
                self.caret = self.t.len();
                Did::Moved
            }
            VK_C if ctrl && a != b => Did::Copy(String::from_utf16_lossy(&self.t[a..b])),
            VK_X if ctrl && a != b => {
                let s = String::from_utf16_lossy(&self.t[a..b]);
                self.delete(a, b);
                Did::Cut(s)
            }
            VK_V if ctrl => Did::Paste,
            VK_Z if ctrl => match self.undo.pop() {
                Some((t, c)) => {
                    self.t = t;
                    self.move_to(c, false);
                    Did::Changed
                }
                None => Did::Nothing,
            },
            _ => Did::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing() {
        let mut e = Edit { multi: true, ..Default::default() };
        e.insert("hello world");
        e.key(VK_BACK, true, false);
        assert_eq!(e.text(), "hello ");
        e.insert("🎵x");
        e.key(VK_LEFT, false, false);
        e.key(VK_BACK, false, false);
        assert_eq!(e.text(), "hello x");
        e.key(VK_A, true, false);
        assert!(matches!(e.key(VK_X, true, false), Did::Cut(s) if s == "hello x"));
        assert_eq!((e.text().as_str(), e.caret), ("", 0));
        e.key(VK_BACK, false, false);
        e.key(VK_DELETE, false, false);
        e.key(VK_LEFT, true, true);
        e.insert("a\r\nb");
        assert_eq!(e.text(), "a\nb");
        e.key(VK_HOME, false, false);
        assert_eq!(e.caret, 2);
    }
    #[test]
    fn single_line_flattens_newlines() {
        let mut e = Edit::default();
        e.insert("a\nb");
        assert_eq!(e.text(), "a b");
        assert!(matches!(e.key(VK_RETURN, false, false), Did::Nothing));
    }
}
