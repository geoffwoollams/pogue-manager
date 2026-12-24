//! The page for phones: https on a port of the desk's computer, off until it is turned on. A phone is let in by a link that is good
//! once and for a few minutes, together with the password; from then on by a cookie, which wants the password again after a pause.
mod api;
mod cert;
mod dialog;
mod http;

pub(crate) use api::pair_failed;
pub use dialog::Open;

use crate::App;
use cert::Authority;
use eframe::egui;
use http::{Request, Response};
use pogue_arcade_protocol::clock::SystemClock;
use pogue_arcade_protocol::code::{Code, Wrong};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

pub const PORT: u16 = 5555;
/// How long the link for a new phone is good.
pub const INVITED: Duration = Duration::from_secs(300);
const MOST_PHONES: usize = 50;
/// A phone that wasn't used for so long is asked for the password, and after the second one it has to be added again.
const ASLEEP: i64 = 12 * 3600;
const FORGOTTEN: i64 = 60 * 86400;
const MOST_LINES: usize = 64;
const MOST_FROM_ONE: usize = 12;
/// The addresses of this computer are looked at again.
const LOOK: Duration = Duration::from_secs(15);
/// A certificate is replaced long before it ends.
const RENEW: Duration = Duration::from_secs(30 * 86400);
const COOKIE: &str = "__Host-desk";
pub const SHORTEST: usize = 8;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Phone {
    pub name: String,
    /// The SHA-256 of what its cookie says.
    sum: String,
    pub added: i64,
    pub used: i64,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Kept {
    on: bool,
    port: u16,
    phones: Vec<Phone>,
    /// The link that each station shows, by its key: it says nothing but which station it is.
    links: BTreeMap<String, String>,
}
impl Default for Kept {
    fn default() -> Kept {
        Kept { on: false, port: PORT, phones: vec![], links: BTreeMap::new() }
    }
}

struct Running {
    stop: Arc<AtomicBool>,
    port: u16,
}

pub struct Web {
    dir: PathBuf,
    kept: Mutex<Kept>,
    code: Code,
    /// The SHA-256 of the link for a new phone, and since when it is there.
    invited: Mutex<Option<(String, Instant)>>,
    running: Mutex<Option<Running>>,
    starting: Mutex<()>,
    pub(crate) error: Mutex<Option<String>>,
    authority: Mutex<Option<Arc<Authority>>>,
    addrs: Mutex<Vec<IpAddr>>,
    lines: Mutex<HashMap<IpAddr, usize>>,
    app: OnceLock<(Weak<Mutex<App>>, egui::Context)>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    crate::lock(m)
}

/// A file that only the owner reads, whole or not at all.
fn write(file: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let new = file.with_extension("new");
    let go = || -> std::io::Result<()> {
        let _ = std::fs::remove_file(&new);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&new, file)
    };
    go().map_err(|e| format!("{}: {e}", file.display()))
}

fn sum(s: &str) -> String {
    Sha256::digest(s).iter().map(|b| format!("{b:02x}")).collect()
}
fn secret() -> String {
    pogue_arcade_protocol::random::<32>().iter().map(|b| format!("{b:02x}")).collect()
}
/// Takes as long for one that is nearly right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// This computer's address on the way to another. Nothing is sent.
fn towards(to: SocketAddr) -> Option<IpAddr> {
    let s = UdpSocket::bind(if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    s.connect(to).ok()?;
    Some(s.local_addr().ok()?.ip().to_canonical()).filter(|a| !a.is_unspecified())
}

/// As it stands in a link.
fn host(a: IpAddr) -> String {
    if let IpAddr::V6(a) = a { format!("[{a}]") } else { a.to_string() }
}

impl Web {
    pub fn open(dir: PathBuf) -> Arc<Web> {
        let kept = std::fs::read(dir.join("web.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let code = Code::new(dir.join("code"), Arc::new(SystemClock::default()));
        Arc::new(Web {
            dir, kept: Mutex::new(kept), code, invited: Mutex::default(), running: Mutex::default(), starting: Mutex::default(), error: Mutex::default(), authority: Mutex::default(),
            addrs: Mutex::default(), lines: Mutex::default(), app: OnceLock::new(),
        })
    }

    /// From now on it can answer.
    pub(crate) fn serve(self: &Arc<Self>, app: Weak<Mutex<App>>, ctx: egui::Context) {
        let _ = self.app.set((app, ctx));
        if self.on() {
            self.start();
        }
    }

    pub fn on(&self) -> bool {
        lock(&self.kept).on
    }
    pub fn port(&self) -> u16 {
        lock(&self.running).as_ref().map_or_else(|| lock(&self.kept).port, |r| r.port)
    }
    pub fn phones(&self) -> Vec<Phone> {
        lock(&self.kept).phones.clone()
    }
    pub fn has_password(&self) -> bool {
        self.code.is_set()
    }
    pub fn is_running(&self) -> bool {
        lock(&self.running).is_some()
    }
    fn save(&self, k: &Kept) {
        if let Err(e) = serde_json::to_vec_pretty(k).map_err(|e| e.to_string()).and_then(|b| write(&self.dir.join("web.json"), &b)) {
            eprintln!("pogue-manager: {e}");
        }
    }

    /// Another password signs all phones out.
    pub fn set_password(&self, text: &str) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        self.code.set(text)?;
        self.sign_out(None);
        Ok(())
    }

    pub fn turn(self: &Arc<Self>, on: bool, port: u16) {
        {
            let mut k = lock(&self.kept);
            (k.on, k.port) = (on, port);
            if let Err(e) = std::fs::create_dir_all(&self.dir) {
                eprintln!("pogue-manager: {}: {e}", self.dir.display());
            }
            self.save(&k);
        }
        self.stop();
        *lock(&self.error) = None;
        if on {
            self.start();
        }
    }

    /// One phone, or all of them.
    pub fn sign_out(&self, one: Option<&Phone>) {
        let mut k = lock(&self.kept);
        k.phones.retain(|p| one.is_some_and(|o| o.sum != p.sum));
        self.save(&k);
        *lock(&self.invited) = None;
    }

    pub fn fingerprint(&self) -> Option<String> {
        lock(&self.authority).as_ref().map(|a| a.fingerprint())
    }

    /// Where phones find it, the likeliest first.
    pub fn addresses(&self) -> Vec<String> {
        let port = self.port();
        lock(&self.addrs).iter().map(|a| format!("https://{}:{port}", host(*a))).collect()
    }

    /// The end of a link that lets one phone in. The one before isn't good any more.
    pub fn invite(&self) -> String {
        let s = secret();
        *lock(&self.invited) = Some((sum(&s), Instant::now()));
        s
    }

    pub fn is_invited(&self, link: &str) -> bool {
        lock(&self.invited).as_ref().is_some_and(|i| i.0 == sum(link) && i.1.elapsed() < INVITED)
    }

    /// The link that a station shows on its locked screen; "" while the page is off.
    pub(crate) fn link(&self, key: &str, at: Option<SocketAddr>) -> String {
        let Some(from) = at.and_then(towards).filter(|_| self.on() && self.is_running()) else { return String::new() };
        let port = self.port();
        let mut k = lock(&self.kept);
        if !k.links.contains_key(key) {
            k.links.insert(key.into(), secret()[..16].into());
            self.save(&k);
        }
        format!("https://{}:{}/s/{}", host(from), port, k.links[key])
    }
    /// Whether it is one that this desk made for that station.
    pub(crate) fn is_link(&self, key: &str, text: &str) -> bool {
        lock(&self.kept).links.get(key).is_some_and(|l| text.ends_with(&format!("/s/{l}")))
    }
    fn station_of(&self, link: &str) -> Option<String> {
        lock(&self.kept).links.iter().find(|l| l.1 == link).map(|l| l.0.clone())
    }

    /// The addresses it can be reached at. The way to the internet comes first, as the phones are usually on that network.
    fn find_addrs(&self) -> Vec<IpAddr> {
        let mut to: Vec<SocketAddr> = ["192.0.2.1:9", "[2001:db8::1]:9"].iter().filter_map(|a| a.parse().ok()).collect();
        if let Some(app) = self.app.get().and_then(|a| a.0.upgrade()) {
            to.extend(lock(&app).stations.iter().filter_map(|v| v.addr));
        }
        let mut all: Vec<IpAddr> = vec![];
        for a in to.into_iter().filter_map(towards) {
            if !all.contains(&a) {
                all.push(a);
            }
        }
        if all.is_empty() {
            all.push(IpAddr::from([127, 0, 0, 1]));
        }
        all
    }

    fn begin(&self) -> Result<(TcpListener, u16, Arc<Authority>), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let a = lock(&self.authority).clone();
        let a = match a {
            Some(a) => a,
            None => Arc::new(Authority::open(&self.dir, &crate::host_name())?),
        };
        *lock(&self.authority) = Some(a.clone());
        let addrs = self.find_addrs();
        a.sign(&addrs)?;
        *lock(&self.addrs) = addrs;
        let port = lock(&self.kept).port;
        let l = TcpListener::bind(("::", port)).or_else(|_| TcpListener::bind(("0.0.0.0", port))).map_err(|e| e.to_string())?;
        let port = l.local_addr().map_err(|e| e.to_string())?.port();
        Ok((l, port, a))
    }

    /// On a thread of its own, as it asks the app where the stations are.
    fn start(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            // whoever has the app also asks how this is, so it isn't held while the app is asked
            let one = lock(&me.starting);
            if lock(&me.running).is_some() || !me.on() {
                return;
            }
            let (l, port, authority) = match me.begin() {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("pogue-manager: the page for phones: {e}");
                    *lock(&me.error) = Some(e);
                    return;
                }
            };
            let stop = Arc::new(AtomicBool::new(false));
            {
                let mut running = lock(&me.running);
                // turned off meanwhile
                if !me.on() {
                    return;
                }
                *running = Some(Running { stop: stop.clone(), port });
            }
            drop(one);
            let tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().map(|c| {
                let mut c = c.with_no_client_auth().with_cert_resolver(authority.clone());
                c.alpn_protocols = vec![b"http/1.1".to_vec()];
                Arc::new(c)
            });
            let Ok(tls) = tls else { return };
            let (w, s) = (me.clone(), stop.clone());
            std::thread::spawn(move || w.watch(&authority, &s));
            for c in l.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(c) = c else {
                    // no more files can be opened, for example
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };
                let Some(line) = c.peer_addr().ok().and_then(|a| Line::new(&me, a.ip().to_canonical())) else { continue };
                let (tls, stop) = (tls.clone(), stop.clone());
                let _ = std::thread::Builder::new().name("page".into()).spawn(move || {
                    http::serve(c, tls, &stop, |r| line.0.answer(r), || line.0.addresses().first().cloned());
                });
            }
        });
    }

    /// Makes a new certificate when this computer has other addresses, or the one there is gets old.
    fn watch(&self, authority: &Authority, stop: &AtomicBool) {
        let (mut signed, mut looked) = (Instant::now(), Instant::now());
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(500));
            if looked.elapsed() < LOOK {
                continue;
            }
            looked = Instant::now();
            let now = self.find_addrs();
            if *lock(&self.addrs) != now || signed.elapsed() > RENEW {
                match authority.sign(&now) {
                    Ok(()) => (*lock(&self.addrs), signed) = (now, Instant::now()),
                    Err(e) => eprintln!("pogue-manager: {e}"),
                }
            }
        }
    }

    fn stop(&self) {
        if let Some(r) = lock(&self.running).take() {
            r.stop.store(true, Ordering::SeqCst);
            // it waits for somebody to come
            let _ = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], r.port)), Duration::from_secs(1));
        }
    }
}

/// One connection, counted while it lasts.
struct Line(Arc<Web>, IpAddr);
impl Line {
    fn new(w: &Arc<Web>, from: IpAddr) -> Option<Line> {
        let mut l = lock(&w.lines);
        if l.values().sum::<usize>() >= MOST_LINES || l.get(&from).is_some_and(|n| *n >= MOST_FROM_ONE) {
            return None;
        }
        *l.entry(from).or_default() += 1;
        Some(Line(w.clone(), from))
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        let mut l = lock(&self.0.lines);
        if let Some(n) = l.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                l.remove(&self.1);
            }
        }
    }
}

/// Whether a phone may be answered.
#[derive(PartialEq, Clone, Debug)]
enum Known {
    No,
    /// The password first.
    Asleep(String),
    Yes(String),
}

impl Web {
    /// The name this page was called by: an address, or one of this computer's names. Another name could be somebody's who has
    /// it lead here.
    fn is_ours(&self, host: &str) -> bool {
        let name = host.rsplit_once(':').filter(|h| h.1.bytes().all(|b| b.is_ascii_digit())).map_or(host, |h| h.0);
        let bare = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
        bare.parse::<IpAddr>().is_ok() || lock(&self.authority).as_ref().is_some_and(|a| a.names().iter().any(|n| n.eq_ignore_ascii_case(name)))
    }

    fn known(&self, r: &Request) -> Known {
        let Some(c) = r.cookie(COOKIE).map(sum) else { return Known::No };
        let now = crate::log::now();
        let mut k = lock(&self.kept);
        let before = k.phones.len();
        k.phones.retain(|p| now - p.used < FORGOTTEN);
        let mut keep = k.phones.len() != before;
        let out = match k.phones.iter_mut().find(|p| same(&p.sum, &c)) {
            None => Known::No,
            // a clock that was set back doesn't keep it awake
            Some(p) if !(-300..ASLEEP).contains(&(now - p.used)) => Known::Asleep(c),
            Some(p) => {
                // once in a while is enough
                if now - p.used >= 60 {
                    p.used = now;
                    keep = true;
                }
                Known::Yes(c)
            }
        };
        if keep {
            self.save(&k);
        }
        out
    }

    fn password(&self, text: &str) -> Result<(), String> {
        if !self.code.is_set() || text.chars().count() > 200 {
            return Err(t!("That isn't the password.").into());
        }
        self.code.check(text).map_err(|w| match w {
            Wrong::Code => t!("That isn't the password.").into(),
            Wrong::Wait(s) => tn!(s, "Too many wrong passwords: wait {n} second.", "Too many wrong passwords: wait {n} seconds."),
            Wrong::File(e) => {
                eprintln!("pogue-manager: the page's password: {e}");
                t!("It didn't work: {error}", error = "") // not translated: nothing more to say
            }
        })
    }

    /// Lets a phone in that has the link and the password. What its cookie is to say.
    fn join(&self, link: &str, password: &str, name: &str) -> Result<String, String> {
        let old = || t!("This link isn't good any more. Let the app at the desk show a new one.").to_string();
        let good = |i: &Option<(String, Instant)>| i.as_ref().is_some_and(|i| same(&i.0, &sum(link)) && i.1.elapsed() < INVITED);
        // before the password: without the link nobody can try any, nor make others wait
        if !good(&lock(&self.invited)) {
            return Err(old());
        }
        self.password(password)?;
        {
            let mut i = lock(&self.invited);
            if !good(&i) {
                return Err(old());
            }
            *i = None;
        }
        let (cookie, now) = (secret(), crate::log::now());
        let name = pogue_arcade_protocol::clean_name(name);
        let mut k = lock(&self.kept);
        if k.phones.len() >= MOST_PHONES {
            if let Some(n) = (0..k.phones.len()).min_by_key(|n| k.phones[*n].used) {
                k.phones.remove(n);
            }
        }
        k.phones.push(Phone { name, sum: sum(&cookie), added: now, used: now });
        self.save(&k);
        Ok(cookie)
    }

    fn answer(&self, r: &Request) -> Response {
        if !self.is_ours(&r.host) {
            return Response::error(421);
        }
        if r.method == "GET" {
            return match r.path.as_str() {
                "/" => Response::file("text/html; charset=utf-8", include_bytes!("page.html")),
                "/page.js" => Response::file("text/javascript; charset=utf-8", include_bytes!("page.js")),
                "/page.css" => Response::file("text/css; charset=utf-8", include_bytes!("page.css")),
                "/icon.png" => Response::file("image/png", include_bytes!("../../icon.png")),
                "/pogue-manager.crt" => match &*lock(&self.authority) {
                    Some(a) => Response::file("application/x-x509-ca-cert", a.der()),
                    None => Response::error(404),
                },
                p if p.starts_with("/s/") => Response::file("text/html; charset=utf-8", include_bytes!("page.html")),
                _ => Response::error(404),
            };
        }
        // from this page itself, and from no other
        let Some(what) = r.path.strip_prefix("/api/").filter(|_| r.method == "POST") else { return Response::error(405) };
        if r.header("origin") != Some(&format!("https://{}", r.host)) || r.header("x-pogue") != Some("1")
            || r.header("content-type") != Some("application/json") || r.header("sec-fetch-site").is_some_and(|s| s != "same-origin") {
            return Response::error(403);
        }
        let Ok(body) = serde_json::from_slice::<Value>(&r.body) else { return Response::error(400) };
        let text = |n: &str| body[n].as_str().unwrap_or_default().to_string();
        let known = self.known(r);
        let failed = |e: String| Response::json(&json!({ "error": e }));
        match (what, &known) {
            ("hello", _) => {
                let state = match known { Known::No => "out", Known::Asleep(_) => "asleep", Known::Yes(_) => "in" };
                Response::json(&json!({ "state": state, "words": api::words(), "language": crate::i18n::current().code }))
            }
            ("join", _) => match self.join(&text("link"), &text("password"), &text("name")) {
                Ok(c) => Response { cookie: Some(format!("{COOKIE}={c}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={FORGOTTEN}")), ..Response::json(&json!({})) },
                Err(e) => failed(e),
            },
            ("wake", Known::Asleep(c) | Known::Yes(c)) => match self.password(&text("password")) {
                Ok(()) => {
                    let mut k = lock(&self.kept);
                    if let Some(p) = k.phones.iter_mut().find(|p| p.sum == *c) {
                        p.used = crate::log::now();
                    }
                    self.save(&k);
                    Response::json(&json!({}))
                }
                Err(e) => failed(e),
            },
            ("leave", Known::Asleep(c) | Known::Yes(c)) => {
                let mut k = lock(&self.kept);
                k.phones.retain(|p| p.sum != *c);
                self.save(&k);
                Response { cookie: Some(format!("{COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0")), ..Response::json(&json!({})) }
            }
            (_, Known::Yes(_)) => {
                let Some((app, ctx)) = self.app.get().and_then(|a| Some((a.0.upgrade()?, a.1.clone()))) else { return Response::error(503) };
                let link = (what == "link").then(|| self.station_of(&text("link")));
                let r = if let Some(s) = link { Ok(json!({ "station": s })) } else { crate::lock(&app).from_phone(&ctx, what, &body) };
                ctx.request_repaint();
                match r {
                    Ok(v) => Response::json(&v),
                    Err(e) => failed(e),
                }
            }
            _ => Response::error(401),
        }
    }
}
