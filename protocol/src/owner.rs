//! The owner's side: every station that was paired, each with a thread of its own that stays connected to it.
use crate::discover::Search;
use crate::keys::{as_hex, Keys, Public};
use crate::message::*;
use crate::wire::{self, Channel, PairError};
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub use crate::discover::Found;

const ASK_EVERY: Duration = Duration::from_secs(1);
const CONNECT: Duration = Duration::from_secs(2);
const ANSWER: Duration = Duration::from_secs(5);
/// Addresses tried in one round beside the last one that was right: anyone can announce stations that don't exist.
const OTHERS_EACH_ROUND: usize = 4;
const MOST_WAITING: usize = 20;

#[derive(Serialize, Deserialize, Clone)]
struct Kept {
    #[serde(with = "as_hex")]
    key: Public,
    name: String,
    addr: Option<SocketAddr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Not tried yet.
    Looking,
    Connected,
    /// Not there.
    Gone,
    /// Something is there that doesn't know this app: the station unpaired it, or it is another computer.
    Refused,
}

#[derive(Clone)]
struct Order {
    id: String,
    by: Moment,
    session: Option<String>,
    what: Command,
}

struct Now {
    kept: Kept,
    link: Link,
    status: Option<(Status, Instant)>,
    orders: VecDeque<Order>,
    removed: bool,
}

struct Line {
    now: Mutex<Now>,
    bell: Condvar,
}

/// A paired station as it is now.
#[derive(Clone, Debug)]
pub struct View {
    pub key: Public,
    pub name: String,
    pub addr: Option<SocketAddr>,
    pub link: Link,
    /// The last that was heard.
    pub status: Option<Status>,
    /// The time left now: while a station can't be reached it goes on counting, and so does this.
    pub left_secs: u64,
    /// Since when nothing was heard.
    pub silent: Option<Duration>,
    /// A command whose answer hasn't come.
    pub waiting: bool,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// What became of a command.
    Done { key: Public, name: String, what: Command, refused: Option<Refusal> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum PairFailed {
    /// Nothing answers at this address.
    NotThere,
    /// The station isn't showing a code.
    NotPairing,
    WrongCode,
    /// A file or the network, in English.
    Other(String),
}

struct Inner {
    file: PathBuf,
    keys: Keys,
    name: String,
    lines: Mutex<Vec<Arc<Line>>>,
    events: Mutex<VecDeque<Event>>,
    search: Search,
    wake: Arc<dyn Fn() + Send + Sync>,
}

pub struct Console {
    inner: Arc<Inner>,
}

impl Console {
    /// `name` is how stations list this app; `wake` is called, from any thread, when there is something new to show.
    pub fn open(dir: &Path, name: &str, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Console, String> {
        store::folder(dir)?;
        let file = dir.join("stations.json");
        let kept = store::read_json::<Vec<Kept>>(&file)?.unwrap_or_default();
        let inner = Arc::new(Inner {
            file,
            keys: Keys::load(&dir.join("owner.key"))?,
            name: name.into(),
            lines: Mutex::default(),
            events: Mutex::default(),
            search: Search::start(wake.clone()),
            wake,
        });
        for k in kept {
            inner.add(k)?;
        }
        inner.search.want(lock(&inner.lines).iter().map(|l| lock(&l.now).kept.name.clone()).collect());
        Ok(Console { inner })
    }

    pub fn stations(&self) -> Vec<View> {
        lock(&self.inner.lines).iter().map(|l| l.view()).collect()
    }

    /// Stations announced on the network, but for those that are connected.
    pub fn found(&self) -> Vec<Found> {
        let used = self.inner.used(None);
        self.inner.search.found().into_iter().filter(|f| !f.addrs.iter().any(|a| used.contains(a))).collect()
    }

    /// Gives a station a command. `session` is the one it is meant for ("" for none); None when it doesn't matter.
    /// False when it isn't connected: nothing is kept for later.
    pub fn give(&self, key: &Public, session: Option<&str>, what: Command) -> bool {
        let Some(line) = self.inner.line(key) else { return false };
        let mut n = lock(&line.now);
        let Some((s, heard)) = &n.status else { return false };
        if n.link != Link::Connected || n.orders.len() >= MOST_WAITING {
            return false;
        }
        let by = Moment { start: s.now.start.clone(), ms: s.now.ms + heard.elapsed().as_millis() as u64 + GOOD_FOR_MS };
        n.orders.push_back(Order { id: crate::hex(&crate::random::<16>()), by, session: session.map(String::from), what });
        line.bell.notify_all();
        true
    }

    /// What happened since this was last asked.
    pub fn events(&self) -> Vec<Event> {
        lock(&self.inner.events).drain(..).collect()
    }

    /// Pairs with the station at `address` ("192.168.1.20", "station-3", with ":port" when it isn't the usual one) that shows
    /// `code`. Takes up to some seconds. The station's name.
    pub fn pair(&self, address: &str, code: &str) -> Result<String, PairFailed> {
        self.inner.pair(address, code)
    }

    /// The same on a thread of its own.
    pub fn pair_later(&self, address: String, code: String) -> std::sync::mpsc::Receiver<Result<String, PairFailed>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let inner = self.inner.clone();
        std::thread::spawn(move || {
            let _ = tx.send(inner.pair(&address, &code));
            (inner.wake)();
        });
        rx
    }

    /// Takes a station off the list. It still knows this app until it is unpaired there too.
    pub fn remove(&self, key: &Public) -> Result<(), String> {
        let mut lines = lock(&self.inner.lines);
        let Some(i) = lines.iter().position(|l| lock(&l.now).kept.key == *key) else { return Ok(()) };
        let line = lines.remove(i);
        if let Err(e) = self.inner.save(&lines) {
            lines.insert(i, line);
            return Err(e);
        }
        line.end();
        Ok(())
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        for l in lock(&self.inner.lines).iter() {
            l.end();
        }
    }
}

impl Line {
    fn end(&self) {
        lock(&self.now).removed = true;
        self.bell.notify_all();
    }

    fn view(&self) -> View {
        let n = lock(&self.now);
        let left_secs = match &n.status {
            Some((s, heard)) if s.state == State::Playing => s.left_secs.saturating_sub(heard.elapsed().as_secs()),
            Some((s, _)) => s.left_secs,
            None => 0,
        };
        View {
            key: n.kept.key,
            name: n.kept.name.clone(),
            addr: n.kept.addr,
            link: n.link,
            left_secs,
            silent: n.status.as_ref().map(|s| s.1.elapsed()),
            status: n.status.as_ref().map(|s| s.0.clone()),
            waiting: !n.orders.is_empty(),
        }
    }

    fn sleep<'a>(&self, n: MutexGuard<'a, Now>, t: Duration) -> MutexGuard<'a, Now> {
        self.bell.wait_timeout(n, t).map(|x| x.0).unwrap_or_else(|e| e.into_inner().0)
    }
}

impl Inner {
    fn line(&self, key: &Public) -> Option<Arc<Line>> {
        lock(&self.lines).iter().find(|l| lock(&l.now).kept.key == *key).cloned()
    }

    /// The addresses of the stations that are connected, but for one.
    fn used(&self, but: Option<&Arc<Line>>) -> Vec<SocketAddr> {
        let lines = lock(&self.lines).clone();
        lines.iter().filter(|l| but.is_none_or(|b| !Arc::ptr_eq(b, l))).filter_map(|l| {
            let n = lock(&l.now);
            n.kept.addr.filter(|_| n.link == Link::Connected)
        }).collect()
    }

    fn save(&self, lines: &[Arc<Line>]) -> Result<(), String> {
        self.search.want(lines.iter().map(|l| lock(&l.now).kept.name.clone()).collect());
        store::write_json(&self.file, &lines.iter().map(|l| lock(&l.now).kept.clone()).collect::<Vec<_>>())
    }

    fn add(self: &Arc<Self>, kept: Kept) -> Result<(), String> {
        let line = Arc::new(Line {
            now: Mutex::new(Now { kept, link: Link::Looking, status: None, orders: VecDeque::new(), removed: false }),
            bell: Condvar::new(),
        });
        let (me, l) = (self.clone(), line.clone());
        std::thread::Builder::new().name("arcade-station".into()).spawn(move || me.keep_up(l)).map_err(|e| e.to_string())?;
        lock(&self.lines).push(line);
        Ok(())
    }

    fn pair(self: &Arc<Self>, address: &str, code: &str) -> Result<String, PairFailed> {
        let code: String = code.chars().filter_map(|c| c.to_digit(10)).map(|d| (b'0' + d as u8) as char).collect();
        let mut last = PairFailed::NotThere;
        for addr in addresses(address).into_iter().take(6) {
            let Ok(s) = TcpStream::connect_timeout(&addr, CONNECT) else { continue };
            let by = Instant::now() + ANSWER;
            match wire::pair(s, &self.keys, &code, &self.name, by) {
                Ok(mut c) => {
                    let p: Paired = c.read(by).map_err(|_| PairFailed::NotPairing)?;
                    let name = crate::clean_name(&p.name);
                    let kept = Kept { key: c.remote, name: name.clone(), addr: Some(addr) };
                    // one that was paired before begins afresh
                    let old = {
                        let mut lines = lock(&self.lines);
                        lines.iter().position(|l| lock(&l.now).kept.key == c.remote).map(|i| lines.remove(i))
                    };
                    if let Some(o) = old {
                        o.end();
                    }
                    self.add(kept).map_err(PairFailed::Other)?;
                    let lines = lock(&self.lines);
                    self.save(&lines).map_err(PairFailed::Other)?;
                    return Ok(name);
                }
                Err(PairError::Code) => return Err(PairFailed::WrongCode),
                Err(PairError::Closed) => last = PairFailed::NotPairing,
                Err(PairError::Io(e)) => last = PairFailed::Other(e.to_string()),
            }
        }
        Err(last)
    }

    fn keep_up(self: Arc<Self>, line: Arc<Line>) {
        let mut wait = Duration::from_millis(500);
        // a station with too many at its door turns this app away too: only one that goes on doing it doesn't know it
        let mut refused: Option<(Instant, u32)> = None;
        loop {
            let found = self.connect(&line);
            if lock(&line.now).removed {
                return;
            }
            match found {
                Ok((c, addr)) => {
                    wait = Duration::from_millis(500);
                    refused = None;
                    let _ = self.stay(&line, c, addr);
                    let mut n = lock(&line.now);
                    if n.removed {
                        return;
                    }
                    n.link = Link::Gone;
                }
                Err(Link::Refused) => {
                    let r = refused.get_or_insert((Instant::now(), 0));
                    r.1 += 1;
                    lock(&line.now).link = if r.1 >= 4 && r.0.elapsed() > Duration::from_secs(5) { Link::Refused } else { Link::Gone };
                }
                Err(link) => {
                    refused = None;
                    lock(&line.now).link = link;
                }
            }
            (self.wake)();
            let n = line.sleep(lock(&line.now), wait);
            if n.removed {
                return;
            }
            wait = (wait * 2).min(Duration::from_secs(4));
        }
    }

    fn connect(&self, line: &Arc<Line>) -> Result<(Channel, SocketAddr), Link> {
        let kept = lock(&line.now).kept.clone();
        let used = self.used(Some(line));
        let mut found = self.search.found();
        // the ones with its name first, the rest in any order
        let salt = crate::random::<1>()[0] as usize;
        let n = found.len().max(1);
        found.rotate_left(salt % n);
        found.sort_by_key(|f| f.name != kept.name);
        let mut try_these: Vec<SocketAddr> = kept.addr.into_iter().collect();
        for a in found.into_iter().flat_map(|f| f.addrs) {
            if try_these.len() > OTHERS_EACH_ROUND {
                break;
            }
            if !try_these.contains(&a) && !used.contains(&a) {
                try_these.push(a);
            }
        }
        let mut link = Link::Gone;
        for addr in try_these {
            let Ok(s) = TcpStream::connect_timeout(&addr, CONNECT) else { continue };
            match wire::talk(s, &self.keys, &kept.key, Instant::now() + ANSWER) {
                Ok(c) => return Ok((c, addr)),
                Err(e) if kept.addr == Some(addr) && !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => link = Link::Refused,
                Err(_) => {}
            }
        }
        Err(link)
    }

    /// Asks a connected station how it is, and gives it its commands, until the connection breaks.
    fn stay(&self, line: &Line, mut c: Channel, addr: SocketAddr) -> std::io::Result<()> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        loop {
            // one that was given before and has no answer is given again as it was: the station does it once
            let order = lock(&line.now).orders.front().cloned();
            let request = match &order {
                Some(o) => Request::Do { id: o.id.clone(), by: o.by.clone(), session: o.session.clone(), what: o.what.clone() },
                None => Request::Status,
            };
            c.send(&request)?;
            let mut a: Answer = c.read(Instant::now() + ANSWER)?;
            a.status.name = crate::clean_name(&a.status.name);
            a.status.game = a.status.game.map(|g| crate::clean(&g, 120));
            let (name, changed) = {
                let mut n = lock(&line.now);
                let changed = n.kept.addr != Some(addr) || n.kept.name != a.status.name;
                n.kept.addr = Some(addr);
                n.kept.name = a.status.name.clone();
                n.link = Link::Connected;
                n.status = Some((a.status, Instant::now()));
                if order.is_some() {
                    n.orders.pop_front();
                }
                (n.kept.name.clone(), changed)
            };
            if changed {
                let lines = lock(&self.lines);
                if let Err(e) = self.save(&lines) {
                    crate::log(e);
                }
            }
            if let Some(o) = order {
                lock(&self.events).push_back(Event::Done { key: c.remote, name, what: o.what, refused: a.refused });
            }
            (self.wake)();
            let mut n = lock(&line.now);
            if n.orders.is_empty() && !n.removed {
                n = line.sleep(n, ASK_EVERY);
            }
            if n.removed {
                return Ok(());
            }
        }
    }
}

fn addresses(s: &str) -> Vec<SocketAddr> {
    let s = s.trim();
    if let Ok(a) = s.parse::<SocketAddr>() {
        return vec![a];
    }
    if let Ok(ip) = s.trim_matches(['[', ']']).parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, crate::PORT)];
    }
    let found = if s.contains(':') { s.to_socket_addrs() } else { (s, crate::PORT).to_socket_addrs() };
    found.map(|a| a.collect()).unwrap_or_default()
}
