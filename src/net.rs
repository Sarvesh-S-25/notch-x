//! Three small lookups, each run in a helper process and only when asked for:
//! lyrics (lrclib.net), exchange rates (frankfurter.dev) and weather (open-meteo.com).

use crate::util::{self, json_num, json_str, Say};
use windows::core::*;
use windows::Win32::Networking::WinHttp::*;

struct H(*mut std::ffi::c_void);
impl Drop for H {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn get(host: &str, path: &str) -> Option<String> {
    String::from_utf8(fetch(host, path, 2_000_000)?).ok()
}

/// Everything at an address, or nothing: never a part of it.
pub fn fetch(host: &str, path: &str, most: usize) -> Option<Vec<u8>> {
    unsafe {
        let ok = |p: *mut std::ffi::c_void| (!p.is_null()).then_some(H(p));
        let s = ok(WinHttpOpen(w!("Notch/1.0"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
        let _ = WinHttpSetTimeouts(s.0, 5000, 5000, 8000, 10000);
        let c = ok(WinHttpConnect(s.0, &HSTRING::from(host), 443, 0))?;
        let r = ok(WinHttpOpenRequest(c.0, w!("GET"), &HSTRING::from(path), None, None, std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(r.0, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut()).ok()?;
        let (mut code, mut n) = (0u32, 4u32);
        WinHttpQueryHeaders(r.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, None, Some(&mut code as *mut _ as *mut _), &mut n, std::ptr::null_mut()).ok()?;
        if code != 200 {
            return None;
        }
        let mut out = vec![];
        let mut buf = vec![0u8; 16384];
        loop {
            let mut got = 0;
            WinHttpReadData(r.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut got).ok()?;
            if got == 0 {
                return Some(out);
            }
            if out.len() + got as usize > most {
                return None;
            }
            out.extend_from_slice(&buf[..got as usize]);
        }
    }
}

pub fn lyrics_path(title: &str, artist: &str) -> std::path::PathBuf {
    util::cache_dir("lyrics").join(format!("{:016x}.lrc", util::hash(&format!("{title}\n{artist}").to_lowercase())))
}

/// "(feat. X)", "[Remastered]" and "- Single" hide songs from the lyrics search.
fn plain_title(t: &str) -> String {
    let mut s = t.to_string();
    for (o, c) in [('(', ')'), ('[', ']')] {
        while let (Some(a), Some(b)) = (s.find(o), s.find(c)) {
            if a == 0 || b < a {
                break;
            }
            s.replace_range(a..=b, "");
        }
    }
    s.split(" - ").next().unwrap_or(&s).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn lyrics(title: &str, artist: &str, album: &str, secs: i64) {
    let host = "lrclib.net";
    let first = artist.split([',', '&']).next().unwrap_or(artist).trim();
    let found = get(host, &format!("/api/get?track_name={}&artist_name={}&album_name={}&duration={secs}", enc(title), enc(artist), enc(album)))
        .and_then(|d| json_str(&d, "syncedLyrics"))
        .or_else(|| {
            let d = get(host, &format!("/api/search?track_name={}&artist_name={}", enc(&plain_title(title)), enc(first)))?;
            // Results come as one array; take the timed version closest in length.
            d.split("{\"id\"").skip(1).filter_map(|r| Some(((json_num(r, "duration")? as i64 - secs).abs(), json_str(r, "syncedLyrics")?))).filter(|(off, _)| *off <= 6 || secs == 0).min_by_key(|r| r.0).map(|r| r.1)
        });
    // An empty file records that there are none, so the same song isn't looked up again.
    crate::store::write_to(&lyrics_path(title, artist), found.unwrap_or_default().as_bytes());
    util::say(Say::Lyrics, "");
}

/// "[01:02.50] words" lines as milliseconds and text.
pub fn parse_lrc(s: &str) -> Vec<(i64, String)> {
    let mut v = vec![];
    for l in s.lines() {
        let mut rest = l.trim();
        let mut at = vec![];
        while let Some((t, r)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            if let Some((m, s)) = t.split_once(':') {
                if let (Ok(m), Ok(s)) = (m.parse::<i64>(), s.parse::<f64>()) {
                    at.push(m * 60_000 + (s * 1000.0) as i64);
                }
            }
            rest = r.trim_start();
        }
        v.extend(at.into_iter().map(|t| (t, rest.trim().to_string())));
    }
    v.sort_by_key(|l| l.0);
    v
}

pub fn rates_path() -> std::path::PathBuf {
    util::cache_dir("net").join("rates.txt")
}

pub fn rates() {
    if let Some(d) = get("api.frankfurter.dev", "/v1/latest?base=EUR") {
        if let Some((_, r)) = d.split_once("\"rates\":{") {
            let date = json_str(&d, "date").unwrap_or_default();
            let body = r.trim_end_matches(['}', '\n']).replace(',', "\n").replace(['"', ' '], "").replace(':', "=");
            crate::store::write_to(&rates_path(), format!("date={date}\nEUR=1\n{body}\n").as_bytes());
        }
    }
    util::say(Say::Rates, "");
}

/// The converted amount and the date of the rate.
pub fn exchange(n: f64, from: &str, to: &str) -> Option<(f64, String)> {
    let t = std::fs::read_to_string(rates_path()).ok()?;
    let f = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=').map(str::to_string));
    let (a, b): (f64, f64) = (f(from)?.parse().ok()?, f(to)?.parse().ok()?);
    Some((n / a * b, f("date").unwrap_or_default()))
}

pub fn stale(p: &std::path::Path, hours: u64) -> bool {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|e| e.as_secs() > hours * 3600)
}

pub fn weather_path() -> std::path::PathBuf {
    util::cache_dir("net").join("weather.txt")
}

/// Saves "temperature|code|is day|low|high|place".
pub fn weather(city: &str) {
    let r = (|| {
        let g = get("geocoding-api.open-meteo.com", &format!("/v1/search?name={}&count=1", enc(city)))?;
        let (la, lo) = (json_num(&g, "latitude")?, json_num(&g, "longitude")?);
        let place = json_str(&g, "name")?;
        let w = get("api.open-meteo.com", &format!("/v1/forecast?latitude={la}&longitude={lo}&current=temperature_2m,weather_code,is_day&daily=temperature_2m_max,temperature_2m_min&forecast_days=1&timezone=auto"))?;
        let cur = &w[w.find("\"current\":")?..];
        let day = &w[w.find("\"daily\":")?..];
        let one = |k: &str| -> Option<f64> { day.split_once(&format!("\"{k}\":["))?.1.split([',', ']']).next()?.parse().ok() };
        Some(format!("{}|{}|{}|{}|{}|{place}", json_num(cur, "temperature_2m")?, json_num(cur, "weather_code")?, json_num(cur, "is_day")?, one("temperature_2m_min")?, one("temperature_2m_max")?))
    })();
    match r {
        Some(r) => {
            crate::store::write_to(&weather_path(), r.as_bytes());
            util::say(Say::Weather, "");
        }
        None => drop(util::say(Say::Failed, &format!("No weather found for {city}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lrc_lines() {
        let v = parse_lrc("[ar:x]\n[00:12.50] one\n[00:01.00][00:20.00]two\n[00:05.00]");
        assert_eq!(v.iter().map(|l| (l.0, l.1.as_str())).collect::<Vec<_>>(), [(1000, "two"), (5000, ""), (12500, "one"), (20000, "two")]);
    }
    #[test]
    fn titles() {
        assert_eq!(plain_title("Levitating (feat. DaBaby) [Remix]"), "Levitating");
        assert_eq!(plain_title("(Sittin' On) The Dock"), "(Sittin' On) The Dock");
        assert_eq!(plain_title("Halo - Single"), "Halo");
    }
}
