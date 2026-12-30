//! Software renderer: premultiplied BGRA, analytic anti-aliasing, no GPU device.
//! A D3D device alone costs 30-60 MB of private memory; this costs one frame buffer.

pub type Color = u32; // 0xAARRGGBB, straight alpha

pub fn with_a(c: Color, a: f32) -> Color {
    let base = (c >> 24) as f32;
    (((base * a.clamp(0.0, 1.0)) as u32) << 24) | (c & 0xff_ffff)
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        ((x + (y - x) * t + 0.5) as u32) << s
    };
    ch(0) | ch(8) | ch(16) | ch(24)
}

#[inline(always)]
fn mul255(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// Straight colour to premultiplied, scaled by an extra 0..=255 coverage.
#[inline(always)]
fn premul(c: Color, cov: u32) -> u32 {
    let a = mul255(c >> 24, cov);
    (a << 24) | (mul255((c >> 16) & 255, a) << 16) | (mul255((c >> 8) & 255, a) << 8) | mul255(c & 255, a)
}

#[inline(always)]
fn scale_px(c: u32, k: u32) -> u32 {
    let rb = (c & 0xff00ff) * k + 0x800080;
    let rb = ((rb + ((rb >> 8) & 0xff00ff)) >> 8) & 0xff00ff;
    let ag = ((c >> 8) & 0xff00ff) * k + 0x800080;
    let ag = (ag + ((ag >> 8) & 0xff00ff)) & 0xff00ff00;
    rb | ag
}

#[inline(always)]
fn over(dst: u32, src: u32) -> u32 {
    src.wrapping_add(scale_px(dst, 255 - (src >> 24)))
}

#[inline(always)]
fn cov8(c: f32) -> u32 {
    (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u32
}

#[derive(Clone, Default)]
pub struct Img {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
}

impl Img {
    /// Cache files are a tiny header plus raw premultiplied pixels.
    pub fn load(path: &std::path::Path) -> Option<Img> {
        let b = std::fs::read(path).ok()?;
        if b.len() < 8 {
            return None;
        }
        let w = i32::from_le_bytes(b[0..4].try_into().ok()?);
        let h = i32::from_le_bytes(b[4..8].try_into().ok()?);
        if w <= 0 || h <= 0 || w > 4096 || h > 4096 || b.len() != 8 + (w * h * 4) as usize {
            return None;
        }
        let px = b[8..].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        Some(Img { w, h, px })
    }
    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut b = Vec::with_capacity(8 + self.px.len() * 4);
        b.extend_from_slice(&self.w.to_le_bytes());
        b.extend_from_slice(&self.h.to_le_bytes());
        self.px.iter().for_each(|p| b.extend_from_slice(&p.to_le_bytes()));
        std::fs::write(path, b)
    }
    /// A vivid colour that represents the picture, for tinting.
    pub fn accent(&self) -> Color {
        let (mut sr, mut sg, mut sb, mut sw) = (0f32, 0f32, 0f32, 0.001f32);
        for p in self.px.iter().step_by(7) {
            let (r, g, b) = (((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32);
            let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
            let w = (mx - mn) * (mx - mn) / 255.0 + 0.5;
            sr += r * w;
            sg += g * w;
            sb += b * w;
            sw += w;
        }
        let (r, g, b) = (sr / sw, sg / sw, sb / sw);
        let k = (215.0 / r.max(g).max(b).max(1.0)).min(4.0);
        let f = |v: f32| ((v * k).min(255.0)) as u32;
        0xff000000 | (f(r) << 16) | (f(g) << 8) | f(b)
    }
}

pub struct Canvas {
    pub px: *mut u32,
    pub w: i32,
    pub h: i32,
    /// Device pixels per logical unit.
    pub s: f32,
    pub ox: f32,
    pub oy: f32,
    pub alpha: f32,
    /// Device-space clip: left, top, right, bottom.
    pub clip: [i32; 4],
}

impl Canvas {
    pub fn new(px: *mut u32, w: i32, h: i32, s: f32) -> Self {
        Canvas { px, w, h, s, ox: 0.0, oy: 0.0, alpha: 1.0, clip: [0, 0, w, h] }
    }

    #[inline(always)]
    fn row(&mut self, y: i32) -> &mut [u32] {
        debug_assert!(y >= 0 && y < self.h);
        unsafe { std::slice::from_raw_parts_mut(self.px.add((y * self.w) as usize), self.w as usize) }
    }

    fn dev(&self, x: f32, y: f32) -> (f32, f32) {
        ((x + self.ox) * self.s, (y + self.oy) * self.s)
    }

    /// Clip to a logical rect, intersected with the current clip. Returns the old one.
    pub fn push_clip(&mut self, x: f32, y: f32, w: f32, h: f32) -> [i32; 4] {
        let old = self.clip;
        let (x0, y0) = self.dev(x, y);
        let (x1, y1) = self.dev(x + w, y + h);
        self.clip = [old[0].max(x0.round() as i32), old[1].max(y0.round() as i32), old[2].min(x1.round() as i32), old[3].min(y1.round() as i32)];
        old
    }

    /// True when nothing of this logical rect can be seen.
    pub fn hidden(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let (x0, y0) = self.dev(x, y);
        let (x1, y1) = self.dev(x + w, y + h);
        self.alpha <= 0.003 || x1 < self.clip[0] as f32 || x0 > self.clip[2] as f32 || y1 < self.clip[1] as f32 || y0 > self.clip[3] as f32
    }

    pub fn clear(&mut self) {
        let [l, t, r, b] = self.clip;
        if l >= r {
            return;
        }
        for y in t.max(0)..b.min(self.h) {
            self.row(y)[l as usize..r as usize].fill(0);
        }
    }

    #[inline(always)]
    fn span(row: &mut [u32], x0: i32, x1: i32, src: u32) {
        if x0 >= x1 {
            return;
        }
        let r = &mut row[x0 as usize..x1 as usize];
        match src >> 24 {
            0 => {}
            255 => r.fill(src),
            _ => r.iter_mut().for_each(|p| *p = over(*p, src)),
        }
    }

    /// Runs `f(row, x0, x1, y, coverage)` over a rounded rect: solid runs get whole spans,
    /// edges come one pixel at a time.
    fn rr(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, mut f: impl FnMut(&mut [u32], i32, i32, i32, u32)) {
        if self.hidden(x, y, w, h) || w <= 0.0 || h <= 0.0 {
            return;
        }
        let (x0, y0) = self.dev(x, y);
        let (x1, y1) = (x0 + w * self.s, y0 + h * self.s);
        let r = (r * self.s).min((x1 - x0) * 0.5).min((y1 - y0) * 0.5).max(0.0);
        let [cl, ct, cr, cb] = self.clip;
        let (l, rt) = ((x0.floor() as i32).max(cl), (x1.ceil() as i32).min(cr));
        if l >= rt {
            return;
        }
        for py in (y0.floor() as i32).max(ct)..(y1.ceil() as i32).min(cb) {
            let fy = py as f32 + 0.5;
            let vcov = (fy - y0 + 0.5).min(y1 - fy + 0.5).clamp(0.0, 1.0);
            // How far this row reaches into a corner.
            let dy = (y0 + r - fy).max(fy - (y1 - r));
            let inset = if dy > 0.0 { r - (r * r - dy * dy).max(0.0).sqrt() } else { 0.0 };
            // Beyond the arc, plus a pixel of slack, everything is solid.
            let sl = ((x0 + inset).ceil() as i32 + 1).clamp(l, rt);
            let sr = ((x1 - inset).floor() as i32 - 1).clamp(sl, rt);
            let row = self.row(py);
            let mut edge = |row: &mut [u32], a: i32, b: i32| {
                for px in a..b {
                    let fx = px as f32 + 0.5;
                    let dx = (x0 + r - fx).max(fx - (x1 - r));
                    let c = if dx > 0.0 && dy > 0.0 {
                        r + 0.5 - (dx * dx + dy * dy).sqrt()
                    } else {
                        (fx - x0 + 0.5).min(x1 - fx + 0.5).clamp(0.0, 1.0) * vcov
                    };
                    let c = cov8(c);
                    if c > 0 {
                        f(row, px, px + 1, py, c);
                    }
                }
            };
            edge(row, l, sl);
            edge(row, sr, rt);
            // The solid run: corner rows are fully covered there except at the very top/bottom line.
            let c = if dy > 0.0 { cov8((r + 0.5 - dy).min(1.0)) } else { cov8(vcov) };
            if sl < sr && c > 0 {
                f(row, sl, sr, py, c);
            }
        }
    }

    pub fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
        let c = with_a(c, self.alpha);
        if c >> 24 == 0 {
            return;
        }
        self.rr(x, y, w, h, r, |row, a, b, _, cov| Self::span(row, a, b, premul(c, cov)));
    }

    pub fn stroke(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: Color) {
        if self.hidden(x, y, w, h) {
            return;
        }
        let c = with_a(c, self.alpha);
        let (x0, y0) = self.dev(x, y);
        let (hw, hh, r, t) = (w * self.s * 0.5, h * self.s * 0.5, r * self.s, t * self.s);
        let (cx, cy) = (x0 + hw, y0 + hh);
        let [cl, ct, cr, cb] = self.clip;
        let band = r.max(t) + 2.0;
        for py in (y0.floor() as i32).max(ct)..((y0 + 2.0 * hh).ceil() as i32).min(cb) {
            let ay = (py as f32 + 0.5 - cy).abs();
            let row = self.row(py);
            let mut px = (x0.floor() as i32).max(cl);
            let end = ((x0 + 2.0 * hw).ceil() as i32).min(cr);
            while px < end {
                let fx = px as f32 + 0.5 - cx;
                // Skip the hollow middle.
                if ay < hh - band && fx > -hw + band && fx < hw - band {
                    px = ((cx + hw - band) as i32).max(px + 1);
                    continue;
                }
                let (qx, qy) = (fx.abs() - hw + r, ay - hh + r);
                let d = qx.max(qy).min(0.0) + (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() - r;
                let cov = cov8((0.5 - d).min(d + t + 0.5));
                if cov > 0 {
                    let p = &mut row[px as usize];
                    *p = over(*p, premul(c, cov));
                }
                px += 1;
            }
        }
    }

    /// Soft radial light, dithered so dark gradients don't band.
    pub fn glow(&mut self, x: f32, y: f32, rad: f32, c: Color) {
        if self.hidden(x - rad, y - rad, rad * 2.0, rad * 2.0) {
            return;
        }
        let (cx, cy) = self.dev(x, y);
        let r = rad * self.s;
        let a = (c >> 24) as f32 * self.alpha;
        let [cl, ct, cr, cb] = self.clip;
        // The falloff by squared distance, with 8 bits after the point for the noise to decide on.
        const N: usize = 1024;
        let lut: [[u32; 2]; N + 1] = std::array::from_fn(|i| {
            let k = 1.0 - i as f32 / N as f32;
            let v = a * k * k * k;
            let ch = |s: u32| (v * (c >> s & 255) as f32 / 255.0 * 256.0) as u32;
            [ch(16) << 16 | ch(0), ((v * 256.0) as u32) << 16 | ch(8)]
        });
        let inv = N as f32 / (r * r);
        for py in ((cy - r) as i32).max(ct)..((cy + r) as i32).min(cb) {
            let dy = py as f32 - cy;
            let half = (r * r - dy * dy).max(0.0).sqrt();
            let (l, e) = (((cx - half) as i32).max(cl), ((cx + half) as i32).min(cr));
            let row = self.row(py);
            for px in l..e {
                let dx = px as f32 - cx;
                let [rb, ag] = lut[(((dx * dx + dy * dy) * inv) as usize).min(N)];
                if ag == 0 {
                    continue;
                }
                let n = (px.wrapping_mul(0x9E37) ^ py.wrapping_mul(0x79B9)).wrapping_mul(0x5bd1).rotate_right(7) as u32 & 255;
                let n = n << 16 | n;
                let src = (rb + n) >> 8 & 0xff00ff | (ag + n) & 0xff00ff00;
                let p = &mut row[px as usize];
                *p = over(*p, src);
            }
        }
    }

    /// A ring segment with round caps. `from` and `len` are in turns, clockwise from the top.
    pub fn ring(&mut self, x: f32, y: f32, rad: f32, t: f32, from: f32, len: f32, c: Color) {
        if len <= 0.0 || self.hidden(x - rad - t, y - rad - t, (rad + t) * 2.0, (rad + t) * 2.0) {
            return;
        }
        let c = with_a(c, self.alpha);
        let (cx, cy) = self.dev(x, y);
        let (r, ht) = (rad * self.s, t * self.s * 0.5);
        let full = len >= 0.9999;
        let tau = std::f32::consts::TAU;
        let cap = |turn: f32| ((turn * tau).sin() * r, -(turn * tau).cos() * r);
        let (c0, c1) = (cap(from), cap(from + len));
        let o = r + ht + 1.0;
        let [cl, ct, cr, cb] = self.clip;
        for py in ((cy - o) as i32).max(ct)..((cy + o).ceil() as i32).min(cb) {
            let row = self.row(py);
            for px in ((cx - o) as i32).max(cl)..((cx + o).ceil() as i32).min(cr) {
                let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
                let dist = (dx * dx + dy * dy).sqrt();
                let mut d = (dist - r).abs() - ht;
                if d > 0.5 {
                    continue;
                }
                if !full {
                    let turn = (dx.atan2(-dy) / tau - from).rem_euclid(1.0);
                    if turn > len {
                        let e = |p: (f32, f32)| ((dx - p.0).powi(2) + (dy - p.1).powi(2)).sqrt() - ht;
                        d = e(c0).min(e(c1));
                    }
                }
                let cov = cov8(0.5 - d);
                if cov > 0 {
                    let p = &mut row[px as usize];
                    *p = over(*p, premul(c, cov));
                }
            }
        }
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, t: f32, c: Color) {
        let c = with_a(c, self.alpha);
        let (ax, ay) = self.dev(x0, y0);
        let (bx, by) = self.dev(x1, y1);
        let ht = t * self.s * 0.5;
        let [cl, ct, cr, cb] = self.clip;
        let (vx, vy) = (bx - ax, by - ay);
        let len2 = (vx * vx + vy * vy).max(0.0001);
        for py in ((ay.min(by) - ht - 1.0) as i32).max(ct)..((ay.max(by) + ht + 1.0).ceil() as i32).min(cb) {
            let row = self.row(py);
            for px in ((ax.min(bx) - ht - 1.0) as i32).max(cl)..((ax.max(bx) + ht + 1.0).ceil() as i32).min(cr) {
                let (dx, dy) = (px as f32 + 0.5 - ax, py as f32 + 0.5 - ay);
                let k = ((dx * vx + dy * vy) / len2).clamp(0.0, 1.0);
                let d = ((dx - vx * k).powi(2) + (dy - vy * k).powi(2)).sqrt() - ht;
                let cov = cov8(0.5 - d);
                if cov > 0 {
                    let p = &mut row[px as usize];
                    *p = over(*p, premul(c, cov));
                }
            }
        }
    }

    /// Fills under a curve sampled as 0..=1 values, with a line on top.
    pub fn spark(&mut self, x: f32, y: f32, w: f32, h: f32, v: &[f32], c: Color) {
        if v.len() < 2 || self.hidden(x, y, w, h) {
            return;
        }
        let (x0, y0) = self.dev(x, y);
        let (dw, dh) = (w * self.s, h * self.s);
        let [cl, ct, cr, cb] = self.clip;
        let al = self.alpha;
        for px in (x0 as i32).max(cl)..((x0 + dw) as i32).min(cr) {
            let t = (px as f32 + 0.5 - x0) / dw * (v.len() - 1) as f32;
            let i = (t as usize).min(v.len() - 2);
            let f = t - i as f32;
            let f = f * f * (3.0 - 2.0 * f);
            let top = y0 + dh * (1.0 - (v[i] + (v[i + 1] - v[i]) * f).clamp(0.0, 1.0));
            for py in (top as i32).max(ct)..((y0 + dh) as i32).min(cb) {
                let cov = (py as f32 + 1.0 - top).clamp(0.0, 1.0);
                let fade = 1.0 - (py as f32 - top) / dh;
                let c = premul(with_a(c, al * 0.30 * fade.max(0.0)), cov8(cov));
                let p = &mut self.row(py)[px as usize];
                *p = over(*p, c);
            }
        }
        let step = w / (v.len() - 1) as f32;
        for i in 0..v.len() - 1 {
            let at = |j: usize| y + h * (1.0 - v[j].clamp(0.0, 1.0));
            // Split each segment so the line follows the same smooth curve as the fill.
            let mut prev = (x + step * i as f32, at(i));
            for k in 1..=4 {
                let f = k as f32 / 4.0;
                let e = f * f * (3.0 - 2.0 * f);
                let next = (x + step * (i as f32 + f), at(i) + (at(i + 1) - at(i)) * e);
                self.line(prev.0, prev.1, next.0, next.1, 1.4, c);
                prev = next;
            }
        }
    }

    pub fn img(&mut self, im: &Img, x: f32, y: f32, w: f32, h: f32, r: f32) {
        if im.px.is_empty() {
            return;
        }
        let (x0, y0) = self.dev(x, y);
        let (dw, dh) = (w * self.s, h * self.s);
        let al = cov8(self.alpha);
        let exact = (dw - im.w as f32).abs() < 1.0 && (dh - im.h as f32).abs() < 1.0;
        let (kx, ky) = (im.w as f32 / dw, im.h as f32 / dh);
        let many = if kx.min(ky) >= 1.5 { (kx.max(ky).ceil() as i32).min(8) } else { 1 };
        self.rr(x, y, w, h, r, |row, a, b, py, cov| {
            let k = mul255(cov, al);
            if exact {
                let sy = (py - y0.round() as i32).clamp(0, im.h - 1);
                let src = &im.px[(sy * im.w) as usize..((sy + 1) * im.w) as usize];
                for px in a..b {
                    let s = src[(px - x0.round() as i32).clamp(0, im.w - 1) as usize];
                    let p = &mut row[px as usize];
                    *p = over(*p, scale_px(s, k));
                }
                return;
            }
            if many > 1 {
                // Much smaller than it is: everything under a pixel counts, or a cover turns to grain.
                let at = |p: f32, k: f32, i: i32, most: i32| (((p + (i as f32 + 0.5) / many as f32) * k) as i32).clamp(0, most - 1);
                for px in a..b {
                    let mut sum = [0u32; 4];
                    for j in 0..many {
                        let line = at(py as f32 - y0, ky, j, im.h) * im.w;
                        for i in 0..many {
                            let c = im.px[(line + at(px as f32 - x0, kx, i, im.w)) as usize];
                            for (n, s) in sum.iter_mut().enumerate() {
                                *s += c >> (n * 8) & 255;
                            }
                        }
                    }
                    let all = (many * many) as u32;
                    let s = sum.iter().enumerate().fold(0, |o, (n, s)| o | (s / all) << (n * 8));
                    let p = &mut row[px as usize];
                    *p = over(*p, scale_px(s, k));
                }
                return;
            }
            let v = ((py as f32 + 0.5 - y0) * ky - 0.5).clamp(0.0, (im.h - 1) as f32);
            let (iy, fy) = (v as i32, ((v.fract()) * 255.0) as u32);
            let r0 = (iy * im.w) as usize;
            let r1 = ((iy + 1).min(im.h - 1) * im.w) as usize;
            for px in a..b {
                let u = ((px as f32 + 0.5 - x0) * kx - 0.5).clamp(0.0, (im.w - 1) as f32);
                let (ix, fx) = (u as usize, (u.fract() * 255.0) as u32);
                let jx = (ix + 1).min(im.w as usize - 1);
                let t = scale_px(im.px[r0 + ix], 255 - fx) + scale_px(im.px[r0 + jx], fx);
                let bt = scale_px(im.px[r1 + ix], 255 - fx) + scale_px(im.px[r1 + jx], fx);
                let s = scale_px(t, 255 - fy) + scale_px(bt, fy);
                let p = &mut row[px as usize];
                *p = over(*p, scale_px(s, k));
            }
        });
    }

    /// Blits an 8-bit coverage mask (text) at a device position.
    pub fn mask(&mut self, m: &[u8], mw: i32, mh: i32, dx: i32, dy: i32, c: Color) {
        let c = with_a(c, self.alpha);
        let [cl, ct, cr, cb] = self.clip;
        let (x0, x1) = (dx.max(cl), (dx + mw).min(cr));
        if x0 >= x1 || c >> 24 == 0 {
            return;
        }
        let solid = premul(c, 255);
        for y in dy.max(ct)..(dy + mh).min(cb) {
            let src = &m[((y - dy) * mw + x0 - dx) as usize..((y - dy) * mw + x1 - dx) as usize];
            let dst = &mut self.row(y)[x0 as usize..x1 as usize];
            for (p, &a) in dst.iter_mut().zip(src) {
                if a != 0 {
                    *p = over(*p, scale_px(solid, a as u32));
                }
            }
        }
    }

    /// Gives everything painted so far the notch silhouette: rounds the bottom corners off,
    /// adds the two concave ears where it meets the screen edge, then slides a shadow underneath.
    /// `free` goes from 0, hanging from the edge, to 1, floating below it: round all over, no ears.
    pub fn notch_shape(&mut self, x: f32, w: f32, h: f32, r: f32, ear: f32, body: Color, shadow: f32, free: f32) {
        let s = self.s;
        let (x0, x1, y1) = (x * s, (x + w) * s, h * s);
        let (r, ear) = ((r * s).min((x1 - x0) * 0.5).min(y1), ear * s * (1.0 - free));
        let [cl, ct, cr, cb] = self.clip;
        let bp = premul(body, 255);
        for py in ((y1 - r).floor() as i32).max(ct)..(y1.ceil() as i32).min(cb) {
            let fy = py as f32 + 0.5;
            let dy = (fy - (y1 - r)).max(0.0);
            let row = self.row(py);
            for (a, b) in [(x0.floor() as i32, (x0 + r).ceil() as i32), ((x1 - r).floor() as i32, x1.ceil() as i32)] {
                for px in a.max(cl)..b.min(cr) {
                    let fx = px as f32 + 0.5;
                    let dx = (x0 + r - fx).max(fx - (x1 - r)).max(0.0);
                    let cov = cov8(r + 0.5 - (dx * dx + dy * dy).sqrt());
                    if cov < 255 {
                        row[px as usize] = scale_px(row[px as usize], cov);
                    }
                }
            }
        }
        let top = (r * free).min(y1 - r);
        if top > 0.5 {
            for py in ct..(top.ceil() as i32).min(cb) {
                let dy = (top - (py as f32 + 0.5)).max(0.0);
                let row = self.row(py);
                for (a, b) in [(x0.floor() as i32, (x0 + top).ceil() as i32), ((x1 - top).floor() as i32, x1.ceil() as i32)] {
                    for px in a.max(cl)..b.min(cr) {
                        let fx = px as f32 + 0.5;
                        let dx = (x0 + top - fx).max(fx - (x1 - top)).max(0.0);
                        let cov = cov8(top + 0.5 - (dx * dx + dy * dy).sqrt());
                        if cov < 255 {
                            row[px as usize] = scale_px(row[px as usize], cov);
                        }
                    }
                }
            }
        }
        if ear > 0.5 {
            for py in ct..(ear.ceil() as i32).min(cb) {
                let dy = ear - (py as f32 + 0.5);
                let row = self.row(py);
                for px in ((x0 - ear) as i32).max(cl)..(x0.ceil() as i32).min(cr) {
                    let dx = px as f32 + 0.5 - (x0 - ear);
                    let cov = cov8((dx * dx + dy * dy).sqrt() - ear + 0.5);
                    row[px as usize] = over(row[px as usize], scale_px(bp, cov));
                }
                for px in (x1.floor() as i32).max(cl)..((x1 + ear).ceil() as i32).min(cr) {
                    let dx = (x1 + ear) - (px as f32 + 0.5);
                    let cov = cov8((dx * dx + dy * dy).sqrt() - ear + 0.5);
                    row[px as usize] = over(row[px as usize], scale_px(bp, cov));
                }
            }
        }
        if shadow <= 0.01 {
            return;
        }
        let blur = 24.0 * s;
        let off = 5.0 * s;
        let (hw, cx) = ((x1 - x0) * 0.5, (x0 + x1) * 0.5);
        for py in ct..((y1 + blur + off) as i32).min(cb) {
            let fy = py as f32 + 0.5 - off;
            let qy = fy - y1 + r;
            let row = self.row(py);
            let mut px = ((x0 - blur) as i32).max(cl);
            let end = ((x1 + blur) as i32).min(cr);
            let solid = py as f32 + 0.5 < y1 - r - 1.0;
            while px < end {
                if solid && px as f32 > x0 && (px as f32) < x1 - 1.0 {
                    px = x1.floor() as i32;
                    continue;
                }
                let p = &mut row[px as usize];
                let have = *p >> 24;
                if have < 255 {
                    let qx = (px as f32 + 0.5 - cx).abs() - hw + r;
                    let d = qx.max(qy).min(0.0) + (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() - r;
                    // Counted from the panel's own edge, so it fades from the first pixel.
                    let k = (1.0 - (d + off).max(0.0) / (blur + off)).clamp(0.0, 1.0);
                    let a = (k * k * shadow * 255.0) as u32;
                    *p += mul255(a, 255 - have) << 24;
                }
                px += 1;
            }
        }
    }
}
