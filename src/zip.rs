//! Writes ZIP files. Windows' own tar.exe crashes on names with emoji and leaves "./" names
//! that Explorer can't show, so this does it directly: streamed, UTF-8 names, any size.

use miniz_oxide::deflate::core::{compress, create_comp_flags_from_zip_params, CompressorOxide, TDEFLFlush, TDEFLStatus};
use std::fs::File;
use std::io::{BufWriter, Read, Result, Seek, SeekFrom, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;

/// Already compressed; packing these again only costs time.
const PACKED: [&str; 34] = [
    "jpg", "jpeg", "png", "gif", "webp", "heic", "avif", "mp3", "m4a", "aac", "ogg", "opus", "flac", "wma", "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "zip", "7z", "rar", "gz", "xz",
    "zst", "docx", "xlsx", "pptx", "epub", "jar", "apk", "msix",
];
const BIG: u64 = 0xffff_ffff;

struct Entry {
    path: PathBuf,
    name: String,
    dir: bool,
    len: u64,
    attrs: u32,
    stamp: u32,
    crc: u32,
    packed: u64,
    at: u64,
    method: u16,
    zip64: bool,
}

const CRC: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

fn crc(mut c: u32, b: &[u8]) -> u32 {
    for x in b {
        c = CRC[((c ^ *x as u32) & 255) as usize] ^ (c >> 8);
    }
    c
}

/// Date in the high half, time in the low half, as DOS wrote them.
fn stamp(ft: u64) -> u32 {
    let ft = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let mut l = FILETIME::default();
    unsafe {
        let _ = FileTimeToLocalFileTime(&ft, &mut l);
    }
    dos((l.dwHighDateTime as u64) << 32 | l.dwLowDateTime as u64)
}

fn dos(local: u64) -> u32 {
    let s = local / 10_000_000;
    let (days, s) = ((s / 86400) as i64, (s % 86400) as u32);
    // Days to a date, counting years from March so a leap day comes last (Howard Hinnant's method).
    let z = days + 584_694;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe + era * 400 + (m <= 2) as i64;
    // 1 January 1980 for anything a ZIP can't hold.
    if !(1980..2108).contains(&y) {
        return 0x21 << 16;
    }
    ((y as u32 - 1980) << 9 | m << 5 | d) << 16 | (s / 3600) << 11 | (s / 60 % 60) << 5 | (s % 60) / 2
}

fn walk(p: &Path, name: String, out: &mut Vec<Entry>) -> Result<()> {
    let m = std::fs::symlink_metadata(p)?;
    // Links inside a folder could lead anywhere, even back to itself.
    if m.file_type().is_symlink() && !out.is_empty() {
        return Ok(());
    }
    let m = std::fs::metadata(p)?;
    let dir = m.is_dir();
    let ext = crate::util::ext(&name);
    let len = if dir { 0 } else { m.len() };
    let method = if dir || PACKED.contains(&ext.as_str()) { 0 } else { 8 };
    // Leave room for data that grows a little when packed.
    let zip64 = len > BIG - (BIG >> 8);
    out.push(Entry { path: p.into(), name: if dir { format!("{name}/") } else { name.clone() }, dir, len, attrs: m.file_attributes() & 0x37, stamp: stamp(m.last_write_time()), crc: 0, packed: 0, at: 0, method, zip64 });
    if dir {
        let mut v: Vec<_> = std::fs::read_dir(p)?.collect::<Result<_>>()?;
        v.sort_by_key(|e| e.file_name());
        for e in v {
            walk(&e.path(), format!("{name}/{}", e.file_name().to_string_lossy()), out)?;
        }
    }
    Ok(())
}

fn p16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn p32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn p64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_le_bytes());
}

/// The part shared by an entry's own header and its line in the directory.
fn common(b: &mut Vec<u8>, e: &Entry, big: bool, extra: u16) {
    p16(b, if big { 45 } else { 20 });
    p16(b, 0x0800); // names are UTF-8
    p16(b, e.method);
    p32(b, e.stamp);
    p32(b, e.crc);
    p32(b, if big { u32::MAX } else { e.packed as u32 });
    p32(b, if big { u32::MAX } else { e.len as u32 });
    p16(b, e.name.len() as u16);
    p16(b, extra);
}

fn header(e: &Entry) -> Vec<u8> {
    let mut b = b"PK\x03\x04".to_vec();
    common(&mut b, e, e.zip64, if e.zip64 { 20 } else { 0 });
    b.extend_from_slice(e.name.as_bytes());
    if e.zip64 {
        p16(&mut b, 1);
        p16(&mut b, 16);
        p64(&mut b, e.len);
        p64(&mut b, e.packed);
    }
    b
}

fn body(w: &mut (impl Write + Seek), e: &mut Entry, tick: &mut dyn FnMut(u64)) -> Result<()> {
    let mut f = File::open(&e.path)?;
    let mut inp = vec![0u8; 256 << 10];
    let mut out = vec![0u8; 256 << 10];
    let mut z = (e.method == 8).then(|| Box::new(CompressorOxide::new(create_comp_flags_from_zip_params(6, -15, 0))));
    let mut sum = !0u32;
    e.len = 0;
    e.packed = 0;
    loop {
        let n = f.read(&mut inp)?;
        sum = crc(sum, &inp[..n]);
        e.len += n as u64;
        match &mut z {
            None => {
                w.write_all(&inp[..n])?;
                e.packed += n as u64;
            }
            Some(z) => {
                let mut from = 0;
                loop {
                    let (s, used, made) = compress(z, &inp[from..n], &mut out, if n == 0 { TDEFLFlush::Finish } else { TDEFLFlush::None });
                    from += used;
                    w.write_all(&out[..made])?;
                    e.packed += made as u64;
                    match s {
                        TDEFLStatus::Done => break,
                        TDEFLStatus::Okay if n > 0 && from >= n && made < out.len() => break,
                        TDEFLStatus::Okay => {}
                        _ => return Err(std::io::Error::other("deflate")),
                    }
                }
            }
        }
        tick(n as u64);
        if n == 0 {
            break;
        }
    }
    e.crc = !sum;
    if !e.zip64 && (e.len > BIG - 1 || e.packed > BIG - 1) {
        return Err(std::io::Error::other("the file grew while it was being read"));
    }
    Ok(())
}

/// Packs files and folders into `to`. `progress` gets 0 to 1.
pub fn write(to: &Path, items: &[PathBuf], progress: &mut dyn FnMut(f32)) -> Result<()> {
    let mut all: Vec<Entry> = vec![];
    let mut tops: Vec<String> = vec![];
    for p in items {
        // Two files from different folders may share a name.
        let own = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut name = own.clone();
        let mut n = 2;
        while tops.iter().any(|t| t.eq_ignore_ascii_case(&name)) {
            name = match own.rsplit_once('.') {
                Some((a, b)) if !a.is_empty() => format!("{a} ({n}).{b}"),
                _ => format!("{own} ({n})"),
            };
            n += 1;
        }
        tops.push(name.clone());
        let mut part = vec![];
        walk(p, name, &mut part)?;
        all.append(&mut part);
    }
    all.retain(|e| e.path != to && e.name.len() < 65535);
    let total = all.iter().map(|e| e.len).sum::<u64>().max(1);
    let (mut done, mut shown) = (0u64, 0f32);
    let mut w = BufWriter::with_capacity(256 << 10, File::create(to)?);
    let mut at = 0u64;
    for e in all.iter_mut() {
        e.at = at;
        let mut h = header(e);
        w.write_all(&h)?;
        if !e.dir {
            body(&mut w, e, &mut |n| {
                done += n;
                let f = done as f32 / total as f32;
                if f - shown > 0.02 {
                    shown = f;
                    progress(f.min(1.0));
                }
            })?;
            // The sizes and checksum are known only now.
            h = header(e);
            w.seek(SeekFrom::Start(at))?;
            w.write_all(&h)?;
        }
        at += h.len() as u64 + e.packed;
        w.seek(SeekFrom::Start(at))?;
    }
    let dir_at = at;
    let mut b = vec![];
    for e in &all {
        let far = e.at >= BIG;
        let big = e.zip64 || far;
        b.extend_from_slice(b"PK\x01\x02");
        p16(&mut b, 45);
        common(&mut b, e, big, if big { 28 } else { 0 });
        p16(&mut b, 0); // comment
        p16(&mut b, 0); // disk
        p16(&mut b, 0); // internal attributes
        p32(&mut b, e.attrs);
        p32(&mut b, if big { u32::MAX } else { e.at as u32 });
        b.extend_from_slice(e.name.as_bytes());
        if big {
            p16(&mut b, 1);
            p16(&mut b, 24);
            p64(&mut b, e.len);
            p64(&mut b, e.packed);
            p64(&mut b, e.at);
        }
    }
    let (n, size) = (all.len() as u64, b.len() as u64);
    if n >= 0xffff || dir_at >= BIG || size >= BIG {
        let end = dir_at + size;
        b.extend_from_slice(b"PK\x06\x06");
        p64(&mut b, 44);
        p16(&mut b, 45);
        p16(&mut b, 45);
        p32(&mut b, 0);
        p32(&mut b, 0);
        p64(&mut b, n);
        p64(&mut b, n);
        p64(&mut b, size);
        p64(&mut b, dir_at);
        b.extend_from_slice(b"PK\x06\x07");
        p32(&mut b, 0);
        p64(&mut b, end);
        p32(&mut b, 1);
    }
    b.extend_from_slice(b"PK\x05\x06");
    p32(&mut b, 0);
    p16(&mut b, n.min(0xffff) as u16);
    p16(&mut b, n.min(0xffff) as u16);
    p32(&mut b, size.min(BIG) as u32);
    p32(&mut b, dir_at.min(BIG) as u32);
    p16(&mut b, 0);
    w.write_all(&b)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum() {
        assert_eq!(!crc(!0, b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn dates() {
        // 2026-12-24 13:56:10 and 2000-02-29 00:00:00, as FILETIME.
        let ft = |unix: u64| (unix + 11_644_473_600) * 10_000_000;
        assert_eq!(dos(ft(1_798_120_570)), (46 << 9 | 12 << 5 | 24) << 16 | 13 << 11 | 56 << 5 | 5);
        assert_eq!(dos(ft(951_782_400)), (20 << 9 | 2 << 5 | 29) << 16);
        assert_eq!(dos(0), 0x21 << 16);
    }

    #[test]
    fn round_trip() {
        let d = std::env::temp_dir().join("notch-unit").join("zip");
        let _ = std::fs::create_dir_all(d.join("in"));
        let data: Vec<u8> = (0..700_000u32).map(|i| (i / 7 ^ i.wrapping_mul(2654435761) >> 29) as u8).collect();
        std::fs::write(d.join("a \u{1F600}.txt"), &data).unwrap();
        std::fs::write(d.join("in").join("b.bin"), b"").unwrap();
        let z = d.join("out.zip");
        write(&z, &[d.join("a \u{1F600}.txt"), d.join("in")], &mut |_| {}).unwrap();
        let b = std::fs::read(&z).unwrap();
        let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize;
        assert_eq!(u16_at(b.len() - 12), 3);
        let start = 30 + u16_at(26) + u16_at(28);
        assert!(!b[30..].starts_with(b"./"));
        let raw = miniz_oxide::inflate::decompress_to_vec(&b[start..start + u32_at(18)]).unwrap();
        assert!(raw == data);
        assert_eq!(u32_at(14), !crc(!0, &data) as usize);
    }
}
