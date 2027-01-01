//! Payment systems and websites that add credit: https on a port of its own, off until it is turned on. Every request is signed
//! with a key that only the other side has. Nothing can be taken away here, and no PIN or save can be read.
mod answer;
mod dialog;
pub(crate) mod keys;
#[cfg(test)]
mod tests;

pub(crate) use dialog::Open;

use crate::web::{http, write, Line, Lines, Web};
use keys::Certificate;
use pogue_arcade_protocol::accounts::login_key;
use pogue_arcade_protocol::events::FORMER;
use pogue_arcade_protocol::owner::Till;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::net::IpAddr;
#[cfg(test)]
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PORT: u16 = 5556;
const MOST_SYSTEMS: usize = 50;
const HOUR: u64 = 3600;
/// The log of all requests is halved when it gets larger.
const LARGEST_LOG: u64 = 2 * 1024 * 1024;
/// Of so many deleted customers it is remembered that systems may go on asking for them.
const MOST_FORMER: usize = 2000;

/// What deleted customers logged in with, only as checksums.
#[derive(Serialize, Deserialize, Default)]
struct Former {
    salt: String,
    sums: VecDeque<String>,
    /// The last lines of the log, once somebody has looked at them: not read again for each look.
    #[serde(skip)]
    last: Option<VecDeque<Noted>>,
}

/// A line of the log: when, from where, whose, what, and what came of it.
type Noted = (i64, String, String, String, String);
/// So many of them are kept to be looked at.
const MOST_NOTED: usize = 200;
/// A refusal of one kind, for one system at one address, is written down once in this time, and so many of all in it.
const QUIET: Duration = Duration::from_secs(60);
const MOST_QUIET: usize = 30;

/// The refusals that were written down lately.
#[derive(Default)]
struct Quiet {
    /// When one of a kind was written last, and how many came since.
    by: HashMap<(IpAddr, String, &'static str), (Option<Instant>, u32)>,
    all: VecDeque<Instant>,
    /// Those that were not, because there were too many of all kinds.
    more: u32,
}
impl Former {
    fn sum(&self, login: &str) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(format!("{} {}", self.salt, login_key(login))).iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// What was asked for, without the customer it was for, if that is somebody deleted. The rest stays.
fn without(what: &str, is_former: impl Fn(&str) -> bool) -> Option<String> {
    let (kind, rest) = what.split_once(": ").filter(|(k, _)| ["balance", "create", "add"].contains(k))?;
    // (nobody knows what a system sends for a name)
    let ends = rest.match_indices(", ").map(|(i, _)| i).filter(|_| kind == "add").chain([rest.len()]);
    let end = ends.into_iter().find(|i| is_former(&rest[..*i]))?;
    let (key, mut more) = (login_key(&rest[..end]).to_ascii_lowercase(), rest[end..].to_string());
    // the payment's reference may have it too
    let from = more.rfind(", ").map_or(more.len(), |i| i + 2);
    let mut at = from;
    while let Some(i) = more[at..].to_ascii_lowercase().find(&key) {
        more.replace_range(at + i..at + i + key.len(), FORMER);
        at += i + FORMER.len();
    }
    Some(format!("{kind}: {FORMER}{more}"))
}

/// A system that may ask for something.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct System {
    pub id: String,
    /// In the log, and in what customers' accounts say of a payment.
    pub name: String,
    /// The half of its key that only recognises signatures, in hex. The other half isn't kept here.
    key: String,
    pub add: bool,
    pub passes: bool,
    pub read: bool,
    pub create: bool,
    /// The addresses it may come from, as "203.0.113.7" or "203.0.113.0/24"; none: from anywhere.
    pub from: Vec<String>,
    /// Credit in one payment and in one day at most, in seconds.
    pub most_once: u64,
    pub most_a_day: u64,
    /// Payments in a day and requests in a minute at most.
    pub most_payments: u32,
    pub most_a_minute: u32,
    /// The longest pass in seconds, and passes and new accounts in a day at most.
    pub longest_pass: u64,
    pub most_passes: u32,
    pub most_new: u32,
    pub added: i64,
    pub used: i64,
    /// What came on which day, counted before it is given.
    day: i64,
    day_secs: u64,
    day_payments: u32,
    day_passes: u32,
    day_new: u32,
    /// Nothing that was signed up to then counts any more after a start: nobody knows the one-time numbers then.
    signed_to: i64,
}
impl Default for System {
    fn default() -> System {
        System {
            id: String::new(), name: String::new(), key: String::new(), add: true, passes: false, read: false, create: false, from: vec![],
            most_once: 40 * HOUR, most_a_day: 400 * HOUR, most_payments: 200, most_a_minute: 60, longest_pass: 31 * 24 * HOUR, most_passes: 50, most_new: 50, added: 0, used: 0, day: 0, day_secs: 0, day_payments: 0, day_passes: 0, day_new: 0, signed_to: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Kept {
    on: bool,
    port: u16,
    /// Files with the owner's own certificate and its key; empty: the one that this desk makes for itself.
    certificate: String,
    key: String,
    systems: Vec<System>,
}
impl Default for Kept {
    fn default() -> Kept {
        Kept { on: false, port: PORT, certificate: String::new(), key: String::new(), systems: vec![] }
    }
}

/// What one system did lately.
#[derive(Default)]
struct Lately {
    /// Its one-time numbers, and the same by the time each was signed at.
    numbers: HashSet<String>,
    by_time: BTreeSet<(i64, String)>,
    /// Nothing that was signed before this counts any more: its number has been forgotten.
    floor: i64,
    /// Nor what was signed before this, as it stood written at the start: its number may have come before that.
    start: i64,
    /// As it is written down.
    signed_to: i64,
    asked: VecDeque<Instant>,
}

struct Running {
    stop: Arc<AtomicBool>,
    port: u16,
}

pub struct Payments {
    dir: PathBuf,
    kept: Mutex<Kept>,
    till: Till,
    web: Arc<Web>,
    /// By the system's id.
    lately: Mutex<BTreeMap<String, Lately>>,
    /// Requests that weren't let in, by address.
    refused: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    quiet: Mutex<Quiet>,
    running: Mutex<Option<Running>>,
    starting: Mutex<()>,
    error: Mutex<Option<String>>,
    lines: Arc<Lines>,
    /// Held while the log is written.
    logging: Mutex<Former>,
    paying: Mutex<()>,
    /// By which clock requests are looked at, in seconds since 1970.
    clock: fn() -> i64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    crate::lock(m)
}

/// Whether an address is in a list of addresses and networks; everybody is in an empty one.
fn is_in(list: &[String], a: IpAddr) -> bool {
    list.is_empty() || list.iter().filter_map(|n| network(n)).any(|(net, bits)| match (a.to_canonical(), net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => bits == 0 || (a.to_bits() ^ n.to_bits()) >> (32 - bits) == 0,
        (IpAddr::V6(a), IpAddr::V6(n)) => bits == 0 || (a.to_bits() ^ n.to_bits()) >> (128 - bits) == 0,
        _ => false,
    })
}
/// An address with how much of it counts.
fn network(text: &str) -> Option<(IpAddr, u32)> {
    let (a, bits) = text.split_once('/').map_or((text, None), |(a, b)| (a, Some(b)));
    let a: IpAddr = a.parse().ok()?;
    let whole = if a.is_ipv4() { 32 } else { 128 };
    let bits = bits.map_or(Some(whole), |b| b.parse().ok().filter(|b| *b <= whole))?;
    Some((a, bits))
}

impl Payments {
    pub fn open(dir: PathBuf, till: Till, web: Arc<Web>) -> Arc<Payments> {
        let file = dir.join("payments.json");
        let kept = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                // it is put aside, as nobody but the other sides has the keys
                eprintln!("pogue-manager: {}: {e}", file.display());
                let _ = std::fs::rename(&file, file.with_extension("broken"));
                Kept::default()
            }),
            Err(_) => Kept::default(),
        };
        let former = std::fs::read(dir.join("former.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Arc::new(Payments {
            dir, kept: Mutex::new(kept), till, web, lately: Mutex::default(), refused: Mutex::default(), quiet: Mutex::default(), running: Mutex::default(), starting: Mutex::default(), error: Mutex::default(), lines: Arc::default(),
            logging: Mutex::new(former), paying: Mutex::default(), clock: crate::log::now,
        })
    }

    pub fn on(&self) -> bool {
        lock(&self.kept).on
    }
    #[cfg(test)]
    fn is_running(&self) -> bool {
        lock(&self.running).is_some()
    }
    pub fn port(&self) -> u16 {
        lock(&self.running).as_ref().map_or_else(|| lock(&self.kept).port, |r| r.port)
    }
    pub fn systems(&self) -> Vec<System> {
        lock(&self.kept).systems.clone()
    }

    fn save(&self, k: &Kept) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        write(&self.dir.join("payments.json"), &serde_json::to_vec_pretty(k).map_err(|e| e.to_string())?)
    }
    /// What can't be written isn't changed.
    fn change<T>(&self, f: impl FnOnce(&mut Kept) -> T) -> Result<T, String> {
        let mut k = lock(&self.kept);
        let mut new = k.clone();
        let r = f(&mut new);
        if new != *k {
            self.save(&new)?;
            *k = new;
        }
        Ok(r)
    }

    pub fn turn(self: &Arc<Self>, on: bool) -> Result<(), String> {
        self.change(|k| k.on = on)?;
        self.again();
        Ok(())
    }
    /// The port, and the files of an own certificate.
    fn set(self: &Arc<Self>, port: u16, certificate: &str, key: &str) -> Result<(), String> {
        self.change(|k| (k.port, k.certificate, k.key) = (port, certificate.trim().into(), key.trim().into()))?;
        self.again();
        Ok(())
    }
    fn again(self: &Arc<Self>) {
        self.stop();
        *lock(&self.error) = None;
        self.start();
    }

    /// Lets a system in. What it has to sign with, which nobody can be told again.
    fn add(&self, mut s: System) -> Result<String, String> {
        let (secret, public) = keys::new()?;
        s.name = pogue_arcade_protocol::clean_name(&s.name);
        (s.id, s.key, s.added) = (pogue_arcade_protocol::hex(&pogue_arcade_protocol::random::<8>()), public, crate::log::now());
        self.change(|k| {
            // two of the same name couldn't be told apart in the log, and would share their payments' references
            if s.name.is_empty() || k.systems.iter().any(|o| o.name.eq_ignore_ascii_case(&s.name)) {
                return Err(t!("Give it a name that isn't used yet.").to_string());
            }
            if k.systems.len() >= MOST_SYSTEMS {
                return Err(t!("That can't be done.").to_string());
            }
            k.systems.push(s);
            Ok(secret)
        })?
    }
    /// Its rights, limits and addresses.
    fn alter(&self, s: &System) -> Result<(), String> {
        self.change(|k| {
            if let Some(o) = k.systems.iter_mut().find(|o| o.id == s.id) {
                (o.add, o.passes, o.read, o.create, o.from) = (s.add, s.passes, s.read, s.create, s.from.clone());
                (o.most_once, o.most_a_day, o.most_payments, o.most_a_minute) = (s.most_once, s.most_a_day, s.most_payments, s.most_a_minute);
                (o.longest_pass, o.most_passes, o.most_new) = (s.longest_pass, s.most_passes, s.most_new);
            }
        })
    }
    fn remove(&self, id: &str) -> Result<(), String> {
        self.change(|k| k.systems.retain(|s| s.id != id))?;
        lock(&self.lately).remove(id);
        Ok(())
    }

    /// One line for each request: when, from where, whose, what, and what came of it. Never a PIN or a key.
    fn note(&self, from: IpAddr, system: &str, what: &str, said: &str) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut former = lock(&self.logging);
        // one who is back is nobody's former customer
        let gone = |l: &str| former.sums.contains(&former.sum(l)) && self.till.accounts().is_none_or(|a| a.by_login(l).is_none());
        let what = if former.sums.is_empty() { None } else { without(what, gone) }.unwrap_or_else(|| what.into());
        let file = self.dir.join("requests.log");
        if file.metadata().is_ok_and(|m| m.len() > LARGEST_LOG) {
            let old = std::fs::read(&file).unwrap_or_default();
            let half = old.iter().skip(old.len() / 2).position(|b| *b == b'\n').map_or(old.len(), |n| old.len() / 2 + n + 1);
            let _ = write(&file, &old[half..]);
        }
        let noted: Noted = ((self.clock)(), from.to_string(), system.into(), what, said.into());
        let line = serde_json::json!(noted).to_string() + "\n";
        match std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&file).and_then(|mut f| f.write_all(line.as_bytes())) {
            Ok(()) => {
                if let Some(l) = &mut former.last {
                    l.push_back(noted);
                    let more = l.len().saturating_sub(MOST_NOTED);
                    l.drain(..more);
                }
            }
            Err(e) => eprintln!("pogue-manager: {}: {e}", file.display()),
        }
    }
    /// The same for one that wasn't let in or has to wait: whoever sends many of them doesn't fill the log with them. The next
    /// line says how many more there were.
    fn note_refused(&self, from: IpAddr, system: &str, what: &str, why: &'static str) {
        let said = {
            let mut q = lock(&self.quiet);
            let q = &mut *q;
            while q.all.front().is_some_and(|t| t.elapsed() >= QUIET) {
                q.all.pop_front();
            }
            if q.by.len() >= 1000 {
                q.by.retain(|_, t| t.0.is_some_and(|t| t.elapsed() < QUIET));
            }
            let full = q.all.len() >= MOST_QUIET;
            let one = q.by.entry((from, system.to_string(), why)).or_default();
            if one.0.is_some_and(|t| t.elapsed() < QUIET) || full {
                one.1 += u32::from(!full);
                q.more += u32::from(full);
                return;
            }
            let more = one.1 + q.more;
            (*one, q.more) = ((Some(Instant::now()), 0), 0);
            q.all.push_back(Instant::now());
            if more > 0 { format!("{why} (and {more} more)") } else { why.into() }
        };
        self.note(from, system, what, &said);
    }
    /// A customer who logged in with these is deleted: they go out of the log, and don't come into it again.
    pub(crate) fn forget(&self, logins: &[String]) -> Result<(), String> {
        if logins.is_empty() {
            return Ok(());
        }
        let mut former = lock(&self.logging);
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        if former.salt.is_empty() {
            former.salt = pogue_arcade_protocol::hex(&pogue_arcade_protocol::random::<16>());
        }
        for l in logins {
            let sum = former.sum(l);
            former.sums.retain(|s| *s != sum);
            former.sums.push_back(sum);
        }
        let more = former.sums.len().saturating_sub(MOST_FORMER);
        former.sums.drain(..more);
        write(&self.dir.join("former.json"), &serde_json::to_vec(&*former).map_err(|e| e.to_string())?)?;
        let file = self.dir.join("requests.log");
        let old = match std::fs::read(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            r => r.map_err(|e| format!("{}: {e}", file.display()))?,
        };
        let theirs: Vec<String> = logins.iter().map(|l| login_key(l)).collect();
        let (mut new, mut changed) = (Vec::with_capacity(old.len()), false);
        for l in old.split_inclusive(|b| *b == b'\n') {
            let line = serde_json::from_slice::<(i64, String, String, String, String)>(l).ok();
            match line.and_then(|(when, from, system, what, said)| Some((when, from, system, without(&what, |x| theirs.contains(&login_key(x)))?, said))) {
                Some(l) => {
                    changed = true;
                    serde_json::to_writer(&mut new, &l).map_err(|e| e.to_string())?;
                    new.push(b'\n');
                }
                None => new.extend(l),
            }
        }
        if !changed {
            return Ok(());
        }
        former.last = None;
        write(&file, &new)
    }
    /// The last lines, the newest first. The file is read once.
    fn noted(&self, most: usize) -> Vec<Noted> {
        let mut former = lock(&self.logging);
        let last = former.last.get_or_insert_with(|| {
            let text = std::fs::read(self.dir.join("requests.log")).unwrap_or_default();
            let mut last: VecDeque<Noted> = String::from_utf8_lossy(&text).lines().rev().filter_map(|l| serde_json::from_str(l).ok()).take(MOST_NOTED).collect();
            last.make_contiguous().reverse();
            last
        });
        last.iter().rev().take(most).cloned().collect()
    }

    fn certificate(&self) -> Result<Certificate, String> {
        let k = lock(&self.kept).clone();
        if k.certificate.is_empty() && k.key.is_empty() {
            return Ok(Certificate::Desk(self.web.certificate()?));
        }
        Certificate::own(Path::new(&k.certificate), Path::new(&k.key))
    }

    /// Answers from now on, if it is turned on.
    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            let one = lock(&me.starting);
            if lock(&me.running).is_some() || !me.on() {
                return;
            }
            let begin = || -> Result<_, String> {
                let certificate = Arc::new(me.certificate()?);
                let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().map_err(|e| e.to_string())?
                    .with_no_client_auth().with_cert_resolver(certificate.clone());
                tls.alpn_protocols = vec![b"http/1.1".to_vec()];
                let port = lock(&me.kept).port;
                let l = crate::web::listen(port)?;
                let port = l.local_addr().map_err(|e| e.to_string())?.port();
                Ok((l, port, Arc::new(tls), certificate))
            };
            let (l, port, tls, certificate) = match begin() {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("pogue-manager: payments: {e}");
                    *lock(&me.error) = Some(e);
                    return;
                }
            };
            let stop = Arc::new(AtomicBool::new(false));
            {
                let mut running = lock(&me.running);
                if !me.on() {
                    return;
                }
                *running = Some(Running { stop: stop.clone(), port });
            }
            drop(one);
            let (w, s) = (me.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut looked = Instant::now();
                while !s.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(500));
                    if looked.elapsed() > Duration::from_secs(60) {
                        looked = Instant::now();
                        // another one is there, or it gets old
                        if let Err(e) = certificate.again(&w.web) {
                            eprintln!("pogue-manager: payments: {e}");
                        }
                    }
                }
            });
            for c in l.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(c) = c else {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };
                let Ok(from) = c.peer_addr().map(|a| a.ip().to_canonical()) else { continue };
                // whoever can't be one of them doesn't get as far as saying hello
                if !lock(&me.kept).systems.iter().any(|s| is_in(&s.from, from)) {
                    continue;
                }
                let Some(line) = Line::new(&me.lines, &c) else { continue };
                let (tls, stop, me) = (tls.clone(), stop.clone(), me.clone());
                let _ = std::thread::Builder::new().name("payments".into()).spawn(move || {
                    http::serve(c, tls, &stop, false, |r| {
                        let (a, known) = me.answer(r, from);
                        line.is_system(Some(r.header("pogue-system").unwrap_or_default().to_string()).filter(|_| known));
                        (a, known)
                    });
                });
            }
        });
    }

    fn stop(&self) {
        if let Some(r) = lock(&self.running).take() {
            r.stop.store(true, Ordering::SeqCst);
            // it waits for somebody to come
            crate::web::wake(r.port);
        }
    }
}
