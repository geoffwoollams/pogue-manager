//! What a station has and its desk fetches: games, what they run on, and the owner's own files for consoles. The desk asks for all of
//! it, over a connection of its own; a station offers nothing by itself, and gives nothing while somebody plays there.
//!
//! What comes from a station is no more to be trusted than the station is: the program at the desk says what becomes of it.
use crate::files::{is_name, is_sha, piece_size, pieces, Files, Keep, Keeping, Look, Put, LARGEST_FILE, MOST_FILES};
use crate::keys::Public;
use crate::message::*;
use crate::owner::{Console, Inner, Line};
use crate::sender::{digits, FAST};
use crate::wire::Channel;
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

/// Something the station can give, and where it is; none for a game, and for what can't be given.
#[derive(Clone, Debug)]
pub struct Given {
    pub give: Give,
    pub path: Option<PathBuf>,
}

/// What the program at a station does for this. Called from one thread, one after another.
pub trait Gives: Send + Sync + 'static {
    /// What there is. Never anything of a customer's or a player's. None: given up, because `stop` said so.
    fn list(&self, stop: &dyn Fn() -> bool) -> Option<Vec<Given>>;
    /// Packs a game into a new file, without anybody's saves. Given up once `stop` says so.
    fn make(&self, name: &str, to: &Path, progress: &dyn Fn(u8), stop: &dyn Fn() -> bool) -> std::result::Result<(), Why>;
    /// Somebody uses the program without a session (its owner, say), or it changes games itself: none is packed meanwhile.
    fn busy(&self) -> bool {
        false
    }
}

pub struct Giving {
    /// Where a game is kept until the desk has it: a folder of its own.
    pub dir: PathBuf,
    pub with: Arc<dyn Gives>,
}

/// A game that nobody fetched is kept so long.
const KEPT: Duration = Duration::from_secs(24 * 3600);
/// Files whose pieces are counted at the desk's wish.
const MOST_COUNTED: usize = 8;

#[derive(Serialize, Deserialize, Clone)]
struct Packed {
    by: String,
    made: Made,
}

#[derive(Default)]
struct Has {
    list: Arc<Vec<Give>>,
    paths: HashMap<String, (PathBuf, u64)>,
    rev: u32,
    wanted: bool,
    listing: bool,
    make: Option<(Public, String)>,
    /// It waits until the program isn't busy.
    waits: bool,
    percent: u8,
    made: Option<Packed>,
    failed: Option<(String, Why)>,
    /// The checksums of the pieces, and of which files they are to be counted.
    sums: Vec<(String, Arc<Vec<u8>>)>,
    count: VecDeque<String>,
}

/// The station's side.
pub(crate) struct Giver {
    dir: PathBuf,
    with: Arc<dyn Gives>,
    has: Mutex<Has>,
}

fn open(path: &Path, size: u64) -> Result<std::fs::File> {
    let f = std::fs::OpenOptions::new().read(true).custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32).open(path)?;
    let m = f.metadata()?;
    if m.is_file() && m.len() == size { Ok(f) } else { Err(ErrorKind::NotFound.into()) }
}

impl Giver {
    pub fn open(g: Giving) -> std::result::Result<Giver, String> {
        store::folder(&g.dir)?;
        let me = Giver { dir: g.dir, with: g.with, has: Mutex::default() };
        // left over from one that was being packed
        let _ = std::fs::remove_file(me.new());
        let kept = store::read_json::<Packed>(&me.note()).unwrap_or_else(|e| { crate::log(e); None });
        match kept.filter(|p| self::open(&me.packed(), p.made.size).is_ok()) {
            Some(p) => lock(&me.has).made = Some(p),
            None => me.drop_packed(),
        }
        Ok(me)
    }
    fn new(&self) -> PathBuf {
        self.dir.join("packing")
    }
    fn packed(&self) -> PathBuf {
        self.dir.join("packed")
    }
    fn note(&self) -> PathBuf {
        self.dir.join("packed.json")
    }
    fn drop_packed(&self) {
        let _ = std::fs::remove_file(self.note());
        let _ = std::fs::remove_file(self.packed());
    }

    pub fn status(&self, quiet: bool) -> GivesStatus {
        let h = lock(&self.has);
        GivesStatus {
            version: crate::GIVES, rev: h.rev, listing: h.listing || h.wanted, quiet: quiet || h.make.is_some() && h.waits,
            making: h.make.as_ref().map(|m| (m.1.clone(), h.percent)), made: h.made.as_ref().map(|p| p.made.clone()), failed: h.failed.clone(),
        }
    }

    pub fn page(&self, from: u32, anew: bool) -> GivePage {
        let mut h = lock(&self.has);
        h.wanted |= anew || h.rev == 0;
        let of = h.list.len() as u32;
        GivePage { rev: h.rev, from, of, list: crate::contents::page(h.list.iter().skip(from as usize).cloned()) }
    }

    pub fn make(&self, by: &Public, name: &str) -> std::result::Result<(), Why> {
        let mut h = lock(&self.has);
        if h.made.as_ref().is_some_and(|p| p.made.name == name && p.by == crate::hex(by)) || h.make.as_ref().is_some_and(|m| m.0 == *by && m.1 == name) {
            return Ok(());
        }
        if h.make.as_ref().is_some_and(|m| m.0 != *by) || h.made.as_ref().is_some_and(|p| p.by != crate::hex(by)) {
            return Err(Why::Busy);
        }
        if !h.list.iter().any(|g| g.kind == GiveKind::Game && g.name == name) {
            // it was started again since, and knows nothing yet
            if h.rev == 0 {
                h.wanted = true;
                return Err(Why::Busy);
            }
            return Err(Why::Gone);
        }
        // a desk fetches one after another: it has no use for the one before any more
        self.unpack(&mut h);
        (h.make, h.percent, h.failed) = (Some((*by, name.into())), 0, None);
        Ok(())
    }

    pub fn let_go(&self, by: &Public, name: &str) {
        let mut h = lock(&self.has);
        if h.make.as_ref().is_some_and(|m| m.0 == *by && m.1 == name) {
            h.make = None;
        }
        if h.made.as_ref().is_some_and(|p| p.by == crate::hex(by) && p.made.name == name) {
            self.unpack(&mut h);
        }
    }
    fn unpack(&self, h: &mut Has) {
        if let Some(p) = h.made.take() {
            h.sums.retain(|s| s.0 != p.made.sha256);
            self.drop_packed();
        }
    }

    /// The file by this checksum: only what is on the list, or was packed.
    fn path(&self, h: &Has, sha: &str) -> Option<(PathBuf, u64)> {
        h.made.as_ref().filter(|p| p.made.sha256 == sha).map(|p| (self.packed(), p.made.size)).or_else(|| h.paths.get(sha).cloned())
    }

    /// Answers a desk that wants checksums or some of a piece.
    pub fn answer(&self, b: &[u8], quiet: bool) -> Vec<u8> {
        if quiet {
            return NOT_NOW.into();
        }
        let sums = b[0] == GIVE_SUMS;
        if b.len() != if sums { 37 } else { 41 } {
            return NOT_THERE.into();
        }
        let sha = crate::hex(&b[1..33]);
        let number = |at: usize| u32::from_be_bytes(b[at..at + 4].try_into().expect("four bytes"));
        let n = number(33);
        let mut h = lock(&self.has);
        let Some((path, size)) = self.path(&h, &sha) else {
            // it may only have been started again
            if h.rev == 0 {
                h.wanted = true;
                return NOT_NOW.into();
            }
            return NOT_THERE.into();
        };
        if n >= pieces(size) {
            return NOT_THERE.into();
        }
        let mut m = b.to_vec();
        if sums {
            let Some(s) = h.sums.iter().find(|s| s.0 == sha).map(|s| s.1.clone()) else {
                if !h.count.contains(&sha) && h.count.len() < MOST_COUNTED {
                    h.count.push_back(sha);
                }
                return NOT_NOW.into();
            };
            m[0] = SUMS;
            m.extend(s.chunks(32).skip(n as usize).take(SUMS_AT_ONCE).flatten());
            return m;
        }
        drop(h);
        let at = number(37) as u64;
        let whole = piece_size(size, n);
        if at >= whole {
            return NOT_THERE.into();
        }
        m[0] = FILE;
        let much = (whole - at).min(PIECE_SIZE as u64);
        let read = self::open(&path, size).and_then(|mut f| {
            f.seek(SeekFrom::Start(n as u64 * CHUNK + at))?;
            f.take(much).read_to_end(&mut m)
        });
        if read.is_ok_and(|n| n as u64 == much) { m } else { NOT_THERE.into() }
    }

    /// Called again and again. `stop`: nothing is read now; `claim` and `unclaim`: nothing else is installed meanwhile, and nobody is
    /// there; `free`: still nobody.
    pub fn work(&self, stop: &dyn Fn() -> bool, claim: &dyn Fn() -> bool, unclaim: &dyn Fn(), free: &dyn Fn() -> bool) {
        if stop() {
            return;
        }
        if std::mem::take(&mut lock(&self.has).wanted) {
            lock(&self.has).listing = true;
            let all = catch_unwind(AssertUnwindSafe(|| self.with.list(stop))).unwrap_or_else(|_| Some(vec![]));
            let mut h = lock(&self.has);
            let Some(all) = all else {
                (h.wanted, h.listing) = (true, false);
                return;
            };
            let paths = all.iter().filter_map(|g| Some((g.give.sha256.clone(), (g.path.clone()?, g.give.size)))).collect();
            let list = tame_list(all.into_iter().map(|g| g.give).collect());
            (h.list, h.paths, h.listing) = (Arc::new(list), paths, false);
            h.rev = h.rev.wrapping_add(1).max(1);
        }
        let count = lock(&self.has).count.front().cloned();
        if let Some(sha) = count {
            let file = self.path(&lock(&self.has), &sha);
            let r = file.map(|(p, size)| count_pieces(&p, size, stop));
            let mut h = lock(&self.has);
            match r {
                // it goes on once nobody plays
                Some(Err(e)) if e.kind() == ErrorKind::Interrupted => return,
                Some(Ok(s)) => {
                    h.sums.truncate(MOST_COUNTED - 1);
                    h.sums.insert(0, (sha.clone(), Arc::new(s)));
                }
                // the next question says that it isn't there
                _ => { h.paths.remove(&sha); }
            }
            h.count.retain(|s| *s != sha);
        }
        self.pack(stop, claim, unclaim, free);
        let old = std::fs::metadata(self.packed()).and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|d| d > KEPT));
        if old {
            self.unpack(&mut lock(&self.has));
        }
    }

    fn pack(&self, stop: &dyn Fn() -> bool, claim: &dyn Fn() -> bool, unclaim: &dyn Fn(), free: &dyn Fn() -> bool) {
        let Some((by, name)) = lock(&self.has).make.clone() else { return };
        let busy = || {
            let b = self.with.busy();
            lock(&self.has).waits = b;
            b
        };
        if busy() || !claim() {
            return;
        }
        let ends = || stop() || !free() || busy() || !lock(&self.has).make.as_ref().is_some_and(|m| m.0 == by && m.1 == name);
        let new = self.new();
        let _ = std::fs::remove_file(&new);
        let progress = |p: u8| lock(&self.has).percent = p.min(100);
        let made = catch_unwind(AssertUnwindSafe(|| self.with.make(&name, &new, &progress, &ends))).unwrap_or(Err(Why::NotInstalled));
        // its checksum and those of its pieces, which the desk asks for next, in one reading
        let made = made.and_then(|()| count_all(&new, &ends).map_err(|_| Why::Disk));
        // somebody came, or it isn't wanted any more
        let given_up = ends();
        unclaim();
        let mut h = lock(&self.has);
        h.percent = 0;
        let r = match made {
            _ if !h.make.as_ref().is_some_and(|m| m.0 == by && m.1 == name) => Err(None),
            Err(_) if given_up => Err(None),
            Err(why) => Err(Some(why)),
            Ok((sha256, size, sums)) => {
                let p = Packed { by: crate::hex(&by), made: Made { name: name.clone(), size, sha256 } };
                std::fs::rename(&new, self.packed()).map_err(|e| e.to_string()).and_then(|()| store::write_json(&self.note(), &p)).map(|()| p).map_err(|e| {
                    crate::log(e);
                    Some(Why::Disk)
                }).inspect(|p| {
                    h.sums.retain(|s| s.0 != p.made.sha256);
                    h.sums.truncate(MOST_COUNTED - 1);
                    h.sums.insert(0, (p.made.sha256.clone(), Arc::new(sums)));
                })
            }
        };
        match r {
            Ok(p) => (h.made, h.make) = (Some(p), None),
            Err(Some(why)) => (h.failed, h.make) = (Some((name, why)), None),
            Err(None) => {}
        }
        drop(h);
        let _ = std::fs::remove_file(&new);
    }
}

fn count_pieces(path: &Path, size: u64, stop: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    let mut f = open(path, size)?;
    let mut out = Vec::new();
    let mut buf = Vec::new();
    for n in 0..pieces(size) {
        if stop() {
            return Err(ErrorKind::Interrupted.into());
        }
        buf.clear();
        (&mut f).take(CHUNK).read_to_end(&mut buf)?;
        if buf.len() as u64 != piece_size(size, n) {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        out.extend(Sha256::digest(&buf));
    }
    Ok(out)
}

/// The checksum of a file, its size, and the checksums of its pieces.
fn count_all(path: &Path, stop: &dyn Fn() -> bool) -> Result<(String, u64, Vec<u8>)> {
    let mut f = std::fs::File::open(path)?;
    let (mut all, mut sums, mut size, mut buf) = (Sha256::new(), Vec::new(), 0, Vec::new());
    loop {
        if stop() {
            return Err(ErrorKind::Interrupted.into());
        }
        buf.clear();
        let n = (&mut f).take(CHUNK).read_to_end(&mut buf)?;
        if n == 0 {
            return Ok((crate::hex(&all.finalize()), size, sums));
        }
        all.update(&buf);
        sums.extend(Sha256::digest(&buf));
        size += n as u64;
    }
}

/// What can be shown and compared, each thing once.
fn tame_list(all: Vec<Give>) -> Vec<Give> {
    let mut seen = HashSet::new();
    let right = |g: &Give| match g.kind {
        GiveKind::Unknown => false,
        GiveKind::Game => is_game(&g.name) && g.sha256.is_empty() && g.size <= LARGEST_FILE,
        _ => is_name(&g.name) && g.size <= LARGEST_FILE && (g.sha256.is_empty() || is_sha(&g.sha256) && g.size > 0),
    };
    all.into_iter().take(2 * MOST_FILES).filter(right).filter(|g| seen.insert((g.kind == GiveKind::Game, if g.sha256.is_empty() { g.name.clone() } else { g.sha256.clone() }))).take(MOST_FILES / 2).map(|g| Give {
        title: crate::clean(&g.title, 120), version: crate::clean(&g.version, 80), runs_on: crate::clean(&g.runs_on, 40), ..g
    }).collect()
}
fn is_game(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && crate::clean(name, 200) == name
}

/// For the desk: what a station says about this, made safe.
pub(crate) fn tame(s: &mut GivesStatus) {
    s.making = s.making.take().filter(|m| is_game(&m.0)).map(|m| (m.0, m.1.min(100)));
    s.made = s.made.take().filter(|m| is_game(&m.name) && is_sha(&m.sha256) && (1..=LARGEST_FILE).contains(&m.size));
    s.failed = s.failed.take().filter(|f| is_game(&f.0));
}

/// What the program at the desk does with what comes. Called from one thread.
pub trait Fetches: Send + Sync + 'static {
    /// Whether this file is here, by its checksum. Answers quickly.
    fn here(&self, give: &Give) -> bool;
    /// Fetches a file that is all there; a game is a bundle. Its checksum is the one the station gave, and nothing else is known of it. It
    /// is deleted afterwards if it is still at `path`.
    fn take(&self, give: &Give, path: &Path) -> Put;
}

/// What a station can give, as far as the desk knows.
#[derive(Clone, Debug, PartialEq)]
pub enum Listing {
    Asking,
    /// Somebody plays there: it is asked again.
    Quiet,
    /// It can't be reached.
    Away,
    There(Arc<Vec<Give>>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Doing {
    /// The station can't be reached.
    Away,
    /// It waits until nobody plays there.
    Quiet,
    /// A game is being packed there, so far of 100.
    Packing(u8),
    Coming,
    Done,
}

/// A pull, for the desk to show.
#[derive(Clone, Debug)]
pub struct Pulling {
    pub key: Public,
    pub name: String,
    pub doing: Doing,
    /// What is coming, or being packed.
    pub what: Option<Give>,
    pub have: u64,
    pub size: u64,
    pub done: u32,
    pub of: u32,
    pub failed: Vec<(Give, Why)>,
}

/// Kept on the disk until it is done with, so that it goes on after a restart.
#[derive(Serialize, Deserialize, Clone)]
struct Job {
    id: String,
    key: String,
    name: String,
    all: Vec<Give>,
    /// The games that are through, by their names, and why not.
    games: Vec<(String, Option<Why>)>,
    /// What didn't come of the files, by their checksums.
    #[serde(default)]
    files: Vec<(String, Why)>,
    /// The files are through: their list isn't given again, which would take the place of a game's that is coming.
    #[serde(default)]
    filed: bool,
    #[serde(default)]
    done: bool,
}
impl Job {
    fn key(&self) -> Public {
        digits(&self.key)
    }
    fn next_game(&self) -> Option<&Give> {
        self.all.iter().find(|g| g.kind == GiveKind::Game && !self.games.iter().any(|d| d.0 == g.name))
    }
}

/// Turns the calls of the receiving part into those of the program.
struct Between {
    with: Arc<dyn Fetches>,
    of: Mutex<HashMap<String, Give>>,
}
impl Files for Between {
    fn look(&self, f: &SharedFile) -> Look {
        let g = lock(&self.of).get(&f.sha256).cloned();
        match g {
            Some(g) if g.kind != GiveKind::Game && self.with.here(&g) => Look::Here,
            Some(_) => Look::Lacking,
            None => Look::NoUse,
        }
    }
    fn take(&self, f: &SharedFile, path: &Path) -> Put {
        let g = lock(&self.of).get(&f.sha256).cloned();
        g.map_or(Put::Wrong("nobody asked for it".into()), |g| self.with.take(&g, path))
    }
}

/// The desk's side.
pub(crate) struct Puller {
    file: PathBuf,
    keep: Keep,
    between: Arc<Between>,
    job: Mutex<Option<Job>>,
    shown: Mutex<Option<(Doing, Option<Give>)>>,
    lists: Mutex<HashMap<Public, (u32, Listing)>>,
    began: Instant,
    me: OnceLock<Weak<Inner>>,
}

const TICK: Duration = Duration::from_millis(300);
const ANSWER: Duration = Duration::from_secs(20);
/// Pieces that are on their way at once.
const AHEAD: usize = 8;
/// So often a file may come wrong.
const MOST_WRONG: u32 = 5;
const MOST_FAILED: u32 = 5;
/// A packed game may be twice as large as was said, and this much more.
const ROOM_MORE: u64 = 64 << 20;

/// How a piece came.
enum Came {
    Yes,
    NotNow,
    Not(Why),
}

fn shared(g: &Give) -> SharedFile {
    let (name, kind) = match g.kind {
        GiveKind::Own => (g.name.clone(), FileKind::Own),
        GiveKind::Game => ("game".into(), FileKind::Unknown),
        _ => (g.name.clone(), FileKind::Published),
    };
    SharedFile { sha256: g.sha256.clone(), size: g.size, name, version: g.version.clone(), kind }
}

impl Puller {
    fn save(&self, j: &Option<Job>) {
        let r = match j {
            Some(j) => serde_json::to_vec(j).map_err(|e| e.to_string()).and_then(|b| store::write(&self.file, &b)),
            None => {
                let _ = std::fs::remove_file(&self.file);
                Ok(())
            }
        };
        r.unwrap_or_else(crate::log);
    }
    fn is(&self, id: &str) -> bool {
        lock(&self.job).as_ref().is_some_and(|j| j.id == id && !j.done)
    }
    fn show(&self, inner: &Inner, d: Doing, what: Option<&Give>) {
        let new = Some((d, what.cloned()));
        let mut s = lock(&self.shown);
        if *s != new {
            *s = new;
            drop(s);
            (inner.wake)();
        }
    }
    fn change(&self, id: &str, f: impl FnOnce(&mut Job)) {
        let mut j = lock(&self.job);
        if let Some(x) = j.as_mut().filter(|j| j.id == id) {
            f(x);
            self.save(&j);
        }
    }

    fn work(&self) {
        let mut wait = TICK;
        loop {
            std::thread::sleep(wait);
            let Some(inner) = self.me.get().and_then(|m| m.upgrade()).filter(|i| !i.closed()) else { return };
            let Some(job) = lock(&self.job).clone().filter(|j| !j.done) else {
                wait = TICK;
                continue;
            };
            let Some(line) = inner.line(&job.key()) else {
                self.stop();
                continue;
            };
            match self.go(&inner, &line, &job) {
                Ok(()) => wait = TICK,
                Err(e) => {
                    if e.kind() == ErrorKind::Other || e.kind() == ErrorKind::InvalidData {
                        crate::log(format_args!("fetching from a station: {e}"));
                    }
                    self.show(&inner, Doing::Away, None);
                    wait = (wait * 2).min(Duration::from_secs(5));
                }
            }
        }
    }

    fn go(&self, inner: &Inner, line: &Line, job: &Job) -> Result<()> {
        let mut c = inner.reach(line)?;
        if status(&mut c)?.gives.is_none_or(|g| g.version != crate::GIVES) {
            return Err(Error::other("it gives nothing"));
        }
        let files: Vec<Give> = job.all.iter().filter(|g| g.kind != GiveKind::Game).cloned().collect();
        let filed = lock(&self.job).as_ref().is_some_and(|j| j.id == job.id && j.filed);
        if !files.is_empty() && !filed {
            let Some(out) = self.fetch(inner, line, &mut c, job, "f", &files)? else { return Ok(()) };
            let not = out.into_iter().filter_map(|(sha, r)| Some((sha, r.err()?))).collect();
            self.change(&job.id, |j| (j.files, j.filed) = (not, true));
        }
        loop {
            let Some((n, g)) = lock(&self.job).as_ref().filter(|j| j.id == job.id).and_then(|j| Some((j.games.len(), j.next_game()?.clone()))) else { break };
            let Some(r) = self.game(inner, line, &mut c, job, n, &g)? else { return Ok(()) };
            ask(&mut c, &Request::Made { name: g.name.clone() })?;
            self.change(&job.id, |j| j.games.push((g.name.clone(), r.err())));
        }
        self.show(inner, Doing::Done, None);
        self.change(&job.id, |j| j.done = true);
        self.keep.forget(&job.key());
        (inner.wake)();
        Ok(())
    }

    /// None when it was stopped.
    fn game(&self, inner: &Inner, line: &Line, c: &mut Channel, job: &Job, n: usize, g: &Give) -> Result<Option<std::result::Result<(), Why>>> {
        let (mut tries, mut asks) = (0, true);
        let make = Request::Make { name: g.name.clone() };
        let made = loop {
            if inner.closed() || !self.is(&job.id) {
                let _ = ask(c, &Request::Made { name: g.name.clone() });
                return Ok(None);
            }
            let a = ask(c, if asks { &make } else { &Request::Status })?;
            match a.why {
                None | Some(Why::Busy) => {}
                Some(why) => return Ok(Some(Err(why))),
            }
            let Some(mut s) = a.status.gives else { return Err(Error::other("it gives nothing")) };
            tame(&mut s);
            if let Some(m) = s.made.filter(|m| m.name == g.name) {
                break m;
            }
            let mine = s.making.as_ref().is_some_and(|m| m.0 == g.name);
            let failed = s.failed.filter(|f| !asks && !mine && f.0 == g.name);
            if let Some((_, why)) = failed {
                tries += 1;
                if tries >= 2 {
                    return Ok(Some(Err(why)));
                }
            }
            // also when it was busy with another, or was started again
            asks = !mine;
            let free = !s.quiet && a.status.state != State::Playing && a.status.session.is_none();
            self.show(inner, if free { Doing::Packing(s.making.map_or(0, |m| m.1)) } else { Doing::Quiet }, Some(g));
            std::thread::sleep(TICK);
        };
        // the size that the owner was shown is only about right, but never so wrong
        if made.size > g.size.saturating_mul(2).saturating_add(ROOM_MORE) {
            return Ok(Some(Err(Why::TooLarge)));
        }
        let one = Give { sha256: made.sha256.clone(), size: made.size, ..g.clone() };
        let out = self.fetch(inner, line, c, job, &format!("g{n}"), &[one])?;
        // (closed, it goes on later with what is packed)
        if out.is_none() && !inner.closed() {
            ask(c, &Request::Made { name: g.name.clone() })?;
        }
        Ok(out.map(|o| o.into_iter().next().map_or(Err(Why::Gone), |o| o.1)))
    }

    /// Fetches these files, all of them in one list: how each went, or None when it was stopped.
    fn fetch(&self, inner: &Inner, line: &Line, c: &mut Channel, job: &Job, part: &str, all: &[Give]) -> Result<Option<Vec<(String, std::result::Result<(), Why>)>>> {
        let (key, id) = (job.key(), format!("{}-{part}", job.id));
        *lock(&self.between.of) = all.iter().map(|g| (g.sha256.clone(), g.clone())).collect();
        let ms = self.began.elapsed().as_millis() as u64;
        let list = FileList { id: id.clone(), from: 0, of: all.len() as u32, files: all.iter().map(shared).collect(), at: Moment { start: String::new(), ms } };
        self.keep.plan(&key, list, ms, ms).map_err(|w| Error::other(format!("{w:?}")))?;
        let mut wrong: HashMap<String, u32> = HashMap::new();
        let mut heard = Instant::now();
        loop {
            if inner.closed() || !self.is(&job.id) {
                return Ok(None);
            }
            let s = self.keep.status();
            if s.plan == id && matches!(s.step, Step::Done | Step::Idle) {
                return Ok(Some(self.keep.through().into_iter().map(|(sha, r)| (sha, r.unwrap_or(Err(Why::Unknown)))).collect()));
            }
            let need = s.needs.first().and_then(|n| Some((n.clone(), all.iter().find(|g| g.sha256 == n.sha256)?)));
            let Some((need, g)) = need else {
                if heard.elapsed() > Duration::from_secs(5) {
                    status(c)?;
                    heard = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let came = if need.sums { self.sums(c, &key, g)? } else { self.pieces(inner, line, c, &key, g, &need.pieces, &job.id)? };
            heard = Instant::now();
            match came {
                Came::Yes => self.show(inner, Doing::Coming, Some(g)),
                Came::NotNow => {
                    let quiet = status(c)?.gives.is_some_and(|s| s.quiet);
                    self.show(inner, if quiet { Doing::Quiet } else { Doing::Coming }, Some(g));
                    std::thread::sleep(if quiet { Duration::from_secs(1) } else { TICK });
                }
                Came::Not(why) => {
                    let n = wrong.entry(g.sha256.clone()).or_default();
                    *n += 1;
                    if why == Why::Gone || *n >= MOST_WRONG {
                        self.keep.without(&key, &[(g.sha256.clone(), why)]);
                    }
                }
            }
        }
    }

    fn sums(&self, c: &mut Channel, key: &Public, g: &Give) -> Result<Came> {
        let of = pieces(g.size);
        // the only piece is the file itself
        if of == 1 {
            let mut m = vec![SUMS];
            m.extend(digits(&g.sha256));
            m.extend(0u32.to_be_bytes());
            m.extend(digits(&g.sha256));
            return Ok(self.keep.sums(key, &m).why.map_or(Came::Yes, Came::Not));
        }
        let mut from = 0;
        while from < of {
            let mut m = vec![GIVE_SUMS];
            m.extend(digits(&g.sha256));
            m.extend(from.to_be_bytes());
            c.send_bytes(&m)?;
            let b = c.read_bytes(Instant::now() + ANSWER)?;
            m[0] = SUMS;
            match b {
                b if b == NOT_NOW => return Ok(Came::NotNow),
                b if b == NOT_THERE => return Ok(Came::Not(Why::Gone)),
                b if b.starts_with(&m) && b.len() == m.len() + 32 * ((of - from) as usize).min(SUMS_AT_ONCE) => {
                    let t = self.keep.sums(key, &b);
                    if t.why.is_some() || t.have <= from as u64 {
                        return Ok(Came::Not(t.why.unwrap_or(Why::WrongFile)));
                    }
                    from = t.have as u32;
                }
                _ => return Ok(Came::Not(Why::WrongFile)),
            }
        }
        Ok(Came::Yes)
    }

    #[allow(clippy::too_many_arguments)]
    fn pieces(&self, inner: &Inner, line: &Line, c: &mut Channel, key: &Public, g: &Give, some: &[u32], id: &str) -> Result<Came> {
        let mut asks = some.iter().flat_map(|n| (0..piece_size(g.size, *n)).step_by(PIECE_SIZE).map(move |at| (*n, at)));
        let mut on_way: VecDeque<(Vec<u8>, u64)> = VecDeque::new();
        let mut end = Came::Yes;
        loop {
            // nothing more is asked for once something isn't right; what is on its way still has to be read
            let goes = matches!(end, Came::Yes) && !inner.closed() && self.is(id);
            while let Some((n, at)) = asks.next().filter(|_| goes) {
                let much = (piece_size(g.size, n) - at).min(PIECE_SIZE as u64);
                inner.pace.wait(much, if inner.any_plays() || line.plays() { inner.pace.gentle() } else { FAST });
                let mut m = vec![GIVE_PIECE];
                m.extend(digits(&g.sha256));
                m.extend(n.to_be_bytes());
                m.extend((at as u32).to_be_bytes());
                c.send_bytes(&m)?;
                m[0] = FILE;
                on_way.push_back((m, much));
                if on_way.len() >= AHEAD {
                    break;
                }
            }
            let Some((head, much)) = on_way.pop_front() else { return Ok(end) };
            let b = c.read_bytes(Instant::now() + ANSWER)?;
            if !matches!(end, Came::Yes) {
                continue;
            }
            end = match b {
                b if b == NOT_NOW => Came::NotNow,
                b if b == NOT_THERE => Came::Not(Why::Gone),
                b if b.starts_with(&head) && b.len() as u64 == head.len() as u64 + much => match self.keep.chunk(key, &b).why {
                    None => Came::Yes,
                    Some(why) => Came::Not(why),
                },
                _ => Came::Not(Why::WrongFile),
            };
        }
    }

    fn stop(&self) {
        let mut j = lock(&self.job);
        if let Some(j) = j.take() {
            self.keep.forget(&j.key());
        }
        self.save(&j);
        *lock(&self.shown) = None;
    }

    /// Asks a station what it has, until that is known or nobody wants to know any more.
    fn list(&self, inner: &Inner, key: &Public, turn: u32) -> Result<bool> {
        let set = |l: Listing| {
            let mut all = lock(&self.lists);
            let mine = all.get_mut(key).filter(|x| x.0 == turn);
            let there = mine.is_some();
            if let Some(x) = mine.filter(|x| x.1 != l) {
                x.1 = l;
                drop(all);
                (inner.wake)();
            }
            there
        };
        let line = inner.line(key).ok_or(ErrorKind::NotFound)?;
        let go = || -> Result<bool> {
            let mut c = inner.reach(&line)?;
            let before = status(&mut c)?.gives.ok_or(ErrorKind::NotFound)?.rev;
            ask(&mut c, &Request::Gives { from: 0, anew: true })?;
            loop {
                let s = status(&mut c)?.gives.ok_or(ErrorKind::NotFound)?;
                if !s.listing && s.rev != before {
                    break;
                }
                if inner.closed() || !set(if s.quiet { Listing::Quiet } else { Listing::Asking }) {
                    return Ok(true);
                }
                std::thread::sleep(TICK);
            }
            // how many it has said, and those of them that can be right: nothing else is kept meanwhile
            let (mut all, mut said, mut rev) = (Vec::new(), 0, None);
            loop {
                let p = ask(&mut c, &Request::Gives { from: said as u32, anew: false })?.gives.ok_or(ErrorKind::InvalidData)?;
                if *rev.get_or_insert(p.rev) != p.rev || p.from as usize != said || p.of as usize > MOST_FILES {
                    return Err(ErrorKind::InvalidData.into());
                }
                let last = p.list.is_empty();
                said += p.list.len();
                let room = (MOST_FILES / 2).saturating_sub(all.len());
                all.extend(tame_list(p.list).into_iter().take(room));
                if last || said >= p.of as usize {
                    break;
                }
            }
            set(Listing::There(Arc::new(tame_list(all))));
            Ok(true)
        };
        go().inspect_err(|_| { set(Listing::Away); })
    }
}

fn ask(c: &mut Channel, r: &Request) -> Result<Answer> {
    c.send(r)?;
    c.read(Instant::now() + ANSWER)
}
fn status(c: &mut Channel) -> Result<Status> {
    ask(c, &Request::Status).map(|a| a.status)
}

impl crate::owner::View {
    /// Whether this desk can fetch what the station has.
    pub fn gives(&self) -> bool {
        self.status.as_ref().and_then(|s| s.gives.as_ref()).is_some_and(|g| g.version == crate::GIVES)
    }
}

impl Console {
    /// Lets this desk fetch what stations have. One that wasn't through goes on. `dir`: a folder of its own.
    pub fn takes(&self, dir: &Path, with: Arc<dyn Fetches>) -> std::result::Result<(), String> {
        store::folder(dir)?;
        let between = Arc::new(Between { with, of: Mutex::default() });
        let file = dir.join("pull.json");
        let job = store::read_large::<Job>(&file).unwrap_or_else(|e| { crate::log(e); None });
        let p = Arc::new(Puller {
            keep: Keep::open(Keeping { dir: dir.join("coming"), with: between.clone() })?,
            file, between, job: Mutex::new(job), shown: Mutex::default(), lists: Mutex::default(), began: Instant::now(), me: OnceLock::new(),
        });
        let _ = p.me.set(Arc::downgrade(&self.inner));
        if self.inner.puller.set(p.clone()).is_err() {
            return Err("it does already".into());
        }
        let k = p.clone();
        std::thread::Builder::new().name("arcade-pulled".into()).spawn(move || loop {
            let ends = || k.me.get().and_then(|m| m.upgrade()).is_none_or(|i| i.closed());
            if ends() {
                return;
            }
            k.keep.work(ends);
            std::thread::sleep(Duration::from_millis(100));
        }).map_err(|e| e.to_string())?;
        std::thread::Builder::new().name("arcade-pull".into()).spawn(move || p.work()).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Has a station say what it can give; [`Console::given_by`] says how far that is.
    pub fn ask_gives(&self, key: &Public) {
        let Some(p) = self.inner.puller.get().cloned() else { return };
        let turn = {
            let mut l = lock(&p.lists);
            let turn = l.get(key).map_or(1, |x| x.0.wrapping_add(1));
            l.insert(*key, (turn, Listing::Asking));
            turn
        };
        let (inner, key) = (Arc::downgrade(&self.inner), *key);
        let r = std::thread::Builder::new().name("arcade-gives".into()).spawn(move || {
            for n in 0..MOST_FAILED {
                std::thread::sleep(Duration::from_millis(if n == 0 { 0 } else { 1000 }));
                let Some(i) = inner.upgrade().filter(|i| !i.closed()) else { return };
                if p.list(&i, &key, turn).is_ok() {
                    return;
                }
            }
        });
        if let Err(e) = r {
            crate::log(e);
        }
    }
    pub fn given_by(&self, key: &Public) -> Option<Listing> {
        lock(&self.inner.puller.get()?.lists).get(key).map(|l| l.1.clone())
    }
    /// Nobody looks at it any more.
    pub fn forget_gives(&self, key: &Public) {
        if let Some(p) = self.inner.puller.get() {
            lock(&p.lists).remove(key);
        }
    }

    /// Fetches these from a station: things of its list. False while another pull is on, or when there is nothing to fetch.
    pub fn pull(&self, key: &Public, all: Vec<Give>) -> bool {
        let (Some(p), Some(line)) = (self.inner.puller.get(), self.inner.line(key)) else { return false };
        let mut all = tame_list(all);
        all.retain(|g| g.kind == GiveKind::Game || !g.sha256.is_empty());
        let mut j = lock(&p.job);
        if all.is_empty() || j.as_ref().is_some_and(|j| !j.done) {
            return false;
        }
        *j = Some(Job { id: crate::hex(&crate::random::<8>()), key: crate::hex(key), name: line.name(), all, games: vec![], files: vec![], filed: false, done: false });
        *lock(&p.shown) = None;
        p.save(&j);
        true
    }
    pub fn stop_pull(&self) {
        if let Some(p) = self.inner.puller.get() {
            p.stop();
        }
    }
    /// The pull that is on, or the last one until [`Console::stop_pull`].
    pub fn pulling(&self) -> Option<Pulling> {
        let p = self.inner.puller.get()?;
        let j = lock(&p.job).clone()?;
        let (doing, what) = if j.done { (Doing::Done, None) } else { lock(&p.shown).clone().unwrap_or((Doing::Away, None)) };
        let s = p.keep.status();
        let of_files = s.plan == format!("{}-f", j.id);
        let is_game = |g: &&Give| g.kind == GiveKind::Game;
        let (mut have, mut done, mut size, mut failed) = (0, 0, 0, vec![]);
        for g in &j.all {
            size += g.size;
            if is_game(&g) {
                match j.games.iter().find(|d| d.0 == g.name) {
                    Some((_, why)) => {
                        (have, done) = (have + g.size, done + 1);
                        failed.extend(why.map(|w| (g.clone(), w)));
                    }
                    None if !of_files && !j.done && what.as_ref().is_some_and(|w| w.name == g.name) => have += s.have.min(g.size),
                    None => {}
                }
            } else if let Some((_, why)) = j.files.iter().find(|f| f.0 == g.sha256) {
                failed.push((g.clone(), *why));
            }
        }
        let files = j.all.iter().filter(|g| !is_game(g));
        if of_files && !j.done {
            have += s.have;
            done += s.done;
        } else if j.done || what.as_ref().is_some_and(|w| w.kind == GiveKind::Game) {
            for g in files {
                (have, done) = (have + g.size, done + 1);
            }
        }
        Some(Pulling { key: j.key(), name: j.name, doing, what, have: have.min(size), size, done, of: j.all.len() as u32, failed })
    }
}
