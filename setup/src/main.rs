#![windows_subsystem = "windows"]
//! Notch Setup: one file, one button. Installs for your own account, updates, and removes.
//!
//!     Notch-Setup.exe                      the window
//!     Notch-Setup.exe --quiet              the same without one [--no-autostart] [--no-desktop] [--no-open]
//!     Uninstall.exe --remove [--quiet] [--everything]

mod work;

use std::cell::RefCell;
use std::sync::Mutex;
use std::time::Instant;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const W: f32 = 440.0;
const H: f32 = 430.0;
/// The picture of a screen at the top, in which the notch comes down.
const SKY: f32 = 172.0;

const BLUE: u32 = 0x0a84ff;
const RED: u32 = 0xe5484d;
const GREEN: u32 = 0x30d158;
const WHITE: u32 = 0xffffff;
const DIM: u32 = 0x98989f;

const STEP: u32 = WM_APP + 1;
const END: u32 = WM_APP + 2;
static RESULT: Mutex<Option<work::Done>> = Mutex::new(None);

#[derive(Clone, PartialEq, Debug)]
enum Page {
    Install,
    Remove,
    Busy,
    Installed,
    Removed,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Id {
    Close,
    Auto,
    Desk,
    All,
    Main,
}

struct Ui {
    hwnd: HWND,
    page: Page,
    removing: bool,
    update: bool,
    auto: bool,
    desk: bool,
    all: bool,
    hot: Option<Id>,
    down: Option<Id>,
    /// Where the keyboard is, once it was used.
    focus: Option<Id>,
    progress: f32,
    // What is on the screen follows what is meant to be there.
    drop: f32,
    bar: f32,
    knobs: [f32; 3],
    last: Instant,
    moving: bool,
    d2: ID2D1Factory,
    dw: IDWriteFactory,
    face: PCWSTR,
    icons: PCWSTR,
    rt: Option<ID2D1DCRenderTarget>,
    icon: Option<ID2D1Bitmap>,
}

thread_local!(static UI: RefCell<Option<Ui>> = const { RefCell::new(None) });

fn rgb(c: u32, a: f32) -> D2D1_COLOR_F {
    let f = |s: u32| (c >> s & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: f(16), g: f(8), b: f(0), a }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

fn pt(x: f32, y: f32) -> windows_numerics::Vector2 {
    windows_numerics::Vector2 { X: x, Y: y }
}

#[derive(Clone, Copy)]
enum Side {
    Left,
    Mid,
}

impl Ui {
    fn new(hwnd: HWND, removing: bool) -> Result<Ui> {
        unsafe {
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut all = None;
            dw.GetSystemFontCollection(&mut all, false)?;
            let has = |n: PCWSTR| {
                let (mut i, mut there) = (0, BOOL(0));
                all.as_ref().is_some_and(|c| c.FindFamilyName(n, &mut i, &mut there).is_ok()) && there.as_bool()
            };
            let auto = work::autostart();
            Ok(Ui {
                hwnd,
                page: if removing { Page::Remove } else { Page::Install },
                removing,
                update: work::installed(),
                auto: auto.unwrap_or(true),
                desk: auto.is_none() || work::on_desktop(),
                all: false,
                hot: None,
                down: None,
                focus: None,
                progress: 0.0,
                drop: 0.0,
                bar: 0.0,
                knobs: [auto.unwrap_or(true) as u8 as f32, (auto.is_none() || work::on_desktop()) as u8 as f32, 0.0],
                last: Instant::now(),
                moving: true,
                d2: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                face: if has(w!("Segoe UI Variable Text")) { w!("Segoe UI Variable Text") } else { w!("Segoe UI") },
                icons: if has(w!("Segoe Fluent Icons")) { w!("Segoe Fluent Icons") } else { w!("Segoe MDL2 Assets") },
                dw,
                rt: None,
                icon: None,
            })
        }
    }

    /// Everything that can be clicked on this page.
    fn parts(&self) -> Vec<(Id, D2D_RECT_F)> {
        let mut v = vec![];
        match self.page {
            Page::Install => v.extend([(Id::Auto, rect(24.0, 246.0, W - 48.0, 40.0)), (Id::Desk, rect(24.0, 288.0, W - 48.0, 40.0))]),
            Page::Remove => v.push((Id::All, rect(24.0, 267.0, W - 48.0, 40.0))),
            _ => {}
        }
        if self.page != Page::Busy {
            v.push((Id::Main, rect(24.0, 344.0, W - 48.0, 44.0)));
            v.push((Id::Close, rect(W - 44.0, 10.0, 32.0, 32.0)));
        }
        v
    }

    fn at(&self, x: f32, y: f32) -> Option<Id> {
        self.parts().iter().find(|p| x >= p.1.left && x < p.1.right && y >= p.1.top && y < p.1.bottom).map(|p| p.0)
    }

    fn click(&mut self, id: Id) {
        match id {
            Id::Auto => self.auto = !self.auto,
            Id::Desk => self.desk = !self.desk,
            Id::All => self.all = !self.all,
            Id::Close => self.close(),
            Id::Main => match self.page {
                Page::Installed | Page::Removed => self.close(),
                Page::Busy => {}
                _ => self.go(),
            },
        }
        self.wake();
    }

    fn close(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    /// The work itself, on a thread of its own so the window stays alive.
    fn go(&mut self) {
        self.page = Page::Busy;
        (self.progress, self.bar, self.focus, self.hot) = (0.0, 0.0, None, None);
        let (h, removing, all) = (self.hwnd.0 as isize, self.removing, self.all);
        let wish = work::Wish { autostart: self.auto, desktop: self.desk, open: true, updated: false };
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let post = |m: u32, w: usize| {
                let _ = PostMessageW(Some(HWND(h as *mut _)), m, WPARAM(w), LPARAM(0));
            };
            let t = Instant::now();
            let step = |p: f32| post(STEP, (p * 1000.0) as usize);
            let r = if removing { work::remove(all, &step) } else { work::install(wish, &step) };
            // Long enough to see that something happened.
            std::thread::sleep(std::time::Duration::from_millis(900).saturating_sub(t.elapsed()));
            *RESULT.lock().unwrap() = Some(r);
            post(END, 0);
        });
    }

    fn wake(&mut self) {
        if !self.moving {
            self.last = Instant::now();
            self.moving = true;
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Moves everything on by the time that has passed. False once all of it rests.
    fn move_on(&mut self) -> bool {
        let d = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        let mut calm = true;
        let mut go = |v: &mut f32, to: f32, speed: f32| {
            *v += (to - *v) * (1.0 - (-speed * d).exp());
            if (*v - to).abs() < 0.002 {
                *v = to;
            } else {
                calm = false;
            }
        };
        go(&mut self.drop, if self.page == Page::Removed { 0.0 } else { 1.0 }, 9.0);
        go(&mut self.bar, self.progress, 10.0);
        go(&mut self.knobs[0], self.auto as u8 as f32, 20.0);
        go(&mut self.knobs[1], self.desk as u8 as f32, 20.0);
        go(&mut self.knobs[2], self.all as u8 as f32, 20.0);
        !calm
    }

    /// Drawn by the processor and handed over like any classic window: it looks the same with every
    /// graphics card, on a remote desktop and in a virtual machine.
    unsafe fn target(&mut self) -> Result<ID2D1DCRenderTarget> {
        if let Some(r) = &self.rt {
            return Ok(r.clone());
        }
        let dpi = GetDpiForWindow(self.hwnd) as f32;
        let r = self.d2.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: dpi,
            dpiY: dpi,
            ..Default::default()
        })?;
        r.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        self.icon = self.load_icon(&r, (48.0 * dpi / 96.0) as i32).ok();
        self.rt = Some(r.clone());
        Ok(r)
    }

    unsafe fn load_icon(&self, r: &ID2D1RenderTarget, size: i32) -> Result<ID2D1Bitmap> {
        let h = LoadImageW(Some(GetModuleHandleW(None)?.into()), PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)?;
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let b = f.CreateBitmapFromHICON(HICON(h.0));
        let _ = DestroyIcon(HICON(h.0));
        let c = f.CreateFormatConverter()?;
        c.Initialize(&b?, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        r.CreateBitmapFromWicBitmap(&c, None)
    }

    unsafe fn write(&self, r: &ID2D1RenderTarget, s: &str, at: D2D_RECT_F, size: f32, bold: bool, side: Side, colour: D2D1_COLOR_F) -> Result<()> {
        let icon = s.chars().all(|c| ('\u{E000}'..'\u{F8FF}').contains(&c));
        let f = self.dw.CreateTextFormat(if icon { self.icons } else { self.face }, None, if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL }, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
        f.SetTextAlignment(match side { Side::Left => DWRITE_TEXT_ALIGNMENT_LEADING, Side::Mid => DWRITE_TEXT_ALIGNMENT_CENTER })?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        let b = r.CreateSolidColorBrush(&colour, None)?;
        let w: Vec<u16> = s.encode_utf16().collect();
        r.DrawText(&w, &f, &at, &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        Ok(())
    }

    unsafe fn fill(&self, r: &ID2D1RenderTarget, at: D2D_RECT_F, radius: f32, colour: D2D1_COLOR_F) -> Result<()> {
        let b = r.CreateSolidColorBrush(&colour, None)?;
        r.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: at, radiusX: radius, radiusY: radius }, &b);
        Ok(())
    }

    /// The black shape that hangs from the top edge.
    unsafe fn notch(&self, r: &ID2D1RenderTarget, w: f32, h: f32) -> Result<()> {
        let (l, x, ear, low) = ((W - w) / 2.0, (W + w) / 2.0, 11.0f32.min(h / 2.0), 24.0f32.min(h / 2.0));
        let g = self.d2.CreatePathGeometry()?;
        let s = g.Open()?;
        let arc = |x: f32, y: f32, r: f32, dir| D2D1_ARC_SEGMENT { point: pt(x, y), size: D2D_SIZE_F { width: r, height: r }, rotationAngle: 0.0, sweepDirection: dir, arcSize: D2D1_ARC_SIZE_SMALL };
        s.BeginFigure(pt(l - ear, 0.0), D2D1_FIGURE_BEGIN_FILLED);
        s.AddArc(&arc(l, ear, ear, D2D1_SWEEP_DIRECTION_CLOCKWISE));
        s.AddLine(pt(l, h - low));
        s.AddArc(&arc(l + low, h, low, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE));
        s.AddLine(pt(x - low, h));
        s.AddArc(&arc(x, h - low, low, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE));
        s.AddLine(pt(x, ear));
        s.AddArc(&arc(x + ear, 0.0, ear, D2D1_SWEEP_DIRECTION_CLOCKWISE));
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
        s.Close()?;
        let b = r.CreateSolidColorBrush(&rgb(0, 1.0), None)?;
        r.FillGeometry(&g, &b, None);
        Ok(())
    }

    unsafe fn sky(&self, r: &ID2D1RenderTarget) -> Result<()> {
        let stops = [(0.0, 0x10204f), (0.5, 0x2a5bd7), (1.0, 0x8a5cf0)].map(|(p, c)| D2D1_GRADIENT_STOP { position: p, color: rgb(c, 1.0) });
        let s = r.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
        let b = r.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(0.0, 0.0), endPoint: pt(W, SKY * 1.3) }, None, &s)?;
        r.FillRectangle(&rect(0.0, 0.0, W, SKY), &b);
        Ok(())
    }

    unsafe fn toggle(&self, r: &ID2D1RenderTarget, id: Id, at: D2D_RECT_F, label: &str, on: f32) -> Result<()> {
        self.fill(r, at, 12.0, rgb(WHITE, if self.hot == Some(id) { 0.11 } else { 0.07 }))?;
        self.write(r, label, rect(at.left + 16.0, at.top, 300.0, at.bottom - at.top), 13.5, false, Side::Left, rgb(WHITE, 1.0))?;
        let (x, y) = (at.right - 54.0, at.top + 9.0);
        self.fill(r, rect(x, y, 38.0, 22.0), 11.0, rgb(WHITE, 0.2))?;
        self.fill(r, rect(x, y, 38.0, 22.0), 11.0, rgb(if id == Id::All { RED } else { BLUE }, on))?;
        self.fill(r, rect(x + 2.0 + 16.0 * on, y + 2.0, 18.0, 18.0), 9.0, rgb(WHITE, 1.0))
    }

    unsafe fn draw(&mut self, dc: HDC) -> Result<()> {
        self.moving = self.move_on();
        let r = self.target()?;
        let mut c = RECT::default();
        GetClientRect(self.hwnd, &mut c)?;
        r.BindDC(dc, &c)?;
        let r: ID2D1RenderTarget = r.cast()?;
        r.BeginDraw();
        r.Clear(Some(&rgb(0x141416, 1.0)));
        let drawn = self.paint(&r);
        if r.EndDraw(None, None).is_err() || drawn.is_err() {
            // Begin anew the next time.
            (self.rt, self.icon) = (None, None);
            return drawn;
        }
        Ok(())
    }

    unsafe fn paint(&self, r: &ID2D1RenderTarget) -> Result<()> {
        self.sky(r)?;
        let (nw, nh) = (236.0, 100.0);
        let (w, h) = (nw * (0.72 + 0.28 * self.drop), nh * self.drop);
        if h > 0.5 {
            self.notch(r, w, h)?;
            let a = ((self.drop - 0.55) / 0.45).clamp(0.0, 1.0);
            let (x, y) = ((W - nw) / 2.0 + 26.0, h - nh + 26.0);
            if let Some(i) = &self.icon {
                r.DrawBitmap(i, Some(&rect(x, y, 48.0, 48.0)), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
            self.write(r, "Notch", rect(x + 64.0, y, 130.0, 26.0), 18.0, true, Side::Left, rgb(WHITE, a))?;
            match &self.page {
                Page::Busy => {
                    self.fill(r, rect(x + 64.0, y + 34.0, 118.0, 5.0), 2.5, rgb(WHITE, 0.2 * a))?;
                    self.fill(r, rect(x + 64.0, y + 34.0, (118.0 * self.bar).max(5.0), 5.0), 2.5, rgb(if self.removing { RED } else { BLUE }, a))?;
                }
                Page::Installed => self.write(r, "Installed", rect(x + 64.0, y + 24.0, 130.0, 22.0), 13.0, true, Side::Left, rgb(GREEN, a))?,
                _ => self.write(r, &format!("Version {}", work::VERSION), rect(x + 64.0, y + 24.0, 130.0, 22.0), 13.0, false, Side::Left, rgb(DIM, a))?,
            }
        }
        let (title, sub): (&str, String) = match &self.page {
            Page::Install => ("Rest the mouse at the top of the screen", "and the notch comes down over any app".into()),
            Page::Remove => ("Remove Notch from this PC?", "Its connections to Claude Code and other agents go too".into()),
            Page::Busy if self.removing => ("Removing", "One moment".into()),
            Page::Busy => (if self.update { "Updating" } else { "Installing" }, "One moment".into()),
            Page::Installed => ("Notch is ready", "Rest the mouse at the top centre of the screen to bring it down. Right-click any text in it to copy it. Speech to text downloads its model the first time you use it.".into()),
            Page::Removed => ("Notch is gone", if self.all { "Your notes and settings were deleted too".into() } else { "Your notes and settings are still there, in case you come back".into() }),
            Page::Failed(e) => ("That didn't work", e.clone()),
        };
        self.write(r, title, rect(20.0, 184.0, W - 40.0, 28.0), 17.0, true, Side::Mid, rgb(WHITE, 1.0))?;
        let long = matches!(self.page, Page::Installed | Page::Failed(_));
        self.write(r, &sub, if long { rect(40.0, 216.0, W - 80.0, 84.0) } else { rect(20.0, 210.0, W - 40.0, 22.0) }, 13.0, false, Side::Mid, rgb(DIM, 1.0))?;
        for (id, at) in self.parts() {
            match id {
                Id::Auto => self.toggle(r, id, at, "Start with Windows", self.knobs[0])?,
                Id::Desk => self.toggle(r, id, at, "Shortcut on the desktop", self.knobs[1])?,
                Id::All => self.toggle(r, id, at, "Also delete my notes, tasks and settings", self.knobs[2])?,
                Id::Main => {
                    let red = self.page == Page::Remove;
                    self.fill(r, at, 14.0, rgb(if red { RED } else { BLUE }, 1.0))?;
                    let shade = if self.down == Some(id) { rgb(0, 0.18) } else if self.hot == Some(id) { rgb(WHITE, 0.12) } else { rgb(0, 0.0) };
                    self.fill(r, at, 14.0, shade)?;
                    let say = match &self.page {
                        Page::Install if self.update => "Update",
                        Page::Install => "Install",
                        Page::Remove => "Remove",
                        Page::Failed(_) => "Try again",
                        Page::Removed => "Close",
                        _ => "Done",
                    };
                    self.write(r, say, at, 15.0, true, Side::Mid, rgb(WHITE, 1.0))?;
                }
                Id::Close => {
                    self.fill(r, at, 16.0, rgb(0, if self.hot == Some(id) { 0.5 } else { 0.25 }))?;
                    self.write(r, "\u{E711}", at, 11.0, false, Side::Mid, rgb(WHITE, 1.0))?;
                }
            }
            if self.focus == Some(id) {
                let b = r.CreateSolidColorBrush(&rgb(WHITE, 0.9), None)?;
                let o = rect(at.left - 2.5, at.top - 2.5, at.right - at.left + 5.0, at.bottom - at.top + 5.0);
                r.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: o, radiusX: 15.0, radiusY: 15.0 }, &b, 1.5, None);
            }
        }
        if self.page == Page::Install {
            let s = format!("For your account only, no administrator needed. {:.0} MB", (work::size() as f32 / 1048576.0).ceil());
            self.write(r, &s, rect(20.0, 397.0, W - 40.0, 20.0), 11.5, false, Side::Mid, rgb(DIM, 0.8))?;
        }
        Ok(())
    }

    fn key(&mut self, k: VIRTUAL_KEY) {
        let v: Vec<Id> = self.parts().iter().map(|p| p.0).filter(|i| *i != Id::Close).collect();
        let now = self.focus.and_then(|f| v.iter().position(|i| *i == f));
        match k {
            VK_ESCAPE if self.page != Page::Busy => self.close(),
            VK_RETURN if self.page != Page::Busy => self.click(Id::Main),
            VK_SPACE => {
                if let Some(f) = self.focus {
                    self.click(f);
                }
            }
            VK_TAB | VK_DOWN | VK_UP if !v.is_empty() => {
                let back = k == VK_UP || (k == VK_TAB && unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0);
                let n = v.len();
                self.focus = Some(v[match now {
                    None if back => n - 1,
                    None => 0,
                    Some(i) => (i + if back { n - 1 } else { 1 }) % n,
                }]);
            }
            _ => return,
        }
        self.wake();
    }
}

#[cfg(feature = "dev")]
thread_local!(static DRAWN: std::cell::Cell<(u32, i32)> = const { std::cell::Cell::new((0, 0)) });

#[cfg(feature = "dev")]
impl Ui {
    /// The window as a file, also while the screen is locked and nothing can be photographed.
    unsafe fn picture(&mut self) -> Result<()> {
        let s = GetDpiForWindow(self.hwnd) as f32 / 96.0;
        let (w, h) = ((W * s) as u32, (H * s) as u32);
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let b = f.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let p = D2D1_RENDER_TARGET_PROPERTIES { dpiX: 96.0 * s, dpiY: 96.0 * s, ..Default::default() };
        let r = self.d2.CreateWicBitmapRenderTarget(&b, &p)?;
        r.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let icon = self.icon.take();
        self.icon = self.load_icon(&r, (48.0 * s) as i32).ok();
        r.BeginDraw();
        r.Clear(Some(&rgb(0x141416, 1.0)));
        let ok = self.paint(&r);
        r.EndDraw(None, None)?;
        self.icon = icon;
        ok?;
        let mut px = vec![0u8; (w * h * 4) as usize];
        b.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        let mut out = [w.to_le_bytes(), h.to_le_bytes()].concat();
        out.extend(px);
        let _ = std::fs::write(std::env::var("NOTCH_SETUP_PICTURE").unwrap_or_default(), out);
        Ok(())
    }
}

fn with<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.try_borrow_mut().ok().and_then(|mut u| u.as_mut().map(f)))
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let scale = || GetDpiForWindow(h) as f32 / 96.0;
    let spot = || ((l.0 & 0xffff) as i16 as f32 / scale(), (l.0 >> 16 & 0xffff) as i16 as f32 / scale());
    match m {
        WM_PAINT => {
            let mut p = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut p);
            let more = with(|u| {
                let _r = u.draw(dc);
                #[cfg(feature = "dev")]
                DRAWN.with(|d| d.set((d.get().0 + 1, _r.err().map_or(0, |e| e.code().0))));
                u.moving
            });
            let _ = EndPaint(h, &p);
            if more == Some(true) {
                // No faster than the screen.
                let _ = DwmFlush();
                let _ = InvalidateRect(Some(h), None, false);
            }
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => {
            let (x, y) = spot();
            with(|u| {
                let hot = u.at(x, y);
                if hot != u.hot {
                    u.hot = hot;
                    u.wake();
                }
            });
            let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut t);
        }
        WM_MOUSELEAVE => {
            with(|u| {
                u.hot = None;
                u.wake();
            });
        }
        WM_LBUTTONDOWN => {
            let (x, y) = spot();
            let free = with(|u| {
                (u.down, u.focus) = (u.at(x, y), None);
                u.wake();
                u.down.is_none()
            });
            if free == Some(true) {
                // The empty parts move the window.
                let _ = ReleaseCapture();
                SendMessageW(h, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
            } else {
                SetCapture(h);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = spot();
            let _ = ReleaseCapture();
            with(|u| {
                let was = u.down.take();
                if was.is_some() && was == u.at(x, y) {
                    u.click(was.unwrap());
                }
                u.wake();
            });
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            with(|u| u.key(VIRTUAL_KEY(w.0 as u16)));
            return LRESULT(0);
        }
        STEP => {
            with(|u| {
                u.progress = w.0 as f32 / 1000.0;
                u.wake();
            });
        }
        END => {
            let r = RESULT.lock().unwrap().take();
            with(|u| {
                u.page = match r {
                    Some(Ok(())) if u.removing => Page::Removed,
                    Some(Ok(())) => Page::Installed,
                    Some(Err(e)) => Page::Failed(e),
                    None => return,
                };
                u.wake();
            });
        }
        WM_DPICHANGED => {
            let r = &*(l.0 as *const RECT);
            let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            with(|u| {
                (u.rt, u.icon) = (None, None);
                u.wake();
            });
        }
        WM_CLOSE => {
            // Half an installation helps nobody: it only takes a second or two.
            if with(|u| u.page == Page::Busy) == Some(true) {
                return LRESULT(0);
            }
        }
        WM_DESTROY => PostQuitMessage(0),
        #[cfg(feature = "dev")]
        0x8064 => return LRESULT(DRAWN.with(|d| if w.0 == 0 { d.get().0 as isize } else { d.get().1 as isize })),
        #[cfg(feature = "dev")]
        0x8065 => return LRESULT(with(|u| u.picture().map_or_else(|e| e.code().0 as isize, |_| 1)).unwrap_or(0)),
        // What a test wants to know: which page is shown.
        #[cfg(feature = "dev")]
        0x8063 => return LRESULT(with(|u| match u.page { Page::Install => 1, Page::Remove => 2, Page::Busy => 3, Page::Installed => 4, Page::Removed => 5, Page::Failed(_) => 6 }).unwrap_or(0)),
        _ => {}
    }
    DefWindowProcW(h, m, w, l)
}

fn message(s: &str) {
    let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(None, PCWSTR(w.as_ptr()), w!("Notch Setup"), MB_OK | MB_ICONINFORMATION);
    }
}

fn window(removing: bool) -> Result<()> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = if cfg!(feature = "dev") { w!("NotchSetupTest") } else { w!("NotchSetup") };
        // Started twice: the first window comes forward.
        if let Ok(h) = FindWindowW(class, None) {
            let _ = SetForegroundWindow(h);
            return Ok(());
        }
        let icon = LoadIconW(Some(inst), PCWSTR(1 as *const u16)).unwrap_or_default();
        RegisterClassExW(&WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, style: CS_DROPSHADOW, lpfnWndProc: Some(proc), hInstance: inst, hIcon: icon, hIconSm: icon, hCursor: LoadCursorW(None, IDC_ARROW)?, lpszClassName: class, ..Default::default() });
        // On the screen the pointer is on.
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let mon = MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY);
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut i);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let s = dx as f32 / 96.0;
        let (w, h) = ((W * s) as i32, (H * s) as i32);
        let a = i.rcWork;
        let title = if removing { w!("Remove Notch") } else { w!("Notch Setup") };
        let hwnd = CreateWindowExW(WS_EX_APPWINDOW, class, title, WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX, (a.left + a.right - w) / 2, (a.top + a.bottom - h) / 2, w, h, None, None, Some(inst), None)?;
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
        let ui = Ui::new(hwnd, removing)?;
        UI.with(|u| *u.borrow_mut() = Some(ui));
        if cfg!(feature = "dev") {
            // Tests run behind whatever somebody is doing.
            let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        UI.with(|u| *u.borrow_mut() = None);
        Ok(())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x.eq_ignore_ascii_case(a));
    let (quiet, removing) = (has("--quiet") || has("/S"), has("--remove"));
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    if removing && work::from_outside(&args) {
        return;
    }
    if !removing && work::too_old() {
        if !quiet {
            message("Notch needs Windows 10 version 1809 or newer.");
        }
        std::process::exit(2);
    }
    if quiet {
        let old = work::autostart();
        let wish = work::Wish { autostart: !has("--no-autostart") && old.unwrap_or(true), desktop: !has("--no-desktop") && (old.is_none() || work::on_desktop()), open: !has("--no-open"), updated: has("--updated") };
        let r = if removing { work::remove(has("--everything"), &|_| ()) } else { work::install(wish, &|_| ()) };
        if removing {
            work::last_words();
        }
        std::process::exit(r.is_err() as i32);
    }
    if let Err(e) = window(removing) {
        message(&format!("The window couldn't be opened: {}", e.message()));
    }
    if removing {
        work::last_words();
    }
}
