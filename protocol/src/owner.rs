//! The owner's side: every station that was paired, each with a thread of its own that stays connected to it.
use crate::contents::MOST_GAMES;
use crate::accounts::{Accounts, Gift, No};
use crate::customers::{Customers, NotGiven};
use crate::discover::Search;
use crate::events::What;
use crate::journal::{now_ms, Journal};
use crate::keys::{as_hex, Keys, Public};
use crate::message::*;
use crate::reports::{self, From, Head, Report, Shelf};
use crate::stats::Stats;
use crate::sender::{FilesRun, GamesRun, Pace, Run, Sums};
use crate::setup::{self, Given};
use crate::wire::{self, Channel, PairError};
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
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
/// A command that was given so often without an answer, and whose time is over, is given up.
const MOST_GIVEN: u32 = 3;
/// The list of stations isn't written more often than this for a station that says another name or is somewhere else.
const WRITE_EVERY: Duration = Duration::from_secs(30);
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
/// Stations are introduced to each other for so many seconds, and again before that is over.
const INTRODUCED_FOR: u32 = 600;
const TOLD_AGAIN: Duration = Duration::from_secs(120);
const INTRODUCE_EVERY: Duration = Duration::from_secs(2);
/// Files that a station is told are still wanted.
const MOST_WANTED: usize = 500;
/// Bytes a second that a station gives others, and takes from them; and while anybody plays.
const NEAR_FAST: u64 = 80 << 20;
const NEAR_GENTLE: u64 = 8 << 20;

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Kept {
    #[serde(with = "as_hex")]
    pub key: Public,
    pub name: String,
    addr: Option<SocketAddr>,
}

/// The setting for the link on a station's locked screen: the desk's app keeps it up to date by itself, which nobody did.
pub const LINK: &str = "lock.page";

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
    /// How often it was given.
    sent: u32,
}

impl Order {
    /// The customer it is about.
    fn whose(&self) -> Option<&str> {
        match &self.what {
            Command::NewSessionOf { customer, .. } | Command::KeepAs { customer } | Command::LogIn { customer: Some(customer), .. } => Some(&customer.id),
            _ => None,
        }
    }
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
    /// To be asked how it is at once.
    hurry: bool,
    changes: VecDeque<ChangeOrder>,
    games: Option<Known<Game>>,
    settings: Option<Known<Setting>>,
    /// The bundles that are being sent.
    games_run: Option<Arc<GamesRun>>,
    games_refused: Option<(String, Why)>,
    /// The files that are being sent.
    files_run: Option<Arc<FilesRun>>,
    files_refused: Option<(String, Why)>,
    /// What it is to be told isn't here.
    not_here: Vec<(String, Why)>,
    /// The large files that it was sent, or is, so that it may have them from others too.
    given: HashSet<String>,
    /// The stations it is introduced to, and when it was told; None: it is to be told.
    near: Introduced,
    near_told: Option<Instant>,
    pub kept: Kept,
    pub link: Link,
    pub status: Option<(Status, Instant)>,
    orders: VecDeque<Order>,
    pub removed: bool,
    /// What it said it has, and the start and number of when that was asked.
    parts: Option<(String, u32, Vec<Part>)>,
    /// The update that is being sent.
    run: Option<Arc<Run>>,
    /// The last update it didn't take, and why.
    refused: Option<(String, Why)>,
    /// When the last run ended, and when the status that is known was asked for.
    ended: Option<Instant>,
    /// The update that the log has as installed.
    noted: String,
    asked: Option<Instant>,
    /// Its name or address isn't in the list on the disk yet, and when that was last written for it.
    unsaved: bool,
    written: Option<Instant>,
}

/// What a station is told of the others: whom it may ask, how fast, and which files some station lacks.
#[derive(Clone, Debug, PartialEq, Default)]
struct Introduced {
    friends: Vec<Friend>,
    speed: u64,
    wanted: Vec<String>,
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
    /// Files are being sent there.
    pub sending_files: bool,
    /// The last list of files it didn't take, by the name it was given, and why.
    pub files_refused: Option<(String, Why)>,
}

impl View {
    /// Whether it takes files the way this app gives them.
    pub fn takes_files(&self) -> bool {
        self.status.as_ref().and_then(|s| s.files.as_ref()).is_some_and(|f| f.version == crate::FILES)
    }
    /// Whether it takes games and settings the way this app gives them.
    pub fn takes_games(&self) -> bool {
        self.status.as_ref().and_then(|s| s.contents.as_ref()).is_some_and(|c| c.version == crate::CONTENTS)
    }
    /// Whether visitors can log in there with an account or a code.
    pub fn takes_accounts(&self) -> bool {
        self.status.as_ref().and_then(|s| s.accounts.as_ref()).is_some_and(|a| a.version == crate::ACCOUNTS)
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

/// A file for the stations, as it is here.
#[derive(Clone, Debug, PartialEq)]
pub struct Stock {
    pub file: SharedFile,
    pub path: PathBuf,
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
    /// The keys of the stations that have their place with it, in hex.
    #[serde(default)]
    places: Vec<String>,
    ask: bool,
    /// The keys of stations that were turned away, in hex.
    refused: Vec<String>,
}
impl Made {
    fn used(&self) -> u32 {
        self.places.len() as u32
    }
    fn full(&self) -> bool {
        self.most.is_some_and(|m| self.used() >= m)
    }
    fn late(&self) -> bool {
        now() >= self.until
    }
    fn ended(&self) -> bool {
        self.late() || self.full()
    }
    /// Whether this station may be added: one that has its place already may, also when there are no others.
    fn takes(&self, key: &str) -> bool {
        !self.late() && (!self.full() || self.places.iter().any(|p| p == key))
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
/// An address where nothing came of it isn't tried again before this, and then before twice that, up to eight times.
const NOT_AGAIN: Duration = Duration::from_secs(20);
/// A yes is good for so long.
const WELCOME: Duration = Duration::from_secs(600);
const JOINS_EACH_ROUND: usize = 16;
const JOINS_AT_ONE: usize = 2;
const ADDRESSES_EACH: usize = 4;
/// What is known of an address is forgotten after this.
const FORGOTTEN: Duration = Duration::from_secs(600);
/// A change, or a list of what is there, may take a station so long; and its connection stays for the next one.
const SLOW_ANSWER: Duration = Duration::from_secs(30);
const KEPT_OPEN: Duration = Duration::from_secs(5);
/// A station that isn't there for so long has gone away: that is in the log.
const GONE_FOR: Duration = Duration::from_secs(20);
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
    /// How often in a row nothing came of asking.
    nothing: u32,
}

/// When to ask a station again that had nothing to fetch, or didn't answer, so many times: less and less often.
fn fetch_again(nothing: u32) -> Duration {
    (SOON * (1 << nothing.min(4))).min(LATER)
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
    /// Locked for the whole of a change to the list of stations on the disk, and before `lines`.
    saving: Mutex<()>,
    pub keys: Keys,
    pub pace: Pace,
    pub sums: Sums,
    name: String,
    lines: Mutex<Vec<Arc<Line>>>,
    events: Mutex<VecDeque<Event>>,
    pub log: Arc<Journal>,
    pub customers: Arc<Customers>,
    pub shaders: crate::shaders::Shelves,
    pub accounts: Arc<Accounts>,
    stats: Stats,
    shelf: Shelf,
    received: Mutex<Vec<Received>>,
    /// The ids of reports that came and may still be at their stations.
    had: Mutex<Vec<String>>,
    had_file: PathBuf,
    setups_file: PathBuf,
    /// Locked for the whole of a change to the setup files on the disk, and before `joining`, which isn't held while the disk is
    /// written.
    setups_saving: Mutex<()>,
    joining: Mutex<Joining>,
    closed: AtomicBool,
    /// Stations aren't introduced to each other.
    alone: AtomicBool,
    search: Search,
    pub wake: Arc<dyn Fn() + Send + Sync>,
    pub puller: std::sync::OnceLock<Arc<crate::pull::Puller>>,
}

pub struct Console {
    pub(crate) inner: Arc<Inner>,
    _alone: std::fs::File,
}

/// The accounts for whoever adds to them from outside, on any thread; good as long as the console is there.
#[derive(Clone)]
pub struct Till(std::sync::Weak<Inner>);
impl Till {
    pub fn accounts(&self) -> Option<Arc<Accounts>> {
        self.0.upgrade().map(|i| i.accounts.clone())
    }
    /// As [`Console::put_on`].
    pub fn put_on(&self, id: &str, gift: &Gift, by: &str, reference: &str) -> Result<bool, No> {
        self.0.upgrade().ok_or(No::Unknown)?.put_on(id, gift, by, Some(reference))
    }
    /// A customer with an account: their id.
    pub fn make_account(&self, name: &str, login: &str, pin: &str, by: &str) -> Result<String, No> {
        self.0.upgrade().ok_or(No::Unknown)?.make_account(name, login, pin, by)
    }
}

/// For copies of everything that the desk keeps, and for taking a customer back from one; for threads of their own.
#[derive(Clone)]
pub struct Copies(Arc<Inner>);
impl Copies {
    /// Calls `f` while no customer, no credit and no statistic changes, and all of it is on the disk. The stations' answers wait
    /// meanwhile, so it has to be quick, and it may ask nothing of the console.
    pub fn still<R>(&self, f: impl FnOnce() -> R) -> R {
        // (in the order in which they lock each other)
        self.0.stats.still(|| self.0.customers.still(|| self.0.accounts.still(f)))
    }
    /// Calls `f` with a customer's folder while no file in it comes or goes; None: they aren't there any more.
    pub fn with_customer<R>(&self, id: &str, f: impl FnOnce(&Path) -> R) -> Option<R> {
        self.0.customers.with_folder(id, f)
    }
    /// Takes a customer back from a copy of their folder, which has to be on the same disk, and of their account's file. `id`: of
    /// one who is here. Their id, and whether what they log in with is theirs again.
    pub fn bring_back(&self, id: Option<&str>, from: &Path, account: Option<&[u8]>, what: &Bring) -> Result<(String, bool), String> {
        let (games, login) = (&what.games, what.details);
        if id.is_some_and(|i| what.credit && account.is_some() && self.0.accounts.get(i).is_some_and(|p| !p.open.is_empty())) {
            return Err("somebody plays on it".into());
        }
        let account = account.filter(|_| login || what.credit);
        if let Some(a) = account {
            // looked at before anybody is made
            serde_json::from_slice::<crate::accounts::Purse>(a).map_err(|e| e.to_string())?;
        }
        let new = self.0.customers.bring_back(id, from, games, what.details)?;
        let rest = || {
            if id.is_none() {
                self.0.stats.bring(&self.0.customers, &new, from)?;
            }
            account.map_or(Ok(true), |a| self.0.accounts.bring_back(a, &new, login, what.credit).map_err(|e| match e { No::File(e) => e, e => format!("{e:?}") }))
        };
        match rest() {
            Ok(free) => Ok((new, free)),
            Err(e) => {
                // all of somebody new, or nothing: or the next try would make one more
                if id.is_none() {
                    self.0.customers.remove(&new, vec![]).map(drop).unwrap_or_else(crate::log);
                    self.0.stats.forget(&new);
                }
                Err(e)
            }
        }
    }
}
/// What of a customer is taken back.
#[derive(Clone, Debug, Default)]
pub struct Bring {
    /// Their name, notes, picture, settings, and what they log in with.
    pub details: bool,
    /// The games whose saves are.
    pub games: HashSet<String>,
    pub credit: bool,
}

/// Keeps every other program out of a desk's folder for as long as the file is open.
pub fn alone(dir: &Path) -> Result<std::fs::File, String> {
    crate::station::alone(dir, Duration::from_secs(2))
}

impl Console {
    pub fn copies(&self) -> Copies {
        Copies(self.inner.clone())
    }
    /// What the stations know this desk by.
    pub fn key(&self) -> Public {
        self.inner.keys.public
    }
    pub fn till(&self) -> Till {
        Till(Arc::downgrade(&self.inner))
    }
    /// `name` is how stations list this app; `wake` is called, from any thread, when there is something new to show.
    pub fn open(dir: &Path, name: &str, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Console, String> {
        store::folder(dir)?;
        let alone = crate::station::alone(dir, Duration::from_secs(2))?;
        let file = dir.join("stations.json");
        let kept = store::read_json::<Vec<Kept>>(&file)?.unwrap_or_default();
        let shelf = Shelf::new(dir);
        let received = shelf.list().into_iter().filter_map(|(report, h)| h.from.map(|f| Received { key: f.key, station: f.name, report })).collect();
        let customers = Arc::new(Customers::open(dir.join("customers"))?);
        let inner = Arc::new(Inner {
            log: Journal::open(dir, wake.clone())?,
            stats: Stats::open(dir.join("stats"), &customers)?,
            accounts: Arc::new(Accounts::open(dir.join("accounts"))?),
            customers,
            shaders: crate::shaders::Shelves::open(dir.join("shaders"), |k| kept.iter().any(|x| crate::hex(&x.key) == k))?,
            shelf,
            received: Mutex::new(received),
            had: Mutex::new(store::read_json(&dir.join("fetched.json")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default()),
            had_file: dir.join("fetched.json"),
            joining: Mutex::new(Joining { made: store::read_json(&dir.join("setups.json")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default(), ..Joining::default() }),
            setups_file: dir.join("setups.json"),
            setups_saving: Mutex::default(),
            closed: AtomicBool::new(false),
            alone: AtomicBool::new(false),
            file,
            saving: Mutex::default(),
            keys: Keys::load(&dir.join("owner.key"))?,
            pace: Pace::default(),
            sums: Sums::default(),
            name: name.into(),
            lines: Mutex::default(),
            events: Mutex::default(),
            search: Search::start(wake.clone()),
            wake,
            puller: std::sync::OnceLock::new(),
        });
        for k in kept {
            inner.add(k)?;
        }
        inner.search.want(lock(&inner.lines).iter().map(|l| lock(&l.now).kept.name.clone()).collect());
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new().name("arcade-join".into()).spawn(move || Inner::keep_joining(weak)).map_err(|e| e.to_string())?;
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new().name("arcade-fetch".into()).spawn(move || Inner::keep_fetching(weak)).map_err(|e| e.to_string())?;
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new().name("arcade-introduce".into()).spawn(move || Inner::keep_introducing(weak)).map_err(|e| e.to_string())?;
        Ok(Console { inner, _alone: alone })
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
        self.inner.give(key, session, what)
    }

    /// Accounts and codes that visitors log in with.
    pub fn accounts(&self) -> &Arc<Accounts> {
        &self.inner.accounts
    }
    /// Puts something on an account or a code, and writes it into the log; `by` and `reference` for a payment system: false when it
    /// had been counted before.
    pub fn put_on(&self, id: &str, gift: &Gift, by: &str, reference: Option<&str>) -> Result<bool, No> {
        self.inner.put_on(id, gift, by, reference)
    }
    /// Takes something off again.
    pub fn take_off(&self, id: &str, gift: &Gift) -> Result<(), No> {
        self.inner.accounts.take(id, gift)?;
        let (who, of) = (self.inner.called(id), id.to_string());
        self.inner.desk_note(match gift {
            Gift::Credit { secs } | Gift::Pass { secs } => What::CreditTaken { who, secs: *secs, of },
            Gift::Unlimited => What::CreditTaken { who, secs: 0, of },
        });
        self.inner.ring();
        Ok(())
    }
    /// Ends the sessions of an account or a code. Those at stations that can't be reached stay as they are: their names.
    pub fn log_off(&self, id: &str) -> Vec<String> {
        self.inner.log_off(id)
    }
    /// The rules changed: the stations are told at once.
    pub fn set_accounts(&self, s: crate::accounts::Settings) -> Result<(), String> {
        self.inner.accounts.set(s)?;
        self.inner.ring();
        Ok(())
    }
    /// Deletes a code.
    pub fn drop_code(&self, id: &str) -> Result<(), String> {
        self.inner.log_off(id);
        self.inner.accounts.remove(id)
    }

    /// The customers, and what is kept of them.
    pub fn customers(&self) -> &Arc<Customers> {
        &self.inner.customers
    }

    pub fn stats(&self) -> &Stats {
        &self.inner.stats
    }
    /// What every customer's visits come to, by their id, with what they play now.
    pub fn customer_stats(&self) -> HashMap<String, crate::stats::Totals> {
        let there: HashSet<Public> = self.inner.lines().iter().filter_map(|l| { let n = lock(&l.now); (n.link == Link::Connected).then_some(n.kept.key) }).collect();
        self.inner.stats.customers(&self.inner.customers, now_ms(), |k| there.contains(k))
    }
    /// All that was played at a station.
    pub fn station_stats(&self, key: &Public) -> crate::stats::Totals {
        let there = self.inner.line(key).is_some_and(|l| lock(&l.now).link == Link::Connected);
        self.inner.stats.station(key, now_ms(), there)
    }

    /// Whether a customer can be put at this station now; `anyway`: also when they may still be at one that can't be reached.
    pub fn may_give(&self, key: &Public, customer: &str, anyway: bool) -> Result<(), NotGiven> {
        self.inner.may_give(key, customer, anyway, false)
    }

    fn give_theirs(&self, key: &Public, session: &str, customer: &str, what: Command) -> Result<(), NotGiven> {
        self.inner.give_theirs(key, session, customer, what, false)
    }

    /// Ends the session there is (`session`, "" for none) and begins one for a customer, whose saves are brought there first.
    pub fn give_to(&self, key: &Public, session: &str, secs: u64, customer: &str, fixed: bool, anyway: bool) -> Result<(), NotGiven> {
        self.may_give(key, customer, anyway)?;
        let c = self.inner.customers.get(customer).ok_or(NotGiven::Unknown)?;
        let who = self.inner.customers.who(customer).ok_or(NotGiven::Unknown)?;
        self.give_theirs(key, session, customer, Command::NewSessionOf { secs, name: c.plays_as().into(), customer: who, fixed })
    }

    /// The visitor of this session is this customer from now on: what they have saved is fetched.
    pub fn keep_as(&self, key: &Public, session: &str, customer: &str, anyway: bool) -> Result<(), NotGiven> {
        self.may_give(key, customer, anyway)?;
        let who = self.inner.customers.who(customer).ok_or(NotGiven::Unknown)?;
        self.give_theirs(key, session, customer, Command::KeepAs { customer: who })
    }

    /// Deletes a customer, here and at the stations. This can take a while: until a copy of their saves is written, for one.
    pub fn drop_customer(&self, id: &str) -> Result<(), String> {
        self.inner.drop_customer(id)
    }
    /// The same on a thread of its own. `done` is called there.
    pub fn drop_customer_later(&self, id: &str, done: impl FnOnce(Result<(), String>) + Send + 'static) {
        let (inner, id) = (self.inner.clone(), id.to_string());
        std::thread::spawn(move || done(inner.drop_customer(&id)));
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

    /// Gives a station what it lacks of these files, in the background: the list takes the place of the last one. What a game waits
    /// for goes first. False when there is no such station.
    pub fn send_files(&self, key: &Public, id: &str, files: Arc<Vec<Stock>>) -> bool {
        let Some(line) = self.inner.line(key) else { return false };
        let run = Arc::new(FilesRun::new(id.into(), files));
        {
            let mut n = lock(&line.now);
            n.files_refused = None;
            if let Some(old) = n.files_run.replace(run.clone()) {
                old.stop();
            }
        }
        let (inner, l, r) = (self.inner.clone(), line.clone(), run.clone());
        let started = std::thread::Builder::new().name("arcade-files".into()).spawn(move || inner.send_files(&l, &r)).is_ok();
        if !started {
            lock(&line.now).files_run = None;
        }
        started
    }
    /// Takes the list back. What is in its place stays.
    pub fn stop_files(&self, key: &Public) -> bool {
        self.send_files(key, "none", Arc::default())
    }
    /// Whether stations give each other the large files that they are sent. They do, unless this says otherwise.
    pub fn pass_on(&self, on: bool) {
        self.inner.alone.store(!on, Ordering::SeqCst);
    }
    /// Tells a station that files which it wants aren't to be had here. False when it isn't connected.
    pub fn no_files(&self, key: &Public, files: &[(String, Why)]) -> bool {
        let Some(line) = self.inner.line(key) else { return false };
        let mut n = lock(&line.now);
        if n.link != Link::Connected || n.not_here.len() > 200 {
            return false;
        }
        let new: Vec<_> = files.iter().filter(|f| !n.not_here.iter().any(|x| x.0 == f.0)).cloned().collect();
        n.not_here.extend(new);
        line.bell.notify_all();
        true
    }

    /// Changes something at a station. False when it isn't connected, or there is too much of it: nothing is kept for later.
    pub fn change(&self, key: &Public, what: Change) -> bool {
        let Some(line) = self.inner.line(key) else { return false };
        let mut n = lock(&line.now);
        let Some((s, heard)) = &n.status else { return false };
        let all = in_pieces(what);
        if all.iter().any(|p| serde_json::to_vec(p).map_or(true, |b| b.len() > wire::LONGEST - 1000)) {
            return false;
        }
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
        let made = Made { id: crate::hex(&crate::random::<8>()), secret: crate::random(), made: now(), until: until.min(now() + SETUP_LASTS_SECS), most, places: vec![], ask, refused: vec![] };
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
        lock(&self.inner.joining).made.iter().map(|m| SetupFile { id: m.id.clone(), made: m.made, until: m.until, most: m.most, used: m.used(), ask: m.ask, ended: m.ended() }).collect()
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
        let good: Vec<Made> = lock(&self.inner.joining).made.iter().filter(|m| !m.late()).cloned().collect();
        addresses(address).into_iter().take(6).any(|a| good.iter().any(|m| TcpStream::connect_timeout(&a, CONNECT).is_ok_and(|s| self.inner.join(m, s, a, true).unwrap_or(false))))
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

    /// The log of what happened at the stations.
    pub fn log(&self) -> &Arc<Journal> {
        &self.inner.log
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
        let Some(line) = self.inner.line(key) else { return Ok(()) };
        let saving = self.inner.save(|all| all.retain(|k| k.key != *key))?;
        lock(&self.inner.lines).retain(|l| !Arc::ptr_eq(l, &line));
        drop(saving);
        line.end();
        let name = lock(&line.now).kept.name.clone();
        self.inner.note_later(key, &name, What::StationRemoved);
        Ok(())
    }
}

/// No number that a station says is so large that anything could go wrong with it here.
fn tame(s: &mut Status) {
    const SECS: u64 = 10 * 366 * 24 * 3600;
    const BYTES: u64 = 1 << 50;
    s.left_secs = s.left_secs.min(SECS);
    s.now.ms = s.now.ms.min(1 << 60);
    if let Some(x) = &mut s.session {
        x.id = crate::clean(&x.id, 64);
        x.customer = x.customer.take().filter(|c| crate::cupboard::is_id(c));
        (x.age_secs, x.given_secs, x.idle_secs) = (x.age_secs.min(SECS), x.given_secs.min(SECS), x.idle_secs.min(SECS));
    }
    if let Some(p) = &mut s.previous {
        p.id = crate::clean(&p.id, 64);
        (p.given_secs, p.ago_secs) = (p.given_secs.min(SECS), p.ago_secs.min(SECS));
    }
    if let Some(u) = &mut s.update {
        (u.have, u.size) = (u.have.min(BYTES), u.size.min(BYTES));
    }
    if let Some(c) = &mut s.contents {
        (c.have, c.size, c.done) = (c.have.min(BYTES), c.size.min(BYTES), c.done.min(c.of));
        c.wants = c.wants.take().filter(|w| crate::files::is_sha(&w.sha256));
        c.needs.retain(|n| crate::files::is_sha(&n.sha256));
        c.needs.truncate(64);
    }
    if let Some(n) = &mut s.near {
        n.files.retain(|f| crate::files::is_sha(&f.sha256));
        n.files.truncate(crate::near::MOST_FILES);
        n.wrong.truncate(100);
        (n.took, n.gave) = (n.took.min(BYTES), n.gave.min(BYTES));
    }
    if let Some(f) = &mut s.files {
        (f.have, f.size) = (f.have.min(BYTES), f.size.min(BYTES));
        f.needs.retain(|n| crate::files::is_sha(&n.sha256));
        f.needs.truncate(64);
    }
    if let Some(p) = &mut s.preparing {
        p.percent = p.percent.map(|n| n.min(100));
    }
    if let Some(g) = &mut s.gives {
        crate::pull::tame(g);
    }
    if let Some(x) = &mut s.shaders {
        crate::shaders::tame(x);
    }
    s.closes_in = s.closes_in.map(|n| n.min(SECS));
    if let Some(x) = &mut s.saves {
        x.wants = x.wants.take().map(|w| crate::clean(&w, 64)).filter(|w| !w.is_empty());
        x.waiting.retain(|c| crate::cupboard::is_id(c));
        x.waiting.truncate(200);
    }
    if let Some(a) = &mut s.accounts {
        const MS: u64 = SECS * 1000;
        let right = |u: &Using| crate::cupboard::is_id(&u.session) && crate::cupboard::is_id(&u.purse);
        a.using = a.using.take().filter(right);
        a.over.retain(right);
        a.over.truncate(50);
        for u in a.over.iter_mut().chain(&mut a.using) {
            (u.used_ms, u.limit_ms, u.pass_ms, u.ago_secs) = (u.used_ms.min(MS), u.limit_ms.min(MS), u.pass_ms.min(MS), u.ago_secs.min(SECS));
        }
    }
    s.running = s.running.take().map(crate::station::tame_running);
    if let Some(g) = &mut s.games_ready {
        g.done = g.done.min(g.of);
        g.failed.truncate(20);
        g.failed.iter_mut().chain(&mut g.title).for_each(|t| *t = crate::clean(t, 120));
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.accounts.flush();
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

impl Now {
    /// A visitor is about to be logged in here.
    pub fn logs_in(&self) -> bool {
        self.orders.iter().any(|o| matches!(o.what, Command::LogIn { .. }))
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
        if let Some(r) = n.files_run.take() {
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

    /// Files that games run on are being sent there: the games come after them.
    pub fn files(&self) -> bool {
        lock(&self.now).files_run.as_ref().is_some_and(|r| r.sends())
    }

    /// The list of files is done with, or won't be taken.
    pub fn sent_files(&self, run: &Arc<FilesRun>, why: Option<Why>) {
        let mut n = lock(&self.now);
        if n.files_run.as_ref().is_some_and(|r| Arc::ptr_eq(r, run)) {
            n.files_run = None;
            n.files_refused = why.map(|w| (run.id.clone(), w));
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
            Some((s, heard)) if s.state == State::Playing && !s.unlimited => s.left_secs.saturating_sub(heard.elapsed().as_secs()),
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
            sending_files: n.files_run.is_some(),
            files_refused: n.files_refused.clone(),
        }
    }

    pub fn name(&self) -> String {
        lock(&self.now).kept.name.clone()
    }

    /// Has it asked how it is without waiting for the next turn.
    pub fn ask_now(&self) {
        lock(&self.now).hurry = true;
        self.bell.notify_all();
    }

    pub fn sleep<'a>(&self, n: MutexGuard<'a, Now>, t: Duration) -> MutexGuard<'a, Now> {
        self.bell.wait_timeout(n, t).map(|x| x.0).unwrap_or_else(|e| e.into_inner().0)
    }
}

impl Inner {
    /// [`Console::give`].
    pub fn give(&self, key: &Public, session: Option<&str>, what: Command) -> bool {
        let Some(line) = self.line(key) else { return false };
        let mut n = lock(&line.now);
        let Some((s, heard)) = &n.status else { return false };
        if n.link != Link::Connected || n.orders.len() >= MOST_WAITING {
            return false;
        }
        let by = Moment { start: s.now.start.clone(), ms: s.now.ms + heard.elapsed().as_millis() as u64 + GOOD_FOR_MS };
        n.orders.push_back(Order { id: crate::hex(&crate::random::<16>()), by, session: session.map(String::from), what, sent: 0 });
        line.bell.notify_all();
        true
    }

    /// `also`: when they are at another station, they are at both.
    pub fn may_give(&self, key: &Public, customer: &str, anyway: bool, also: bool) -> Result<(), NotGiven> {
        let here = |l: &Arc<Line>| { let n = lock(&l.now); (n.link == Link::Connected, n.kept.name.clone(), n.kept.key, n.status.as_ref().and_then(|s| s.0.saves.clone())) };
        let there = self.line(key).map(|l| here(&l)).filter(|l| l.0 && l.3.as_ref().is_some_and(|s| s.version == crate::SAVES));
        if there.is_none() {
            return Err(NotGiven::NotThere);
        }
        if self.customers.get(customer).is_none() {
            return Err(NotGiven::Unknown);
        }
        let at = self.customers.is_at(customer).filter(|a| a.0 != *key && !also);
        if let Some((k, name)) = at {
            match self.line(&k).map(|l| here(&l)) {
                Some(l) if l.0 => return Err(NotGiven::IsAt(l.1)),
                _ if !anyway => return Err(NotGiven::MayBeAt(name)),
                _ => {}
            }
        }
        let last = self.lines().iter().map(here).find(|l| l.2 != *key && !l.0 && l.3.as_ref().is_some_and(|s| s.waiting.iter().any(|w| w == customer)));
        match last {
            Some(l) if !anyway => Err(NotGiven::MayBeAt(l.1)),
            _ => Ok(()),
        }
    }

    pub fn give_theirs(&self, key: &Public, session: &str, customer: &str, what: Command, also: bool) -> Result<(), NotGiven> {
        let name = self.line(key).map(|l| lock(&l.now).kept.name.clone()).ok_or(NotGiven::NotThere)?;
        self.customers.place(customer, key, &name, also).map_err(NotGiven::Failed)?;
        if !self.give(key, Some(session), what) {
            self.customers.not_placed(key, customer);
            return Err(NotGiven::NotThere);
        }
        Ok(())
    }

    pub fn line(&self, key: &Public) -> Option<Arc<Line>> {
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

    /// Writes the list of stations with a change to it. Whoever makes the same change to `lines` keeps the lock until then.
    fn save(&self, change: impl FnOnce(&mut Vec<Kept>)) -> Result<MutexGuard<'_, ()>, String> {
        let saving = lock(&self.saving);
        let mut all: Vec<Kept> = lock(&self.lines).iter().map(|l| lock(&l.now).kept.clone()).collect();
        change(&mut all);
        store::write_json(&self.file, &all)?;
        self.search.want(all.into_iter().map(|k| k.name).collect());
        Ok(saving)
    }

    fn add(self: &Arc<Self>, kept: Kept) -> Result<(), String> {
        let line = Arc::new(Line {
            now: Mutex::new(Now { hurry: false, kept, link: Link::Looking, status: None, orders: VecDeque::new(), removed: false, parts: None, run: None, refused: None, ended: None, noted: String::new(), asked: None, unsaved: false, written: None, changes: VecDeque::new(), games: None, settings: None, games_run: None, games_refused: None, files_run: None, files_refused: None, not_here: Vec::new(), given: HashSet::new(), near: Introduced::default(), near_told: Some(Instant::now()) }),
            bell: Condvar::new(),
        });
        let (me, l) = (self.clone(), line.clone());
        std::thread::Builder::new().name("arcade-station".into()).spawn(move || me.keep_up(l)).map_err(|e| e.to_string())?;
        let (me, l) = (self.clone(), line.clone());
        std::thread::Builder::new().name("arcade-ask".into()).spawn(move || me.keep_asking(&l)).map_err(|e| {
            line.end();
            e.to_string()
        })?;
        let (me, l) = (self.clone(), line.clone());
        std::thread::Builder::new().name("arcade-count".into()).spawn(move || me.keep_counting(&l)).map_err(|e| {
            line.end();
            e.to_string()
        })?;
        let (me, l) = (self.clone(), line.clone());
        std::thread::Builder::new().name("arcade-saves".into()).spawn(move || me.keep_carrying(&l)).map_err(|e| {
            line.end();
            e.to_string()
        })?;
        let (me, l) = (self.clone(), line.clone());
        std::thread::Builder::new().name("arcade-shaders".into()).spawn(move || me.keep_sharing(&l)).map_err(|e| {
            line.end();
            e.to_string()
        })?;
        lock(&self.lines).push(line);
        Ok(())
    }

    /// A station that is paired now; one that was before begins afresh.
    fn keep(self: &Arc<Self>, kept: Kept) -> Result<(), String> {
        let saving = self.save(|all| {
            all.retain(|k| k.key != kept.key);
            all.push(kept.clone());
        })?;
        let old = {
            let mut lines = lock(&self.lines);
            let i = lines.iter().position(|l| lock(&l.now).kept.key == kept.key);
            i.map(|i| lines.remove(i))
        };
        let (key, name, new) = (kept.key, kept.name.clone(), old.is_none());
        if let Some(o) = old {
            o.end();
        }
        self.add(kept)?;
        drop(saving);
        if new {
            self.log.note(&key, &name, now_ms(), What::StationAdded);
        }
        Ok(())
    }

    fn change_setups(&self, f: impl FnOnce(&mut Vec<Made>)) -> Result<(), String> {
        let _saving = lock(&self.setups_saving);
        let mut all = lock(&self.joining).made.clone();
        f(&mut all);
        store::write_json(&self.setups_file, &all)?;
        lock(&self.joining).made = all;
        Ok(())
    }

    /// Adds the stations that wait for this desk, for as long as there is a setup file they can have.
    fn keep_joining(me: Weak<Self>) {
        // when, and how often nothing came of it
        let mut tried: HashMap<SocketAddr, (Instant, u32)> = HashMap::new();
        loop {
            std::thread::sleep(JOIN_EVERY);
            let Some(me) = me.upgrade().filter(|m| !m.closed()) else { return };
            let here: HashSet<String> = lock(&me.lines).iter().map(|l| crate::hex(&lock(&l.now).kept.key)).collect();
            // also one that is full, while a station that has its place isn't on the list yet
            let good: Vec<Made> = lock(&me.joining).made.iter().filter(|m| !m.late() && (!m.full() || m.places.iter().any(|p| !here.contains(p)))).cloned().collect();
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
            tried.retain(|_, t| t.0.elapsed() < FORGOTTEN);
            let (asked, some): (Vec<SocketAddr>, bool) = {
                // those that are gone aren't asked about any more
                let mut j = lock(&me.joining);
                j.welcome.retain(|_, t| t.elapsed() < WELCOME);
                j.asking.retain(|a| waiting.iter().any(|w| w.1.addrs.contains(&a.addr)));
                (j.asking.iter().map(|a| a.addr).collect(), !j.welcome.is_empty())
            };
            // Anyone can announce such a station. So that none keeps the others waiting, several are tried at a time, few of them
            // at one address, and one where nothing came of it less and less often.
            let salt = u16::from_le_bytes(crate::random::<2>()) as usize;
            let n = waiting.len().max(1);
            waiting.rotate_left(salt % n);
            waiting.sort_by_key(|w| w.1.addrs.iter().map(|a| tried.get(a).map_or(0, |t| t.1 + 1)).sum::<u32>());
            let mut round: Vec<(Made, Vec<SocketAddr>)> = Vec::new();
            for (m, f) in waiting {
                let free = |a: &SocketAddr| !asked.contains(a) && !round.iter().any(|r| r.1[0] == *a)
                    && round.iter().filter(|r| r.1[0].ip() == a.ip()).count() < JOINS_AT_ONE
                    && tried.get(a).is_none_or(|t| some || t.0.elapsed() > NOT_AGAIN * (1 << t.1.min(3)));
                // the one that wasn't tried for the longest time
                let next = f.addrs.iter().filter(|a| free(a)).max_by_key(|a| tried.get(a).map_or(Duration::MAX, |t| t.0.elapsed()));
                if let Some(a) = next {
                    // where nothing answers there, its others have the same turn
                    let others = f.addrs.iter().filter(|o| *o != a && free(o)).take(ADDRESSES_EACH - 1);
                    let all = std::iter::once(a).chain(others).copied().collect();
                    round.push((m, all));
                }
                if round.len() >= JOINS_EACH_ROUND {
                    break;
                }
            }
            // whether it was added, and how many of its addresses were tried
            let done: Vec<(bool, usize)> = std::thread::scope(|s| {
                let all: Vec<_> = round.iter().map(|(m, addrs)| {
                    let me = &me;
                    std::thread::Builder::new().spawn_scoped(s, move || {
                        let there = addrs.iter().enumerate().find_map(|(n, a)| Some((n + 1, a, TcpStream::connect_timeout(a, CONNECT).ok()?)));
                        let Some((n, addr, stream)) = there.filter(|_| !me.closed()) else { return (false, addrs.len()) };
                        (me.join(m, stream, *addr, false).unwrap_or_else(|e| {
                            crate::log(format_args!("a new station at {addr} wasn't added: {e}"));
                            false
                        }), n)
                    })
                }).collect();
                all.into_iter().map(|t| t.ok().and_then(|t| t.join().ok()).unwrap_or((false, 1))).collect()
            });
            for ((_, addrs), (done, n)) in round.into_iter().zip(done) {
                for addr in addrs.into_iter().take(n) {
                    let failed = if done { 0 } else { tried.get(&addr).map_or(0, |t| t.1 + 1) };
                    tried.insert(addr, (Instant::now(), failed));
                }
            }
        }
    }

    /// Whether the station there was added. `sure`: nobody is asked.
    fn join(self: &Arc<Self>, m: &Made, s: TcpStream, addr: SocketAddr, sure: bool) -> Result<bool, String> {
        let by = Instant::now() + ANSWER;
        let mut asked = false;
        let take = |key: &Public, name: &str| {
            let (known, hex) = (self.line(key).is_some(), crate::hex(key));
            let _saving = lock(&self.setups_saving);
            let mut j = lock(&self.joining);
            // it may have been ended a moment ago
            let Some(i) = j.made.iter().position(|x| x.id == m.id && (known || x.takes(&hex))) else { return false };
            if j.made[i].refused.contains(&hex) && !sure {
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
            if known || j.made[i].places.contains(&hex) {
                return true;
            }
            // it has its place from now on, whatever becomes of this connection: never more than was said, and none twice
            let mut all = j.made.clone();
            drop(j);
            all[i].places.push(hex.clone());
            all[i].refused.retain(|r| *r != hex);
            if let Err(e) = store::write_json(&self.setups_file, &all) {
                crate::log(e);
                return false;
            }
            lock(&self.joining).made = all;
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
        // ended while the station took its time
        if !lock(&self.joining).made.iter().any(|x| x.id == m.id) {
            return Ok(false);
        }
        let known = self.line(&key).is_some();
        self.keep(Kept { key, name: name.clone(), addr: Some(addr) })?;
        {
            let mut j = lock(&self.joining);
            j.welcome.remove(&key);
            j.asking.retain(|a| a.key != key);
        }
        if !known {
            lock(&self.events).push_back(Event::Joined { key, name, setup: m.id.clone() });
        }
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
        let mut turn = 0;
        loop {
            let found = self.connect(&line, &mut turn);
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

    /// `turn`: how many of those with its name have had theirs.
    fn connect(&self, line: &Arc<Line>, turn: &mut usize) -> Result<(Channel, SocketAddr), Link> {
        let kept = lock(&line.now).kept.clone();
        let used = self.used(Some(line));
        let (same, mut found): (Vec<Found>, Vec<Found>) = self.search.found().into_iter().partition(|f| f.name == kept.name);
        // The ones with its name first, each in its turn: anyone can announce its name, and only its key says which of them it is.
        // The rest in any order.
        let mut named: Vec<SocketAddr> = same.into_iter().flat_map(|f| f.addrs).filter(|a| Some(*a) != kept.addr && !used.contains(a)).collect();
        named.sort();
        named.dedup();
        let n = named.len().max(1);
        named.rotate_left(*turn % n);
        *turn = (*turn % n).wrapping_add(named.len().min(OTHERS_EACH_ROUND));
        let salt = crate::random::<1>()[0] as usize;
        let n = found.len().max(1);
        found.rotate_left(salt % n);
        let mut try_these: Vec<SocketAddr> = kept.addr.into_iter().collect();
        for a in named.into_iter().chain(found.into_iter().flat_map(|f| f.addrs)) {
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
                let wait = c.and_then(|c| me.fetch(&line, c, f)).unwrap_or_else(|_| {
                    f.nothing = f.nothing.saturating_add(1);
                    fetch_again(f.nothing)
                });
                f.after = Some(Instant::now() + wait);
            }
        }
    }

    /// Introduces stations that are to have the same large files to each other, so that they pass them on.
    fn keep_introducing(me: Weak<Self>) {
        loop {
            std::thread::sleep(INTRODUCE_EVERY);
            let Some(me) = me.upgrade().filter(|m| !m.closed()) else { return };
            me.introduce();
        }
    }

    fn introduce(&self) {
        struct Seen {
            key: Public,
            addr: SocketAddr,
            /// Whether anything may go to it or from it now.
            free: bool,
            /// What it is being sent, and what it has of it.
            list: HashSet<String>,
            holds: HashMap<String, bool>,
            given: HashSet<String>,
            wrong: Vec<Public>,
        }
        let lines: Vec<Arc<Line>> = lock(&self.lines).clone();
        let seen: Vec<Seen> = lines.iter().filter_map(|l| {
            let mut guard = lock(&l.now);
            let n = &mut *guard;
            let (s, near) = n.status.as_ref().filter(|_| n.link == Link::Connected).and_then(|s| Some((&s.0, s.0.near.as_ref()?)))?;
            let list: HashSet<String> = n.files_run.iter().flat_map(|r| r.large()).chain(n.games_run.iter().flat_map(|r| r.large())).cloned().collect();
            n.given.extend(list.iter().cloned());
            Some(Seen {
                key: n.kept.key,
                addr: n.kept.addr?,
                free: s.state != State::Playing,
                holds: near.files.iter().filter(|f| n.given.contains(&f.sha256)).map(|f| (f.sha256.clone(), f.pieces >= f.of)).collect(),
                list,
                given: n.given.clone(),
                wrong: near.wrong.clone(),
            })
        }).collect();
        // one that two others had something wrong from
        let blamed = |k: &Public| seen.iter().filter(|s| s.wrong.contains(k)).count() > 1;
        let reachable = |s: &&Seen| s.free && !blamed(&s.key) && !matches!(s.addr.ip(), std::net::IpAddr::V6(a) if a.is_unicast_link_local());
        let mut lacking: HashMap<&String, u32> = HashMap::new();
        let mut wanted: HashSet<&String> = HashSet::new();
        for s in &seen {
            wanted.extend(s.list.iter().filter(|f| s.holds.get(*f) != Some(&true)));
            // only what the desk is handing out: what a station says it lacks besides doesn't matter
            for f in s.holds.iter().filter(|f| !f.1 && seen.iter().any(|s| s.list.contains(f.0))) {
                *lacking.entry(f.0).or_default() += 1;
            }
        }
        // those that most are waiting for first
        let mut files: Vec<(&String, u32)> = lacking.into_iter().collect();
        files.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let mut wanted: Vec<&String> = wanted.into_iter().collect();
        // the same each time
        wanted.sort_unstable();
        let mut wanted: Vec<String> = files.iter().map(|f| f.0).chain(wanted.iter().copied().filter(|w| !files.iter().any(|f| f.0 == *w))).cloned().collect();
        wanted.truncate(MOST_WANTED);
        let speed = if self.any_plays() { NEAR_GENTLE } else { NEAR_FAST };
        let mut friends: HashMap<Public, Vec<Friend>> = HashMap::new();
        for (f, _) in files.iter().filter(|_| !self.alone.load(Ordering::SeqCst)) {
            let mut group: Vec<&Seen> = seen.iter().filter(reachable).filter(|s| s.holds.contains_key(*f) && s.given.contains(*f)).collect();
            group.sort_by_key(|s| s.key);
            let n = group.len();
            for (i, a) in group.iter().enumerate() {
                // the same two for each other
                let others: std::collections::BTreeSet<usize> = [1, 2, 5].iter().flat_map(|d| [(i + d) % n, (i + n - d % n) % n]).filter(|j| *j != i).collect();
                for b in others.into_iter().map(|j| group[j]).filter(|b| !a.wrong.contains(&b.key) && !b.wrong.contains(&a.key)) {
                    let mine = friends.entry(a.key).or_default();
                    if let Some(x) = mine.iter_mut().find(|x| x.key == b.key) {
                        if x.files.len() < crate::near::MOST_FILES {
                            x.files.push(f.to_string());
                        }
                    } else if mine.len() < crate::near::MOST_FRIENDS {
                        mine.push(Friend { key: b.key, addr: b.addr, files: vec![f.to_string()] });
                    }
                }
            }
        }
        for l in &lines {
            let mut n = lock(&l.now);
            let Some(s) = seen.iter().find(|s| s.key == n.kept.key) else { continue };
            let mut wanted = wanted.clone();
            // what it alone lacks it doesn't have to keep for anybody
            let lacks = |o: &Seen, w: &str| o.holds.get(w).map_or(o.list.contains(w), |all| !all);
            wanted.retain(|w| s.given.contains(w) && seen.iter().any(|o| o.key != s.key && lacks(o, w)));
            let new = Introduced { friends: friends.remove(&s.key).unwrap_or_default(), speed, wanted };
            let nothing = |i: &Introduced| i.friends.is_empty() && i.wanted.is_empty();
            let same = n.near == new || nothing(&n.near) && nothing(&new);
            if !same || !nothing(&new) && n.near_told.is_some_and(|t| t.elapsed() > TOLD_AGAIN) {
                (n.near, n.near_told) = (new, None);
                l.bell.notify_all();
            }
        }
    }

    fn drop_customer(&self, id: &str) -> Result<(), String> {
        let stations = self.lines().iter().map(|l| crate::hex(&lock(&l.now).kept.key)).collect();
        let called = self.customers.get(id).map(|c| [c.plays_as().to_string(), c.name]).unwrap_or_default();
        // first the log: only as long as they are there is it known which sessions were theirs
        let before = self.customers.visits(id);
        if self.customers.get(id).is_some() {
            let names = self.log.forget(id, &before, called.clone())?;
            self.stats.forget_names(&names, &self.customers);
        }
        self.log_off(id);
        self.accounts.remove(id)?;
        let visits = self.customers.remove(id, stations)?;
        self.stats.forget(id);
        // one that began meanwhile
        if visits != before {
            let names = self.log.forget(id, &visits, called)?;
            self.stats.forget_names(&names, &self.customers);
        }
        self.lines().iter().for_each(|l| l.bell.notify_all());
        Ok(())
    }

    pub fn lines(&self) -> Vec<Arc<Line>> {
        lock(&self.lines).clone()
    }
    /// A connection of its own to a station.
    pub fn reach(&self, line: &Line) -> std::io::Result<Channel> {
        let Ok(Some((addr, key))) = line.place() else { return Err(ErrorKind::NotConnected.into()) };
        let c = TcpStream::connect_timeout(&addr, CONNECT).and_then(|s| wire::talk(s, &self.keys, &key, Instant::now() + ANSWER))?;
        c.stream.set_write_timeout(Some(ANSWER))?;
        Ok(c)
    }

    pub fn closed(&self) -> bool {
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
        let mut some = false;
        for mut r in list {
            let there = r.id.clone();
            let id = format!("{mine}{there}");
            if Instant::now() > until {
                return Ok(SOON);
            }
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
            some = true;
            c.send(&Request::DropReport { id: there })?;
            c.read::<Answer>(Instant::now() + ANSWER)?;
        }
        // its status says that there are some, and none could be had: a list that is being read, or reports that can't be
        f.nothing = if some { 0 } else { f.nothing.saturating_add(1) };
        Ok(fetch_again(f.nothing))
    }

    /// Into the log, without waiting for this disk.
    fn note_later(&self, key: &Public, name: &str, what: What) {
        let (log, key, name, when) = (self.log.clone(), *key, name.to_string(), now_ms());
        let _ = std::thread::Builder::new().name("arcade-note".into()).spawn(move || log.note(&key, &name, when, what));
    }

    /// Asks a connected station how it is, and gives it its commands, until the connection breaks. Nothing else goes over this
    /// connection: whatever takes time at a station, its commands don't wait for it.
    fn stay(&self, line: &Line, mut c: Channel, addr: SocketAddr) -> std::io::Result<()> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        loop {
            // one that was given before and has no answer is given again as it was: the station does it once
            let (order, given_up) = {
                let mut n = lock(&line.now);
                // but for one that never had an answer and whose time is over: the station wouldn't begin it now, and those behind
                // it don't wait for ever
                let late = |o: &Order| n.status.as_ref().is_none_or(|(s, heard)| s.now.start != o.by.start || s.now.ms.saturating_add(heard.elapsed().as_millis() as u64) > o.by.ms);
                let given_up = n.orders.front().is_some_and(|o| o.sent >= MOST_GIVEN && late(o)).then(|| n.orders.pop_front()).flatten();
                if let Some(o) = n.orders.front_mut().filter(|_| given_up.is_none()) {
                    o.sent += 1;
                }
                (n.orders.front().filter(|_| given_up.is_none()).cloned(), given_up)
            };
            if let Some(o) = given_up {
                let name = lock(&line.now).kept.name.clone();
                crate::log(format_args!("{name}: a command had no answer and is given up"));
                if let Some(id) = o.whose() {
                    self.customers.not_placed(&c.remote, id);
                }
                if let Command::LogIn { session, lease, .. } = &o.what {
                    self.accounts.give_up(&lease.purse, session);
                }
                lock(&self.events).push_back(Event::Done { key: c.remote, name, what: o.what, refused: Some(Refusal::Late) });
                (self.wake)();
                continue;
            }
            let request = match &order {
                Some(o) => Request::Do { id: o.id.clone(), by: o.by.clone(), session: o.session.clone(), what: o.what.clone() },
                None => Request::Status,
            };
            let asked = Instant::now();
            c.send(&request)?;
            let mut a: Answer = c.read(Instant::now() + ANSWER)?;
            tame(&mut a.status);
            a.status.name = crate::clean_name(&a.status.name);
            a.status.game = a.status.game.map(|g| crate::clean(&g, 120));
            a.status.version = crate::clean(&a.status.version, 40);
            if let Some(p) = &mut a.status.player {
                p.name = crate::clean(&p.name, LONGEST_PLAYER);
            }
            if let Some(e) = &mut a.status.events {
                e.era = crate::clean(&e.era, 64);
            }
            if let Some(u) = &mut a.status.update {
                u.plan = crate::clean(&u.plan, 80);
                u.part = u.part.take().map(|p| crate::clean(&p, 80));
            }
            if let Some(c) = &mut a.status.contents {
                (c.plan, c.title) = (crate::clean(&c.plan, 80), c.title.take().map(|t| crate::clean(&t, 200)));
                c.failed.truncate(20);
                c.failed.iter_mut().for_each(|f| f.title = crate::clean(&f.title, 200));
            }
            if let Some(f) = &mut a.status.files {
                (f.plan, f.title) = (crate::clean(&f.plan, 80), f.title.take().map(|t| crate::clean(&t, 200)));
                f.failed.truncate(20);
                f.failed.iter_mut().for_each(|x| x.title = crate::clean(&x.title, 200));
                crate::files::clean_own(&mut f.own);
                f.wanted.retain(|w| crate::files::is_sha(w));
                f.wanted.truncate(crate::files::MOST_ASKED);
            }
            let (name, changed) = {
                let mut n = lock(&line.now);
                n.unsaved |= n.kept.addr != Some(addr) || n.kept.name != a.status.name;
                // a station that says something else each time doesn't have the disk written each time
                let changed = n.unsaved && n.written.is_none_or(|t| t.elapsed() > WRITE_EVERY);
                if changed {
                    (n.unsaved, n.written) = (false, Some(Instant::now()));
                }
                n.kept.addr = Some(addr);
                n.kept.name = a.status.name.clone();
                n.link = Link::Connected;
                n.asked = Some(asked);
                let done = |s: &Status| s.update.as_ref().map(|u| (u.plan.clone(), u.step == Step::Done));
                let updated = n.status.as_ref().and_then(|s| done(&s.0)).zip(done(&a.status)).filter(|(a, b)| a.0 == b.0 && !a.1 && b.1 && b.0 != n.noted).map(|x| x.1.0);
                if n.status.as_ref().is_some_and(|s| s.0.now.start != a.status.now.start) {
                    // it was started again, and knows nobody
                    n.near_told = None;
                }
                n.status = Some((a.status, Instant::now()));
                if let Some(plan) = updated {
                    n.noted = plan;
                    self.note_later(&c.remote, &n.kept.name, What::Updated);
                }
                if order.is_some() {
                    n.orders.pop_front();
                }
                (n.kept.name.clone(), changed)
            };
            let session = lock(&line.now).status.as_ref().and_then(|s| s.0.session.clone());
            let theirs = order.as_ref().and_then(|o| o.whose());
            if let Some(id) = theirs.filter(|_| a.refused.is_some()) {
                self.customers.not_placed(&c.remote, id);
            }
            if let Some(Order { what: Command::LogIn { session, lease, .. }, .. }) = order.as_ref().filter(|_| a.refused.is_some()) {
                self.accounts.give_up(&lease.purse, session);
            }
            if self.customers.seen(&c.remote, &name, session.as_ref().map(|s| (s.id.as_str(), s.customer.as_deref())), theirs) {
                let what = if order.as_ref().is_some_and(|o| matches!(o.what, Command::KeepAs { .. })) { What::KeptAsCustomer } else { What::CustomerCame };
                let who = session.as_ref().and_then(|s| self.customers.whose(&c.remote, &s.id)).and_then(|id| self.customers.get(&id)).map(|c| c.name).unwrap_or_default();
                self.log.note_in(&c.remote, &name, &session.map(|s| s.id).unwrap_or_default(), &who, what);
            }
            // there may be something to ask it now
            line.bell.notify_all();
            if changed {
                if let Err(e) = self.save(|_| ()) {
                    crate::log(e);
                    lock(&line.now).unsaved = true;
                }
            }
            if let Some(o) = order {
                if a.refused.is_none() && matches!(o.what, Command::Message { .. }) {
                    self.note_later(&c.remote, &name, What::MessageSent);
                }
                lock(&self.events).push_back(Event::Done { key: c.remote, name, what: o.what, refused: a.refused });
            }
            (self.wake)();
            let mut n = lock(&line.now);
            let end = Instant::now() + ASK_EVERY;
            while n.orders.is_empty() && !n.removed && !n.hurry && Instant::now() < end {
                n = line.sleep(n, end.saturating_duration_since(Instant::now()));
            }
            n.hurry = false;
            if n.removed {
                return Ok(());
            }
        }
    }

    /// Tells a station what is to be changed and asks what it has, over a connection of its own that is there while it is needed.
    fn keep_asking(&self, line: &Line) {
        let mut open: Option<(Channel, Instant)> = None;
        let mut asks = Asks::default();
        // since when it isn't there, and whether that is in the log
        let (mut gone, mut noted): (Option<(Instant, u64)>, bool) = (None, false);
        let mut was_here = false;
        let mut wait = Duration::from_millis(500);
        loop {
            let ask = {
                let n = lock(&line.now);
                if n.removed {
                    return;
                }
                let here = n.link == Link::Connected;
                let (key, name) = (n.kept.key, n.kept.name.clone());
                let entry = if here {
                    (was_here, gone) = (true, None);
                    std::mem::take(&mut noted).then(|| (now_ms(), What::CameBack))
                } else if was_here && !noted {
                    let g = *gone.get_or_insert((Instant::now(), now_ms()));
                    noted = g.0.elapsed() > GONE_FOR;
                    noted.then_some((g.1, What::WentAway))
                } else {
                    None
                };
                if let Some((when, what)) = entry {
                    drop(n);
                    self.log.note(&key, &name, when, what);
                    continue;
                }
                let ask = if n.link == Link::Connected { asks.next(&n, &self.log) } else { None };
                if ask.is_none() {
                    drop(line.sleep(n, ASK_EVERY));
                }
                ask
            };
            open = open.filter(|o| o.1.elapsed() < KEPT_OPEN);
            let Some(ask) = ask else { continue };
            let r = match (open.take(), line.place()) {
                (Some((c, _)), _) => Ok(c),
                (None, Ok(Some((addr, key)))) => TcpStream::connect_timeout(&addr, CONNECT).and_then(|s| wire::talk(s, &self.keys, &key, Instant::now() + ANSWER)),
                _ => continue,
            };
            match r.and_then(|mut c| self.ask(line, &mut c, &mut asks, ask).map(|_| c)) {
                Ok(c) => {
                    open = Some((c, Instant::now()));
                    wait = Duration::from_millis(500);
                }
                Err(_) => {
                    asks.pages = None;
                    std::thread::sleep(wait);
                    wait = (wait * 2).min(Duration::from_secs(4));
                }
            }
        }
    }

    fn ask(&self, line: &Line, c: &mut Channel, asks: &mut Asks, ask: Ask) -> std::io::Result<()> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        let request = match &ask {
            Ask::Change(o) => Request::Change { id: o.id.clone(), by: o.by.clone(), what: o.what.clone() },
            Ask::Parts => Request::Parts,
            Ask::NotHere(files) => Request::NoFiles { files: files.clone() },
            Ask::Near(i, at) => Request::Near { friends: i.friends.clone(), secs: INTRODUCED_FOR, speed: i.speed, wanted: i.wanted.clone(), at: at.clone() },
            Ask::Settings(..) => Request::Settings,
            Ask::Events(era, after, _) => Request::Events { era: era.clone(), after: *after },
            Ask::Games => Request::Games { from: asks.pages.as_ref().map_or(0, |p| p.2.len() as u32) },
        };
        let a = match c.send(&request) {
            Ok(()) => Some(c.read::<Answer>(Instant::now() + SLOW_ANSWER)?),
            // it doesn't fit in a message, and never will
            Err(e) if e.kind() == ErrorKind::InvalidData && matches!(ask, Ask::Change(_)) => None,
            Err(e) => return Err(e),
        };
        let start = a.as_ref().map(|a| a.status.now.start.clone()).unwrap_or_default();
        match (ask, a) {
            (Ask::Change(o), a) => {
                let name = {
                    let mut n = lock(&line.now);
                    n.changes.pop_front();
                    n.kept.name.clone()
                };
                let what = if let Change::Code { .. } = o.what { Change::Code { code: Secret(String::new()) } } else { o.what };
                let why = if a.is_some() { Not::Unknown } else { Not::BadValue };
                let done = a.as_ref().is_some_and(|a| a.changed.is_some());
                let mut refused = a.and_then(|a| a.changed).unwrap_or_else(|| vec![Refused { what: String::new(), why }]);
                refused.iter_mut().for_each(|r| r.what = crate::clean(&r.what, 200));
                let entry = match &what {
                    _ if !done || refused.iter().any(|r| r.what.is_empty()) => None,
                    Change::Set { values } => {
                        let settings: Vec<String> = values.iter().map(|v| v.0.clone()).filter(|v| v != LINK && !refused.iter().any(|r| r.what == *v)).collect();
                        (!settings.is_empty()).then_some(What::SettingsChanged { settings })
                    }
                    Change::Code { .. } => Some(What::CodeChanged),
                    Change::Name { name } => Some(What::NameChanged { to: name.clone() }),
                    _ => None,
                };
                if let Some(w) = entry {
                    self.log.note(&c.remote, &name, now_ms(), w);
                }
                lock(&self.events).push_back(Event::Changed { key: c.remote, name, what, refused });
                // how it is now
                line.bell.notify_all();
            }
            (_, None) => {}
            (Ask::Near(told, _), _) => {
                let mut n = lock(&line.now);
                if n.near == told {
                    n.near_told = Some(Instant::now());
                }
            }
            (Ask::NotHere(told), _) => lock(&line.now).not_here.retain(|f| !told.contains(f)),
            (Ask::Parts, Some(a)) => {
                let rev = a.status.update.as_ref().map_or(0, |u| u.rev);
                let mut parts = a.parts.unwrap_or_default();
                parts.truncate(200);
                for p in &mut parts {
                    (p.name, p.version) = (crate::clean(&p.name, 80), crate::clean(&p.version, 80));
                }
                lock(&line.now).parts = Some((start, rev, parts));
                asks.parts = Some(Instant::now());
            }
            (Ask::Events(_, _, again), Some(a)) => {
                // before the disk is waited for: the ages are counted from here
                let now = now_ms();
                let name = lock(&line.now).kept.name.clone();
                let page = a.events.unwrap_or(crate::events::Page { era: String::new(), list: vec![], lost: 0 });
                // whatever comes with that, it is asked for in its turn, and counted
                if !again {
                    // counted first: what is in the log doesn't come again
                    let counted = self.stats.take(&c.remote, &self.log.without_former(&c.remote, &page, now), now, &self.customers);
                    asks.has_them = !page.list.is_empty();
                    if let Err(e) = counted.and_then(|_| self.log.take(&c.remote, &name, page, now)) {
                        asks.has_them = false;
                        crate::log(e);
                    }
                }
            }
            (Ask::Settings(start, rev), Some(a)) => {
                let mut list = a.settings.unwrap_or_default();
                list.retain(|s| is_id(&s.name));
                list.truncate(crate::contents::MOST_SETTINGS);
                list.iter_mut().for_each(tame_setting);
                asks.last = Some(Instant::now());
                lock(&line.now).settings = Some(Known { start, rev, list: Arc::new(list) });
            }
            (Ask::Games, Some(a)) => {
                let Some((start, rev, mut list)) = asks.pages.take() else { return Ok(()) };
                let page = a.games.filter(|p| p.from as usize == list.len());
                let of = page.as_ref().map_or(0, |p| p.of as usize).min(MOST_GAMES);
                let came = page.map(|p| p.list).unwrap_or_default();
                // one that isn't right is the end of the list: they are counted
                let right = came.iter().all(|g| is_id(&g.id));
                let more = !came.is_empty() && right;
                list.extend(came.into_iter().filter(|g| is_id(&g.id)).map(|g| Game { title: crate::clean(&g.title, 200), kind: crate::clean(&g.kind, 40), ..g }));
                if more && list.len() < of {
                    asks.pages = Some((start, rev, list));
                } else {
                    asks.last = Some(Instant::now());
                    list.truncate(MOST_GAMES);
                    lock(&line.now).games = Some(Known { start, rev, list: Arc::new(list) });
                }
            }
        }
        (self.wake)();
        Ok(())
    }
}

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 200 && !s.chars().any(char::is_control)
}

/// What a station says a setting is and can be, made safe to show.
fn tame_setting(s: &mut Setting) {
    let mut longest = 200;
    match &mut s.takes {
        Takes::OneOf(all) => {
            all.truncate(200);
            all.iter_mut().for_each(|c| *c = crate::clean(c, 200));
        }
        Takes::Text { longest: l } => {
            *l = (*l).min(4000);
            longest = *l as usize;
        }
        _ => {}
    }
    if let Value::Text(t) = &mut s.value {
        *t = crate::clean(t, longest);
    }
}

/// Something for the second connection to a station.
enum Ask {
    Change(ChangeOrder),
    Parts,
    /// The start and number of the station's lists when this was asked: a change since then is another number.
    Settings(String, u32),
    Games,
    /// What happened after this number, in this numbering.
    /// `true`: only so that the station knows that they are here.
    Events(String, u64, bool),
    /// Files it wants and that aren't here.
    NotHere(Vec<(String, Why)>),
    /// Who has what it lacks.
    Near(Introduced, Moment),
}

/// What was asked there last.
#[derive(Default)]
struct Asks {
    /// The games that have come of a list, and its start and number.
    pages: Option<(String, u32, Vec<Game>)>,
    last: Option<Instant>,
    parts: Option<Instant>,
    /// Some of its log came, and it doesn't know yet that it is on this disk.
    has_them: bool,
}
impl Asks {
    fn next(&mut self, n: &Now, log: &Journal) -> Option<Ask> {
        self.of_contents(n).or_else(|| {
            let e = n.status.as_ref()?.0.events.as_ref()?;
            let has = std::mem::take(&mut self.has_them).then(|| log.has(&n.kept.key)).flatten();
            log.wants(&n.kept.key, e).map(|(era, after)| Ask::Events(era, after, false)).or(has.map(|(era, n)| Ask::Events(era, n, true)))
        })
    }

    fn of_contents(&mut self, n: &Now) -> Option<Ask> {
        // a change that was given before and has no answer is given again as it was: the station does it once
        if let Some(c) = n.changes.front() {
            return Some(Ask::Change(c.clone()));
        }
        if !n.not_here.is_empty() {
            return Some(Ask::NotHere(n.not_here.clone()));
        }
        if let Some(s) = n.status.as_ref().filter(|s| n.near_told.is_none() && s.0.near.is_some()) {
            return Some(Ask::Near(n.near.clone(), s.0.now.clone()));
        }
        // a station that changes all the time is asked now and then
        let again = |t: Option<Instant>| t.is_none_or(|t| t.elapsed() > ASK_EVERY);
        if n.asks_parts() && (n.parts.is_none() || again(self.parts)) {
            return Some(Ask::Parts);
        }
        let s = n.status.as_ref().map(|s| &s.0).filter(|s| s.contents.as_ref().is_some_and(|c| c.version == crate::CONTENTS))?;
        let rev = s.contents.as_ref().map_or(0, |c| c.rev);
        if self.pages.is_none() {
            let again = again(self.last);
            if again && !n.settings.as_ref().is_some_and(|k| k.is(s)) {
                return Some(Ask::Settings(s.now.start.clone(), rev));
            }
            if !again || n.games.as_ref().is_some_and(|k| k.is(s)) {
                return None;
            }
            self.pages = Some((s.now.start.clone(), rev, vec![]));
        }
        Some(Ask::Games)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Many who announce that they wait and say nothing, all at the address of the one that does. It needs a network of its own that carries announcements.
    #[test]
    #[ignore]
    fn a_crowd_at_the_door() {
        let d = std::env::temp_dir().join(format!("pogue-arcade-crowd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let c = Console::open(&d.join("desk"), "desk", Arc::new(|| {})).unwrap();
        c.new_setup(now() + 3600, None, false).unwrap();
        let tag = setup::tag(&lock(&c.inner.joining).made[0].secret);
        let _all: Vec<_> = (0..60).map(|n| {
            let l = std::net::TcpListener::bind("[::]:0").unwrap();
            let a = crate::discover::announce(&format!("False {n}"), l.local_addr().unwrap().port(), Some(tag.clone())).unwrap();
            (l, a)
        }).collect();
        std::thread::sleep(Duration::from_secs(8));
        let keys = Keys::make().unwrap();
        let l = std::net::TcpListener::bind("[::]:0").unwrap();
        let _real = crate::discover::announce("Real", l.local_addr().unwrap().port(), Some(tag)).unwrap();
        let made = lock(&c.inner.joining).made[0].clone();
        let (desk, began) = (c.inner.keys.public, Instant::now());
        let real = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let by = Instant::now() + ANSWER;
            wire::greeted(&mut s, by).unwrap();
            let (mut c, _) = wire::answer_join(s, &keys, &setup::psk(&made.secret, &desk), &desk, "Real", by).unwrap();
            c.send(&Paired { protocol: crate::PROTOCOL, name: "Real".into() }).unwrap();
        });
        while c.stations().is_empty() {
            assert!(began.elapsed() < Duration::from_secs(120), "not added");
            std::thread::sleep(Duration::from_millis(50));
        }
        eprintln!("added after {:?}", began.elapsed());
        real.join().unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }
}
