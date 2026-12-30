#![cfg_attr(not(test), windows_subsystem = "windows")]
//! Notch: one small native program. Run without arguments it stays resident; every heavy job
//! runs as `notch --something` in a second process that exits when it is done.

mod agents;
mod app;
mod ask;
mod disk;
mod audio;
mod calc;
mod clip;
mod convert;
mod dnd;
mod draw;
mod edit;
mod files;
mod film;
mod find;
mod gfx;
mod img;
mod json;
mod media;
mod net;
mod overlay;
mod phone;
mod projects;
mod search;
mod store;
mod sys;
mod text;
mod tools;
mod ui;
mod update;
mod util;
mod voice;
mod wall;
mod zip;

use overlay::Mode;
use util::Say;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    if args.first().is_some_and(|a| a.starts_with("--") && a != "--open") {
        if arg(0) != "--apple-seek" {
            unsafe {
                // The file dialog is the one thing that wants a thread of its own kind.
                let _ = CoInitializeEx(None, if arg(0) == "--wall-choose" { COINIT_APARTMENTTHREADED } else { COINIT_MULTITHREADED });
            }
        }
        match arg(0) {
            "--snip" => drop(overlay::run(Mode::Snip)),
            "--ocr" => drop(overlay::run(Mode::Ocr)),
            "--pick" => drop(overlay::run(Mode::Pick)),
            "--record" => drop(overlay::run(Mode::Record)),
            "--full" => drop(overlay::full()),
            "--draw" => drop(draw::run()),
            "--convert" => convert::run(arg(1), &args[2.min(args.len())..]),
            "--thumbs" => tools::thumbs(arg(1).parse().unwrap_or(128).clamp(16, 512), &args[2.min(args.len())..]),
            "--apps" => drop(tools::apps()),
            "--clip-image" => tools::clip_image(),
            "--put-image" => tools::put_image(arg(1)),
            "--lyrics" => net::lyrics(arg(1), arg(2), arg(3), arg(4).parse().unwrap_or(0)),
            "--rates" => net::rates(),
            "--weather" => net::weather(arg(1)),
            "--apple-seek" => drop(media::apple_seek(arg(1).parse().unwrap_or(0.0), arg(2).parse().unwrap_or(0.0), arg(3) == "1")),
            "--find" => find::run(arg(1), arg(2), &args[3.min(args.len())..].join(" ")),
            "--list" => files::run(arg(1), arg(2)),
            "--hook" => agents::hook(arg(1), arg(2)),
            "--late" => agents::late(arg(1), arg(2)),
            "--agent" => agents::tell(&args[1..]),
            "--unhook" => agents::leave(),
            "--sizes" => disk::run(arg(1), arg(2)),
            #[cfg(feature = "dev")]
            "--count" => disk::time(arg(1), arg(2).parse().unwrap_or(8)),
            "--recycle" => disk::recycle(arg(1)),
            "--ask" => ask::run(arg(1), arg(2)),
            "--phone" => phone::run(&args[1..]),
            "--phone-allow" => phone::allow(),
            "--update" => update::run(arg(1) == "fetch"),
            "--sound" => sys::sound(arg(1)),
            "--wall-choose" => wall::choose(),
            "--wall-make" => wall::make(&args[1..]),
            "--wall-play" => drop(wall::play(arg(1))),
            "--quit" => drop(util::say(Say::Quit, "")),
            _ => {}
        }
        return;
    }
    let first = (arg(0) == "--open").then(|| args[1..].join(" "));
    let first = first.map(|f| if f.is_empty() { "open".to_string() } else { f });
    unsafe {
        let m = CreateMutexW(None, true, if cfg!(feature = "dev") { windows::core::w!("Local\\NotchTestInstance") } else { windows::core::w!("Local\\NotchSingleInstance") });
        if m.is_err() || GetLastError() == ERROR_ALREADY_EXISTS {
            // Already running: starting it again just opens it.
            util::say(Say::Open, first.as_deref().unwrap_or("open"));
            return;
        }
    }
    let _ = app::run(first.as_deref());
}
