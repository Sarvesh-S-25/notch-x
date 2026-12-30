//! What the notch looks like, and what a click does. Drawn from scratch each frame;
//! every widget registers its own click zone as it is drawn.

use crate::agents::{Link, State};
use crate::app::*;
use crate::clip::What;
use crate::gfx::{mix, with_a, Canvas, Color};
use crate::media::Cmd;
use crate::search::{clock, Act, Look};
use crate::text::{st, BOLD, REG, SEMI};
use crate::{sys, util};
use std::time::{Duration, Instant};

const WHITE: Color = 0xfff5f5f7;
const DIM: Color = 0xa0ebebf5;
const FAINT: Color = 0x5cebebf5;
const CARD: Color = 0x17ffffff;
const GREEN: Color = 0xff30d158;
const RED: Color = 0xffff453a;
const ORANGE: Color = 0xffff9f0a;

/// name, body, accent
pub const THEMES: [(&str, Color, Color); 7] = [
    ("Midnight", 0xff000000, 0xff0a84ff),
    ("Graphite", 0xff19191c, 0xffa9b4c6),
    ("Deep Space", 0xff0c0a20, 0xff8b7bff),
    ("Forest", 0xff07140e, 0xff34d17a),
    ("Sakura", 0xff1f1018, 0xffff86b8),
    ("Ember", 0xff1a0d08, 0xffff8a3d),
    ("Synthwave", 0xff17082a, 0xffff4fd8),
];

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ago(d: Duration) -> String {
    match d.as_secs() {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}

fn mmss(ms: i64) -> String {
    clock((ms.max(0) / 1000) as u32)
}

fn speed(b: f32) -> String {
    match b {
        b if b >= 1e6 => format!("{:.1} MB/s", b / 1e6),
        b if b >= 1e3 => format!("{:.0} KB/s", b / 1e3),
        _ => "0 KB/s".into(),
    }
}

fn weather_look(code: i32, day: bool) -> (char, &'static str) {
    match code {
        0 | 1 => (if day { '\u{E706}' } else { '\u{E708}' }, "Clear"),
        2 => ('\u{E753}', "Partly cloudy"),
        3 => ('\u{E753}', "Cloudy"),
        45 | 48 => ('\u{E753}', "Fog"),
        51..=57 => ('\u{EB42}', "Drizzle"),
        61..=67 | 80..=82 => ('\u{EB42}', "Rain"),
        71..=77 | 85 | 86 => ('\u{E9CA}', "Snow"),
        95..=99 => ('\u{E945}', "Storm"),
        _ => ('\u{E753}', ""),
    }
}

/// Days in a month and the weekday of its first day, Monday as 0.
fn month_shape(y: i32, m: i32) -> (i32, i32) {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let n = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(m - 1) as usize];
    // Zeller's congruence, shifted so Monday is 0.
    let (yy, mm) = if m < 3 { (y - 1, m + 12) } else { (y, m) };
    let h = (1 + 13 * (mm + 1) / 5 + yy + yy / 4 - yy / 100 + yy / 400) % 7;
    (n, (h + 5) % 7)
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

impl App {
    pub fn accent(&self) -> Color {
        THEMES[self.set.theme as usize % THEMES.len()].2
    }
    fn tint(&self) -> Color {
        self.media.as_ref().filter(|m| m.art.is_some()).map_or(self.accent(), |m| m.accent)
    }

    /// Registers a click zone and says how hovered it is.
    fn hot(&mut self, cv: &Canvas, id: Id, x: f32, y: f32, w: f32, h: f32) -> f32 {
        // Pages sliding away can't be clicked.
        if cv.alpha > 0.5 {
            let (mut l, mut t, mut r, mut b) = (x, y, x + w, y + h);
            if let Some(v) = self.view {
                (l, t, r, b) = (l.max(v[0]), t.max(v[1]), r.min(v[0] + v[2]), b.min(v[1] + v[3]));
            }
            if r > l && b > t {
                self.zones.push(Zone { id, r: [l + cv.ox - self.left(cv), t + cv.oy, r - l, b - t] });
            }
        }
        let v = self.hover.get(&id).copied().unwrap_or(0.0);
        let held = self.press.is_some_and(|p| p.0 == id) && self.hot == Some(id);
        if held { v * 0.6 } else { v }
    }
    fn left(&self, cv: &Canvas) -> f32 {
        (cv.w as f32 / cv.s - self.w.x) * 0.5
    }

    fn icon_button(&mut self, cv: &mut Canvas, id: Id, g: char, cx: f32, cy: f32, size: f32, c: Color) {
        let r = size * 0.95;
        let h = self.hot(cv, id, cx - r, cy - r, r * 2.0, r * 2.0);
        cv.rrect(cx - r, cy - r, r * 2.0, r * 2.0, r, with_a(0x24ffffff, h));
        self.text.clone().icon(cv, g, cx, cy, size, mix(c, WHITE, h));
    }

    fn chip(&mut self, cv: &mut Canvas, id: Id, s: &str, x: f32, y: f32, h: f32, on: bool) -> f32 {
        let t = self.text.clone();
        let w = t.size(cv, s, st(12.0, SEMI)).0 + 24.0;
        let v = self.hot(cv, id, x, y, w, h);
        let a = self.accent();
        cv.rrect(x, y, w, h, h / 2.0, if on { a } else { mix(0x1cffffff, 0x38ffffff, v) });
        t.mid(cv, s, x + w / 2.0, y + h / 2.0, st(12.0, SEMI), if on && a & 0xff00 > 0xa000 { 0xff101012 } else { WHITE });
        w
    }

    fn slider(&mut self, cv: &mut Canvas, id: Id, x: f32, cy: f32, w: f32, v: f32, c: Color) {
        let h = self.hot(cv, id, x, cy - 10.0, w, 20.0);
        let h = if self.press.is_some_and(|p| p.0 == id) { 1.0 } else { h };
        let t = 4.0 + h * 2.5;
        let v = v.clamp(0.0, 1.0);
        cv.rrect(x, cy - t / 2.0, w, t, t / 2.0, 0x30ffffff);
        if v > 0.0 {
            cv.rrect(x, cy - t / 2.0, (w * v).max(t), t, t / 2.0, c);
        }
        if h > 0.02 {
            let r = 6.0 * h;
            cv.rrect(x + w * v - r, cy - r, r * 2.0, r * 2.0, r, WHITE);
        }
    }

    /// Five bars that follow what is actually playing.
    fn wave(&mut self, cv: &mut Canvas, x: f32, cy: f32, h: f32, c: Color) {
        let on = self.media.as_ref().is_some_and(|m| m.playing);
        if self.audio.is_none() && on {
            self.audio = crate::audio::Audio::new(self.set.hud.then_some(self.hwnd));
        }
        let peak = if on { self.audio.as_ref().map_or(0.4, |a| a.peak()) } else { 0.0 };
        // For pictures of it: bars without a sound.
        #[cfg(feature = "dev")]
        let peak = if std::env::var_os("NOTCH_LOUD").is_some() { 0.4 } else { peak };
        self.level += (peak.sqrt() - self.level) * 0.45;
        let t = self.now.duration_since(self.blink).as_secs_f32();
        for i in 0..5 {
            let k = 0.55 + 0.45 * ((t * (7.0 + i as f32 * 1.7) + i as f32 * 1.9).sin());
            let to = (self.level * k * [0.7, 1.0, 0.85, 1.05, 0.65][i]).clamp(0.08, 1.0);
            self.bars[i] += (to - self.bars[i]) * 0.5;
            let bh = (h * self.bars[i]).max(3.0);
            cv.rrect(x + i as f32 * 5.0, cy - bh / 2.0, 3.0, bh, 1.5, c);
        }
        if on || self.bars.iter().any(|b| *b > 0.09) {
            self.again(33, [x + cv.ox - self.left(cv) - 1.0, cy + cv.oy - h / 2.0 - 1.0, 27.0, h + 2.0]);
        }
    }

    pub fn draw(&mut self, cv: &mut Canvas, left: f32) {
        let body = THEMES[self.set.theme as usize % THEMES.len()].1;
        let (w, h) = (self.w.x, self.h.x);
        cv.ox = left;
        cv.rrect(0.0, 0.0, w, h, 0.0, body);
        let old = cv.push_clip(0.0, 0.0, w, h);
        let full = self.open_height(self.page);
        let open = smooth((h - full * 0.42) / (full * 0.45));
        // What is left of the panel is gone before the pill, however tall, has settled.
        let low = self.h.to.max(44.0) + 16.0;
        if self.mode == Mode::Open || (h > low + 4.0 && self.mode != Mode::Hint) {
            // Content is laid out at full width and revealed, so nothing reflows as the panel grows.
            cv.ox = left + (w - WIDTH) * 0.5;
            cv.alpha = if self.mode == Mode::Open { open } else { smooth((h - low) / (full - low).max(1.0)).powi(2) };
            self.panel(cv);
            if let Some(((x, y), at)) = self.flash {
                let age = at.elapsed().as_secs_f32();
                if age < 1.3 {
                    let t = self.text.clone();
                    let (fw, al) = (76.0, cv.alpha);
                    let (x, y) = ((x - fw / 2.0).clamp(8.0, WIDTH - fw - 8.0), (y - 36.0).max(8.0) - 4.0 * smooth(age * 6.0));
                    cv.alpha = al * smooth(age * 10.0) * (1.0 - smooth((age - 1.0) / 0.3));
                    cv.rrect(x, y, fw, 26.0, 13.0, 0xf0f2f2f7);
                    t.icon(cv, '\u{E73E}', x + 16.0, y + 13.0, 10.0, 0xff1a7f37);
                    t.left(cv, "Copied", x + 26.0, y + 13.0, st(12.0, SEMI), 0xff101012);
                    cv.alpha = al;
                    self.again(16, [x - 2.0, y - 6.0, fw + 4.0, 40.0]);
                } else {
                    self.flash = None;
                }
            }
            cv.ox = left;
        }
        if self.mode == Mode::Pill || (self.mode == Mode::Open && open < 0.2 && h > 20.0 && h < 60.0) {
            cv.alpha = if self.mode == Mode::Pill { 1.0 - smooth((h - self.h.to - 4.0) / 30.0) } else { 1.0 - smooth((h - 36.0) / 24.0) };
            self.pill(cv, w, h);
        }
        cv.alpha = 1.0;
        if self.mode == Mode::Hint {
            let p = self.progress();
            let a = self.accent();
            cv.rrect(w * 0.5 * (1.0 - p), h - 2.5, w * p, 2.5, 1.2, a);
            self.busy = true;
        }
        cv.clip = old;
        let free = (self.gap.x / crate::app::FLOAT).clamp(0.0, 1.0);
        let r = (h * 0.5).min(if self.mode == Mode::Open || h > 90.0 { 28.0 } else { 20.0 + 8.0 * free });
        let ear = (h * 0.4).min(if h > 60.0 { 13.0 } else { 9.0 });
        cv.ox = 0.0;
        cv.notch_shape(left, w, h, r, ear, body, smooth((h - 30.0) / 90.0) * 0.42 * (1.0 - free), free);
    }

    // ---- small states ----

    /// The song: only its cover and the bars when small (k = 0), with its name when big (k = 1).
    fn song(&mut self, cv: &mut Canvas, w: f32, cy: f32, k: f32) {
        let Some(m) = self.media.clone() else { return };
        let t = self.text.clone();
        let (side, x) = (18.0 + 18.0 * k, 8.0 + 4.0 * k);
        match &m.art {
            Some(a) => cv.img(a, x, cy - side / 2.0, side, side, 5.0 + 3.0 * k),
            None => t.icon(cv, '\u{E8D6}', x + side / 2.0, cy, 13.0 + 5.0 * k, WHITE),
        }
        let al = cv.alpha;
        if k > 0.02 {
            cv.alpha = al * k;
            let room = (w - 112.0).max(1.0);
            t.left(cv, &m.title, 60.0, cy - 8.5, st(13.5, SEMI).max(room), WHITE);
            t.left(cv, &m.artist, 60.0, cy + 9.0, st(12.0, REG).max(room), DIM);
            cv.alpha = al;
        }
        let c = self.tint();
        self.wave(cv, w - 35.0 - 5.0 * k, cy, 14.0 + 6.0 * k, c);
    }

    fn pill(&mut self, cv: &mut Canvas, w: f32, now: f32) {
        let t = self.text.clone();
        let small = self.mode == Mode::Pill && (self.toast.is_none() || matches!(self.toast, Some((Toast::Track, _))));
        // The small ones sit in the middle of whatever height there is just now.
        let h = if small { now } else { self.pill_height().min(62.0) };
        let cy = h / 2.0;
        self.zones.push(Zone { id: Id::Body, r: [0.0, 0.0, w, h] });
        match self.toast.as_ref().map(|t| t.0.clone()) {
            Some(Toast::Track) => {
                self.song(cv, w, cy, smooth((h - 32.0) / 20.0));
            }
            Some(Toast::Volume) => {
                let (v, mute) = self.audio.as_ref().map_or((0.0, false), |a| a.get());
                t.icon(cv, if mute || v == 0.0 { '\u{E74F}' } else { '\u{E767}' }, 26.0, cy, 15.0, WHITE);
                cv.rrect(46.0, cy - 3.0, w - 96.0, 6.0, 3.0, 0x30ffffff);
                cv.rrect(46.0, cy - 3.0, ((w - 96.0) * v).max(6.0), 6.0, 3.0, if mute { DIM } else { WHITE });
                t.right(cv, &format!("{:.0}", v * 100.0), w - 18.0, cy, st(12.5, SEMI).tnum(), WHITE);
            }
            Some(Toast::Shot(p)) => {
                match self.pic(&p) {
                    Some(i) => cv.img(&i, 12.0, 8.0, 46.0, 46.0, 9.0),
                    None => cv.rrect(12.0, 8.0, 46.0, 46.0, 9.0, CARD),
                }
                t.left(cv, "Screenshot saved", 70.0, cy - 8.5, st(13.5, SEMI), WHITE);
                t.left(cv, "Copied. Drag it anywhere", 70.0, cy + 9.0, st(12.0, REG).max(w - 84.0), DIM);
            }
            Some(Toast::Got(who, v)) => {
                match v.first().and_then(|p| self.pic(p)) {
                    Some(i) => cv.img(&i, 12.0, 8.0, 46.0, 46.0, 9.0),
                    None => {
                        cv.rrect(12.0, 8.0, 46.0, 46.0, 9.0, CARD);
                        t.icon(cv, '\u{E8A5}', 35.0, cy, 20.0, DIM);
                    }
                }
                let name = v.first().map(|p| util::file_name(p)).unwrap_or_default();
                t.left(cv, &if v.len() == 1 { name } else { format!("{} files", v.len()) }, 70.0, cy - 8.5, st(13.5, SEMI).max(w - 86.0), WHITE);
                t.left(cv, &format!("From {who}. Drag it anywhere, or click to open"), 70.0, cy + 9.0, st(12.0, REG).max(w - 84.0), DIM);
            }
            Some(Toast::Link(who, l)) => {
                let a = self.accent();
                t.icon(cv, '\u{E71B}', 30.0, cy, 17.0, a);
                t.left(cv, &l, 56.0, cy - 8.5, st(13.5, SEMI).max(w - 74.0), WHITE);
                t.left(cv, &format!("From {who}, copied. Click to open it"), 56.0, cy + 9.0, st(12.0, REG).max(w - 74.0), DIM);
            }
            Some(Toast::Phone(q)) => {
                let a = self.accent();
                t.icon(cv, '\u{E8EA}', 30.0, 27.0, 20.0, a);
                t.left(cv, &format!("{} wants to send", q.who), 56.0, 18.0, st(13.5, SEMI).max(w - 74.0), WHITE);
                let all = self.phone_asks(&q);
                for (i, l) in all.iter().enumerate() {
                    t.left(cv, l, 56.0, 37.0 + i as f32 * 17.0, st(12.5, REG), 0xe0ffffff);
                }
                self.phone_buttons(cv, &q, w - 16.0, 36.0 + all.len() as f32 * 17.0);
            }
            Some(Toast::Alarm(s)) => {
                let p = 0.5 + 0.5 * (self.now.duration_since(self.blink).as_secs_f32() * 5.0).sin();
                cv.rrect(14.0, cy - 16.0, 32.0, 32.0, 16.0, with_a(ORANGE, 0.25 + 0.35 * p));
                t.icon(cv, '\u{EA8F}', 30.0, cy, 16.0, ORANGE);
                t.left(cv, &s, 58.0, cy, st(13.5, SEMI).max(w - 74.0), WHITE);
                self.again(33, [12.0, cy - 18.0, 36.0, 36.0]);
            }
            Some(Toast::Agent(n)) if n.reply != 0 => {
                self.agent_mark(cv, &n, 30.0, 27.0);
                let x = 56.0 + t.left(cv, &format!("{} asks", crate::agents::name(&n.agent)), 56.0, 18.0, st(13.5, SEMI), WHITE);
                t.left(cv, &n.project, x + 8.0, 18.0, st(12.0, REG).max((w - x - 26.0).max(1.0)), FAINT);
                let all = self.asked(&n);
                for (i, l) in all.iter().enumerate() {
                    t.left(cv, l, 56.0, 37.0 + i as f32 * 17.0, st(12.5, REG), 0xe0ffffff);
                }
                let y = 36.0 + all.len() as f32 * 17.0;
                if crate::agents::waiting(&n) {
                    for (id, s, x, bw, c) in [(Id::Allow, "Allow", w - 100.0, 84.0, GREEN), (Id::Deny, "Deny", w - 188.0, 80.0, 0xff636366)] {
                        let v = self.hot(cv, id, x, y, bw, 30.0);
                        cv.rrect(x, y, bw, 30.0, 15.0, mix(with_a(c, 0.72), c, v));
                        t.mid(cv, s, x + bw / 2.0, y + 15.0, st(13.0, SEMI), if id == Id::Allow { 0xff08200e } else { WHITE });
                    }
                    t.left(cv, if n.text.starts_with("May I change ") { "The change itself is shown in its window" } else { "Once, for this only" }, 56.0, y + 15.0, st(11.0, REG), FAINT);
                } else {
                    t.left(cv, "Now asked in its own window. Click to go there", 56.0, y + 15.0, st(11.5, REG), DIM);
                }
                self.again(500, [0.0, y, w, 34.0]);
            }
            Some(Toast::Agent(n)) => {
                self.agent_mark(cv, &n, 30.0, cy);
                let x = 56.0 + t.left(cv, &crate::agents::headline(&n), 56.0, cy - 8.5, st(13.5, SEMI), WHITE);
                t.left(cv, &n.project, x + 8.0, cy - 8.5, st(12.0, REG).max((w - x - 26.0).max(1.0)), FAINT);
                t.left(cv, if n.text.is_empty() { "Click to go there" } else { &n.text }, 56.0, cy + 9.0, st(12.0, REG).max(w - 76.0), DIM);
            }
            Some(Toast::Answer(s)) => {
                let a = self.accent();
                t.icon(cv, '\u{E99A}', 30.0, cy, 18.0, a);
                t.left(cv, &format!("{} has answered", crate::ask::name(&self.set.ask)), 56.0, cy - 8.5, st(13.5, SEMI), WHITE);
                t.left(cv, &s, 56.0, cy + 9.0, st(12.0, REG).max(w - 76.0), DIM);
            }
            Some(Toast::Say(g, s, c)) => {
                if g == '\u{E91F}' {
                    cv.rrect(17.0, cy - 8.0, 16.0, 16.0, 5.0, c);
                    cv.stroke(17.0, cy - 8.0, 16.0, 16.0, 5.0, 1.0, 0x50ffffff);
                } else {
                    t.icon(cv, g, 26.0, cy, 15.0, c);
                }
                t.left(cv, &s, 44.0, cy, st(13.0, SEMI).max(w - 60.0), WHITE);
            }
            None if self.voice.busy() && self.recording.is_none() => {
                use crate::voice::State;
                let on = matches!(self.voice.state, State::On | State::Start);
                self.voice_bars(cv, 18.0, cy, 20.0);
                let s = self.voice.all();
                let style = st(13.0, REG);
                // The newest words, as many as fit.
                let room = if on { w - 128.0 } else { w - 66.0 };
                let mut from = s.char_indices().rev().nth(90).map_or(0, |c| c.0);
                while from < s.len() && t.size(cv, &s[from..], style).0 > room {
                    from += s[from..].find(' ').map_or(s.len() - from, |i| i + 1);
                }
                let hint = match self.voice.state { State::Start => "One moment…", State::On => "Listening. Speak now", _ => "Writing the last words…" };
                if s.is_empty() { t.left(cv, hint, 50.0, cy, style, DIM) } else { t.left(cv, &s[from..], 50.0, cy, style.max(room), if on { WHITE } else { DIM }) };
                if on {
                    let v = self.hot(cv, Id::Mic, w - 68.0, cy - 13.0, 54.0, 26.0);
                    cv.rrect(w - 68.0, cy - 13.0, 54.0, 26.0, 13.0, mix(0x40ff453a, 0x90ff453a, v));
                    t.mid(cv, "Stop", w - 41.0, cy, st(12.0, SEMI), WHITE);
                }
            }
            None if self.recording.is_some() => {
                let s = self.recording.unwrap().elapsed().as_secs() as u32;
                cv.rrect(13.0, cy - 4.5, 9.0, 9.0, 4.5, if s % 2 == 0 { RED } else { with_a(RED, 0.5) });
                t.left(cv, &clock(s), 30.0, cy, st(12.5, SEMI).tnum(), WHITE);
                let v = self.hot(cv, Id::Tool(9), w - 54.0, cy - 10.0, 49.0, 20.0);
                cv.rrect(w - 54.0, cy - 10.0, 49.0, 20.0, 10.0, mix(0x40ff453a, 0x90ff453a, v));
                t.mid(cv, "Stop", w - 29.5, cy, st(11.5, SEMI), WHITE);
                self.again(250, [0.0, 0.0, w, h]);
            }
            None if self.phone.load.is_some() => {
                let p = self.phone.load.as_ref().unwrap().0;
                let a = self.accent();
                cv.ring(17.0, cy, 7.0, 2.6, 0.0, 1.0, 0x30ffffff);
                cv.ring(17.0, cy, 7.0, 2.6, 0.0, p, a);
                t.right(cv, &format!("{:.0}%", p * 100.0), w - 13.0, cy, st(12.5, SEMI).tnum(), WHITE);
            }
            None if self.timer.end.is_some() => {
                let left = self.timer.left().as_secs_f32();
                let c = self.accent();
                cv.ring(17.0, cy, 7.0, 2.6, 0.0, 1.0, 0x30ffffff);
                cv.ring(17.0, cy, 7.0, 2.6, 0.0, left / self.timer.total.max(1) as f32, c);
                t.right(cv, &clock(left.ceil() as u32), w - 13.0, cy, st(12.5, SEMI).tnum(), WHITE);
                self.again(200, [0.0, 0.0, w, h]);
            }
            None if self.media.as_ref().is_some_and(|m| m.playing) => {
                let k = if self.mode == Mode::Pill { smooth((h - 32.0) / 20.0) } else { 0.0 };
                self.song(cv, w, cy, k);
            }
            // Nothing going on: plain black, as on the phone.
            None => {}
        }
    }

    // ---- panel ----

    pub fn panel(&mut self, cv: &mut Canvas) {
        self.bar(cv);
        let (al, ox) = (cv.alpha, cv.ox);
        let p = smooth(self.slide.x);
        let dir = {
            let i = |p: Page| TABS.iter().position(|t| t.0 == p).unwrap_or(9) as i32;
            if i(self.page) >= i(self.prev_page) { 1.0 } else { -1.0 }
        };
        // The old page only fades; two moving layers would double the work for no gain.
        cv.alpha = al * p;
        cv.ox = ox + (1.0 - p) * 26.0 * dir;
        match self.page {
            Page::Home => self.home(cv),
            Page::Shelf => self.shelf_page(cv),
            Page::Tools => self.tools_page(cv),
            Page::Clip => self.clip_page(cv),
            Page::Timer => self.timer_page(cv),
            Page::Notes => self.notes_page(cv),
            Page::Projects => self.projects_page(cv),
            Page::System => self.system_page(cv),
            Page::Settings => self.settings_page(cv),
            Page::Search => self.search_page(cv),
            Page::Agents => self.agents_page(cv),
            Page::Disk => self.disk_page(cv),
            Page::Files => self.files_page(cv),
            Page::Voice => self.voice_page(cv),
            Page::Phone => self.phone_page(cv),
        }
        cv.alpha = al;
        cv.ox = ox;
    }

    fn bar(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        cv.rrect(self.tab_x.x, 8.0, 34.0, 28.0, 10.0, with_a(0x2affffff, ((self.tab_x.x + 40.0) / 40.0).clamp(0.0, 1.0)));
        for (i, (p, g, name)) in TABS.into_iter().enumerate() {
            let x = 14.0 + i as f32 * TAB;
            let h = self.hot(cv, Id::Tab(p), x, 6.0, TAB, 32.0);
            let on = self.page == p || (p == Page::System && self.page == Page::Disk);
            t.icon(cv, g, x + 17.0, 22.0, 15.5, if on { WHITE } else { mix(DIM, WHITE, h) });
            if p == Page::Shelf && !self.shelf.is_empty() {
                let a = self.accent();
                cv.rrect(x + 24.0, 11.0, 6.0, 6.0, 3.0, a);
            }
            if p == Page::Agents {
                if let Some(s) = self.agents.iter().find(|s| s.unseen) {
                    cv.rrect(x + 24.0, 11.0, 6.0, 6.0, 3.0, if s.news.state == State::Ask { ORANGE } else { GREEN });
                }
            }
            let _ = name;
        }
        let mut x = WIDTH - 18.0;
        let n = util::now_local();
        x -= t.right(cv, &format!("{:02}:{:02}", n.wHour, n.wMinute), x, 22.0, st(12.5, SEMI).tnum(), WHITE) + 12.0;
        if let Some((b, plug)) = self.battery {
            let c = if plug { GREEN } else if b <= 20 { RED } else { WHITE };
            cv.stroke(x - 25.0, 16.5, 22.0, 11.0, 3.5, 1.0, FAINT);
            cv.rrect(x - 2.0, 20.0, 1.6, 4.0, 0.8, FAINT);
            cv.rrect(x - 23.0, 18.5, (18.0 * b as f32 / 100.0).max(2.0), 7.0, 1.8, c);
            x -= 32.0;
            x -= t.right(cv, &format!("{b}%"), x, 22.0, st(11.5, REG).tnum(), DIM) + 8.0;
        }
        for (id, g, on) in [(Id::Pin, if self.pinned { '\u{E841}' } else { '\u{E718}' }, self.pinned), (Id::Tab(Page::Settings), '\u{E713}', self.page == Page::Settings), (Id::Tab(Page::Search), '\u{E721}', self.page == Page::Search), (Id::Mic, '\u{E720}', self.page == Page::Voice || self.voice.busy()), (Id::Tab(Page::Phone), '\u{E8EA}', self.page == Page::Phone)] {
            x -= 14.0;
            let c = if on { self.accent() } else { DIM };
            self.icon_button(cv, id, g, x, 22.0, 14.0, c);
            x -= 16.0;
        }
        self.again(5000, [WIDTH - 60.0, 10.0, 50.0, 24.0]);
    }

    fn home(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        match self.media.clone() {
            Some(m) => {
                let c = self.tint();
                cv.glow(70.0, 100.0, 170.0, with_a(c, 0.22));
                match &m.art {
                    Some(a) => {
                        cv.img(a, 18.0, 50.0, 106.0, 106.0, 14.0);
                        cv.stroke(18.0, 50.0, 106.0, 106.0, 14.0, 1.0, 0x22ffffff);
                    }
                    None => {
                        cv.rrect(18.0, 50.0, 106.0, 106.0, 14.0, CARD);
                        t.icon(cv, '\u{E8D6}', 71.0, 103.0, 34.0, DIM);
                    }
                }
                let (x, w) = (140.0, 228.0);
                t.left(cv, if m.title.is_empty() { "Unknown" } else { &m.title }, x, 60.0, st(16.0, SEMI).max(w - 34.0), WHITE);
                self.wave(cv, x + w - 24.0, 60.0, 18.0, c);
                let sub = if m.album.is_empty() { m.artist.clone() } else { format!("{} · {}", m.artist, m.album) };
                t.left(cv, &sub, x, 80.0, st(12.5, REG).max(w), DIM);
                let now = m.now();
                if m.dur > 0 {
                    let mut f = now as f32 / m.dur as f32;
                    // Show where the user let go until the player has caught up.
                    if let Some((to, at)) = self.seek_to {
                        if at.elapsed().as_millis() < 1500 && (f - to).abs() > 0.02 || self.press.is_some_and(|p| p.0 == Id::Seek) {
                            f = to;
                        } else {
                            self.seek_to = None;
                        }
                    }
                    if m.seek {
                        self.slider(cv, Id::Seek, x, 101.0, w, f, WHITE);
                    } else {
                        cv.rrect(x, 99.0, w, 4.0, 2.0, 0x30ffffff);
                        cv.rrect(x, 99.0, (w * f).max(4.0), 4.0, 2.0, WHITE);
                    }
                    let at = (f as f64 * m.dur as f64) as i64;
                    t.left(cv, &mmss(at), x, 115.0, st(10.5, REG).tnum(), FAINT);
                    t.right(cv, &format!("-{}", mmss(m.dur - at)), x + w, 115.0, st(10.5, REG).tnum(), FAINT);
                    if m.playing {
                        self.again(200, [x - 8.0, 90.0, w + 16.0, 34.0]);
                    }
                }
                let (cx, cy) = (x + w / 2.0, 140.0);
                self.icon_button(cv, Id::Prev, '\u{E892}', cx - 46.0, cy, 18.0, WHITE);
                self.icon_button(cv, Id::Next, '\u{E893}', cx + 46.0, cy, 18.0, WHITE);
                let h = self.hot(cv, Id::Play, cx - 20.0, cy - 20.0, 40.0, 40.0);
                let r = 18.0 + h * 1.5;
                cv.rrect(cx - r, cy - r, r * 2.0, r * 2.0, r, WHITE);
                t.icon(cv, if m.playing { '\u{F8AE}' } else { '\u{F5B0}' }, cx, cy, 16.0, 0xff101012);
                if let Some(s) = m.shuffle {
                    self.icon_button(cv, Id::Shuffle, '\u{E8B1}', cx - 92.0, cy, 14.0, if s { c } else { DIM });
                }
                if let Some(r) = m.repeat {
                    self.icon_button(cv, Id::Repeat, if r == 2 { '\u{E8ED}' } else { '\u{E8EE}' }, cx + 92.0, cy, 14.0, if r > 0 { c } else { DIM });
                }
                let name = m.name();
                if m.players > 1 {
                    let h = self.hot(cv, Id::Player, 18.0, 162.0, 106.0, 22.0);
                    t.mid(cv, &format!("{name} ›"), 71.0, 173.0, st(11.5, SEMI).max(106.0), mix(DIM, WHITE, h));
                } else {
                    t.mid(cv, &name, 71.0, 173.0, st(11.5, SEMI).max(106.0), DIM);
                }
            }
            None => {
                t.left(cv, "Nothing playing", 24.0, 66.0, st(17.0, SEMI), WHITE);
                t.left(cv, "Start something and it shows up here.", 24.0, 90.0, st(12.5, REG), DIM);
                for (i, (n, g)) in [("Apple Music", '\u{EC4F}'), ("Spotify", '\u{E8D6}')].into_iter().enumerate() {
                    let x = 24.0 + i as f32 * 172.0;
                    let h = self.hot(cv, Id::Launch(i as u8), x, 110.0, 162.0, 44.0);
                    cv.rrect(x, 110.0, 162.0, 44.0, 14.0, mix(CARD, 0x30ffffff, h));
                    let id = if i == 0 { crate::media::APPLE_MUSIC } else { crate::media::SPOTIFY };
                    match self.pic(&format!("shell:AppsFolder\\{id}")) {
                        Some(p) => cv.img(&p, x + 10.0, 118.0, 28.0, 28.0, 7.0),
                        None => t.icon(cv, g, x + 24.0, 132.0, 18.0, WHITE),
                    }
                    t.left(cv, n, x + 48.0, 132.0, st(13.0, SEMI), WHITE);
                }
            }
        }
        // Volume and brightness
        let (v, mute) = self.audio.as_ref().map_or((0.0, false), |a| a.get());
        let half = self.bright.is_some();
        let x = if self.media.is_some() { 140.0 } else { 24.0 };
        let w = if half { 78.0 } else { 196.0 };
        self.icon_button(cv, Id::Mute, if mute || v == 0.0 { '\u{E74F}' } else if v < 0.5 { '\u{E993}' } else { '\u{E767}' }, x + 6.0, 184.0, 13.0, DIM);
        self.slider(cv, Id::Volume, x + 26.0, 184.0, w, if mute { 0.0 } else { v }, WHITE);
        if let Some(b) = self.bright {
            t.icon(cv, '\u{E706}', x + 126.0, 184.0, 13.0, DIM);
            self.slider(cv, Id::Bright, x + 146.0, 184.0, 82.0, b, WHITE);
        }
        self.side(cv);
    }

    /// The right side of the home page: the month, or the words of the song.
    fn side(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let (x, y, w, h) = (392.0, 46.0, 232.0, 154.0);
        cv.rrect(x, y, w, h, 18.0, 0x12ffffff);
        let playing = self.media.clone().filter(|m| !m.title.is_empty());
        if playing.is_some() {
            let on = self.set.lyrics;
            let c = if on { self.tint() } else { DIM };
            self.icon_button(cv, Id::Lyrics, '\u{ED1E}', x + w - 20.0, y + 18.0, 14.0, c);
        }
        if let (true, Some(m)) = (self.set.lyrics, playing) {
            if self.lyrics_state == 2 {
                let now = m.now() + 150;
                let i = self.lyrics.iter().rposition(|l| l.0 <= now);
                let old = cv.push_clip(x, y + 8.0, w, h - 16.0);
                let at = i.unwrap_or(0) as i32;
                let mut yy = y + 40.0;
                for k in at - 1..at + 5 {
                    let Some((_, s)) = usize::try_from(k).ok().and_then(|k| self.lyrics.get(k)) else {
                        if k < at { yy = y + 22.0; }
                        continue;
                    };
                    let cur = Some(k as usize) == i;
                    let style = st(if cur { 14.0 } else { 12.5 }, if cur { BOLD } else { SEMI }).wrap(w - if yy < y + 34.0 { 52.0 } else { 28.0 }, 40.0);
                    let s = if s.is_empty() { "♪" } else { s };
                    let hh = t.size(cv, s, style).1.min(40.0);
                    let yt = if k < at { yy - hh * 0.5 - 14.0 } else { yy - 8.0 };
                    t.block(cv, s, x + 14.0, yt, style, if cur { WHITE } else { FAINT });
                    yy = yt + hh + 14.0;
                }
                cv.clip = old;
                let next = self.lyrics.get(i.map_or(0, |i| i + 1)).map_or(1000, |l| (l.0 - now).clamp(30, 1000));
                if m.playing {
                    self.again(next as u32, [x, y, w, h]);
                }
                return;
            }
            let s = match self.lyrics_state {
                1 => "Looking for the words on lrclib.net…",
                _ => "No timed lyrics for this song",
            };
            t.block(cv, s, x + 14.0, y + 12.0, st(12.5, SEMI).wrap(w - 60.0, 40.0), DIM);
            return;
        }
        let n = util::now_local();
        let months = n.wYear as i32 * 12 + n.wMonth as i32 - 1 + self.month;
        let (yr, mo) = (months.div_euclid(12), months.rem_euclid(12) + 1);
        t.left(cv, MONTHS[(mo - 1) as usize], x + 14.0, y + 18.0, st(13.5, SEMI), WHITE);
        let mw = t.size(cv, MONTHS[(mo - 1) as usize], st(13.5, SEMI)).0;
        if self.month != 0 {
            t.left(cv, &yr.to_string(), x + 20.0 + mw, y + 18.0, st(12.0, REG), DIM);
        } else if let Some((g, s)) = self.weather_line() {
            t.icon(cv, g, x + 30.0 + mw, y + 18.0, 13.0, DIM);
            t.left(cv, &s, x + 41.0 + mw, y + 18.0, st(12.0, REG).max(70.0), DIM);
        }
        let e = if self.media.is_some() { 34.0 } else { 6.0 };
        self.icon_button(cv, Id::Month(-1), '\u{E76B}', x + w - 32.0 - e, y + 18.0, 10.0, DIM);
        self.icon_button(cv, Id::Month(1), '\u{E76C}', x + w - 12.0 - e, y + 18.0, 10.0, DIM);
        let (days, first) = month_shape(yr, mo);
        let cw = (w - 20.0) / 7.0;
        for (i, d) in ["M", "T", "W", "T", "F", "S", "S"].into_iter().enumerate() {
            t.mid(cv, d, x + 10.0 + (i as f32 + 0.5) * cw, y + 40.0, st(10.0, SEMI), FAINT);
        }
        let rows = (first + days + 6) / 7;
        let rh = if rows > 5 { 16.2 } else { 19.0 };
        let a = self.accent();
        for d in 1..=days {
            let k = first + d - 1;
            let (cx, cy) = (x + 10.0 + ((k % 7) as f32 + 0.5) * cw, y + 57.0 + (k / 7) as f32 * rh);
            let today = self.month == 0 && d == n.wDay as i32;
            if today {
                cv.rrect(cx - 9.0, cy - 9.0, 18.0, 18.0, 9.0, a);
            }
            t.mid(cv, &d.to_string(), cx, cy, st(11.0, if today { BOLD } else { REG }).tnum(), if today { 0xffffffff } else if k % 7 > 4 { DIM } else { WHITE });
        }
    }

    fn weather_line(&self) -> Option<(char, String)> {
        let w = self.weather.as_ref()?;
        let v: Vec<&str> = w.split('|').collect();
        let (g, _) = weather_look(v.get(1)?.parse().ok()?, *v.get(2)? != "0");
        Some((g, format!("{:.0}° {}", v[0].parse::<f32>().ok()?, v.get(5)?)))
    }

    fn shelf_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let a = self.accent();
        let (x, y, w, h) = (16.0, 46.0, 484.0, 132.0);
        cv.rrect(x, y, w, h, 18.0, if self.drag_in { with_a(a, 0.20) } else { 0x0effffff });
        if self.drag_in {
            cv.stroke(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 17.0, 2.0, a);
        }
        if self.shelf.is_empty() || self.drag_in {
            t.icon(cv, '\u{E896}', x + w / 2.0, y + 46.0, 24.0, if self.drag_in { WHITE } else { DIM });
            t.mid(cv, if self.drag_in { "Let go to keep it here" } else { "Drop files, pictures, links or text here" }, x + w / 2.0, y + 78.0, st(14.0, SEMI), WHITE);
            t.mid(cv, "They stay until you drag them out or clear them", x + w / 2.0, y + 98.0, st(12.0, REG), DIM);
        } else {
            let tw = 92.0;
            self.scroll_max = (self.shelf.len() as f32 * tw + 12.0 - w).max(0.0);
            self.scroll.to = self.scroll.to.min(self.scroll_max);
            let old = cv.push_clip(x + 2.0, y, w - 4.0, h);
            self.view = Some([x + 2.0, y, w - 4.0, h]);
            for i in 0..self.shelf.len() {
                let tx = x + 8.0 + i as f32 * tw - self.scroll.x;
                if tx > x + w || tx + tw < x {
                    continue;
                }
                let f = self.shelf[i].clone();
                let v = self.hot(cv, Id::Tile(i), tx.max(x), y + 6.0, (tw - 4.0).min(x + w - tx), h - 12.0);
                let on = self.picked.contains(&f);
                cv.rrect(tx, y + 6.0, tw - 4.0, h - 12.0, 13.0, if on { with_a(a, 0.35) } else { with_a(0x1cffffff, v) });
                match self.pic(&f) {
                    Some(p) => {
                        let k = (58.0 / p.w.max(p.h) as f32 * cv.s).min(1.0) / cv.s;
                        let (iw, ih) = (p.w as f32 * k, p.h as f32 * k);
                        cv.img(&p, tx + (tw - 4.0 - iw) / 2.0, y + 44.0 - ih / 2.0, iw, ih, 7.0);
                    }
                    None => t.icon(cv, '\u{E8A5}', tx + (tw - 4.0) / 2.0, y + 44.0, 30.0, DIM),
                }
                // Long names keep their ending, which says what the file is.
                let n = util::file_name(&f);
                let c: Vec<char> = n.chars().collect();
                let n = if c.len() > 24 { format!("{}…{}", c[..13].iter().collect::<String>(), c[c.len() - 9..].iter().collect::<String>()) } else { n };
                let style = st(11.0, REG).wrap(tw - 12.0, 31.0);
                let lw = t.size(cv, &n, st(11.0, REG)).0;
                if lw < tw - 14.0 {
                    t.mid(cv, &n, tx + (tw - 4.0) / 2.0, y + 91.0, st(11.0, REG), WHITE);
                } else {
                    t.block(cv, &n, tx + 6.0, y + 82.0, style, WHITE);
                }
                let xv = self.hover.get(&Id::TileX(i)).copied().unwrap_or(0.0).max(v);
                if xv > 0.02 {
                    let v = self.hot(cv, Id::TileX(i), tx + tw - 26.0, y + 10.0, 18.0, 18.0);
                    cv.rrect(tx + tw - 26.0, y + 10.0, 18.0, 18.0, 9.0, with_a(mix(0xff3a3a3c, RED, v), xv));
                    t.icon(cv, '\u{E711}', tx + tw - 17.0, y + 19.0, 8.0, with_a(WHITE, xv));
                }
            }
            cv.clip = old;
            self.view = None;
        }
        let n = self.picked.len();
        let (bx, bw) = (512.0, 112.0);
        for (i, (id, g, s)) in [(Id::Convert, '\u{E8AB}', "Convert"), (Id::ShelfCopy, '\u{E8C8}', "Copy"), (Id::ShelfShow, '\u{E838}', "Show"), (Id::ShelfClear, '\u{E74D}', if n > 0 { "Remove" } else { "Clear" })].into_iter().enumerate() {
            let by = 46.0 + i as f32 * 33.5;
            let live = !self.shelf.is_empty();
            let v = if live { self.hot(cv, id, bx, by, bw, 31.0) } else { 0.0 };
            let on = id == Id::Convert && !self.offers.is_empty();
            cv.rrect(bx, by, bw, 31.0, 11.0, if on { a } else { mix(CARD, 0x34ffffff, v) });
            let c = if live { WHITE } else { FAINT };
            t.icon(cv, g, bx + 18.0, by + 15.5, 13.0, c);
            t.left(cv, s, bx + 34.0, by + 15.5, st(12.5, SEMI), c);
            if i < 2 && n > 0 {
                t.right(cv, &n.to_string(), bx + bw - 12.0, by + 15.5, st(11.5, SEMI), DIM);
            }
        }
        if let Some(p) = self.converting {
            t.left(cv, &format!("Converting… {:.0}%", p * 100.0), 22.0, 204.0, st(12.5, SEMI).tnum(), WHITE);
            cv.rrect(150.0, 201.0, 474.0, 6.0, 3.0, 0x30ffffff);
            cv.rrect(150.0, 201.0, (474.0 * p).max(6.0), 6.0, 3.0, a);
        } else if !self.offers.is_empty() {
            let wide: f32 = self.offers.iter().map(|s| t.size(cv, s, st(12.0, SEMI)).0 + 24.0).sum();
            // With many formats the word in front gives way, then the gaps.
            let (mut cx, gap) = if 62.0 + wide + 6.0 * (self.offers.len() - 1) as f32 <= 624.0 {
                t.left(cv, "Make", 22.0, 206.0, st(12.5, SEMI), DIM);
                (62.0, 6.0)
            } else {
                (16.0, ((608.0 - wide) / (self.offers.len() - 1) as f32).clamp(1.0, 6.0))
            };
            for i in 0..self.offers.len() {
                let s = self.offers[i];
                cx += self.chip(cv, Id::To(i), s, cx, 192.0, 28.0, false) + gap;
            }
        }
    }

    fn tools_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let a = self.accent();
        let rec = self.recording.is_some();
        let list: [(char, &str, &str, bool); 10] = [
            ('\u{E7A8}', "Screenshot", "Ctrl Alt S", false),
            ('\u{E740}', "Full screen", "", false),
            ('\u{E8D2}', "Copy text", "Ctrl Alt T", false),
            ('\u{EF3C}', "Pick colour", "Ctrl Alt C", false),
            ('\u{ED63}', "Draw", "Ctrl Alt D", false),
            ('\u{EC32}', "Keep awake", if self.awake { "On" } else { "Off" }, self.awake),
            ('\u{E708}', "Dark mode", if self.dark { "On" } else { "Off" }, self.dark),
            (if self.mic == Some(true) { '\u{F781}' } else { '\u{E720}' }, "Microphone", match self.mic { Some(true) => "Muted", Some(false) => "On", None => "None" }, self.mic == Some(true)),
            ('\u{E72E}', "Lock", "", false),
            ('\u{E7C8}', if rec { "Stop" } else { "Record" }, if !self.ffmpeg { "Needs ffmpeg" } else { "" }, rec),
        ];
        for (i, (g, n, sub, on)) in list.into_iter().enumerate() {
            let (x, y) = (16.0 + (i % 5) as f32 * 122.4, 46.0 + (i / 5) as f32 * 74.0);
            let v = self.hot(cv, Id::Tool(i as u8), x, y, 118.0, 70.0);
            cv.rrect(x, y, 118.0, 70.0, 16.0, if on { with_a(a, 0.38 + 0.15 * v) } else { mix(CARD, 0x30ffffff, v) });
            t.icon(cv, g, x + 24.0, y + 22.0, 18.0, if i == 9 { RED } else { WHITE });
            t.left(cv, n, x + 14.0, y + 50.0, st(12.5, SEMI), WHITE);
            if !sub.is_empty() {
                t.right(cv, sub, x + 106.0, y + 22.0, st(10.0, REG).max(74.0), DIM);
            }
        }
        for i in 0..self.colours.len().min(14) {
            let c = 0xff000000 | self.colours[i];
            let x = 16.0 + i as f32 * 43.6;
            let v = self.hot(cv, Id::Swatch(i), x, 198.0, 38.0, 30.0);
            cv.rrect(x, 198.0 - v * 2.0, 38.0, 30.0, 10.0, c);
            cv.stroke(x, 198.0 - v * 2.0, 38.0, 30.0, 10.0, 1.0, 0x30ffffff);
        }
    }

    fn clip_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        t.left(cv, "Clipboard", 20.0, 56.0, st(14.0, SEMI), WHITE);
        if !self.set.clip_history {
            t.left(cv, "History is switched off in Settings.", 20.0, 90.0, st(12.5, REG), DIM);
            return;
        }
        if self.clips.items.is_empty() {
            t.mid(cv, "Copy something and it shows up here", WIDTH / 2.0, 160.0, st(14.0, SEMI), WHITE);
            t.mid(cv, "Kept in memory only. Passwords from password managers are never recorded.", WIDTH / 2.0, 182.0, st(12.0, REG), DIM);
            return;
        }
        t.right(cv, "Click to copy", WIDTH - 90.0, 56.0, st(11.5, REG), FAINT);
        let v = self.hot(cv, Id::ClipClear, WIDTH - 76.0, 44.0, 58.0, 24.0);
        cv.rrect(WIDTH - 76.0, 44.0, 58.0, 24.0, 12.0, mix(CARD, 0x38ffffff, v));
        t.mid(cv, "Clear", WIDTH - 47.0, 56.0, st(11.5, SEMI), WHITE);
        let (y0, vh, rh) = (74.0, 222.0, 44.5);
        let rows = (self.clips.items.len() + 1) / 2;
        self.scroll_max = (rows as f32 * rh - vh).max(0.0);
        self.scroll.to = self.scroll.to.min(self.scroll_max);
        let old = cv.push_clip(0.0, y0, WIDTH, vh);
        self.view = Some([0.0, y0, WIDTH, vh]);
        for i in 0..self.clips.items.len() {
            let (x, y) = (16.0 + (i % 2) as f32 * 306.0, y0 + (i / 2) as f32 * rh - self.scroll.x);
            if y > y0 + vh || y + rh < y0 {
                continue;
            }
            let (what, pin, label, g) = {
                let c = &self.clips.items[i];
                (c.what.clone(), c.pin, c.label(), c.icon())
            };
            let v = self.hot(cv, Id::Clip(i), x, y, 302.0, 40.0);
            let sub = [Id::ClipPin(i), Id::ClipX(i), Id::ClipPaste(i)].iter().map(|k| self.hover.get(k).copied().unwrap_or(0.0)).fold(0.0, f32::max);
            let v = v.max(sub);
            cv.rrect(x, y, 302.0, 40.0, 12.0, mix(CARD, 0x2cffffff, v));
            let pic = match &what {
                What::Image(p) => self.pic(p),
                What::Files(f) if f.len() == 1 => self.pic(&f[0]),
                _ => None,
            };
            match pic {
                Some(p) => cv.img(&p, x + 6.0, y + 6.0, 28.0, 28.0 * p.h as f32 / p.w as f32, 6.0),
                None => t.icon(cv, g, x + 20.0, y + 20.0, 14.0, DIM),
            }
            let room = 302.0 - 42.0 - if v > 0.02 { 84.0 } else if pin { 30.0 } else { 10.0 };
            t.left(cv, &label, x + 40.0, y + 20.0, st(12.5, REG).max(room), WHITE);
            if v > 0.02 {
                let al = cv.alpha;
                cv.alpha *= v;
                self.icon_button(cv, Id::ClipPaste(i), '\u{E77F}', x + 236.0, y + 20.0, 12.0, DIM);
                self.icon_button(cv, Id::ClipPin(i), if pin { '\u{E77A}' } else { '\u{E718}' }, x + 261.0, y + 20.0, 12.0, DIM);
                self.icon_button(cv, Id::ClipX(i), '\u{E711}', x + 286.0, y + 20.0, 10.0, DIM);
                cv.alpha = al;
            } else if pin {
                t.icon(cv, '\u{E841}', x + 284.0, y + 20.0, 11.0, DIM);
            }
        }
        cv.clip = old;
        self.view = None;
        self.scrollbar(cv, WIDTH - 8.0, y0, vh);
    }

    fn scrollbar(&self, cv: &mut Canvas, x: f32, y: f32, h: f32) {
        if self.scroll_max > 0.0 {
            let k = h / (h + self.scroll_max);
            cv.rrect(x, y + (h - h * k) * (self.scroll.x / self.scroll_max).clamp(0.0, 1.0), 3.0, h * k, 1.5, 0x40ffffff);
        }
    }

    fn timer_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let a = self.accent();
        let sw = self.timer.kind == Clock::Stopwatch;
        let (cx, cy, r) = (92.0, 119.0, 62.0);
        cv.ring(cx, cy, r, 8.0, 0.0, 1.0, 0x1cffffff);
        let run = if sw { self.timer.since.is_some() } else { self.timer.end.is_some() };
        let c = if self.timer.kind == Clock::Pomodoro && self.timer.rest { GREEN } else { a };
        if sw {
            let e = self.timer.stopwatch();
            let s = e.as_secs_f32();
            cv.ring(cx, cy, r, 8.0, (s / 60.0).fract() - 0.04, 0.08, c);
            t.mid(cv, &clock(e.as_secs() as u32), cx, cy - 4.0, st(if s >= 3600.0 { 20.0 } else { 26.0 }, SEMI).tnum(), WHITE);
            t.mid(cv, &format!(".{:02}", e.subsec_millis() / 10), cx, cy + 20.0, st(13.0, REG).tnum(), DIM);
        } else {
            let l = self.timer.left();
            cv.ring(cx, cy, r, 8.0, 0.0, l.as_secs_f32() / self.timer.total.max(1) as f32, c);
            let s = l.as_secs_f32().ceil() as u32;
            t.mid(cv, &clock(s), cx, cy - if self.timer.kind == Clock::Pomodoro { 5.0 } else { 0.0 }, st(if s >= 3600 { 21.0 } else { 27.0 }, SEMI).tnum(), WHITE);
            if self.timer.kind == Clock::Pomodoro {
                t.mid(cv, if self.timer.rest { "Break" } else { "Focus" }, cx, cy + 18.0, st(12.0, REG), DIM);
            }
        }
        if run {
            self.again(if sw { 16 } else { 50 }, [cx - 72.0, cy - 72.0, 144.0, 144.0]);
        }
        let mut x = 188.0;
        for (i, (s, k)) in [("Timer", Clock::Timer), ("Pomodoro", Clock::Pomodoro), ("Stopwatch", Clock::Stopwatch)].into_iter().enumerate() {
            x += self.chip(cv, Id::TimerMode(i as u8), s, x, 50.0, 28.0, self.timer.kind == k) + 6.0;
        }
        match self.timer.kind {
            Clock::Timer => {
                let mut x = 188.0;
                for m in [1u32, 3, 5, 10, 15, 25, 45, 60] {
                    let on = self.timer.total == m * 60;
                    let v = self.hot(cv, Id::Preset(m), x, 92.0, 48.0, 42.0);
                    cv.rrect(x, 92.0, 48.0, 42.0, 13.0, if on { 0x40ffffff } else { mix(CARD, 0x30ffffff, v) });
                    t.mid(cv, &m.to_string(), x + 24.0, 107.0, st(15.0, SEMI).tnum(), WHITE);
                    t.mid(cv, "min", x + 24.0, 123.0, st(10.0, REG), DIM);
                    x += 53.6;
                }
            }
            Clock::Pomodoro => {
                let n = self.timer.rounds;
                t.left(cv, "25 minutes of focus, 5 of rest, and a long break after four rounds.", 190.0, 100.0, st(12.5, REG).max(430.0), DIM);
                for i in 0..4 {
                    cv.rrect(190.0 + i as f32 * 20.0, 116.0, 14.0, 14.0, 7.0, if i < n % 4 || (n > 0 && n % 4 == 0) { a } else { 0x24ffffff });
                }
                t.left(cv, &format!("{n} done"), 276.0, 123.0, st(12.0, SEMI), DIM);
            }
            Clock::Stopwatch => {
                t.left(cv, "Runs on while the notch is closed.", 190.0, 110.0, st(12.5, REG), DIM);
            }
        }
        let v = self.hot(cv, Id::Start, 188.0, 148.0, 116.0, 36.0);
        cv.rrect(188.0, 148.0, 116.0, 36.0, 18.0, if run { mix(0x30ffffff, 0x48ffffff, v) } else { mix(a, 0xffffffff, v * 0.15) });
        let started = !sw && !run && self.timer.left.as_secs() as u32 != self.timer.total;
        t.mid(cv, if run { "Pause" } else if started || (sw && !self.timer.ran.is_zero()) { "Resume" } else { "Start" }, 246.0, 166.0, st(13.5, SEMI), if !run && a & 0xff00 > 0xa000 { 0xff101012 } else { WHITE });
        let v = self.hot(cv, Id::Reset, 312.0, 148.0, 90.0, 36.0);
        cv.rrect(312.0, 148.0, 90.0, 36.0, 18.0, mix(CARD, 0x34ffffff, v));
        t.mid(cv, "Reset", 357.0, 166.0, st(13.5, SEMI), WHITE);
    }

    /// Where the caret sits, logically, for wrapped or single-line text.
    fn caret_xy(&self, f: Field, w: f32, size: f32) -> (f32, f32) {
        let e = match f {
            Field::Search => &self.query,
            Field::Note => &self.note,
            Field::Todo => &self.todo,
            Field::Name => &self.plan_name,
            Field::Plan => &self.plan_note,
        };
        let s = if e.multi { st(size, REG).wrap(w, 90_000.0) } else { st(size, REG) };
        let Ok(l) = self.text.layout(&e.t, s, self.scale) else { return (0.0, 0.0) };
        let (mut x, mut y, mut m) = (0.0, 0.0, Default::default());
        unsafe {
            let _ = l.HitTestTextPosition(e.caret as u32, false, &mut x, &mut y, &mut m);
        }
        (x / self.scale, y / self.scale)
    }

    /// Text with a caret and a selection. Returns the height of the text.
    fn edit(&mut self, cv: &mut Canvas, f: Field, x: f32, y: f32, w: f32, h: f32, size: f32, ghost: &str) {
        let t = self.text.clone();
        let e = self.field(f).clone();
        let focused = self.focus == Some(f);
        let old = cv.push_clip(x, y, w, h);
        let style = if e.multi { st(size, REG).wrap(w - 4.0, 90_000.0) } else { st(size, REG) };
        let s = e.text();
        let line = size * 1.34;
        let mut oy = if e.multi { 0.0 } else { (h - line) / 2.0 };
        let mut ox = 0.0;
        let (cx, cy) = self.caret_xy(f, w - 4.0, size);
        if e.multi {
            let th = t.size(cv, &s, style).1 + line * 0.3;
            self.scroll_max = (th - h).max(0.0);
            self.scroll.to = self.scroll.to.min(self.scroll_max);
            // Follow the caret only while typing, so the wheel can look elsewhere.
            if focused && self.blink.elapsed().as_millis() < 60 {
                self.scroll.to = self.scroll.to.clamp((cy + line - h).max(0.0).min(self.scroll_max), cy.min(self.scroll_max));
            }
            oy -= self.scroll.x;
        } else if cx > w - 6.0 {
            ox = w - 6.0 - cx;
        }
        if s.is_empty() {
            t.block(cv, ghost, x, y + oy, st(size, REG).max(w), FAINT);
        }
        let (a, b) = e.sel();
        if focused && a != b {
            if let Ok(l) = t.layout(&e.t, style, self.scale) {
                let mut v = vec![Default::default(); 200];
                let mut n = 0;
                unsafe {
                    let _ = l.HitTestTextRange(a as u32, (b - a) as u32, 0.0, 0.0, Some(&mut v), &mut n);
                }
                let c = with_a(self.accent(), 0.45);
                for m in v.iter().take(n as usize) {
                    let m: &windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS = m;
                    cv.rrect(x + ox + m.left / self.scale, y + oy + m.top / self.scale, m.width / self.scale, m.height / self.scale, 2.0, c);
                }
            }
        }
        t.block(cv, &s, x + ox, y + oy, style, WHITE);
        if focused {
            let on = self.blink.elapsed().as_millis() % 1060 < 560;
            if on {
                let c = self.accent();
                cv.rrect(x + ox + cx, y + oy + cy + 1.0, 1.6, line - 1.0, 0.8, c);
            }
            self.again(530 - (self.blink.elapsed().as_millis() % 530) as u32 + 4, [x + ox + cx - 2.0, y + oy + cy, 6.0, line + 4.0]);
        }
        cv.clip = old;
    }

    fn notes_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        cv.rrect(16.0, 46.0, 376.0, 234.0, 18.0, 0x12ffffff);
        self.hot(cv, Id::Field(Field::Note), 16.0, 46.0, 376.0, 234.0);
        self.edit(cv, Field::Note, 30.0, 58.0, 350.0, 210.0, 13.5, "Write something. It saves itself.");
        let (sm, sx) = (self.scroll_max, self.scroll.x);
        if sm > 0.0 {
            let k = 210.0 / (210.0 + sm);
            cv.rrect(385.0, 58.0 + (210.0 - 210.0 * k) * (sx / sm), 3.0, 210.0 * k, 1.5, 0x40ffffff);
        }
        cv.rrect(402.0, 46.0, 222.0, 34.0, 13.0, CARD);
        self.hot(cv, Id::Field(Field::Todo), 402.0, 46.0, 222.0, 34.0);
        let keep = (self.scroll_max, self.scroll);
        self.edit(cv, Field::Todo, 414.0, 46.0, 198.0, 34.0, 13.0, "Add a task, then Enter");
        (self.scroll_max, self.scroll) = keep;
        let a = self.accent();
        for i in 0..self.todos.len().min(6) {
            let (done, s) = self.todos[i].clone();
            let y = 86.0 + i as f32 * 29.0;
            let v = self.hot(cv, Id::Todo(i), 402.0, y, 196.0, 27.0);
            let vx = self.hot(cv, Id::TodoX(i), 598.0, y, 26.0, 27.0);
            cv.rrect(402.0, y, 222.0, 27.0, 9.0, with_a(0x1cffffff, v.max(vx)));
            if done {
                cv.rrect(410.0, y + 5.5, 16.0, 16.0, 8.0, a);
                t.icon(cv, '\u{E73E}', 418.0, y + 13.5, 9.0, 0xffffffff);
            } else {
                cv.stroke(410.0, y + 5.5, 16.0, 16.0, 8.0, 1.4, FAINT);
            }
            t.left(cv, &s, 434.0, y + 13.5, st(12.5, REG).max(162.0), if done { FAINT } else { WHITE });
            if v.max(vx) > 0.02 {
                t.icon(cv, '\u{E711}', 612.0, y + 13.5, 9.0, with_a(WHITE, v.max(vx)));
            }
        }
        let (n, d) = (self.todos.len(), self.todos.iter().filter(|t| t.0).count());
        if n > 0 {
            t.left(cv, &format!("{} left{}", n - d, if n > 6 { format!(", {} not shown", n - 6) } else { String::new() }), 406.0, 270.0, st(11.5, REG), DIM);
            if d > 0 {
                let v = self.hot(cv, Id::TodoClear, 540.0, 259.0, 84.0, 22.0);
                t.right(cv, "Clear done", 620.0, 270.0, st(11.5, SEMI), mix(DIM, WHITE, v));
            }
        }
    }

    fn projects_page(&mut self, cv: &mut Canvas) {
        if self.plan.is_some_and(|i| i < self.projects.len()) {
            return self.project_page(cv);
        }
        let t = self.text.clone();
        let w = t.left(cv, "Projects", 20.0, 56.0, st(14.0, SEMI), WHITE);
        t.left(cv, &crate::projects::tally(&self.projects), 32.0 + w, 56.5, st(11.5, REG).max(430.0), DIM);
        let v = self.hot(cv, Id::PlanNew, WIDTH - 76.0, 44.0, 60.0, 24.0);
        cv.rrect(WIDTH - 76.0, 44.0, 60.0, 24.0, 12.0, mix(CARD, 0x38ffffff, v));
        t.icon(cv, '\u{E710}', WIDTH - 61.0, 56.0, 9.0, WHITE);
        t.left(cv, "New", WIDTH - 52.0, 56.0, st(11.5, SEMI), WHITE);
        if self.projects.is_empty() {
            t.mid(cv, "Press New for the first thing you're working on", WIDTH / 2.0, 98.0, st(13.5, SEMI), WHITE);
            t.mid(cv, "Each has a status and its own notes. They stay on this PC.", WIDTH / 2.0, 119.0, st(12.0, REG), DIM);
            return;
        }
        let (y0, vh, rh, bw) = (76.0, self.projects.len().div_ceil(3).min(3) as f32 * 68.0, 68.0, 197.3);
        self.scroll_max = (self.projects.len().div_ceil(3) as f32 * rh - vh).max(0.0);
        self.scroll.to = self.scroll.to.min(self.scroll_max);
        let old = cv.push_clip(0.0, y0, WIDTH, vh);
        self.view = Some([0.0, y0, WIDTH, vh]);
        for i in 0..self.projects.len() {
            let (x, y) = (16.0 + (i % 3) as f32 * (bw + 8.0), y0 + (i / 3) as f32 * rh - self.scroll.x);
            if y > y0 + vh || y + rh < y0 {
                continue;
            }
            let p = self.projects[i].clone();
            let (_, g, word, c) = p.status.look();
            let v = self.hot(cv, Id::Plan(i), x, y, bw, 60.0);
            let vs = self.hot(cv, Id::PlanNext(i), x + 6.0, y + 8.0, 44.0, 44.0);
            cv.rrect(x, y, bw, 60.0, 15.0, mix(0x14ffffff, 0x2affffff, v.max(vs)));
            cv.rrect(x + 11.0, y + 13.0, 34.0, 34.0, 11.0, with_a(c, 0.22 + 0.2 * vs));
            t.icon(cv, g, x + 28.0, y + 30.0, 15.0, c);
            let done = p.status == crate::projects::Status::Done;
            t.left(cv, if p.name.trim().is_empty() { "No name" } else { p.name.trim() }, x + 55.0, y + 21.0, st(13.0, SEMI).max(bw - 65.0), if done { DIM } else { WHITE });
            let tw = t.left(cv, word, x + 55.0, y + 40.0, st(11.0, SEMI), c);
            t.left(cv, p.line(), x + 61.0 + tw, y + 40.0, st(11.0, REG).max(bw - 71.0 - tw), DIM);
        }
        cv.clip = old;
        self.view = None;
        if self.scroll_max > 0.0 {
            let k = vh / (vh + self.scroll_max);
            cv.rrect(WIDTH - 9.0, y0 + (vh - vh * k) * (self.scroll.x / self.scroll_max), 3.0, vh * k, 1.5, 0x40ffffff);
        }
    }

    fn project_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let Some(status) = self.plan.and_then(|i| self.projects.get(i)).map(|p| p.status) else { return };
        self.icon_button(cv, Id::PlanBack, '\u{E72B}', 32.0, 63.0, 14.0, DIM);
        cv.rrect(50.0, 46.0, 486.0, 34.0, 13.0, CARD);
        self.hot(cv, Id::Field(Field::Name), 50.0, 46.0, 486.0, 34.0);
        self.edit(cv, Field::Name, 62.0, 46.0, 462.0, 34.0, 15.0, "What are you working on?");
        if self.plan_sure.is_some_and(|s| s.elapsed().as_secs() >= 4) {
            self.plan_sure = None;
        }
        let sure = self.plan_sure.is_some();
        if sure {
            self.again(500, [540.0, 44.0, 90.0, 38.0]);
        }
        let v = self.hot(cv, Id::PlanGone, 544.0, 46.0, 80.0, 34.0);
        cv.rrect(544.0, 46.0, 80.0, 34.0, 13.0, if sure { RED } else { mix(CARD, 0x34ffffff, v) });
        t.mid(cv, if sure { "Sure?" } else { "Delete" }, 584.0, 63.0, st(12.0, SEMI), if sure { WHITE } else { mix(DIM, WHITE, v) });
        for (i, (s, g, word, c)) in crate::projects::ALL.into_iter().enumerate() {
            let x = 16.0 + i as f32 * 123.2;
            let on = s == status;
            let v = self.hot(cv, Id::PlanIs(i as u8), x, 88.0, 115.2, 30.0);
            cv.rrect(x, 88.0, 115.2, 30.0, 12.0, if on { with_a(c, 0.28) } else { mix(0x12ffffff, 0x28ffffff, v) });
            let tw = t.size(cv, word, st(12.0, SEMI)).0;
            let left = x + (115.2 - tw - 20.0) / 2.0;
            t.icon(cv, g, left + 6.0, 103.0, 12.0, if on { c } else { mix(DIM, c, v) });
            t.left(cv, word, left + 20.0, 103.0, st(12.0, SEMI), if on { WHITE } else { DIM });
        }
        cv.rrect(16.0, 126.0, 608.0, 154.0, 18.0, 0x12ffffff);
        self.hot(cv, Id::Field(Field::Plan), 16.0, 126.0, 608.0, 154.0);
        self.edit(cv, Field::Plan, 30.0, 138.0, 582.0, 130.0, 13.5, "Next steps, links, anything. It saves itself.");
        if self.scroll_max > 0.0 {
            let k = 130.0 / (130.0 + self.scroll_max);
            cv.rrect(617.0, 138.0 + (130.0 - 130.0 * k) * (self.scroll.x / self.scroll_max), 3.0, 130.0 * k, 1.5, 0x40ffffff);
        }
    }

    fn system_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        self.sample();
        let a = self.accent();
        let l = &self.load;
        let last = |v: &Vec<f32>| v.last().copied().unwrap_or(0.0);
        let top = l.down.iter().chain(&l.up).fold(50_000.0f32, |a, b| a.max(*b));
        let down: Vec<f32> = l.down.iter().map(|v| v / top).collect();
        let gb = |b: u64| format!("{:.1}", b as f64 / 1073741824.0);
        let used = 1.0 - l.disk_free as f32 / l.disk_all.max(1) as f32;
        let cards: [(&str, String, String, Vec<f32>, Color); 4] = [
            ("Processor", if l.cpu.is_empty() { "…".into() } else { format!("{:.0}%", last(&l.cpu) * 100.0) }, format!("{} processes", l.apps.iter().map(|g| g.count).sum::<u32>()), l.cpu.clone(), a),
            ("Memory", format!("{:.0}%", last(&l.mem) * 100.0), format!("{} of {} GB", gb(l.mem_used), gb(l.mem_all)), l.mem.clone(), GREEN),
            ("Network", speed(last(&l.down)), format!("↑ {}", speed(last(&l.up))), down, ORANGE),
            ("Disk C:", format!("{:.0}%", used * 100.0), format!("{} GB free", gb(l.disk_free)), vec![], 0xffbf5af2),
        ];
        for (i, (n, v, sub, hist, c)) in cards.into_iter().enumerate() {
            let (x, y) = (16.0 + i as f32 * 154.0, 46.0);
            let over = if i == 3 { self.hot(cv, Id::Disk, x, y, 146.0, 62.0) } else { 0.0 };
            cv.rrect(x, y, 146.0, 62.0, 14.0, mix(0x12ffffff, 0x26ffffff, over));
            if i == 3 {
                t.icon(cv, '\u{E76C}', x + 131.0, y + 14.0, 8.0, mix(FAINT, WHITE, over));
                cv.rrect(x + 76.0, y + 30.0, 58.0, 5.0, 2.5, 0x28ffffff);
                cv.rrect(x + 76.0, y + 30.0, 58.0 * used, 5.0, 2.5, c);
            } else {
                cv.spark(x + 76.0, y + 22.0, 58.0, 20.0, &hist, c);
            }
            t.left(cv, n, x + 12.0, y + 14.0, st(11.0, SEMI), DIM);
            t.left(cv, &v, x + 12.0, y + 31.0, st(15.0, SEMI).tnum().max(if i == 2 { 64.0 } else { 100.0 }), WHITE);
            t.left(cv, &sub, x + 12.0, y + 48.5, st(10.5, REG).tnum(), FAINT);
        }
        self.task_card(cv);
        let n = self.mixer.len();
        for i in 0..n {
            let (name, v) = (self.mixer[i].name.clone(), self.mixer[i].vol);
            let w = (608.0 - (n - 1) as f32 * 8.0) / n as f32;
            let x = 16.0 + i as f32 * (w + 8.0);
            cv.rrect(x, 340.0, w, 50.0, 14.0, 0x12ffffff);
            t.icon(cv, '\u{E767}', x + 18.0, 353.0, 11.0, DIM);
            t.left(cv, &name, x + 30.0, 353.0, st(11.5, SEMI).max(w - 74.0), WHITE);
            t.right(cv, &format!("{:.0}", v * 100.0), x + w - 14.0, 353.0, st(11.0, REG).tnum(), DIM);
            self.slider(cv, Id::Mix(i), x + 14.0, 374.0, w - 28.0, v, WHITE);
        }
        self.again(if self.load.cpu.is_empty() { 310 } else { 1000 }, [10.0, 40.0, WIDTH - 20.0, 360.0]);
    }

    /// Five bars that follow the voice.
    fn voice_bars(&mut self, cv: &mut Canvas, x: f32, cy: f32, h: f32) {
        let on = self.voice.state == crate::voice::State::On;
        for i in 0..5 {
            let to = if on { (self.voice.level * [0.6, 0.9, 1.0, 0.85, 0.55][i] * (0.75 + 0.25 * ((self.now.duration_since(self.blink).as_secs_f32() * 9.0 + i as f32 * 1.9).sin()))).clamp(0.12, 1.0) } else { 0.12 };
            self.bars[i] += (to - self.bars[i]) * 0.5;
            let bh = (h * self.bars[i]).max(3.0);
            cv.rrect(x + i as f32 * 5.0, cy - bh / 2.0, 3.0, bh, 1.5, if on { RED } else { FAINT });
        }
    }

    /// What was spoken, ready to be copied.
    fn voice_page(&mut self, cv: &mut Canvas) {
        use crate::voice::State;
        let t = self.text.clone();
        let state = self.voice.state;
        let on = matches!(state, State::Start | State::On);
        // The button: speak, or stop.
        if self.voice.ready {
            let v = self.hot(cv, Id::Mic, 20.0, 56.0, 60.0, 60.0);
            cv.rrect(20.0, 56.0, 60.0, 60.0, 30.0, if on { mix(RED, WHITE, v * 0.15) } else { mix(0x24ffffff, 0x48ffffff, v) });
            if on {
                cv.rrect(41.0, 77.0, 18.0, 18.0, 4.0, WHITE);
            } else {
                t.icon(cv, '\u{E720}', 50.0, 86.0, 24.0, if state == State::End { FAINT } else { WHITE });
            }
            let s = match (state, self.voice.since) {
                (State::On, Some(s)) => clock(s.elapsed().as_secs() as u32),
                (State::Start, _) => "Starting…".into(),
                (State::End, _) => "Writing…".into(),
                _ => "Speak".into(),
            };
            t.mid(cv, &s, 50.0, 132.0, st(12.5, SEMI).tnum(), if on { WHITE } else { DIM });
            if self.voice.busy() {
                self.voice_bars(cv, 38.5, 162.0, 34.0);
            }
        }
        let x = if self.voice.ready { 100.0 } else { 16.0 };
        cv.rrect(x, 46.0, 624.0 - x, VOICE_ROOM + 20.0, 16.0, 0x12ffffff);
        let y0 = 56.0;
        let muted = self.mic == Some(true);
        if !self.voice.ready {
            t.mid(cv, "Speak, and it is written down here", 320.0, 84.0, st(14.5, SEMI), WHITE);
            t.mid(cv, "It works on this PC alone: nothing you say goes to the internet.", 320.0, 106.0, st(12.0, REG), DIM);
            t.mid(cv, "The speech model is downloaded once (264 MB).", 320.0, 123.0, st(12.0, REG), DIM);
            if let State::Load(p) = state {
                let a = self.accent();
                cv.rrect(170.0, 156.0, 300.0, 6.0, 3.0, 0x28ffffff);
                cv.rrect(170.0, 156.0, (300.0 * p).max(6.0), 6.0, 3.0, a);
                t.mid(cv, &if p < 1.0 { format!("{:.0} of 264 MB", p * 264.0) } else { "Checking it…".into() }, 320.0, 178.0, st(11.5, REG).tnum(), DIM);
            } else {
                let w = t.size(cv, "Download", st(12.0, SEMI)).0 + 24.0;
                self.chip(cv, Id::VoiceGet, "Download", 320.0 - w / 2.0, 150.0, 28.0, true);
            }
        } else if self.voice.lines.is_empty() {
            let (a, b) = match state {
                State::On if muted => ("Your microphone is muted", "Switch it on in Tools"),
                State::On => ("Listening", "Just speak. Pause, and what you said appears here"),
                State::Start | State::End => ("One moment…", ""),
                _ => ("Press the button and speak", "It is copied by itself when you stop. Ctrl+Alt+M starts and stops it from anywhere"),
            };
            t.mid(cv, a, 362.0, 118.0, st(14.0, SEMI), WHITE);
            t.mid(cv, b, 362.0, 140.0, st(12.0, REG).max(500.0), DIM);
        } else {
            self.scroll.to = self.scroll.to.min(self.scroll_max);
            let old = cv.push_clip(x, y0 - 4.0, 624.0 - x, VOICE_ROOM + 8.0);
            for (i, l) in self.voice.lines.iter().enumerate() {
                let y = y0 + i as f32 * LINE - self.scroll.x;
                if y + LINE > y0 - 4.0 && y < y0 + VOICE_ROOM + 4.0 {
                    t.left(cv, l, x + 14.0, y + LINE / 2.0, st(13.5, REG), if i < self.voice.firm || self.voice.part.is_empty() { WHITE } else { 0xb0ffffff });
                }
            }
            cv.clip = old;
            self.scrollbar(cv, 617.0, y0, VOICE_ROOM);
        }
        let y = 230.0;
        let mut bx = x;
        if matches!(state, State::Load(_)) {
            self.chip(cv, Id::VoiceGet, "Cancel", bx, y, 26.0, false);
        } else if !self.voice.text.is_empty() {
            let done = self.copied.is_some_and(|c| c.elapsed().as_millis() < 2500);
            bx += self.chip(cv, Id::VoiceCopy, if done { "Copied" } else { "Copy" }, bx, y, 26.0, true) + 6.0;
            if done {
                self.again(300, [x, y, 120.0, 26.0]);
            }
            bx += self.chip(cv, Id::VoiceNote, "Add to notes", bx, y, 26.0, false) + 6.0;
            bx += self.chip(cv, Id::VoiceClear, "Clear", bx, y, 26.0, false) + 6.0;
        }
        match &self.voice.problem {
            Some(p) => t.right(cv, p, 624.0, y + 13.0, st(12.0, REG).max(618.0 - bx), ORANGE),
            None if !self.voice.ready => 0.0,
            None => t.right(cv, "Stays on this PC", 624.0, y + 13.0, st(11.5, REG), FAINT),
        };
    }

    /// Yes, no, and always for a phone that asks. The right edge is given.
    fn phone_buttons(&mut self, cv: &mut Canvas, q: &crate::phone::Ask, right: f32, y: f32) {
        let t = self.text.clone();
        let mut x = right;
        for (id, s, bw, c) in [(Id::PhoneYes, "Accept", 84.0, GREEN), (Id::PhoneAlways, "Always", 80.0, 0xff636366), (Id::PhoneNo, "Decline", 80.0, 0xff636366)] {
            // Only a phone that proves who it is can be let in for good.
            if id == Id::PhoneAlways && !q.sure {
                continue;
            }
            x -= bw;
            let v = self.hot(cv, id, x, y, bw, 30.0);
            cv.rrect(x, y, bw, 30.0, 15.0, mix(with_a(c, 0.72), c, v));
            t.mid(cv, s, x + bw / 2.0, y + 15.0, st(13.0, SEMI), if id == Id::PhoneYes { 0xff08200e } else { WHITE });
            x -= 8.0;
        }
    }

    /// The code to scan, and what else brings something over from a phone.
    fn phone_page(&mut self, cv: &mut Canvas) {
        use crate::phone::State;
        let t = self.text.clone();
        let a = self.accent();
        let state = self.phone.state;
        let (code, n) = (std::mem::take(&mut self.phone.code.0), self.phone.code.1);
        let here = state == State::On && n > 0;
        let side = 182.0;
        cv.rrect(16.0, 46.0, side, side, 16.0, if here { 0xffffffff } else { 0x12ffffff });
        if here {
            // Whole pixels, or the squares would get seams. Four squares of white belong around the code.
            let m = ((side * cv.s) / (n as f32 + 6.0)).floor() / cv.s;
            let edge = |v: f32| (v * cv.s).round() / cv.s;
            let (x0, y0) = (edge(16.0 + (side - m * n as f32) / 2.0 + cv.ox) - cv.ox, edge(46.0 + (side - m * n as f32) / 2.0 + cv.oy) - cv.oy);
            for y in 0..n {
                let mut x = 0;
                while x < n {
                    let run = code[y * n + x..(y + 1) * n].iter().take_while(|b| **b).count();
                    if run > 0 {
                        cv.rrect(x0 + x as f32 * m, y0 + y as f32 * m, run as f32 * m, m, 0.0, 0xff000000);
                    }
                    x += run + 1;
                }
            }
        } else {
            t.icon(cv, '\u{E8EA}', 16.0 + side / 2.0, 46.0 + side / 2.0, 44.0, FAINT);
        }
        self.phone.code.0 = code;
        let x = 218.0;
        let w = 624.0 - x;
        if let Some((crate::app::Toast::Phone(q), _)) = self.toast.clone() {
            t.left(cv, &format!("{} wants to send", q.who), x, 62.0, st(14.5, SEMI).max(w), WHITE);
            for (i, l) in t.lines(&q.what, st(12.5, REG).wrap(w, 90_000.0), self.scale).iter().take(6).enumerate() {
                t.left(cv, l, x, 86.0 + i as f32 * 17.0, st(12.5, REG).max(w), 0xe0ffffff);
            }
            self.phone_buttons(cv, &q, 624.0, 196.0);
            return;
        }
        if state != State::On {
            let (head, l1, l2, button) = match state {
                State::Start => ("One moment…", "If Windows asks whether Notch may make changes, press Yes.", "It opens the firewall for this, on your own network only.", ""),
                State::Wall => ("Windows still keeps phones out", "The firewall has to let Notch in, on your own network only.", "Windows asks for that once. Press Yes there.", "Let phones in"),
                _ => ("Photos, files and text from your phone", "They land on the shelf, text on the clipboard. No cable, no cloud.", "Phone and PC have to be on the same Wi-Fi.", "Turn on"),
            };
            t.left(cv, head, x, 84.0, st(15.0, SEMI).max(w), WHITE);
            t.left(cv, l1, x, 110.0, st(12.5, REG).max(w), DIM);
            t.left(cv, l2, x, 128.0, st(12.5, REG).max(w), DIM);
            if !button.is_empty() {
                self.chip(cv, Id::PhoneOn, button, x, 150.0, 30.0, true);
            }
            if let Some(p) = &self.phone.problem {
                t.left(cv, p, x, 202.0, st(12.0, REG).max(w), ORANGE);
            }
            return;
        }
        if here {
            t.left(cv, "Scan with your phone's camera", x, 60.0, st(14.5, SEMI).max(w), WHITE);
            t.left(cv, "A page opens there: pick photos or files, or type text.", x, 80.0, st(12.5, REG).max(w), DIM);
        } else {
            t.left(cv, "No network", x, 60.0, st(14.5, SEMI), WHITE);
            t.left(cv, "Connect this PC to the Wi-Fi your phone is on.", x, 80.0, st(12.5, REG).max(w), DIM);
        }
        t.left(cv, "Or straight from the Share menu", x, 114.0, st(14.5, SEMI).max(w), WHITE);
        t.left(cv, "With the free LocalSend app on the phone. This PC shows up there as", x, 134.0, st(12.5, REG).max(w), DIM);
        t.left(cv, &crate::phone::pc(), x, 152.0, st(12.5, SEMI).max(w), WHITE);
        if let Some((p, name)) = self.phone.load.clone() {
            t.left(cv, &name, x, 178.0, st(12.0, REG).max(w - 50.0), WHITE);
            t.right(cv, &format!("{:.0}%", p * 100.0), 624.0, 178.0, st(12.0, SEMI).tnum(), WHITE);
            cv.rrect(x, 190.0, w, 5.0, 2.5, 0x28ffffff);
            cv.rrect(x, 190.0, (w * p).max(5.0), 5.0, 2.5, a);
        } else if let Some(p) = &self.phone.problem {
            t.left(cv, p, x, 184.0, st(12.0, REG).max(w), ORANGE);
        }
        let mut bx = x;
        bx += self.chip(cv, Id::PhoneOpen, "Received files", bx, 202.0, 26.0, false) + 6.0;
        if self.phone.known > 0 {
            bx += self.chip(cv, Id::PhoneForget, "Ask every phone again", bx, 202.0, 26.0, false) + 6.0;
        }
        self.chip(cv, Id::PhoneOff, "Turn off", bx, 202.0, 26.0, false);
    }

    /// The biggest folders and files of one place. A click goes into a folder.
    fn disk_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let a = self.accent();
        let (y0, vh, rh) = (84.0, 296.0, 29.5);
        let at = self.disk.now.at.clone();
        let (done, sum, used) = (self.disk.now.done, self.disk.now.sum, self.disk.now.used);
        if self.disk.sure.as_ref().is_some_and(|s| s.1.elapsed().as_secs() >= 4) {
            self.disk.sure = None;
        }
        // Heading: where this is, how much, and the way back.
        let v = self.hot(cv, Id::DiskUp, 16.0, 48.0, 30.0, 26.0);
        cv.rrect(16.0, 48.0, 30.0, 26.0, 13.0, mix(0x1cffffff, 0x38ffffff, v));
        t.icon(cv, '\u{E76B}', 31.0, 61.0, 10.0, WHITE);
        let name = if at.is_empty() { "This PC".into() } else { crate::disk::Row { path: at.clone(), ..Default::default() }.name() };
        let all = if used > 0 { used } else { sum };
        let mut x = 624.0;
        if !at.is_empty() {
            x -= t.size(cv, "Open folder", st(12.0, SEMI)).0 + 24.0;
            self.chip(cv, Id::DiskOpen, "Open folder", x, 48.0, 26.0, false);
        }
        let say = match self.disk.note.as_ref().filter(|n| n.1.elapsed().as_secs() < 6) {
            Some(n) => n.0.clone(),
            None if done => util::bytes_label(all),
            None => format!("Counting… {}  {} files", util::bytes_label(sum), grouped(self.disk.now.files)),
        };
        let w = t.right(cv, &say, x - 12.0, 61.0, st(12.5, SEMI).tnum(), if done { WHITE } else { DIM });
        let w0 = t.left(cv, &name, 56.0, 61.0, st(14.0, SEMI).max(220.0), WHITE);
        if at.len() > 3 {
            t.left(cv, &at, 66.0 + w0, 61.0, st(11.5, REG).max((x - 90.0 - w - w0).max(1.0)), FAINT);
        }
        // The rest is what Windows keeps to itself, and everything too small for the list.
        let rows = std::mem::take(&mut self.disk.now.rows);
        let shown: u64 = rows.iter().map(|r| r.size).sum();
        let small = sum.saturating_sub(shown);
        let hidden = if done { used.saturating_sub(sum) } else { 0 };
        let mut rest = vec![];
        if small > 0 {
            rest.push(("Smaller things", small));
        }
        if hidden > used / 200 {
            rest.push(("Kept by Windows and other accounts", hidden));
        }
        let n = rows.len() + rest.len();
        self.scroll_max = (n as f32 * rh - vh).max(0.0);
        self.scroll.to = self.scroll.to.min(self.scroll_max);
        let most = rows.iter().map(|r| r.size).max().unwrap_or(1).max(hidden).max(1);
        let home = util::home();
        let old = cv.push_clip(16.0, y0, 608.0, vh);
        self.view = Some([16.0, y0, 608.0, vh]);
        for i in 0..n {
            let y = y0 + i as f32 * rh - self.scroll.x;
            if y + rh < y0 || y > y0 + vh {
                continue;
            }
            let cy = y + (rh - 1.5) / 2.0;
            let Some(r) = rows.get(i) else {
                let (s, size) = rest[i - rows.len()];
                cv.rrect(16.0, y, (608.0 * size as f32 / most as f32).clamp(4.0, 608.0), rh - 2.0, 8.0, 0x10ffffff);
                t.icon(cv, if size == hidden { '\u{E72E}' } else { '\u{E712}' }, 34.0, cy, 12.0, FAINT);
                t.left(cv, s, 54.0, cy, st(12.5, REG), DIM);
                t.right(cv, &util::bytes_label(size), 612.0, cy, st(12.0, REG).tnum(), DIM);
                continue;
            };
            let v = self.hot(cv, Id::DiskRow(i), 16.0, y, 608.0, rh - 1.0);
            cv.rrect(16.0, y, 608.0, rh - 2.0, 8.0, with_a(0x18ffffff, v));
            cv.rrect(16.0, y, (608.0 * r.size as f32 / most as f32).max(4.0), rh - 2.0, 8.0, with_a(a, 0.22 + 0.12 * v));
            t.icon(cv, if r.bin() { '\u{E74D}' } else if at.is_empty() { '\u{EDA2}' } else if r.dir { '\u{E8B7}' } else { '\u{E7C3}' }, 34.0, cy, 13.0, if r.dir { WHITE } else { DIM });
            // Moving something away takes two clicks, and only once the counting is over and rows stand still.
            let sure = self.disk.sure.as_ref().is_some_and(|s| s.0 == r.path);
            let mut right = 524.0;
            if sure {
                let s = "Move to the Recycle Bin?";
                let w = t.size(cv, s, st(11.5, SEMI)).0 + 22.0;
                let h = self.hot(cv, Id::DiskBin(i), right - w, y + 3.0, w, 22.0);
                cv.rrect(right - w, y + 3.0, w, 22.0, 11.0, mix(0xb0ff453a, 0xffff453a, h));
                t.mid(cv, s, right - w / 2.0, cy, st(11.5, SEMI), WHITE);
                right -= w;
            } else if v > 0.02 {
                for (id, g, on) in [(Id::DiskBin(i), '\u{E74D}', done && crate::disk::may_go(&r.path, &home)), (Id::DiskShow(i), '\u{E838}', !at.is_empty() && !r.bin())] {
                    if on {
                        let h = self.hot(cv, id, right - 28.0, y + 1.0, 28.0, rh - 3.0);
                        t.icon(cv, g, right - 14.0, cy, 12.0, with_a(mix(DIM, WHITE, h), v));
                        right -= 28.0;
                    }
                }
            }
            t.left(cv, &r.name(), 54.0, cy, st(12.5, SEMI).max(right - 64.0), WHITE);
            let part = r.size as f64 * 100.0 / all.max(1) as f64;
            t.right(cv, &if part < 0.5 { "<1%".into() } else { format!("{part:.0}%") }, 552.0, cy, st(11.0, REG).tnum(), FAINT);
            t.right(cv, &util::bytes_label(r.size), 612.0, cy, st(12.0, SEMI).tnum(), WHITE);
        }
        cv.clip = old;
        self.view = None;
        self.disk.now.rows = rows;
        if n == 0 {
            t.mid(cv, if done { "Nothing here" } else { "One moment…" }, 320.0, y0 + 60.0, st(12.5, REG), DIM);
        }
        self.scrollbar(cv, WIDTH - 13.0, y0, vh);
        if self.disk.sure.is_some() || self.disk.note.is_some() {
            self.again(1000, [10.0, 40.0, WIDTH - 20.0, 344.0]);
        }
    }

    /// A small file explorer.
    fn files_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let a = self.accent();
        let (y0, vh, rh) = (84.0, 236.0, 29.5);
        let at = self.files.at.clone();
        let mut x = 16.0;
        if !at.is_empty() {
            let v = self.hot(cv, Id::FileUp, 16.0, 48.0, 30.0, 26.0);
            cv.rrect(16.0, 48.0, 30.0, 26.0, 13.0, mix(0x1cffffff, 0x38ffffff, v));
            t.icon(cv, '\u{E76B}', 31.0, 61.0, 10.0, WHITE);
            x = 56.0;
        }
        let bx = 624.0 - t.size(cv, "Open in Explorer", st(12.0, SEMI)).0 - 24.0;
        self.chip(cv, Id::FileOpen, "Open in Explorer", bx, 48.0, 26.0, false);
        let (n, all) = (self.files.rows.len(), self.files.all);
        let say = match (n, all) {
            _ if at.is_empty() || !self.files.done => String::new(),
            (n, all) if all > n => format!("first {n} of {all}"),
            (1, _) => "1 item".into(),
            (n, _) => format!("{n} items"),
        };
        let w = t.right(cv, &say, bx - 12.0, 61.0, st(12.0, REG).tnum(), DIM);
        let w0 = t.left(cv, &crate::files::title(&at), x, 61.0, st(14.0, SEMI).max(220.0), WHITE);
        if at.len() > 3 {
            t.left(cv, &at, x + 10.0 + w0, 61.0, st(11.5, REG).max((bx - x - 34.0 - w - w0).max(1.0)), FAINT);
        }
        self.scroll_max = (n as f32 * rh - vh).max(0.0);
        self.scroll.to = self.scroll.to.min(self.scroll_max);
        let old = cv.push_clip(16.0, y0, 608.0, vh);
        self.view = Some([16.0, y0, 608.0, vh]);
        let rows = std::mem::take(&mut self.files.rows);
        for (i, r) in rows.iter().enumerate() {
            let y = y0 + i as f32 * rh - self.scroll.x;
            if y + rh < y0 || y > y0 + vh {
                continue;
            }
            let cy = y + (rh - 1.5) / 2.0;
            let v = self.hot(cv, Id::FileRow(i), 16.0, y, 608.0, rh - 1.0);
            cv.rrect(16.0, y, 608.0, rh - 2.0, 8.0, with_a(0x1cffffff, v));
            let drive = at.is_empty() && r.name.len() == 3;
            t.icon(cv, if drive { '\u{EDA2}' } else if r.dir { '\u{E8B7}' } else { '\u{E7C3}' }, 34.0, cy, 13.0, if r.dir { a } else { DIM });
            let mut right = 612.0;
            if !r.dir {
                right -= t.right(cv, &util::bytes_label(r.size), right, cy, st(12.0, REG).tnum(), DIM).max(56.0) + 8.0;
            }
            if !at.is_empty() {
                let kept = !self.shelf.is_empty() && self.shelf.contains(&format!("{}\\{}", at.trim_end_matches('\\'), r.name));
                for (id, g, show) in [(Id::FileKeep(i), if kept { '\u{E73E}' } else { '\u{E710}' }, if kept { 1.0 } else { v }), (Id::FileShow(i), '\u{E838}', v)] {
                    // Under the mouse these are the row's own, so the row must not go dark.
                    let k = self.hover.get(&id).copied().unwrap_or(0.0);
                    let show = show.max(k);
                    if show > 0.02 {
                        self.hot(cv, id, right - 28.0, y + 1.0, 28.0, rh - 3.0);
                        t.icon(cv, g, right - 14.0, cy, 12.0, with_a(if kept && id == Id::FileKeep(i) { a } else { mix(DIM, WHITE, k) }, show));
                    }
                    right -= 28.0;
                }
            }
            t.left(cv, &if at.is_empty() { crate::files::title(&r.name) } else { r.name.clone() }, 54.0, cy, st(12.5, SEMI).max(right - 64.0), WHITE);
        }
        self.files.rows = rows;
        cv.clip = old;
        self.view = None;
        if n == 0 {
            // A folder is usually there before anybody could read this.
            let wait = !self.files.done;
            if !wait || self.files.asked.is_some_and(|t| t.elapsed().as_millis() > 300) {
                t.mid(cv, if wait { "One moment…" } else if self.files.shut { "Windows doesn't let anyone in here" } else { "Nothing in here" }, 320.0, y0 + 90.0, st(12.5, REG), DIM);
            } else {
                self.again(320, [16.0, y0, 608.0, vh]);
            }
        }
        self.scrollbar(cv, WIDTH - 13.0, y0, vh);
    }

    /// Apps with all their processes added up. Pick some, then close or end them.
    fn task_card(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let a = self.accent();
        let (y0, vh, rh) = (150.0, 174.0, 29.0);
        cv.rrect(16.0, 116.0, 608.0, 216.0, 16.0, 0x12ffffff);
        if self.sure.is_some_and(|s| s.elapsed().as_secs() >= 4) {
            self.sure = None;
        }
        self.tasks.retain(|n| self.load.apps.iter().any(|g| g.name == *n));
        // Rows must not swap places under a mouse that is about to click.
        let (mx, my) = self.mouse;
        let hold = self.mode == Mode::Open && (16.0..624.0).contains(&mx) && (116.0..332.0).contains(&my) || !self.tasks.is_empty();
        let by_cpu = self.by_cpu;
        let all = self.all_tasks;
        let mut show: Vec<sys::Group> = self.load.apps.iter().filter(|g| all || g.window && !g.locked || self.tasks.contains(&g.name)).cloned().collect();
        show.sort_by(|a, b| if by_cpu { b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem)) } else { b.mem.cmp(&a.mem) });
        if hold && !self.order.is_empty() {
            let at = |n: &str| self.order.iter().position(|o| o == n).unwrap_or(usize::MAX);
            show.sort_by_key(|g| at(&g.name));
        }
        self.order = show.iter().map(|g| g.name.clone()).collect();
        // Heading: what is picked and what to do with it, or how to look at the list.
        let picked = self.picked_tasks();
        if picked.is_empty() {
            let w = self.chip(cv, Id::TaskAll(false), "Apps", 26.0, 121.0, 24.0, !all);
            self.chip(cv, Id::TaskAll(true), "Everything", 30.0 + w, 121.0, 24.0, all);
            if let Some((s, _)) = self.task_note.as_ref().filter(|n| n.1.elapsed().as_secs() < 5) {
                t.left(cv, s, 160.0 + w, 133.0, st(11.5, REG).max(270.0), WHITE);
            }
            for (cpu, s, x) in [(true, "Processor", 548.0), (false, "Memory", 610.0)] {
                let w = t.size(cv, s, st(11.5, SEMI)).0;
                let h = self.hot(cv, Id::TaskSort(cpu), x - w - 6.0, 122.0, w + 12.0, 22.0);
                t.right(cv, s, x, 133.0, st(11.5, SEMI), if cpu == by_cpu { a } else { mix(DIM, WHITE, h) });
            }
        } else {
            let mem: u64 = picked.iter().map(|g| g.mem).sum();
            let names = if picked.len() == 1 { picked[0].name.clone() } else { format!("{} apps", picked.len()) };
            let mut x = 614.0;
            let mut button = |me: &mut Self, cv: &mut Canvas, id: Id, s: &str, red: bool| {
                let w = t.size(cv, s, st(12.0, SEMI)).0 + 24.0;
                x -= w;
                let v = me.hot(cv, id, x, 121.0, w, 24.0);
                cv.rrect(x, 121.0, w, 24.0, 12.0, if red { mix(0xb0ff453a, 0xffff453a, v) } else { mix(0x1cffffff, 0x38ffffff, v) });
                t.mid(cv, s, x + w / 2.0, 133.0, st(12.0, SEMI), WHITE);
                x -= 6.0;
            };
            button(self, cv, Id::TaskNone, "Cancel", false);
            let sure = self.sure.is_some();
            button(self, cv, Id::TaskEnd, if sure { "Unsaved work is lost. End?" } else { "End now" }, sure);
            if picked.iter().any(|g| g.window) && !sure {
                button(self, cv, Id::TaskClose, "Close", false);
            }
            let w = t.left(cv, &names, 32.0, 133.0, st(12.5, SEMI).max(180.0), WHITE);
            t.left(cv, &util::bytes_label(mem), 40.0 + w, 133.0, st(12.0, REG).tnum().max((x - 48.0 - w).max(1.0)), DIM);
        }
        self.scroll_max = (show.len() as f32 * rh - vh).max(0.0);
        self.scroll.to = self.scroll.to.min(self.scroll_max);
        let known = !self.load.cpu.is_empty();
        let most = show.iter().map(|g| g.mem).max().unwrap_or(1).max(1);
        let old = cv.push_clip(16.0, y0, 608.0, vh);
        self.view = Some([16.0, y0, 608.0, vh]);
        for (i, g) in show.iter().enumerate() {
            let y = y0 + i as f32 * rh - self.scroll.x;
            if y + rh < y0 || y > y0 + vh {
                continue;
            }
            let cy = y + rh / 2.0;
            let on = self.tasks.contains(&g.name);
            let v = if g.locked { 0.0 } else { self.hot(cv, Id::Task(i), 22.0, y, 592.0, rh - 1.0) };
            cv.rrect(22.0, y, 592.0, rh - 2.0, 9.0, if on { with_a(a, 0.35) } else { with_a(0x1affffff, v) });
            if g.locked {
                t.icon(cv, '\u{E72E}', 38.0, cy, 11.0, FAINT);
            } else if on {
                cv.rrect(31.0, cy - 7.0, 14.0, 14.0, 7.0, a);
                t.icon(cv, '\u{E73E}', 38.0, cy, 9.0, WHITE);
            } else {
                cv.stroke(31.0, cy - 7.0, 14.0, 14.0, 7.0, 1.2, mix(FAINT, WHITE, v));
            }
            match g.path.as_deref().and_then(|p| self.pic(p)) {
                Some(p) => cv.img(&p, 54.0, cy - 9.0, 18.0, 18.0, 4.0),
                None => t.icon(cv, '\u{ECAA}', 63.0, cy, 13.0, DIM),
            }
            let w = t.left(cv, &g.name, 82.0, cy, st(12.5, SEMI).max(230.0), if g.locked { DIM } else { WHITE });
            let n = g.count;
            if n > 1 {
                t.left(cv, &format!("{n} processes"), 90.0 + w, cy, st(11.0, REG), FAINT);
            }
            cv.rrect(400.0, cy - 2.0, 80.0, 4.0, 2.0, 0x1cffffff);
            cv.rrect(400.0, cy - 2.0, (80.0 * g.mem as f32 / most as f32).max(4.0), 4.0, 2.0, with_a(a, 0.8));
            t.right(cv, &if known { format!("{:.1}%", g.cpu * 100.0) } else { "…".into() }, 542.0, cy, st(12.0, SEMI).tnum(), if g.cpu > 0.15 { ORANGE } else { WHITE });
            t.right(cv, &util::bytes_label(g.mem), 606.0, cy, st(12.0, REG).tnum(), WHITE);
        }
        cv.clip = old;
        self.view = None;
        if show.is_empty() {
            t.mid(cv, "One moment…", 320.0, y0 + 60.0, st(12.5, REG), DIM);
        }
        self.scrollbar(cv, WIDTH - 21.0, y0, vh);
    }

    /// What the AI agents on this PC are doing.
    fn agents_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let n = self.agents.len();
        let shown = n.clamp(1, 4) as f32;
        let (y0, rh) = (46.0, 52.0);
        let vh = shown * rh;
        if n == 0 {
            let some = self.links.contains(&Link::On);
            t.mid(cv, if some { "Nothing running" } else { "Connect an agent, and it tells you here when it needs you" }, 320.0, y0 + 16.0, st(14.0, SEMI), WHITE);
            t.mid(cv, if some { "Agents show up here as soon as they start working." } else { "When it has finished, when it asks for permission, when it has a question." }, 320.0, y0 + 36.0, st(12.0, REG), DIM);
        }
        self.scroll_max = (n as f32 * rh - vh).max(0.0);
        self.scroll.to = self.scroll.to.min(self.scroll_max);
        let old = cv.push_clip(0.0, y0, WIDTH, vh);
        self.view = Some([0.0, y0, WIDTH, vh]);
        let (mut slow, mut fast) = (false, false);
        for i in 0..n {
            let y = y0 + i as f32 * rh - self.scroll.x;
            if y + rh < y0 || y > y0 + vh {
                continue;
            }
            let s = self.agents[i].clone();
            let c = crate::agents::colour(&s.news.agent);
            let v = self.hot(cv, Id::Agent(i), 16.0, y, 608.0, rh - 6.0).max(self.hover.get(&Id::AgentX(i)).copied().unwrap_or(0.0));
            cv.rrect(16.0, y, 608.0, rh - 6.0, 14.0, mix(0x12ffffff, 0x26ffffff, v));
            let (cx, cy) = (40.0, y + 23.0);
            self.agent_mark(cv, &s.news, cx, cy);
            fast |= s.news.state == State::Work;
            slow = true;
            let w = t.left(cv, &crate::agents::name(&s.news.agent), 64.0, y + 14.5, st(13.0, SEMI), c);
            t.left(cv, &s.news.project, 72.0 + w, y + 14.5, st(12.0, REG).max((420.0 - w).max(40.0)), DIM);
            let since = s.since.elapsed();
            let (say, sc) = match s.news.state {
                State::Work => (format!("Working {}", clock(s.began.map_or(since, |b| b.elapsed()).as_secs() as u32)), WHITE),
                State::Ask => ("Needs you".into(), ORANGE),
                State::Done => (match s.took { Some(d) if d.as_secs() >= 60 => format!("Done in {}, {}", clock(d.as_secs() as u32), ago(since)), _ => format!("Done {}", ago(since)) }, GREEN),
                State::Error => ("Stopped".into(), RED),
                _ => ("Ready".into(), DIM),
            };
            let asks = crate::agents::waiting(&s.news);
            let room = if v > 0.02 { 28.0 } else { 0.0 };
            if asks {
                let bw = t.size(cv, "Answer", st(12.0, SEMI)).0 + 24.0;
                self.chip(cv, Id::AgentAsk(i), "Answer", 608.0 - room - bw, y + 11.0, 24.0, true);
                t.right(cv, &say, 598.0 - room - bw, y + 23.0, st(11.5, SEMI), sc);
            } else {
                t.right(cv, &say, 608.0 - room, y + 14.5, st(11.5, SEMI).tnum(), sc);
            }
            t.left(cv, &s.news.text, 64.0, y + 32.0, st(12.0, REG).max(if asks { 400.0 } else { 536.0 - room }), if s.unseen { WHITE } else { DIM });
            if v > 0.02 {
                let al = cv.alpha;
                cv.alpha *= v;
                self.icon_button(cv, Id::AgentX(i), '\u{E711}', 604.0, y + 14.5, 10.0, DIM);
                cv.alpha = al;
            }
            if y >= y0 - 1.0 && y + rh <= y0 + vh + 1.0 {
                self.agents[i].unseen = false;
            }
        }
        cv.clip = old;
        self.view = None;
        self.scrollbar(cv, WIDTH - 8.0, y0, vh);
        if fast {
            self.again(33, [20.0, y0, 40.0, vh]);
        }
        if slow {
            self.again(1000, [16.0, y0, 608.0, vh]);
        }
        // Which ones are allowed to send news.
        let y = y0 + vh + 4.0;
        cv.rrect(16.0, y, 608.0, 72.0, 16.0, 0x12ffffff);
        let mut x = 26.0;
        for (i, k) in crate::agents::KNOWN.iter().enumerate() {
            let l = self.links[i];
            let label = if l == Link::Old { format!("Update {}", k.1) } else { k.1.to_string() };
            let w = t.size(cv, &label, st(12.0, SEMI)).0 + 42.0;
            let v = self.hot(cv, Id::Link(i), x, y + 9.0, w, 28.0);
            cv.rrect(x, y + 9.0, w, 28.0, 14.0, if matches!(l, Link::On | Link::Old) { mix(with_a(k.2, 0.28), with_a(k.2, 0.42), v) } else { mix(0x1cffffff, 0x38ffffff, v) });
            match l {
                Link::On => t.icon(cv, '\u{E73E}', x + 17.0, y + 23.0, 10.0, k.2),
                Link::Old => t.icon(cv, '\u{E72C}', x + 17.0, y + 23.0, 10.0, k.2),
                Link::Off => t.icon(cv, '\u{E710}', x + 17.0, y + 23.0, 9.0, WHITE),
                Link::Missing => t.icon(cv, '\u{E711}', x + 17.0, y + 23.0, 8.0, FAINT),
            }
            t.left(cv, &label, x + 30.0, y + 23.0, st(12.0, SEMI), if l == Link::Missing { FAINT } else { WHITE });
            x += w + 6.0;
        }
        let on = self.set.agents;
        let s = if on { "Alerts on" } else { "Alerts off" };
        let w = t.size(cv, s, st(12.0, SEMI)).0 + 24.0;
        self.chip(cv, Id::Alerts, s, 612.0 - w, y + 9.0, 28.0, on);
        let hint = match self.task_note.as_ref().filter(|n| n.1.elapsed().as_secs() < 12) {
            Some(n) => n.0.clone(),
            None => "Any other tool can report too. Click here to copy the command for it".into(),
        };
        let v = self.hot(cv, Id::AgentCmd, 26.0, y + 44.0, 588.0, 20.0);
        t.left(cv, &hint, 30.0, y + 54.0, st(11.5, REG).max(580.0), if self.task_note.as_ref().is_some_and(|n| n.1.elapsed().as_secs() < 12) { WHITE } else { mix(FAINT, WHITE, v) });
    }

    /// Turning while it works, a sign for everything else.
    fn agent_mark(&mut self, cv: &mut Canvas, n: &crate::agents::News, cx: f32, cy: f32) {
        let t = self.text.clone();
        let c = crate::agents::colour(&n.agent);
        cv.rrect(cx - 15.0, cy - 15.0, 30.0, 30.0, 15.0, with_a(c, 0.16));
        match n.state {
            State::Work => {
                let at = self.now.duration_since(self.start).as_secs_f32() * 0.9;
                cv.ring(cx, cy, 8.0, 2.6, 0.0, 1.0, with_a(c, 0.22));
                cv.ring(cx, cy, 8.0, 2.6, at.fract(), 0.3, c);
            }
            State::Ask => {
                t.icon(cv, '\u{E9CE}', cx, cy, 15.0, ORANGE);
            }
            State::Done => t.icon(cv, '\u{E73E}', cx, cy, 13.0, GREEN),
            State::Error => t.icon(cv, '\u{E7BA}', cx, cy, 14.0, RED),
            _ => t.icon(cv, '\u{E99A}', cx, cy, 14.0, c),
        }
    }

    fn settings_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let a = self.accent();
        let list = [
            ("Start with Windows", self.autostart),
            ("Clipboard history", self.set.clip_history),
            ("Show new songs", self.set.peek_music),
            ("Volume in the notch", self.set.hud),
            ("Quiet in full screen", self.set.quiet_fullscreen),
            ("Timer sound", self.set.sounds),
            ("Keyboard shortcuts", self.set.hotkeys),
        ];
        for (i, (n, on)) in list.into_iter().enumerate() {
            let y = 46.0 + i as f32 * 38.5;
            let v = self.hot(cv, Id::Toggle(i as u8), 16.0, y, 246.0, 35.0);
            cv.rrect(16.0, y, 246.0, 35.0, 12.0, mix(0x12ffffff, 0x26ffffff, v));
            t.left(cv, n, 30.0, y + 17.5, st(12.5, SEMI), WHITE);
            let k = if on { 1.0 } else { 0.0 };
            cv.rrect(214.0, y + 8.0, 34.0, 19.0, 9.5, if on { a } else { 0x34ffffff });
            cv.rrect(216.0 + 15.0 * k, y + 10.0, 15.0, 15.0, 7.5, 0xffffffff);
        }
        let x = 278.0;
        t.left(cv, "Rest the mouse at the top for", x, 56.0, st(12.5, SEMI), WHITE);
        t.right(cv, &format!("{:.1} s", self.set.dwell_ms as f32 / 1000.0), 622.0, 56.0, st(12.5, SEMI).tnum(), a);
        let f = (self.set.dwell_ms as f32 - 200.0) / 2800.0;
        self.slider(cv, Id::Dwell, x, 78.0, 344.0, f, a);
        t.left(cv, "Small notch when closed", x, 110.0, st(12.5, SEMI), WHITE);
        let mut cx = 442.0;
        for (i, s) in ["Off", "If busy", "Always"].into_iter().enumerate() {
            cx += self.chip(cv, Id::PillMode(i as u8), s, cx, 97.0, 26.0, self.set.pill == i as u8) + 5.0;
        }
        t.left(cv, "Theme", x, 145.0, st(12.5, SEMI), WHITE);
        for (i, (_, b, c)) in THEMES.into_iter().enumerate() {
            let sx = 404.0 + i as f32 * 31.0;
            let v = self.hot(cv, Id::Theme(i as u8), sx - 2.0, 131.0, 29.0, 28.0);
            if self.set.theme == i as u8 {
                cv.stroke(sx - 2.0, 131.0, 28.0, 28.0, 14.0, 2.0, WHITE);
            }
            let r = 10.0 + v;
            cv.rrect(sx + 12.0 - r, 145.0 - r, r * 2.0, r * 2.0, r, mix(b, 0xffffffff, 0.12));
            cv.rrect(sx + 12.0 - 5.0, 140.0, 10.0, 10.0, 5.0, c);
        }
        cv.rrect(x, 172.0, 346.0, 141.0, 16.0, 0x12ffffff);
        for (i, (k, n)) in KEY_NAMES.into_iter().enumerate() {
            let (kx, ky) = (x + 14.0 + (i % 2) as f32 * 168.0, 188.0 + (i / 2) as f32 * 22.0);
            let bad = self.keys_failed.contains(&k);
            t.left(cv, n, kx, ky, st(11.5, SEMI).max(74.0), if self.set.hotkeys { WHITE } else { FAINT });
            t.right(cv, if bad { "taken" } else { k }, kx + 152.0, ky, st(11.0, REG), if bad { ORANGE } else { DIM });
        }
        t.left(cv, "Right-click any text to copy it. Double-click a shelf file to open it.", x + 14.0, 299.0, st(10.5, REG).max(320.0), FAINT);
        // Your own moving desktop.
        let y = 321.0;
        cv.rrect(16.0, y, 608.0, 42.0, 14.0, 0x12ffffff);
        t.icon(cv, '\u{E91B}', 37.0, y + 21.0, 15.0, WHITE);
        let on = !self.set.wall.is_empty();
        let mut bx = 616.0;
        if on {
            let w = t.size(cv, "Off", st(12.0, SEMI)).0 + 24.0;
            bx -= w;
            self.chip(cv, Id::WallOff, "Off", bx, y + 8.0, 26.0, false);
            bx -= 6.0;
        }
        let pick = if on { "Change" } else { "Choose" };
        bx -= t.size(cv, pick, st(12.0, SEMI)).0 + 24.0;
        self.chip(cv, Id::WallPick, pick, bx, y + 8.0, 26.0, false);
        let tw = t.left(cv, "Moving wallpaper", 56.0, y + 21.0, st(12.5, SEMI), WHITE);
        let s = match self.converting {
            Some(p) => format!("Getting it ready… {:.0}%", p * 100.0),
            None if on => util::file_name(&self.set.wall),
            None => "Your own video, GIF or pictures, behind the desktop icons".into(),
        };
        t.left(cv, &s, 68.0 + tw, y + 21.0, st(11.5, REG).max(bx - 80.0 - tw), DIM);
        // New versions.
        use crate::update::State;
        let y = 368.0;
        cv.rrect(16.0, y, 608.0, 42.0, 14.0, 0x12ffffff);
        t.icon(cv, '\u{E895}', 37.0, y + 21.0, 15.0, WHITE);
        let on = self.set.update;
        let v = self.hot(cv, Id::Updates, 16.0, y, 440.0, 42.0);
        cv.rrect(16.0, y, 608.0, 42.0, 14.0, with_a(0x10ffffff, v));
        let tw = t.left(cv, "Automatic updates", 56.0, y + 21.0, st(12.5, SEMI), WHITE);
        cv.rrect(68.0 + tw, y + 11.5, 34.0, 19.0, 9.5, if on { a } else { 0x34ffffff });
        cv.rrect(70.0 + tw + if on { 15.0 } else { 0.0 }, y + 13.5, 15.0, 15.0, 7.5, 0xffffffff);
        let (s, button) = match &self.update.state {
            State::Unknown => (String::new(), "Check now"),
            State::Looking => ("Looking…".into(), ""),
            State::Latest => ("Up to date".into(), "Check now"),
            State::Ready(v, _) if on => (format!("{v} installs while you're away"), "Install now"),
            State::Ready(v, _) => (format!("{v} is ready"), "Install now"),
            State::Out(v) => (format!("{v} is out"), "Get it"),
            State::Failed(s) => (s.clone(), "Try again"),
        };
        let mut bx = 616.0;
        if !button.is_empty() {
            bx -= t.size(cv, button, st(12.0, SEMI)).0 + 24.0;
            self.chip(cv, Id::UpdateNow, button, bx, y + 8.0, 26.0, matches!(self.update.state, State::Ready(..) | State::Out(_)));
        }
        let here = format!("Version {}", crate::update::version());
        t.left(cv, &if s.is_empty() { here } else { format!("{here}. {s}") }, 116.0 + tw, y + 21.0, st(11.5, REG).max(bx - 126.0 - tw), DIM);
    }

    fn search_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let look = self.look;
        cv.rrect(16.0, 46.0, 608.0, 40.0, 14.0, 0x20ffffff);
        t.icon(cv, if look == Look::Ask { '\u{E99A}' } else { '\u{E721}' }, 38.0, 66.0, 15.0, DIM);
        self.hot(cv, Id::Field(Field::Search), 16.0, 46.0, 608.0, 40.0);
        let ghost = match look {
            Look::All => "Apps, files, words in documents, sums, or a question",
            Look::Files => "The name of a file, or part of it",
            Look::Folders => "The name of a folder, or part of it",
            Look::Docs => "Name, or words that are written in it",
            Look::Ask if self.chat.empty() => "Ask anything and press Enter",
            Look::Ask => "Ask something else about it",
        };
        self.edit(cv, Field::Search, 58.0, 46.0, 556.0, 40.0, 16.0, ghost);
        let mut x = 16.0;
        for (l, n) in Look::ALL {
            x += self.chip(cv, Id::Look(l), n, x, 94.0, 26.0, l == look) + 6.0;
        }
        if look == Look::Ask {
            return self.chat_page(cv);
        }
        if self.hits.is_empty() {
            let s = if !self.query.t.is_empty() {
                "Nothing found"
            } else {
                match look {
                    Look::All => "Try  invoice pdf   ·   what is an ETF   ·   yt lofi   ·   20% off 1499   ·   screenshot",
                    Look::Folders => "Looking for your latest folders…",
                    _ => "Looking for your latest files…",
                }
            };
            t.left(cv, s, 24.0, LIST + 16.0, st(12.0, REG), FAINT);
        }
        let a = self.accent();
        let vh = self.hits.len().min(6) as f32 * ROW;
        self.scroll_max = (self.hits.len() as f32 * ROW - vh).max(0.0);
        self.scroll.to = self.scroll.to.min(self.scroll_max);
        let old = cv.push_clip(0.0, LIST, WIDTH, vh);
        self.view = Some([0.0, LIST, WIDTH, vh]);
        for i in 0..self.hits.len() {
            let y = LIST + i as f32 * ROW - self.scroll.x;
            if y + ROW < LIST || y > LIST + vh {
                continue;
            }
            let h = self.hits[i].clone();
            let near = |s: &Self, id: Id| s.hover.get(&id).copied().unwrap_or(0.0);
            let v = self.hot(cv, Id::Hit(i), 16.0, y, 608.0, ROW - 2.0).max(near(self, Id::HitIn(i))).max(near(self, Id::HitPath(i)));
            let on = self.sel == i;
            let my = y + ROW / 2.0 - 1.0;
            cv.rrect(16.0, y, 608.0, ROW - 2.0, 12.0, if on { with_a(a, 0.42) } else { with_a(0x1affffff, v) });
            match h.pic.as_ref().and_then(|p| self.pic(p)) {
                Some(p) => {
                    let k = 28.0 / p.w.max(p.h) as f32;
                    let (w, hh) = (p.w as f32 * k, p.h as f32 * k);
                    cv.img(&p, 40.0 - w / 2.0, my - hh / 2.0, w, hh, 5.0);
                }
                None => t.icon(cv, h.icon, 40.0, my, 16.0, WHITE),
            }
            // Files and folders can also be shown where they are, or their path copied.
            let file = matches!(&h.act, Act::Open(p) if p.as_bytes().get(1) == Some(&b':'));
            let room = if file && (on || v > 0.02) { 58.0 } else { 0.0 };
            if h.note.is_empty() {
                let w = t.left(cv, &h.title, 66.0, my, st(13.5, SEMI).max(if room > 0.0 { 350.0 } else { 380.0 }), WHITE);
                t.right(cv, &h.sub, 610.0 - room, my, st(11.5, REG).max((530.0 - w - room).max(60.0)), DIM);
            } else {
                // Found inside: the name, and under it the words where they stand.
                let w = t.left(cv, &h.title, 66.0, my - 8.0, st(13.0, SEMI).max(340.0), WHITE);
                t.right(cv, &h.sub, 610.0 - room, my - 8.0, st(11.0, REG).max((530.0 - w - room).max(60.0)), DIM);
                t.left(cv, &h.note, 66.0, my + 9.0, st(11.5, REG).max(544.0 - room), if on { WHITE } else { DIM });
            }
            if room > 0.0 {
                let al = cv.alpha;
                cv.alpha *= if on { 1.0 } else { v };
                self.icon_button(cv, Id::HitPath(i), '\u{E8C8}', 578.0, my, 12.0, DIM);
                self.icon_button(cv, Id::HitIn(i), '\u{E838}', 604.0, my, 12.0, DIM);
                cv.alpha = al;
            }
        }
        cv.clip = old;
        self.view = None;
        self.scrollbar(cv, WIDTH - 8.0, LIST, vh);
    }

    fn chat_page(&mut self, cv: &mut Canvas) {
        let t = self.text.clone();
        let who = crate::ask::name(&self.set.ask);
        let line = st(13.5, REG);
        let mut y = LIST;
        if self.chat.empty() {
            self.scroll_max = 0.0;
            t.left(cv, "Short answers from the AI you are signed in to. It can search the web but can't see your files.", 24.0, y + 14.0, st(12.0, REG).max(592.0), DIM);
            y += 32.0;
        } else {
            t.left(cv, &self.chat.question.split_whitespace().collect::<Vec<_>>().join(" "), 24.0, y + 11.0, st(13.0, SEMI).max(592.0), DIM);
            y += 24.0;
            let n = self.chat.lines.len();
            let vh = n.clamp(1, 11) as f32 * LINE;
            self.scroll_max = (n as f32 * LINE - vh).max(0.0);
            self.scroll.to = self.scroll.to.min(self.scroll_max);
            if n == 0 {
                let s = self.chat.since.map_or(0, |s| s.elapsed().as_millis());
                t.left(cv, ["Thinking", "Thinking.", "Thinking..", "Thinking..."][(s / 400 % 4) as usize], 24.0, y + LINE / 2.0, line, FAINT);
                self.again(200, [16.0, y, 200.0, LINE]);
            }
            let old = cv.push_clip(0.0, y, WIDTH, vh);
            for i in 0..n {
                let ly = y + i as f32 * LINE - self.scroll.x;
                if ly + LINE < y || ly > y + vh {
                    continue;
                }
                t.left(cv, &self.chat.lines[i], 24.0, ly + LINE / 2.0, line, if self.chat.failed { ORANGE } else { WHITE });
            }
            cv.clip = old;
            self.scrollbar(cv, WIDTH - 8.0, y, vh);
            y += vh + 8.0;
        }
        let mut x = 16.0;
        if self.chat.busy {
            self.chip(cv, Id::ChatStop, "Stop", x, y, 26.0, false);
        } else if !self.chat.empty() {
            if !self.chat.failed {
                let done = self.copied.is_some_and(|c| c.elapsed().as_millis() < 1500);
                x += self.chip(cv, Id::ChatCopy, if done { "Copied" } else { "Copy" }, x, y, 26.0, false) + 6.0;
                if done {
                    self.again(300, [16.0, y, 120.0, 26.0]);
                }
            }
            self.chip(cv, Id::ChatNew, "New question", x, y, 26.0, false);
        }
        let s = format!("Answered by {who}");
        let w = t.size(cv, &s, st(12.0, SEMI)).0 + 24.0;
        self.chip(cv, Id::Asker, &s, 624.0 - w, y, 26.0, false);
    }

    // ---- clicks ----

    pub fn slid(&mut self, id: Id, f: f32, done: bool) {
        match id {
            Id::Seek => {
                self.seek_to = Some((f, Instant::now()));
                if done {
                    if let Some(m) = &self.media {
                        self.tx(Cmd::Seek((f as f64 * m.dur as f64) as i64));
                    }
                }
            }
            Id::Volume => {
                if let Some(a) = &self.audio {
                    a.set(f);
                }
            }
            Id::Bright => {
                let f = f.max(0.02);
                if self.bright.is_none_or(|b| (b - f).abs() >= 0.01) {
                    sys::set_brightness(f);
                    self.bright = Some(f);
                }
            }
            Id::Dwell => {
                self.set.dwell_ms = (200.0 + (f * 28.0).round() * 100.0) as u32;
                if done {
                    self.set.save();
                }
            }
            Id::Mix(i) => {
                if let Some(m) = self.mixer.get_mut(i) {
                    m.vol = f;
                    unsafe {
                        let _ = m.ctl.SetMasterVolume(f, std::ptr::null());
                    }
                }
            }
            _ => {}
        }
        self.touch();
    }

    pub fn click(&mut self, id: Id) {
        match id {
            Id::Tab(Page::Search) => self.run("search"),
            Id::Tab(Page::Projects) if self.page == Page::Projects => self.plan_open(None),
            Id::Tab(p) => self.go(p),
            Id::Pin => self.pinned = !self.pinned,
            Id::Play => {
                // Answer at once; the player's own report follows.
                if let Some(m) = &mut self.media {
                    (m.pos, m.at) = (m.now(), Instant::now());
                    m.playing = !m.playing;
                }
                self.tx(Cmd::Toggle);
            }
            Id::Next => self.tx(Cmd::Next),
            Id::Prev => self.tx(Cmd::Prev),
            Id::Shuffle => self.tx(Cmd::Shuffle),
            Id::Repeat => self.tx(Cmd::Repeat),
            Id::Player => self.tx(Cmd::Cycle),
            Id::Mute => {
                if let Some(a) = &self.audio {
                    a.mute();
                }
            }
            Id::Lyrics => {
                self.set.lyrics = !self.set.lyrics;
                self.set.save();
                self.need_lyrics();
            }
            Id::Launch(i) => self.run(if i == 0 { "apple" } else { "spotify" }),
            Id::Month(d) => self.month += d as i32,
            Id::Tile(i) => {
                if let Some(f) = self.shelf.get(i).cloned() {
                    match self.picked.iter().position(|p| *p == f) {
                        Some(k) => drop(self.picked.remove(k)),
                        None => self.picked.push(f),
                    }
                    if !self.offers.is_empty() {
                        self.offers.clear();
                        self.toggle_offers();
                    }
                }
            }
            Id::TileX(i) if i < self.shelf.len() => {
                let f = self.shelf.remove(i);
                self.picked.retain(|p| *p != f);
                self.offers.clear();
                self.save_shelf();
                self.go_same();
            }
            Id::Convert => self.toggle_offers(),
            Id::To(i) => self.convert_to(i),
            Id::ShelfCopy => {
                let f = self.chosen();
                util::copy_files(Some(self.hwnd), &f);
                self.show_toast(Toast::Say('\u{E73E}', format!("Copied {} file{}", f.len(), if f.len() == 1 { "" } else { "s" }), GREEN));
            }
            Id::ShelfShow => {
                if let Some(f) = self.chosen().first() {
                    util::reveal(f);
                    self.close();
                }
            }
            Id::ShelfClear => {
                // Only the list is cleared. The files stay where they are.
                let gone = self.chosen();
                self.shelf.retain(|f| !gone.contains(f));
                self.picked.clear();
                self.offers.clear();
                self.save_shelf();
                self.go_same();
            }
            Id::Tool(i) => self.run(["snip", "full", "ocr", "pick", "draw", "awake", "dark", "mic", "lock", "record"][i as usize % 10]),
            Id::Swatch(i) => {
                if let Some(c) = self.colours.get(i).copied() {
                    let h = crate::tools::hex(c);
                    util::copy_text(Some(self.hwnd), &h, true);
                    self.close();
                    self.show_toast(Toast::Say('\u{E91F}', format!("Copied {h}"), 0xff000000 | c));
                }
            }
            Id::Clip(i) | Id::ClipPaste(i) => {
                if let Some(w) = self.clips.items.get(i).map(|c| c.what.clone()) {
                    self.copy(&w);
                    self.close();
                    if matches!(id, Id::ClipPaste(_)) {
                        if matches!(w, What::Image(_)) {
                            // The helper needs a moment to put the picture there.
                            std::thread::sleep(Duration::from_millis(350));
                        }
                        self.paste_front();
                    } else {
                        self.show_toast(Toast::Say('\u{E73E}', "Copied".into(), GREEN));
                    }
                }
            }
            Id::ClipPin(i) => self.clips.pin(i),
            Id::ClipX(i) => self.clips.remove(i),
            Id::ClipClear => self.clips.clear(),
            Id::Preset(m) => {
                self.timer.kind = Clock::Timer;
                self.start_timer(m * 60);
            }
            Id::TimerMode(i) => {
                let k = [Clock::Timer, Clock::Pomodoro, Clock::Stopwatch][i as usize % 3];
                if k != self.timer.kind {
                    if self.timer.end.is_some() {
                        self.pause_timer();
                    }
                    self.timer.kind = k;
                    self.timer.rest = false;
                    self.timer.total = if k == Clock::Pomodoro { 1500 } else { 300 };
                    self.timer.left = Duration::from_secs(self.timer.total as u64);
                }
            }
            Id::Start => {
                if self.timer.kind == Clock::Stopwatch {
                    match self.timer.since.take() {
                        Some(s) => self.timer.ran += s.elapsed(),
                        None => self.timer.since = Some(Instant::now()),
                    }
                } else if self.timer.end.is_some() {
                    self.pause_timer();
                } else {
                    let l = self.timer.left;
                    self.run_timer(if l.is_zero() { Duration::from_secs(self.timer.total as u64) } else { l });
                }
            }
            Id::Reset => {
                if self.timer.end.is_some() {
                    self.pause_timer();
                }
                self.timer.left = Duration::from_secs(self.timer.total as u64);
                self.timer.ran = Duration::ZERO;
                self.timer.since = None;
                self.timer.rounds = 0;
            }
            Id::Todo(i) => {
                if let Some(t) = self.todos.get_mut(i) {
                    t.0 = !t.0;
                    self.save_todos();
                }
            }
            Id::TodoX(i) if i < self.todos.len() => {
                self.todos.remove(i);
                self.save_todos();
            }
            Id::TodoClear => {
                self.todos.retain(|t| !t.0);
                self.save_todos();
            }
            Id::Plan(i) => self.plan_open(Some(i)),
            Id::PlanNext(i) => {
                if let Some(p) = self.projects.get_mut(i) {
                    p.status = p.status.next();
                    self.projects_saved = false;
                    self.save_note();
                }
            }
            Id::PlanNew => {
                self.projects.insert(0, crate::projects::Project { name: String::new(), status: crate::projects::Status::Working, note: String::new() });
                self.plan_open(Some(0));
                self.take_focus(Field::Name);
            }
            Id::PlanBack => self.plan_open(None),
            Id::PlanIs(i) => {
                if let Some(p) = self.plan.and_then(|k| self.projects.get_mut(k)) {
                    p.status = crate::projects::ALL[i as usize % 5].0;
                    self.projects_saved = false;
                    self.save_note();
                }
            }
            Id::PlanGone => match (self.plan_sure, self.plan) {
                (Some(_), Some(i)) if i < self.projects.len() => {
                    self.projects.remove(i);
                    self.projects_saved = false;
                    self.plan = None;
                    self.plan_open(None);
                }
                _ => self.plan_sure = Some(Instant::now()),
            },
            Id::Toggle(i) => {
                let s = &mut self.set;
                match i {
                    0 => {
                        sys::set_autostart(!self.autostart);
                        self.autostart = sys::autostart();
                    }
                    1 => s.clip_history = !s.clip_history,
                    2 => s.peek_music = !s.peek_music,
                    3 => {
                        s.hud = !s.hud;
                        self.hud_changed();
                    }
                    4 => s.quiet_fullscreen = !s.quiet_fullscreen,
                    5 => s.sounds = !s.sounds,
                    _ => {
                        s.hotkeys = !s.hotkeys;
                        self.hotkeys();
                    }
                }
                self.set.save();
            }
            Id::Task(i) => {
                if let Some(n) = self.order.get(i).cloned() {
                    self.sure = None;
                    match self.tasks.iter().position(|t| *t == n) {
                        Some(k) => drop(self.tasks.remove(k)),
                        None => self.tasks.push(n),
                    }
                }
            }
            Id::TaskSort(cpu) => {
                self.by_cpu = cpu;
                self.order.clear();
                self.scroll.to = 0.0;
            }
            Id::TaskAll(all) => {
                self.all_tasks = all;
                self.order.clear();
                self.scroll.to = 0.0;
            }
            Id::TaskNone => {
                self.tasks.clear();
                self.sure = None;
            }
            Id::TaskClose => self.close_tasks(),
            Id::TaskEnd => match self.sure {
                // A double click is one decision, not two.
                Some(s) if s.elapsed().as_millis() > 500 => self.end_tasks(),
                Some(_) => {}
                None => self.sure = Some(Instant::now()),
            },
            Id::Agent(i) => {
                if let Some(s) = self.agents.get_mut(i) {
                    s.unseen = false;
                    if crate::agents::show(s.news.window) {
                        self.close();
                    }
                }
            }
            Id::AgentX(i) if i < self.agents.len() => {
                let s = self.agents.remove(i);
                if crate::agents::waiting(&s.news) {
                    crate::agents::reply(s.news.reply, None);
                }
                self.go_same();
            }
            Id::AgentCmd => {
                util::copy_text(Some(self.hwnd), &format!("\"{}\" --agent MyTool done \"What happened\"", crate::agents::exe()), false);
                self.task_note = Some(("Copied. In place of done it also takes  ask, working, error, info  and  gone".into(), Instant::now()));
            }
            Id::Alerts => {
                self.set.agents = !self.set.agents;
                self.set.save();
            }
            Id::Link(i) => {
                let (id, name, _) = crate::agents::KNOWN[i % 4];
                let want = self.links[i % 4] != Link::On;
                let say = match crate::agents::connect(id, want) {
                    _ if self.links[i % 4] == Link::Missing => format!("{name} isn't set up on this PC"),
                    Err(e) => e,
                    Ok(()) if want && id == "codex" => "Connected. Type /hooks in Codex once and allow it there".into(),
                    Ok(()) if want => format!("Connected. {name} reports here from its next start"),
                    Ok(()) => format!("{name} is disconnected and its settings are as before"),
                };
                self.links[i % 4] = crate::agents::link(id);
                self.task_note = Some((say, Instant::now()));
            }
            Id::Mic => self.run("dictate"),
            Id::VoiceGet => {
                if self.voice.state == crate::voice::State::Off { self.voice.fetch(self.hwnd) } else { self.voice.stop() }
            }
            Id::VoiceCopy => {
                util::copy_text(Some(self.hwnd), &self.voice.text, false);
                self.copied = Some(Instant::now());
            }
            Id::VoiceNote => {
                let mut n = self.note.text();
                if !n.trim().is_empty() {
                    n = n.trim_end().to_string() + "\n\n";
                }
                self.note.set(&(n + &self.voice.text));
                self.note_saved = false;
                self.save_note();
                self.go(Page::Notes);
            }
            Id::VoiceClear => {
                self.voice.clear();
                self.voice_lines();
            }
            Id::Disk => self.go(Page::Disk),
            Id::DiskUp => {
                if self.disk.up() {
                    self.scroll = Spring::at(0.0);
                } else {
                    self.go(Page::System);
                }
            }
            Id::DiskOpen => {
                util::open(&self.disk.now.at);
                self.close();
            }
            Id::FileUp => {
                if self.files.up() {
                    self.scroll = Spring::at(0.0);
                }
            }
            Id::FileOpen => {
                util::open(if self.files.at.is_empty() { "shell:MyComputerFolder" } else { &self.files.at });
                self.close();
            }
            Id::FileRow(i) | Id::FileShow(i) | Id::FileKeep(i) => {
                let (Some(p), Some(r)) = (self.files.path(i), self.files.rows.get(i)) else { return };
                match id {
                    Id::FileKeep(_) if self.shelf.contains(&p) => {
                        self.shelf.retain(|f| *f != p);
                        self.save_shelf();
                    }
                    Id::FileKeep(_) => {
                        // The list stays where it is.
                        let at = self.scroll;
                        self.shelve(vec![p]);
                        self.scroll = at;
                    }
                    Id::FileShow(_) => {
                        util::reveal(&p);
                        self.close();
                    }
                    _ if r.dir => {
                        self.files.look(&p);
                        self.scroll = Spring::at(0.0);
                    }
                    _ => {
                        util::open_file(&p);
                        self.close();
                    }
                }
            }
            Id::DiskRow(i) | Id::DiskShow(i) | Id::DiskBin(i) => {
                let Some(r) = self.disk.now.rows.get(i).cloned() else { return };
                match id {
                    Id::DiskBin(_) if self.disk.now.done && crate::disk::may_go(&r.path, &util::home()) => match &self.disk.sure {
                        // A double click is one decision, not two.
                        Some((p, s)) if *p == r.path => {
                            if s.elapsed().as_millis() > 500 {
                                self.disk.sure = None;
                                util::helper(&["--recycle", &r.path]);
                            }
                        }
                        _ => self.disk.sure = Some((r.path, Instant::now())),
                    },
                    Id::DiskBin(_) => {}
                    _ if r.bin() => util::open("shell:RecycleBinFolder"),
                    Id::DiskRow(_) if r.dir => {
                        self.disk.look(&r.path);
                        self.scroll = Spring::at(0.0);
                    }
                    _ => util::reveal(&r.path),
                }
            }
            Id::Updates => {
                self.set.update = !self.set.update;
                self.set.save();
            }
            Id::UpdateNow => match self.update.state {
                crate::update::State::Ready(..) => self.update.run(),
                crate::update::State::Out(_) => {
                    util::open("https://github.com/Sarvesh-S-25/notch-x/releases/latest");
                    self.close();
                }
                _ => self.update.look(),
            },
            Id::PhoneOn => self.phone_switch(true),
            Id::PhoneOff => self.phone_switch(false),
            Id::PhoneForget => {
                crate::phone::forget();
                self.phone.look();
            }
            Id::PhoneOpen => {
                util::open(&crate::phone::folder().to_string_lossy());
                self.close();
            }
            Id::PhoneYes => self.phone_reply(crate::phone::Reply::Yes),
            Id::PhoneNo => self.phone_reply(crate::phone::Reply::No),
            Id::PhoneAlways => self.phone_reply(crate::phone::Reply::Always),
            Id::Allow => self.verdict(true),
            Id::Deny => self.verdict(false),
            Id::AgentAsk(i) => {
                if let Some(n) = self.agents.get(i).map(|s| s.news.clone()) {
                    self.close();
                    self.show_toast(Toast::Agent(n));
                }
            }
            Id::Look(l) => self.look_for(l),
            Id::HitIn(i) | Id::HitPath(i) => {
                if let Some(Act::Open(p)) = self.hits.get(i).map(|h| h.act.clone()) {
                    if matches!(id, Id::HitIn(_)) {
                        self.close();
                        util::reveal(&p);
                    } else {
                        self.run_copy(&p);
                    }
                }
            }
            Id::Asker => {
                let other = if self.set.ask == "codex" { "claude" } else { "codex" };
                if crate::ask::there(other) {
                    self.set.ask = other.into();
                    self.set.save();
                }
            }
            Id::ChatCopy => {
                util::copy_text(Some(self.hwnd), &self.chat.answer, false);
                self.copied = Some(std::time::Instant::now());
            }
            Id::ChatNew => {
                self.chat.clear();
                self.query.set("");
                self.scroll.to = 0.0;
                self.retarget();
            }
            Id::ChatStop => {
                self.chat.stop();
                self.retarget();
            }
            Id::WallPick => self.run("wall-choose"),
            Id::WallOff => self.run("wall-off"),
            Id::PillMode(i) => {
                self.set.pill = i;
                self.set.save();
            }
            Id::Theme(i) => {
                self.set.theme = i;
                self.set.save();
            }
            Id::Hit(i) => self.hit(i),
            Id::Body => {
                // A question is answered with its buttons, not by a click beside them.
                if self.mode == Mode::Pill && !self.asked_by_phone() {
                    match self.toast.take().map(|t| t.0) {
                        Some(Toast::Got(_, v)) if v.len() == 1 => util::reveal(&v[0]),
                        Some(Toast::Got(..)) => self.open(Page::Shelf),
                        Some(Toast::Link(_, l)) => util::open(&l),
                        Some(Toast::Shot(p)) => util::open(&p),
                        Some(Toast::Alarm(_)) => {}
                        Some(Toast::Answer(_)) => self.run("ask"),
                        Some(Toast::Agent(n)) => {
                            if !crate::agents::show(n.window) {
                                self.open(Page::Agents);
                            }
                        }
                        _ if self.voice.busy() => self.open(Page::Voice),
                        _ => self.open(Page::Home),
                    }
                }
            }
            _ => {}
        }
        self.touch();
    }

    fn go_same(&mut self) {
        let h = self.open_height(self.page);
        self.h.to = h;
    }

    pub fn place_caret(&mut self, extend: bool) {
        let Some(f) = self.focus else { return };
        let (x, y) = self.mouse;
        let (ex, ey, w, size) = match f {
            Field::Search => (58.0, 55.0, 0.0, 16.0),
            Field::Note => (30.0, 58.0 - self.scroll.x, 346.0, 13.5),
            Field::Todo => (414.0, 54.0, 0.0, 13.0),
            Field::Name => (62.0, 53.0, 0.0, 15.0),
            Field::Plan => (30.0, 138.0 - self.scroll.x, 578.0, 13.5),
        };
        let s = self.scale;
        let t = self.text.clone();
        let e = self.field(f);
        let style = if w > 0.0 { st(size, REG).wrap(w, 90_000.0) } else { st(size, REG) };
        let Ok(l) = t.layout(&e.t, style, s) else { return };
        let (mut trail, mut inside, mut m) = (Default::default(), Default::default(), Default::default());
        unsafe {
            if l.HitTestPoint((x - ex) * s, (y - ey) * s, &mut trail, &mut inside, &mut m).is_ok() {
                e.move_to(m.textPosition as usize + if trail.as_bool() { m.length as usize } else { 0 }, extend);
            }
        }
        self.touch();
    }

    /// Up and down inside the note, by what is on screen rather than by paragraph.
    pub fn caret_line(&mut self, down: bool, extend: bool) {
        let size = 13.5;
        let (f, w) = if self.focus == Some(Field::Plan) { (Field::Plan, 578.0) } else { (Field::Note, 346.0) };
        let (cx, cy) = self.caret_xy(f, w, size);
        let line = size * 1.34;
        let y = if down { cy + line * 1.5 } else { cy - line * 0.5 };
        if y < 0.0 {
            self.field(f).move_to(0, extend);
            return;
        }
        let (t, s) = (self.text.clone(), self.scale);
        let Ok(l) = t.layout(&self.field(f).t, st(size, REG).wrap(w, 90_000.0), s) else { return };
        let (mut trail, mut inside, mut m) = (Default::default(), Default::default(), Default::default());
        unsafe {
            if l.HitTestPoint(cx * self.scale, y * self.scale, &mut trail, &mut inside, &mut m).is_ok() {
                self.field(f).move_to(m.textPosition as usize + if trail.as_bool() { m.length as usize } else { 0 }, extend);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn months() {
        // December 2026 starts on a Tuesday, February 2028 is a leap month starting on a Tuesday.
        assert_eq!(month_shape(2026, 12), (31, 1));
        assert_eq!(month_shape(2028, 2), (29, 1));
        assert_eq!(month_shape(2027, 1), (31, 4));
        assert_eq!(month_shape(2100, 2), (28, 0));
    }
}

/// 1234567 as 1,234,567
fn grouped(n: u64) -> String {
    let s = n.to_string();
    s.char_indices().flat_map(|(i, c)| (i > 0 && (s.len() - i) % 3 == 0).then_some(',').into_iter().chain([c])).collect()
}
