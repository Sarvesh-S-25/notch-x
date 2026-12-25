//! Finds the phrases in what the microphone hears: where somebody starts and stops speaking.

use crate::model::RATE;

const FRAME: usize = RATE / 50;
const BEFORE: usize = 15;
const PAUSE: usize = 35;
const MOST: usize = 28 * 50;

#[derive(Default)]
pub struct Cutter {
    /// Not yet a whole frame.
    rest: Vec<f32>,
    pub now: Vec<f32>,
    loud: Vec<f32>,
    /// How loud the room itself is, in dB.
    room: Option<f32>,
    speaking: bool,
    pub voiced: usize,
    quiet: usize,
    recent: u32,
    pub level: f32,
}

pub struct Phrase {
    pub pcm: Vec<f32>,
    /// Frames in which somebody spoke, 50 a second.
    pub voiced: usize,
}

impl Cutter {
    pub fn speaking(&self) -> bool {
        self.speaking
    }

    pub fn feed(&mut self, new: &[f32], out: &mut Vec<Phrase>) {
        self.rest.extend_from_slice(new);
        let n = self.rest.len() / FRAME * FRAME;
        let rest = self.rest.split_off(n);
        for f in std::mem::replace(&mut self.rest, rest).chunks_exact(FRAME) {
            if let Some(p) = self.frame(f) {
                out.push(p);
            }
        }
    }

    fn frame(&mut self, f: &[f32]) -> Option<Phrase> {
        let power = f.iter().map(|x| x * x).sum::<f32>() / f.len() as f32;
        let db = 10.0 * (power + 1e-10).log10();
        self.level = ((db + 60.0) / 45.0).clamp(0.0, 1.0);
        // The room gets quieter at once and louder slowly, so speech doesn't count as room.
        let room = self.room.get_or_insert(db.clamp(-80.0, -45.0));
        *room = if db < *room { *room + (db - *room) * 0.3 } else { *room + (db - *room).min(20.0) * if self.speaking { 0.0004 } else { 0.004 } }.clamp(-80.0, -30.0);
        let voice = db > (*room + 9.0).max(-56.0);
        self.recent = self.recent << 1 | voice as u32;
        self.now.extend_from_slice(f);
        self.loud.push(db);
        if !self.speaking {
            if (self.recent & 0x3f).count_ones() >= 4 {
                self.speaking = true;
                self.voiced = 4;
                self.quiet = 0;
            } else if self.loud.len() > BEFORE {
                let n = self.loud.len() - BEFORE;
                self.loud.drain(..n);
                self.now.drain(..n * FRAME);
            }
            return None;
        }
        self.voiced += voice as usize;
        self.quiet = if voice { 0 } else { self.quiet + 1 };
        let len = self.loud.len();
        // After a long time without a pause, a short one has to do.
        if self.quiet >= if len > 20 * 50 { 12 } else { PAUSE } {
            return Some(self.cut(len));
        }
        if len >= MOST {
            // None at all: cut where it was quietest lately.
            let from = len - 4 * 50;
            let at = (from..len).min_by(|a, b| self.loud[*a].total_cmp(&self.loud[*b])).unwrap_or(len);
            return Some(self.cut(at + 1));
        }
        None
    }

    fn cut(&mut self, frames: usize) -> Phrase {
        let whole = frames == self.loud.len();
        let after = self.now.split_off(frames * FRAME);
        self.loud.drain(..frames);
        let p = Phrase { pcm: std::mem::replace(&mut self.now, after), voiced: self.voiced };
        self.voiced = 0;
        self.quiet = 0;
        if whole {
            self.speaking = false;
            self.recent = 0;
        }
        p
    }

    /// What is left when the microphone is switched off.
    pub fn end(&mut self) -> Option<Phrase> {
        let n = self.loud.len();
        self.speaking.then(|| self.cut(n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise at one loudness, with a "voice" on top where wanted. Seconds and dB.
    fn sound(parts: &[(f32, f32)]) -> Vec<f32> {
        let mut seed = 7u32;
        parts.iter().flat_map(|(s, db)| { let a = 10f32.powf(db / 20.0) * 1.73; (0..(s * RATE as f32) as usize).map(move |_| (a, 0)).collect::<Vec<_>>() }).map(|(a, _)| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 8) as f32 / 8388608.0 * a - a }).collect()
    }
    fn phrases(s: &[f32]) -> Vec<f32> {
        let (mut c, mut v) = (Cutter::default(), vec![]);
        for p in s.chunks(701) {
            c.feed(p, &mut v);
        }
        v.extend(c.end());
        v.iter().map(|p| p.pcm.len() as f32 / RATE as f32).collect()
    }

    #[test]
    fn finds_phrases_between_pauses() {
        let v = phrases(&sound(&[(1.0, -62.0), (2.0, -25.0), (1.2, -62.0), (1.5, -30.0), (0.3, -62.0), (1.0, -28.0), (1.5, -62.0)]));
        assert_eq!(v.len(), 2, "{v:?}");
        assert!((2.6..3.2).contains(&v[0]) && (3.4..4.0).contains(&v[1]), "{v:?}");
    }

    #[test]
    fn a_noisy_room_is_no_speech() {
        assert_eq!(phrases(&sound(&[(8.0, -48.0)])).len(), 0);
        assert_eq!(phrases(&sound(&[(3.0, -48.0), (2.0, -25.0), (1.5, -48.0)])).len(), 1);
        assert_eq!(phrases(&vec![0.0; RATE * 3]).len(), 0);
        // A click is no word.
        assert_eq!(phrases(&sound(&[(1.0, -65.0), (0.04, -10.0), (1.0, -65.0)])).len(), 0);
    }

    #[test]
    fn nobody_speaks_without_end() {
        let v = phrases(&sound(&[(0.5, -62.0), (40.0, -25.0), (0.5, -40.0), (20.0, -25.0)]));
        assert!(v.iter().all(|l| *l <= 28.1) && (59.0..61.5).contains(&v.iter().sum::<f32>()), "{v:?}");
    }
}
