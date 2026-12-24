//! The owner's side: every station that was paired, each with a thread of its own that stays connected to it.
use crate::contents::MOST_GAMES;
use crate::discover::Search;
use crate::keys::{as_hex, Keys, Public};
use crate::message::*;
use crate::reports::{self, From, Head, Report, Shelf};
use crate::sender::{GamesRun, Pace, Run};
use crate::setup::{self, Given};
use crate::wire::{self, Channel, PairError};
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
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
/// One that couldn't be read isn't tried again before this, and no station takes longer than that before the next has its turn.
const BAD_FOR: Duration = Duration::from_secs(600);
const LONGEST_VISIT: Duration = Duration::from_secs(60);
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

#[derive(Clone)]
struct ChangeOrder {
    id: String,
    by: Moment,
    what: Change,
}

/// What a station said it has, and the start and number of when that was asked.
struct Known<T> {
    start: String,
    rev: u32,
    list: Arc<Vec<T>>,
}
impl<T> Known<T> {
    fn is(&self, s: &Status) -> bool {
        self.start == s.now.start && s.contents.as_ref().is_some_and(|c| c.rev == self.rev)
    }
}

pub(crate) struct Now {
    changes: VecDeque<ChangeOrder>,
    games: Option<Known<Game>>,
    settings: Option<Known<Setting>>,
    /// The bundles that are being sent.
    games_run: Option<Arc<GamesRun>>,
    games_refused: Option<(String, Why)>,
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
    /// Its games and its settings; None when it hasn't said yet, or takes none from here.
    pub games: Option<Arc<Vec<Game>>>,
    pub settings: Option<Arc<Vec<Setting>>>,
    /// Games are being sent there.
    pub sending_games: bool,
    /// The last list of games it didn't take, by the name it was given, and why.
    pub games_refused: Option<(String, Why)>,
}

impl View {
    /// Whether it takes games and settings the way this app gives them.
    pub fn takes_games(&self) -> bool {
        self.status.as_ref().and_then(|s| s.contents.as_ref()).is_some_and(|c| c.version == crate::CONTENTS)
    }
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

/// A bundle of games for a station.
#[derive(Clone, Debug, PartialEq)]
pub struct Load {
    pub bundle: Bundle,
    pub file: PathBuf,
}

/// A setup file that this desk made, as it is kept.
#[derive(Serialize, Deserialize, Clone)]
struct Made {
    id: String,
    #[serde(with = "as_hex")]
    secret: [u8; 32],
    made: u64,
    until: u64,
    most: Option<u32>,
    used: u32,
    ask: bool,
    /// The keys of stations that were turned away, in hex.
    refused: Vec<String>,
}
impl Made {
    fn ended(&self) -> bool {
        now() >= self.until || self.most.is_some_and(|m| self.used >= m)
    }
}

/// A setup file that this desk made. Times are in seconds since 1970.
#[derive(Clone, Debug, PartialEq)]
pub struct SetupFile {
    pub id: String,
    pub made: u64,
    /// Nothing is added with it from then on.
    pub until: u64,
    /// The most stations that can be added with it, and how many were.
    pub most: Option<u32>,
    pub used: u32,
    /// Each is asked about first.
    pub ask: bool,
    /// It is too late for more, or there were enough.
    pub ended: bool,
}

/// A new station that waits for an answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Asking {
    pub key: Public,
    pub name: String,
    pub addr: SocketAddr,
    /// The setup file it was given.
    pub setup: String,
}

#[derive(Default)]
struct Joining {
    made: Vec<Made>,
    asking: Vec<Asking>,
    /// These were asked about, and may come.
    welcome: HashMap<Public, Instant>,
}

/// The longest a setup file is good for.
pub const SETUP_LASTS_SECS: u64 = 30 * 24 * 3600;
const MOST_SETUPS: usize = 100;
const MOST_ASKING: usize = 200;
const JOIN_EVERY: Duration = Duration::from_secs(2);
/// An address where nothing came of it isn't tried again before this.
const NOT_AGAIN: Duration = Duration::from_secs(20);
/// A yes is good for so long.
const WELCOME: Duration = Duration::from_secs(600);
const JOINS_EACH_ROUND: usize = 8;
/// Changes that wait for a station; a large one is several.
const MOST_CHANGES: usize = 400;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// So that each fits in a message.
fn in_pieces(what: Change) -> Vec<Change> {
    match what {
        Change::Show { games, shown } => games.chunks(50).map(|g| Change::Show { games: g.to_vec(), shown }).collect(),
        Change::Remove { games } => games.chunks(50).map(|g| Change::Remove { games: g.to_vec() }).collect(),
        Change::Set { values } => values.chunks(25).map(|v| Change::Set { values: v.to_vec() }).collect(),
        one => vec![one],
    }
}

/// A report that came from a station. Its `id` is this desk's own.
#[derive(Clone, Debug, PartialEq)]
pub struct Received {
    pub key: Public,
    /// The station's name when it came.
    pub station: String,
    pub report: Report,
}

/// How the reports of one station are getting on.
#[derive(Default)]
struct Fetching {
    /// What has come of one so far; it goes on from there when the connection breaks.
    part: Option<(Report, Vec<u8>)>,
    /// Nothing is asked for before this.
    after: Option<Instant>,
    /// These couldn't be read there, and are left alone for a while.
    bad: HashMap<String, Instant>,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// What became of a command.
    Done { key: Public, name: String, what: Command, refused: Option<Refusal> },
    /// What became of a change: all of it was done but for `refused`. A code isn't repeated here.
    Changed { key: Public, name: String, what: Change, refused: Vec<Refused> },
    /// A new station added itself with the setup file of this id.
    Joined { key: Public, name: String, setup: String },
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
    /// The ids of reports that came and may still be at their stations.
    had: Mutex<Vec<String>>,
    had_file: PathBuf,
    setups_file: PathBuf,
    joining: Mutex<Joining>,
    closed: AtomicBool,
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
            had: Mutex::new(store::read_json(&dir.join("fetched.json")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default()),
            had_file: dir.join("fetched.json"),
            joining: Mutex::new(Joining { made: store::read_json(&dir.join("setups.json")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default(), ..Joining::default() }),
            setups_file: dir.join("setups.json"),
            closed: AtomicBool::new(false),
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
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new().name("arcade-join".into()).spawn(move || Inner::keep_joining(weak)).map_err(|e| e.to_string())?;
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new().name("arcade-fetch".into()).spawn(move || Inner::keep_fetching(weak)).map_err(|e| e.to_string())?;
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

    /// Has a station fetch these bundles and install them while it is free, in the background. The list takes the place of the
    /// last one: what the station has of the files already isn't sent again, and the same `id` with the same files goes on.
    /// False when there is no such station.
    pub fn send_games(&self, key: &Public, id: &str, files: Vec<Load>) -> bool {
        let Some(line) = self.inner.line(key) else { return false };
        let run = Arc::new(GamesRun::new(id.into(), files));
        {
            let mut n = lock(&line.now);
            n.games_refused = None;
            if let Some(old) = n.games_run.replace(run.clone()) {
                old.stop();
            }
        }
        let (inner, l, r) = (self.inner.clone(), line.clone(), run.clone());
        let started = std::thread::Builder::new().name("arcade-games".into()).spawn(move || inner.send_games(&l, &r)).is_ok();
        if !started {
            lock(&line.now).games_run = None;
        }
        started
    }
    /// Takes the list back. What is installed stays.
    pub fn stop_games(&self, key: &Public) -> bool {
        self.send_games(key, "none", vec![])
    }

    /// Changes something at a station. False when it isn't connected: nothing is kept for later.
    pub fn change(&self, key: &Public, what: Change) -> bool {
        let Some(line) = self.inner.line(key) else { return false };
        let mut n = lock(&line.now);
        let Some((s, heard)) = &n.status else { return false };
        let all = in_pieces(what);
        if n.link != Link::Connected || n.changes.len() + all.len() > MOST_CHANGES {
            return false;
        }
        let by = Moment { start: s.now.start.clone(), ms: s.now.ms + heard.elapsed().as_millis() as u64 + GOOD_FOR_MS };
        n.changes.extend(all.into_iter().map(|what| ChangeOrder { id: crate::hex(&crate::random::<16>()), by: by.clone(), what }));
        line.bell.notify_all();
        true
    }

    /// This desk's key as people compare it: [`setup::check`].
    pub fn check(&self) -> String {
        setup::check(&self.inner.keys.public)
    }
    /// Makes a setup file, good until then and for at most so many stations: its id, and what is to be in the file. Whoever has it
    /// can add computers to this desk, so it is for its owner's eyes only.
    pub fn new_setup(&self, until: u64, most: Option<u32>, ask: bool) -> Result<(String, Vec<u8>), String> {
        let made = Made { id: crate::hex(&crate::random::<8>()), secret: crate::random(), made: now(), until: until.min(now() + SETUP_LASTS_SECS), most, used: 0, ask, refused: vec![] };
        let given = Given::new(self.inner.keys.public, &self.inner.name, made.secret).json();
        let id = made.id.clone();
        self.inner.change_setups(|all| {
            all.push(made);
            while all.len() > MOST_SETUPS {
                all.remove(0);
            }
        })?;
        Ok((id, given))
    }
    /// The setup files that were made, the oldest first, also those that have ended.
    pub fn setups(&self) -> Vec<SetupFile> {
        lock(&self.inner.joining).made.iter().map(|m| SetupFile { id: m.id.clone(), made: m.made, until: m.until, most: m.most, used: m.used, ask: m.ask, ended: m.ended() }).collect()
    }
    /// Nothing is added with it any more. The stations that were stay.
    pub fn end_setup(&self, id: &str) -> Result<(), String> {
        self.inner.change_setups(|all| all.retain(|m| m.id != id))?;
        lock(&self.inner.joining).asking.retain(|a| a.setup != id);
        Ok(())
    }
    /// Adds the station at this address, which waits with a setup file of this desk: for one that isn't found by itself, as on
    /// another network. Nobody is asked. Takes up to some seconds. False when there is no such station there.
    pub fn join_at(&self, address: &str) -> bool {
        let good: Vec<Made> = lock(&self.inner.joining).made.iter().filter(|m| !m.ended()).cloned().collect();
        addresses(address).into_iter().take(6).any(|a| good.iter().any(|m| self.inner.join(m, a, true).unwrap_or(false)))
    }
    /// New stations that wait for an answer.
    pub fn asking(&self) -> Vec<Asking> {
        lock(&self.inner.joining).asking.clone()
    }
    pub fn answer(&self, key: &Public, yes: bool) -> Result<(), String> {
        let mut j = lock(&self.inner.joining);
        let Some(i) = j.asking.iter().position(|a| a.key == *key) else { return Ok(()) };
        let a = j.asking.remove(i);
        if yes {
            j.welcome.insert(a.key, Instant::now());
            return Ok(());
        }
        drop(j);
        self.inner.change_setups(|all| all.iter_mut().filter(|m| m.id == a.setup).for_each(|m| m.refused.push(crate::hex(&a.key))))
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
        self.inner.closed.store(true, Ordering::SeqCst);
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
        if let Some(r) = n.games_run.take() {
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

    /// An update is on its way there.
    pub fn updates(&self) -> bool {
        lock(&self.now).run.is_some()
    }

    /// The list of games is done with, or won't be taken.
    pub fn sent_games(&self, run: &Arc<GamesRun>, why: Option<Why>) {
        let mut n = lock(&self.now);
        if n.games_run.as_ref().is_some_and(|r| Arc::ptr_eq(r, run)) {
            n.games_run = None;
            n.games_refused = why.map(|w| (run.id.clone(), w));
        }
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
            games: n.games.as_ref().map(|k| k.list.clone()),
            settings: n.settings.as_ref().map(|k| k.list.clone()),
            sending_games: n.games_run.is_some(),
            games_refused: n.games_refused.clone(),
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
            now: Mutex::new(Now { kept, link: Link::Looking, status: None, orders: VecDeque::new(), removed: false, parts: None, run: None, refused: None, ended: None, asked: None, changes: VecDeque::new(), games: None, settings: None, games_run: None, games_refused: None }),
            bell: Condvar::new(),
        });
        let (me, l) = (self.clone(), line.clone());
        std::thread::Builder::new().name("arcade-station".into()).spawn(move || me.keep_up(l)).map_err(|e| e.to_string())?;
        lock(&self.lines).push(line);
        Ok(())
    }

    /// A station that is paired now; one that was before begins afresh.
    fn keep(self: &Arc<Self>, kept: Kept) -> Result<(), String> {
        let old = {
            let mut lines = lock(&self.lines);
            let i = lines.iter().position(|l| lock(&l.now).kept.key == kept.key);
            let mut all: Vec<Kept> = lines.iter().map(|l| lock(&l.now).kept.clone()).filter(|k| k.key != kept.key).collect();
            all.push(kept.clone());
            store::write_json(&self.file, &all)?;
            self.search.want(all.into_iter().map(|k| k.name).collect());
            i.map(|i| lines.remove(i))
        };
        if let Some(o) = old {
            o.end();
        }
        self.add(kept)
    }

    fn change_setups(&self, f: impl FnOnce(&mut Vec<Made>)) -> Result<(), String> {
        let mut j = lock(&self.joining);
        let mut all = j.made.clone();
        f(&mut all);
        store::write_json(&self.setups_file, &all)?;
        j.made = all;
        Ok(())
    }

    /// Adds the stations that wait for this desk, for as long as there is a setup file they can have.
    fn keep_joining(me: Weak<Self>) {
        let mut tried: HashMap<SocketAddr, Instant> = HashMap::new();
        loop {
            std::thread::sleep(JOIN_EVERY);
            let Some(me) = me.upgrade().filter(|m| !m.closed()) else { return };
            let good: Vec<Made> = lock(&me.joining).made.iter().filter(|m| !m.ended()).cloned().collect();
            let mut waiting = Vec::new();
            if !good.is_empty() {
                let used = me.used(None);
                for f in me.search.found() {
                    let made = good.iter().find(|m| f.setup.as_deref() == Some(&setup::tag(&m.secret)));
                    if let Some(m) = made.filter(|_| !f.addrs.iter().any(|a| used.contains(a))) {
                        waiting.push((m.clone(), f));
                    }
                }
            }
            tried.retain(|_, t| t.elapsed() < NOT_AGAIN);
            {
                // those that are gone aren't asked about any more
                let mut j = lock(&me.joining);
                j.welcome.retain(|_, t| t.elapsed() < WELCOME);
                j.asking.retain(|a| waiting.iter().any(|w| w.1.addrs.contains(&a.addr)));
            }
            // anyone can announce such a station: none keeps the others waiting
            let salt = crate::random::<1>()[0] as usize;
            let n = waiting.len().max(1);
            waiting.rotate_left(salt % n);
            let welcome = |a: &SocketAddr| {
                let j = lock(&me.joining);
                (j.asking.iter().any(|x| x.addr == *a), !j.welcome.is_empty())
            };
            let mut round = 0;
            for (m, f) in waiting {
                for addr in f.addrs {
                    let (asked, some) = welcome(&addr);
                    if round >= JOINS_EACH_ROUND || asked || (tried.contains_key(&addr) && !some) || me.closed() {
                        continue;
                    }
                    round += 1;
                    tried.insert(addr, Instant::now());
                    match me.join(&m, addr, false) {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(e) => crate::log(format_args!("a new station at {addr} wasn't added: {e}")),
                    }
                }
            }
        }
    }

    /// Whether the station there was added. `sure`: nobody is asked.
    fn join(self: &Arc<Self>, m: &Made, addr: SocketAddr, sure: bool) -> Result<bool, String> {
        let Ok(s) = TcpStream::connect_timeout(&addr, CONNECT) else { return Ok(false) };
        let by = Instant::now() + ANSWER;
        let mut asked = false;
        let take = |key: &Public, name: &str| {
            let known = self.line(key).is_some();
            let mut j = lock(&self.joining);
            // it may have been ended a moment ago
            let Some(m) = j.made.iter().find(|x| x.id == m.id && (known || !x.ended())) else { return false };
            if m.refused.contains(&crate::hex(key)) {
                return false;
            }
            if m.ask && !known && !sure && !j.welcome.contains_key(key) {
                asked = true;
                if j.asking.len() < MOST_ASKING && !j.asking.iter().any(|a| a.key == *key) {
                    let a = Asking { key: *key, name: name.into(), addr, setup: m.id.clone() };
                    j.asking.push(a);
                }
                return false;
            }
            true
        };
        let c = wire::join(s, &self.keys, &setup::psk(&m.secret, &self.keys.public), &self.name, by, take).map_err(|e| e.to_string())?;
        let Some(mut c) = c else {
            if asked {
                (self.wake)();
            }
            return Ok(false);
        };
        let p: Paired = c.read(by).map_err(|e| e.to_string())?;
        let (key, name) = (c.remote, crate::clean_name(&p.name));
        if self.line(&key).is_none() {
            // counted first: never more than was said
            self.change_setups(|all| all.iter_mut().filter(|x| x.id == m.id).for_each(|x| x.used += 1))?;
        }
        self.keep(Kept { key, name: name.clone(), addr: Some(addr) })?;
        lock(&self.joining).welcome.remove(&key);
        lock(&self.events).push_back(Event::Joined { key, name, setup: m.id.clone() });
        (self.wake)();
        Ok(true)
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
                    self.keep(kept).map_err(PairFailed::Other)?;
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

    /// Fetches the reports that wait at the stations, one after the other, over connections of their own: whatever is wrong with
    /// one, no command waits for it.
    fn keep_fetching(me: Weak<Self>) {
        let mut all: HashMap<Public, Fetching> = HashMap::new();
        loop {
            std::thread::sleep(ASK_EVERY);
            let Some(me) = me.upgrade().filter(|m| !m.closed()) else { return };
            let lines: Vec<Arc<Line>> = lock(&me.lines).clone();
            all.retain(|k, _| lines.iter().any(|l| lock(&l.now).kept.key == *k));
            for line in lines {
                let Ok(Some((addr, key))) = line.place() else { continue };
                let f = all.entry(key).or_default();
                let some = lock(&line.now).status.as_ref().is_some_and(|s| s.0.reports > 0);
                if me.closed() || !some || f.after.is_some_and(|t| Instant::now() < t) {
                    continue;
                }
                let c = TcpStream::connect_timeout(&addr, CONNECT).and_then(|s| wire::talk(s, &me.keys, &key, Instant::now() + ANSWER));
                let wait = c.and_then(|c| me.fetch(&line, c, f)).unwrap_or(SOON);
                f.after = Some(Instant::now() + wait);
            }
        }
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Fetches what a station has, and says when to ask again. Once a report is on the disk here, the station may delete it.
    fn fetch(&self, line: &Line, mut c: Channel, f: &mut Fetching) -> std::io::Result<Duration> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        let key = c.remote;
        c.send(&Request::Reports)?;
        let a: Answer = c.read(Instant::now() + ANSWER)?;
        let mut list = a.reports.unwrap_or_default();
        list.truncate(reports::MOST);
        list.retain(|r| reports::is_id(&r.id) && r.id.len() <= 60 && (2..=reports::LARGEST as u64).contains(&r.size));
        f.bad.retain(|_, t| t.elapsed() < BAD_FOR);
        // so that one that was sent on or deleted here doesn't come again
        let mine = format!("{}-", &crate::hex(&key)[..16]);
        let mut had = self.had.lock().unwrap_or_else(|e| e.into_inner());
        let before = had.len();
        if !list.is_empty() && list.len() < reports::MOST {
            had.retain(|h| h.strip_prefix(&mine).is_none_or(|id| list.iter().any(|r| r.id == id)));
        }
        if had.len() != before {
            store::write_json(&self.had_file, &*had).unwrap_or_else(crate::log);
        }
        let until = Instant::now() + LONGEST_VISIT;
        for mut r in list {
            let there = r.id.clone();
            let id = format!("{mine}{there}");
            if f.bad.contains_key(&there) {
                continue;
            }
            if !had.contains(&id) && !lock(&self.received).iter().any(|h| h.report.id == id) {
                if lock(&self.received).iter().filter(|h| h.key == key).count() >= MOST_REPORTS {
                    return Ok(LATER);
                }
                let mut data = f.part.take().filter(|p| p.0 == r).map(|p| p.1).unwrap_or_default();
                while (data.len() as u64) < r.size {
                    if self.closed() || line.place().is_err() || Instant::now() > until {
                        f.part = Some((r, data));
                        return Ok(SOON);
                    }
                    let mut ask = vec![REPORT];
                    ask.extend((data.len() as u64).to_be_bytes());
                    ask.extend(there.as_bytes());
                    let b = match c.send_bytes(&ask).and_then(|_| c.read_bytes(Instant::now() + ANSWER)) {
                        Ok(b) => b,
                        Err(e) => {
                            f.part = Some((r, data));
                            return Err(e);
                        }
                    };
                    let left = r.size - data.len() as u64;
                    if b.len() as u64 != left.min(PIECE_SIZE as u64) {
                        break;
                    }
                    data.extend(b);
                    if line.plays() {
                        std::thread::sleep(GENTLY);
                    }
                }
                if data.len() as u64 != r.size {
                    // it can't be read, or is gone meanwhile
                    f.bad.insert(there, Instant::now());
                    continue;
                }
                if reports::is_object(&data) {
                    let station = lock(&line.now).kept.name.clone();
                    (r.id, r.title) = (id.clone(), crate::clean(&r.title, 120));
                    let head = Head { title: r.title.clone(), when: r.when, crashed: r.crashed, from: Some(From { key, name: station.clone() }) };
                    let dir = self.file.parent().unwrap_or(Path::new("/"));
                    let saved = if crate::update::free(dir) < SPARE { Err("reports stay at the stations: the disk is nearly full".into()) } else { store::folder(&dir.join("reports")).and_then(|_| self.shelf.put(&r.id, &head, &data)) };
                    if let Err(e) = saved {
                        crate::log(e);
                        return Ok(LATER);
                    }
                    had.push(id);
                    store::write_json(&self.had_file, &*had).unwrap_or_else(crate::log);
                    lock(&self.received).push(Received { key, station, report: r });
                    (self.wake)();
                } else {
                    crate::log("a report that isn't one is left out");
                }
            }
            c.send(&Request::DropReport { id: there })?;
            c.read::<Answer>(Instant::now() + ANSWER)?;
        }
        Ok(SOON)
    }

    /// Asks a connected station how it is, and gives it its commands, until the connection breaks.
    fn stay(&self, line: &Line, mut c: Channel, addr: SocketAddr) -> std::io::Result<()> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        // the games that have come of a list, and its start and number
        let mut pages: Option<(String, u32, Vec<Game>)> = None;
        let mut asked_games: Option<Instant> = None;
        loop {
            // one that was given before and has no answer is given again as it was: the station does it once
            let order = lock(&line.now).orders.front().cloned();
            let change = lock(&line.now).changes.front().cloned().filter(|_| order.is_none());
            let ask_parts = order.is_none() && change.is_none() && lock(&line.now).asks_parts();
            let (mut ask_settings, mut ask_games) = (false, false);
            if order.is_none() && change.is_none() && !ask_parts {
                let n = lock(&line.now);
                if let Some(s) = n.status.as_ref().map(|s| &s.0).filter(|s| s.contents.as_ref().is_some_and(|c| c.version == crate::CONTENTS)) {
                    // a station whose games change all the time is asked now and then
                    let again = asked_games.is_none_or(|t| t.elapsed() > ASK_EVERY);
                    ask_settings = again && !n.settings.as_ref().is_some_and(|k| k.is(s));
                    ask_games = !ask_settings && (pages.is_some() || again && !n.games.as_ref().is_some_and(|k| k.is(s)));
                    if ask_games && pages.is_none() {
                        pages = Some((s.now.start.clone(), s.contents.as_ref().map_or(0, |c| c.rev), vec![]));
                    }
                }
            }
            let request = match &order {
                None if change.is_some() => {
                    let c = change.clone().expect("there is one");
                    Request::Change { id: c.id, by: c.by, what: c.what }
                }
                None if ask_settings => Request::Settings,
                None if ask_games => Request::Games { from: pages.as_ref().map_or(0, |p| p.2.len() as u32) },
                None if ask_parts => Request::Parts,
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
            if let Some(c) = &mut a.status.contents {
                (c.plan, c.title) = (crate::clean(&c.plan, 80), c.title.take().map(|t| crate::clean(&t, 200)));
                c.failed.truncate(20);
                c.failed.iter_mut().for_each(|f| f.title = crate::clean(&f.title, 200));
            }
            let again = a.parts.is_none();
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
                if ask_settings {
                    let mut list = a.settings.take().unwrap_or_default();
                    list.retain(|s| s.name.chars().count() <= 200 && !s.name.chars().any(char::is_control));
                    asked_games = Some(Instant::now());
                    // as it was when this was asked: a change since then is another number
                    let rev = n.status.as_ref().and_then(|s| s.0.contents.as_ref()).map_or(0, |c| c.rev);
                    n.settings = Some(Known { start: a.status.now.start.clone(), rev, list: Arc::new(list) });
                }
                if let Some((start, rev, mut list)) = pages.take_if(|_| ask_games) {
                    let page = a.games.take().filter(|p| p.from as usize == list.len());
                    let of = page.as_ref().map_or(0, |p| p.of as usize).min(MOST_GAMES);
                    let came = page.map(|p| p.list).unwrap_or_default();
                    let more = !came.is_empty();
                    list.extend(came.into_iter().map(|g| Game { title: crate::clean(&g.title, 200), kind: crate::clean(&g.kind, 40), ..g }));
                    if more && list.len() < of {
                        pages = Some((start, rev, list));
                    } else {
                        asked_games = Some(Instant::now());
                        list.truncate(MOST_GAMES);
                        n.games = Some(Known { start, rev, list: Arc::new(list) });
                    }
                }
                n.status = Some((a.status, Instant::now()));
                if change.is_some() {
                    n.changes.pop_front();
                }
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
            } else if let Some(o) = change {
                let what = if let Change::Code { .. } = o.what { Change::Code { code: Secret(String::new()) } } else { o.what };
                let mut refused = a.changed.unwrap_or_else(|| vec![Refused { what: String::new(), why: Not::Unknown }]);
                refused.iter_mut().for_each(|r| r.what = crate::clean(&r.what, 200));
                lock(&self.events).push_back(Event::Changed { key: c.remote, name, what, refused });
            }
            (self.wake)();
            let mut n = lock(&line.now);
            if n.orders.is_empty() && n.changes.is_empty() && pages.is_none() && !ask_settings && !n.removed && !(n.asks_parts() && again) {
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
