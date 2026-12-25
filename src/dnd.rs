//! Files in and out by drag and drop, with our own data object so nothing heavy loads.

use crate::{clip, util};
use std::cell::Cell;
use std::path::PathBuf;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::*;
use windows::Win32::UI::Shell::SHCreateStdEnumFmtEtc;

fn fmt(cf: u32, tymed: i32, lindex: i32) -> FORMATETC {
    FORMATETC { cfFormat: cf as u16, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex, tymed: tymed as u32 }
}

fn has(d: &IDataObject, cf: u32) -> bool {
    unsafe { d.QueryGetData(&fmt(cf, TYMED_HGLOBAL.0, -1)) == S_OK }
}

fn bytes(d: &IDataObject, cf: u32) -> Option<Vec<u8>> {
    unsafe {
        let mut m = d.GetData(&fmt(cf, TYMED_HGLOBAL.0, -1)).ok()?;
        let h = m.u.hGlobal;
        let p = GlobalLock(h) as *const u8;
        let v = (!p.is_null()).then(|| std::slice::from_raw_parts(p, GlobalSize(h)).to_vec());
        let _ = GlobalUnlock(h);
        ReleaseStgMedium(&mut m);
        v
    }
}

fn cf(n: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(n) }
}

/// Files that arrive as contents or text are kept here.
pub fn keep_dir() -> PathBuf {
    let d = util::data_dir().join("shelf");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// A name from another program is only ever a name: no folders, no reserved characters.
fn safe_name(n: &str) -> String {
    let n = n.rsplit(['\\', '/']).next().unwrap_or("");
    let n: String = n.chars().map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c }).take(120).collect();
    let n = n.trim().trim_matches('.').to_string();
    if n.is_empty() { "file".into() } else { n }
}

fn keep(name: &str) -> PathBuf {
    let n = safe_name(name);
    let (stem, ext) = n.rsplit_once('.').map_or((n.as_str(), ""), |(a, b)| (a, b));
    util::unique(&keep_dir(), stem, ext)
}

fn virtual_files(d: &IDataObject) -> Vec<String> {
    const ONE: usize = 592;
    let Some(b) = bytes(d, cf(w!("FileGroupDescriptorW"))) else { return vec![] };
    let n = b.get(0..4).map_or(0, |v| u32::from_le_bytes(v.try_into().unwrap()) as usize).min(64);
    let contents = cf(w!("FileContents"));
    let mut out = vec![];
    for i in 0..n {
        let Some(fd) = b.get(4 + i * ONE..4 + (i + 1) * ONE) else { break };
        let attrs = u32::from_le_bytes(fd[36..40].try_into().unwrap());
        if attrs & 0x10 != 0 {
            continue;
        }
        let path = keep(&clip::utf16(&fd[72..]));
        let ok = unsafe {
            let Ok(mut m) = d.GetData(&fmt(contents, TYMED_ISTREAM.0 | TYMED_HGLOBAL.0, i as i32)) else { continue };
            let ok = (|| -> Option<()> {
                use std::io::Write;
                let mut f = std::fs::File::create(&path).ok()?;
                if m.tymed == TYMED_ISTREAM.0 as u32 {
                    let s = (*m.u.pstm).clone()?;
                    let mut buf = vec![0u8; 65536];
                    loop {
                        let mut got = 0;
                        s.Read(buf.as_mut_ptr() as *mut _, buf.len() as u32, Some(&mut got)).ok().ok()?;
                        if got == 0 {
                            break;
                        }
                        f.write_all(&buf[..got as usize]).ok()?;
                    }
                } else {
                    let h = m.u.hGlobal;
                    let p = GlobalLock(h) as *const u8;
                    if p.is_null() {
                        return None;
                    }
                    let r = f.write_all(std::slice::from_raw_parts(p, GlobalSize(h)));
                    let _ = GlobalUnlock(h);
                    r.ok()?;
                }
                Some(())
            })();
            ReleaseStgMedium(&mut m);
            ok
        };
        match ok {
            Some(()) => out.push(path.to_string_lossy().into_owned()),
            None => drop(std::fs::remove_file(&path)),
        }
    }
    out
}

fn take(d: &IDataObject) -> Vec<String> {
    if let Some(b) = bytes(d, 15) {
        let p = clip::paths(&b);
        // Apps that hand over a file from the temp folder often delete it right after the drop.
        let tmp = std::env::temp_dir();
        return p
            .into_iter()
            .map(|f| {
                if std::path::Path::new(&f).starts_with(&tmp) && std::path::Path::new(&f).is_file() {
                    let k = keep(&util::file_name(&f));
                    if std::fs::copy(&f, &k).is_ok() {
                        return k.to_string_lossy().into_owned();
                    }
                }
                f
            })
            .collect();
    }
    let v = virtual_files(d);
    if !v.is_empty() {
        return v;
    }
    let Some(t) = bytes(d, 13).map(|b| clip::utf16(&b)) else { return vec![] };
    let t = t.trim();
    if t.is_empty() {
        return vec![];
    }
    let link = (t.starts_with("http://") || t.starts_with("https://")) && !t.contains(char::is_whitespace);
    let (p, body) = if link {
        let host = t.split('/').nth(2).unwrap_or("link").trim_start_matches("www.");
        (keep(&format!("{host}.url")), format!("[InternetShortcut]\r\nURL={t}\r\n"))
    } else {
        let head: String = t.split_whitespace().take(5).collect::<Vec<_>>().join(" ");
        (keep(&format!("{}.txt", head.replace('.', " "))), t.to_string())
    };
    std::fs::write(&p, body).map(|_| vec![p.to_string_lossy().into_owned()]).unwrap_or_default()
}

#[implement(IDropTarget)]
pub struct Target {
    ok: Cell<bool>,
}

impl Target {
    pub fn make() -> IDropTarget {
        Target { ok: Cell::new(false) }.into()
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        let d = d.ok()?;
        self.ok.set([15, 13, cf(w!("FileGroupDescriptorW"))].into_iter().any(|f| has(d, f)) && !crate::app::dragging_out());
        unsafe { *e = if self.ok.get() { *e & (DROPEFFECT_COPY | DROPEFFECT_LINK) } else { DROPEFFECT_NONE } };
        if self.ok.get() {
            crate::app::drag_hover(true);
        }
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            *e = match self.ok.get() {
                true if (*e & DROPEFFECT_COPY).0 != 0 => DROPEFFECT_COPY,
                true if (*e & DROPEFFECT_LINK).0 != 0 => DROPEFFECT_LINK,
                _ => DROPEFFECT_NONE,
            }
        };
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        crate::app::drag_hover(false);
        Ok(())
    }
    fn Drop(&self, d: Ref<IDataObject>, k: MODIFIERKEYS_FLAGS, p: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        self.DragOver(k, p, e)?;
        crate::app::drag_hover(false);
        if self.ok.get() {
            crate::app::dropped(take(d.ok()?));
        }
        Ok(())
    }
}

#[implement(IDataObject)]
struct Data(Vec<(u32, Vec<u8>)>);

impl IDataObject_Impl for Data_Impl {
    fn GetData(&self, f: *const FORMATETC) -> Result<STGMEDIUM> {
        self.QueryGetData(f).ok()?;
        let want = unsafe { (*f).cfFormat } as u32;
        let b = &self.0.iter().find(|x| x.0 == want).ok_or(DV_E_FORMATETC)?.1;
        Ok(STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: util::global(b)? }, pUnkForRelease: std::mem::ManuallyDrop::new(None) })
    }
    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn QueryGetData(&self, f: *const FORMATETC) -> HRESULT {
        let f = unsafe { &*f };
        if self.0.iter().any(|x| x.0 == f.cfFormat as u32) && f.tymed & TYMED_HGLOBAL.0 as u32 != 0 && f.dwAspect == DVASPECT_CONTENT.0 { S_OK } else { DV_E_FORMATETC }
    }
    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        unsafe { (*out).ptd = std::ptr::null_mut() };
        E_NOTIMPL
    }
    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn EnumFormatEtc(&self, dir: u32) -> Result<IEnumFORMATETC> {
        if dir != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        unsafe { SHCreateStdEnumFmtEtc(&self.0.iter().map(|x| fmt(x.0, TYMED_HGLOBAL.0, -1)).collect::<Vec<_>>()) }
    }
    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

#[implement(IDropSource)]
struct Source;

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, esc: BOOL, k: MODIFIERKEYS_FLAGS) -> HRESULT {
        crate::app::drag_tick();
        if esc.as_bool() {
            DRAGDROP_S_CANCEL
        } else if k & MK_LBUTTON == MODIFIERKEYS_FLAGS(0) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }
    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        crate::app::drag_tick();
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Blocks until the drop. The target decides between moving and copying, as Explorer does.
pub fn drag_out(files: &[String]) -> DROPEFFECT {
    let data: IDataObject = Data(vec![(15, util::hdrop(files))]).into();
    let src: IDropSource = Source.into();
    let mut e = DROPEFFECT_NONE;
    unsafe {
        let _ = DoDragDrop(&data, &src, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK, &mut e);
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_from_other_programs_cannot_leave_the_folder() {
        assert_eq!(safe_name("..\\..\\evil.exe"), "evil.exe");
        assert_eq!(safe_name("../../x/y.txt"), "y.txt");
        assert_eq!(safe_name("a:b?.png"), "a_b_.png");
        assert_eq!(safe_name(".."), "file");
    }
    #[test]
    fn data_object_offers_files() {
        let d: IDataObject = Data(vec![(15, util::hdrop(&["C:\\x.txt".into()]))]).into();
        assert_eq!(clip::paths(&bytes(&d, 15).unwrap()), ["C:\\x.txt"]);
        assert!(!has(&d, 13));
        // Explorer asks for the list of formats before it takes anything.
        let e = unsafe { d.EnumFormatEtc(DATADIR_GET.0 as u32) }.unwrap();
        let mut f = [FORMATETC::default(); 2];
        let mut n = 0;
        let _ = unsafe { e.Next(&mut f, Some(&mut n)) };
        assert_eq!((n, f[0].cfFormat), (1, 15));
    }
    #[test]
    fn drops_of_every_kind() {
        let home = std::env::temp_dir().join("notch-unit").join("drop");
        std::env::set_var("NOTCH_DATA", &home);
        let drop = |v: Vec<(u32, Vec<u8>)>| take(&Data(v).into());
        let text = |s: &str| util::wide(s).iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>();
        // Files stay where they are; ones from the temp folder are copied before they vanish.
        assert_eq!(drop(vec![(15, util::hdrop(&["C:\\Windows\\win.ini".into()]))]), ["C:\\Windows\\win.ini"]);
        let t = std::env::temp_dir().join("notch-unit").join("gone.txt");
        std::fs::write(&t, "still here").unwrap();
        let k = drop(vec![(15, util::hdrop(&[t.to_string_lossy().into_owned()]))]);
        assert!(k[0].starts_with(&*home.to_string_lossy()) && std::fs::read_to_string(&k[0]).unwrap() == "still here");
        // A link becomes a shortcut, other text a file named after its first words.
        let l = drop(vec![(13, text("https://www.example.com/a?b=1"))]);
        assert!(l[0].contains("example.com") && std::fs::read_to_string(&l[0]).unwrap().contains("URL=https://www.example.com/a?b=1"));
        let w = drop(vec![(13, text("Some words worth keeping for later"))]);
        assert!(w[0].contains("Some words worth keeping for") && w[0].ends_with(".txt"));
        assert!(drop(vec![(13, text("   "))]).is_empty());
        // Attachments arrive as a list of names plus contents.
        let mut g = 1u32.to_le_bytes().to_vec();
        let mut one = vec![0u8; 592];
        for (i, b) in text("..\\..\\report.pdf").into_iter().enumerate() {
            one[72 + i] = b;
        }
        g.extend(one);
        let a = drop(vec![(cf(w!("FileGroupDescriptorW")), g), (cf(w!("FileContents")), b"%PDF".to_vec())]);
        assert!(a[0].starts_with(&*home.to_string_lossy()) && a[0].contains("report") && std::fs::read(&a[0]).unwrap().starts_with(b"%PDF"));
    }
}
