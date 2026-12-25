//! Speech to text for Notch. Started when somebody wants to dictate and gone right after, so
//! the notch itself stays small. Nothing that is said leaves this PC.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod cut;
mod fetch;
mod mic;
mod model;
mod net;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const SEP: char = '\u{1f}';

/// The notch that started this.
#[derive(Clone)]
pub struct Notch {
    window: isize,
    kind: usize,
    turn: String,
}

#[derive(PartialEq, Clone, Copy)]
pub enum Reply {
    Gone,
    Stop,
    Go,
}

impl Notch {
    pub fn say(&self, what: &str, text: &str) -> Reply {
        let w: Vec<u16> = format!("{}{SEP}{what}{SEP}{text}", self.turn).encode_utf16().collect();
        let cd = COPYDATASTRUCT { dwData: self.kind, cbData: (w.len() * 2) as u32, lpData: w.as_ptr() as *mut _ };
        let mut r = 0;
        let ok = unsafe { SendMessageTimeoutW(HWND(self.window as *mut _), WM_COPYDATA, WPARAM(0), LPARAM(&cd as *const _ as isize), SMTO_ABORTIFHUNG, 3000, Some(&mut r)) };
        match (ok.0, r) {
            (0, _) => Reply::Gone,
            (_, 2) => Reply::Go,
            _ => Reply::Stop,
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| a.get(i).cloned().unwrap_or_default();
    let notch = Notch { window: arg(1).parse().unwrap_or(0), kind: arg(2).parse().unwrap_or(0), turn: arg(3) };
    let r = match arg(0).as_str() {
        _ if !(is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") && is_x86_feature_detected!("f16c")) => Err("This PC's processor is too old for speech to text".into()),
        "--listen" => listen(&notch, &PathBuf::from(arg(4))),
        "--fetch" => fetch::run(&notch, &PathBuf::from(arg(4))),
        #[cfg(feature = "dev")]
        "--file" => file(&a),
        _ => return,
    };
    if let Err(e) = r {
        notch.say("error", &e);
    }
}

/// All it hears, and what is to be done with it.
#[derive(Default)]
struct Heard {
    cut: cut::Cutter,
    done: Vec<cut::Phrase>,
    over: bool,
}

fn listen(notch: &Notch, model: &Path) -> Result<(), String> {
    let source = Source::open()?;
    notch.say("on", "");
    let all = Mutex::new(Heard::default());
    let more = Condvar::new();
    let gone = AtomicBool::new(false);
    std::thread::scope(|s| {
        let work = std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(s, || understand(notch, model, &all, &more, &gone));
        let start = Instant::now();
        let mut new = vec![];
        let mut failed = None;
        loop {
            std::thread::sleep(Duration::from_millis(60));
            new.clear();
            if let Err(e) = source.read(&mut new, start) {
                failed = Some(e);
            }
            let level = {
                let mut h = all.lock().unwrap();
                let h = &mut *h;
                h.cut.feed(&new, &mut h.done);
                h.cut.level
            };
            more.notify_all();
            let r = notch.say("level", &format!("{level:.2}"));
            if r != Reply::Go || failed.is_some() || work.as_ref().map_or(true, |w| w.is_finished()) {
                gone.store(r == Reply::Gone, Relaxed);
                break;
            }
        }
        // The microphone is off from here on; what was said is still being written.
        drop(source);
        {
            let mut h = all.lock().unwrap();
            let last = h.cut.end();
            h.done.extend(last);
            h.over = true;
        }
        more.notify_all();
        let r = match work {
            Ok(w) => w.join().unwrap_or(Err("Speech to text stopped by itself".into())),
            Err(e) => Err(e.to_string()),
        };
        r.and(failed.map_or(Ok(()), Err))
    })?;
    notch.say("end", "");
    Ok(())
}

fn understand(notch: &Notch, at: &Path, all: &Mutex<Heard>, more: &Condvar, gone: &AtomicBool) -> Result<(), String> {
    quick();
    let mut ear = model::Ear::load(at).map_err(|e| format!("The speech model can't be read: {e}"))?;
    notch.say("ready", "");
    let mine = languages();
    let mut last = None;
    let mut shown = 0;
    // How much more has to be said before the next guess is worth it.
    let mut pause = model::RATE * 6 / 5;
    loop {
        // A finished phrase first; otherwise a first guess at the one being spoken.
        let (pcm, voiced, whole) = {
            let mut h = all.lock().unwrap();
            loop {
                if gone.load(Relaxed) {
                    return Ok(());
                }
                if !h.done.is_empty() {
                    let p = h.done.remove(0);
                    break (p.pcm, p.voiced, true);
                }
                if h.over {
                    return Ok(());
                }
                if !h.cut.speaking() {
                    shown = 0;
                } else if h.cut.now.len() > shown + pause {
                    shown = h.cut.now.len();
                    break (h.cut.now.clone(), h.cut.voiced, false);
                }
                h = more.wait_timeout(h, Duration::from_millis(200)).unwrap().0;
            }
        };
        if voiced < 9 {
            continue;
        }
        let prior = |i: usize| if last == Some(i) || i == 0 || mine.contains(&i) { 1.0 } else { 0.35 };
        // A guess gives way to the real thing.
        let stop = || gone.load(Relaxed) || (!whole && !all.lock().unwrap().done.is_empty());
        let t = Instant::now();
        let s = ear.hear(&pcm, None, &prior, if whole { 5 } else { 2 }, &stop).map_err(|e| format!("Speech to text stopped: {e}"))?;
        if !whole {
            // On a slow or busy PC there are fewer of them, so most of the time is left.
            pause = ((t.elapsed().as_secs_f32() * 2.5 * model::RATE as f32) as usize).max(model::RATE * 6 / 5);
        }
        let Some(s) = s else { continue };
        let ok = sense(&s, voiced);
        if whole {
            shown = 0;
            if ok {
                last = Some(s.lang);
            }
            notch.say("text", &format!("{}{SEP}{}", model::CODES[s.lang], if ok { &s.text } else { "" }));
        } else if ok {
            notch.say("part", &s.text);
        }
    }
}

/// Given noise, the model makes something up. This keeps that out.
fn sense(s: &model::Said, voiced: usize) -> bool {
    let t = s.text.trim();
    let aside = |a, b| t.starts_with(a) && t.ends_with(b);
    let low = t.to_lowercase();
    let made_up = ["thank you.", "thanks for watching", "thank you for watching", "subtitles by", "please subscribe", "you"].iter().any(|m| low == *m || (m.len() > 10 && low.starts_with(m)));
    !(t.is_empty() || !t.chars().any(char::is_alphanumeric) || aside('[', ']') || aside('(', ')') || aside('*', '*') || s.sure < -1.3 || (s.silence > 0.6 && s.sure < -0.7) || (made_up && (s.silence > 0.25 || voiced < 14)))
}

/// Most cores, but not all: the slowest one would hold up the others, and the screen.
fn quick() {
    full_speed();
    let n = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::env::set_var("RAYON_NUM_THREADS", (n * 3 / 4).clamp(1, 12).to_string());
}

/// On battery Windows puts programs without a window on the slow, saving cores. Somebody is
/// waiting for this one, and it is gone again soon.
fn full_speed() {
    use windows::Win32::System::Threading::*;
    #[cfg(feature = "dev")]
    if std::env::var_os("NOTCH_SLOW").is_some() {
        return;
    }
    let p = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED, StateMask: 0 };
    unsafe {
        // One held up part of the work holds up the rest, so other programs come second for now.
        let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
        let _ = SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, &p as *const _ as *const _, std::mem::size_of_val(&p) as u32);
    }
}

/// The languages this Windows is set up for, by their number in the model.
fn languages() -> Vec<usize> {
    use windows::Win32::Globalization::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let mut v = vec![];
    unsafe {
        let mut k = [HKL::default(); 16];
        let n = GetKeyboardLayoutList(Some(&mut k)).max(0) as usize;
        for id in k[..n.min(16)].iter().map(|k| k.0 as usize as u32 & 0xffff).chain([GetUserDefaultLCID() & 0xffff]) {
            let mut b = [0u16; 16];
            let n = GetLocaleInfoW(id, LOCALE_SISO639LANGNAME, Some(&mut b)).max(1) as usize;
            let c = String::from_utf16_lossy(&b[..n - 1]);
            v.extend(model::CODES.iter().position(|x| *x == c));
        }
    }
    v
}

enum Source {
    Mic(mic::Mic),
    #[cfg(feature = "dev")]
    File(Vec<f32>, std::cell::Cell<usize>),
}

impl Source {
    fn open() -> Result<Source, String> {
        #[cfg(feature = "dev")]
        if let Some(f) = std::env::var_os("NOTCH_VOICE_FILE") {
            return Ok(Source::File(wav(Path::new(&f)), Default::default()));
        }
        Ok(Source::Mic(mic::Mic::open()?))
    }

    #[allow(unused_variables)]
    fn read(&self, out: &mut Vec<f32>, start: Instant) -> Result<(), String> {
        match self {
            Source::Mic(m) => m.read(out).map_err(|_| "The microphone was unplugged".into()),
            // As fast as somebody would speak it, then silence.
            #[cfg(feature = "dev")]
            Source::File(f, at) => {
                let to = (start.elapsed().as_secs_f32() * model::RATE as f32) as usize;
                out.extend((at.get()..to).map(|i| f.get(i).copied().unwrap_or(0.0)));
                at.set(to);
                Ok(())
            }
        }
    }
}

#[cfg(feature = "dev")]
fn wav(f: &Path) -> Vec<f32> {
    let b = std::fs::read(f).unwrap();
    let i = b.windows(4).position(|w| w == b"data").unwrap() + 8;
    b[i..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect()
}

#[cfg(feature = "dev")]
fn file(a: &[String]) -> Result<(), String> {
    quick();
    let mut e = model::Ear::load(Path::new(&a[1])).map_err(|e| e.to_string())?;
    for f in &a[2..] {
        let pcm = wav(Path::new(f));
        for room in [30, 5, 2] {
            let t = Instant::now();
            let s = e.hear(&pcm, None, &|_| 1.0, room, &|| false).map_err(|e| e.to_string())?.unwrap();
            println!("{:.1} s sound, room {room}: {:.2} s, {} {:.2} {:.2} {} | {}", pcm.len() as f32 / 16000.0, t.elapsed().as_secs_f32(), model::CODES[s.lang], s.sure, s.silence, sense(&s, 99), s.text);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_is_not_written_down() {
        let s = |t: &str, sure: f32, silence: f32| sense(&model::Said { text: t.into(), lang: 0, sure, silence }, 60);
        assert!(s("Yes.", -0.2, 0.0) && s("Thank you.", -0.1, 0.02) && s("(a) is right, (b) is wrong", -0.2, 0.0) && s("Äpfel", -0.4, 0.1));
        assert!(!s("", 0.0, 0.0) && !s("[BLANK_AUDIO]", -0.1, 0.1) && !s("(wind blowing)", -0.2, 0.1) && !s("Thanks for watching!", -0.2, 0.5) && !s("...", -0.1, 0.0) && !s("mumble", -1.6, 0.0) && !s("So", -0.9, 0.8));
    }
}
