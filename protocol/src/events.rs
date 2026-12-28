//! What happens at a station, for the log at its desk: kept in a file until every paired desk has it on its own disk.
//!
//! Each line is a thing that happened, with a number that only goes up. Several programs may add to it at once.
use crate::clock::{Clock, SystemClock};
use crate::keys::Public;
use crate::{lock, store};
use crate::message::NotReady;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A station keeps this many: the oldest go first, and the desk is told how many did.
pub const MOST: u64 = 5000;
/// So many more, so that the file isn't written anew each time.
const MORE: u64 = 500;
/// Left free on the disk.
const SPARE: u64 = 64 << 20;
/// No line is longer.
const LONGEST_LINE: u64 = 32 << 10;
const LONGEST_NAME: usize = 64;
/// In the log, the name of a customer who was deleted. Nobody can have it.
pub const FORMER: &str = "\u{1}";
/// The fields with names of players.
const OF_PLAYERS: [&str; 5] = ["with", "to", "from", "host", "who"];
const LONGEST_GAME: usize = 200;
const MOST_NAMES: usize = 16;
/// No number in it is larger: ten years.
const MOST_SECS: u64 = 10 * 366 * 24 * 3600;
/// Another program that adds a line is waited for so long.
const PATIENCE: Duration = Duration::from_secs(2);
/// What ends with a session may be told so long after it.
const AFTERWARDS_MS: u64 = 10_000;
/// What fits in one answer, with room for the rest of it.
const PAGE: usize = 45_000;

/// What happened. Names are those that visitors see.
/// How a game was closed for the desk.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Closed {
    /// It ended when it was asked to.
    Itself,
    Force,
    /// It runs on.
    Not,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum What {
    /// The session's time isn't limited any more; one that begins so has [`What::SessionBegan`] with 0.
    Unlimited,
    /// `with`: who else is in the lobby it was started from.
    Launched { game: String, kind: String, #[serde(default)] with: Vec<String> },
    Ended { game: String, kind: String, secs: u64 },
    Crashed { game: String, kind: String },
    NotStarted { game: String, kind: String },
    Invited { to: Vec<String>, game: String },
    Accepted { from: String, game: String },
    Declined { from: String, game: String },
    Expired { from: String, game: String },
    Withdrawn { to: Vec<String>, game: String },
    LobbyOpened { game: String },
    LobbyClosed { game: String },
    Joined { host: String, game: String },
    Left { host: String, game: String },
    Removed { who: String, game: String },
    SendingGame { to: String, game: String },
    GameSent { to: String, game: String },
    GameNotSent { to: String, game: String },
    Renamed { from: String, to: String, #[serde(default)] by_desk: bool },
    Paused,
    Resumed,
    /// The station's program.
    Started,
    Stopped,
    WrongCode,
    OwnerIn,
    OwnerOut,

    // told by this crate at the station: a program leaves them alone
    SessionBegan { secs: u64 },
    TimeAdded { secs: u64 },
    TimeSet { secs: u64 },
    TimeUp,
    Locked,
    Unlocked,
    SessionEnded,
    /// The time begins to run.
    SessionReady,
    SessionNotReady { why: NotReady },
    /// Its time had been over for long enough.
    ClosedByItself,
    /// Somebody logged in with an account or a code, and off again; `idle`: that happened by itself.
    LoggedIn,
    LoggedOff { #[serde(default)] idle: bool },
    /// They are away for a while, and back.
    OnBreak,
    BackFromBreak,
    /// The computer went off then, or the station's program ended, without a word: known only afterwards.
    CutOff,
    /// So many games were brought up to date, and these not.
    GamesReady { count: u64, #[serde(default)] failed: Vec<String> },
    GameInstalled { game: String },
    GameRemoved { game: String },
    /// The desk had a game closed that hung. `by`: a phone's name, or empty for the desk itself.
    GameClosed { game: String, how: Closed, #[serde(default)] by: String },

    // written at the desk only
    StationAdded,
    StationRemoved,
    WentAway,
    CameBack,
    MessageSent,
    SettingsChanged { settings: Vec<String> },
    CodeChanged,
    NameChanged { to: String },
    Updated,
    /// A customer's session begins, or a visitor became one: whose it is, `Entry::session` says.
    CustomerCame,
    KeptAsCustomer,
    SavesSent { kb: u64 },
    SavesKept { game: String, kb: u64 },
    /// They were changed in two places, and the owner has to choose.
    SavesTwice { game: String },
    SavesNotKept { game: String, why: String },
    /// Credit or a pass of an account or a code, given or taken away; `by`: a payment system's name, empty for the desk. `of`: the
    /// id of the account or the code.
    CreditAdded { who: String, secs: u64, #[serde(default)] by: String, #[serde(default, skip_serializing_if = "String::is_empty")] of: String },
    CreditTaken { who: String, secs: u64, #[serde(default, skip_serializing_if = "String::is_empty")] of: String },
    PassAdded { who: String, secs: u64, #[serde(default)] by: String, #[serde(default, skip_serializing_if = "String::is_empty")] of: String },
    UnlimitedAdded { who: String, #[serde(default)] by: String, #[serde(default, skip_serializing_if = "String::is_empty")] of: String },
    /// Too many wrong tries to log in.
    TooManyTries,
    AccountMade { who: String, #[serde(default)] by: String, #[serde(default, skip_serializing_if = "String::is_empty")] of: String },
    /// So many things happened there that aren't known any more.
    Lost { count: u64 },

    /// From a newer station: its word for it.
    Other { name: String },
}

impl What {
    fn word(v: &Value) -> String {
        crate::clean(v.get("what").and_then(Value::as_str).unwrap_or("?"), LONGEST_NAME)
    }

    /// Its name, as it is written.
    pub(crate) fn word_of(&self) -> String {
        What::word(&serde_json::to_value(self).expect("plain fields"))
    }

    /// Also one that this version doesn't know.
    pub(crate) fn from_value(v: Value) -> What {
        let word = What::word(&v);
        serde_json::from_value(v).unwrap_or(What::Other { name: word })
    }

    /// The names of players in it, but for whose it is.
    pub(crate) fn names(&self) -> Vec<String> {
        let mut all = Vec::new();
        if let Ok(Value::Object(o)) = serde_json::to_value(self) {
            for (_, v) in o.into_iter().filter(|(k, _)| OF_PLAYERS.contains(&k.as_str())) {
                match v {
                    Value::String(s) => all.push(s),
                    Value::Array(a) => all.extend(a.into_iter().filter_map(|x| x.as_str().map(String::from))),
                    _ => {}
                }
            }
        }
        all
    }

    /// What happened to an account, without the customer whose it is, if that is this one.
    pub(crate) fn without_account(&self, id: &str) -> What {
        let mut new = self.clone();
        match &mut new {
            What::CreditAdded { who, of, .. } | What::CreditTaken { who, of, .. } | What::PassAdded { who, of, .. } | What::UnlimitedAdded { who, of, .. } | What::AccountMade { who, of, .. } if of == id && !id.is_empty() => {
                *who = FORMER.into();
                of.clear();
            }
            _ => {}
        }
        new
    }

    /// With [`FORMER`] in place of these names of players.
    pub(crate) fn without(&self, names: &std::collections::HashSet<String>) -> What {
        fn go(v: &mut Value, names: &std::collections::HashSet<String>) {
            match v {
                Value::String(s) if names.contains(s) => *s = FORMER.into(),
                Value::Array(a) => a.iter_mut().for_each(|x| go(x, names)),
                _ => {}
            }
        }
        let mut v = serde_json::to_value(self).expect("plain fields");
        if let Value::Object(o) = &mut v {
            o.iter_mut().filter(|(k, _)| OF_PLAYERS.contains(&k.as_str())).for_each(|(_, v)| go(v, names));
        }
        serde_json::from_value(v).unwrap_or_else(|_| self.clone())
    }

    /// Everything in it short enough, and safe to show.
    pub(crate) fn clean(&self) -> What {
        fn go(key: &str, v: &mut Value) {
            match v {
                Value::String(s) => *s = crate::clean(s, if key == "game" { LONGEST_GAME } else { LONGEST_NAME }),
                Value::Array(a) => {
                    a.truncate(MOST_NAMES);
                    a.iter_mut().for_each(|x| go(key, x));
                }
                Value::Object(o) => o.iter_mut().for_each(|(k, x)| go(k, x)),
                Value::Number(n) if n.as_u64().is_some_and(|n| n > MOST_SECS) => *v = MOST_SECS.into(),
                _ => {}
            }
        }
        let mut v = serde_json::to_value(self).expect("plain fields");
        go("", &mut v);
        What::from_value(v)
    }

    /// Written at the desk only: a station can't say it.
    pub(crate) fn is_desks(&self) -> bool {
        use What::*;
        matches!(self, StationAdded | StationRemoved | WentAway | CameBack | MessageSent | SettingsChanged { .. } | CodeChanged | NameChanged { .. } | Updated | Lost { .. } | CustomerCame | KeptAsCustomer | SavesSent { .. } | SavesKept { .. } | SavesTwice { .. } | SavesNotKept { .. } | CreditAdded { .. } | CreditTaken { .. } | PassAdded { .. } | UnlimitedAdded { .. } | TooManyTries | AccountMade { .. })
    }

    /// Something that a session's end brings with it.
    fn ends(&self) -> bool {
        use What::*;
        matches!(self, Ended { .. } | Crashed { .. } | Expired { .. } | Withdrawn { .. } | LobbyClosed { .. } | Left { .. })
    }
}

pub(crate) fn loose<'de, D: Deserializer<'de>>(d: D) -> Result<What, D::Error> {
    Value::deserialize(d).map(What::from_value)
}

/// A line of the file.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Line {
    n: u64,
    /// When, by the clock of this start of the computer, and by the calendar in seconds.
    at: u64,
    boot: String,
    wall: u64,
    session: String,
    player: String,
    #[serde(deserialize_with = "loose")]
    what: What,
}

/// One as the desk gets it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Told {
    pub n: u64,
    pub ago_ms: u64,
    /// Empty: outside a session.
    pub session: String,
    pub player: String,
    #[serde(deserialize_with = "loose")]
    pub what: What,
}

/// Some of them, in order. `lost`: how many before these are gone, though this desk never had them.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Page {
    pub era: String,
    pub list: Vec<Told>,
    #[serde(default)]
    pub lost: u64,
}

/// What there is: the number of the last one, in the numbering that `era` names.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct EventsNow {
    pub era: String,
    pub last: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Kept {
    era: String,
    /// The start of the computer that the numbering is from.
    boot: String,
    next: u64,
    /// Up to where each desk has them, by its key.
    had: BTreeMap<String, u64>,
    /// The first and last of those that went before every desk had them.
    lost: Option<(u64, u64)>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Who {
    session: String,
    player: String,
}

impl Kept {
    /// A desk has all up to this one: no other line gets such a number again.
    fn most_had(&self) -> u64 {
        self.had.values().copied().max().unwrap_or(0)
    }
}

/// Whose doings the next ones are.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Current {
    now: Who,
    /// The session is being ended.
    ending: bool,
    /// The one before, and when it ended.
    last: Who,
    last_at: u64,
    boot: String,
}

fn clock() -> &'static SystemClock {
    static CLOCK: OnceLock<SystemClock> = OnceLock::new();
    CLOCK.get_or_init(SystemClock::default)
}
fn wall() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// The files, while no other program or thread uses them.
struct Files {
    dir: PathBuf,
    _alone: std::fs::File,
}

impl Files {
    fn open(dir: &Path) -> Result<Files, String> {
        let dir = dir.join("events");
        store::folder(&dir)?;
        let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(dir.join("lock")).map_err(|e| format!("{}: {e}", dir.display()))?;
        let end = Instant::now() + PATIENCE;
        while let Err(e) = rustix::fs::flock(&f, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            if Instant::now() > end {
                return Err(format!("{}: used by another program ({e})", dir.display()));
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        Ok(Files { dir, _alone: f })
    }
    fn log(&self) -> PathBuf {
        self.dir.join("log")
    }
    fn kept_file(&self) -> PathBuf {
        self.dir.join("kept.json")
    }

    /// Without it the numbers mean nothing: then all begins anew.
    fn kept(&self) -> Result<Kept, String> {
        match store::read_json::<Kept>(&self.kept_file()) {
            Ok(Some(k)) if !k.era.is_empty() && k.boot == clock().boot() => return Ok(k),
            // after another start of the computer the last lines may be gone, or the whole disk put back: numbers may come again
            // that a desk has already, so the numbering gets another name
            Ok(Some(k)) if !k.era.is_empty() => {
                let k = Kept { era: crate::hex(&crate::random::<8>()), boot: clock().boot(), ..k };
                store::write_json(&self.kept_file(), &k)?;
                return Ok(k);
            }
            // it may be readable the next time
            Err(e) if store::read(&self.kept_file()).is_err() => return Err(e),
            Err(e) => crate::log(e),
            _ => {}
        }
        let _ = std::fs::remove_file(self.log());
        let k = Kept { era: crate::hex(&crate::random::<8>()), boot: clock().boot(), next: 1, ..Kept::default() };
        store::write_json(&self.kept_file(), &k)?;
        Ok(k)
    }

    fn current(&self) -> Current {
        store::read_json(&self.dir.join("now.json")).ok().flatten().unwrap_or_default()
    }
    fn set_current(&self, c: &Current) -> Result<(), String> {
        store::write_json(&self.dir.join("now.json"), c)
    }

    /// All lines that can be read; a damaged one loses only itself.
    fn lines(&self) -> Vec<Line> {
        let b = std::fs::read(self.log()).unwrap_or_default();
        let mut last = 0;
        let mut all: Vec<Line> = b.split(|c| *c == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect();
        all.retain(|l| {
            let up = l.n > last;
            last = last.max(l.n);
            up
        });
        all
    }

    /// The number of the first and the last line, and whether the file ends with a whole one.
    fn ends(&self) -> std::io::Result<Option<(u64, u64, bool)>> {
        let mut f = match std::fs::File::open(self.log()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            f => f?,
        };
        let size = f.metadata()?.len();
        let number = |l: &[u8]| serde_json::from_slice::<Line>(l).ok().map(|l| l.n);
        let mut b = Vec::new();
        (&mut f).take(LONGEST_LINE).read_to_end(&mut b)?;
        let first = b.split(|c| *c == b'\n').find_map(number);
        f.seek(SeekFrom::Start(size.saturating_sub(LONGEST_LINE)))?;
        b.clear();
        f.read_to_end(&mut b)?;
        let last = b.rsplit(|c| *c == b'\n').find_map(number);
        let whole = b.last().is_none_or(|c| *c == b'\n');
        Ok(match (first, last) {
            (Some(a), Some(z)) => Some((a, z, whole)),
            // damaged at an end: looked at from one to the other
            _ => {
                let all = self.lines();
                all.first().zip(all.last()).map(|(a, z)| (a.n, z.n, whole))
            }
        })
    }

    fn add(&self, who: Option<Who>, what: &What) -> Result<(), String> {
        self.add_at(who, what, (clock().now(), clock().boot(), wall()))
    }

    fn add_at(&self, who: Option<Who>, what: &What, (at, boot, wall): (u64, String, u64)) -> Result<(), String> {
        let text = |e: std::io::Error| format!("{}: {e}", self.dir.display());
        if crate::update::free(&self.dir) < SPARE {
            return Err("the disk is full".into());
        }
        let kept = self.kept()?;
        let ends = self.ends().map_err(text)?;
        let n = kept.next.max(ends.map_or(0, |e| e.1 + 1)).max(kept.most_had() + 1);
        let who = who.unwrap_or_else(|| self.whose(what));
        let line = Line { n, at, boot, wall, session: crate::clean(&who.session, LONGEST_NAME), player: crate::clean(&who.player, LONGEST_NAME), what: what.clean() };
        let mut b = if ends.is_some_and(|e| !e.2) { vec![b'\n'] } else { vec![] };
        serde_json::to_writer(&mut b, &line).map_err(|e| e.to_string())?;
        b.push(b'\n');
        // in one piece
        std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(self.log()).and_then(|mut f| f.write_all(&b)).map_err(text)?;
        if ends.is_some_and(|e| n - e.0 >= MOST + MORE) {
            self.shorten(kept, n - MOST)?;
        }
        Ok(())
    }

    /// The oldest go, up to this one, though not every desk has them.
    fn shorten(&self, mut kept: Kept, upto: u64) -> Result<(), String> {
        let all = self.lines();
        let had = kept.had.values().copied().min().unwrap_or(0);
        if let Some(first) = all.first().map(|l| l.n.max(had + 1)).filter(|f| *f <= upto) {
            kept.lost = Some((kept.lost.filter(|l| l.1 > had).map_or(first, |l| l.0), upto));
        }
        kept.next = kept.next.max(all.last().map_or(0, |l| l.n + 1));
        store::write_json(&self.kept_file(), &kept)?;
        self.rewrite(all.iter().filter(|l| l.n > upto))
    }

    fn rewrite<'a>(&self, all: impl Iterator<Item = &'a Line>) -> Result<(), String> {
        let mut b = Vec::new();
        for l in all {
            serde_json::to_writer(&mut b, l).map_err(|e| e.to_string())?;
            b.push(b'\n');
        }
        store::write(&self.log(), &b)
    }

    fn whose(&self, what: &What) -> Who {
        let c = self.current();
        if c.ending {
            return c.last;
        }
        let since = if c.boot == clock().boot() { clock().now().saturating_sub(c.last_at) } else { u64::MAX };
        // of a game that is killed with the session, this may come when that is over, or when the next one has begun
        let before = matches!(what, What::Ended { secs, .. } if !c.now.session.is_empty() && secs.saturating_mul(1000) > since);
        if !c.last.session.is_empty() && (before || what.ends() && since < AFTERWARDS_MS) { c.last } else { c.now }
    }
}

/// Tells the desk what happened: `dir` is [`crate::station::Options::dir`]. It works from any process, whether the station is
/// listening or not, and never waits for the network. It writes to the disk.
pub fn keep(dir: &Path, what: What) -> Result<(), String> {
    Files::open(dir)?.add(None, &what)
}

/// Whose doings the next ones are, as others see them: to be told whenever that changes, from any process.
pub fn player(dir: &Path, name: &str) -> Result<(), String> {
    let f = Files::open(dir)?;
    let mut c = f.current();
    let name = crate::clean(name, LONGEST_NAME);
    if c.now.player == name {
        return Ok(());
    }
    c.now.player = name;
    f.set_current(&c)
}

/// The station's own end of it.
pub(crate) struct Events {
    dir: PathBuf,
    now: Mutex<EventsNow>,
    /// The file as it was when it was looked at last.
    seen: Mutex<Option<(u64, SystemTime)>>,
}

impl Events {
    pub fn new(dir: &Path) -> Events {
        Events { dir: dir.into(), now: Mutex::default(), seen: Mutex::default() }
    }

    /// What there is, as was last seen: it doesn't wait for the disk.
    pub fn now(&self) -> Option<EventsNow> {
        Some(lock(&self.now).clone()).filter(|n| !n.era.is_empty())
    }

    /// Looks whether there is something new.
    pub fn look(&self) {
        let is = std::fs::metadata(self.dir.join("events/log")).ok().and_then(|m| Some((m.len(), m.modified().ok()?))).unwrap_or((0, UNIX_EPOCH));
        if *lock(&self.seen) == Some(is) {
            return;
        }
        let read = || -> Result<EventsNow, String> {
            let f = Files::open(&self.dir)?;
            let k = f.kept()?;
            let last = f.ends().map_err(|e| e.to_string())?.map_or(0, |e| e.1);
            Ok(EventsNow { last: last.max(k.next.saturating_sub(1)).max(k.most_had()), era: k.era })
        };
        match read() {
            Ok(n) => {
                *lock(&self.now) = n;
                *lock(&self.seen) = Some(is);
            }
            Err(e) => crate::log(e),
        }
    }

    pub fn add(&self, session: &str, what: &What) -> Result<(), String> {
        let f = Files::open(&self.dir)?;
        let c = f.current();
        let player = [&c.now, &c.last].into_iter().find(|w| w.session == session).map(|w| w.player.clone()).unwrap_or_default();
        f.add(Some(Who { session: session.into(), player }), what)
    }

    /// Somebody plays, in this session: to be told every few seconds, and None once nobody does.
    pub fn alive(&self, session: Option<&str>) {
        let file = self.dir.join("events/alive.json");
        match session {
            Some(s) => {
                let r = store::folder(&self.dir.join("events")).and_then(|_| store::write_json(&file, &(s, clock().now(), clock().boot(), wall())));
                r.unwrap_or_else(crate::log);
            }
            None => drop(std::fs::remove_file(file)),
        }
    }
    /// If somebody played when the program was there last, that ended without a word.
    pub fn was_cut_off(&self) -> Result<(), String> {
        let file = self.dir.join("events/alive.json");
        let Some((session, at, boot, wall)) = store::read_json::<(String, u64, String, u64)>(&file)? else { return Ok(()) };
        let f = Files::open(&self.dir)?;
        let c = f.current();
        let player = if c.now.session == session { c.now.player } else { String::new() };
        f.add_at(Some(Who { session, player }), &What::CutOff, (at, boot, wall))?;
        std::fs::remove_file(&file).map_err(|e| e.to_string())
    }

    /// A session begins, or goes on after the program was started again.
    pub fn begins(&self, session: &str) -> Result<(), String> {
        let f = Files::open(&self.dir)?;
        let mut c = f.current();
        if c.now.session != session || c.ending {
            c.now = Who { session: session.into(), player: String::new() };
        }
        c.ending = false;
        f.set_current(&c)
    }
    /// Before the program ends it.
    pub fn is_ending(&self, session: &str) -> Result<(), String> {
        let f = Files::open(&self.dir)?;
        let mut c = f.current();
        c.last = if c.now.session == session { c.now.clone() } else { Who { session: session.into(), player: String::new() } };
        c.ending = true;
        f.set_current(&c)
    }
    /// After that.
    pub fn has_ended(&self) -> Result<(), String> {
        let f = Files::open(&self.dir)?;
        let mut c = f.current();
        if !c.ending {
            return Ok(());
        }
        // the program may have said already who is there without a session
        let player = if c.now.player == c.last.player { String::new() } else { c.now.player };
        c.now = Who { session: String::new(), player };
        (c.ending, c.last_at, c.boot) = (false, clock().now(), clock().boot());
        f.set_current(&c)
    }

    /// What comes after this number. The desk has all up to it; what every one of `desks` has is deleted here.
    pub fn page(&self, desk: &Public, desks: &[Public], era: &str, after: u64) -> Result<Page, String> {
        let f = Files::open(&self.dir)?;
        let mut k = f.kept()?;
        let all = f.lines();
        let last = all.last().map_or(0, |l| l.n).max(k.next.saturating_sub(1)).max(k.most_had());
        let after = if era == k.era { after.min(last) } else { 0 }.max(k.had.get(&crate::hex(desk)).copied().unwrap_or(0));
        let was = (k.had.clone(), k.lost);
        k.had.retain(|d, _| desks.iter().any(|x| crate::hex(x) == *d));
        for d in desks {
            k.had.entry(crate::hex(d)).or_insert(0);
        }
        if let Some(h) = k.had.get_mut(&crate::hex(desk)) {
            *h = after;
        }
        let done = k.had.values().copied().min().unwrap_or(0);
        let lost = k.lost.filter(|l| l.1 > after).map_or(0, |l| l.1 - (l.0 - 1).max(after));
        k.lost = k.lost.filter(|l| l.1 > done);
        let old = all.iter().filter(|l| l.n <= done).count();
        let goes = old > 0 && (old == all.len() || old >= 200);
        if goes {
            k.next = last + 1;
        }
        if goes || was != (k.had.clone(), k.lost) {
            store::write_json(&f.kept_file(), &k)?;
        }
        if goes {
            f.rewrite(all.iter().filter(|l| l.n > done))?;
        }
        let (now, boot, wall) = (clock().now(), clock().boot(), wall());
        let (mut size, mut list) = (0, Vec::new());
        for l in all.into_iter().filter(|l| l.n > after) {
            let ago_ms = if l.boot == boot { now.saturating_sub(l.at) } else { wall.saturating_sub(l.wall).saturating_mul(1000) };
            let t = Told { n: l.n, ago_ms, session: l.session, player: l.player, what: l.what };
            size += serde_json::to_vec(&t).map_or(0, |b| b.len() + 1);
            if size > PAGE && !list.is_empty() {
                break;
            }
            list.push(t);
        }
        Ok(Page { era: k.era, list, lost })
    }
}
