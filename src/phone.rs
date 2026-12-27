//! Files, photos and text from a phone, over the Wi-Fi both are on.
//!
//! A phone gets here in two ways. The code on the Phone page opens a small page in its browser. And
//! the LocalSend app (localsend.org) finds this PC by itself, speaking the open LocalSend protocol 2.
//! All listening happens in `notch --phone`, a process of its own: the notch only hears what arrived.

use crate::json::{quoted, Json};
use crate::util::{self, Say};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const SEP: char = '\u{1f}';
/// Where LocalSend looks. If its own app runs here too, the next free one is used.
const PORT: u16 = 53317;
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
/// A test build stays on this PC, so Windows has no reason to ask about it.
const DOOR: Ipv4Addr = if cfg!(feature = "dev") { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
/// How long a question stays before it counts as no.
pub const PATIENCE: u64 = 45;
const ANSWER: u32 = WM_APP + 10;
const RULE: &str = "Notch phone";
const MOST_TEXT: u64 = 1_000_000;

// ---- in the notch ----

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum State {
    #[default]
    Off,
    Start,
    On,
    /// Windows' firewall still has to be told.
    Wall,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Ask {
    to: isize,
    pub who: String,
    pub what: String,
    /// It proved who it is, so it can be let in for good.
    pub sure: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Reply {
    Yes = 1,
    No,
    Always,
}

#[derive(Default)]
pub struct Phone {
    pub state: State,
    pub url: String,
    /// The code to scan, row by row, and how many squares a row has.
    pub code: (Vec<bool>, usize),
    /// How much of a transfer is here, and what it is.
    pub load: Option<(f32, String)>,
    /// Phones that are always let in.
    pub known: usize,
    pub problem: Option<String>,
    child: Option<Child>,
}

pub enum News {
    Nothing,
    Ask(Ask),
    /// The phone gave up waiting.
    Never,
    Got(String, Vec<String>),
    Text(String, String),
    Problem(String),
}

pub fn pc() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into())
}

impl Phone {
    /// `ask` allows Windows' own question about the firewall, so only after a click.
    pub fn start(&mut self, ask: bool) {
        self.stop();
        self.problem = None;
        let Ok(exe) = std::env::current_exe() else { return };
        let c = std::process::Command::new(exe).args(["--phone", &std::process::id().to_string(), if ask { "ask" } else { "" }]).creation_flags(util::NO_WINDOW).spawn();
        self.state = if c.is_ok() { State::Start } else { State::Off };
        self.child = c.ok();
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.state = State::Off;
        self.load = None;
        self.url.clear();
        self.code = Default::default();
    }

    /// True once, if the helper is gone without having said so.
    pub fn lost(&mut self) -> bool {
        if !self.child.as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None))) {
            return false;
        }
        self.child = None;
        self.load = None;
        if self.state == State::Wall {
            return false;
        }
        self.state = State::Off;
        self.problem = Some("Receiving stopped by itself".into());
        true
    }

    pub fn look(&mut self) {
        self.known = known().len();
    }

    pub fn told(&mut self, s: &str) -> News {
        let mut v = s.split(SEP);
        // One that was stopped may still have something to say.
        if self.child.as_ref().map(|c| c.id().to_string()).as_deref() != v.next() {
            return News::Nothing;
        }
        let what = v.next().unwrap_or("");
        let v: Vec<&str> = v.collect();
        let at = |i: usize| v.get(i).copied().unwrap_or("").to_string();
        match what {
            "on" => {
                self.state = State::On;
                self.url = at(0);
                self.code = code(&self.url);
            }
            "wall" => self.state = State::Wall,
            "ask" => return News::Ask(Ask { to: at(0).parse().unwrap_or(0), sure: at(1) == "1", who: at(2), what: at(3) }),
            "never" => return News::Never,
            "load" => self.load = Some((at(0).parse().unwrap_or(0.0), at(1))),
            "idle" => self.load = None,
            "got" => {
                self.load = None;
                return News::Got(at(0), v[1.min(v.len())..].iter().map(|s| s.to_string()).collect());
            }
            "text" => return News::Text(at(0), at(1)),
            "error" => return News::Problem(at(0)),
            _ => {}
        }
        News::Nothing
    }
}

impl Ask {
    pub fn open(&self) -> bool {
        unsafe { IsWindow(Some(HWND(self.to as *mut _))).as_bool() }
    }
    pub fn reply(&self, r: Reply) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.to as *mut _)), ANSWER, WPARAM(r as usize), LPARAM(0));
        }
    }
}

fn code(url: &str) -> (Vec<bool>, usize) {
    // Without an address there is nothing to scan.
    let Some(q) = (!url.is_empty()).then(|| qrcodegen::QrCode::encode_text(url, qrcodegen::QrCodeEcc::Medium).ok()).flatten() else { return Default::default() };
    let n = q.size();
    ((0..n * n).map(|i| q.get_module(i % n, i / n)).collect(), n as usize)
}

/// A web address and nothing else.
pub fn link(s: &str) -> Option<&str> {
    let s = s.trim();
    let l = s.get(..8)?.to_ascii_lowercase();
    ((l.starts_with("http://") || l == "https://") && s.len() < 2000 && !s.contains(|c: char| c.is_whitespace() || c.is_control() || c == '"')).then_some(s)
}

fn own(name: &str) -> PathBuf {
    let d = util::data_dir().join("phone");
    let _ = std::fs::create_dir_all(&d);
    d.join(name)
}

/// Fingerprints of the phones that needn't ask.
fn known() -> Vec<String> {
    std::fs::read_to_string(own("known.txt")).unwrap_or_default().lines().filter_map(|l| l.split(' ').next()).filter(|f| f.len() == 64).map(String::from).collect()
}

pub fn forget() {
    let _ = std::fs::remove_file(own("known.txt"));
}

// ---- the helper ----

fn tell(what: &str, rest: &[&str]) -> usize {
    let mut s = format!("{}{SEP}{what}", std::process::id());
    for r in rest {
        s.push(SEP);
        s.push_str(&r.replace(SEP, " "));
    }
    util::said(Say::Phone, &s)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a phone was allowed to send.
struct Session {
    from: IpAddr,
    who: String,
    files: HashMap<String, Due>,
    seen: Instant,
}

#[derive(Clone)]
struct Due {
    token: String,
    name: String,
    sha: Option<String>,
}

#[derive(Default)]
struct Flow {
    /// Bytes that were announced and that arrived, since it was last quiet.
    due: u64,
    here: u64,
    active: usize,
    /// The file that got the latest bytes.
    name: String,
    last: Option<Instant>,
    /// Files the web page still has to send.
    more: usize,
    got: Vec<(String, String)>,
}

struct Me {
    port: u16,
    code: String,
    print: String,
    tls: Arc<rustls::ServerConfig>,
    call: Arc<rustls::ClientConfig>,
    ip: Mutex<Option<Ipv4Addr>>,
    sessions: Mutex<HashMap<String, Session>>,
    flow: Mutex<Flow>,
    /// Who is being asked about, and whether they have left.
    asking: Mutex<Option<IpAddr>>,
    left: AtomicBool,
}

static ME: OnceLock<Me> = OnceLock::new();
static BUSY: AtomicUsize = AtomicUsize::new(0);

fn me() -> &'static Me {
    ME.get().unwrap()
}

fn random(n: usize) -> String {
    use ring::rand::SecureRandom;
    let mut b = vec![0u8; n];
    if ring::rand::SystemRandom::new().fill(&mut b).is_err() {
        std::process::exit(1);
    }
    // 32 signs, none of which look like another.
    b.iter().map(|b| b"abcdefghijkmnpqrstuvwxyz23456789"[*b as usize % 32] as char).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect()
}

fn print_of(cert: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, cert).as_ref())
}

pub fn run(args: &[String]) {
    // It never outlives the notch it belongs to.
    let parent: u32 = args.first().and_then(|a| a.parse().ok()).unwrap_or(0);
    let Ok(h) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, parent) }) else { return };
    let h = h.0 as isize;
    std::thread::spawn(move || unsafe {
        WaitForSingleObject(HANDLE(h as *mut _), INFINITE);
        std::process::exit(0);
    });
    if !let_in() && !(args.get(1).is_some_and(|a| a == "ask") && elevate() && let_in()) {
        tell("wall", &[]);
        return;
    }
    let Some((cert, key)) = identity() else {
        tell("error", &["This PC's certificate for phones couldn't be made"]);
        return;
    };
    let print = print_of(&cert);
    let Some((tls, call)) = tls(cert, key) else { return };
    let Some((l, port)) = (PORT..PORT + 6).find_map(|p| Some((TcpListener::bind((DOOR, p)).ok()?, p))) else {
        tell("error", &["Another program holds the place where phones are listened for"]);
        return;
    };
    let code = std::fs::read_to_string(own("code")).ok().filter(|c| c.len() == 12 && c.bytes().all(|b| b.is_ascii_alphanumeric())).unwrap_or_else(|| {
        let c = random(12);
        let _ = std::fs::write(own("code"), &c);
        c
    });
    let _ = ME.set(Me { port, code, print, tls, call, ip: Mutex::new(None), sessions: Default::default(), flow: Default::default(), asking: Mutex::new(None), left: AtomicBool::new(false) });
    // Halves that a crash or a switch-off left behind.
    for f in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
        if f.file_name().to_string_lossy().starts_with(".notch-") {
            let _ = std::fs::remove_file(f.path());
        }
    }
    std::thread::spawn(air);
    std::thread::spawn(watch);
    for s in l.incoming() {
        let Ok(s) = s else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        // More than a phone ever opens. The rest are turned away.
        if BUSY.fetch_add(1, Ordering::Relaxed) >= 32 {
            BUSY.fetch_sub(1, Ordering::Relaxed);
            continue;
        }
        let run = move || {
            let _ = serve(s);
            BUSY.fetch_sub(1, Ordering::Relaxed);
        };
        if std::thread::Builder::new().stack_size(512 * 1024).spawn(run).is_err() {
            BUSY.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Follows the PC from one network to the next, and reports what has arrived once it is all there.
fn watch() {
    let mut ip = None;
    let mut looked: Option<Instant> = None;
    let mut shown = 0;
    loop {
        if looked.is_none_or(|t| t.elapsed().as_secs() >= 3) {
            let now = my_ip();
            if now != ip || looked.is_none() {
                ip = now;
                *lock(&me().ip) = ip;
                let url = ip.map_or(String::new(), |i| format!("http://{i}:{}/{}", me().port, me().code));
                tell("on", &[&url]);
                crate::sys::trim();
            }
            looked = Some(Instant::now());
        }
        let waits = {
            let mut s = lock(&me().sessions);
            s.retain(|_, s| s.seen.elapsed().as_secs() < 90);
            !s.is_empty()
        };
        let mut f = lock(&me().flow);
        let quiet = f.last.map_or(0, |l| l.elapsed().as_millis());
        let busy = f.last.is_some();
        if busy && f.active == 0 && quiet > 700 && (quiet > 20_000 || (f.more == 0 && !waits)) {
            let got = std::mem::take(&mut *f).got;
            drop(f);
            if let Some((who, _)) = got.first() {
                let mut v = vec![who.as_str()];
                v.extend(got.iter().map(|g| g.1.as_str()));
                tell("got", &v);
            } else {
                tell("idle", &[]);
            }
            crate::sys::trim();
        } else {
            let (p, here, name) = (f.here as f64 / f.due.max(f.here).max(1) as f64, f.here, f.name.clone());
            drop(f);
            // Told from here and not while saving, so that never waits for the notch.
            if busy && here != shown && here > 0 {
                shown = here;
                tell("load", &[&format!("{p:.3}"), &name]);
            }
        }
        std::thread::sleep(Duration::from_millis(if busy { 120 } else { 400 }));
    }
}

/// This PC's address on the Wi-Fi or cable that leads out. Tunnels and virtual networks don't count.
fn my_ip() -> Option<Ipv4Addr> {
    if cfg!(feature = "dev") {
        return Some(Ipv4Addr::LOCALHOST);
    }
    let mut n = 16 * 1024u32;
    unsafe {
        let mut b: Vec<u64>;
        loop {
            b = vec![0; n as usize / 8 + 1];
            let r = GetAdaptersAddresses(AF_INET.0 as u32, GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER, None, Some(b.as_mut_ptr() as *mut _), &mut n);
            match WIN32_ERROR(r) {
                ERROR_SUCCESS => break,
                ERROR_BUFFER_OVERFLOW if n < 1_000_000 => {}
                _ => return None,
            }
        }
        let mut best: Option<(u32, Ipv4Addr)> = None;
        let mut a = b.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(x) = a.as_ref() {
            a = x.Next;
            let real = [IF_TYPE_IEEE80211, IF_TYPE_ETHERNET_CSMACD].contains(&x.IfType);
            if x.OperStatus != IfOperStatusUp || !real || x.FirstGatewayAddress.is_null() {
                continue;
            }
            let Some(u) = x.FirstUnicastAddress.as_ref() else { continue };
            let Some(s) = (u.Address.lpSockaddr as *const SOCKADDR_IN).as_ref() else { continue };
            let ip = Ipv4Addr::from(s.sin_addr.S_un.S_addr.to_ne_bytes());
            if best.is_none_or(|b| x.Ipv4Metric < b.0) {
                best = Some((x.Ipv4Metric, ip));
            }
        }
        best.map(|b| b.1)
    }
}

// ---- Windows' firewall ----

/// Whether the firewall lets phones reach this program. Reading its rules needs no rights.
fn let_in() -> bool {
    if cfg!(feature = "dev") {
        return std::env::var_os("NOTCH_WALL").is_none();
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = exe.to_string_lossy().to_lowercase();
    let mut ok = false;
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, w!("SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy\\FirewallRules"), None, KEY_READ, &mut k).is_err() {
            return false;
        }
        let (mut name, mut data) = (vec![0u16; 1024], vec![0u16; 16 * 1024]);
        for i in 0.. {
            let (mut n, mut d) = (name.len() as u32, data.len() as u32 * 2);
            match RegEnumValueW(k, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, Some(data.as_mut_ptr() as *mut u8), Some(&mut d)) {
                ERROR_SUCCESS => {}
                ERROR_MORE_DATA => continue,
                _ => break,
            }
            match rule(&String::from_utf16_lossy(&data[..d as usize / 2]), &exe) {
                Some(true) => ok = true,
                // One that blocks beats any that allows.
                Some(false) => {
                    ok = false;
                    break;
                }
                None => {}
            }
        }
        let _ = RegCloseKey(k);
    }
    ok
}

/// What one rule says about this program: let in, keep out, or nothing.
fn rule(r: &str, exe: &str) -> Option<bool> {
    let get = |k: &str| r.trim_end_matches('\0').split('|').find_map(|p| p.strip_prefix(k)?.strip_prefix('='));
    if get("App")?.to_lowercase() != exe || get("Dir") != Some("In") || get("Active") != Some("TRUE") {
        return None;
    }
    match get("Action") {
        Some("Block") => Some(false),
        Some("Allow") if get("Name") == Some(RULE) => Some(true),
        _ => None,
    }
}

/// Runs `--phone-allow` as administrator, which is where Windows asks.
fn elevate() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = HSTRING::from(exe.as_os_str());
    let mut i = SHELLEXECUTEINFOW { cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC, lpVerb: w!("runas"), lpFile: PCWSTR(exe.as_ptr()), lpParameters: w!("--phone-allow"), nShow: SW_HIDE.0, ..Default::default() };
    unsafe {
        if ShellExecuteExW(&mut i).is_err() || i.hProcess.is_invalid() {
            return false;
        }
        WaitForSingleObject(i.hProcess, 30_000);
        let _ = CloseHandle(i.hProcess);
    }
    true
}

/// The one thing that needs an administrator: a rule that lets this program, and only from the same network, be reached.
pub fn allow() {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut b = [0u16; 260];
    let n = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut b)) } as usize;
    let netsh = PathBuf::from(String::from_utf16_lossy(&b[..n])).join("netsh.exe");
    let program = format!("program={}", exe.display());
    let run = |a: &[&str]| drop(std::process::Command::new(&netsh).args(["advfirewall", "firewall"]).args(a).creation_flags(util::NO_WINDOW).status());
    run(&["delete", "rule", "name=all", &program]);
    run(&["add", "rule", &format!("name={RULE}"), "dir=in", "action=allow", &program, "remoteip=localsubnet", "profile=any"]);
}

// ---- who this PC is ----

/// The certificate phones know this PC by, made once.
fn identity() -> Option<(Vec<u8>, Vec<u8>)> {
    if let (Ok(c), Ok(k)) = (std::fs::read(own("cert.der")), std::fs::read(own("key.der"))) {
        if rcgen::KeyPair::try_from(k.as_slice()).is_ok() && !c.is_empty() {
            return Some((c, k));
        }
    }
    let k = rcgen::KeyPair::generate().ok()?;
    let mut p = rcgen::CertificateParams::default();
    p.distinguished_name = rcgen::DistinguishedName::new();
    p.distinguished_name.push(rcgen::DnType::CommonName, "LocalSend User");
    let c = p.self_signed(&k).ok()?;
    std::fs::write(own("cert.der"), c.der()).ok()?;
    std::fs::write(own("key.der"), k.serialize_der()).ok()?;
    Some((c.der().to_vec(), k.serialize_der()))
}

/// Everybody signs for themselves here. What counts is that they hold the key to the certificate they show.
#[derive(Debug)]
struct Anyone(Arc<rustls::crypto::CryptoProvider>);

mod trust {
    use super::Anyone;
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{verify_tls12_signature, verify_tls13_signature};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
    use rustls::{DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};

    type Signed = Result<HandshakeSignatureValid, Error>;

    impl ClientCertVerifier for Anyone {
        fn client_auth_mandatory(&self) -> bool {
            false
        }
        fn root_hint_subjects(&self) -> &[DistinguishedName] {
            &[]
        }
        fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, Error> {
            Ok(ClientCertVerified::assertion())
        }
        fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Signed {
            verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Signed {
            verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    impl ServerCertVerifier for Anyone {
        fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Signed {
            verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Signed {
            verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }
}

fn tls(cert: Vec<u8>, key: Vec<u8>) -> Option<(Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>)> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    // The other provider needs a C toolchain with NASM and CMake, for keys no phone here asks for.
    #[allow(deprecated)]
    let p = Arc::new(rustls::crypto::ring::default_provider());
    let any = Arc::new(Anyone(p.clone()));
    let chain = vec![CertificateDer::from(cert)];
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key));
    let mut s = rustls::ServerConfig::builder_with_provider(p.clone()).with_safe_default_protocol_versions().ok()?.with_client_cert_verifier(any.clone()).with_single_cert(chain.clone(), key.clone_key()).ok()?;
    s.alpn_protocols = vec![b"http/1.1".to_vec()];
    let c = rustls::ClientConfig::builder_with_provider(p).with_safe_default_protocol_versions().ok()?.dangerous().with_custom_certificate_verifier(any).with_client_auth_cert(chain, key).ok()?;
    Some((Arc::new(s), Arc::new(c)))
}

// ---- being found ----

fn card(announce: Option<bool>) -> String {
    let mut s = format!("{{\"alias\":{},\"version\":\"2.1\",\"deviceModel\":\"Windows\",\"deviceType\":\"desktop\",\"fingerprint\":\"{}\",\"port\":{},\"protocol\":\"https\",\"download\":false", quoted(&pc()), me().print, me().port);
    if let Some(a) = announce {
        s += &format!(",\"announce\":{a},\"announcement\":{a}");
    }
    s + "}"
}

/// A socket on LocalSend's group. The port is shared, for the app itself may be running too.
fn ear(ip: Ipv4Addr) -> Option<UdpSocket> {
    use std::os::windows::io::{AsRawSocket, FromRawSocket};
    unsafe {
        // The library has to be woken up first, which this does.
        let _ = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0));
        let s = socket(AF_INET.0 as i32, SOCK_DGRAM, IPPROTO_UDP.0).ok()?;
        let u = UdpSocket::from_raw_socket(s.0 as u64);
        setsockopt(s, SOL_SOCKET, SO_REUSEADDR, Some(&1i32.to_ne_bytes()));
        let at = SOCKADDR_IN { sin_family: AF_INET, sin_port: PORT.to_be(), sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(DOOR.octets()) } }, ..Default::default() };
        if bind(s, &at as *const _ as *const SOCKADDR, size_of::<SOCKADDR_IN>() as i32) != 0 {
            return None;
        }
        setsockopt(SOCKET(u.as_raw_socket() as usize), IPPROTO_IP.0, IP_MULTICAST_IF, Some(&ip.octets()));
        u.join_multicast_v4(&GROUP, &ip).ok()?;
        let _ = u.set_multicast_loop_v4(cfg!(feature = "dev"));
        u.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
        Some(u)
    }
}

/// Says hello when the PC joins a network, and answers phones that look around.
fn air() {
    let mut on: Option<(Ipv4Addr, UdpSocket)> = None;
    let mut hello: Vec<Instant> = vec![];
    let mut answered = Instant::now();
    let mut b = vec![0u8; 4096];
    loop {
        let ip = *lock(&me().ip);
        if on.as_ref().map(|o| o.0) != ip {
            on = ip.and_then(|i| Some((i, ear(i)?)));
            hello = [2600, 600, 100].map(|ms| Instant::now() + Duration::from_millis(ms)).into();
        }
        let Some((_, s)) = &on else {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        if hello.last().is_some_and(|t| *t <= Instant::now()) {
            hello.pop();
            let _ = s.send_to(card(Some(true)).as_bytes(), (GROUP, PORT));
        }
        let (n, from) = match s.recv_from(&mut b) {
            Ok(r) => r,
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => continue,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(300));
                on = None;
                continue;
            }
        };
        let Some(d) = std::str::from_utf8(&b[..n]).ok().and_then(Json::parse) else { continue };
        let calls = [d.get("announce"), d.get("announcement")].into_iter().flatten().any(|a| *a == Json::Raw("true".into()));
        if !calls || d.text("fingerprint") == Some(&me().print) || answered.elapsed().as_millis() < 250 {
            continue;
        }
        answered = Instant::now();
        // By the same way for the older ones, and directly, as the protocol wants it.
        let _ = s.send_to(card(Some(false)).as_bytes(), (GROUP, PORT));
        let port = number(&d, "port").filter(|p| (1..65536).contains(p)).unwrap_or(PORT as u64) as u16;
        let safe = d.text("protocol") != Some("http");
        std::thread::spawn(move || register(SocketAddr::new(from.ip(), port), safe));
    }
}

fn register(to: SocketAddr, safe: bool) -> Option<()> {
    let mut s = TcpStream::connect_timeout(&to, Duration::from_millis(1500)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    let body = card(None);
    let msg = format!("POST /api/localsend/v2/register HTTP/1.1\r\nHost: {to}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let mut b = [0u8; 512];
    if safe {
        let c = rustls::ClientConnection::new(me().call.clone(), to.ip().into()).ok()?;
        let mut t = rustls::StreamOwned::new(c, s);
        t.write_all(msg.as_bytes()).ok()?;
        let _ = t.flush();
        let _ = t.read(&mut b);
    } else {
        s.write_all(msg.as_bytes()).ok()?;
        let _ = s.read(&mut b);
    }
    Some(())
}

// ---- just enough HTTP ----

enum Wire {
    Plain(TcpStream),
    Safe(Box<rustls::StreamOwned<rustls::ServerConnection, TcpStream>>),
}

impl Wire {
    fn tcp(&self) -> &TcpStream {
        match self {
            Wire::Plain(s) => s,
            Wire::Safe(s) => &s.sock,
        }
    }
    fn both(&mut self) -> &mut dyn Both {
        match self {
            Wire::Plain(s) => s,
            Wire::Safe(s) => &mut **s,
        }
    }
}

trait Both: Read + Write {}
impl<T: Read + Write> Both for T {}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Body {
    Done,
    Sized(u64),
    /// What is left of this piece, and whether it is the first.
    Pieces(u64, bool),
}

struct Conn<S> {
    s: S,
    buf: Vec<u8>,
    at: usize,
    body: Body,
}

#[derive(Debug, Default)]
struct Req {
    verb: String,
    path: String,
    query: Vec<(String, String)>,
    agent: String,
    size: Option<u64>,
    last: bool,
    wait: bool,
}

impl Req {
    fn q(&self, k: &str) -> &str {
        self.query.iter().find(|q| q.0 == k).map_or("", |q| &q.1)
    }
}

fn bad(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}

fn decode(s: &str, plus: bool) -> String {
    let b = s.as_bytes();
    let (mut o, mut i) = (vec![], 0);
    while i < b.len() {
        let h = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
        match (b[i], h(i + 1), h(i + 2)) {
            (b'%', Some(a), Some(c)) => {
                o.push((a * 16 + c) as u8);
                i += 2;
            }
            (b'+', ..) if plus => o.push(b' '),
            (c, ..) => o.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

impl<S: Read> Conn<S> {
    fn new(s: S) -> Self {
        Conn { s, buf: vec![], at: 0, body: Body::Done }
    }

    fn more(&mut self) -> io::Result<usize> {
        if self.at == self.buf.len() {
            self.buf.clear();
            self.at = 0;
        }
        let n = self.buf.len();
        self.buf.resize(n + 8192, 0);
        let r = self.s.read(&mut self.buf[n..]);
        self.buf.truncate(n + *r.as_ref().unwrap_or(&0));
        r
    }

    fn line(&mut self) -> io::Result<String> {
        let mut from = self.at;
        loop {
            if let Some(i) = self.buf[from..].iter().position(|b| *b == b'\n') {
                let end = from + i;
                let l = String::from_utf8_lossy(&self.buf[self.at..end]).trim_end_matches('\r').to_string();
                self.at = end + 1;
                return Ok(l);
            }
            if self.buf.len() - self.at > 16 * 1024 {
                return Err(bad("line too long"));
            }
            let held = self.buf.len() - self.at;
            if self.more()? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            from = self.at + held;
        }
    }

    /// The next request, or None when the other side has nothing more to ask.
    fn next(&mut self) -> io::Result<Option<Req>> {
        if self.at == self.buf.len() && self.more()? == 0 {
            return Ok(None);
        }
        let first = self.line()?;
        let v: Vec<&str> = first.split(' ').collect();
        let [verb, target, http] = v[..] else { return Err(bad("not a request")) };
        if !http.starts_with("HTTP/1.") {
            return Err(bad("not a request"));
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut r = Req { verb: verb.into(), path: decode(path, false), last: http == "HTTP/1.0", ..Default::default() };
        r.query = query.split('&').filter(|q| !q.is_empty()).map(|q| q.split_once('=').unwrap_or((q, ""))).map(|(k, v)| (decode(k, true), decode(v, true))).collect();
        let mut pieces = false;
        for i in 0.. {
            let l = self.line()?;
            if l.is_empty() {
                break;
            }
            if i > 100 {
                return Err(bad("too many headers"));
            }
            let Some((k, v)) = l.split_once(':') else { return Err(bad("header")) };
            let v = v.trim();
            match k.to_ascii_lowercase().as_str() {
                "content-length" => {
                    let n = v.parse().map_err(|_| bad("length"))?;
                    if r.size.replace(n).is_some_and(|o| o != n) {
                        return Err(bad("length"));
                    }
                }
                "transfer-encoding" if v.eq_ignore_ascii_case("chunked") => pieces = true,
                "transfer-encoding" => return Err(bad("encoding")),
                "connection" => r.last |= v.to_ascii_lowercase().contains("close"),
                "expect" => r.wait = v.eq_ignore_ascii_case("100-continue"),
                "user-agent" => r.agent = v.into(),
                _ => {}
            }
        }
        if pieces {
            r.size = None;
        }
        self.body = if pieces { Body::Pieces(0, true) } else { r.size.filter(|n| *n > 0).map_or(Body::Done, Body::Sized) };
        Ok(Some(r))
    }

    fn some(&mut self, out: &mut [u8], most: u64) -> io::Result<usize> {
        let n = out.len().min(most.min(usize::MAX as u64) as usize);
        let held = self.buf.len() - self.at;
        let n = if held > 0 {
            let n = n.min(held);
            out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
            self.at += n;
            n
        } else {
            self.s.read(&mut out[..n])?
        };
        // It was to be more than this.
        if n == 0 { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(n) }
    }

    /// Some of the body; 0 at its end. A connection that breaks off is an error, never an end.
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self.body {
            Body::Done => Ok(0),
            Body::Sized(left) => {
                let n = self.some(out, left)?;
                self.body = if left == n as u64 { Body::Done } else { Body::Sized(left - n as u64) };
                Ok(n)
            }
            Body::Pieces(0, first) => {
                if !first && !self.line()?.is_empty() {
                    return Err(bad("piece"));
                }
                let l = self.line()?;
                let n = u64::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16).map_err(|_| bad("piece"))?;
                if n == 0 {
                    for _ in 0..50 {
                        if self.line()?.is_empty() {
                            self.body = Body::Done;
                            return Ok(0);
                        }
                    }
                    return Err(bad("trailers"));
                }
                self.body = Body::Pieces(n, false);
                self.read(out)
            }
            Body::Pieces(left, _) => {
                let n = self.some(out, left)?;
                self.body = Body::Pieces(left - n as u64, false);
                Ok(n)
            }
        }
    }

    fn all(&mut self, most: u64) -> io::Result<Vec<u8>> {
        let (mut o, mut b) = (vec![], vec![0u8; 16 * 1024]);
        loop {
            match self.read(&mut b)? {
                0 => return Ok(o),
                n if o.len() as u64 + n as u64 > most => return Err(bad("too long")),
                n => o.extend_from_slice(&b[..n]),
            }
        }
    }
}

impl Read for Wire {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.both().read(b)
    }
}

struct Out(u16, &'static str, Vec<u8>);

fn json(code: u16, s: String) -> Out {
    Out(code, "application/json", s.into_bytes())
}

/// An answer without content, or with the message LocalSend shows.
fn plain(code: u16, why: &str) -> Out {
    if why.is_empty() { Out(code, "", vec![]) } else { json(code, format!("{{\"message\":{}}}", quoted(why))) }
}

fn send(w: &mut Wire, o: &Out, last: bool) -> io::Result<()> {
    let word = match o.0 { 200 => "OK", 204 => "No Content", 400 => "Bad Request", 403 => "Forbidden", 404 => "Not Found", 409 => "Conflict", 413 => "Content Too Large", 422 => "Unprocessable Content", 507 => "Insufficient Storage", _ => "Error" };
    let mut h = format!("HTTP/1.1 {} {word}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n", o.0);
    if o.0 != 204 {
        h += &format!("Content-Length: {}\r\n", o.2.len());
    }
    if !o.1.is_empty() {
        h += &format!("Content-Type: {}\r\n", o.1);
    }
    if o.1.starts_with("text/html") {
        h += "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'\r\nReferrer-Policy: no-referrer\r\n";
    }
    h += if last { "Connection: close\r\n\r\n" } else { "Connection: keep-alive\r\n\r\n" };
    let mut b = h.into_bytes();
    b.extend_from_slice(&o.2);
    w.both().write_all(&b)?;
    w.both().flush()
}

fn near(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(i) if i.is_private() || i.is_link_local() || i.is_loopback() || (i.octets()[0] == 100 && i.octets()[1] & 0xc0 == 64))
}

fn serve(s: TcpStream) -> io::Result<()> {
    let from = s.peer_addr()?.ip();
    if !near(from) {
        return Ok(());
    }
    // A phone that has to fetch a photo from its cloud first goes quiet for a while.
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    s.set_write_timeout(Some(Duration::from_secs(20)))?;
    let _ = s.set_nodelay(true);
    let mut b = [0u8; 1];
    if s.peek(&mut b)? == 0 {
        return Ok(());
    }
    // Both kinds come in at one door: an encrypted greeting starts with this byte, a request never does.
    let mut print = None;
    let wire = if b[0] == 0x16 {
        let mut t = rustls::StreamOwned::new(rustls::ServerConnection::new(me().tls.clone()).map_err(io::Error::other)?, s);
        while t.conn.is_handshaking() {
            t.conn.complete_io(&mut t.sock)?;
        }
        print = t.conn.peer_certificates().and_then(|c| c.first()).map(|c| print_of(c));
        Wire::Safe(Box::new(t))
    } else {
        Wire::Plain(s)
    };
    let mut c = Conn::new(wire);
    while let Some(r) = c.next()? {
        if r.wait {
            c.s.both().write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            c.s.both().flush()?;
        }
        let o = route(&mut c, &r, from, print.as_deref());
        // What nobody wanted to read is let through up to a point, or the answer would get lost.
        let mut b = [0u8; 8192];
        for _ in 0..512 {
            if c.body == Body::Done || c.read(&mut b).is_err() {
                break;
            }
        }
        let last = r.last || c.body != Body::Done;
        send(&mut c.s, &o, last)?;
        if last {
            break;
        }
    }
    if let Wire::Safe(t) = &mut c.s {
        t.conn.send_close_notify();
        let _ = t.flush();
    }
    Ok(())
}

fn route(c: &mut Conn<Wire>, r: &Req, from: IpAddr, print: Option<&str>) -> Out {
    let post = r.verb == "POST";
    if let Some(p) = r.path.strip_prefix("/api/localsend/") {
        return match p.split_once('/').map_or("", |p| p.1) {
            "info" if !post => json(200, card(None)),
            "register" if post => json(200, card(None)),
            "prepare-upload" if post && p.starts_with("v2/") => prepare(c, from, print),
            "upload" if post => upload(c, r, from),
            "cancel" if post => {
                lock(&me().sessions).retain(|id, s| id != r.q("sessionId") || s.from != from);
                if r.q("sessionId").is_empty() && *lock(&me().asking) == Some(from) {
                    me().left.store(true, Ordering::Relaxed);
                }
                plain(200, "")
            }
            _ => plain(404, "Not here"),
        };
    }
    let mut p = r.path.trim_matches('/').split('/');
    // The code is the key: whoever scanned it needn't ask again.
    let key = p.next().unwrap_or("");
    if !same(key, &me().code) {
        return Out(if key.is_empty() { 200 } else { 404 }, "text/html; charset=utf-8", b"<!doctype html><meta name=viewport content='width=device-width'><body style='font:17px -apple-system,sans-serif;text-align:center;padding:20vh 24px'>Scan the code on the Phone page of the notch.".to_vec());
    }
    let who = device(&r.agent);
    match (post, p.next().unwrap_or("")) {
        (false, "") => Out(200, "text/html; charset=utf-8", include_str!("phone.html").replace("{PC}", &html(&pc())).into_bytes()),
        (true, "text") => match c.all(MOST_TEXT).map(String::from_utf8) {
            Ok(Ok(t)) if !t.trim().is_empty() => {
                tell("text", &[who, &t]);
                plain(200, "")
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => plain(413, "That text is too long"),
            _ => plain(400, "There was no text"),
        },
        (true, "file") => {
            {
                let mut f = lock(&me().flow);
                f.due += r.size.unwrap_or(0);
                f.more = r.q("more").parse().unwrap_or(0).min(10_000);
            }
            take(c, r.q("name"), None, who)
        }
        _ => plain(404, "Not here"),
    }
}

/// Takes equally long wherever the difference is, so the code can't be found out sign by sign.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

fn device(agent: &str) -> &'static str {
    ["iPhone", "iPad", "Android"].into_iter().find(|d| agent.contains(d)).unwrap_or("your phone")
}

fn html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn number(d: &Json, k: &str) -> Option<u64> {
    match d.get(k) {
        Some(Json::Raw(n)) => n.parse().ok(),
        _ => None,
    }
}

/// A name from elsewhere, without signs that can't be seen or turn the direction of writing.
fn clean(s: &str, most: usize) -> String {
    let odd = |c: char| c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
    s.chars().map(|c| if odd(c) { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(most).collect()
}

/// LocalSend asks whether it may send, and says what.
fn prepare(c: &mut Conn<Wire>, from: IpAddr, print: Option<&str>) -> Out {
    let Some(d) = c.all(4_000_000).ok().and_then(|b| Json::parse(std::str::from_utf8(&b).ok()?)) else { return plain(400, "Invalid body") };
    let Some(Json::Obj(files)) = d.get("files") else { return plain(400, "Invalid body") };
    if files.is_empty() || files.len() > 10_000 {
        return plain(400, "Invalid body");
    }
    let who = d.get("info").and_then(|i| i.text("alias")).map(|a| clean(a, 32)).filter(|a| !a.is_empty()).unwrap_or("A phone".into());
    let sum: u64 = files.iter().filter_map(|f| number(&f.1, "size")).fold(0, u64::saturating_add);
    let names: Vec<String> = files.iter().map(|f| safe_name(f.1.text("fileName").unwrap_or(""))).collect();
    let text = match &files[..] {
        [(_, f)] if f.text("fileType").is_some_and(|t| t == "text" || t.starts_with("text/")) => f.text("preview").filter(|p| !p.trim().is_empty() && p.len() as u64 <= MOST_TEXT),
        _ => None,
    };
    if !print.is_some_and(|p| known().iter().any(|k| k == p)) {
        let what = match text {
            Some(t) => format!("“{}”", clean(t, 200)),
            None if names.len() == 1 => format!("{}, {}", clean(&names[0], 80), util::bytes_label(sum)),
            None => format!("{} files, {}: {} and more", names.len(), util::bytes_label(sum), clean(&names[0], 60)),
        };
        let Ok(mut a) = me().asking.try_lock() else { return plain(409, "Blocked by another session") };
        if a.is_some() {
            return plain(409, "Blocked by another session");
        }
        *a = Some(from);
        drop(a);
        me().left.store(false, Ordering::Relaxed);
        let r = question(&who, &what, print.is_some(), c.s.tcp());
        *lock(&me().asking) = None;
        match (r, print) {
            (Some(Reply::Yes), _) => {}
            (Some(Reply::Always), Some(p)) => {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(own("known.txt")) {
                    let _ = writeln!(f, "{p} {who}");
                }
            }
            _ => return plain(403, "Rejected"),
        }
    }
    if let Some(t) = text {
        tell("text", &[&who, t]);
        return plain(204, "");
    }
    let id = random(24);
    let due: HashMap<String, Due> = files.iter().zip(names).map(|((k, f), name)| (k.clone(), Due { token: random(24), name, sha: f.text("sha256").map(str::to_uppercase) })).collect();
    let o = due.iter().map(|(k, d)| format!("{}:\"{}\"", quoted(k), d.token)).collect::<Vec<_>>().join(",");
    lock(&me().sessions).insert(id.clone(), Session { from, who, files: due, seen: Instant::now() });
    let mut f = lock(&me().flow);
    f.due = f.due.saturating_add(sum);
    f.last = Some(Instant::now());
    json(200, format!("{{\"sessionId\":\"{id}\",\"files\":{{{o}}}}}"))
}

/// Shows the question in the notch and waits for a button, or until the phone gives up.
fn question(who: &str, what: &str, sure: bool, s: &TcpStream) -> Option<Reply> {
    unsafe extern "system" fn quiet(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    unsafe {
        let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
        let class = w!("NotchPhoneReply");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(quiet), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
        let h = CreateWindowExW(Default::default(), class, None, Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst.into()), None).ok()?;
        let start = Instant::now();
        let mut shown = false;
        let mut looked = start - Duration::from_millis(1);
        SetTimer(Some(h), 1, 250, None);
        let _ = s.set_nonblocking(true);
        let mut r = None;
        let mut m = MSG::default();
        loop {
            // Something else may be in the notch right now, so it is tried again.
            if !shown && looked <= Instant::now() {
                shown = tell("ask", &[&(h.0 as isize).to_string(), if sure { "1" } else { "" }, who, what]) == 2;
                looked = Instant::now() + Duration::from_secs(1);
            }
            if !GetMessageW(&mut m, None, 0, 0).as_bool() {
                break;
            }
            if m.message == ANSWER {
                r = match m.wParam.0 {
                    1 => Some(Reply::Yes),
                    3 => Some(Reply::Always),
                    _ => Some(Reply::No),
                };
                break;
            }
            // While it waits, the only thing the phone can say is goodbye.
            let gone = !matches!(s.peek(&mut [0u8; 1]), Err(e) if e.kind() == io::ErrorKind::WouldBlock);
            if gone || me().left.load(Ordering::Relaxed) || start.elapsed().as_secs() >= PATIENCE {
                break;
            }
        }
        let _ = s.set_nonblocking(false);
        let _ = DestroyWindow(h);
        if r.is_none() && shown {
            tell("never", &[]);
        }
        r
    }
}

fn upload(c: &mut Conn<Wire>, r: &Req, from: IpAddr) -> Out {
    let (id, file) = (r.q("sessionId"), r.q("fileId"));
    if id.is_empty() || file.is_empty() {
        return plain(400, "Missing parameters");
    }
    let (due, who) = {
        let mut l = lock(&me().sessions);
        let Some(s) = l.get_mut(id).filter(|s| s.from == from) else { return plain(403, "Invalid session") };
        if s.files.get(file).is_none_or(|d| d.token != r.q("token")) {
            return plain(403, "Invalid token");
        }
        s.seen = Instant::now();
        (s.files.remove(file).unwrap(), s.who.clone())
    };
    let o = take(c, &due.name, due.sha.as_deref(), &who);
    let mut l = lock(&me().sessions);
    if let Some(s) = l.get_mut(id) {
        s.seen = Instant::now();
        if o.0 != 200 {
            // It may try the same file again.
            s.files.insert(file.into(), due);
        } else if s.files.is_empty() {
            l.remove(id);
        }
    }
    o
}

/// Where it all goes.
pub fn folder() -> PathBuf {
    #[cfg(feature = "dev")]
    let d = util::data_dir().join("received");
    #[cfg(not(feature = "dev"))]
    let d = crate::tools::known(&FOLDERID_Downloads).join("From phone");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Only the last part of a name, and only what Windows can store. Never a way out of the folder.
fn safe_name(s: &str) -> String {
    let s = clean(s.rsplit(['/', '\\']).next().unwrap_or(""), 5000).replace(['<', '>', ':', '"', '|', '?', '*'], "_");
    let s = s.trim_matches(['.', ' ']);
    let (stem, ext) = s.rsplit_once('.').filter(|e| e.1.len() <= 16).unwrap_or((s, ""));
    let mut stem: String = stem.chars().take(100).collect::<String>().trim_end_matches(['.', ' ']).into();
    let up = stem.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let port = up.strip_prefix("COM").or(up.strip_prefix("LPT")).is_some_and(|n| n.chars().count() == 1 && !n.starts_with(|c: char| c.is_ascii_alphabetic()));
    if port || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&up.as_str()) {
        stem = format!("_{stem}");
    }
    match (stem.is_empty(), ext.is_empty()) {
        (true, true) => "File".into(),
        (true, _) => format!("File.{ext}"),
        (_, true) => stem,
        _ => format!("{stem}.{ext}"),
    }
}

/// Counts as busy for as long as it lives.
struct Moving;
impl Moving {
    fn new() -> Self {
        let mut f = lock(&me().flow);
        f.active += 1;
        f.last = Some(Instant::now());
        Moving
    }
}
impl Drop for Moving {
    fn drop(&mut self) {
        let mut f = lock(&me().flow);
        f.active -= 1;
        f.last = Some(Instant::now());
    }
}

struct Half(PathBuf);
impl Drop for Half {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn take(c: &mut Conn<Wire>, name: &str, sha: Option<&str>, who: &str) -> Out {
    let name = safe_name(name);
    let _m = Moving::new();
    let r = (|| -> io::Result<Option<PathBuf>> {
        let dir = folder();
        // It gets its name once it is whole.
        let half = Half(dir.join(format!(".notch-{}", random(12))));
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&half.0)?;
        let mut sum = sha.map(|_| ring::digest::Context::new(&ring::digest::SHA256));
        let mut b = vec![0u8; 128 * 1024];
        loop {
            let n = c.read(&mut b)?;
            if n == 0 {
                break;
            }
            f.write_all(&b[..n])?;
            if let Some(s) = &mut sum {
                s.update(&b[..n]);
            }
            let mut w = lock(&me().flow);
            w.here += n as u64;
            w.last = Some(Instant::now());
            if w.name != name {
                w.name = name.clone();
            }
        }
        drop(f);
        if sum.is_some_and(|s| Some(hex(s.finish().as_ref()).as_str()) != sha) {
            return Ok(None);
        }
        // Marked as coming from elsewhere, like a download, so Windows takes the usual care with it.
        let _ = std::fs::write(format!("{}:Zone.Identifier", half.0.display()), "[ZoneTransfer]\r\nZoneId=3\r\n");
        Ok(Some(settle(&half.0, &dir, &name)?))
    })();
    match r {
        Ok(Some(p)) => {
            lock(&me().flow).got.push((who.into(), p.to_string_lossy().into_owned()));
            plain(200, "")
        }
        Ok(None) => plain(422, "Checksum mismatch"),
        Err(e) => {
            let full = matches!(e.raw_os_error(), Some(112 | 39));
            let why = if full { "The disk of the PC is full".into() } else if c.body != Body::Done && e.raw_os_error().is_none_or(|c| c > 10_000) { format!("{name} didn't arrive completely") } else { format!("{name} couldn't be saved") };
            lock(&me().flow).more = 0;
            tell("error", &[&why]);
            plain(if full { 507 } else { 500 }, &why)
        }
    }
}

/// Gives a finished file its name. What is already there is never replaced.
fn settle(half: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = lock(&ONE);
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let to = util::unique(dir, stem, ext);
    std::fs::rename(half, &to)?;
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out its bytes a few at a time, as a network does.
    struct Drip(Vec<u8>, usize, usize);
    impl Read for Drip {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            let n = b.len().min(self.2).min(self.0.len() - self.1);
            b[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
            self.1 += n;
            Ok(n)
        }
    }

    #[test]
    fn names_stay_in_the_folder() {
        for (a, b) in [
            ("IMG_1.HEIC", "IMG_1.HEIC"), ("../../Windows/evil.exe", "evil.exe"), ("..\\..\\a.txt", "a.txt"), ("C:\\x\\y.png", "y.png"), ("..", "File"), ("", "File"), ("a/", "File"),
            ("x.txt:hidden", "x.txt_hidden"), ("CON", "_CON"), ("con.txt", "_con.txt"), ("com1.tar.gz", "_com1.tar.gz"), ("LPT¹.a", "_LPT¹.a"), ("comet.txt", "comet.txt"), ("name. . ", "name"), ("a\u{202e}gpj.exe", "a gpj.exe"),
            ("Urlaub am Meer 🌊.jpg", "Urlaub am Meer 🌊.jpg"), (".env", "env"), ("a?b*c.txt", "a_b_c.txt"), ("a\nb.txt", "a b.txt"),
        ] {
            assert_eq!(safe_name(a), b, "{a:?}");
        }
        let long = safe_name(&format!("{}.jpeg", "ü".repeat(500)));
        assert!(long.ends_with(".jpeg") && long.chars().count() == 105, "{long}");
    }

    #[test]
    fn reads_requests_however_they_arrive() {
        let all = b"POST /k/file?name=a%20b+c%C3%A9.txt&more=2 HTTP/1.1\r\nHost: x\r\nUser-Agent: iPhone\r\nContent-Length: 5\r\n\r\nhelloPOST /p%2Fq HTTP/1.1\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\nA;x=1\r\n0123456789\r\n0\r\nTrailer: 1\r\n\r\n";
        for step in [1, 2, 3, 7, 50, 9000] {
            let mut c = Conn::new(Drip(all.to_vec(), 0, step));
            let r = c.next().unwrap().unwrap();
            assert_eq!((r.verb.as_str(), r.path.as_str(), r.q("name"), r.q("more"), r.size, r.last), ("POST", "/k/file", "a b cé.txt", "2", Some(5), false));
            assert_eq!(c.all(5).unwrap(), b"hello");
            let r = c.next().unwrap().unwrap();
            assert!(r.last && r.path == "/p/q");
            assert_eq!(c.all(100).unwrap(), b"abc0123456789");
            assert!(c.next().unwrap().is_none());
        }
    }

    #[test]
    fn a_broken_transfer_is_never_a_whole_file() {
        for s in ["POST / HTTP/1.1\r\nContent-Length: 9\r\n\r\nshort", "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab", "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n", "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nab\r\n"] {
            let mut c = Conn::new(Drip(s.into(), 0, 4));
            c.next().unwrap().unwrap();
            assert!(c.all(100).is_err(), "{s}");
        }
        for s in ["nonsense\r\n\r\n", "GET / HTTP/2\r\n\r\n", "GET / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n", "GET / HTTP/1.1\r\nContent-Length: -1\r\n\r\n", "GET / HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n"] {
            assert!(Conn::new(Drip(s.into(), 0, 4)).next().is_err(), "{s}");
        }
        assert!(Conn::new(Drip(vec![b'a'; 100_000], 0, 4096)).next().is_err());
    }

    #[test]
    fn looks_at_this_pc() {
        // Whatever the answers are here: they have to come, and be ones a phone can use.
        assert!(my_ip().is_none_or(|i| !i.is_loopback() && !i.is_unspecified()), "{:?}", my_ip());
        println!("address {:?}, let in {}", my_ip(), let_in());
    }

    #[test]
    fn firewall_rules() {
        let exe = "c:\\n\\notch.exe";
        let r = |a: &str, n: &str| format!("v2.33|Action={a}|Active=TRUE|Dir=In|RA4=LocalSubnet|App=C:\\N\\Notch.exe|Name={n}|\0");
        assert_eq!(rule(&r("Allow", RULE), exe), Some(true));
        assert_eq!(rule(&r("Block", "notch.exe"), exe), Some(false));
        assert_eq!(rule(&r("Allow", "something"), exe), None);
        assert_eq!(rule(&r("Allow", RULE), "c:\\other.exe"), None);
        assert_eq!(rule(&r("Block", "x").replace("TRUE", "FALSE"), exe), None);
    }

    #[test]
    fn links_and_codes() {
        assert_eq!(link(" https://a.de/x?y=1 \n"), Some("https://a.de/x?y=1"));
        assert_eq!(link("HTTP://a.de"), Some("HTTP://a.de"));
        for s in ["see https://a.de", "https://a.de b", "file:///c:/x", "javascript:alert(1)", "héé", "https://a\" /c calc"] {
            assert_eq!(link(s), None, "{s}");
        }
        let (c, n) = code("http://192.168.100.100:53317/abcdefghijkm");
        assert_eq!((c.len(), n), (n * n, 29));
        assert_eq!(code("").1, 0);
    }

    #[test]
    fn a_name_can_not_hide_anything() {
        assert_eq!(clean("  My\u{200b}  iPhone\r\n\u{202e}x ", 32), "My iPhone x");
        assert_eq!(clean("abcdef", 3), "abc");
    }
}
