//! Windows Imaging Component: decode, scale and encode pictures.

use crate::gfx::Img;
use windows::core::*;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;

pub fn factory() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Fit {
    /// Whole picture inside the box, never enlarged.
    Inside(u32, u32),
    /// Centre square, scaled to this side.
    Square(u32),
    /// Fills the box and keeps its shape, so one side may stick out. Small pictures are enlarged.
    Cover(u32, u32),
    Full,
}

fn finish(f: &IWICImagingFactory, src: &IWICBitmapSource, fit: Fit) -> Result<Img> {
    unsafe {
        let (mut w, mut h) = (0, 0);
        src.GetSize(&mut w, &mut h)?;
        let mut cur: IWICBitmapSource = src.clone();
        let scale = |cur: &IWICBitmapSource, w: u32, h: u32| -> Result<IWICBitmapSource> {
            let s = f.CreateBitmapScaler()?;
            s.Initialize(cur, w.max(1), h.max(1), WICBitmapInterpolationModeFant)?;
            s.cast()
        };
        match fit {
            Fit::Square(side) => {
                let m = w.min(h);
                let c = f.CreateBitmapClipper()?;
                c.Initialize(&cur, &WICRect { X: ((w - m) / 2) as i32, Y: ((h - m) / 2) as i32, Width: m as i32, Height: m as i32 })?;
                cur = scale(&c.cast()?, side, side)?;
                (w, h) = (side, side);
            }
            Fit::Inside(mw, mh) if w > mw || h > mh => {
                let k = (mw as f64 / w as f64).min(mh as f64 / h as f64);
                (w, h) = (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1));
                cur = scale(&cur, w, h)?;
            }
            Fit::Cover(mw, mh) => {
                let k = (mw as f64 / w as f64).max(mh as f64 / h as f64);
                (w, h) = (((w as f64 * k).ceil() as u32).max(1), ((h as f64 * k).ceil() as u32).max(1));
                cur = scale(&cur, w, h)?;
            }
            _ => {}
        }
        let c = f.CreateFormatConverter()?;
        c.Initialize(&cur, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let mut px = vec![0u32; (w * h) as usize];
        let bytes = std::slice::from_raw_parts_mut(px.as_mut_ptr() as *mut u8, px.len() * 4);
        c.CopyPixels(std::ptr::null(), w * 4, bytes)?;
        Ok(Img { w: w as i32, h: h as i32, px })
    }
}

/// Turns a photo upright according to its EXIF orientation.
fn upright(f: &IWICImagingFactory, fr: &IWICBitmapFrameDecode) -> Result<IWICBitmapSource> {
    unsafe {
        let o = fr.GetMetadataQueryReader().and_then(|q| {
            let mut v = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::default();
            q.GetMetadataByName(w!("System.Photo.Orientation"), &mut v)?;
            u16::try_from(&v)
        });
        let t = match o.unwrap_or(1) {
            2 => WICBitmapTransformFlipHorizontal,
            3 => WICBitmapTransformRotate180,
            4 => WICBitmapTransformFlipVertical,
            5 => WICBitmapTransformOptions(WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0),
            6 => WICBitmapTransformRotate90,
            7 => WICBitmapTransformOptions(WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0),
            8 => WICBitmapTransformRotate270,
            _ => return fr.cast(),
        };
        // Rotating reads pixels out of order, so the picture has to be in memory first.
        let mem = f.CreateBitmapFromSource(fr, WICBitmapCacheOnLoad)?;
        let r = f.CreateBitmapFlipRotator()?;
        r.Initialize(&mem, t)?;
        r.cast()
    }
}

pub fn load(path: &str, fit: Fit) -> Result<Img> {
    let f = factory()?;
    unsafe {
        let d = f.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        finish(&f, &upright(&f, &d.GetFrame(0)?)?, fit)
    }
}

pub fn from_bytes(b: &[u8], fit: Fit) -> Result<Img> {
    let f = factory()?;
    unsafe {
        let s = f.CreateStream()?;
        s.InitializeFromMemory(b)?;
        let d = f.CreateDecoderFromStream(&s, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        finish(&f, &d.GetFrame(0)?.cast()?, fit)
    }
}

/// The frames of an animated GIF, one at a time.
pub struct Gif {
    f: IWICImagingFactory,
    d: IWICBitmapDecoder,
    pub w: i32,
    pub h: i32,
    pub count: u32,
}

pub struct GifFrame {
    im: Img,
    x: i32,
    y: i32,
    /// What happens to it afterwards: 2 clears its place, 3 brings back what was there before.
    pub after: u32,
    /// In units of 100 nanoseconds.
    pub long: i64,
}

fn number(q: &IWICMetadataQueryReader, name: PCWSTR) -> Option<u32> {
    let mut v = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::default();
    unsafe { q.GetMetadataByName(name, &mut v).ok()? };
    u16::try_from(&v).map(u32::from).or_else(|_| u32::try_from(&v)).ok()
}

impl Gif {
    pub fn open(path: &str) -> Result<Gif> {
        let f = factory()?;
        unsafe {
            let d = f.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
            let q = d.GetMetadataQueryReader()?;
            let (mut w, mut h) = (0, 0);
            d.GetFrame(0)?.GetSize(&mut w, &mut h)?;
            let (w, h) = (number(&q, w!("/logscrdesc/Width")).unwrap_or(w).max(1), number(&q, w!("/logscrdesc/Height")).unwrap_or(h).max(1));
            Ok(Gif { count: d.GetFrameCount()?, f, d, w: w as i32, h: h as i32 })
        }
    }
    pub fn frame(&self, i: u32) -> Result<GifFrame> {
        unsafe {
            let fr = self.d.GetFrame(i)?;
            let q = fr.GetMetadataQueryReader()?;
            let n = |k| number(&q, k);
            // As browsers do: no delay at all means a tenth of a second.
            let delay = n(w!("/grctlext/Delay")).filter(|d| *d > 1).unwrap_or(10);
            Ok(GifFrame {
                im: finish(&self.f, &fr.cast()?, Fit::Full)?,
                x: n(w!("/imgdesc/Left")).unwrap_or(0) as i32,
                y: n(w!("/imgdesc/Top")).unwrap_or(0) as i32,
                after: GifFrame::disposal(&q),
                long: delay as i64 * 100_000,
            })
        }
    }
}

impl GifFrame {
    fn disposal(q: &IWICMetadataQueryReader) -> u32 {
        let mut v = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::default();
        // A single byte, which has no conversion of its own.
        unsafe { q.GetMetadataByName(w!("/grctlext/Disposal"), &mut v) }.map(|_| unsafe { v.Anonymous.Anonymous.Anonymous.bVal as u32 }).unwrap_or(0)
    }
    fn each(&self, to: &mut Img, f: impl Fn(&mut u32, u32)) {
        for y in 0..self.im.h.min(to.h - self.y) {
            for x in 0..self.im.w.min(to.w - self.x) {
                f(&mut to.px[((y + self.y) * to.w + x + self.x) as usize], self.im.px[(y * self.im.w + x) as usize]);
            }
        }
    }
    pub fn lay(&self, to: &mut Img) {
        // GIF knows only fully there and not there.
        self.each(to, |d, s| if s >> 24 > 127 { *d = s });
    }
    pub fn clear(&self, to: &mut Img) {
        self.each(to, |d, _| *d = 0);
    }
}

/// Lays a picture over white, for formats without transparency.
pub fn flatten(im: &mut Img) {
    for p in im.px.iter_mut() {
        let a = 255 - (*p >> 24);
        if a > 0 {
            let ch = |s: u32| (((*p >> s) & 255) + a).min(255) << s;
            *p = 0xff00_0000 | ch(0) | ch(8) | ch(16);
        }
    }
}

pub fn save(path: &str, im: &Img, ext: &str, quality: f32) -> Result<()> {
    let f = factory()?;
    unsafe {
        let s = f.CreateStream()?;
        s.InitializeFromFilename(&HSTRING::from(path), windows::Win32::Foundation::GENERIC_WRITE.0)?;
        encode_to(&f, &s.cast()?, im, ext, quality)
    }
}

pub fn encode(im: &Img, ext: &str, quality: f32) -> Result<Vec<u8>> {
    let f = factory()?;
    unsafe {
        let s = windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal(Default::default(), true)?;
        encode_to(&f, &s, im, ext, quality)?;
        let mut st = STATSTG::default();
        s.Stat(&mut st, STATFLAG_NONAME)?;
        s.Seek(0, STREAM_SEEK_SET, None)?;
        let mut b = vec![0u8; st.cbSize as usize];
        let mut n = 0;
        s.Read(b.as_mut_ptr() as *mut _, b.len() as u32, Some(&mut n)).ok()?;
        b.truncate(n as usize);
        Ok(b)
    }
}

unsafe fn encode_to(f: &IWICImagingFactory, s: &IStream, im: &Img, ext: &str, quality: f32) -> Result<()> {
    let g = match ext {
        "jpg" | "jpeg" => GUID_ContainerFormatJpeg,
        "bmp" => GUID_ContainerFormatBmp,
        "tiff" | "tif" => GUID_ContainerFormatTiff,
        "gif" => GUID_ContainerFormatGif,
        _ => GUID_ContainerFormatPng,
    };
    let opaque = matches!(ext, "jpg" | "jpeg" | "bmp");
    let e = f.CreateEncoder(&g, std::ptr::null())?;
    e.Initialize(s, WICBitmapEncoderNoCache)?;
    let mut fr = None;
    let mut bag = None;
    e.CreateNewFrame(&mut fr, &mut bag)?;
    let fr = fr.ok_or_else(Error::empty)?;
    if let (true, Some(bag)) = (g == GUID_ContainerFormatJpeg, &bag) {
        let mut name = w!("ImageQuality").as_wide().to_vec();
        name.push(0);
        let p = StructuredStorage::PROPBAG2 { pstrName: PWSTR(name.as_mut_ptr()), ..Default::default() };
        let v = windows::Win32::System::Variant::VARIANT::from(quality);
        let _ = bag.Write(1, &p, &v);
    }
    fr.Initialize(bag.as_ref())?;
    fr.SetSize(im.w as u32, im.h as u32)?;
    let bmp = f.CreateBitmapFromMemory(im.w as u32, im.h as u32, &GUID_WICPixelFormat32bppPBGRA, im.w as u32 * 4, std::slice::from_raw_parts(im.px.as_ptr() as *const u8, im.px.len() * 4))?;
    let mut want = if opaque { GUID_WICPixelFormat24bppBGR } else { GUID_WICPixelFormat32bppBGRA };
    fr.SetPixelFormat(&mut want)?;
    let conv: IWICBitmapSource = if ext == "gif" {
        let pal = f.CreatePalette()?;
        pal.InitializeFromBitmap(&bmp, 256, true)?;
        let c = f.CreateFormatConverter()?;
        c.Initialize(&bmp, &want, WICBitmapDitherTypeErrorDiffusion, &pal, 50.0, WICBitmapPaletteTypeCustom)?;
        fr.SetPalette(&pal)?;
        c.cast()?
    } else {
        WICConvertBitmapSource(&want, &bmp)?
    };
    fr.WriteSource(&conv, std::ptr::null())?;
    fr.Commit()?;
    e.Commit()
}
