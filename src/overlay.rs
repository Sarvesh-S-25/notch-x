//! Full-screen tools: area screenshot, text from the screen, colour picker, area to record.
//! Each runs in its own short-lived process.

use crate::gfx::{Canvas, Img};
use crate::text::{st, Text, BOLD, SEMI};
use crate::util::{self, Say};
use crate::{img, tools};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForMonitor;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Snip,
    Ocr,
    Pick,
    Record,
}

/// A bitmap that GDI and our own renderer can both draw on.
pub struct Dib {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pub px: *mut u32,
    pub w: i32,
    /// Rows in use, from the top.
    pub h: i32,
    /// Rows there is room for.
    pub cap: i32,
}

impl Dib {
    pub fn new(w: i32, h: i32) -> Result<Dib> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let mut px = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut px, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            let old = SelectObject(dc, bmp.into());
            Ok(Dib { dc, bmp, old, px: px as *mut u32, w, h, cap: h })
        }
    }
    pub fn data(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.px, (self.w * self.h) as usize) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub fn monitor_at_cursor() -> (RECT, f32) {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let m = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut i);
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(m, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (i.rcMonitor, x as f32 / 96.0)
    }
}

pub fn grab(r: RECT) -> Result<Dib> {
    // Tests hand in a known picture instead of whatever is on the screen.
    #[cfg(feature = "dev")]
    if let Some(p) = std::env::var_os("NOTCH_SCREEN") {
        let i = crate::img::load(&p.to_string_lossy(), crate::img::Fit::Full)?;
        let mut d = Dib::new(i.w, i.h)?;
        d.data().copy_from_slice(&i.px);
        return Ok(d);
    }
    unsafe {
        let mut d = Dib::new(r.right - r.left, r.bottom - r.top)?;
        let screen = GetDC(None);
        let ok = BitBlt(d.dc, 0, 0, d.w, d.h, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT);
        ReleaseDC(None, screen);
        ok?;
        let _ = GdiFlush();
        d.data().iter_mut().for_each(|p| *p |= 0xff00_0000);
        Ok(d)
    }
}

/// Visible windows front to back, so a click without a drag takes the one under the pointer.
fn windows(mon: RECT) -> Vec<RECT> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let v = &mut *(l.0 as *mut Vec<RECT>);
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && cloaked == 0 && ex & WS_EX_TRANSPARENT.0 == 0 {
            let mut r = RECT::default();
            if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32).is_ok() && r.right - r.left > 40 && r.bottom - r.top > 30 {
                v.push(r);
            }
        }
        true.into()
    }
    let mut v: Vec<RECT> = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v.iter().map(|r| RECT { left: r.left.max(mon.left) - mon.left, top: r.top.max(mon.top) - mon.top, right: r.right.min(mon.right) - mon.left, bottom: r.bottom.min(mon.bottom) - mon.top }).filter(|r| r.right > r.left && r.bottom > r.top).collect()
}

struct Ov {
    mode: Mode,
    shot: Dib,
    back: Dib,
    s: f32,
    wins: Vec<RECT>,
    text: Text,
    mouse: (i32, i32),
    from: Option<(i32, i32)>,
    sel: Option<RECT>,
    dirty: RECT,
    done: Option<RECT>,
    shown: bool,
}

fn union(a: RECT, b: RECT) -> RECT {
    if a.right <= a.left {
        return b;
    }
    if b.right <= b.left {
        return a;
    }
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

impl Ov {
    fn target(&self) -> Option<RECT> {
        if let Some((x, y)) = self.from {
            let (mx, my) = self.mouse;
            let r = RECT { left: x.min(mx), top: y.min(my), right: x.max(mx) + 1, bottom: y.max(my) + 1 };
            if r.right - r.left > 6 || r.bottom - r.top > 6 {
                return Some(r);
            }
        }
        let (x, y) = self.mouse;
        self.wins.iter().find(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom).copied()
    }

    fn colour(&self) -> u32 {
        let (x, y) = (self.mouse.0.clamp(0, self.shot.w - 1), self.mouse.1.clamp(0, self.shot.h - 1));
        unsafe { *self.shot.px.add((y * self.shot.w + x) as usize) }
    }

    /// Repaints what the last frame touched and what this one will.
    fn paint(&mut self, hwnd: HWND, all: bool) {
        let s = self.s;
        let (w, h) = (self.shot.w, self.shot.h);
        let old_sel = self.sel;
        self.sel = if self.mode == Mode::Pick { None } else { self.target() };
        let m = (60.0 * s) as i32;
        let grow = |r: Option<RECT>| r.map_or(RECT::default(), |r| RECT { left: r.left - m, top: r.top - m, right: r.right + m, bottom: r.bottom + m });
        let lens = (190.0 * s) as i32;
        let now = if self.mode == Mode::Pick { RECT { left: self.mouse.0 - lens, top: self.mouse.1 - lens, right: self.mouse.0 + lens, bottom: self.mouse.1 + lens } } else { grow(self.sel) };
        let mut d = union(self.dirty, union(now, grow(old_sel)));
        self.dirty = now;
        if all {
            d = RECT { left: 0, top: 0, right: w, bottom: h };
        }
        let d = RECT { left: d.left.max(0), top: d.top.max(0), right: d.right.min(w), bottom: d.bottom.min(h) };
        if d.right <= d.left || d.bottom <= d.top {
            return;
        }
        let dim = self.mode != Mode::Pick;
        let sel = self.sel.unwrap_or_default();
        for y in d.top..d.bottom {
            let i = (y * w) as usize;
            let src = unsafe { std::slice::from_raw_parts(self.shot.px.add(i), w as usize) };
            let dst = unsafe { std::slice::from_raw_parts_mut(self.back.px.add(i), w as usize) };
            let (a, b) = if y >= sel.top && y < sel.bottom { (sel.left.clamp(d.left, d.right) as usize, sel.right.clamp(d.left, d.right) as usize) } else { (d.left as usize, d.left as usize) };
            let (l, r) = (d.left as usize, d.right as usize);
            if dim {
                let f = |d: &mut [u32], s: &[u32]| d.iter_mut().zip(s).for_each(|(d, s)| *d = 0xff000000 | (((s >> 1) & 0x7f7f7f) + ((s >> 4) & 0x0f0f0f)));
                f(&mut dst[l..a.max(l)], &src[l..a.max(l)]);
                dst[a..b].copy_from_slice(&src[a..b]);
                f(&mut dst[b..r], &src[b..r]);
            } else {
                dst[l..r].copy_from_slice(&src[l..r]);
            }
        }
        let mut cv = Canvas::new(self.back.px, w, h, s);
        cv.clip = [d.left, d.top, d.right, d.bottom];
        if self.mode == Mode::Pick {
            self.lens(&mut cv);
        } else {
            self.marks(&mut cv);
        }
        unsafe {
            let dc = GetDC(Some(hwnd));
            let _ = BitBlt(dc, d.left, d.top, d.right - d.left, d.bottom - d.top, Some(self.back.dc), d.left, d.top, SRCCOPY);
            ReleaseDC(Some(hwnd), dc);
        }
    }

    fn marks(&self, cv: &mut Canvas) {
        let s = self.s;
        if let Some(r) = self.sel {
            let (x, y, w, h) = (r.left as f32 / s, r.top as f32 / s, (r.right - r.left) as f32 / s, (r.bottom - r.top) as f32 / s);
            cv.stroke(x - 1.5, y - 1.5, w + 3.0, h + 3.0, 2.0, 1.5, 0xffffffff);
            let label = format!("{} × {}", r.right - r.left, r.bottom - r.top);
            let tw = self.text.size(cv, &label, st(12.0, SEMI)).0 + 18.0;
            let ly = if y > 34.0 { y - 32.0 } else { y + 8.0 };
            let lx = x.min(self.shot.w as f32 / s - tw - 6.0).max(6.0);
            cv.rrect(lx, ly, tw, 24.0, 12.0, 0xf0101012);
            self.text.mid(cv, &label, lx + tw / 2.0, ly + 12.0, st(12.0, SEMI).tnum(), 0xffffffff);
        }
        let tip = match self.mode {
            Mode::Ocr => "Drag over the text to copy it",
            Mode::Record => "Drag over the area to record, or press Enter for the whole screen",
            _ => "Drag over an area, click a window, or press Enter for the whole screen",
        };
        let w = self.shot.w as f32 / s;
        let tw = self.text.size(cv, tip, st(13.0, SEMI)).0 + 36.0;
        cv.rrect((w - tw) / 2.0, 22.0, tw, 34.0, 17.0, 0xf0101012);
        self.text.mid(cv, tip, w / 2.0, 39.0, st(13.0, SEMI), 0xffffffff);
    }

    fn lens(&self, cv: &mut Canvas) {
        let s = self.s;
        let (mx, my) = (self.mouse.0 as f32 / s, self.mouse.1 as f32 / s);
        let (sw, sh) = (self.shot.w as f32 / s, self.shot.h as f32 / s);
        const N: i32 = 13;
        let cell = 9.0;
        let size = N as f32 * cell;
        let x = if mx + 24.0 + size + 8.0 > sw { mx - 24.0 - size } else { mx + 24.0 };
        let y = if my + 24.0 + size + 50.0 > sh { my - 24.0 - size - 40.0 } else { my + 24.0 };
        cv.rrect(x - 5.0, y - 5.0, size + 10.0, size + 46.0, 14.0, 0xff101012);
        for j in 0..N {
            for i in 0..N {
                let (px, py) = (self.mouse.0 + i - N / 2, self.mouse.1 + j - N / 2);
                let c = if px >= 0 && py >= 0 && px < self.shot.w && py < self.shot.h { unsafe { *self.shot.px.add((py * self.shot.w + px) as usize) } } else { 0xff000000 };
                cv.rrect(x + i as f32 * cell, y + j as f32 * cell, cell, cell, 0.0, c);
            }
        }
        let c = x + (N / 2) as f32 * cell;
        let r = y + (N / 2) as f32 * cell;
        cv.stroke(c - 2.0, r - 2.0, cell + 4.0, cell + 4.0, 3.0, 2.0, 0xff000000);
        cv.stroke(c - 1.0, r - 1.0, cell + 2.0, cell + 2.0, 2.0, 1.2, 0xffffffff);
        let col = self.colour();
        cv.rrect(x + 4.0, y + size + 11.0, 20.0, 20.0, 6.0, col);
        cv.stroke(x + 4.0, y + size + 11.0, 20.0, 20.0, 6.0, 1.0, 0x40ffffff);
        self.text.left(cv, &tools::hex(col), x + 32.0, y + size + 21.0, st(14.0, BOLD).tnum(), 0xffffffff);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Ov;
    if p.is_null() {
        return DefWindowProcW(h, m, w, l);
    }
    let o = &mut *p;
    let at = |l: LPARAM| ((l.0 & 0xffff) as i16 as i32, ((l.0 >> 16) & 0xffff) as i16 as i32);
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(h, &mut ps);
            let _ = EndPaint(h, &ps);
            o.paint(h, true);
        }
        #[cfg(feature = "dev")]
        WM_APP => save_dib(&mut o.back),
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(None, IDC_CROSS).ok());
            return LRESULT(1);
        }
        WM_MOUSEMOVE => {
            o.mouse = at(l);
            // Several moves can queue up behind one repaint; only the newest matters.
            let mut q = MSG::default();
            while PeekMessageW(&mut q, Some(h), WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE).as_bool() {
                o.mouse = at(q.lParam);
            }
            if o.shown {
                o.paint(h, false);
            }
        }
        WM_LBUTTONDOWN => {
            o.mouse = at(l);
            o.from = Some(o.mouse);
            SetCapture(h);
        }
        WM_LBUTTONUP if o.from.is_some() => {
            o.mouse = at(l);
            let _ = ReleaseCapture();
            o.done = if o.mode == Mode::Pick { Some(RECT::default()) } else { o.target() };
            if o.done.is_some() {
                PostQuitMessage(0);
            }
            o.from = None;
        }
        WM_RBUTTONDOWN => PostQuitMessage(1),
        WM_KEYDOWN => match VIRTUAL_KEY(w.0 as u16) {
            VK_ESCAPE => PostQuitMessage(1),
            VK_RETURN | VK_SPACE => {
                o.done = Some(RECT { left: 0, top: 0, right: o.shot.w, bottom: o.shot.h });
                PostQuitMessage(0);
            }
            k @ (VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) => {
                // Pixel-exact picking from the keyboard.
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let (dx, dy) = match k {
                    VK_LEFT => (-1, 0),
                    VK_RIGHT => (1, 0),
                    VK_UP => (0, -1),
                    _ => (0, 1),
                };
                let _ = SetCursorPos(p.x + dx, p.y + dy);
            }
            _ => {}
        },
        WM_KILLFOCUS if o.shown && o.from.is_none() && o.done.is_none() => PostQuitMessage(1),
        _ => return DefWindowProcW(h, m, w, l),
    }
    LRESULT(0)
}

pub fn popup(class: PCWSTR, wp: WNDPROC, ex: WINDOW_EX_STYLE, r: RECT) -> Result<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let wc = WNDCLASSW { lpfnWndProc: wp, hInstance: inst.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() };
        RegisterClassW(&wc);
        CreateWindowExW(ex | WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, w!("Notch"), WS_POPUP, r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(inst.into()), None)
    }
}

#[cfg(feature = "dev")]
pub fn save_dib(d: &mut Dib) {
    let i = Img { w: d.w, h: d.h, px: d.data().to_vec() };
    let _ = crate::img::save(&std::env::var("NOTCH_LOOK").unwrap_or_default(), &i, "png", 1.0);
}

fn crop(d: &mut Dib, r: RECT) -> Img {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let stride = d.w;
    let px = d.data();
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in r.top..r.bottom {
        out.extend_from_slice(&px[(y * stride + r.left) as usize..(y * stride + r.right) as usize]);
    }
    Img { w, h, px: out }
}

pub fn run(mode: Mode) -> Result<()> {
    let (mon, s) = monitor_at_cursor();
    let shot = grab(mon)?;
    let back = Dib::new(shot.w, shot.h)?;
    let wins = windows(mon);
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    let mut o = Box::new(Ov { mode, shot, back, s, wins, text: Text::new()?, mouse: (p.x - mon.left, p.y - mon.top), from: None, sel: None, dirty: RECT::default(), done: None, shown: false });
    unsafe {
        let h = popup(w!("NotchOverlay"), Some(proc), WINDOW_EX_STYLE(0), mon)?;
        SetWindowLongPtrW(h, GWLP_USERDATA, &mut *o as *mut _ as isize);
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
        let _ = SetFocus(Some(h));
        o.shown = true;
        o.paint(h, true);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        let _ = DestroyWindow(h);
    }
    let Some(r) = o.done else { return Ok(()) };
    match mode {
        Mode::Pick => {
            let c = tools::hex(o.colour());
            if util::copy_text(None, &c, true) {
                util::say(Say::Colour, &c);
            } else {
                util::say(Say::Failed, &format!("{c}, but another app is holding the clipboard"));
            }
        }
        Mode::Record => {
            let area = RECT { left: r.left + mon.left, top: r.top + mon.top, right: r.right + mon.left, bottom: r.bottom + mon.top };
            drop(o);
            tools::record(area);
        }
        Mode::Snip => {
            let im = crop(&mut o.shot, r);
            drop(o);
            tools::keep_shot(im);
        }
        Mode::Ocr => {
            let im = crop(&mut o.shot, r);
            drop(o);
            match tools::ocr(im) {
                Ok(t) if !t.trim().is_empty() => {
                    if util::copy_text(None, &t, true) {
                        util::say(Say::Text, &t);
                    } else {
                        util::say(Say::Failed, "Another app is holding the clipboard. Try again");
                    }
                }
                Ok(_) => drop(util::say(Say::Failed, "No text found there")),
                Err(e) => drop(util::say(Say::Failed, &format!("Text recognition isn't available: {}", e.message()))),
            }
        }
    }
    Ok(())
}

pub fn full() -> Result<()> {
    let (mon, _) = monitor_at_cursor();
    let mut d = grab(mon)?;
    let (w, h) = (d.w, d.h);
    let im = crop(&mut d, RECT { left: 0, top: 0, right: w, bottom: h });
    drop(d);
    tools::keep_shot(im);
    Ok(())
}

/// Used by the draw tool's save button.
pub fn save_screen(mon: RECT) {
    if let Ok(mut d) = grab(mon) {
        let (w, h) = (d.w, d.h);
        tools::keep_shot(crop(&mut d, RECT { left: 0, top: 0, right: w, bottom: h }));
    }
    let _ = img::factory();
}
