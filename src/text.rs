//! DirectWrite text, rasterised once into 8-bit masks and cached.

use crate::gfx::{Canvas, Color};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectWrite::*;

pub const REG: i32 = 400;
pub const SEMI: i32 = 600;
pub const BOLD: i32 = 700;

const CACHE_BYTES: usize = 600_000;

struct Mask {
    w: i32,
    h: i32,
    /// Mask origin relative to the layout box.
    ox: i32,
    oy: i32,
    /// Layout size in device pixels.
    lw: f32,
    lh: f32,
    a: Vec<u8>,
    used: u32,
}

pub struct Text {
    f: IDWriteFactory2,
    fmts: RefCell<HashMap<(u32, i32, bool), IDWriteTextFormat>>,
    cache: RefCell<HashMap<u64, Mask>>,
    bytes: RefCell<usize>,
    tick: RefCell<u32>,
    face: HSTRING,
    icons: HSTRING,
    /// A point on the canvas, and the text found there while everything is drawn once more.
    pub aim: RefCell<Option<(f32, f32, Option<String>)>>,
}

/// How a run is laid out. Sizes are logical; the canvas scale is applied inside.
#[derive(Clone, Copy)]
pub struct Style {
    pub size: f32,
    pub weight: i32,
    pub max: f32,
    pub wrap_h: f32,
    pub icon: bool,
    pub digits: bool,
}

pub fn st(size: f32, weight: i32) -> Style {
    Style { size, weight, max: 0.0, wrap_h: 0.0, icon: false, digits: false }
}

impl Style {
    /// One line, cut with an ellipsis at `w`.
    pub fn max(mut self, w: f32) -> Self {
        self.max = w.max(1.0);
        self
    }
    /// Wrapped inside a box.
    pub fn wrap(mut self, w: f32, h: f32) -> Self {
        self.max = w.max(1.0);
        self.wrap_h = h.max(1.0);
        self
    }
    /// Fixed-width digits, so running clocks don't jitter.
    pub fn tnum(mut self) -> Self {
        self.digits = true;
        self
    }
}

#[implement(IDWriteTextRenderer)]
struct Collect {
    f: IDWriteFactory2,
    out: *mut Vec<(RECT, Vec<u8>)>,
}

impl IDWritePixelSnapping_Impl for Collect_Impl {
    fn IsPixelSnappingDisabled(&self, _: *const c_void) -> Result<BOOL> {
        Ok(false.into())
    }
    fn GetCurrentTransform(&self, _: *const c_void, t: *mut DWRITE_MATRIX) -> Result<()> {
        unsafe { *t = DWRITE_MATRIX { m11: 1.0, m22: 1.0, ..Default::default() } };
        Ok(())
    }
    fn GetPixelsPerDip(&self, _: *const c_void) -> Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for Collect_Impl {
    fn DrawGlyphRun(&self, _: *const c_void, x: f32, y: f32, mode: DWRITE_MEASURING_MODE, run: *const DWRITE_GLYPH_RUN, _: *const DWRITE_GLYPH_RUN_DESCRIPTION, _: Ref<IUnknown>) -> Result<()> {
        unsafe {
            let a = self.f.CreateGlyphRunAnalysis(run, None, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, mode, DWRITE_GRID_FIT_MODE_DISABLED, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE, x, y)?;
            let r = a.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1)?;
            let n = (r.right - r.left).max(0) * (r.bottom - r.top).max(0);
            if n > 0 {
                let mut buf = vec![0u8; n as usize];
                a.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &r, &mut buf)?;
                (*self.out).push((r, buf));
            }
        }
        Ok(())
    }
    fn DrawUnderline(&self, _: *const c_void, _: f32, _: f32, _: *const DWRITE_UNDERLINE, _: Ref<IUnknown>) -> Result<()> {
        Ok(())
    }
    fn DrawStrikethrough(&self, _: *const c_void, _: f32, _: f32, _: *const DWRITE_STRIKETHROUGH, _: Ref<IUnknown>) -> Result<()> {
        Ok(())
    }
    /// The "…" at the end of a line that was cut short.
    fn DrawInlineObject(&self, _: *const c_void, x: f32, y: f32, o: Ref<IDWriteInlineObject>, side: BOOL, rtl: BOOL, _: Ref<IUnknown>) -> Result<()> {
        let r: IDWriteTextRenderer = Collect { f: self.f.clone(), out: self.out }.into();
        unsafe { o.ok()?.Draw(None, &r, x, y, side.as_bool(), rtl.as_bool(), None) }
    }
}

impl Text {
    pub fn new() -> Result<Text> {
        unsafe {
            let f: IDWriteFactory2 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut c = None;
            f.GetSystemFontCollection(&mut c, false)?;
            let c = c.ok_or_else(Error::empty)?;
            let has = |n: &str| {
                let (mut i, mut ok) = (0, BOOL(0));
                c.FindFamilyName(&HSTRING::from(n), &mut i, &mut ok).is_ok() && ok.as_bool()
            };
            let face = if has("Segoe UI Variable Text") { "Segoe UI Variable Text" } else { "Segoe UI" };
            let icons = if has("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
            Ok(Text { f, fmts: Default::default(), cache: Default::default(), bytes: Default::default(), tick: Default::default(), face: face.into(), icons: icons.into(), aim: Default::default() })
        }
    }

    pub fn layout(&self, s: &[u16], style: Style, scale: f32) -> Result<IDWriteTextLayout> {
        unsafe {
            let px = style.size * scale;
            let key = (px.to_bits(), style.weight, style.icon);
            let mut fmts = self.fmts.borrow_mut();
            if !fmts.contains_key(&key) {
                let face = if style.icon { &self.icons } else { &self.face };
                let t = self.f.CreateTextFormat(face, None, DWRITE_FONT_WEIGHT(style.weight), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px, w!("en-us"))?;
                fmts.insert(key, t);
            }
            let t = &fmts[&key];
            let (mw, mh) = (if style.max > 0.0 { style.max * scale } else { 100_000.0 }, if style.wrap_h > 0.0 { style.wrap_h * scale } else { 10_000.0 });
            let l = self.f.CreateTextLayout(s, t, mw, mh)?;
            if style.wrap_h == 0.0 {
                l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            }
            if style.max > 0.0 && style.wrap_h < 1000.0 {
                {
                    let sign = self.f.CreateEllipsisTrimmingSign(t)?;
                    l.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &sign)?;
                }
            }
            if style.digits {
                let ty = self.f.CreateTypography()?;
                ty.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
                l.SetTypography(&ty, DWRITE_TEXT_RANGE { startPosition: 0, length: s.len() as u32 })?;
            }
            Ok(l)
        }
    }

    fn build(&self, s: &str, style: Style, scale: f32) -> Result<Mask> {
        let w: Vec<u16> = s.encode_utf16().collect();
        let l = self.layout(&w, style, scale)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { l.GetMetrics(&mut m)? };
        let mut runs: Vec<(RECT, Vec<u8>)> = Vec::new();
        let r: IDWriteTextRenderer = Collect { f: self.f.clone(), out: &mut runs }.into();
        unsafe { l.Draw(None, &r, 0.0, 0.0)? };
        let mut b = RECT { left: i32::MAX, top: i32::MAX, right: i32::MIN, bottom: i32::MIN };
        for (r, _) in &runs {
            b = RECT { left: b.left.min(r.left), top: b.top.min(r.top), right: b.right.max(r.right), bottom: b.bottom.max(r.bottom) };
        }
        if style.wrap_h > 0.0 {
            // Lines that don't fit the box are left out rather than painted over what follows.
            b.bottom = b.bottom.min((style.wrap_h * scale) as i32);
        }
        if runs.is_empty() || b.bottom <= b.top {
            b = RECT::default();
        }
        let (bw, bh) = (b.right - b.left, b.bottom - b.top);
        let mut a = vec![0u8; (bw * bh) as usize];
        for (r, src) in &runs {
            let rw = r.right - r.left;
            for y in r.top.max(b.top)..r.bottom.min(b.bottom) {
                for x in r.left..r.right {
                    let d = &mut a[((y - b.top) * bw + x - b.left) as usize];
                    *d = (*d).max(src[((y - r.top) * rw + x - r.left) as usize]);
                }
            }
        }
        Ok(Mask { w: bw, h: bh, ox: b.left, oy: b.top, lw: m.widthIncludingTrailingWhitespace, lh: m.height, a, used: 0 })
    }

    fn with<R>(&self, s: &str, style: Style, scale: f32, f: impl FnOnce(&Mask) -> R) -> Option<R> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (s, style.size.to_bits(), style.weight, style.max.to_bits(), style.wrap_h.to_bits(), style.icon, style.digits, scale.to_bits()).hash(&mut h);
        let key = h.finish();
        let mut tick = self.tick.borrow_mut();
        *tick += 1;
        let mut cache = self.cache.borrow_mut();
        if !cache.contains_key(&key) {
            let m = self.build(s, style, scale).ok()?;
            let mut bytes = self.bytes.borrow_mut();
            *bytes += m.a.len() + 96;
            cache.insert(key, m);
            if *bytes > CACHE_BYTES {
                // Drop the half that was used longest ago.
                let mut ages: Vec<u32> = cache.values().map(|m| m.used).collect();
                ages.sort_unstable();
                let cut = ages[ages.len() / 2];
                cache.retain(|k, m| m.used > cut || *k == key);
                *bytes = cache.values().map(|m| m.a.len() + 96).sum();
            }
        }
        let m = cache.get_mut(&key)?;
        m.used = *tick;
        Some(f(m))
    }

    /// Drops what hasn't been drawn lately. A page has some 60 pieces of text.
    pub fn prune(&self) {
        let mut cache = self.cache.borrow_mut();
        let now = *self.tick.borrow();
        cache.retain(|_, m| m.used + 250 > now);
        cache.shrink_to_fit();
        *self.bytes.borrow_mut() = cache.values().map(|m| m.a.len() + 96).sum();
    }

    pub fn forget(&self) {
        *self.cache.borrow_mut() = HashMap::new();
        *self.bytes.borrow_mut() = 0;
        *self.fmts.borrow_mut() = HashMap::new();
    }

    /// Logical width and height.
    pub fn size(&self, cv: &Canvas, s: &str, style: Style) -> (f32, f32) {
        self.with(s, style, cv.s, |m| (m.lw / cv.s, m.lh / cv.s)).unwrap_or((0.0, 0.0))
    }

    fn put(&self, cv: &mut Canvas, s: &str, x: f32, y: f32, style: Style, c: Color, align: f32, centre: bool) -> f32 {
        if s.is_empty() || cv.alpha <= 0.003 {
            return 0.0;
        }
        let k = cv.s;
        self.with(s, style, k, |m| {
            let top = (y + cv.oy) * k - if centre { m.lh * 0.5 } else { 0.0 };
            let left = (x + cv.ox) * k - m.lw * align;
            if let Some((x, y, found)) = &mut *self.aim.borrow_mut() {
                let near = 4.0 * k;
                let seen = *x >= cv.clip[0] as f32 && *x < cv.clip[2] as f32 && *y >= cv.clip[1] as f32 && *y < cv.clip[3] as f32;
                let tall = m.lh.max(m.h as f32);
                if seen && !style.icon && cv.alpha > 0.5 && *x > left - near && *x < left + m.lw + near && *y > top - near && *y < top + tall + near {
                    *found = Some(s.to_string());
                }
            }
            cv.mask(&m.a, m.w, m.h, left.round() as i32 + m.ox, top.round() as i32 + m.oy, c);
            m.lw / k
        })
        .unwrap_or(0.0)
    }

    /// The text as it breaks into lines, so that only those in view need drawing.
    pub fn lines(&self, s: &str, style: Style, scale: f32) -> Vec<String> {
        let w: Vec<u16> = s.encode_utf16().collect();
        let Ok(l) = self.layout(&w, style, scale) else { return vec![] };
        let mut n = 0;
        unsafe {
            let _ = l.GetLineMetrics(None, &mut n);
            let mut m = vec![DWRITE_LINE_METRICS::default(); n as usize];
            if l.GetLineMetrics(Some(&mut m), &mut n).is_err() {
                return vec![];
            }
            let mut at = 0;
            m.iter()
                .map(|m| {
                    let to = (at + m.length as usize).min(w.len());
                    let t = String::from_utf16_lossy(&w[at..to]);
                    at = to;
                    t.trim_end().to_string()
                })
                .collect()
        }
    }

    /// Vertically centred on `y`. Returns the width.
    pub fn left(&self, cv: &mut Canvas, s: &str, x: f32, y: f32, style: Style, c: Color) -> f32 {
        self.put(cv, s, x, y, style, c, 0.0, true)
    }
    pub fn mid(&self, cv: &mut Canvas, s: &str, x: f32, y: f32, style: Style, c: Color) -> f32 {
        self.put(cv, s, x, y, style, c, 0.5, true)
    }
    pub fn right(&self, cv: &mut Canvas, s: &str, x: f32, y: f32, style: Style, c: Color) -> f32 {
        self.put(cv, s, x, y, style, c, 1.0, true)
    }
    /// Top-aligned at `y`, for wrapped text.
    pub fn block(&self, cv: &mut Canvas, s: &str, x: f32, y: f32, style: Style, c: Color) {
        self.put(cv, s, x, y, style, c, 0.0, false);
    }
    pub fn icon(&self, cv: &mut Canvas, g: char, x: f32, y: f32, size: f32, c: Color) {
        let mut b = [0u8; 4];
        let s = Style { icon: true, ..st(size, REG) };
        self.put(cv, g.encode_utf8(&mut b), x, y, s, c, 0.5, true);
    }
}
