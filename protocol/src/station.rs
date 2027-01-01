//! The station's side: what a program in arcade mode starts.
use crate::clock::{Clock, SystemClock};
use crate::events::{Events, What};
use crate::keeper::{Effect, Keeper};
pub use crate::keeper::How;
use crate::keys::{as_hex, Keys, Public};
use crate::message::*;
use crate::contents::{Holder, Holding};
use crate::cupboard::Cupboard;
pub use crate::cupboard::{Came, CameFile, Here, KeptNow, NotKept, Saved};
use crate::files::{Asked, Keep, Keeping};
use crate::logins::Logins;
pub use crate::logins::Resumed;
use crate::near::{self, Near};
use crate::reports::Shelf;
use crate::setup::{self, Given, Setup};
use crate::update::{Updater, Updating};
use crate::{lock, store, wire};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// What the program does. The calls come one after another from a thread of their own, never two at once. The time goes on being
/// counted while one runs, but a lock waits behind it, so `warn` and `message` never wait for the visitor, and `begin`, `end` and
/// `unlock` take no longer than they must. None may lock again by itself or keep time: that is done here.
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
    /// Who plays; None without a session. Asked for often, from other threads: it answers at once.
    fn player(&self) -> Option<Player> {
        None
    }
    /// Gives the player another name, an empty one being the station's own: what it became. For a session that begins with a name
    /// it comes after `begin` and before `unlock`. `fixed`: the visitor can't change it.
    fn rename(&self, _name: &str, _fixed: bool) -> Result<String, String> {
        Err("players have no names here".into())
    }
    /// A desk gave this station another name, which is in use already: for the program to keep. From any thread.
    fn named(&self, _name: &str) {}
    /// A desk gave this station the code that opens its owner's menu. From any thread; never to be logged.
    fn code(&self, _code: &str) -> Result<(), String> {
        Err("codes aren't taken".into())
    }
    /// Whether this program makes sessions ready with `prepare`. If not, their time runs at once.
    fn prepares(&self) -> bool {
        false
    }
    /// Begins to make a session ready, behind the locked screen, and returns: [`Arcade::session_ready`] says when it is done, and only
    /// then does its time run and `unlock` come. It comes after `begin` and after a name from the desk. `end` or another `prepare`
    /// for the session may come in the middle.
    fn prepare(&self, _session: &str, _how: How) {}
    /// Begins to bring the games up to date that need it, and returns. What was tried and failed is tried again.
    fn get_games_ready(&self) {}
    /// The games that run now, locked or not. None: this program can't close one alone.
    fn running(&self) -> Option<Vec<Running>> {
        None
    }
    /// End this game, or all for an empty id: ask it, and use force after a few seconds. Returns at once, and `events::keep` hears
    /// how it went. Whatever window hangs, this has to work.
    fn close_game(&self, _id: &str, _by: &str) {}
    /// How that is getting on; None when this program doesn't do it. Asked for often, from other threads: it answers at once.
    fn games_ready(&self) -> Option<GamesReady> {
        None
    }
    /// Whether this program puts customers' saves in their places, which it is told of in `prepare`: [`Arcade::customer`]. It needs
    /// `prepares` too.
    fn customers(&self) -> bool {
        false
    }
    /// The visitor of this session has become a customer: keep what there is of their saves and of what they chose, with
    /// [`Arcade::keep_saves`] and [`Arcade::keep_settings`].
    fn collect(&self, _session: &str) {}
    /// Whoever plays is away for a while: cover everything until `unlock`, and let the games go on.
    fn away(&self) {
        self.lock(State::Locked);
    }
    /// Whether this program lets visitors log in with an account or a code: [`Arcade::logins`]. It needs `customers` too.
    fn accounts(&self) -> bool {
        false
    }
    /// How long ago somebody last touched a controller, the keyboard, the mouse or the screen. None: this program doesn't know, and
    /// no session ends because nobody is there. Asked for often, from other threads: it answers at once.
    fn untouched(&self) -> Option<Duration> {
        None
    }
    /// Nobody has touched anything for long: the session ends in so many seconds, unless somebody does. 0: somebody has.
    fn idle(&self, _secs: u64) {}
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
    /// What takes updates from a desk; None: none are taken.
    pub updates: Option<Updating>,
    /// What takes games and settings from a desk; None: none are taken.
    pub contents: Option<Holding>,
    /// What takes the files that games run on from a desk; None: none are taken.
    pub files: Option<Keeping>,
    /// What its desk can fetch from here; None: nothing.
    pub gives: Option<crate::pull::Giving>,
    /// What shares shaders with the other stations of a desk; None: nothing does.
    pub shaders: Option<crate::shaders::Shading>,
    /// Whether the owner's menu has a code. Asked for often: it answers at once.
    pub has_code: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// After how many minutes with its time over a session is closed, as the owner set it; 0: never. Asked for often: it answers at
    /// once. None: sessions stay open.
    pub close_after: Option<Arc<dyn Fn() -> u32 + Send + Sync>>,
}

impl Options {
    pub fn new(dir: PathBuf, name: &str, version: &str) -> Options {
        Options { dir, name: name.into(), version: version.into(), port: crate::PORT, announce: true, clock: Arc::new(SystemClock::default()), updates: None, contents: None, files: None, gives: None, shaders: None, has_code: None, close_after: None }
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
    /// Where it was last.
    #[serde(default)]
    pub addr: Option<IpAddr>,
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
/// Wrong codes from one address, and from all together.
const TRIES_EACH: u32 = 3;
const TRIES: u32 = 300;
const CODES: u32 = 10u32.pow(crate::CODE_DIGITS as u32);
const FIRST_PAUSE_MS: u64 = 30_000;
const LONGEST_PAUSE_MS: u64 = 600_000;
const MOST_OWNERS: usize = 32;

/// The longest time in minutes after which a session is closed.
pub const MOST_CLOSE_AFTER: u32 = 240;

/// A connection has to have proved itself in this time.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// A paired app that says nothing for this long is gone.
const IDLE: Duration = Duration::from_secs(20);
/// How often is written down that somebody plays.
const ALIVE_EVERY: Duration = Duration::from_secs(15);
const MOST_STRANGERS: usize = 24;
const MOST_STRANGERS_EACH: usize = 4;
/// For commands, an update, games, files, reports, saves, accounts, shaders and what the desk fetches, and some that are ending.
const MOST_PER_OWNER: usize = 16;
/// New connections from one address in ten seconds.
const MOST_NEW: u32 = 40;
/// At most so many requests a second from one app.
const SHORTEST_GAP: Duration = Duration::from_millis(20);

struct Shown {
    code: String,
    since: u64,
    tries: u32,
    by: HashMap<IpAddr, u32>,
}

#[derive(Default)]
struct PairState {
    code: Option<Shown>,
    pauses: u32,
    until: u64,
}

struct Conn {
    id: u64,
    ip: IpAddr,
    owner: Option<Public>,
    stream: TcpStream,
    /// When it last asked for something: [`since`].
    heard: Arc<AtomicU64>,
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
    /// [`Moment::start`] of this run.
    start: String,
    updater: Option<Updater>,
    contents: Option<Holder>,
    files: Option<Keep>,
    giver: Option<crate::pull::Giver>,
    lender: Option<crate::shaders::Lender>,
    near: Near,
    has_code: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// What is being installed: nothing, an update, or games. Never two at once.
    installs: AtomicU8,
    /// The desk this station waits for, until that has spoken to it as its own.
    setup: Mutex<Option<Given>>,
    announce: bool,
    announced: Mutex<Option<crate::discover::Announced>>,
    reports: Shelf,
    cupboard: Option<Cupboard>,
    logins: Option<Logins>,
    events: Events,
    notes: Mutex<mpsc::Sender<Note>>,
    /// Held while the reports are read: a disk that hangs keeps one connection waiting, and no more.
    reading: Mutex<()>,
    /// The desks for which something is being done that may take long: one thing at a time for each.
    long: Mutex<HashSet<Public>>,
    /// How many there are, as was last seen: the status never waits for the disk.
    waiting: AtomicU32,
    pair: Mutex<PairState>,
    conns: Mutex<Conns>,
    todo: Mutex<mpsc::Sender<Effect>>,
    /// How many of those aren't done yet.
    undone: Arc<AtomicUsize>,
    station: Arc<dyn Station>,
    stop: AtomicBool,
    port: AtomicU16,
    trouble: Mutex<Option<String>>,
    /// Held for as long as any thread here may write in the folder.
    _alone: std::fs::File,
}

/// For the log. It is written on a thread of its own: no lock waits for the disk.
enum Note {
    /// The station closes.
    Stop,
    Told { session: String, what: What },
    Session(Turn, String, mpsc::Sender<()>),
}
/// Where a session is.
#[derive(Clone, Copy)]
enum Turn {
    Begins,
    IsEnding,
    HasEnded,
}

/// A connection's place, given back whatever happens to its thread.
struct Place(Arc<Shared>, u64);
impl Drop for Place {
    fn drop(&mut self) {
        lock(&self.0.conns).open.retain(|c| c.id != self.1);
    }
}

/// Milliseconds since this was first asked.
fn since() -> u64 {
    static BEGAN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    BEGAN.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Addresses that one computer can have as many of as it likes count as one.
fn network(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(a) => IpAddr::V6(Ipv6Addr::from_bits(a.to_bits() & !(u64::MAX as u128))),
        a => a,
    }
}

/// One that is just ending is waited for.
pub(crate) const PATIENCE: Duration = Duration::from_secs(8);

/// One program only for each folder.
pub(crate) fn alone(dir: &Path, patience: Duration) -> Result<std::fs::File, String> {
    let f = std::fs::File::create(dir.join("lock")).map_err(|e| format!("{}: {e}", dir.display()))?;
    let end = Instant::now() + patience;
    while let Err(e) = rustix::fs::flock(&f, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        if Instant::now() > end {
            return Err(format!("{}: used by another program ({e})", dir.display()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(f)
}

/// The built-in addresses of this computer's network cards.
fn cards() -> Vec<String> {
    let line = |p: PathBuf| std::fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default();
    let all = std::fs::read_dir("/sys/class/net").into_iter().flatten().flatten().map(|d| d.path());
    all.filter(|p| p.join("device").exists() && line(p.join("addr_assign_type")) == "0").map(|p| line(p.join("address"))).filter(|a| !a.is_empty()).collect()
}

/// A disk copied to another computer: two stations with one key would be taken for each other, so the copy starts anew.
fn begin_anew_on_a_copy(dir: &Path, cards: &[String]) -> Result<(), String> {
    let file = dir.join("computer.json");
    let before = store::read_json::<Vec<String>>(&file).ok().flatten().unwrap_or_default();
    if cards.is_empty() || before == cards {
        return Ok(());
    }
    if !before.is_empty() && !before.iter().any(|b| cards.contains(b)) {
        crate::log("this is a copy from another computer: it has to be paired again");
        for f in ["station.key", "owners.json", "session.json", "events/log", "events/kept.json", "events/now.json"] {
            match std::fs::remove_file(dir.join(f)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", dir.join(f).display())),
                _ => {}
            }
        }
        // the other computer's
        let _ = std::fs::remove_dir_all(dir.join("reports"));
        let _ = std::fs::remove_dir_all(dir.join("saves"));
    }
    store::write_json(&file, &cards)
}

/// What `Shared::installs` can be.
const NOTHING: u8 = 0;
const UPDATE: u8 = 1;
const GAMES: u8 = 2;

/// Waits until somebody connects, for a moment only: the station may be closed meanwhile.
fn knock(l: &TcpListener) {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    if poll(&mut [PollFd::new(l, PollFlags::IN)], Some(&Timespec { tv_sec: 0, tv_nsec: 100_000_000 })).is_err() {
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Runs a call of the program's, which may have a fault: whatever happens in it, the station still locks.
fn guarded(f: impl FnOnce()) -> bool {
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_ok();
    if !ok {
        crate::log("a call to the program panicked");
    }
    ok
}

/// A station that is listening. Dropping it stops that; the session is kept, and the log is written to the end.
pub struct Arcade {
    shared: Arc<Shared>,
    /// Ends when the log is written.
    log: Mutex<mpsc::Receiver<()>>,
}

fn thread(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(f).map(|_| ())
}

impl Arcade {
    /// Only what is on this computer can fail here. A port that is taken is tried again until it is free: the time is kept
    /// meanwhile.
    pub fn start(o: Options, station: Arc<dyn Station>) -> Result<Arcade, String> {
        store::folder(&o.dir)?;
        let alone = alone(&o.dir, PATIENCE)?;
        begin_anew_on_a_copy(&o.dir, &cards())?;
        let keys = Keys::load(&o.dir.join("station.key"))?;
        let owners_file = o.dir.join("owners.json");
        let owners = store::read_json::<Vec<Owner>>(&owners_file)?.unwrap_or_default();
        let (mut keeper, first) = Keeper::open(o.dir.join("session.json"), &*o.clock, station.prepares());
        // without it the station still takes visitors
        let cupboard = (station.customers() && station.prepares()).then(|| Cupboard::open(o.dir.join("saves")).map_err(|e| crate::log(format_args!("no customers are taken: {e}"))).ok()).flatten();
        keeper.customers = cupboard.is_some();
        // without it the station still keeps its time
        let updater = o.updates.and_then(|u| {
            Updater::open(u, |k| owners.iter().any(|o| o.key == *k)).map_err(|e| crate::log(format_args!("no updates are taken: {e}"))).ok()
        });
        let events = Events::new(&o.dir);
        events.was_cut_off().unwrap_or_else(crate::log);
        let (notes, noted) = mpsc::channel();
        let tx = Mutex::new(notes.clone());
        let tell = Box::new(move |what| {
            let _ = lock(&tx).send(Note::Told { session: String::new(), what });
        });
        let contents = o.contents.and_then(|h| {
            Holder::open(h, tell, |k| owners.iter().any(|o| o.key == *k)).map_err(|e| crate::log(format_args!("no games are taken: {e}"))).ok()
        });
        let files = o.files.and_then(|k| Keep::open(k).map_err(|e| crate::log(format_args!("no files are taken: {e}"))).ok());
        let lender = o.shaders.and_then(|x| crate::shaders::Lender::open(x).map_err(|e| crate::log(format_args!("no shaders are shared: {e}"))).ok());
        let giver = o.gives.and_then(|g| crate::pull::Giver::open(g).map_err(|e| crate::log(format_args!("nothing is given: {e}"))).ok());
        let mut setup = setup::kept(&o.dir);
        if setup.as_ref().is_some_and(|s| !owners.is_empty() && !owners.iter().any(|o| o.key == s.desk)) {
            setup = None;
            let _ = std::fs::remove_file(o.dir.join(setup::FILE));
        }
        let (tx, rx) = mpsc::channel();
        let undone = Arc::new(AtomicUsize::new(0));
        let shared = Arc::new(Shared {
            clock: o.clock,
            keys,
            owners_file,
            version: o.version,
            name: Mutex::new(crate::clean_name(&o.name)),
            owners: Mutex::new(owners),
            start: keeper.status(0, "", "", None).now.start,
            keeper: Mutex::new(keeper),
            updater,
            contents,
            files,
            giver,
            near: Near::default(),
            lender,
            has_code: o.has_code,
            installs: AtomicU8::new(NOTHING),
            setup: Mutex::new(setup),
            announce: o.announce,
            announced: Mutex::new(None),
            reports: Shelf::new(&o.dir),
            logins: (cupboard.is_some() && station.accounts()).then(Logins::default),
            cupboard,
            events,
            notes: Mutex::new(notes),
            reading: Mutex::new(()),
            long: Mutex::default(),
            waiting: AtomicU32::new(0),
            pair: Mutex::default(),
            conns: Mutex::default(),
            todo: Mutex::new(tx),
            undone: undone.clone(),
            station: station.clone(),
            stop: AtomicBool::new(false),
            port: AtomicU16::new(o.port),
            trouble: Mutex::new(None),
            _alone: alone,
        });
        let s = shared.clone();
        let (writes, log) = mpsc::channel::<()>();
        thread("arcade-log", move || {
            let _writes = writes;
            let mut alive: Option<Instant> = None;
            loop {
                let ends = s.stop.load(Ordering::SeqCst);
                let mut next = noted.recv_timeout(Duration::from_millis(if ends { 20 } else { 300 })).ok();
                while let Some(n) = next {
                    let done = match n {
                        Note::Stop => Ok(()),
                        Note::Told { session, what } => s.events.add(&session, &what),
                        Note::Session(turn, id, done) => {
                            let r = match turn {
                                Turn::Begins => s.events.begins(&id),
                                Turn::IsEnding => s.events.is_ending(&id),
                                Turn::HasEnded => s.events.has_ended(),
                            };
                            let _ = done.send(());
                            r
                        }
                    };
                    if let Err(e) = done {
                        crate::log(format_args!("not in the log: {e}"));
                    }
                    next = noted.try_recv().ok();
                }
                let plays = Some(lock(&s.keeper).playing()).flatten().filter(|_| !ends);
                if plays.is_none() && alive.take().is_some() {
                    s.events.alive(None);
                } else if plays.is_some() && alive.is_none_or(|a| a.elapsed() > ALIVE_EVERY) {
                    s.events.alive(plays.as_deref());
                    alive = Some(Instant::now());
                }
                // what was told before that is written
                if ends {
                    return;
                }
                s.events.look();
            }
        }).map_err(|e| e.to_string())?;
        let me = Arc::downgrade(&shared);
        thread("arcade-do", move || {
            let turn = |t, id: &str| {
                if let Some(s) = me.upgrade() {
                    s.turn(t, id);
                }
            };
            for e in rx {
                let _done = Undone(&undone);
                let ok = guarded(|| match e {
                    Effect::Begin { session, fresh } => {
                        turn(Turn::Begins, &session);
                        station.begin(&session, fresh)
                    }
                    Effect::End { session } => {
                        turn(Turn::IsEnding, &session);
                        // also when it has a fault
                        let done = guarded(|| station.end(&session));
                        if let Some(s) = me.upgrade() {
                            s.cupboard.iter().for_each(|c| c.ended(&session));
                            if done {
                                lock(&s.keeper).ended(&session, s.clock.now());
                            }
                        }
                        turn(Turn::HasEnded, &session);
                    }
                    Effect::Rename { name, fixed } => {
                        if let Err(e) = station.rename(&name, fixed) {
                            crate::log(format_args!("the player wasn't renamed: {e}"));
                        }
                    }
                    Effect::Lock(why) => station.lock(why),
                    Effect::Unlock => station.unlock(),
                    Effect::Away => station.away(),
                    Effect::Idle(secs) => station.idle(secs),
                    Effect::Warn(m) => station.warn(m),
                    Effect::Message(t) => station.message(&t),
                    Effect::GetGamesReady => station.get_games_ready(),
                    Effect::CloseGame { game, by } => station.close_game(&game, &by),
                    Effect::Customer { session, who, new } => if let Some(s) = me.upgrade() {
                        let r = s.cupboard.as_ref().map_or(Err("no customers are taken".into()), |c| c.begin(&session, &who, new));
                        if let Err(e) = r {
                            crate::log(format_args!("a customer's saves can't be kept: {e}"));
                            lock(&s.keeper).how_far(&session, Preparing { failed: Some(NotReady::Failed), ..Preparing::default() });
                        }
                    },
                    Effect::WithoutSaves { session } => if let Some(s) = me.upgrade() {
                        s.cupboard.iter().for_each(|c| c.without(&session));
                    },
                    Effect::Collect { session } => station.collect(&session),
                    Effect::Prepare { session, how } => {
                        if !guarded(|| station.prepare(&session, how)) {
                            if let Some(s) = me.upgrade() {
                                lock(&s.keeper).how_far(&session, Preparing { failed: Some(NotReady::Failed), ..Preparing::default() });
                            }
                        }
                    }
                });
                if ok {
                    continue;
                }
                // it may have stopped half way: covered again, unless the visitor is to play
                let state = me.upgrade().map(|s| lock(&s.keeper).state());
                if let Some(why) = state.filter(|s| *s != State::Playing) {
                    guarded(|| station.lock(why));
                }
            }
        }).map_err(|e| e.to_string())?;
        shared.todo(&mut lock(&shared.keeper), first);
        let (s, close_after) = (shared.clone(), o.close_after);
        thread("arcade-time", move || {
            let mut after = None;
            while !s.stop.load(Ordering::SeqCst) {
                if let Some(f) = &close_after {
                    // with a fault in it, what it said last
                    guarded(|| after = Some(u64::from(f().min(MOST_CLOSE_AFTER)) * 60_000));
                }
                let mut untouched = None;
                if s.logins.is_some() {
                    guarded(|| untouched = s.station.untouched().map(|t| t.as_millis() as u64));
                }
                {
                    let mut k = lock(&s.keeper);
                    k.close_after_ms = after;
                    k.untouched(untouched, s.clock.now());
                    let todo = k.tick(s.clock.now());
                    s.todo(&mut k, todo);
                }
                if let Some((session, far)) = s.cupboard.as_ref().and_then(|c| c.how_far()) {
                    let mut k = lock(&s.keeper);
                    if k.waits_for_saves() == Some(&session) {
                        k.how_far(&session, far);
                        s.todo(&mut k, vec![]);
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }).map_err(|e| e.to_string())?;
        if shared.updater.is_some() {
            let s = shared.clone();
            thread("arcade-update", move || {
                let ends = || s.stop.load(Ordering::SeqCst);
                while let Some(u) = s.updater.as_ref().filter(|_| !ends()) {
                    u.work(|k| s.is_owner(k), || s.hold(), || s.release(), ends);
                    std::thread::sleep(Duration::from_millis(300));
                }
            }).map_err(|e| e.to_string())?;
        }
        if shared.contents.is_some() {
            let s = shared.clone();
            thread("arcade-receive", move || {
                let ends = || s.stop.load(Ordering::SeqCst);
                while let Some(h) = s.contents.as_ref().filter(|_| !ends()) {
                    h.receive(ends);
                    std::thread::sleep(Duration::from_millis(200));
                }
            }).map_err(|e| e.to_string())?;
            let s = shared.clone();
            thread("arcade-games", move || {
                while let Some(h) = s.contents.as_ref().filter(|_| !s.stop.load(Ordering::SeqCst)) {
                    h.work(|| !s.update_waits() && s.claim(GAMES) && (s.is_free() || s.unclaim()), || { s.unclaim(); }, || s.is_free());
                    std::thread::sleep(Duration::from_millis(300));
                }
            }).map_err(|e| e.to_string())?;
        }
        if shared.files.is_some() {
            let s = shared.clone();
            thread("arcade-files", move || {
                let ends = || s.stop.load(Ordering::SeqCst);
                while let Some(k) = s.files.as_ref().filter(|_| !ends()) {
                    k.work(ends);
                    std::thread::sleep(Duration::from_millis(100));
                }
            }).map_err(|e| e.to_string())?;
        }
        if shared.giver.is_some() {
            let s = shared.clone();
            thread("arcade-give", move || {
                let ends = || s.stop.load(Ordering::SeqCst);
                while let Some(g) = s.giver.as_ref().filter(|_| !ends()) {
                    g.work(&|| ends() || s.is_quiet(), &|| !s.update_waits() && s.claim(GAMES) && (s.is_free() || s.unclaim()), &|| { s.unclaim(); }, &|| s.is_free());
                    std::thread::sleep(Duration::from_millis(200));
                }
            }).map_err(|e| e.to_string())?;
        }
        if shared.lender.is_some() {
            let s = shared.clone();
            thread("arcade-shaders", move || {
                while let Some(l) = s.lender.as_ref().filter(|_| !s.stop.load(Ordering::SeqCst)) {
                    let wait = if s.is_quiet() { Duration::from_secs(1) } else { l.work(&|k| lock(&s.owners).iter().any(|o| crate::hex(&o.key) == k)) };
                    let until = Instant::now() + wait;
                    while Instant::now() < until && !s.stop.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }).map_err(|e| e.to_string())?;
        }
        if shared.files.is_some() || shared.contents.is_some() {
            let s = shared.clone();
            thread("arcade-near", move || {
                while !s.stop.load(Ordering::SeqCst) {
                    near::look(&s);
                    std::thread::sleep(Duration::from_millis(300));
                }
            }).map_err(|e| e.to_string())?;
        }
        let (s, folder) = (shared.clone(), o.dir.join("reports"));
        thread("arcade-reports", move || {
            // read when something in the folder changed, and now and then all the same: two changes can have one time
            let (mut was, mut read) = (None, None::<Instant>);
            while !s.stop.load(Ordering::SeqCst) {
                let is = std::fs::metadata(&folder).and_then(|m| m.modified()).ok();
                if is != was || read.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
                    s.waiting.store(s.reports.names().len() as u32, Ordering::SeqCst);
                    (was, read) = (is, Some(Instant::now()));
                }
                for _ in 0..4 {
                    if !s.stop.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
            }
        }).map_err(|e| e.to_string())?;
        let listener = shared.listen();
        let s = shared.clone();
        thread("arcade-listen", move || s.accept(listener)).map_err(|e| e.to_string())?;
        shared.announce();
        Ok(Arcade { shared, log: Mutex::new(log) })
    }

    pub fn status(&self) -> Status {
        self.shared.status()
    }

    /// How an update from a desk is getting on, for the station's own screen.
    pub fn update(&self) -> Option<UpdateStatus> {
        self.shared.updater.as_ref().map(|u| u.status())
    }

    /// How games from a desk are getting on, for the station's own screen.
    pub fn contents(&self) -> Option<ContentsStatus> {
        self.shared.contents_status()
    }
    /// How the files from a desk are getting on, for the station's own screen.
    pub fn files(&self) -> Option<FilesStatus> {
        self.shared.files.as_ref().map(|k| k.status())
    }
    /// Asks the desk for a file that is needed now, by its SHA-256: it comes before all others, and the program is given it with
    /// [`crate::files::Files::take`]. To be asked again now and then while somebody waits for it. False when there is no desk
    /// that could have it, or too much was asked for already.
    pub fn ask_file(&self, sha256: &str) -> bool {
        !lock(&self.shared.owners).is_empty() && self.shared.files.as_ref().is_some_and(|k| k.ask(sha256))
    }
    /// How a file is that was asked for.
    pub fn asked_file(&self, sha256: &str) -> Asked {
        self.shared.files.as_ref().map_or(Asked::No, |k| k.asked(sha256))
    }
    /// What the games here made of their shaders, and what they are lent. None: nothing is shared.
    pub fn shaders(&self) -> Option<&crate::shaders::Shades> {
        self.shared.lender.as_ref().map(|l| &l.shades)
    }
    /// Games, settings or what games run on were changed at the station: the desk asks for them again.
    pub fn changed(&self) {
        self.shared.lender.iter().for_each(|l| l.look_again());
        if let Some(h) = &self.shared.contents {
            h.changed();
        }
    }

    /// The desk this station waits for since it was given a setup file; None once it has been added there.
    pub fn waiting(&self) -> Option<Setup> {
        let s = lock(&self.shared.setup).as_ref().map(|s| (s.desk, s.shown()));
        s.filter(|s| !self.shared.is_owner(&s.0)).map(|s| s.1)
    }

    /// The same commands, from the station itself: for its owner, behind the code.
    pub fn command(&self, what: &Command) -> Result<(), Refusal> {
        let mut k = lock(&self.shared.keeper);
        let (refused, todo) = k.local(what, self.shared.clock.now());
        self.shared.todo(&mut k, todo);
        refused.map_or(Ok(()), Err)
    }

    /// The session is ready: its time begins to run now, and `unlock` comes. For a session that is over already it does nothing.
    pub fn session_ready(&self, session: &str) {
        let mut k = lock(&self.shared.keeper);
        let todo = k.ready(session, self.shared.clock.now());
        self.shared.todo(&mut k, todo);
    }
    /// How far a session is that is being made ready, or that it can't be: then the owner decides.
    pub fn preparing(&self, session: &str, far: Preparing) {
        let mut k = lock(&self.shared.keeper);
        k.how_far(session, far);
        self.shared.todo(&mut k, vec![]);
    }

    /// The customer whose session this is, with what came of theirs; None for a visitor.
    pub fn customer(&self, session: &str) -> Option<Here> {
        self.shared.cupboard.as_ref()?.here(session)
    }
    /// Keeps the saves of a game, which is everything in the folder `root`, for the desk to fetch: when this returns the folder isn't
    /// needed any more. Of a customer only, also while `end` runs. What hasn't changed costs little.
    pub fn keep_saves(&self, session: &str, saved: &Saved, root: &Path) -> Result<KeptNow, NotKept> {
        self.shared.cupboard.as_ref().map_or(Err(NotKept::Visitor), |c| c.keep(session, saved, root))
    }
    /// The same with everything that the customer chose: whether it changed.
    pub fn keep_settings(&self, session: &str, settings: &std::collections::BTreeMap<String, Value>) -> Result<bool, NotKept> {
        self.shared.cupboard.as_ref().map_or(Err(NotKept::Visitor), |c| c.keep_settings(session, settings))
    }

    /// What visitors can do by themselves, and whether the desk that says so is there; None when no desk has said anything yet.
    pub fn logins(&self) -> Option<(Rules, bool)> {
        self.shared.logins.as_ref()?.now()
    }
    /// Asks the desk for something, instead of what was asked before: [`Arcade::said`] has its answer. For a session that begins
    /// `begin` and the rest come as for any other.
    pub fn ask_desk(&self, what: Wish) -> Option<String> {
        let l = self.shared.logins.as_ref()?;
        let session = lock(&self.shared.keeper).session().unwrap_or_default();
        Some(l.ask(what, session))
    }
    /// What the desk says to that; None while there is no answer. It comes in the end, whatever happens.
    pub fn said(&self, id: &str) -> Option<Said> {
        self.shared.logins.as_ref().map_or(Some(Said::Failed), |l| l.said(id))
    }
    /// The visitor doesn't wait for it any more.
    pub fn ask_no_more(&self) {
        self.shared.logins.iter().for_each(|l| l.drop_wish());
    }
    /// The account or code that the session runs on, as its visitor is to see it, and how its time is used; None for any other.
    pub fn account(&self) -> Option<(crate::message::Shown, Using)> {
        let k = lock(&self.shared.keeper);
        k.shown().zip(k.accounts(self.shared.clock.now()).0)
    }
    /// The visitor is done.
    pub fn log_off(&self) -> Result<(), Refusal> {
        self.command(&Command::LogOff)
    }
    /// The visitor is away for a while.
    pub fn pause(&self) -> Result<(), Refusal> {
        self.command(&Command::Pause)
    }
    /// They are back, and typed their PIN or code. Takes a moment.
    pub fn resume(&self, typed: &str) -> Resumed {
        let Some(l) = &self.shared.logins else { return Resumed::LogIn };
        if self.account().is_none_or(|a| !a.1.paused) {
            return Resumed::LogIn;
        }
        match l.is_theirs(typed) {
            Resumed::Yes if self.command(&Command::Unlock).is_ok() => Resumed::Yes,
            Resumed::Yes => Resumed::LogIn,
            no => no,
        }
    }

    pub fn name(&self) -> String {
        lock(&self.shared.name).clone()
    }
    pub fn set_name(&self, name: &str) {
        self.shared.set_name(name);
    }
    pub fn port(&self) -> u16 {
        self.shared.port.load(Ordering::SeqCst)
    }
    /// Why it isn't listening, in English, for the log.
    pub fn trouble(&self) -> Option<String> {
        lock(&self.shared.trouble).clone()
    }

    /// Begins pairing with a new code, which is good for one app, five minutes and three tries from one address.
    pub fn start_pairing(&self) -> Pairing {
        let mut p = lock(&self.shared.pair);
        let now = self.shared.clock.now();
        if now >= p.until {
            // rejection keeps every code as likely as any other
            let n = loop {
                let r = u32::from_le_bytes(crate::random::<4>());
                if r < u32::MAX - u32::MAX % CODES {
                    break r % CODES;
                }
            };
            p.code = Some(Shown { code: format!("{n:0w$}", w = crate::CODE_DIGITS), since: now, tries: TRIES, by: HashMap::new() });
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
        if p.code.as_ref().is_some_and(|c| now - c.since >= CODE_LASTS_MS) {
            p.code = None;
        }
        match &p.code {
            Some(c) => Pairing::Code { code: c.code.clone(), secs_left: (c.since + CODE_LASTS_MS - now).div_ceil(1000) },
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
        self.shared.end_setup(|s| s.desk == *key);
        // a command of its that is being carried out is done after this, and there is none later
        drop(lock(&self.shared.keeper));
        for c in lock(&self.shared.conns).open.iter().filter(|c| c.owner == Some(*key)) {
            let _ = c.stream.shutdown(Shutdown::Both);
        }
        if self.shared.updater.is_some() || self.shared.contents.is_some() || self.shared.files.is_some() || self.shared.cupboard.is_some() {
            // a disk that hangs doesn't keep the owner waiting
            let (s, key, (tx, rx)) = (self.shared.clone(), *key, mpsc::channel());
            let _ = thread("arcade-forget", move || {
                s.forget_work_of(&key);
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(Duration::from_secs(1));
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
        let _ = lock(&self.shared.notes).send(Note::Stop);
        // a disk that hangs holds nobody up for long
        let _ = lock(&self.log).recv_timeout(Duration::from_secs(2));
    }
}

struct Long<'a>(&'a Shared, Public);
impl Drop for Long<'_> {
    fn drop(&mut self) {
        lock(&self.0.long).remove(&self.1);
    }
}

/// One effect that is done, however that ended.
struct Undone<'a>(&'a AtomicUsize);
impl Drop for Undone<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl near::Around for Shared {
    fn near(&self) -> &Near {
        &self.near
    }
    fn keys(&self) -> &Keys {
        &self.keys
    }
    fn keeps(&self) -> Vec<&Keep> {
        self.files.iter().chain(self.contents.iter().map(|h| &h.pieces)).collect()
    }
    fn quiet(&self) -> bool {
        lock(&self.keeper).state() == State::Playing
    }
    fn ends(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

impl Shared {
    /// Keeps sessions from beginning, if there is none and the last one is really over: its games closed and its saves destroyed.
    fn hold(&self) -> bool {
        self.claim(UPDATE) && {
            let mut k = lock(&self.keeper);
            self.undone.load(Ordering::SeqCst) == 0 && k.hold()
        } || self.unclaim_if(UPDATE)
    }
    fn release(&self) {
        lock(&self.keeper).release();
        self.unclaim_if(UPDATE);
    }

    /// Whether nothing else is being installed, and nothing else is until `unclaim`.
    fn claim(&self, what: u8) -> bool {
        self.installs.compare_exchange(NOTHING, what, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }
    /// Always false, for the end of a condition.
    fn unclaim_if(&self, what: u8) -> bool {
        let _ = self.installs.compare_exchange(what, NOTHING, Ordering::SeqCst, Ordering::SeqCst);
        false
    }
    fn unclaim(&self) -> bool {
        self.unclaim_if(GAMES)
    }

    /// Somebody plays, or is about to: nothing is read from the disk or sent for the desk.
    fn is_quiet(&self) -> bool {
        matches!(lock(&self.keeper).state(), State::Playing | State::Preparing)
    }

    /// Updates go first.
    fn update_waits(&self) -> bool {
        self.updater.as_ref().is_some_and(|u| matches!(u.status().step, Step::Checking | Step::Waiting | Step::Installing))
    }

    /// Nobody is here, and the last session is really over.
    fn is_free(&self) -> bool {
        let free = {
            let k = lock(&self.keeper);
            k.is_free() && self.undone.load(Ordering::SeqCst) == 0
        };
        free && !self.stop.load(Ordering::SeqCst)
    }

    fn announce(&self) {
        if self.announce {
            let mut a = lock(&self.announced);
            *a = None;
            let (name, port) = (lock(&self.name).clone(), self.port.load(Ordering::SeqCst));
            let tag = lock(&self.setup).as_ref().map(|s| setup::tag(&s.secret));
            *a = crate::discover::announce(&name, port, tag).map_err(|e| crate::log(format_args!("not announced: {e}"))).ok();
        }
    }

    /// Whether that changed it.
    fn set_name(&self, name: &str) -> bool {
        let name = crate::clean_name(name);
        let new = std::mem::replace(&mut *lock(&self.name), name.clone()) != name;
        if new {
            self.announce();
        }
        new
    }

    /// Stops waiting for the desk of the setup file, if `f` says so of it.
    fn end_setup(&self, f: impl Fn(&Given) -> bool) {
        {
            let mut s = lock(&self.setup);
            if !s.as_ref().is_some_and(f) {
                return;
            }
            *s = None;
            if let Some(d) = self.owners_file.parent() {
                let _ = std::fs::remove_file(d.join(setup::FILE));
            }
        }
        self.announce();
    }

    fn forget_work_of(&self, key: &Public) {
        if let Some(u) = &self.updater {
            u.forget(key);
        }
        if let Some(h) = &self.contents {
            h.forget(key);
        }
        if let Some(k) = &self.files {
            k.forget(key);
        }
        if let Some(c) = &self.cupboard {
            c.unpaired(&crate::hex(key));
        }
        if let Some(l) = &self.logins {
            l.forget(key);
        }
        self.near.forget(key);
    }

    fn contents_status(&self) -> Option<ContentsStatus> {
        let code = self.has_code.as_ref().and_then(|f| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f())).ok());
        self.contents.as_ref().map(|h| ContentsStatus { code, ..h.status() })
    }

    /// Called with the keeper's lock held, so that what is to be done stays in order.
    fn todo(&self, k: &mut Keeper, todo: Vec<Effect>) {
        if !k.told.is_empty() {
            let tx = lock(&self.notes);
            for (session, what) in k.told.drain(..) {
                let _ = tx.send(Note::Told { session, what });
            }
        }
        // whoever sees that a session is over sees too that something may come of it
        if let Some(c) = &self.cupboard {
            todo.iter().for_each(|e| if let Effect::End { session } = e { c.ends(session) });
        }
        if let Some(l) = self.logins.as_ref().filter(|_| todo.iter().any(|e| matches!(e, Effect::End { .. }))) {
            l.ended();
        }
        let tx = lock(&self.todo);
        for e in todo {
            self.undone.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(e);
        }
    }

    /// The log knows from here on whose doings the next ones are. A disk that hangs isn't waited for.
    fn turn(&self, t: Turn, session: &str) {
        let (tx, rx) = mpsc::channel();
        let _ = lock(&self.notes).send(Note::Session(t, session.into(), tx));
        let _ = rx.recv_timeout(Duration::from_secs(1));
    }

    /// The station's time, as its status says it.
    fn now(&self) -> Moment {
        Moment { start: self.start.clone(), ms: self.clock.now() }
    }

    fn status(&self) -> Status {
        let player = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.station.player())).ok().flatten().map(|p| Player { name: crate::clean(&p.name, LONGEST_PLAYER), ..p });
        let game = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.station.game())).ok().flatten().map(|g| crate::clean(&g, 120));
        let name = lock(&self.name).clone();
        let mut k = lock(&self.keeper);
        let now = self.clock.now();
        let todo = k.tick(now);
        self.todo(&mut k, todo);
        let update = self.updater.as_ref().map(|u| u.status());
        let status = k.status(now, &name, &self.version, game);
        let accounts = self.logins.as_ref().map(|l| {
            let ((rules, asks), (using, over)) = (l.status(), k.accounts(now));
            AccountsStatus { version: crate::ACCOUNTS, rules, asks, using, over }
        });
        drop(k);
        let games_ready = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.station.games_ready())).ok().flatten().map(|mut g| {
            g.failed.truncate(20);
            g.failed.iter_mut().chain(&mut g.title).for_each(|t| *t = crate::clean(t, 120));
            g
        });
        let player = player.filter(|_| status.session.is_some());
        let running = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.station.running())).ok().flatten().map(tame_running);
        let saves = self.cupboard.as_ref().map(|c| SavesStatus { version: crate::SAVES, wants: c.wants(), waiting: c.waiting() });
        Status { player, games_ready, events: self.events.now(), update, contents: self.contents_status(), files: self.files.as_ref().map(|k| k.status()), near: self.near_status(), reports: self.waiting.load(Ordering::SeqCst), saves, accounts, running, gives: self.giver.as_ref().map(|g| g.status(self.is_quiet())), shaders: self.lender.as_ref().map(|l| l.status()), ..status }
    }

    fn near_status(&self) -> Option<NearStatus> {
        let keeps = near::Around::keeps(self);
        (!keeps.is_empty()).then(|| self.near.status(&keeps))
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
                    let me = Place(self.clone(), id);
                    // without a thread for it, the place is given back at once
                    let _ = thread("arcade-talk", move || {
                        let _ = me.0.serve(s, me.1, from.ip().to_canonical());
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => knock(l),
                Err(_) => std::thread::sleep(Duration::from_millis(30)),
            }
        }
    }

    /// Room for one more that hasn't proved itself: one address can't take it all, and when all is taken any one of them goes,
    /// so that the owner's app gets through a crowd. Where a paired app was before, it has places of its own.
    fn admit(&self, s: &TcpStream, ip: IpAddr) -> Option<u64> {
        s.set_nonblocking(false).ok()?;
        let copy = s.try_clone().ok()?;
        let known: Vec<IpAddr> = lock(&self.owners).iter().filter_map(|o| o.addr).collect();
        let is_known = known.contains(&ip);
        let place = |ip: IpAddr| if known.contains(&ip) { ip } else { network(ip) };
        let mut c = lock(&self.conns);
        if c.new.len() > 2000 {
            c.new.clear();
        }
        let n = c.new.entry(place(ip)).or_insert((Instant::now(), 0));
        if n.0.elapsed() > Duration::from_secs(10) {
            *n = (Instant::now(), 0);
        }
        n.1 += 1;
        if n.1 > MOST_NEW {
            return None;
        }
        let strangers: Vec<usize> = (0..c.open.len()).filter(|i| c.open[*i].owner.is_none()).collect();
        if strangers.iter().filter(|i| place(c.open[**i].ip) == place(ip)).count() >= MOST_STRANGERS_EACH {
            return None;
        }
        let strangers: Vec<usize> = strangers.into_iter().filter(|i| !known.contains(&c.open[*i].ip)).collect();
        if !is_known && strangers.len() >= MOST_STRANGERS {
            let gone = c.open.swap_remove(strangers[u32::from_le_bytes(crate::random::<4>()) as usize % strangers.len()]);
            let _ = gone.stream.shutdown(Shutdown::Both);
        }
        c.next += 1;
        let id = c.next;
        c.open.push(Conn { id, ip, owner: None, stream: copy, heard: Arc::new(AtomicU64::new(since())) });
        Some(id)
    }

    /// The connection has proved whose it is: where it says when it asks for something. An app that lost its connections without the
    /// station knowing gets the place of the one that was silent for the longest: never of one that commands come over, which asks
    /// all the time.
    fn proved(&self, id: u64, key: Public) -> Option<Arc<AtomicU64>> {
        let mut c = lock(&self.conns);
        let theirs: Vec<usize> = (0..c.open.len()).filter(|i| c.open[*i].owner == Some(key)).collect();
        if theirs.len() >= MOST_PER_OWNER {
            let silent = theirs.into_iter().min_by_key(|i| (c.open[*i].heard.load(Ordering::Relaxed), c.open[*i].id)).expect("there are some");
            let gone = c.open.swap_remove(silent);
            let _ = gone.stream.shutdown(Shutdown::Both);
        }
        // not there any more when it had to make room
        c.open.iter_mut().find(|c| c.id == id).map(|c| {
            c.owner = Some(key);
            c.heard.store(since(), Ordering::Relaxed);
            c.heard.clone()
        })
    }

    fn is_owner(&self, key: &Public) -> bool {
        lock(&self.owners).iter().any(|o| o.key == *key)
    }

    /// Keeps where a paired app is.
    fn seen(&self, key: &Public, ip: IpAddr) {
        let mut owners = lock(&self.owners);
        if let Some(o) = owners.iter_mut().find(|o| o.key == *key && o.addr != Some(ip)) {
            o.addr = Some(ip);
            // only a help: known until the end of the program all the same
            let _ = store::write_json(&self.owners_file, &*owners);
        }
    }

    fn serve(&self, mut s: TcpStream, id: u64, ip: IpAddr) -> std::io::Result<()> {
        let by = Instant::now() + HANDSHAKE;
        let mut c = match wire::greeted(&mut s, by)? {
            wire::Wants::Pair => return self.pair(s, ip, by),
            wire::Wants::Setup => return self.join(s, ip, by),
            wire::Wants::Talk => wire::answer_talk(s, &self.keys, |k| self.is_owner(k) || self.near.knows(k), by)?,
        };
        // Only a first request proves that the app is there now: the handshake's first message could be an old one sent again
        let mut request = c.read_bytes(by)?;
        if !self.is_owner(&c.remote) {
            return if self.proved(id, c.remote).is_some() { near::answer(self, c, request) } else { Ok(()) };
        }
        let Some(heard) = self.proved(id, c.remote) else { return Ok(()) };
        self.seen(&c.remote, ip);
        // it has spoken as its owner: it knows that this station is its own
        self.end_setup(|s| s.desk == c.remote);
        c.stream.set_write_timeout(Some(HANDSHAKE))?;
        loop {
            let began = Instant::now();
            heard.store(since(), Ordering::Relaxed);
            // looked at each time: it may have been unpaired since
            if self.stop.load(Ordering::SeqCst) || !self.is_owner(&c.remote) {
                return Ok(());
            }
            // the pieces of a file come as fast as they can be written
            let piece = match (request.first(), &self.files) {
                (Some(&SAVE_IN), _) if self.cupboard.is_some() => Some(self.save_in(&c.remote, &request)),
                (Some(&PIECE), _) => self.piece(&c.remote, &request),
                (Some(&FILE | &SUMS), _) if self.contents.as_ref().is_some_and(|h| request.len() > 33 && h.pieces.has_open(&request[1..33])) => {
                    let k = &self.contents.as_ref().expect("there is one").pieces;
                    Some(if request[0] == FILE { k.chunk(&c.remote, &request) } else { k.sums(&c.remote, &request) })
                }
                (Some(&FILE), Some(k)) => Some(k.chunk(&c.remote, &request)),
                (Some(&SUMS), Some(k)) => Some(k.sums(&c.remote, &request)),
                _ => None,
            };
            match &piece {
                Some(took) => c.send(took)?,
                None if request.first() == Some(&REPORT) => c.send_bytes(&self.report(&request))?,
                None if request.first() == Some(&SAVE_OUT) => {
                    c.send_bytes(&self.save_out(&c.remote, &request))?;
                    request = c.read_bytes(Instant::now() + IDLE)?;
                    continue;
                }
                None if matches!(request.first(), Some(&(GIVE_SUMS | GIVE_PIECE))) => {
                    let quiet = self.is_quiet();
                    c.send_bytes(&self.giver.as_ref().map_or_else(|| NOT_THERE.to_vec(), |g| g.answer(&request, quiet)))?;
                    request = c.read_bytes(Instant::now() + IDLE)?;
                    continue;
                }
                None if request.first() == Some(&SHADERS) => {
                    let quiet = self.is_quiet();
                    c.send_bytes(&self.lender.as_ref().map_or_else(|| NOT_THERE.to_vec(), |l| l.answer(&request, quiet)))?;
                    request = c.read_bytes(Instant::now() + IDLE)?;
                    continue;
                }
                None => {
                    let asked = serde_json::from_slice::<Request>(&request).ok();
                    let _one = match self.may_take_long(&c.remote, asked.as_ref()) {
                        // the last one hangs: it is asked again later
                        Some(None) => return Ok(()),
                        one => one,
                    };
                    c.send_bytes(&fitted(self.answer(&c.remote, asked))?)?
                }
            }
            request = c.read_bytes(Instant::now() + IDLE)?;
            if piece.is_none() {
                std::thread::sleep(SHORTEST_GAP.saturating_sub(began.elapsed()));
            }
        }
    }

    /// For a request that asks something of the program or its disk: its place, or `Some(None)` when that is taken.
    fn may_take_long(&self, from: &Public, request: Option<&Request>) -> Option<Option<Long<'_>>> {
        let long = matches!(request, Some(Request::Parts | Request::Games { .. } | Request::Settings | Request::Send(_) | Request::Files(_) | Request::NoFiles { .. } | Request::Without { .. } | Request::Change { .. } | Request::Said { .. } | Request::Events { .. } | Request::Bring { .. } | Request::GotSaves { .. } | Request::Forget { .. } | Request::Shaders { .. }));
        long.then(|| lock(&self.long).insert(*from).then(|| Long(self, *from)))
    }

    /// A piece of a file: of a bundle of games, or else of an update.
    fn piece(&self, from: &Public, b: &[u8]) -> Option<Took> {
        let games = self.contents.as_ref().filter(|h| b.len() > PIECE_HEAD && h.wants(&b[1..33]));
        games.map(|h| h.piece(from, b)).or_else(|| self.updater.as_ref().map(|u| u.piece(from, b)))
            .or_else(|| self.contents.as_ref().map(|_| Took { have: 0, why: Some(Why::Overtaken) }))
    }

    /// Carries out what a desk changes.
    fn change(&self, from: &Public, id: &str, by: &Moment, what: &Change) -> Vec<Refused> {
        let all = |why| vec![Refused { what: String::new(), why }];
        let now = self.now();
        if by.start != now.start || now.ms > by.ms || by.ms - now.ms > 2 * GOOD_FOR_MS || id.len() > 64 {
            return all(Not::Late);
        }
        if !self.is_owner(from) {
            return all(Not::Unknown);
        }
        let guarded = |f: &dyn Fn() -> Result<(), String>| std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err("it panicked".into()));
        match what {
            Change::Name { name } if crate::clean_name(name).is_empty() => all(Not::BadValue),
            Change::Name { name } => {
                if self.set_name(name) {
                    let name = crate::clean_name(name);
                    let _ = guarded(&|| {
                        self.station.named(&name);
                        Ok(())
                    });
                }
                vec![]
            }
            Change::Code { code } if code.0.is_empty() || code.0.chars().count() > 100 => all(Not::BadValue),
            Change::Code { code } => match guarded(&|| self.station.code(&code.0)) {
                Ok(()) => vec![],
                Err(e) => {
                    crate::log(format_args!("the code wasn't kept: {e}"));
                    all(Not::Failed)
                }
            },
            what => self.contents.as_ref().map(|h| h.change(from, id, what, &|| self.is_owner(from))).unwrap_or_else(|| all(Not::Unknown)),
        }
    }

    /// Some of a file of a customer's saves comes.
    fn save_in(&self, from: &Public, b: &[u8]) -> Took {
        let Some((c, head)) = self.cupboard.as_ref().zip(b.get(1..SAVE_HEAD)) else { return Took { have: 0, why: Some(Why::Overtaken) } };
        let at = u64::from_be_bytes(head[32..].try_into().expect("eight bytes"));
        match c.take(&crate::hex(from), &crate::hex(&head[..32]), at, &b[SAVE_HEAD..]) {
            Ok(have) => Took { have, why: None },
            Err(why) => Took { have: 0, why: Some(why) },
        }
    }
    /// The desk fetches some of one.
    fn save_out(&self, from: &Public, b: &[u8]) -> Vec<u8> {
        let Some((c, head)) = self.cupboard.as_ref().zip(b.get(1..SAVE_HEAD)) else { return vec![] };
        let at = u64::from_be_bytes(head[32..].try_into().expect("eight bytes"));
        std::str::from_utf8(&b[SAVE_HEAD..]).map(|id| c.read(&crate::hex(from), id, &crate::hex(&head[..32]), at)).unwrap_or_default()
    }

    /// A piece of a report.
    fn report(&self, request: &[u8]) -> Vec<u8> {
        let Some((at, id)) = request[1..].split_first_chunk::<8>() else { return vec![] };
        let Ok(_one) = self.reading.try_lock() else { return vec![] };
        std::str::from_utf8(id).map(|id| self.reports.piece(id, u64::from_be_bytes(*at), PIECE_SIZE)).unwrap_or_default()
    }

    fn answer(&self, from: &Public, request: Option<Request>) -> Answer {
        let (mut parts, mut have, mut why, mut reports) = (None, None, None, None);
        let (mut games, mut settings, mut changed, mut events) = (None, None, None, None);
        let (mut lacks, mut waiting, mut wish, mut gives, mut shaders) = (None, None, None, None, None);
        if let Some(l) = &self.logins {
            l.heard(from);
        }
        let refused = match request {
            Some(Request::Status) => None,
            Some(Request::Do { what: Command::LogIn { .. }, .. }) if self.logins.is_none() => Some(Refusal::Unknown),
            Some(Request::Do { what: Command::CloseGame { .. }, .. }) if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.station.running())).ok().flatten().is_none() => Some(Refusal::Unknown),
            Some(Request::Do { id, by, session, mut what }) => {
                if let Command::NewSessionOf { customer, .. } | Command::KeepAs { customer } | Command::LogIn { customer: Some(customer), .. } = &mut what {
                    *customer = Who { id: customer.id.clone(), name: crate::clean(&customer.name, 100), most: customer.most.min(crate::saves::MOST_EVER), desk: crate::hex(from) };
                }
                let mut k = lock(&self.keeper);
                // it may have been unpaired a moment ago
                if self.is_owner(from) {
                    let (refused, todo) = k.command(&id, &by, session.as_deref(), &what, self.clock.now());
                    self.todo(&mut k, todo);
                    refused
                } else {
                    Some(Refusal::Unknown)
                }
            }
            Some(Request::Parts) if self.updater.is_some() => {
                parts = self.updater.as_ref().map(|u| u.parts());
                None
            }
            Some(Request::Update { id, items, install, at }) if self.updater.is_some() => {
                let now = self.now();
                let at = if at.start == now.start { at.ms } else { 0 };
                let u = self.updater.as_ref().expect("there is one");
                let mut planned = u.plan(from, id.clone(), items.clone(), install, at, now.ms);
                if planned == Err(Why::NoRoom) {
                    // what is only kept for other stations goes first
                    near::Around::keeps(self).iter().for_each(|k| {
                        k.make_room(0);
                    });
                    planned = u.plan(from, id, items, install, at, now.ms);
                }
                match planned {
                    Ok(h) => have = Some(h),
                    Err(w) => why = Some(w),
                }
                // unpaired while it was looked at
                if !self.is_owner(from) {
                    self.updater.as_ref().expect("there is one").forget(from);
                }
                None
            }
            Some(Request::Games { from }) if self.contents.is_some() => {
                games = self.contents.as_ref().map(|h| h.games_page(from));
                None
            }
            Some(Request::Settings) if self.contents.is_some() => {
                settings = self.contents.as_ref().map(|h| h.settings_page());
                None
            }
            Some(Request::Send(list)) if self.contents.is_some() => {
                let (h, now) = (self.contents.as_ref().expect("there is one"), self.now());
                let at = if list.at.start == now.start { list.at.ms } else { 0 };
                why = h.plan(from, list, at, now.ms).err();
                if !self.is_owner(from) {
                    h.forget(from);
                }
                None
            }
            Some(Request::Without { id, bundles }) if self.contents.is_some() => {
                self.contents.as_ref().expect("there is one").without(from, &id, &bundles);
                None
            }
            Some(Request::Files(list)) if self.files.is_some() => {
                let (k, now) = (self.files.as_ref().expect("there is one"), self.now());
                let at = if list.at.start == now.start { list.at.ms } else { 0 };
                why = k.plan(from, list, at, now.ms).err();
                if !self.is_owner(from) {
                    k.forget(from);
                }
                None
            }
            Some(Request::NoFiles { files }) if self.files.is_some() => {
                self.files.as_ref().expect("there is one").without(from, &files);
                None
            }
            Some(Request::Near { friends, secs, speed, wanted, at }) if self.files.is_some() || self.contents.is_some() => {
                let now = self.now();
                if at.start == now.start && self.is_owner(from) && self.near.introduce(from, &self.keys.public, friends, secs, speed, at.ms) {
                    near::Around::keeps(self).iter().for_each(|k| k.seeds_for(Some(&wanted)));
                    if !self.is_owner(from) {
                        self.near.forget(from);
                    }
                }
                None
            }
            Some(Request::Change { id, by, what }) => {
                changed = Some(self.change(from, &id, &by, &what));
                None
            }
            Some(Request::Reports) => {
                if let Ok(_one) = self.reading.try_lock() {
                    let mut list: Vec<_> = self.reports.list().into_iter().map(|r| r.0).collect();
                    list.truncate(crate::reports::MOST);
                    reports = Some(list);
                }
                None
            }
            Some(Request::DropReport { id }) => {
                if let Ok(_one) = self.reading.try_lock() {
                    self.reports.drop(&id);
                    self.waiting.store(self.reports.names().len() as u32, Ordering::SeqCst);
                }
                None
            }
            Some(Request::Events { era, after }) => {
                let desks: Vec<Public> = lock(&self.owners).iter().map(|o| o.key).collect();
                events = self.events.page(from, &desks, &era, after).map_err(crate::log).ok();
                None
            }
            Some(Request::Bring { session, all, cant }) if self.cupboard.is_some() => {
                match self.cupboard.as_ref().expect("there is one").bring(&crate::hex(from), &session, all.as_ref(), cant) {
                    Ok(l) => {
                        if l.is_empty() && all.is_some() {
                            let mut k = lock(&self.keeper);
                            let todo = k.came(&session, self.clock.now());
                            self.todo(&mut k, todo);
                        }
                        lacks = Some(l);
                    }
                    Err(w) => why = Some(w),
                }
                None
            }
            Some(Request::Waiting { but }) if self.cupboard.is_some() => {
                waiting = self.cupboard.as_ref().map(|c| c.list(&crate::hex(from), &but));
                None
            }
            Some(Request::GotSaves { ids }) if self.cupboard.is_some() => {
                self.cupboard.as_ref().expect("there is one").got(&crate::hex(from), &ids);
                None
            }
            Some(Request::Forget { customers }) if self.cupboard.is_some() => {
                let c = self.cupboard.as_ref().expect("there is one");
                // another desk's stay
                let theirs: Vec<String> = customers.into_iter().filter(|id| c.is_of(id, &crate::hex(from))).collect();
                let mut k = lock(&self.keeper);
                let todo = k.forget(&theirs, self.clock.now());
                self.todo(&mut k, todo);
                drop(k);
                c.forget(&crate::hex(from), &theirs);
                None
            }
            Some(Request::Accounts { rules, lease, counted }) if self.logins.is_some() => {
                if self.is_owner(from) {
                    if let Some(r) = rules {
                        self.logins.as_ref().expect("there are some").rules(from, r);
                    }
                    let (mut k, now) = (lock(&self.keeper), self.clock.now());
                    if let Some((session, l)) = lease {
                        let todo = k.lease(&session, &l, now);
                        self.todo(&mut k, todo);
                    }
                    k.counted(&counted, now);
                }
                None
            }
            Some(Request::Wish) if self.logins.is_some() => {
                wish = self.logins.as_ref().filter(|_| self.is_owner(from)).and_then(|l| l.wish(from));
                None
            }
            Some(Request::Said { id, said }) if self.logins.is_some() => {
                self.logins.as_ref().expect("there are some").answer(from, &id, said);
                None
            }
            Some(Request::Gives { from: at, anew }) if self.giver.is_some() => {
                gives = self.giver.as_ref().map(|g| g.page(at, anew));
                None
            }
            Some(Request::Make { name }) if self.giver.is_some() => {
                if self.is_owner(from) {
                    why = self.giver.as_ref().expect("there is one").make(from, &name).err();
                }
                None
            }
            Some(Request::Made { name }) if self.giver.is_some() => {
                self.giver.as_ref().expect("there is one").let_go(from, &name);
                None
            }
            Some(Request::Shaders { from: at, collect, anew, coming }) if self.lender.is_some() => {
                if self.is_owner(from) {
                    shaders = self.lender.as_ref().map(|l| l.page(from, at, collect, &anew, coming));
                }
                None
            }
            // from an app that knows more than this station
            _ => Some(Refusal::Unknown),
        };
        Answer { games, settings, changed, reports, events, parts, have, lacks, waiting, wish, gives, shaders, why, refused, status: self.status() }
    }

    /// The code, for one try. The try is taken before anything is answered, so that many at once are no more than one after another.
    fn take_try(&self, ip: IpAddr) -> Option<String> {
        let mut p = lock(&self.pair);
        let now = self.clock.now();
        let c = p.code.as_mut()?;
        if now - c.since >= CODE_LASTS_MS {
            p.code = None;
            return None;
        }
        let theirs = c.by.entry(network(ip)).or_insert(0);
        if *theirs >= TRIES_EACH {
            return None;
        }
        *theirs += 1;
        c.tries -= 1;
        let (code, last) = (c.code.clone(), c.tries == 0);
        if last {
            p.code = None;
            p.until = now + (FIRST_PAUSE_MS << p.pauses.min(10)).min(LONGEST_PAUSE_MS);
            p.pauses += 1;
        }
        Some(code)
    }

    fn pair(&self, s: TcpStream, ip: IpAddr, by: Instant) -> std::io::Result<()> {
        let mut used = None;
        let (mut c, name) = wire::answer_pair(s, &self.keys, || { used = self.take_try(ip); used.clone() }, by)?;
        {
            let mut owners = lock(&self.owners);
            {
                let mut p = lock(&self.pair);
                // one app for each code, and none after the owner has taken it back
                let shown = p.code.as_ref().map(|c| &c.code) == used.as_ref();
                if !shown && !(p.code.is_none() && p.until > self.clock.now()) {
                    return Ok(());
                }
                *p = PairState::default();
            }
            let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let mut list: Vec<Owner> = owners.iter().filter(|o| o.key != c.remote).cloned().collect();
            if list.len() >= MOST_OWNERS {
                crate::log(format_args!("{MOST_OWNERS} apps are paired already"));
                return Ok(());
            }
            list.push(Owner { key: c.remote, name, since, addr: Some(ip) });
            store::write_json(&self.owners_file, &list).map_err(std::io::Error::other)?;
            *owners = list;
        }
        self.end_setup(|_| true);
        c.send(&Paired { protocol: crate::PROTOCOL, name: lock(&self.name).clone() })
    }

    /// The desk of the setup file adds this station. Its answer may not reach the desk, so it can come again until the desk has
    /// spoken to this station as its owner.
    fn join(&self, s: TcpStream, ip: IpAddr, by: Instant) -> std::io::Result<()> {
        let Some(given) = lock(&self.setup).clone() else { return Ok(()) };
        let name = lock(&self.name).clone();
        let (mut c, _) = wire::answer_join(s, &self.keys, &setup::psk(&given.secret, &given.desk), &given.desk, &name, by)?;
        {
            let mut owners = lock(&self.owners);
            // another desk may have been added meanwhile, or this one refused at the station
            if owners.iter().any(|o| o.key != given.desk) || !lock(&self.setup).as_ref().is_some_and(|s| s.desk == given.desk) {
                return Ok(());
            }
            let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let list = vec![Owner { key: given.desk, name: given.name, since, addr: Some(ip) }];
            store::write_json(&self.owners_file, &list).map_err(std::io::Error::other)?;
            *owners = list;
        }
        c.send(&Paired { protocol: crate::PROTOCOL, name })
    }
}

/// An answer as it goes out. One that is too long for a message loses some of what the station says of itself besides, what
/// matters least first: the desk asks for that all the time.
fn fitted(mut a: Answer) -> std::io::Result<Vec<u8>> {
    // the most that failed, that is shown, of the other stations, that is needed and that waits
    const LESS: [[usize; 5]; 6] = [[3, 20, 40, 32, 50], [3, 5, 40, 32, 50], [3, 5, 8, 32, 50], [3, 5, 8, 4, 50], [3, 5, 8, 4, 10], [0, 0, 0, 0, 1]];
    let mut b = serde_json::to_vec(&a)?;
    for [failed, shown, near, needs, waits] in LESS {
        if b.len() <= wire::LONGEST {
            break;
        }
        let s = &mut a.status;
        s.games_ready.iter_mut().for_each(|g| g.failed.truncate(failed));
        s.contents.iter_mut().for_each(|c| (c.failed.truncate(failed), c.needs.truncate(needs)).0);
        s.files.iter_mut().for_each(|f| (f.failed.truncate(failed), f.own.truncate(shown), f.needs.truncate(needs), f.wanted.truncate(needs)).0);
        s.running.iter_mut().for_each(|r| r.truncate(shown));
        s.near.iter_mut().for_each(|n| (n.files.truncate(near), n.wrong.truncate(near)).0);
        s.saves.iter_mut().for_each(|x| x.waiting.truncate(waits));
        // the oldest of them stay: the desk counts those first
        s.accounts.iter_mut().for_each(|x| x.over.truncate(waits));
        b = serde_json::to_vec(&a)?;
    }
    Ok(b)
}

/// As many as there can be, by names that can be shown.
pub(crate) fn tame_running(mut all: Vec<Running>) -> Vec<Running> {
    all.retain(|r| !r.id.is_empty() && r.id.len() <= 300 && !r.id.chars().any(char::is_control));
    all.truncate(20);
    all.iter_mut().for_each(|r| r.title = crate::clean(&r.title, 120));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copied_disk() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        store::folder(&dir).unwrap();
        let key = || Keys::load(&dir.join("station.key")).unwrap().public;
        let on = |cards: &[&str]| begin_anew_on_a_copy(&dir, &cards.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        on(&["a", "b"]);
        let first = key();
        // a card more or less, or none that is seen, is still the same computer
        for cards in [&["b", "c"][..], &[], &["c"]] {
            on(cards);
            assert_eq!(key(), first);
        }
        on(&["d"]);
        assert_ne!(key(), first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_answer_fits() {
        let plain = || -> Status {
            serde_json::from_str(r#"{"protocol":1,"name":"PC","version":"1","state":"free","left_secs":0,"game":null,"session":null,"previous":null,"now":{"start":"s","ms":1}}"#).unwrap()
        };
        let answer = |status: Status, games: Option<Games>| Answer { games, settings: None, changed: None, reports: None, events: None, parts: None, have: None, lacks: None, waiting: None, wish: None, gives: None, shaders: None, why: None, refused: None, status };
        // as much as a station can say of itself, in letters of two bytes
        let (long, sha) = (|n: usize| "ä".repeat(n), "a".repeat(64));
        let mut full = plain();
        let failed: Vec<NotIn> = (0..20).map(|_| NotIn { title: long(200), why: Why::Disk }).collect();
        full.running = Some((0..20).map(|i| Running { id: format!("{i}{}", "x".repeat(290)), title: long(120), closing: false }).collect());
        full.games_ready = Some(GamesReady { failed: (0..20).map(|_| long(120)).collect(), ..GamesReady::default() });
        full.contents = Some(ContentsStatus { failed: failed.clone(), ..ContentsStatus::default() });
        full.files = Some(FilesStatus { failed, own: (0..30).map(|_| OwnFile { sha256: sha.clone(), console: "ps2".into(), title: long(200) }).collect(), wanted: vec![sha.clone(); 32], ..FilesStatus::default() });
        full.near = Some(NearStatus { files: (0..40).map(|_| Holds { sha256: sha.clone(), pieces: 1, of: 2 }).collect(), wrong: vec![[7; 32]; 100], took: 0, gave: 0 });
        full.saves = Some(SavesStatus { waiting: vec![sha.clone(); 50], ..SavesStatus::default() });
        full.accounts = Some(AccountsStatus { over: (0..50).map(|_| Using { session: sha.clone(), purse: sha.clone(), ..Using::default() }).collect(), ..AccountsStatus::default() });
        let games = Games { from: 0, of: 5000, list: crate::contents::page((0..5000).map(|i| Game { id: format!("game {i}"), title: long(60), ..Game::default() })) };
        let a = answer(full.clone(), Some(games.clone()));
        assert!(serde_json::to_vec(&a).unwrap().len() > wire::LONGEST);
        let b = fitted(a).unwrap();
        assert!(b.len() <= wire::LONGEST, "{}", b.len());
        // the page is whole, and of the rest the first
        let back: Answer = serde_json::from_slice(&b).unwrap();
        assert_eq!(back.games.unwrap().list, games.list);
        assert!(!back.status.accounts.unwrap().over.is_empty());
        // so much doesn't even fit alone
        assert!(fitted(answer(full, None)).unwrap().len() <= wire::LONGEST);
        // one that fits is as it was
        let a = answer(plain(), Some(games));
        assert!(fitted(a.clone()).unwrap() == serde_json::to_vec(&a).unwrap());
    }

    #[test]
    fn one_program_each_folder() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-alone-{}", std::process::id()));
        store::folder(&dir).unwrap();
        let first = alone(&dir, PATIENCE).unwrap();
        assert!(alone(&dir, Duration::ZERO).is_err());
        drop(first);
        assert!(alone(&dir, PATIENCE).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
