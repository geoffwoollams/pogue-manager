//! The station's side: what a program in arcade mode starts.
use crate::clock::{Clock, SystemClock};
use crate::keeper::{Effect, Keeper};
use crate::keys::{as_hex, Keys, Public};
use crate::message::*;
use crate::{lock, store, wire};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// What the program does. The calls come one after another from a thread of their own, never two at once, and one may take
/// its time: the time goes on being counted meanwhile. None may lock again by itself or keep time: that is done here.
pub trait Station: Send + Sync + 'static {
    /// A visitor's session begins. `session` is its name, for the folder of its saves: letters and digits only. `fresh` is
    /// false for one that goes on after the program was started again.
    fn begin(&self, session: &str, fresh: bool);
    /// It is over: close its games and destroy its saves.
    fn end(&self, session: &str);
    /// Cover everything. What runs is kept, paused where it can be.
    fn lock(&self, why: State);
    /// Uncover it: the visitor plays on.
    fn unlock(&self);
    /// This many minutes are left.
    fn warn(&self, minutes: u64);
    /// Something from the owner to the visitor.
    fn message(&self, text: &str);
    /// The name of the game that runs. Asked for often, from other threads: it answers at once.
    fn game(&self) -> Option<String>;
}

pub struct Options {
    /// Where the key, the paired apps and the session are kept: a folder of its own.
    pub dir: PathBuf,
    pub name: String,
    /// The program's version.
    pub version: String,
    /// [`crate::PORT`]; 0 for any that is free.
    pub port: u16,
    /// Whether to announce the station on the network.
    pub announce: bool,
    pub clock: Arc<dyn Clock>,
}

impl Options {
    pub fn new(dir: PathBuf, name: &str, version: &str) -> Options {
        Options { dir, name: name.into(), version: version.into(), port: crate::PORT, announce: true, clock: Arc::new(SystemClock::default()) }
    }
}

/// An app that may give this station commands.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Owner {
    #[serde(with = "as_hex")]
    pub key: Public,
    pub name: String,
    /// When it was paired, in seconds since 1970.
    pub since: u64,
}

/// What the station shows about pairing.
#[derive(Clone, Debug, PartialEq)]
pub enum Pairing {
    Off,
    /// This code can be typed in now.
    Code { code: String, secs_left: u64 },
    /// Too many wrong codes: no new one for so long.
    Wait { secs: u64 },
}

const CODE_LASTS_MS: u64 = 300_000;
const TRIES: u32 = 3;
const FIRST_PAUSE_MS: u64 = 30_000;
const LONGEST_PAUSE_MS: u64 = 600_000;
const MOST_OWNERS: usize = 32;

/// A connection has to have proved itself in this time.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// A paired app that says nothing for this long is gone.
const IDLE: Duration = Duration::from_secs(20);
const MOST_STRANGERS: usize = 24;
const MOST_STRANGERS_EACH: usize = 4;
const MOST_PER_OWNER: usize = 3;
/// New connections from one address in ten seconds.
const MOST_NEW: u32 = 40;
/// At most so many requests a second from one app.
const SHORTEST_GAP: Duration = Duration::from_millis(20);

#[derive(Default)]
struct PairState {
    code: Option<(String, u64, u32)>,
    pauses: u32,
    until: u64,
}

struct Conn {
    id: u64,
    ip: IpAddr,
    owner: Option<Public>,
    stream: TcpStream,
}

#[derive(Default)]
struct Conns {
    next: u64,
    open: Vec<Conn>,
    new: HashMap<IpAddr, (Instant, u32)>,
}

struct Shared {
    clock: Arc<dyn Clock>,
    keys: Keys,
    owners_file: PathBuf,
    version: String,
    name: Mutex<String>,
    owners: Mutex<Vec<Owner>>,
    keeper: Mutex<Keeper>,
    pair: Mutex<PairState>,
    conns: Mutex<Conns>,
    todo: Mutex<mpsc::Sender<Effect>>,
    station: Arc<dyn Station>,
    stop: AtomicBool,
    port: AtomicU16,
    trouble: Mutex<Option<String>>,
}

/// A station that is listening. Dropping it stops that; the session is kept.
pub struct Arcade {
    shared: Arc<Shared>,
    announce: bool,
    announced: Mutex<Option<crate::discover::Announced>>,
}

fn thread(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(f).map(|_| ())
}

impl Arcade {
    /// Only what is on this computer can fail here. A port that is taken is tried again until it is free: the time is kept
    /// meanwhile.
    pub fn start(o: Options, station: Arc<dyn Station>) -> Result<Arcade, String> {
        store::folder(&o.dir)?;
        let keys = Keys::load(&o.dir.join("station.key"))?;
        let owners_file = o.dir.join("owners.json");
        let owners = store::read_json::<Vec<Owner>>(&owners_file)?.unwrap_or_default();
        let (keeper, first) = Keeper::open(o.dir.join("session.json"), &*o.clock);
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            clock: o.clock,
            keys,
            owners_file,
            version: o.version,
            name: Mutex::new(crate::clean_name(&o.name)),
            owners: Mutex::new(owners),
            keeper: Mutex::new(keeper),
            pair: Mutex::default(),
            conns: Mutex::default(),
            todo: Mutex::new(tx),
            station: station.clone(),
            stop: AtomicBool::new(false),
            port: AtomicU16::new(o.port),
            trouble: Mutex::new(None),
        });
        thread("arcade-do", move || {
            for e in rx {
                match e {
                    Effect::Begin { session, fresh } => station.begin(&session, fresh),
                    Effect::End { session } => station.end(&session),
                    Effect::Lock(why) => station.lock(why),
                    Effect::Unlock => station.unlock(),
                    Effect::Warn(m) => station.warn(m),
                    Effect::Message(t) => station.message(&t),
                }
            }
        }).map_err(|e| e.to_string())?;
        shared.todo(first);
        let s = shared.clone();
        thread("arcade-time", move || {
            while !s.stop.load(Ordering::SeqCst) {
                {
                    let mut k = lock(&s.keeper);
                    let todo = k.tick(s.clock.now());
                    s.todo(todo);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }).map_err(|e| e.to_string())?;
        let listener = shared.listen();
        let s = shared.clone();
        thread("arcade-listen", move || s.accept(listener)).map_err(|e| e.to_string())?;
        let a = Arcade { shared, announce: o.announce, announced: Mutex::new(None) };
        a.announce();
        Ok(a)
    }

    fn announce(&self) {
        if self.announce {
            let mut a = lock(&self.announced);
            *a = None;
            *a = crate::discover::announce(&self.name(), self.port()).map_err(|e| eprintln!("arcade: not announced: {e}")).ok();
        }
    }

    pub fn status(&self) -> Status {
        self.shared.status()
    }

    /// The same commands, from the station itself: for its owner, behind the code.
    pub fn command(&self, what: &Command) -> Result<(), Refusal> {
        let mut k = lock(&self.shared.keeper);
        let (refused, todo) = k.local(what, self.shared.clock.now());
        self.shared.todo(todo);
        refused.map_or(Ok(()), Err)
    }

    pub fn name(&self) -> String {
        lock(&self.shared.name).clone()
    }
    pub fn set_name(&self, name: &str) {
        let name = crate::clean_name(name);
        if self.name() != name {
            *lock(&self.shared.name) = name;
            self.announce();
        }
    }
    pub fn port(&self) -> u16 {
        self.shared.port.load(Ordering::SeqCst)
    }
    /// Why it isn't listening, in English, for the log.
    pub fn trouble(&self) -> Option<String> {
        lock(&self.shared.trouble).clone()
    }

    /// Begins pairing with a new code, which is good for one app, five minutes and three tries.
    pub fn start_pairing(&self) -> Pairing {
        let mut p = lock(&self.shared.pair);
        let now = self.shared.clock.now();
        if now >= p.until {
            // rejection keeps every code as likely as any other
            let n = loop {
                let r = u32::from_le_bytes(crate::random::<4>());
                if r < u32::MAX - u32::MAX % 1_000_000 {
                    break r % 1_000_000;
                }
            };
            p.code = Some((format!("{n:06}"), now, TRIES));
        }
        drop(p);
        self.pairing()
    }
    pub fn stop_pairing(&self) {
        lock(&self.shared.pair).code = None;
    }
    pub fn pairing(&self) -> Pairing {
        let mut p = lock(&self.shared.pair);
        let now = self.shared.clock.now();
        if p.code.as_ref().is_some_and(|c| now - c.1 >= CODE_LASTS_MS) {
            p.code = None;
        }
        match &p.code {
            Some((code, since, _)) => Pairing::Code { code: code.clone(), secs_left: (since + CODE_LASTS_MS - now).div_ceil(1000) },
            None if now < p.until => Pairing::Wait { secs: (p.until - now).div_ceil(1000) },
            None => Pairing::Off,
        }
    }

    /// The apps that are paired.
    pub fn owners(&self) -> Vec<Owner> {
        lock(&self.shared.owners).clone()
    }
    /// Unpairs one, and ends its connections.
    pub fn forget(&self, key: &Public) -> Result<(), String> {
        let mut o = lock(&self.shared.owners);
        let left: Vec<Owner> = o.iter().filter(|x| x.key != *key).cloned().collect();
        store::write_json(&self.shared.owners_file, &left)?;
        *o = left;
        drop(o);
        for c in lock(&self.shared.conns).open.iter().filter(|c| c.owner == Some(*key)) {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
        Ok(())
    }
}

impl Drop for Arcade {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for c in &lock(&self.shared.conns).open {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
    }
}

impl Shared {
    /// Called with the keeper's lock held, so that what is to be done stays in order.
    fn todo(&self, todo: Vec<Effect>) {
        let tx = lock(&self.todo);
        for e in todo {
            let _ = tx.send(e);
        }
    }

    fn status(&self) -> Status {
        let game = self.station.game().map(|g| crate::clean(&g, 120));
        let name = lock(&self.name).clone();
        let mut k = lock(&self.keeper);
        let now = self.clock.now();
        let todo = k.tick(now);
        self.todo(todo);
        k.status(now, &name, &self.version, game)
    }

    fn listen(&self) -> Option<TcpListener> {
        let port = self.port.load(Ordering::SeqCst);
        let l = TcpListener::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port))).or_else(|_| TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))))
            .and_then(|l| {
                l.set_nonblocking(true)?;
                self.port.store(l.local_addr()?.port(), Ordering::SeqCst);
                Ok(l)
            });
        *lock(&self.trouble) = l.as_ref().err().map(|e| format!("port {port}: {e}"));
        l.ok()
    }

    fn accept(self: Arc<Self>, mut listener: Option<TcpListener>) {
        while !self.stop.load(Ordering::SeqCst) {
            let Some(l) = &listener else {
                std::thread::sleep(Duration::from_secs(1));
                listener = self.listen();
                continue;
            };
            match l.accept() {
                Ok((s, from)) => {
                    let Some(id) = self.admit(&s, from.ip().to_canonical()) else { continue };
                    let me = self.clone();
                    let run = thread("arcade-talk", move || {
                        let _ = me.serve(s, id);
                        me.leave(id);
                    });
                    if run.is_err() {
                        self.leave(id);
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(30)),
            }
        }
    }

    /// Room for one more that hasn't proved itself: one address can't take it all, and when all is taken any one of them goes,
    /// so that the owner's app gets through a crowd.
    fn admit(&self, s: &TcpStream, ip: IpAddr) -> Option<u64> {
        s.set_nonblocking(false).ok()?;
        let copy = s.try_clone().ok()?;
        let mut c = lock(&self.conns);
        if c.new.len() > 2000 {
            c.new.clear();
        }
        let n = c.new.entry(ip).or_insert((Instant::now(), 0));
        if n.0.elapsed() > Duration::from_secs(10) {
            *n = (Instant::now(), 0);
        }
        n.1 += 1;
        if n.1 > MOST_NEW {
            return None;
        }
        let strangers: Vec<usize> = (0..c.open.len()).filter(|i| c.open[*i].owner.is_none()).collect();
        if strangers.iter().filter(|i| c.open[**i].ip == ip).count() >= MOST_STRANGERS_EACH {
            return None;
        }
        if strangers.len() >= MOST_STRANGERS {
            let gone = c.open.swap_remove(strangers[u32::from_le_bytes(crate::random::<4>()) as usize % strangers.len()]);
            let _ = gone.stream.shutdown(Shutdown::Both);
        }
        c.next += 1;
        let id = c.next;
        c.open.push(Conn { id, ip, owner: None, stream: copy });
        Some(id)
    }

    fn leave(&self, id: u64) {
        lock(&self.conns).open.retain(|c| c.id != id);
    }

    /// The connection has proved whose it is. An app that lost its connections without the station knowing gets the oldest's place.
    fn proved(&self, id: u64, key: Public) -> bool {
        let mut c = lock(&self.conns);
        let theirs: Vec<usize> = (0..c.open.len()).filter(|i| c.open[*i].owner == Some(key)).collect();
        if theirs.len() >= MOST_PER_OWNER {
            let oldest = theirs.into_iter().min_by_key(|i| c.open[*i].id).expect("there are some");
            let gone = c.open.swap_remove(oldest);
            let _ = gone.stream.shutdown(Shutdown::Both);
        }
        // not there any more when it had to make room
        c.open.iter_mut().find(|c| c.id == id).map(|c| c.owner = Some(key)).is_some()
    }

    fn is_owner(&self, key: &Public) -> bool {
        lock(&self.owners).iter().any(|o| o.key == *key)
    }

    fn serve(&self, mut s: TcpStream, id: u64) -> std::io::Result<()> {
        let by = Instant::now() + HANDSHAKE;
        let mut c = match wire::greeted(&mut s, by)? {
            wire::Wants::Pair => return self.pair(s, by),
            wire::Wants::Talk => wire::answer_talk(s, &self.keys, |k| self.is_owner(k), by)?,
        };
        // Only a first request proves that the app is there now: the handshake's first message could be an old one sent again
        let mut request = c.read_bytes(by)?;
        if !self.proved(id, c.remote) {
            return Ok(());
        }
        c.stream.set_write_timeout(Some(HANDSHAKE))?;
        loop {
            let began = Instant::now();
            // looked at each time: it may have been unpaired since
            if self.stop.load(Ordering::SeqCst) || !self.is_owner(&c.remote) {
                return Ok(());
            }
            c.send(&self.answer(&request))?;
            request = c.read_bytes(began + IDLE)?;
            std::thread::sleep(SHORTEST_GAP.saturating_sub(began.elapsed()));
        }
    }

    fn answer(&self, request: &[u8]) -> Answer {
        let refused = match serde_json::from_slice(request) {
            Ok(Request::Status) => None,
            Ok(Request::Do { id, by, session, what }) => {
                let mut k = lock(&self.keeper);
                let (refused, todo) = k.command(&id, &by, session.as_deref(), &what, self.clock.now());
                self.todo(todo);
                refused
            }
            // from an app that knows more than this station
            Err(_) => Some(Refusal::Unknown),
        };
        Answer { refused, status: self.status() }
    }

    /// The code, for one try. The try is taken before anything is answered, so that many at once are no more than three.
    fn take_try(&self) -> Option<String> {
        let mut p = lock(&self.pair);
        let now = self.clock.now();
        let (code, since, tries) = p.code.as_mut()?;
        if now - *since >= CODE_LASTS_MS {
            p.code = None;
            return None;
        }
        *tries -= 1;
        let (code, last) = (code.clone(), *tries == 0);
        if last {
            p.code = None;
            p.until = now + (FIRST_PAUSE_MS << p.pauses.min(10)).min(LONGEST_PAUSE_MS);
            p.pauses += 1;
        }
        Some(code)
    }

    fn pair(&self, s: TcpStream, by: Instant) -> std::io::Result<()> {
        let mut used = None;
        let (mut c, name) = wire::answer_pair(s, &self.keys, || { used = self.take_try(); used.clone() }, by)?;
        {
            let mut owners = lock(&self.owners);
            {
                let mut p = lock(&self.pair);
                // one app for each code, and none after the owner has taken it back
                let shown = p.code.as_ref().map(|c| &c.0) == used.as_ref();
                if !shown && !(p.code.is_none() && p.until > self.clock.now()) {
                    return Ok(());
                }
                *p = PairState::default();
            }
            let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let mut list: Vec<Owner> = owners.iter().filter(|o| o.key != c.remote).cloned().collect();
            if list.len() >= MOST_OWNERS {
                eprintln!("arcade: {MOST_OWNERS} apps are paired already");
                return Ok(());
            }
            list.push(Owner { key: c.remote, name, since });
            store::write_json(&self.owners_file, &list).map_err(std::io::Error::other)?;
            *owners = list;
        }
        c.send(&Paired { protocol: crate::PROTOCOL, name: lock(&self.name).clone() })
    }
}
