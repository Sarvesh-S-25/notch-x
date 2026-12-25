//! What is playing, from Windows' media sessions. Apple Music comes first.
//!
//! Two Apple Music quirks are handled the way other MIT-licensed islands found to work:
//! PixelPerch (artist and album arrive as one field) and xiaotang-daozai (it ignores the
//! system seek request, so its own scrubber is driven through UI Automation).

use crate::gfx::{Color, Img};
use crate::{img, util};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::core::*;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status};
use windows::Media::MediaPlaybackAutoRepeatMode as Repeat;
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const APPLE_MUSIC: &str = "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App";
pub const SPOTIFY: &str = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
const TICKS_MS: i64 = 10_000;

#[derive(Clone)]
pub struct Snap {
    pub app: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub pos: i64,
    pub dur: i64,
    pub at: Instant,
    pub rate: f64,
    pub shuffle: Option<bool>,
    pub repeat: Option<u8>,
    pub seek: bool,
    pub art: Option<Arc<Img>>,
    pub accent: Color,
    pub players: usize,
}

impl Snap {
    pub fn now(&self) -> i64 {
        let run = if self.playing { (self.at.elapsed().as_millis() as f64 * self.rate) as i64 } else { 0 };
        (self.pos + run).clamp(0, self.dur.max(self.pos))
    }
    pub fn name(&self) -> String {
        let l = self.app.to_lowercase();
        for (k, n) in [("applemusic", "Apple Music"), ("itunes", "iTunes"), ("spotify", "Spotify"), ("chrome", "Chrome"), ("msedge", "Edge"), ("firefox", "Firefox"), ("brave", "Brave"), ("zunemusic", "Media Player"), ("vlc", "VLC"), ("youtube", "YouTube"), ("tidal", "TIDAL")] {
            if l.contains(k) {
                return n.into();
            }
        }
        let s = self.app.rsplit(['\\', '!']).next().unwrap_or("").trim_end_matches(".exe");
        s.chars().take(18).collect()
    }
    pub fn key(&self) -> String {
        format!("{}\n{}", self.title, self.artist)
    }
}

pub static NOW: Mutex<Option<Snap>> = Mutex::new(None);

pub enum Cmd {
    Sessions,
    Props,
    State,
    Toggle,
    Next,
    Prev,
    Seek(i64),
    Shuffle,
    Repeat,
    Cycle,
}

fn is_apple(id: &str) -> bool {
    id.to_ascii_lowercase().contains("applemusic")
}

/// Apple Music sends "Artist — Album" as the artist and leaves the album empty.
fn split_artist(id: &str, artist: String, album: String) -> (String, String) {
    if is_apple(id) {
        if let Some((a, b)) = [" \u{2014} ", " \u{2013} "].iter().find_map(|s| artist.split_once(s)) {
            let (a, b) = (a.trim(), b.trim());
            if !a.is_empty() && !b.is_empty() && (album.trim().is_empty() || album.trim() == b) {
                return (a.into(), b.into());
            }
        }
    }
    (artist, album)
}

/// Position, length and origin in ticks. Some players leave the end at zero and only fill the seek range.
fn timeline(start: i64, end: i64, min: i64, max: i64, pos: i64) -> (i64, i64, i64) {
    let (o, e) = if end > start {
        (start, end)
    } else if max > min {
        (min, max)
    } else {
        (start, end)
    };
    ((pos - o).max(0), (e - o).max(0), o)
}

struct Worker {
    hwnd: isize,
    tx: Sender<Cmd>,
    mgr: Manager,
    all: Vec<(Session, String, [i64; 3])>,
    pick: Option<String>,
    art_key: String,
    art: Option<Arc<Img>>,
    accent: Color,
    side: u32,
    /// How often to look again for a cover that wasn't there yet.
    tries: u8,
}

impl Worker {
    fn subscribe(&mut self) {
        for (s, _, t) in self.all.drain(..) {
            let _ = s.RemoveMediaPropertiesChanged(t[0]);
            let _ = s.RemovePlaybackInfoChanged(t[1]);
            let _ = s.RemoveTimelinePropertiesChanged(t[2]);
        }
        let Ok(list) = self.mgr.GetSessions() else { return };
        for s in list {
            let id = s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
            let (a, b, c) = (self.tx.clone(), self.tx.clone(), self.tx.clone());
            let t = [
                s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = a.send(Cmd::Props);
                    Ok(())
                }))
                .unwrap_or(0),
                s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = b.send(Cmd::State);
                    Ok(())
                }))
                .unwrap_or(0),
                s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = c.send(Cmd::State);
                    Ok(())
                }))
                .unwrap_or(0),
            ];
            self.all.push((s, id, t));
        }
    }

    fn playing(s: &Session) -> bool {
        s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|s| s == Status::Playing)
    }

    fn current(&self) -> Option<&(Session, String, [i64; 3])> {
        if let Some(p) = self.pick.as_ref().and_then(|p| self.all.iter().find(|s| s.1 == *p)) {
            return Some(p);
        }
        let cur = self.mgr.GetCurrentSession().ok().and_then(|s| s.SourceAppUserModelId().ok()).map(|h| h.to_string_lossy()).unwrap_or_default();
        self.all.iter().max_by_key(|s| (Self::playing(&s.0), is_apple(&s.1), s.1 == cur))
    }

    fn read_art(s: &Session, side: u32) -> Option<Img> {
        let st = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
        let n = st.Size().ok()?;
        if n == 0 || n > 12_000_000 {
            return None;
        }
        let r = DataReader::CreateDataReader(&st.GetInputStreamAt(0).ok()?).ok()?;
        let got = r.LoadAsync(n as u32).ok()?.join().ok()?;
        let mut b = vec![0u8; got as usize];
        r.ReadBytes(&mut b).ok()?;
        img::from_bytes(&b, img::Fit::Square(side)).ok()
    }

    fn snap(&mut self, fresh_art: bool) -> Option<Snap> {
        let (s, id, _) = self.current()?;
        let (s, id) = (s.clone(), id.clone());
        let p = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let title = p.Title().map(|h| h.to_string_lossy()).unwrap_or_default();
        let artist = p.Artist().map(|h| h.to_string_lossy()).unwrap_or_default();
        let album = p.AlbumTitle().map(|h| h.to_string_lossy()).unwrap_or_default();
        if title.is_empty() && artist.is_empty() {
            return None;
        }
        let (artist, album) = split_artist(&id, artist, album);
        let info = s.GetPlaybackInfo().ok();
        let playing = Self::playing(&s);
        let rate = info.as_ref().and_then(|i| i.PlaybackRate().ok()?.Value().ok()).filter(|r| *r > 0.0 && r.is_finite()).unwrap_or(1.0);
        let ctl = info.as_ref().and_then(|i| i.Controls().ok());
        let can = |f: &dyn Fn(&windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackControls) -> Result<bool>| ctl.as_ref().is_some_and(|c| f(c).unwrap_or(false));
        let shuffle = can(&|c| c.IsShuffleEnabled()).then(|| info.as_ref().and_then(|i| i.IsShuffleActive().ok()?.Value().ok()).unwrap_or(false));
        let repeat = can(&|c| c.IsRepeatEnabled()).then(|| match info.as_ref().and_then(|i| i.AutoRepeatMode().ok()?.Value().ok()) {
            Some(Repeat::List) => 1,
            Some(Repeat::Track) => 2,
            _ => 0,
        });
        let (mut pos, mut dur) = (0, 0);
        if let Ok(t) = s.GetTimelineProperties() {
            let g = |r: Result<windows::Foundation::TimeSpan>| r.map(|d| d.Duration).unwrap_or(0);
            let (p, d, _) = timeline(g(t.StartTime()), g(t.EndTime()), g(t.MinSeekTime()), g(t.MaxSeekTime()), g(t.Position()));
            (pos, dur) = (p / TICKS_MS, d / TICKS_MS);
            let upd = t.LastUpdatedTime().map(|d| d.UniversalTime).unwrap_or(0);
            if playing && upd > 0 {
                let ft = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
                let now = ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64;
                // A stale stamp from a player that never updates it would throw the clock off.
                let late = ((now - upd) / TICKS_MS).max(0);
                if late < 20 * 60_000 {
                    pos += (late as f64 * rate) as i64;
                }
            }
        }
        let key = format!("{title}\n{artist}\n{id}");
        if key != self.art_key || fresh_art {
            if key != self.art_key {
                self.art_key = key;
                self.art = None;
                self.tries = 4;
            }
            if let Some(im) = Self::read_art(&s, self.side) {
                self.accent = im.accent();
                self.art = Some(Arc::new(im));
            }
        }
        Some(Snap {
            seek: is_apple(&id) || can(&|c| c.IsPlaybackPositionEnabled()),
            app: id,
            title,
            artist,
            album,
            playing,
            pos: pos.min(if dur > 0 { dur } else { i64::MAX }),
            dur,
            at: Instant::now(),
            rate,
            shuffle,
            repeat,
            art: self.art.clone(),
            accent: if self.art.is_some() { self.accent } else { 0xfffa2d48 },
            players: self.all.len(),
        })
    }

    fn publish(&mut self, fresh_art: bool) {
        let s = self.snap(fresh_art);
        *NOW.lock().unwrap() = s;
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), crate::app::WM_MEDIA, WPARAM(0), LPARAM(0));
        }
    }

    fn act(&mut self, c: Cmd) -> Option<()> {
        let (s, id, _) = self.current()?;
        let (s, id) = (s.clone(), id.clone());
        match c {
            Cmd::Toggle => drop(s.TryTogglePlayPauseAsync().ok()?.join()),
            Cmd::Next => drop(s.TrySkipNextAsync().ok()?.join()),
            Cmd::Prev => drop(s.TrySkipPreviousAsync().ok()?.join()),
            Cmd::Seek(ms) => {
                let t = s.GetTimelineProperties().ok()?;
                let g = |r: Result<windows::Foundation::TimeSpan>| r.map(|d| d.Duration).unwrap_or(0);
                let (_, d, o) = timeline(g(t.StartTime()), g(t.EndTime()), g(t.MinSeekTime()), g(t.MaxSeekTime()), 0);
                if is_apple(&id) {
                    util::helper(&["--apple-seek", &(ms as f64 / 1000.0).to_string(), &(d as f64 / 1e7).to_string(), if Self::playing(&s) { "1" } else { "0" }]);
                } else {
                    let _ = s.TryChangePlaybackPositionAsync(o + ms * TICKS_MS).ok()?.join();
                }
            }
            Cmd::Shuffle => {
                let on = s.GetPlaybackInfo().ok()?.IsShuffleActive().ok()?.Value().unwrap_or(false);
                drop(s.TryChangeShuffleActiveAsync(!on).ok()?.join());
            }
            Cmd::Repeat => {
                let m = s.GetPlaybackInfo().ok()?.AutoRepeatMode().ok()?.Value().unwrap_or(Repeat::None);
                let next = match m {
                    Repeat::None => Repeat::List,
                    Repeat::List => Repeat::Track,
                    _ => Repeat::None,
                };
                drop(s.TryChangeAutoRepeatModeAsync(next).ok()?.join());
            }
            Cmd::Cycle => {
                let i = self.all.iter().position(|x| x.1 == id)?;
                self.pick = Some(self.all[(i + 1) % self.all.len()].1.clone());
                self.publish(true);
            }
            _ => {}
        }
        Some(())
    }
}

pub fn start(hwnd: HWND, side: u32) -> Sender<Cmd> {
    let (tx, rx) = channel();
    let (tx2, hwnd) = (tx.clone(), hwnd.0 as isize);
    let _ = std::thread::Builder::new().name("media".into()).stack_size(256 * 1024).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let Some(mgr) = Manager::RequestAsync().ok().and_then(|a| a.join().ok()) else { return };
        let t = tx2.clone();
        let _ = mgr.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            let _ = t.send(Cmd::Sessions);
            Ok(())
        }));
        let mut w = Worker { hwnd, tx: tx2, mgr, all: vec![], pick: None, art_key: String::new(), art: None, accent: 0xffffffff, side, tries: 0 };
        w.subscribe();
        w.publish(true);
        loop {
            // The title is shown at once; the cover often lands a moment later.
            let wait = if w.art.is_none() && w.tries > 0 { 300 } else { u32::MAX as u64 };
            let first = match rx.recv_timeout(std::time::Duration::from_millis(wait)) {
                Ok(c) => c,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    w.tries = w.tries.saturating_sub(1);
                    w.publish(true);
                    continue;
                }
                Err(_) => break,
            };
            // Players send changes in bursts; one refresh answers all of them.
            let (mut sessions, mut props, mut any) = (false, false, false);
            let mut todo = Some(first);
            while let Some(c) = todo {
                match c {
                    Cmd::Sessions => sessions = true,
                    Cmd::Props => props = true,
                    Cmd::State => any = true,
                    c => {
                        w.act(c);
                    }
                }
                todo = rx.try_recv().ok();
            }
            if sessions {
                w.subscribe();
            }
            if sessions || props || any {
                w.publish(sessions || props);
            }
        }
    });
    tx
}

/// Runs in a helper process: UI Automation is heavy and only needed for a moment.
pub fn apple_seek(target: f64, dur: f64, was_playing: bool) -> Option<()> {
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn find(h: HWND, l: LPARAM) -> BOOL {
        let mut t = [0u16; 40];
        let n = GetWindowTextW(h, &mut t).max(0) as usize;
        if String::from_utf16_lossy(&t[..n]) == "Apple Music" && IsWindowVisible(h).as_bool() {
            *(l.0 as *mut HWND) = h;
            return false.into();
        }
        true.into()
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let session = || -> Option<Session> {
            Manager::RequestAsync().ok()?.join().ok()?.GetSessions().ok()?.into_iter().find(|s| s.SourceAppUserModelId().is_ok_and(|i| is_apple(&i.to_string_lossy())))
        };
        // A paused Apple Music ignores its slider, so it plays for the length of the jump.
        let s = session();
        if !was_playing {
            let s = s.as_ref()?;
            let _ = s.TryPlayAsync().ok()?.join();
            for _ in 0..20 {
                if Worker::playing(s) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
        }
        let mut h = HWND::default();
        let _ = EnumWindows(Some(find), LPARAM(&mut h as *mut _ as isize));
        let done = (|| {
            let ui: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
            let root = ui.ElementFromHandle(h).ok()?;
            // Only a slider as long as the song can be its scrubber; the volume never is.
            let fits = |e: &IUIAutomationElement| -> Option<(IUIAutomationRangeValuePattern, f64)> {
                let bar: IUIAutomationRangeValuePattern = e.GetCurrentPattern(UIA_RangeValuePatternId).ok()?.cast().ok()?;
                let max = bar.CurrentMaximum().ok()?;
                ((max - dur).abs() <= 2.0).then_some((bar, max))
            };
            let named = ui.CreatePropertyCondition(UIA_AutomationIdPropertyId, &windows::Win32::System::Variant::VARIANT::from("LCDScrubber")).ok()?;
            let (bar, max) = root.FindFirst(TreeScope_Descendants, &named).ok().and_then(|e| fits(&e)).or_else(|| {
                // The name may change with an update of the app.
                let sliders = ui.CreatePropertyCondition(UIA_ControlTypePropertyId, &windows::Win32::System::Variant::VARIANT::from(UIA_SliderControlTypeId.0)).ok()?;
                let v = root.FindAll(TreeScope_Descendants, &sliders).ok()?;
                (0..v.Length().ok()?).find_map(|i| fits(&v.GetElement(i).ok()?))
            })?;
            bar.SetValue(target.clamp(0.0, max)).ok()
        })();
        if done.is_none() {
            // Its window is closed to the tray, say. Newer versions may listen to the plain request.
            if let Some(s) = &s {
                let _ = s.TryChangePlaybackPositionAsync((target * 1e7) as i64).ok().and_then(|a| a.join().ok());
            }
        }
        if !was_playing {
            std::thread::sleep(std::time::Duration::from_millis(350));
            let _ = s?.TryPauseAsync().ok()?.join();
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn apple_music_fields() {
        let f = |id: &str, a: &str, b: &str| split_artist(id, a.into(), b.into());
        assert_eq!(f(APPLE_MUSIC, "Queen — Jazz", ""), ("Queen".into(), "Jazz".into()));
        assert_eq!(f(APPLE_MUSIC, "Queen — Jazz — Deluxe", ""), ("Queen".into(), "Jazz — Deluxe".into()));
        assert_eq!(f(APPLE_MUSIC, "AC-DC", ""), ("AC-DC".into(), "".into()));
        assert_eq!(f("Spotify.exe", "Queen — Jazz", ""), ("Queen — Jazz".into(), "".into()));
        assert_eq!(f(APPLE_MUSIC, "Queen — Live", "Other"), ("Queen — Live".into(), "Other".into()));
    }
    #[test]
    fn timeline_origin() {
        assert_eq!(timeline(0, 0, 0, 100, 40), (40, 100, 0));
        assert_eq!(timeline(10, 110, 0, 0, 40), (30, 100, 10));
        assert_eq!(timeline(0, 0, 0, 0, 0), (0, 0, 0));
    }
}
