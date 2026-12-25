//! Gets the speech model, once. It is checked against its known fingerprint before it is used.

use crate::{model, Notch, Reply};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Security::Cryptography::*;

// OpenAI's Whisper "small", packed by the whisper.cpp project (both MIT). A fixed version.
const URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small-q8_0.bin";
const SIZE: u64 = 264_464_607;
const SHA: &str = "49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f";

fn url() -> String {
    #[cfg(feature = "dev")]
    if let Ok(u) = std::env::var("NOTCH_VOICE_URL") {
        return u;
    }
    URL.into()
}

pub fn run(notch: &Notch, to: &Path) -> Result<(), String> {
    let dir = to.parent().ok_or("No folder for the speech model")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let part = to.with_extension("download");
    let have = || part.metadata().map_or(0, |m| m.len());
    if have() > SIZE {
        let _ = std::fs::remove_file(&part);
    }
    if have() < SIZE {
        // Part of Windows, and goes on where it was interrupted.
        let curl = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into()) + "\\System32\\curl.exe";
        let mut c = Command::new(curl).args(["-sSfL", "--proto", "=https,http", "--retry", "3", "--connect-timeout", "15", "-C", "-", "-o"]).arg(&part).arg(url()).stdin(Stdio::null()).creation_flags(0x0800_0000).spawn().map_err(|_| "Windows' own downloader is missing".to_string())?;
        let ended = loop {
            if let Ok(Some(e)) = c.try_wait() {
                break e;
            }
            if notch.say("load", &format!("{:.3}", have() as f32 / SIZE as f32)) != Reply::Go {
                let _ = c.kill();
                let _ = c.wait();
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        if !ended.success() {
            return Err(match ended.code() {
                Some(5 | 6 | 7 | 28 | 35) => "No connection to the internet. Try again later, it goes on from here".into(),
                Some(23) => "The disk is full".into(),
                c => format!("The download stopped ({}). Try again, it goes on from here", c.unwrap_or(-1)),
            });
        }
    }
    notch.say("load", "1");
    if have() != SIZE || sha(&part).as_deref() != Some(SHA) {
        let _ = std::fs::remove_file(&part);
        return Err("The download was damaged and has been thrown away. Please try again".into());
    }
    model::convert(&part, to).map_err(|e| format!("The speech model couldn't be saved: {e}"))?;
    let _ = std::fs::remove_file(&part);
    notch.say("got", "");
    Ok(())
}

fn sha(f: &Path) -> Option<String> {
    let mut f = std::fs::File::open(f).ok()?;
    unsafe {
        let mut a = BCRYPT_ALG_HANDLE::default();
        BCryptOpenAlgorithmProvider(&mut a, BCRYPT_SHA256_ALGORITHM, PCWSTR::null(), Default::default()).ok().ok()?;
        let mut h = BCRYPT_HASH_HANDLE::default();
        BCryptCreateHash(a, &mut h, None, None, 0).ok().ok()?;
        let mut b = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut b).ok()?;
            if n == 0 {
                break;
            }
            BCryptHashData(h, &b[..n], 0).ok().ok()?;
        }
        let mut out = [0u8; 32];
        BCryptFinishHash(h, &mut out, 0).ok().ok()?;
        let _ = BCryptDestroyHash(h);
        let _ = BCryptCloseAlgorithmProvider(a, 0);
        Some(out.iter().map(|b| format!("{b:02x}")).collect())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fingerprint_is_right() {
        let f = std::env::temp_dir().join(format!("notch-sha-{}", std::process::id()));
        std::fs::write(&f, "abc").unwrap();
        let s = super::sha(&f);
        std::fs::remove_file(&f).unwrap();
        assert_eq!(s.as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    }
}
