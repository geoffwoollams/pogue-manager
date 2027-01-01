//! Customers' saves at a station: what came of them from the desk, and what the desk hasn't fetched yet.
//!
//! Each customer has a folder, with the files by their checksums and `state.json`, which says what counts. A save is in it only
//! once all its files are on the disk, and what waits for the desk goes only when the desk says that it has it.
use crate::message::*;
use crate::saves::*;
use crate::{lock, store};
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Left free on the disk.
const SPARE: u64 = 512 << 20;
/// What the desk has already stays for a while, so that it needn't be sent again.
const STAYS_SECS: u64 = 30 * 24 * 3600;
const STAYS_BYTES: u64 = 20 << 30;
/// A session waits so long for the desk before it says so.
const NO_DESK: Duration = Duration::from_secs(20);
/// And so long for what another station has.
const NO_OTHERS: Duration = Duration::from_secs(20);
/// What a station lacks is said in pieces.
const LACKS_AT_ONCE: usize = 300;
/// What waits is said in pieces too.
const WAITS_AT_ONCE: usize = 50;
/// In the name of a folder that is being deleted, after the customer.
const GONE: &str = ".gone-";
/// A save that changes while it is copied is copied again so often.
const TRIES: u32 = 3;

/// A game's saves as the program has them.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Saved {
    /// The same for this game at every station: at most [`LONGEST_GAME`] bytes.
    pub game: String,
    pub title: String,
    /// What a file in it needs to be used again, as "ps2 2.4". It comes back as it was.
    pub made_with: String,
}

/// What became of them.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct KeptNow {
    /// False: they are as they were.
    pub changed: bool,
    pub files: usize,
    pub bytes: u64,
    /// These aren't kept: links, devices, whatever can be run, names that can't be used.
    pub left_out: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NotKept {
    /// The visitor isn't a customer: nothing is kept of them.
    Visitor,
    /// More than their owner allows for one game.
    TooLarge,
    NoRoom,
    /// In English, for the log.
    Failed(String),
}

/// A customer who is here.
#[derive(Clone, Debug, PartialEq)]
pub struct Here {
    pub id: String,
    pub name: String,
    /// What was kept of what they chose.
    pub settings: BTreeMap<String, Value>,
    /// False: the session began without what the desk has.
    pub came: bool,
    pub saves: Vec<Came>,
}

/// The saves of one game, to be put in their places. The files belong to this crate: copy them.
#[derive(Clone, Debug, PartialEq)]
pub struct Came {
    pub game: String,
    pub title: String,
    pub made_with: String,
    pub files: Vec<CameFile>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameFile {
    /// Within the save. It can't lead out of it.
    pub path: String,
    pub file: PathBuf,
    /// When it was last changed, in milliseconds since 1970.
    pub time: i64,
}

/// A save, or with an empty `game` the settings, that waits for the desk.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Waits {
    id: String,
    session: String,
    game: String,
    save: Blob,
    /// What it was before, by the checksum of its list.
    base: Option<String>,
    at: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
struct State {
    who: Option<Who>,
    /// In seconds since 1970.
    used: u64,
    /// The last session, and whether what the desk has came for it.
    session: String,
    came: bool,
    all: Option<Blob>,
    /// The last of each game that the desk has or gets, in this session.
    last: BTreeMap<String, Blob>,
    waiting: Vec<Waits>,
}

/// What comes from the desk for a session.
struct Bringing {
    session: String,
    since: Instant,
    /// When the desk last said something of it.
    heard: Option<Instant>,
    /// Since when the desk waits for another station.
    others: Option<Instant>,
    failed: Option<NotReady>,
    all: Option<Blob>,
    missing: VecDeque<(Blob, bool)>,
    /// The lists that aren't here yet.
    lists: HashSet<Blob>,
    size: u64,
    got: u64,
}

struct Shelf {
    dir: PathBuf,
    state: State,
    blobs: std::sync::Arc<Blobs>,
}

impl Shelf {
    fn save(&self, state: &State) -> Result<(), String> {
        store::write_json(&self.dir.join("state.json"), state)
    }
    /// All or nothing.
    fn change(&mut self, f: impl FnOnce(&mut State)) -> Result<(), String> {
        let mut new = self.state.clone();
        f(&mut new);
        self.save(&new)?;
        self.state = new;
        Ok(())
    }
    fn is_desks(&self, desk: &str) -> bool {
        self.state.who.as_ref().is_some_and(|w| w.desk == desk)
    }

}

/// What is still spoken of. It reads the lists, which can take a while.
fn used(s: &State, blobs: &Blobs) -> HashSet<String> {
    let mut all = HashSet::new();
    let mut lists: Vec<Blob> = s.waiting.iter().map(|w| w.save.clone()).chain(s.last.values().cloned()).collect();
    if let Some(a) = &s.all {
        all.insert(a.sha256.clone());
        lists.extend(blobs.list(a).and_then(|b| serde_json::from_slice::<All>(&b).ok()).unwrap_or_default().games);
    }
    for l in lists {
        all.extend(blobs.save(&l).into_iter().flat_map(|s| s.files).map(|f| f.blob.sha256));
        all.insert(l.sha256);
    }
    all
}

#[derive(Default)]
struct Held {
    shelves: BTreeMap<String, Shelf>,
    /// The customers of the last sessions, the newest last: a session's saves are still taken while it ends.
    sessions: VecDeque<(String, String)>,
    /// Those that are over, but whose saves may still be on their way here.
    ending: Vec<(String, String)>,
    bringing: Option<Bringing>,
}

/// By what a file is known not to have changed: size, times, number.
type Look = (u64, i64, i64, i64, i64, u64);

pub(crate) struct Cupboard {
    dir: PathBuf,
    held: Mutex<Held>,
    /// One save is copied at a time, and nothing is cleared away meanwhile. Locked before `held`.
    copying: Mutex<HashMap<(String, String), Looks>>,
    /// How many are deleting folders now, whose room comes only then.
    deleting: Mutex<usize>,
    deleted: Condvar,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Gives a customer's folder another name, so that nobody has to wait while it is deleted.
fn aside(dir: &Path) -> Option<PathBuf> {
    let mut name = dir.as_os_str().to_owned();
    name.push(format!("{GONE}{}", crate::hex(&crate::random::<8>())));
    let to = PathBuf::from(name);
    if std::fs::rename(dir, &to).is_err() {
        // it goes at once, before the customer can have a new one
        let _ = std::fs::remove_dir_all(dir);
        return None;
    }
    Some(to)
}

pub(crate) fn is_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Cupboard {
    pub fn open(dir: PathBuf) -> Result<Cupboard, String> {
        store::folder(&dir)?;
        let mut held = Held::default();
        for f in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
            let id = f.file_name().to_string_lossy().into_owned();
            if id.split_once(GONE).is_some_and(|(id, _)| is_id(id)) {
                // it was being deleted
                let _ = std::fs::remove_dir_all(f.path());
            }
            if !is_id(&id) {
                continue;
            }
            match store::read_json::<State>(&f.path().join("state.json")) {
                Ok(Some(state)) if state.who.as_ref().is_some_and(|w| w.id == id) => {
                    if !state.session.is_empty() {
                        held.sessions.push_back((state.session.clone(), id.clone()));
                    }
                    held.shelves.insert(id, Shelf { state, blobs: std::sync::Arc::new(Blobs::open(f.path().join("files"))?), dir: f.path() });
                }
                // it never began
                Ok(_) => drop(std::fs::remove_dir_all(f.path())),
                Err(e) => {
                    // out of the way of what the desk gives of them the next time
                    let kept = dir.join(format!("{id}.damaged-{}", now()));
                    crate::log(format_args!("a customer's saves can't be read, and stay in {}: {e}", kept.display()));
                    std::fs::rename(f.path(), kept).unwrap_or_else(crate::log);
                }
            }
        }
        let c = Cupboard { dir, held: Mutex::new(held), copying: Mutex::default(), deleting: Mutex::default(), deleted: Condvar::new() };
        c.clear_away("", false);
        Ok(c)
    }

    /// Room is made of what the desk has too, but for this customer's.
    fn clear_away(&self, but: &str, all: bool) {
        let mut gone = vec![];
        let mut h = lock(&self.held);
        let mut old: Vec<(u64, String)> = h.shelves.iter().filter(|(id, s)| s.state.waiting.is_empty() && *id != but).map(|(id, s)| (s.state.used, id.clone())).collect();
        old.sort();
        old.reverse();
        let mut room = 0;
        for (used, id) in old {
            room += crate::saves::room(&h.shelves[&id].dir);
            if all || room > STAYS_BYTES || now().saturating_sub(used) > STAYS_SECS {
                let s = h.shelves.remove(&id).expect("it is there");
                h.sessions.retain(|x| x.1 != id);
                gone.extend(aside(&s.dir));
            }
        }
        *lock(&self.deleting) += 1;
        drop(h);
        self.delete(gone);
    }

    /// Deletes what was put aside, for which `deleting` was counted up while it was still held.
    fn delete(&self, gone: Vec<PathBuf>) {
        for d in gone {
            let _ = std::fs::remove_dir_all(d);
        }
        *lock(&self.deleting) -= 1;
        self.deleted.notify_all();
    }

    /// Room for so many bytes for this customer.
    fn make_room(&self, id: &str, bytes: u64) -> bool {
        let enough = || crate::update::free(&self.dir) >= bytes.saturating_add(SPARE);
        enough() || {
            self.clear_away(id, true);
            // what somebody else is deleting makes room too
            let mut n = lock(&self.deleting);
            while *n > 0 {
                n = self.deleted.wait(n).unwrap_or_else(|e| e.into_inner());
            }
            drop(n);
            enough()
        }
    }

    /// The customer is here: what the desk has of them is to come, unless `new`: then there is nothing yet.
    pub fn begin(&self, session: &str, who: &Who, new: bool) -> Result<(), String> {
        let mut h = lock(&self.held);
        if !is_id(&who.id) {
            return Err("no customer".into());
        }
        if !h.shelves.contains_key(&who.id) {
            let dir = self.dir.join(&who.id);
            let shelf = Shelf { blobs: std::sync::Arc::new(Blobs::open(dir.join("files"))?), state: State::default(), dir };
            h.shelves.insert(who.id.clone(), shelf);
        }
        let s = h.shelves.get_mut(&who.id).expect("it is there");
        if s.state.who.as_ref().is_some_and(|w| w.desk != who.desk) {
            return Err("another desk's customer".into());
        }
        let goes_on = s.state.session == session;
        s.change(|s| {
            (s.who, s.used) = (Some(who.clone()), now());
            if !goes_on {
                (s.session, s.came) = (session.into(), false);
                s.last.clear();
            }
        })?;
        h.sessions.retain(|x| x.0 != session);
        h.sessions.push_back((session.into(), who.id.clone()));
        while h.sessions.len() > 20 {
            h.sessions.pop_front();
        }
        h.bringing = (!new).then(|| Bringing { session: session.into(), since: Instant::now(), heard: None, others: None, failed: None, all: None, missing: VecDeque::new(), lists: HashSet::new(), size: 0, got: 0 });
        Ok(())
    }

    /// The session begins without what the desk has: it doesn't count as having been here.
    pub fn without(&self, session: &str) {
        let mut h = lock(&self.held);
        if h.bringing.as_ref().is_some_and(|b| b.session == session) {
            h.bringing = None;
        }
        if let Some(s) = h.shelves.values_mut().find(|s| s.state.session == session && s.state.came) {
            s.change(|s| {
                s.came = false;
                s.last.clear();
            }).unwrap_or_else(crate::log);
        }
    }

    /// A session is over; what it has to keep is kept from now on until [`Self::ended`].
    pub fn ends(&self, session: &str) {
        let mut h = lock(&self.held);
        if let Some(x) = h.sessions.iter().find(|x| x.0 == session).cloned() {
            h.ending.push(x);
        }
    }

    /// A session is over, and what it kept is safe: what isn't needed any more goes.
    pub fn ended(&self, session: &str) {
        lock(&self.held).ending.retain(|x| x.0 != session);
        let mut seen = lock(&self.copying);
        seen.retain(|k, _| k.0 != session);
        if lock(&self.held).bringing.as_ref().is_some_and(|b| b.session == session) {
            lock(&self.held).bringing = None;
        }
        drop(seen);
        self.sweep(session);
        self.clear_away("", false);
    }

    /// Deletes this session's customer's files that nothing speaks of any more, unless something is being copied or comes.
    fn sweep(&self, session: &str) {
        let Ok(_copying) = self.copying.try_lock() else { return };
        // the lists are read while nobody waits for it, and nothing goes unless all is still as it was then
        let of = |h: &Held| {
            let s = h.shelves.iter().find(|(_, s)| s.state.session == session).filter(|_| h.bringing.as_ref().is_none_or(|b| b.session != session))?;
            Some((s.0.clone(), s.1.state.clone(), s.1.blobs.clone()))
        };
        let Some((id, state, blobs)) = of(&lock(&self.held)) else { return };
        let used = used(&state, &blobs);
        let h = lock(&self.held);
        if h.bringing.as_ref().is_none_or(|b| b.session != session) && h.shelves.get(&id).is_some_and(|s| s.state == state && std::sync::Arc::ptr_eq(&s.blobs, &blobs)) {
            blobs.keep_only(&used);
        }
    }

    // ------------------------------------------------------------------------------------------------------ from the desk

    /// How far it is, or why it doesn't go on.
    pub fn how_far(&self) -> Option<(String, Preparing)> {
        let mut h = lock(&self.held);
        let b = h.bringing.as_mut()?;
        if b.failed.is_none() && b.heard.unwrap_or(b.since).elapsed() > NO_DESK {
            b.failed = Some(NotReady::NoDesk);
        }
        let percent = (b.size > 0).then(|| (b.got.min(b.size) * 100 / b.size) as u8);
        let secs = b.since.elapsed().as_secs();
        let secs_left = (secs >= 3 && b.got > 0 && b.size > 0).then(|| (b.size.saturating_sub(b.got) as u128 * secs as u128 / b.got as u128).min(u32::MAX as u128) as u32);
        Some((b.session.clone(), Preparing { percent, secs_left, failed: b.failed }))
    }

    /// The session that waits for what the desk has.
    pub fn wants(&self) -> Option<String> {
        lock(&self.held).bringing.as_ref().map(|b| b.session.clone())
    }

    /// The desk says what there is: what of it isn't here. Nothing: all is, and the session can begin.
    pub fn bring(&self, desk: &str, session: &str, all: Option<&Blob>, cant: bool) -> Result<Vec<(Blob, u64)>, Why> {
        if let Some(all) = all {
            self.look_at(desk, session, all);
        }
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        let Some(b) = h.bringing.as_mut().filter(|b| b.session == session) else { return Err(Why::Overtaken) };
        let Some(s) = h.shelves.values_mut().find(|s| s.state.session == session && s.is_desks(desk)) else { return Err(Why::Overtaken) };
        b.heard = Some(Instant::now());
        b.failed = b.failed.filter(|f| *f != NotReady::NoDesk);
        // it is there, and has to wait for something itself
        let Some(all) = all else {
            if cant {
                (b.failed, b.all) = (Some(NotReady::Damaged), None);
            } else if b.others.get_or_insert_with(Instant::now).elapsed() > NO_OTHERS && b.failed.is_none() {
                b.failed = Some(NotReady::Elsewhere);
            }
            return Ok(vec![]);
        };
        b.others = None;
        b.failed = b.failed.filter(|f| *f != NotReady::Elsewhere);
        if all.size > LARGEST_LIST || !crate::files::is_sha(&all.sha256) {
            return Err(Why::BadList);
        }
        if b.all.as_ref() != Some(all) {
            (b.all, b.since, b.size, b.got) = (Some(all.clone()), Instant::now(), 0, 0);
            b.missing.clear();
            b.lists.clear();
            if s.blobs.has(all) {
                if let Err(w) = Self::unfold(b, s, all) {
                    (b.failed, b.all) = (Some(NotReady::Damaged), None);
                    return Err(w);
                }
            } else {
                b.missing.push_back((all.clone(), false));
            }
        }
        if b.missing.is_empty() {
            let last = Self::lists(s, all).and_then(|l| {
                s.blobs.settle(s.blobs.save_files(&l).into_iter().chain([all.sha256.clone()])).ok()?;
                let mut last = l.into_iter().map(|l| Some((s.blobs.save(&l)?.game, l))).collect::<Option<BTreeMap<_, _>>>()?;
                // what they chose, so that the desk can tell what comes of it
                let chose = serde_json::from_slice::<All>(&s.blobs.list(all)?).ok()?.settings;
                last.insert(String::new(), blob_of(&serde_json::to_vec(&chose).ok()?));
                Some(last)
            });
            let Some(last) = last else {
                (b.failed, b.all) = (Some(NotReady::Damaged), None);
                return Err(Why::Disk);
            };
            s.change(|s| (s.came, s.all, s.last) = (true, Some(all.clone()), last)).map_err(|e| {
                crate::log(e);
                Why::Disk
            })?;
            h.bringing = None;
            return Ok(vec![]);
        }
        Ok(b.missing.iter().take(LACKS_AT_ONCE).map(|(m, _)| (m.clone(), s.blobs.have(m))).collect())
    }

    /// Compares the files that are here already with their checksums, which can take long. Whoever asks something else meanwhile
    /// doesn't wait for it, and afterwards it is known.
    fn look_at(&self, desk: &str, session: &str, list: &Blob) {
        let blobs = {
            let h = lock(&self.held);
            if h.bringing.as_ref().is_none_or(|b| b.session != session) {
                return;
            }
            let Some(s) = h.shelves.values().find(|s| s.state.session == session && s.is_desks(desk)) else { return };
            s.blobs.clone()
        };
        let mut lists = vec![list.clone()];
        lists.extend(blobs.list(list).and_then(|b| serde_json::from_slice::<All>(&b).ok()).into_iter().flat_map(|a| a.games).take(MOST_GAMES));
        let mut there: Option<Vec<String>> = Some(vec![]);
        for l in lists {
            if !blobs.has(&l) {
                there = None;
            }
            for f in blobs.save(&l).into_iter().flat_map(|s| s.files) {
                if !blobs.has(&f.blob) {
                    there = None;
                }
                if let Some(t) = &mut there {
                    t.push(f.blob.sha256);
                }
                if let Some(b) = lock(&self.held).bringing.as_mut().filter(|b| b.session == session) {
                    b.heard = Some(Instant::now());
                }
            }
        }
        // it is done once more when it counts, and has nothing left to wait for then
        if let Some(Err(e)) = there.map(|t| blobs.settle(t.into_iter())) {
            crate::log(e);
        }
    }

    fn lists(s: &Shelf, all: &Blob) -> Option<Vec<Blob>> {
        serde_json::from_slice::<All>(&s.blobs.list(all)?).ok().map(|a| a.games)
    }

    /// A list came, or was here: what it speaks of is wanted too.
    fn unfold(b: &mut Bringing, s: &Shelf, list: &Blob) -> Result<(), Why> {
        let data = s.blobs.list(list).ok_or(Why::Disk)?;
        if b.all.as_ref() == Some(list) {
            let all: All = serde_json::from_slice(&data).map_err(|_| Why::BadList)?;
            if all.games.len() > MOST_GAMES || !settings_fit(&all.settings) || all.games.iter().any(|g| g.size > LARGEST_LIST || !crate::files::is_sha(&g.sha256)) {
                return Err(Why::BadList);
            }
            b.size = all.bytes;
            for g in all.games {
                if s.blobs.has(&g) {
                    Self::unfold(b, s, &g)?;
                } else if b.lists.insert(g.clone()) {
                    b.missing.push_back((g, false));
                }
            }
            return Ok(());
        }
        let save = Save::read(&data, MOST_EVER).map_err(|_| Why::BadList)?;
        let mut wanted: HashSet<String> = b.missing.iter().map(|m| m.0.sha256.clone()).collect();
        for f in save.files {
            if s.blobs.has(&f.blob) {
                b.got += f.blob.size;
            } else if wanted.insert(f.blob.sha256.clone()) {
                b.got += s.blobs.have(&f.blob);
                b.missing.push_back((f.blob, true));
            } else {
                // the same one twice comes once
                b.got += f.blob.size;
            }
        }
        Ok(())
    }

    /// Some of a file that the desk was asked for.
    pub fn take(&self, desk: &str, sha: &str, at: u64, bytes: &[u8]) -> Result<u64, Why> {
        let (id, blobs, blob, file) = {
            let h = lock(&self.held);
            let b = h.bringing.as_ref().ok_or(Why::Overtaken)?;
            let (id, s) = h.shelves.iter().find(|(_, s)| s.state.session == b.session && s.is_desks(desk)).ok_or(Why::Overtaken)?;
            let (blob, file) = b.missing.iter().find(|m| m.0.sha256 == sha).cloned().ok_or(Why::Overtaken)?;
            (id.clone(), s.blobs.clone(), blob, file)
        };
        let went = if at == 0 && !self.make_room(&id, blob.size) { Err(NotReady::NoRoom) } else {
            blobs.add(&blob, at, bytes, file).map_err(|w| if w == Wrong::Damaged { NotReady::Damaged } else if crate::update::free(&self.dir) < SPARE { NotReady::NoRoom } else { NotReady::Failed })
        };
        if !file && went.as_ref().is_ok_and(|n| *n == blob.size) {
            let session = lock(&self.held).bringing.as_ref().map(|b| b.session.clone()).unwrap_or_default();
            self.look_at(desk, &session, &blob);
        }
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        let b = h.bringing.as_mut().ok_or(Why::Overtaken)?;
        b.heard = Some(Instant::now());
        match went {
            Ok(have) => {
                if file {
                    b.got += have.saturating_sub(at);
                }
                if have == blob.size && b.missing.iter().any(|m| m.0 == blob) {
                    b.missing.retain(|m| m.0 != blob);
                    if !file {
                        let s = h.shelves.get(&id).ok_or(Why::Overtaken)?;
                        if let Err(w) = Self::unfold(b, s, &blob) {
                            (b.failed, b.all) = (Some(NotReady::Damaged), None);
                            return Err(w);
                        }
                    }
                }
                Ok(have)
            }
            Err(why) => {
                b.failed = Some(why);
                Err(match why {
                    NotReady::Damaged => Why::WrongFile,
                    NotReady::NoRoom => Why::NoRoom,
                    _ => Why::Disk,
                })
            }
        }
    }

    // --------------------------------------------------------------------------------------------------- for the program

    pub fn here(&self, session: &str) -> Option<Here> {
        // (the lists are read without the lock)
        let (state, blobs) = {
            let h = lock(&self.held);
            let s = h.shelves.values().find(|s| s.state.session == session)?;
            (s.state.clone(), s.blobs.clone())
        };
        let who = state.who.as_ref()?;
        let all = state.all.as_ref().filter(|_| state.came).and_then(|a| serde_json::from_slice::<All>(&blobs.list(a)?).ok()).unwrap_or_default();
        let saves = all.games.iter().filter_map(|g| blobs.save(g)).map(|x| Came {
            files: x.files.into_iter().map(|f| CameFile { file: blobs.path(&f.blob.sha256), path: f.path, time: f.time }).collect(),
            game: x.game,
            title: x.title,
            made_with: x.made_with,
        }).collect();
        Some(Here { id: who.id.clone(), name: who.name.clone(), settings: all.settings, came: state.came, saves })
    }

    /// The customer of a session, their files, and the most that is kept of a game.
    fn customer(&self, session: &str) -> Result<(String, std::sync::Arc<Blobs>, u64), NotKept> {
        let h = lock(&self.held);
        let id = h.sessions.iter().find(|x| x.0 == session).map(|x| &x.1).ok_or(NotKept::Visitor)?;
        // one who came back meanwhile has another session
        let s = h.shelves.get(id).filter(|s| s.state.session == session).ok_or(NotKept::Visitor)?;
        Ok((id.clone(), s.blobs.clone(), s.state.who.as_ref().map_or(MOST_BYTES, |w| w.most)))
    }

    pub fn keep(&self, session: &str, saved: &Saved, root: &Path) -> Result<KeptNow, NotKept> {
        if !is_game(&saved.game) {
            return Err(NotKept::Failed("no name of a game".into()));
        }
        let mut seen = lock(&self.copying);
        let (id, blobs, most) = self.customer(session)?;
        let key = (session.to_string(), saved.game.clone());
        let known = seen.remove(&key).unwrap_or_default();
        let (files, looks, left_out) = copy(&blobs, &known, root, most, &|n| self.make_room(&id, n))?;
        let mut save = Save { game: saved.game.clone(), title: crate::clean(&saved.title, 200), made_with: crate::clean(&saved.made_with, 200), files };
        save.files.sort_by(|a, b| a.path.cmp(&b.path));
        save.check(most).map_err(NotKept::Failed)?;
        let list = serde_json::to_vec(&save).expect("plain fields");
        if list.len() as u64 > LARGEST_LIST {
            return Err(NotKept::TooLarge);
        }
        let mut now = KeptNow { changed: false, files: save.files.len(), bytes: save.bytes(), left_out };
        now.changed = self.waits(session, &id, &blobs, &saved.game, &list, save.files.iter().map(|f| f.blob.sha256.clone()), save.files.is_empty())?;
        seen.insert(key, looks);
        Ok(now)
    }

    pub fn keep_settings(&self, session: &str, settings: &BTreeMap<String, Value>) -> Result<bool, NotKept> {
        if !settings_fit(settings) {
            return Err(NotKept::TooLarge);
        }
        let _one = lock(&self.copying);
        let (id, blobs, _) = self.customer(session)?;
        self.waits(session, &id, &blobs, "", &serde_json::to_vec(settings).expect("plain fields"), std::iter::empty(), settings.is_empty())
    }

    /// Has a list wait for the desk, unless nothing changed: whether something did. Its files are here already.
    #[allow(clippy::too_many_arguments)]
    fn waits(&self, session: &str, id: &str, blobs: &Blobs, game: &str, list: &[u8], files: impl Iterator<Item = String>, nothing: bool) -> Result<bool, NotKept> {
        let blob = blob_of(list);
        let last = {
            let h = lock(&self.held);
            let s = &h.shelves.get(id).ok_or(NotKept::Visitor)?.state;
            s.waiting.iter().find(|w| w.session == session && w.game == game).map(|w| w.save.clone()).or_else(|| s.last.get(game).cloned())
        };
        // a file that was only put there anew has another time, and is the same
        let same = |b: &Blob| *b == blob || !game.is_empty() && blobs.save(b).zip(serde_json::from_slice::<Save>(list).ok()).is_some_and(|(a, b)| {
            a.files.len() == b.files.len() && a.files.iter().zip(&b.files).all(|(a, b)| a.path == b.path && a.blob == b.blob)
        });
        if last.as_ref().is_some_and(same) || (last.is_none() && nothing) {
            return Ok(false);
        }
        blobs.put(list).map_err(|e| if crate::update::free(&self.dir) < 1 << 20 { NotKept::NoRoom } else { NotKept::Failed(e) })?;
        blobs.settle(files).map_err(|e| NotKept::Failed(e.to_string()))?;
        let mut h = lock(&self.held);
        let s = h.shelves.get_mut(id).ok_or(NotKept::Visitor)?;
        s.change(|s| {
            let i = s.waiting.iter().position(|w| w.session == session && w.game == game);
            // one that the desk hasn't got yet is left out: this one follows what was there before it
            let base = i.map(|i| s.waiting.remove(i).base).unwrap_or_else(|| s.last.get(game).map(|b| b.sha256.clone()));
            s.waiting.push(Waits { id: crate::hex(&crate::random::<12>()), session: session.into(), game: game.into(), save: blob, base, at: now() });
        }).map_err(NotKept::Failed)?;
        Ok(true)
    }

    // -------------------------------------------------------------------------------------------------------- to the desk

    /// The customers of whom something waits, or may in a moment.
    pub fn waiting(&self) -> Vec<String> {
        let h = lock(&self.held);
        h.shelves.iter().filter(|(id, s)| !s.state.waiting.is_empty() || h.ending.iter().any(|x| x.1 == **id)).map(|x| x.0.clone()).take(WAITS_AT_ONCE).collect()
    }

    /// `but`: these the desk can't take now.
    pub fn list(&self, desk: &str, but: &[String]) -> Vec<WaitingSave> {
        let h = lock(&self.held);
        let all = h.shelves.iter().filter(|(_, s)| s.is_desks(desk));
        let mut list: Vec<WaitingSave> = all.flat_map(|(id, s)| s.state.waiting.iter().filter(|w| !but.contains(&w.id)).map(|w| WaitingSave {
            id: w.id.clone(),
            customer: id.clone(),
            session: w.session.clone(),
            game: w.game.clone(),
            save: w.save.clone(),
            base: w.base.clone(),
            ago_secs: now().saturating_sub(w.at),
        })).collect();
        list.sort_by_key(|w| std::cmp::Reverse(w.ago_secs));
        list.truncate(WAITS_AT_ONCE);
        list
    }

    /// Some of a file of what waits.
    pub fn read(&self, desk: &str, customer: &str, sha: &str, at: u64) -> Vec<u8> {
        let mut h = lock(&self.held);
        if let Some(b) = &mut h.bringing {
            // it is at work for that session
            b.heard = Some(Instant::now());
        }
        let blobs = h.shelves.get(customer).filter(|s| s.is_desks(desk) && !s.state.waiting.is_empty()).map(|s| s.blobs.clone());
        drop(h);
        blobs.map(|b| b.read(sha, at, PIECE_SIZE)).unwrap_or_default()
    }

    /// The desk has these on its disk.
    pub fn got(&self, desk: &str, ids: &[String]) {
        let mut sessions = HashSet::new();
        for s in lock(&self.held).shelves.values_mut().filter(|s| s.is_desks(desk)) {
            if !s.state.waiting.iter().any(|w| ids.contains(&w.id)) {
                continue;
            }
            let done = s.change(|s| {
                let (gone, left): (Vec<Waits>, Vec<Waits>) = std::mem::take(&mut s.waiting).into_iter().partition(|w| ids.contains(&w.id));
                s.waiting = left;
                for w in gone.into_iter().filter(|w| w.session == s.session) {
                    s.last.insert(w.game, w.save);
                }
            });
            match done {
                Ok(()) => drop(sessions.insert(s.state.session.clone())),
                Err(e) => crate::log(e),
            }
        }
        sessions.iter().for_each(|s| self.sweep(s));
    }

    pub fn is_of(&self, customer: &str, desk: &str) -> bool {
        lock(&self.held).shelves.get(customer).is_some_and(|s| s.is_desks(desk))
    }

    /// These aren't customers any more: nothing stays of them.
    pub fn forget(&self, desk: &str, ids: &[String]) {
        let mut gone = vec![];
        let mut seen = lock(&self.copying);
        let mut h = lock(&self.held);
        for id in ids {
            if h.shelves.get(id).is_some_and(|s| s.is_desks(desk)) {
                let s = h.shelves.remove(id).expect("it is there");
                if h.bringing.as_ref().is_some_and(|b| b.session == s.state.session) {
                    h.bringing = None;
                }
                seen.retain(|k, _| k.0 != s.state.session);
                h.sessions.retain(|x| x.1 != *id);
                gone.extend(aside(&s.dir));
            }
        }
        *lock(&self.deleting) += 1;
        drop(h);
        drop(seen);
        self.delete(gone);
    }

    /// Its desk isn't this station's any more: only what it hasn't got stays, for when it is again.
    pub fn unpaired(&self, desk: &str) {
        let ids: Vec<String> = lock(&self.held).shelves.iter().filter(|(_, s)| s.is_desks(desk) && s.state.waiting.is_empty()).map(|x| x.0.clone()).collect();
        self.forget(desk, &ids);
    }
}

/// By what each file of a folder is known not to have changed, and what it is.
pub(crate) type Looks = HashMap<String, (Look, Blob)>;

/// Keeps everything in a folder: the files, how they looked, and what is left out.
pub(crate) fn copy(blobs: &Blobs, known: &Looks, root: &Path, most: u64, room: &dyn Fn(u64) -> bool) -> Result<(Vec<SavedFile>, Looks, Vec<String>), NotKept> {
    let failed = |e: std::io::Error| if e.kind() == std::io::ErrorKind::StorageFull { NotKept::NoRoom } else { NotKept::Failed(format!("{}: {e}", root.display())) };
    let mut tries = 0;
    loop {
        tries += 1;
        let mut w = Walk { blobs, known, files: vec![], looks: HashMap::new(), left_out: vec![], bytes: 0, most, steady: true, room };
        let top = rustix::fs::open(root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).map_err(|e| failed(e.into()))?;
        w.folder(top, "", 0).map_err(|s| match s {
            Stopped::Not(n) => n,
            Stopped::Io(e) => failed(e),
        })?;
        if w.steady || tries >= TRIES {
            return Ok((w.files, w.looks, w.left_out));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

impl Blobs {
    /// The checksums of these lists and of all the files in them.
    fn save_files(&self, lists: &[Blob]) -> Vec<String> {
        lists.iter().flat_map(|l| self.save(l).into_iter().flat_map(|s| s.files).map(|f| f.blob.sha256).chain([l.sha256.clone()])).collect()
    }
}

enum Stopped {
    Not(NotKept),
    Io(std::io::Error),
}
impl<T: Into<std::io::Error>> From<T> for Stopped {
    fn from(e: T) -> Stopped {
        Stopped::Io(e.into())
    }
}

/// Goes through a folder by its open folders, so that nothing in it can be exchanged for a link on the way.
struct Walk<'a> {
    blobs: &'a Blobs,
    known: &'a Looks,
    files: Vec<SavedFile>,
    looks: Looks,
    left_out: Vec<String>,
    bytes: u64,
    most: u64,
    /// Nothing was changed while it was copied.
    steady: bool,
    room: &'a dyn Fn(u64) -> bool,
}

#[allow(clippy::unnecessary_cast)]
fn look(s: &rustix::fs::Stat) -> Look {
    (s.st_size as u64, s.st_mtime as i64, s.st_mtime_nsec as i64, s.st_ctime as i64, s.st_ctime_nsec as i64, s.st_ino as u64)
}

impl Walk<'_> {
    fn leave_out(&mut self, path: &str) {
        if self.left_out.len() < 100 {
            self.left_out.push(crate::clean(path, 200));
        }
    }

    fn folder(&mut self, dir: OwnedFd, prefix: &str, depth: usize) -> Result<(), Stopped> {
        let names: Vec<_> = rustix::fs::Dir::read_from(&dir)?.collect::<Result<Vec<_>, _>>()?.into_iter().map(|e| e.file_name().to_owned()).collect();
        for name in names {
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let path = format!("{prefix}{}", name.to_string_lossy());
            let s = match rustix::fs::statat(&dir, &name, AtFlags::SYMLINK_NOFOLLOW) {
                // a game that runs deletes some
                Err(rustix::io::Errno::NOENT) => {
                    self.steady = false;
                    continue;
                }
                s => s?,
            };
            let kind = FileType::from_raw_mode(s.st_mode);
            let is_dir = kind == FileType::Directory;
            if name.to_str().is_err() || !is_path(&path) || !(is_dir || kind == FileType::RegularFile) || (!is_dir && runs_by_name(&path)) {
                self.leave_out(&path);
                continue;
            }
            let how = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | if is_dir { OFlags::DIRECTORY } else { OFlags::empty() };
            let f = match rustix::fs::openat(&dir, &name, how, Mode::empty()) {
                Err(rustix::io::Errno::NOENT | rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
                    self.steady = false;
                    continue;
                }
                f => f?,
            };
            if is_dir {
                if depth + 1 < 64 {
                    self.folder(f, &format!("{path}/"), depth + 1)?;
                }
                continue;
            }
            let s = rustix::fs::fstat(&f)?;
            if FileType::from_raw_mode(s.st_mode) != FileType::RegularFile {
                self.steady = false;
                continue;
            }
            let is = look(&s);
            self.bytes = self.bytes.saturating_add(is.0);
            if self.bytes > self.most || self.files.len() >= MOST_FILES {
                return Err(Stopped::Not(NotKept::TooLarge));
            }
            let blob = match self.known.get(&path).filter(|k| k.0 == is && self.blobs.has(&k.1)) {
                Some(k) => k.1.clone(),
                None => {
                    if !(self.room)(is.0) {
                        return Err(Stopped::Not(NotKept::NoRoom));
                    }
                    let mut f = File::from(f);
                    let Some(blob) = self.blobs.take(&mut f)? else {
                        self.leave_out(&path);
                        continue;
                    };
                    if look(&rustix::fs::fstat(&f)?) != is {
                        self.steady = false;
                    }
                    blob
                }
            };
            self.looks.insert(path.clone(), (is, blob.clone()));
            self.files.push(SavedFile { path, blob, time: is.1.saturating_mul(1000).saturating_add(is.2 / 1_000_000) });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A customer goes with everything, also what a station that was closed meanwhile hadn't deleted yet.
    #[test]
    fn nothing_stays_of_a_customer() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-cupboard-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let names = || {
            let mut n: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
            n.sort();
            n
        };
        let who = |c: &str| Who { id: c.repeat(32), name: "Mia".into(), most: MOST_BYTES, desk: "d".into() };
        let (a, b) = (who("a"), who("b"));
        let c = Cupboard::open(dir.clone()).unwrap();
        c.begin("s1", &a, true).unwrap();
        c.begin("s2", &b, true).unwrap();
        assert!(c.keep_settings("s1", &[("x".to_string(), Value::On(true))].into()).unwrap());
        // room is made of what doesn't wait for the desk only
        c.clear_away("", true);
        assert_eq!(names(), std::slice::from_ref(&a.id));
        c.forget("another desk", std::slice::from_ref(&a.id));
        assert_eq!(names(), std::slice::from_ref(&a.id));
        c.forget("d", std::slice::from_ref(&a.id));
        assert!(names().is_empty() && c.here("s1").is_none());
        // the same one can come again
        c.begin("s3", &a, true).unwrap();
        drop(c);
        let (gone, damaged) = (format!("{}{GONE}0011", b.id), format!("{}.damaged-1", b.id));
        for d in [&gone, &damaged] {
            std::fs::create_dir_all(dir.join(d).join("files")).unwrap();
        }
        drop(Cupboard::open(dir.clone()).unwrap());
        assert_eq!(names(), [a.id, damaged]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whoever needs room waits for what is just being deleted, and nobody else does.
    #[test]
    fn room_that_is_being_made() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-cupboard-room-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = Cupboard::open(dir.clone()).unwrap();
        *lock(&c.deleting) += 1;
        std::thread::scope(|s| {
            // more than any disk has
            let t = s.spawn(|| c.make_room("", u64::MAX));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!t.is_finished() && c.wants().is_none() && c.make_room("", 0));
            c.delete(vec![]);
            assert!(!t.join().unwrap());
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// After a start the files of a customer are compared with their checksums: whatever else is asked meanwhile is answered.
    #[test]
    fn it_answers_while_it_looks() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-cupboard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let who = Who { id: "a".repeat(32), name: "Mia".into(), most: MOST_BYTES, desk: "d".into() };
        let c = Cupboard::open(dir.join("saves")).unwrap();
        c.begin("s1", &who, true).unwrap();
        let root = dir.join("g");
        std::fs::create_dir_all(&root).unwrap();
        File::create(root.join("x")).unwrap().set_len(200 << 20).unwrap();
        c.keep("s1", &Saved { game: "g".into(), ..Saved::default() }, &root).unwrap();
        let games = c.list("d", &[]).into_iter().map(|w| w.save).collect();
        let all = serde_json::to_vec(&All { games, bytes: 200 << 20, ..All::default() }).unwrap();
        let blob = lock(&c.held).shelves.values().next().unwrap().blobs.put(&all).unwrap();
        drop(c);
        let c = Cupboard::open(dir.join("saves")).unwrap();
        c.begin("s2", &who, false).unwrap();
        std::thread::scope(|s| {
            let t = s.spawn(|| {
                let t = Instant::now();
                (c.bring("d", "s2", Some(&blob), false), t.elapsed())
            });
            let mut slowest = Duration::ZERO;
            while !t.is_finished() {
                let t = Instant::now();
                c.wants();
                slowest = slowest.max(t.elapsed());
                std::thread::sleep(Duration::from_millis(1));
            }
            let (r, took) = t.join().unwrap();
            assert_eq!(r, Ok(vec![]));
            assert!(slowest < took / 3, "{slowest:?} of {took:?}");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
