//! The page for phones: https on a port of the desk's computer, off until it is turned on. A phone is let in by a link that is good
//! once and for a few minutes, together with the password; from then on by a cookie, which wants the password again after a pause.
mod api;
mod cert;
mod dialog;
pub(crate) mod http;
#[cfg(test)]
mod tests;

pub(crate) use api::pair_failed;
pub use dialog::Open;

use crate::App;
pub(crate) use cert::Authority;
use eframe::egui;
use http::{Request, Response};
use pogue_arcade_protocol::clock::SystemClock;
use pogue_arcade_protocol::code::Code;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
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
/// So many connections of one payment system are kept while others wait.
const MOST_OF_ONE: usize = 8;
/// The addresses of this computer are looked at again.
const LOOK: Duration = Duration::from_secs(15);
/// A certificate is replaced long before it ends.
const RENEW: i64 = 30 * 86400;
/// So many wrong passwords with one link, or from one phone, and it isn't good any more. Nobody else has to wait for that.
const MOST_WRONG: u32 = 8;
/// When a phone was here last is saved this often.
const SAVED: i64 = 3600;
/// A phone that is used gets its cookie again this often.
const AGAIN: i64 = 86400;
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
    invited: Mutex<Option<Invited>>,
    /// The wrong passwords since the last right one, by the SHA-256 of the link or of the cookie.
    wrong: Mutex<HashMap<String, u32>>,
    /// When each phone was sent its cookie last, by the SHA-256 of that.
    fresh: Mutex<HashMap<String, i64>>,
    saved: AtomicI64,
    /// Why the phones couldn't be saved the last time.
    unsaved: Mutex<Option<String>>,
    running: Mutex<Option<Running>>,
    starting: Mutex<()>,
    pub(crate) error: Mutex<Option<String>>,
    authority: Mutex<Option<Arc<Authority>>>,
    /// When its certificate was made last.
    signed: Mutex<i64>,
    addrs: Mutex<Vec<IpAddr>>,
    lines: Arc<Lines>,
    app: OnceLock<(Weak<Mutex<App>>, egui::Context)>,
}

/// A link for a new phone: its SHA-256, and since when it is there by both clocks. One stands still while the computer sleeps, and
/// the other can be set.
struct Invited(String, Instant, i64);
impl Invited {
    fn good(&self, sum: &str) -> bool {
        same(&self.0, sum) && self.1.elapsed() < INVITED && (0..=INVITED.as_secs() as i64).contains(&(crate::log::now() - self.2))
    }
}

/// The connections that are open.
#[derive(Default)]
pub(crate) struct Lines {
    all: Mutex<Vec<Held>>,
    count: AtomicU64,
}

#[cfg(test)]
impl Lines {
    pub(crate) fn known(&self) -> usize {
        lock(&self.all).iter().filter(|h| h.known).count()
    }
}

/// A connection that is open.
struct Held {
    id: u64,
    from: IpAddr,
    s: TcpStream,
    /// Its phone is signed in.
    known: bool,
    /// Which payment system it is.
    who: String,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    crate::lock(m)
}

/// A file that only the owner reads, whole or not at all.
pub(crate) fn write(file: &Path, data: &[u8]) -> Result<(), String> {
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

pub(crate) fn sum(s: &str) -> String {
    Sha256::digest(s).iter().map(|b| format!("{b:02x}")).collect()
}
fn secret() -> String {
    pogue_arcade_protocol::random::<32>().iter().map(|b| format!("{b:02x}")).collect()
}
/// Takes as long for one that is nearly right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn cookie(text: &str) -> String {
    format!("{COOKIE}={text}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={FORGOTTEN}")
}

/// Listens on a port. One that was closed a moment ago may not be free yet.
pub(crate) fn listen(port: u16) -> Result<TcpListener, String> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        match TcpListener::bind(("::", port)).or_else(|_| TcpListener::bind(("0.0.0.0", port))) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && port != 0 && Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            r => return r.map_err(|e| e.to_string()),
        }
    }
}
/// Comes to a port of this computer, for what waits there for somebody to notice that it is to end.
pub(crate) fn wake(port: u16) {
    let to: [SocketAddr; 2] = [([127, 0, 0, 1], port).into(), (Ipv6Addr::LOCALHOST, port).into()];
    let _ = to.iter().find(|a| TcpStream::connect_timeout(a, Duration::from_secs(1)).is_ok());
}

/// This computer's address on the way to another. Nothing is sent.
fn towards(to: SocketAddr) -> Option<IpAddr> {
    let s = UdpSocket::bind(if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    s.connect(to).ok()?;
    Some(s.local_addr().ok()?.ip().to_canonical()).filter(|a| !a.is_unspecified())
}

/// As it stands in a link.
pub(crate) fn host(a: IpAddr) -> String {
    if let IpAddr::V6(a) = a { format!("[{a}]") } else { a.to_string() }
}

impl Web {
    pub fn open(dir: PathBuf) -> Arc<Web> {
        let kept = std::fs::read(dir.join("web.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let code = Code::new(dir.join("code"), Arc::new(SystemClock::default()));
        Arc::new(Web {
            dir, kept: Mutex::new(kept), code, invited: Mutex::default(), wrong: Mutex::default(), fresh: Mutex::default(), saved: AtomicI64::new(0), unsaved: Mutex::default(), running: Mutex::default(), starting: Mutex::default(), error: Mutex::default(), authority: Mutex::default(), signed: Mutex::new(i64::MIN / 2),
            addrs: Mutex::default(), lines: Arc::default(), app: OnceLock::new(),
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
    /// What went wrong is shown in the window until it works again: a phone that was signed out would come back otherwise.
    fn save(&self, k: &Kept) -> Result<(), String> {
        let r = serde_json::to_vec_pretty(k).map_err(|e| e.to_string()).and_then(|b| write(&self.dir.join("web.json"), &b));
        match &r {
            Ok(()) => self.saved.store(crate::log::now(), Ordering::SeqCst),
            Err(e) => eprintln!("pogue-manager: {e}"),
        }
        *lock(&self.unsaved) = r.clone().err();
        r
    }
    pub(crate) fn unsaved(&self) -> Option<String> {
        lock(&self.unsaved).clone()
    }

    /// Another password signs all phones out.
    pub fn set_password(&self, text: &str) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        self.code.set(text)?;
        self.sign_out(None)
    }

    pub fn turn(self: &Arc<Self>, on: bool, port: u16) {
        {
            let mut k = lock(&self.kept);
            (k.on, k.port) = (on, port);
            if let Err(e) = std::fs::create_dir_all(&self.dir) {
                eprintln!("pogue-manager: {}: {e}", self.dir.display());
            }
            let _ = self.save(&k);
        }
        self.stop();
        *lock(&self.error) = None;
        if on {
            self.start();
        }
    }

    /// One phone, or all of them.
    pub fn sign_out(&self, one: Option<&Phone>) -> Result<(), String> {
        let mut k = lock(&self.kept);
        k.phones.retain(|p| one.is_some_and(|o| o.sum != p.sum));
        *lock(&self.invited) = None;
        self.save(&k)
    }

    pub fn fingerprint(&self) -> Option<String> {
        lock(&self.authority).as_ref().map(|a| a.fingerprint())
    }

    /// Where phones find it, the likeliest first.
    pub fn addresses(&self) -> Vec<String> {
        self.addresses_at(self.port())
    }
    pub(crate) fn addresses_at(&self, port: u16) -> Vec<String> {
        lock(&self.addrs).iter().map(|a| format!("https://{}:{port}", host(*a))).collect()
    }

    /// The end of a link that lets one phone in. The one before isn't good any more.
    pub fn invite(&self) -> String {
        let s = secret();
        *lock(&self.invited) = Some(Invited(sum(&s), Instant::now(), crate::log::now()));
        s
    }

    pub fn is_invited(&self, link: &str) -> bool {
        lock(&self.invited).as_ref().is_some_and(|i| i.good(&sum(link)))
    }

    /// The link that a station shows on its locked screen; "" while the page is off.
    pub(crate) fn link(&self, key: &str, at: Option<SocketAddr>) -> String {
        let Some(from) = at.and_then(towards).filter(|_| self.on() && self.is_running()) else { return String::new() };
        let port = self.port();
        let mut k = lock(&self.kept);
        if !k.links.contains_key(key) {
            k.links.insert(key.into(), secret()[..16].into());
            let _ = self.save(&k);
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
        // the certificate can only be for local networks
        if all.iter().any(|a| cert::is_local(*a)) {
            all.retain(|a| cert::is_local(*a));
        }
        if all.is_empty() {
            all.push(IpAddr::from([127, 0, 0, 1]));
        }
        all
    }

    /// What signs the certificates here, made when there is none yet. Whoever has the app can ask for it.
    pub(crate) fn authority(&self) -> Result<Arc<Authority>, String> {
        let mut known = lock(&self.authority);
        if let Some(a) = &*known {
            return Ok(a.clone());
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let a = Arc::new(Authority::open(&self.dir, &crate::host_name())?);
        *known = Some(a.clone());
        Ok(a)
    }

    /// The certificate for the addresses of now, made anew when these are others or it gets old. It waits for the app: never to be
    /// asked for by whoever has that.
    pub(crate) fn certificate(&self) -> Result<Arc<Authority>, String> {
        let mut signed = lock(&self.signed);
        let a = self.authority()?;
        let (addrs, now) = (self.find_addrs(), crate::log::now());
        if *lock(&self.addrs) != addrs || !(-3600..RENEW).contains(&(now - *signed)) {
            a.sign(&addrs)?;
            (*lock(&self.addrs), *signed) = (addrs, now);
        }
        Ok(a)
    }

    fn begin(&self) -> Result<(TcpListener, u16, Arc<Authority>), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let a = self.certificate()?;
        let port = lock(&self.kept).port;
        let l = listen(port)?;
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
            std::thread::spawn(move || w.watch(&s));
            for c in l.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(c) = c else {
                    // no more files can be opened, for example
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };
                let Some(line) = Line::new(&me.lines, &c) else { continue };
                let (tls, stop, me) = (tls.clone(), stop.clone(), me.clone());
                let _ = std::thread::Builder::new().name("page".into()).spawn(move || {
                    http::serve(c, tls, &stop, true, |r| {
                        let a = me.answer(r);
                        // (it may have been let in, or left, just now)
                        let known = me.known(r) != Known::No;
                        line.is_known(known);
                        (a, known)
                    });
                });
            }
        });
    }

    /// Looks after the certificate.
    fn watch(&self, stop: &AtomicBool) {
        let mut looked = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(500));
            if looked.elapsed() >= LOOK {
                looked = Instant::now();
                if let Err(e) = self.certificate() {
                    eprintln!("pogue-manager: {e}");
                }
            }
        }
    }

    fn stop(&self) {
        if let Some(r) = lock(&self.running).take() {
            r.stop.store(true, Ordering::SeqCst);
            // it waits for somebody to come
            wake(r.port);
        }
    }
}

/// One connection, counted while it lasts.
pub(crate) struct Line(Arc<Lines>, u64);
impl Line {
    pub(crate) fn new(w: &Arc<Lines>, c: &TcpStream) -> Option<Line> {
        // everybody has a whole network of IPv6 addresses
        let from = match c.peer_addr().ok()?.ip().to_canonical() {
            IpAddr::V6(a) => IpAddr::V6(Ipv6Addr::from_bits(a.to_bits() >> 64 << 64)),
            a => a,
        };
        let s = c.try_clone().ok()?;
        let mut l = lock(&w.all);
        let strangers = |l: &[Held], a: IpAddr| l.iter().filter(|h| h.from == a && !h.known).count();
        if l.len() >= MOST_LINES || strangers(&l, from) >= MOST_FROM_ONE {
            // the first one of whoever has the most without being signed in makes room: a phone that has come only now isn't that
            let n = if l.len() < MOST_LINES { l.iter().position(|h| h.from == from && !h.known) } else {
                let most = l.iter().filter(|h| !h.known).map(|h| strangers(&l, h.from)).max()?;
                l.iter().position(|h| !h.known && strangers(&l, h.from) == most)
            }?;
            let _ = l.remove(n).s.shutdown(Shutdown::Both);
        }
        let id = w.count.fetch_add(1, Ordering::SeqCst);
        l.push(Held { id, from, s, known: false, who: String::new() });
        Some(Line(w.clone(), id))
    }

    /// Whoever is there belongs here, and isn't the one who makes room for others.
    pub(crate) fn is_known(&self, known: bool) {
        if let Some(h) = lock(&self.0.all).iter_mut().find(|h| h.id == self.1) {
            h.known = known;
        }
    }
    /// The same for a payment system. One alone never takes the places of all others.
    pub(crate) fn is_system(&self, who: Option<String>) {
        let mut l = lock(&self.0.all);
        let known = who.as_ref().is_some_and(|w| l.iter().filter(|h| h.known && h.who == *w && h.id != self.1).count() < MOST_OF_ONE);
        if let Some(h) = l.iter_mut().find(|h| h.id == self.1) {
            (h.known, h.who) = (known, who.unwrap_or_default());
        }
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        lock(&self.0.all).retain(|h| h.id != self.1);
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
        match k.phones.iter_mut().find(|p| same(&p.sum, &c)) {
            None => Known::No,
            // it stays on the list: the clock may be wrong
            Some(p) if now - p.used >= FORGOTTEN => Known::No,
            // a clock that was set back doesn't keep it awake
            Some(p) if !(-300..ASLEEP).contains(&(now - p.used)) => Known::Asleep(c),
            Some(p) => {
                // once in a while is enough
                if now - p.used >= 60 {
                    p.used = now;
                    if (now - self.saved.load(Ordering::SeqCst)).abs() >= SAVED {
                        let _ = self.save(&k);
                    }
                }
                Known::Yes(c)
            }
        }
    }

    /// `by`: the SHA-256 of the link or the cookie it comes with. None: too many were wrong, and that one isn't good any more.
    fn password(&self, by: &str, text: &str) -> Option<Result<(), String>> {
        if text.chars().count() > 200 {
            return Some(Err(t!("That isn't the password.").into()));
        }
        {
            // counted before it is looked at, as others may come meanwhile
            let mut w = lock(&self.wrong);
            let n = w.entry(by.into()).or_default();
            if *n >= MOST_WRONG {
                return None;
            }
            *n += 1;
        }
        Some(match self.code.is(text) {
            Ok(true) => {
                lock(&self.wrong).remove(by);
                Ok(())
            }
            Ok(false) => Err(t!("That isn't the password.").into()),
            Err(error) => {
                eprintln!("pogue-manager: the page's password: {error}");
                Err(t!("It didn't work: {error}", error = "")) // not translated: nothing more to say
            }
        })
    }

    /// Lets a phone in that has the link and the password. What its cookie is to say.
    fn join(&self, link: &str, password: &str, name: &str) -> Result<String, String> {
        let old = || t!("This link isn't good any more. Let the app at the desk show a new one.").to_string();
        let by = sum(link);
        let good = |i: &Option<Invited>| i.as_ref().is_some_and(|i| i.good(&by));
        // before the password: without the link nobody can try any
        if !good(&lock(&self.invited)) {
            return Err(old());
        }
        match self.password(&by, password) {
            Some(r) => r?,
            None => {
                let mut i = lock(&self.invited);
                if good(&i) {
                    *i = None;
                }
                return Err(old());
            }
        }
        // both until it is on the list: who signs all out meanwhile means this one too
        let mut k = lock(&self.kept);
        let mut i = lock(&self.invited);
        if !good(&i) {
            return Err(old());
        }
        *i = None;
        let (cookie, now) = (secret(), crate::log::now());
        let name = pogue_arcade_protocol::clean_name(name);
        k.phones.retain(|p| now - p.used < FORGOTTEN);
        if k.phones.len() >= MOST_PHONES {
            if let Some(n) = (0..k.phones.len()).min_by_key(|n| k.phones[*n].used) {
                k.phones.remove(n);
            }
        }
        k.phones.push(Phone { name, sum: sum(&cookie), added: now, used: now });
        self.save(&k)?;
        Ok(cookie)
    }

    /// The cookie once more, for a phone that is used: the browser would drop it so long after it was added, and not after it
    /// was last used. Once a day is enough.
    fn again(&self, r: &Request, c: &str) -> Option<String> {
        let now = crate::log::now();
        let text = r.cookie(COOKIE).filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()))?;
        let mut f = lock(&self.fresh);
        if f.get(c).is_some_and(|t| (0..AGAIN).contains(&(now - t))) {
            return None;
        }
        if f.len() > 2 * MOST_PHONES {
            let k = lock(&self.kept);
            f.retain(|s, _| k.phones.iter().any(|p| p.sum == *s));
        }
        f.insert(c.into(), now);
        Some(cookie(text))
    }

    fn answer(&self, r: &Request) -> Response {
        if !self.is_ours(&r.host) {
            return Response::error(421);
        }
        if r.method == "GET" {
            let has = r.header("if-none-match");
            return match r.path.as_str() {
                "/" => Response::file("text/html; charset=utf-8", include_bytes!("page.html"), has),
                "/page.js" => Response::file("text/javascript; charset=utf-8", include_bytes!("page.js"), has),
                "/page.css" => Response::file("text/css; charset=utf-8", include_bytes!("page.css"), has),
                "/icon.png" => Response::file("image/png", include_bytes!("../../icon.png"), has),
                "/pogue-manager.crt" => match &*lock(&self.authority) {
                    Some(a) => Response::file("application/x-x509-ca-cert", a.der(), has),
                    None => Response::error(404),
                },
                p if p.starts_with("/s/") => Response::file("text/html; charset=utf-8", include_bytes!("page.html"), has),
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
                Response::json(&json!({ "state": state, "words": api::words(), "language": crate::i18n::current().code, "right_to_left": crate::i18n::current().right_to_left() }))
            }
            ("join", _) => match self.join(&text("link"), &text("password"), &text("name")) {
                Ok(c) => {
                    lock(&self.fresh).insert(sum(&c), crate::log::now());
                    Response { cookie: Some(cookie(&c)), ..Response::json(&json!({})) }
                }
                Err(e) => failed(e),
            },
            ("wake", Known::Asleep(c) | Known::Yes(c)) => match self.password(c, &text("password")) {
                None => {
                    let mut k = lock(&self.kept);
                    k.phones.retain(|p| p.sum != *c);
                    let _ = self.save(&k);
                    Response::error(401)
                }
                Some(Ok(())) => {
                    let mut k = lock(&self.kept);
                    if let Some(p) = k.phones.iter_mut().find(|p| p.sum == *c) {
                        p.used = crate::log::now();
                    }
                    let _ = self.save(&k);
                    Response::json(&json!({}))
                }
                Some(Err(e)) => failed(e),
            },
            ("leave", Known::Asleep(c) | Known::Yes(c)) => {
                let mut k = lock(&self.kept);
                k.phones.retain(|p| p.sum != *c);
                let _ = self.save(&k);
                Response { cookie: Some(format!("{COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0")), ..Response::json(&json!({})) }
            }
            (_, Known::Yes(c)) => {
                let Some((app, ctx)) = self.app.get().and_then(|a| Some((a.0.upgrade()?, a.1.clone()))) else { return Response::error(503) };
                let done = match what {
                    "link" => Ok(json!({ "station": self.station_of(&text("link")) })),
                    // looked through without keeping the window waiting
                    "log" => {
                        let (log, station) = crate::lock(&app).phone_log(&body);
                        Ok(api::log(&log, station, &body))
                    }
                    _ => {
                        let mut app = crate::lock(&app);
                        // signed out, or the page turned off, while it waited for its turn
                        let Known::Yes(who) = self.known(r) else { return Response::error(401) };
                        if !self.on() {
                            return Response::error(401);
                        }
                        let who = lock(&self.kept).phones.iter().find(|p| p.sum == who).map(|p| p.name.clone()).unwrap_or_default();
                        app.from_phone(&ctx, &who, what, &body)
                    }
                };
                ctx.request_repaint();
                let a = match done {
                    Ok(v) => Response::json(&v),
                    Err(e) => failed(e),
                };
                Response { cookie: self.again(r, c), ..a }
            }
            _ => Response::error(401),
        }
    }
}
