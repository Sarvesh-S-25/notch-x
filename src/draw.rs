//! Drawing on top of the screen. Its own process, gone when you press Esc.

use crate::gfx::{with_a, Canvas, Color};
use crate::overlay::{monitor_at_cursor, popup, save_screen, Dib};
use crate::text::{st, Text, SEMI};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Pen,
    Marker,
    Arrow,
    Box,
}

const COLOURS: [Color; 6] = [0xffff3b30, 0xffff9f0a, 0xffffd60a, 0xff30d158, 0xff0a84ff, 0xffffffff];
const SIZES: [f32; 3] = [3.0, 6.0, 12.0];
const BAR_W: f32 = 566.0;
const BAR_H: f32 = 48.0;

struct Stroke {
    tool: Tool,
    c: Color,
    w: f32,
    pts: Vec<(f32, f32)>,
}

struct App {
    dib: Dib,
    /// Finished strokes, so the one being drawn can be redone each move without piling up.
    base: Vec<u32>,
    s: f32,
    mon: RECT,
    text: Text,
    strokes: Vec<Stroke>,
    now: Option<Stroke>,
    tool: Tool,
    c: usize,
    w: usize,
    bar: bool,
    prev: [i32; 4],
}

/// Nearly nothing, but enough for Windows to send us the mouse.
const EMPTY: u32 = 0x0100_0000;

fn bounds(k: &Stroke, s: f32, w: i32, h: i32) -> [i32; 4] {
    let m = k.w * 4.0 + 12.0;
    let f = |i: usize, z: bool| k.pts.iter().map(|p| if i == 0 { p.0 } else { p.1 }).fold(if z { f32::MAX } else { f32::MIN }, |a, b| if z { a.min(b) } else { a.max(b) });
    [(((f(0, true) - m) * s) as i32).clamp(0, w), (((f(1, true) - m) * s) as i32).clamp(0, h), (((f(0, false) + m) * s) as i32).clamp(0, w), (((f(1, false) + m) * s) as i32).clamp(0, h)]
}

fn ink(cv: &mut Canvas, k: &Stroke, c: Color) {
    let (a, b) = (k.pts[0], *k.pts.last().unwrap());
    match k.tool {
        Tool::Pen | Tool::Marker => {
            if k.pts.len() == 1 {
                cv.line(a.0, a.1, a.0 + 0.1, a.1, k.w, c);
            }
            // Curves through the midpoints: smooth lines from a jumpy mouse.
            let mid = |p: (f32, f32), q: (f32, f32)| ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
            let mut at = a;
            for i in 1..k.pts.len() {
                let (p, q) = (k.pts[i - 1], k.pts[i]);
                let to = if i + 1 == k.pts.len() { q } else { mid(p, q) };
                let n = (((to.0 - at.0).hypot(to.1 - at.1)) / 4.0).ceil().clamp(1.0, 16.0) as i32;
                let from = at;
                for j in 1..=n {
                    let t = j as f32 / n as f32;
                    let u = 1.0 - t;
                    let z = (u * u * from.0 + 2.0 * u * t * p.0 + t * t * to.0, u * u * from.1 + 2.0 * u * t * p.1 + t * t * to.1);
                    cv.line(at.0, at.1, z.0, z.1, k.w, c);
                    at = z;
                }
            }
        }
        Tool::Arrow => {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l = dx.hypot(dy).max(0.1);
            let (ux, uy) = (dx / l, dy / l);
            let h = (k.w * 3.0 + 8.0).min(l * 0.6);
            cv.line(a.0, a.1, b.0, b.1, k.w, c);
            for s in [-1.0, 1.0] {
                cv.line(b.0, b.1, b.0 - ux * h + s * uy * h * 0.62, b.1 - uy * h - s * ux * h * 0.62, k.w, c);
            }
        }
        Tool::Box => cv.stroke(a.0.min(b.0), a.1.min(b.1), (b.0 - a.0).abs().max(1.0), (b.1 - a.1).abs().max(1.0), k.w * 1.5, k.w, c),
    }
}

impl App {
    fn stroke_on(&self, px: *mut u32, k: &Stroke, clip: [i32; 4]) {
        let (w, h) = (self.dib.w, self.dib.h);
        if k.tool != Tool::Marker {
            let mut cv = Canvas::new(px, w, h, self.s);
            cv.clip = clip;
            ink(&mut cv, k, k.c);
            return;
        }
        // Paint the marker opaque on a scratch layer, then lay it down once at 40 %:
        // otherwise its overlapping segments would show as darker blobs.
        let (bw, bh) = (clip[2] - clip[0], clip[3] - clip[1]);
        if bw <= 0 || bh <= 0 {
            return;
        }
        let mut tmp = vec![0u32; (bw * bh) as usize];
        let mut cv = Canvas::new(tmp.as_mut_ptr(), bw, bh, self.s);
        cv.ox = -clip[0] as f32 / self.s;
        cv.oy = -clip[1] as f32 / self.s;
        ink(&mut cv, k, k.c | 0xff000000);
        let mask: Vec<u8> = tmp.iter().map(|p| ((p >> 24) as f32 * 0.4) as u8).collect();
        let mut cv = Canvas::new(px, w, h, self.s);
        cv.mask(&mask, bw, bh, clip[0], clip[1], k.c);
    }

    fn rebuild(&mut self) {
        self.base.fill(EMPTY);
        let p = self.base.as_mut_ptr();
        for k in &self.strokes {
            self.stroke_on(p, k, bounds(k, self.s, self.dib.w, self.dib.h));
        }
    }

    fn bar_rect(&self) -> (f32, f32) {
        ((self.dib.w as f32 / self.s - BAR_W) / 2.0, 16.0)
    }

    fn show(&mut self, hwnd: HWND, all: bool) {
        let (w, h) = (self.dib.w, self.dib.h);
        let now = self.now.as_ref().map_or([0; 4], |k| bounds(k, self.s, w, h));
        let mut d = if self.prev[2] <= self.prev[0] { now } else if now[2] <= now[0] { self.prev } else { [now[0].min(self.prev[0]), now[1].min(self.prev[1]), now[2].max(self.prev[2]), now[3].max(self.prev[3])] };
        self.prev = now;
        if all {
            d = [0, 0, w, h];
        }
        if d[2] <= d[0] || d[3] <= d[1] {
            return;
        }
        for y in d[1]..d[3] {
            let i = (y * w) as usize;
            let (a, b) = (i + d[0] as usize, i + d[2] as usize);
            unsafe { std::slice::from_raw_parts_mut(self.dib.px.add(a), b - a) }.copy_from_slice(&self.base[a..b]);
        }
        if let Some(k) = &self.now {
            self.stroke_on(self.dib.px, k, now);
        }
        if self.bar {
            let mut cv = Canvas::new(self.dib.px, w, h, self.s);
            cv.clip = d;
            self.draw_bar(&mut cv);
        }
        unsafe {
            let (size, src, dst) = (SIZE { cx: w, cy: h }, POINT::default(), POINT { x: self.mon.left, y: self.mon.top });
            let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
            let r = RECT { left: d[0], top: d[1], right: d[2], bottom: d[3] };
            let u = UPDATELAYEREDWINDOWINFO { cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32, pptDst: &dst, psize: &size, hdcSrc: self.dib.dc, pptSrc: &src, pblend: &bf, dwFlags: ULW_ALPHA, prcDirty: &r, ..Default::default() };
            let _ = UpdateLayeredWindowIndirect(hwnd, &u);
        }
    }

    fn draw_bar(&self, cv: &mut Canvas) {
        let (x, y) = self.bar_rect();
        cv.rrect(x, y, BAR_W, BAR_H, 24.0, 0xff101012);
        cv.stroke(x, y, BAR_W, BAR_H, 24.0, 1.0, 0x22ffffff);
        let cy = y + BAR_H / 2.0;
        for (i, (g, t)) in [('\u{ED63}', Tool::Pen), ('\u{E7E6}', Tool::Marker), ('\u{E8AD}', Tool::Arrow), ('\u{E739}', Tool::Box)].into_iter().enumerate() {
            let bx = x + 8.0 + i as f32 * 40.0;
            if self.tool == t {
                cv.rrect(bx, y + 6.0, 36.0, 36.0, 18.0, 0x2effffff);
            }
            if t == Tool::Arrow {
                cv.line(bx + 11.0, cy + 7.0, bx + 25.0, cy - 7.0, 2.0, 0xffffffff);
                cv.line(bx + 25.0, cy - 7.0, bx + 16.0, cy - 7.0, 2.0, 0xffffffff);
                cv.line(bx + 25.0, cy - 7.0, bx + 25.0, cy + 2.0, 2.0, 0xffffffff);
            } else {
                self.text.icon(cv, g, bx + 18.0, cy, 16.0, 0xffffffff);
            }
        }
        for (i, c) in COLOURS.iter().enumerate() {
            let bx = x + 186.0 + i as f32 * 30.0;
            if self.c == i {
                cv.stroke(bx - 12.0, cy - 12.0, 24.0, 24.0, 12.0, 2.0, 0xffffffff);
            }
            cv.rrect(bx - 8.0, cy - 8.0, 16.0, 16.0, 8.0, *c);
        }
        for (i, w) in SIZES.iter().enumerate() {
            let bx = x + 372.0 + i as f32 * 26.0;
            let r = 2.0 + w * 0.45;
            cv.rrect(bx - r, cy - r, r * 2.0, r * 2.0, r, if self.w == i { 0xffffffff } else { 0x66ffffff });
        }
        for (i, g) in ['\u{E7A7}', '\u{E74D}', '\u{E722}', '\u{E711}'].into_iter().enumerate() {
            self.text.icon(cv, g, x + 460.0 + i as f32 * 28.0, cy, 15.0, 0xddffffff);
        }
    }

    /// Returns true when the click belonged to the toolbar.
    fn click_bar(&mut self, hwnd: HWND, px: f32, py: f32) -> bool {
        let (x, y) = self.bar_rect();
        if !self.bar || px < x || px > x + BAR_W || py < y || py > y + BAR_H {
            return false;
        }
        let u = px - x;
        match u {
            u if u < 168.0 => self.tool = [Tool::Pen, Tool::Marker, Tool::Arrow, Tool::Box][(((u - 8.0) / 40.0) as usize).min(3)],
            u if u < 354.0 => self.c = (((u - 171.0) / 30.0).max(0.0) as usize).min(5),
            u if u < 440.0 => self.w = (((u - 359.0) / 26.0).max(0.0) as usize).min(2),
            u => match ((u - 446.0) / 28.0) as i32 {
                0 => self.undo(),
                1 => {
                    self.strokes.clear();
                    self.rebuild();
                }
                2 => self.save(hwnd),
                _ => unsafe { PostQuitMessage(0) },
            },
        }
        self.show(hwnd, true);
        true
    }

    fn undo(&mut self) {
        self.strokes.pop();
        self.rebuild();
    }

    fn save(&mut self, hwnd: HWND) {
        self.bar = false;
        self.show(hwnd, true);
        unsafe {
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        }
        save_screen(self.mon);
        self.bar = true;
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut App;
    if p.is_null() {
        return DefWindowProcW(h, m, w, l);
    }
    let a = &mut *p;
    let at = |l: LPARAM, s: f32| ((l.0 & 0xffff) as i16 as f32 / s, ((l.0 >> 16) & 0xffff) as i16 as f32 / s);
    match m {
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(None, IDC_CROSS).ok());
            return LRESULT(1);
        }
        WM_LBUTTONDOWN => {
            let p = at(l, a.s);
            if !a.click_bar(h, p.0, p.1) {
                let c = COLOURS[a.c];
                let w = SIZES[a.w] * if a.tool == Tool::Marker { 3.5 } else { 1.0 };
                a.now = Some(Stroke { tool: a.tool, c: with_a(c, 1.0), w, pts: vec![p] });
                SetCapture(h);
                a.show(h, false);
            }
        }
        WM_MOUSEMOVE if a.now.is_some() => {
            let add = |a: &mut App, p: (f32, f32)| {
                let k = a.now.as_mut().unwrap();
                match k.tool {
                    Tool::Arrow | Tool::Box => {
                        k.pts.truncate(1);
                        k.pts.push(p);
                    }
                    _ if k.pts.last().is_some_and(|q| (q.0 - p.0).hypot(q.1 - p.1) >= 1.0) => k.pts.push(p),
                    _ => {}
                }
            };
            add(a, at(l, a.s));
            let mut q = MSG::default();
            while PeekMessageW(&mut q, Some(h), WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE).as_bool() {
                add(a, at(q.lParam, a.s));
            }
            a.show(h, false);
        }
        WM_LBUTTONUP if a.now.is_some() => {
            let _ = ReleaseCapture();
            let k = a.now.take().unwrap();
            let b = bounds(&k, a.s, a.dib.w, a.dib.h);
            let p = a.base.as_mut_ptr();
            a.stroke_on(p, &k, b);
            a.strokes.push(k);
            a.show(h, false);
        }
        #[cfg(feature = "dev")]
        WM_APP => crate::overlay::save_dib(&mut a.dib),
        WM_RBUTTONDOWN => PostQuitMessage(0),
        WM_KEYDOWN => {
            match VIRTUAL_KEY(w.0 as u16) {
                VK_ESCAPE => PostQuitMessage(0),
                VK_Z => a.undo(),
                VK_C | VK_DELETE => {
                    a.strokes.clear();
                    a.rebuild();
                }
                VK_S => a.save(h),
                VK_P => a.tool = Tool::Pen,
                VK_H => a.tool = Tool::Marker,
                VK_A => a.tool = Tool::Arrow,
                VK_R => a.tool = Tool::Box,
                k if (0x31..=0x36).contains(&k.0) => a.c = k.0 as usize - 0x31,
                _ => {}
            }
            a.show(h, true);
        }
        _ => return DefWindowProcW(h, m, w, l),
    }
    LRESULT(0)
}

pub fn run() -> Result<()> {
    let (mon, s) = monitor_at_cursor();
    let dib = Dib::new(mon.right - mon.left, mon.bottom - mon.top)?;
    let n = (dib.w * dib.h) as usize;
    let mut a = Box::new(App { dib, base: vec![EMPTY; n], s, mon, text: Text::new()?, strokes: vec![], now: None, tool: Tool::Pen, c: 0, w: 1, bar: true, prev: [0; 4] });
    let _ = (st(1.0, SEMI), a.text.size(&Canvas::new(std::ptr::null_mut(), 0, 0, s), "", st(12.0, SEMI)));
    unsafe {
        let h = popup(w!("NotchDraw"), Some(proc), WS_EX_LAYERED, mon)?;
        SetWindowLongPtrW(h, GWLP_USERDATA, &mut *a as *mut _ as isize);
        a.show(h, true);
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        let _ = DestroyWindow(h);
    }
    Ok(())
}
