//! The owner's side: every station that was paired, each with a thread of its own that stays connected to it.
use crate::discover::Search;
use crate::keys::{as_hex, Keys, Public};
use crate::message::*;
use crate::reports::{self, From, Head, Report, Shelf};
use crate::sender::{Pace, Run};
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
/// Reports kept here of one station; more stay there.
const MOST_REPORTS: usize = 40;
/// Left free on this computer's disk by reports.
const SPARE: u64 = 1 << 30;
/// When there was nothing to fetch after all, and when something was wrong.
const SOON: Duration = Duration::from_secs(5);
const LATER: Duration = Duration::from_secs(60);
/// Between two pieces of a report from a station where somebody plays.
const GENTLY: Duration = Duration::from_millis(100);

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

pub(crate) struct Now {
    kept: Kept,
    link: Link,
    status: Option<(Status, Instant)>,
    orders: VecDeque<Order>,
    removed: bool,
    /// What it said it has, and the start and number of when that was asked.
    parts: Option<(String, u32, Vec<Part>)>,
    /// The update that is being sent.
    run: Option<Arc<Run>>,
    /// The last update it didn't take, and why.
    refused: Option<(String, Why)>,
    /// When the last run ended, and when the status that is known was asked for.
    ended: Option<Instant>,
    asked: Option<Instant>,
}

pub(crate) struct Line {
    pub now: Mutex<Now>,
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
    /// What it has that can be updated; None when it hasn't said yet, or takes no updates.
    pub parts: Option<Vec<Part>>,
    /// An update is being sent there.
    pub sending: bool,
    /// The last update it didn't take, by the name it was given, and why.
    pub refused: Option<(String, Why)>,
}

impl View {
    /// Whether it takes updates the way this app gives them.
    pub fn updates(&self) -> bool {
        self.status.as_ref().and_then(|s| s.update.as_ref()).is_some_and(|u| u.version == crate::UPDATES)
    }
}

/// A file for a station: its size and SHA-256 are what the station compares it with.
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub item: Item,
    pub file: PathBuf,
}

/// A report that came from a station. Its `id` is this desk's own.
#[derive(Clone, Debug, PartialEq)]
pub struct Received {
    pub key: Public,
    /// The station's name when it came.
    pub station: String,
    pub report: Report,
}

/// The report that is being fetched over a connection.
#[derive(Default)]
struct Fetching {
    now: Option<(Report, Vec<u8>)>,
    /// One that is here, and can go there.
    drop: Option<String>,
    /// Nothing is asked for before this.
    after: Option<Instant>,
}
impl Fetching {
    fn pause(&mut self, t: Duration) {
        self.now = None;
        self.after = Some(Instant::now() + t);
    }
    fn going(&self) -> bool {
        self.now.is_some() || self.drop.is_some()
    }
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

pub(crate) struct Inner {
    file: PathBuf,
    pub keys: Keys,
    pub pace: Pace,
    name: String,
    lines: Mutex<Vec<Arc<Line>>>,
    events: Mutex<VecDeque<Event>>,
    shelf: Shelf,
    received: Mutex<Vec<Received>>,
    search: Search,
    pub wake: Arc<dyn Fn() + Send + Sync>,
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
        let shelf = Shelf::new(dir);
        let received = shelf.list().into_iter().filter_map(|(report, h)| h.from.map(|f| Received { key: f.key, station: f.name, report })).collect();
        let inner = Arc::new(Inner {
            shelf,
            received: Mutex::new(received),
            file,
            keys: Keys::load(&dir.join("owner.key"))?,
            pace: Pace::default(),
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

    /// Sends an update to a station, in the background and slowly while anybody plays. `id` is this app's name for it: the same
    /// one again, with the same files, only changes `install`: whether the station installs it as soon as it is free. What the
    /// station has of the files already isn't sent again. False when there is no such station.
    pub fn update(&self, key: &Public, id: &str, files: Vec<Package>, install: bool) -> bool {
        let Some(line) = self.inner.line(key) else { return false };
        let run = Arc::new(Run::new(id.into(), files, install));
        {
            let mut n = lock(&line.now);
            n.refused = None;
            if let Some(old) = n.run.replace(run.clone()) {
                old.stop();
            }
        }
        let (inner, l, r) = (self.inner.clone(), line.clone(), run.clone());
        let started = std::thread::Builder::new().name("arcade-send".into()).spawn(move || inner.send(&l, &r)).is_ok();
        if !started {
            lock(&line.now).run = None;
        }
        started
    }

    /// Takes the update of a station back, unless it is being installed.
    pub fn stop_update(&self, key: &Public) -> bool {
        self.update(key, "none", vec![], false)
    }

    /// The reports that came, the oldest first. They stay until they are deleted here.
    pub fn reports(&self) -> Vec<Received> {
        lock(&self.inner.received).clone()
    }
    /// One of them, exactly as the station wrote it.
    pub fn report(&self, id: &str) -> Option<Vec<u8>> {
        Some(self.inner.shelf.piece(id, 0, reports::LARGEST)).filter(|b| !b.is_empty())
    }
    pub fn drop_report(&self, id: &str) {
        lock(&self.inner.received).retain(|r| r.report.id != id);
        self.inner.shelf.drop(id);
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

impl Now {
    /// It hasn't said what it has since that last changed.
    fn asks_parts(&self) -> bool {
        let Some((s, u)) = self.status.as_ref().and_then(|s| Some((&s.0, s.0.update.as_ref()?))) else { return false };
        u.version == crate::UPDATES && self.parts.as_ref().is_none_or(|p| p.0 != s.now.start || p.1 != u.rev)
    }
}

impl Line {
    fn end(&self) {
        let mut n = lock(&self.now);
        n.removed = true;
        if let Some(r) = n.run.take() {
            r.stop();
        }
        drop(n);
        self.bell.notify_all();
    }

    pub fn plays(&self) -> bool {
        let n = lock(&self.now);
        n.link == Link::Connected && n.status.as_ref().is_some_and(|s| s.0.state == State::Playing)
    }

    /// Where it is, while it is connected, and its key; an error once it is off the list.
    pub fn place(&self) -> Result<Option<(SocketAddr, Public)>, ()> {
        let n = lock(&self.now);
        if n.removed { Err(()) } else { Ok(n.kept.addr.filter(|_| n.link == Link::Connected).map(|a| (a, n.kept.key))) }
    }

    /// An update is sent, or won't be.
    pub fn sent(&self, run: &Arc<Run>, why: Option<Why>) {
        let mut n = lock(&self.now);
        if n.run.as_ref().is_some_and(|r| Arc::ptr_eq(r, run)) {
            n.run = None;
            n.ended = Some(Instant::now());
            n.refused = why.map(|w| (run.id.clone(), w));
        }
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
            parts: n.parts.as_ref().map(|p| p.2.clone()),
            // until the station was asked once more: what is known of it may be from before
            sending: n.run.is_some() || n.ended.is_some_and(|e| n.asked.is_none_or(|a| a < e)),
            refused: n.refused.clone(),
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

    /// Whether anybody plays, at any station that can be reached.
    pub fn any_plays(&self) -> bool {
        lock(&self.lines).iter().any(|l| l.plays())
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
            now: Mutex::new(Now { kept, link: Link::Looking, status: None, orders: VecDeque::new(), removed: false, parts: None, run: None, refused: None, ended: None, asked: None }),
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

    fn report_id(key: &Public, id: &str) -> String {
        format!("{}-{id}", &crate::hex(key)[..16])
    }

    /// The next one to fetch of those that wait at a station.
    fn choose_report(&self, key: &Public, list: Vec<Report>, f: &mut Fetching) {
        f.pause(if list.is_empty() { SOON } else { LATER });
        let good = |r: &Report| reports::is_id(&r.id) && r.id.len() <= 60 && (2..=reports::LARGEST as u64).contains(&r.size);
        let Some(mut r) = list.into_iter().find(good) else { return };
        let here = lock(&self.received);
        if here.iter().any(|h| h.report.id == Self::report_id(key, &r.id)) {
            f.pause(SOON);
            f.drop = Some(r.id);
        } else if here.iter().filter(|h| h.key == *key).count() < MOST_REPORTS {
            r.title = crate::clean(&r.title, 120);
            f.now = Some((r, Vec::new()));
        }
    }

    /// The next piece of a report. Once all of it is on the disk here, the station may delete it.
    fn fetch(&self, line: &Line, c: &mut Channel, f: &mut Fetching) -> std::io::Result<()> {
        let Some((r, data)) = &mut f.now else { return Ok(()) };
        let mut ask = vec![REPORT];
        ask.extend((data.len() as u64).to_be_bytes());
        ask.extend(r.id.as_bytes());
        c.send_bytes(&ask)?;
        let b = c.read_bytes(Instant::now() + ANSWER)?;
        if b.is_empty() || (data.len() + b.len()) as u64 > r.size {
            // the station has deleted it meanwhile
            f.pause(SOON);
            return Ok(());
        }
        data.extend(b);
        if (data.len() as u64) < r.size {
            return Ok(());
        }
        let (mut r, data) = f.now.take().expect("looked at above");
        if !reports::is_object(&data) {
            crate::log("a report that isn't one is left out");
            f.drop = Some(r.id);
            return Ok(());
        }
        let there = std::mem::take(&mut r.id);
        r.id = Self::report_id(&c.remote, &there);
        let station = lock(&line.now).kept.name.clone();
        let head = Head { title: r.title.clone(), when: r.when, crashed: r.crashed, from: Some(From { key: c.remote, name: station.clone() }) };
        let dir = self.file.parent().unwrap_or(Path::new("/"));
        let saved = if crate::update::free(dir) < SPARE { Err("reports stay at the stations: the disk is nearly full".into()) } else { store::folder(&dir.join("reports")).and_then(|_| self.shelf.put(&r.id, &head, &data)) };
        if let Err(e) = saved {
            crate::log(e);
            f.pause(LATER);
            return Ok(());
        }
        lock(&self.received).push(Received { key: c.remote, station, report: r });
        f.drop = Some(there);
        f.after = None;
        (self.wake)();
        Ok(())
    }

    /// Asks a connected station how it is, and gives it its commands, until the connection breaks.
    fn stay(&self, line: &Line, mut c: Channel, addr: SocketAddr) -> std::io::Result<()> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        let mut fetching = Fetching::default();
        let mut waiting = 0;
        loop {
            // one that was given before and has no answer is given again as it was: the station does it once
            let order = lock(&line.now).orders.front().cloned();
            let ask_parts = order.is_none() && lock(&line.now).asks_parts();
            if order.is_none() && !ask_parts && fetching.now.is_some() && lock(&line.now).asked.is_some_and(|t| t.elapsed() < ASK_EVERY) {
                self.fetch(line, &mut c, &mut fetching)?;
                let mut n = lock(&line.now);
                if n.orders.is_empty() && !n.removed && n.status.as_ref().is_some_and(|s| s.0.state == State::Playing) {
                    n = line.sleep(n, GENTLY);
                }
                if n.removed {
                    return Ok(());
                }
                continue;
            }
            let ask_reports = !fetching.going() && waiting > 0 && fetching.after.is_none_or(|t| Instant::now() > t);
            let request = match &order {
                None if ask_parts => Request::Parts,
                None if fetching.drop.is_some() => Request::DropReport { id: fetching.drop.take().expect("there is one") },
                None if ask_reports => Request::Reports,
                Some(o) => Request::Do { id: o.id.clone(), by: o.by.clone(), session: o.session.clone(), what: o.what.clone() },
                None => Request::Status,
            };
            let asked = Instant::now();
            c.send(&request)?;
            let mut a: Answer = c.read(Instant::now() + ANSWER)?;
            a.status.name = crate::clean_name(&a.status.name);
            a.status.game = a.status.game.map(|g| crate::clean(&g, 120));
            a.status.version = crate::clean(&a.status.version, 40);
            if let Some(u) = &mut a.status.update {
                u.plan = crate::clean(&u.plan, 80);
                u.part = u.part.take().map(|p| crate::clean(&p, 80));
            }
            let again = a.parts.is_none();
            waiting = a.status.reports;
            if let Some(list) = a.reports.take() {
                self.choose_report(&c.remote, list, &mut fetching);
            }
            let (name, changed) = {
                let mut n = lock(&line.now);
                let changed = n.kept.addr != Some(addr) || n.kept.name != a.status.name;
                n.kept.addr = Some(addr);
                n.kept.name = a.status.name.clone();
                n.link = Link::Connected;
                n.asked = Some(asked);
                if ask_parts {
                    let rev = a.status.update.as_ref().map_or(0, |u| u.rev);
                    let mut parts = a.parts.take().unwrap_or_default();
                    parts.truncate(200);
                    for p in &mut parts {
                        (p.name, p.version) = (crate::clean(&p.name, 80), crate::clean(&p.version, 80));
                    }
                    n.parts = Some((a.status.now.start.clone(), rev, parts));
                }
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
            if n.orders.is_empty() && !n.removed && !(n.asks_parts() && again) && !fetching.going() {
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
