//! Clipboard history. Lives in memory only; pinned text is the one thing written to disk.

use crate::util::{self, Clip};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::core::*;

const MAX_ITEMS: usize = 40;
const MAX_ONE: usize = 200_000;
const MAX_ALL: usize = 1_000_000;

#[derive(Clone, PartialEq, Debug)]
pub enum What {
    Text(String),
    Files(Vec<String>),
    /// A PNG in the cache folder.
    Image(String),
}

#[derive(Clone)]
pub struct Item {
    pub what: What,
    pub pin: bool,
}

impl Item {
    pub fn label(&self) -> String {
        match &self.what {
            What::Text(t) => {
                let s: String = t.trim_start().chars().take(160).map(|c| if c.is_control() { ' ' } else { c }).collect();
                s.split_whitespace().collect::<Vec<_>>().join(" ")
            }
            What::Files(f) if f.len() == 1 => util::file_name(&f[0]),
            What::Files(f) => format!("{} and {} more", util::file_name(&f[0]), f.len() - 1),
            What::Image(_) => "Picture".into(),
        }
    }
    pub fn icon(&self) -> char {
        match &self.what {
            What::Text(t) if t.starts_with("http://") || t.starts_with("https://") => '\u{E71B}',
            What::Text(_) => '\u{E8A5}',
            What::Files(_) => '\u{E8B7}',
            What::Image(_) => '\u{E8B9}',
        }
    }
    fn size(&self) -> usize {
        if let What::Text(t) = &self.what { t.len() } else { 0 }
    }
}

#[derive(Default)]
pub struct History {
    pub items: Vec<Item>,
}

/// What just landed on the clipboard.
pub enum Got {
    New(What),
    /// Pictures are saved by a helper process.
    Picture,
    Nothing,
}

pub fn read_format(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let h = HGLOBAL(GetClipboardData(format).ok()?.0);
        let p = GlobalLock(h) as *const u8;
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p, GlobalSize(h)).to_vec();
        let _ = GlobalUnlock(h);
        Some(v)
    }
}

pub fn utf16(b: &[u8]) -> String {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&w)
}

/// Splits a CF_HDROP block into paths.
pub fn paths(b: &[u8]) -> Vec<String> {
    let Some(off) = b.get(0..4).map(|o| u32::from_le_bytes(o.try_into().unwrap()) as usize) else { return vec![] };
    let wide = b.get(16).is_some_and(|w| *w != 0);
    let Some(body) = b.get(off..) else { return vec![] };
    if !wide {
        return body.split(|c| *c == 0).take_while(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
    }
    let w: Vec<u16> = body.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    w.split(|c| *c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

/// Password managers mark what they copy; those copies are never recorded.
fn private() -> bool {
    unsafe {
        let f = |n: PCWSTR| RegisterClipboardFormatW(n);
        if IsClipboardFormatAvailable(f(w!("ExcludeClipboardContentFromMonitorProcessing"))).is_ok() || IsClipboardFormatAvailable(f(w!("Clipboard Viewer Ignore"))).is_ok() {
            return true;
        }
        let h = f(w!("CanIncludeInClipboardHistory"));
        IsClipboardFormatAvailable(h).is_ok() && read_format(h).is_some_and(|b| b.first() == Some(&0))
    }
}

pub fn read(hwnd: HWND) -> Got {
    let Some(_c) = Clip::open(Some(hwnd)) else { return Got::Nothing };
    let has = |f: u32| unsafe { IsClipboardFormatAvailable(f) }.is_ok();
    if has(util::own_format()) || private() {
        return Got::Nothing;
    }
    if has(15) {
        let p = read_format(15).map(|b| paths(&b)).unwrap_or_default();
        return if p.is_empty() { Got::Nothing } else { Got::New(What::Files(p)) };
    }
    if has(13) {
        // Size first, so a huge copy is never pulled into this process.
        let n = unsafe { GetClipboardData(13).map(|h| GlobalSize(HGLOBAL(h.0))).unwrap_or(0) };
        if n > MAX_ONE * 2 {
            return Got::Nothing;
        }
        let t = read_format(13).map(|b| utf16(&b)).unwrap_or_default();
        return if t.trim().is_empty() { Got::Nothing } else { Got::New(What::Text(t)) };
    }
    if has(8) || has(17) {
        return Got::Picture;
    }
    Got::Nothing
}

impl History {
    pub fn load() -> History {
        let items = crate::store::read("pins.txt").split('\u{1e}').filter(|s| !s.is_empty()).map(|s| Item { what: What::Text(s.into()), pin: true }).collect();
        History { items }
    }
    fn save(&self) {
        let v: Vec<&str> = self.items.iter().filter(|i| i.pin).filter_map(|i| if let What::Text(t) = &i.what { Some(t.as_str()) } else { None }).collect();
        crate::store::write("pins.txt", &v.join("\u{1e}"));
    }
    pub fn add(&mut self, w: What) {
        let pin = match self.items.iter().position(|i| i.what == w) {
            Some(i) => self.items.remove(i).pin,
            None => false,
        };
        let at = if pin { 0 } else { self.items.iter().take_while(|i| i.pin).count() };
        self.items.insert(at, Item { what: w, pin });
        while self.items.len() > MAX_ITEMS || self.items.iter().map(Item::size).sum::<usize>() > MAX_ALL {
            match self.items.iter().rposition(|i| !i.pin) {
                Some(i) => self.remove(i),
                None => break,
            }
        }
    }
    pub fn remove(&mut self, i: usize) {
        if i >= self.items.len() {
            return;
        }
        let it = self.items.remove(i);
        // Pictures we cached ourselves go with their entry.
        if let What::Image(p) = &it.what {
            let p = std::path::Path::new(p);
            if p.starts_with(util::cache_dir("clip")) {
                let _ = std::fs::remove_file(p);
            }
        }
        if it.pin {
            self.save();
        }
    }
    pub fn pin(&mut self, i: usize) {
        if i < self.items.len() {
            let mut it = self.items.remove(i);
            it.pin = !it.pin;
            let at = self.items.iter().take_while(|i| i.pin).count();
            self.items.insert(at, it);
            self.save();
        }
    }
    pub fn clear(&mut self) {
        for i in (0..self.items.len()).rev() {
            if !self.items[i].pin {
                self.remove(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_lists_round_trip() {
        let v = vec!["C:\\a b.txt".to_string(), "D:\\ü\\c.png".to_string()];
        assert_eq!(paths(&util::hdrop(&v)), v);
        assert!(paths(&[1, 2]).is_empty());
        assert!(paths(&[255, 0, 0, 0, 0]).is_empty());
    }
    #[test]
    fn history_dedupes_and_caps() {
        let mut h = History::default();
        for i in 0..60 {
            h.add(What::Text(format!("t{i}")));
        }
        assert_eq!(h.items.len(), MAX_ITEMS);
        h.add(What::Text("t30".into()));
        assert_eq!((h.items.len(), h.items[0].label()), (MAX_ITEMS, "t30".into()));
        h.add(What::Text("x".repeat(MAX_ALL - 10)));
        assert!(h.items.len() < 6);
    }
}
