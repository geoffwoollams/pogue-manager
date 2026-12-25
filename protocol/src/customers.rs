//! The desk's list of customers, with their saves.
//!
//! Each has a folder: `person.json`, `saves.json`, and for each game a folder with the files of its versions by their checksums.
//! What comes from a station is kept by its checksum and never opened.
use crate::cupboard::{copy, NotKept, Saved};
use crate::keys::{as_hex, Public};
use crate::message::{Value, Who};
use crate::saves::*;
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Of each game so many versions stay, and more only while nobody needs the room.
pub const VERSIONS: usize = 5;
const MOST_VERSIONS: usize = 10;
/// The saves of one customer, in bytes.
pub const MOST_EACH: u64 = 100 << 30;
/// Left free on this computer's disk.
pub(crate) const SPARE: u64 = 1 << 30;
/// Why a save isn't kept that may be as soon as somebody makes room.
pub(crate) const NO_ROOM: &str = "there is no room for it";
const LONGEST_NAME: usize = 100;
const LONGEST_NOTE: usize = 2000;
const MOST_VISITS: usize = 5000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Customer {
    pub id: String,
    pub name: String,
    pub note: String,
    /// The name that others see; empty: their name.
    pub gamertag: String,
    /// In milliseconds since 1970: since when they are one, and when they were here last (0: never).
    pub since: u64,
    pub last: u64,
    /// So many bytes are kept of each game.
    pub most: u64,
    /// What they chose at the stations.
    pub settings: BTreeMap<String, Value>,
}

impl Customer {
    pub fn plays_as(&self) -> &str {
        if self.gamertag.is_empty() { &self.name } else { &self.gamertag }
    }
}

/// A session of theirs.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Visit {
    pub session: String,
    #[serde(with = "as_hex")]
    pub key: Public,
    pub station: String,
    pub when: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Version {
    pub n: u64,
    pub save: Blob,
    pub bytes: u64,
    pub files: usize,
    /// When it came here, in milliseconds since 1970.
    pub when: u64,
    /// The session it is from, and the station's name; empty for one from a file.
    pub session: String,
    pub station: String,
    pub made_with: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct GameSaves {
    pub game: String,
    pub title: String,
    /// The oldest first.
    pub versions: Vec<Version>,
    /// The one that counts, by its number.
    pub now: Option<u64>,
    /// These were made beside it, from something older: the owner has to say which counts.
    pub asks: Vec<u64>,
    /// What all of it takes on the disk.
    pub room: u64,
}

impl GameSaves {
    fn version(&self, n: u64) -> Option<&Version> {
        self.versions.iter().find(|v| v.n == n)
    }
    pub fn current(&self) -> Option<&Version> {
        self.version(self.now?)
    }

    /// Takes a new version: whether it had to be put beside the one that counts.
    fn add(&mut self, mut new: Version, base: Option<&str>) -> bool {
        // of one session only the last counts, and what it made follows what it made before
        let follows = |v: &Version| Some(v.save.sha256.as_str()) == base || (!new.session.is_empty() && v.session == new.session);
        let main = self.current().is_none_or(follows);
        let beside = self.asks.iter().position(|a| self.version(*a).is_some_and(follows));
        if let Some(i) = self.versions.iter().position(|v| !new.session.is_empty() && v.session == new.session) {
            new.n = self.versions.remove(i).n;
        }
        let n = new.n;
        self.versions.push(new);
        if main {
            self.now = Some(n);
            self.asks.retain(|a| *a != n);
        } else {
            if let Some(i) = beside {
                self.asks.remove(i);
            }
            self.asks.push(n);
            if self.asks.len() > VERSIONS {
                self.asks.remove(0);
            }
        }
        !main
    }

    fn trim(&mut self, most: usize) {
        while self.versions.len() > most {
            let Some(i) = self.versions.iter().position(|v| self.now != Some(v.n) && !self.asks.contains(&v.n)) else { return };
            self.versions.remove(i);
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Person {
    customer: Customer,
    #[serde(default)]
    visits: Vec<Visit>,
    /// The session that the settings are from.
    #[serde(default)]
    chose: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Saves {
    next: u64,
    games: Vec<GameSaves>,
}

struct One {
    person: Person,
    saves: Saves,
    /// Locked for as long as files of theirs are written, given out or cleared away; before the list.
    busy: Arc<Mutex<()>>,
}

/// Who may have been at a station: the order went out, and what became of it was never heard.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Maybe {
    #[serde(with = "as_hex")]
    key: Public,
    station: String,
    customer: String,
}

/// Who was put at a station.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Placed {
    #[serde(with = "as_hex")]
    key: Public,
    station: String,
    customer: String,
    /// None until the station has said which session it is.
    session: Option<String>,
    /// The order is on its way.
    #[serde(skip)]
    ordered: bool,
}

/// One that was deleted, and the stations that haven't been told, in hex.
#[derive(Serialize, Deserialize, Clone)]
struct Gone {
    id: String,
    left: Vec<String>,
}

#[derive(Default)]
struct Held {
    all: BTreeMap<String, One>,
    placed: Vec<Placed>,
    gone: Vec<Gone>,
    maybe: Vec<Maybe>,
}

/// Why a customer wasn't put at a station.
#[derive(Clone, Debug, PartialEq)]
pub enum NotGiven {
    /// It isn't connected, or knows no customers.
    NotThere,
    /// They are at this one already. It can be reached.
    IsAt(String),
    /// The same, and it can't be reached; or their last saves are there.
    MayBeAt(String),
    Unknown,
    /// In English.
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Went {
    Kept,
    Beside,
}

pub struct Customers {
    dir: PathBuf,
    held: Mutex<Held>,
    rev: AtomicU64,
}

/// What a station is given: the list, and where each file is.
pub(crate) struct Out {
    pub list: Vec<u8>,
    pub all: Blob,
    pub files: HashMap<String, Arc<Blobs>>,
}

/// The folder of a game's files.
fn folder(game: &str) -> String {
    blob_of(game.as_bytes()).sha256[..32].into()
}

fn now_ms() -> u64 {
    crate::journal::now_ms()
}

impl Customers {
    pub fn open(dir: PathBuf) -> Result<Customers, String> {
        store::folder(&dir)?;
        let mut held = Held {
            placed: store::read_json(&dir.join("placed.json")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default(),
            gone: store::read_json(&dir.join("gone.json")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default(),
            maybe: store::read_json(&dir.join("maybe.json")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default(),
            ..Held::default()
        };
        for f in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten().filter(|f| f.path().is_dir()) {
            let id = f.file_name().to_string_lossy().into_owned();
            // it was being deleted, or being unpacked
            if !crate::cupboard::is_id(&id) || held.gone.iter().any(|g| g.id == id) {
                let _ = std::fs::remove_dir_all(f.path());
                continue;
            }
            let read = || Ok::<_, String>((store::read_json::<Person>(&f.path().join("person.json"))?, store::read_large(&f.path().join("saves.json"))?));
            match read() {
                Ok((Some(person), saves)) if person.customer.id == id => drop(held.all.insert(id, One { person, saves: saves.unwrap_or_default(), busy: Arc::default() })),
                // it never came about
                Ok((None, _)) => drop(std::fs::remove_dir_all(f.path())),
                Ok(_) => crate::log(format_args!("{}: not a customer's folder", f.path().display())),
                Err(e) => crate::log(format_args!("a customer can't be read, and stays as they are: {e}")),
            }
        }
        Ok(Customers { dir, held: Mutex::new(held), rev: AtomicU64::new(1) })
    }

    fn at(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }
    fn changed(&self) {
        self.rev.fetch_add(1, Ordering::SeqCst);
    }

    /// Another number whenever something changed.
    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::SeqCst)
    }

    /// Goes through all of them, in no order that means anything.
    pub fn read(&self, mut f: impl FnMut(&Customer, &[Visit], &[GameSaves])) {
        lock(&self.held).all.values().for_each(|o| f(&o.person.customer, &o.person.visits, &o.saves.games));
    }
    pub fn get(&self, id: &str) -> Option<Customer> {
        lock(&self.held).all.get(id).map(|o| o.person.customer.clone())
    }
    pub fn visits(&self, id: &str) -> Vec<Visit> {
        lock(&self.held).all.get(id).map(|o| o.person.visits.clone()).unwrap_or_default()
    }
    pub fn saves(&self, id: &str) -> Vec<GameSaves> {
        lock(&self.held).all.get(id).map(|o| o.saves.games.clone()).unwrap_or_default()
    }
    /// What there is free on the disk they are on.
    pub fn free(&self) -> u64 {
        crate::update::free(&self.dir)
    }
    /// Their folder: one's picture may be kept in it, as `picture`.
    pub fn at_folder(&self, id: &str) -> Option<PathBuf> {
        lock(&self.held).all.contains_key(id).then(|| self.at(id))
    }

    /// A new one: their id.
    pub fn add(&self, name: &str) -> Result<String, String> {
        let id = crate::hex(&crate::random::<16>());
        let customer = Customer { id: id.clone(), name: crate::clean(name, LONGEST_NAME), since: now_ms(), most: MOST_BYTES, ..Customer::default() };
        if customer.name.is_empty() {
            return Err("no name".into());
        }
        let person = Person { customer, ..Person::default() };
        let mut h = lock(&self.held);
        store::folder(&self.at(&id))?;
        store::write_json(&self.at(&id).join("person.json"), &person)?;
        h.all.insert(id.clone(), One { person, saves: Saves::default(), busy: Arc::default() });
        self.changed();
        Ok(id)
    }

    fn change_person(&self, h: &mut Held, id: &str, f: impl FnOnce(&mut Person)) -> Result<(), String> {
        let o = h.all.get_mut(id).ok_or("no such customer")?;
        let mut new = o.person.clone();
        f(&mut new);
        store::write_json(&self.at(id).join("person.json"), &new)?;
        o.person = new;
        self.changed();
        Ok(())
    }
    fn change_saves<R>(&self, h: &mut Held, id: &str, f: impl FnOnce(&mut Saves) -> R) -> Result<R, String> {
        let o = h.all.get_mut(id).ok_or("no such customer")?;
        let mut new = o.saves.clone();
        let r = f(&mut new);
        store::write_json(&self.at(id).join("saves.json"), &new)?;
        o.saves = new;
        self.changed();
        Ok(r)
    }

    /// Changes what the owner may change of one.
    pub fn change(&self, id: &str, f: impl FnOnce(&mut Customer)) -> Result<(), String> {
        self.change_person(&mut lock(&self.held), id, |p| {
            let was = p.customer.clone();
            f(&mut p.customer);
            let c = &mut p.customer;
            (c.id, c.since, c.last) = (was.id, was.since, was.last);
            (c.name, c.gamertag) = (crate::clean(&c.name, LONGEST_NAME), crate::clean(&c.gamertag, crate::message::LONGEST_PLAYER));
            c.note = c.note.chars().filter(|x| *x == '\n' || !x.is_control()).take(LONGEST_NOTE).collect();
            c.most = c.most.clamp(1 << 20, MOST_EVER);
            if c.name.is_empty() {
                c.name = was.name;
            }
        })
    }

    /// Deletes one, with everything of theirs. The stations are told as they are there. The sessions that were theirs.
    pub(crate) fn remove(&self, id: &str, stations: Vec<String>) -> Result<Vec<Visit>, String> {
        let Some(busy) = lock(&self.held).all.get(id).map(|o| o.busy.clone()) else { return Ok(vec![]) };
        let _busy = lock(&busy);
        let mut h = lock(&self.held);
        // from here on they are gone, whatever happens
        let mut gone = h.gone.clone();
        gone.push(Gone { id: id.into(), left: stations });
        store::write_json(&self.dir.join("gone.json"), &gone)?;
        h.gone = gone;
        h.placed.retain(|p| p.customer != id);
        h.maybe.retain(|p| p.customer != id);
        self.save_placed(&h);
        store::write_json(&self.dir.join("maybe.json"), &h.maybe).unwrap_or_else(crate::log);
        let visits = h.all.remove(id).map(|o| o.person.visits).unwrap_or_default();
        self.changed();
        drop(h);
        std::fs::remove_dir_all(self.at(id)).map_err(|e| format!("{}: {e}", self.at(id).display()))?;
        Ok(visits)
    }

    // --------------------------------------------------------------------------------------------------------------- saves

    fn blobs(&self, id: &str, game: &str) -> Result<Arc<Blobs>, String> {
        Blobs::open(self.at(id).join(folder(game))).map(Arc::new)
    }
    fn busy(&self, id: &str) -> Result<Arc<Mutex<()>>, String> {
        lock(&self.held).all.get(id).map(|o| o.busy.clone()).ok_or("no such customer".into())
    }

    /// Clears away what no version of a game speaks of any more, and counts what is left. With `busy` locked.
    fn sweep(&self, id: &str, game: &str) {
        let Ok(b) = self.blobs(id, game) else { return };
        let lists: Option<Vec<Blob>> = lock(&self.held).all.get(id).and_then(|o| o.saves.games.iter().find(|g| g.game == game)).map(|g| g.versions.iter().map(|v| v.save.clone()).collect());
        let dir = self.at(id).join(folder(game));
        let Some(lists) = lists else {
            let _ = std::fs::remove_dir_all(dir);
            return;
        };
        let mut used = HashSet::new();
        for l in lists {
            // one whose list can't be read: nothing is known of what it needs
            let Some(s) = b.save(&l) else { return };
            used.extend(s.files.into_iter().map(|f| f.blob.sha256));
            used.insert(l.sha256);
        }
        b.keep_only(&used);
        let room = room(&dir);
        let r = self.change_saves(&mut lock(&self.held), id, |s| s.games.iter_mut().filter(|g| g.game == game).for_each(|g| g.room = room));
        r.unwrap_or_else(crate::log);
    }

    /// Room for so many bytes more of this customer's: older versions make it, down to [`VERSIONS`] of each game. With `busy` locked.
    fn make_room(&self, id: &str, bytes: u64) -> Result<(), String> {
        let enough = || {
            let theirs: u64 = lock(&self.held).all.get(id).map_or(0, |o| o.saves.games.iter().map(|g| g.room).sum());
            theirs.saturating_add(bytes) <= MOST_EACH && self.free() >= bytes.saturating_add(SPARE)
        };
        if enough() {
            return Ok(());
        }
        let games: Vec<String> = self.change_saves(&mut lock(&self.held), id, |s| {
            s.games.iter_mut().for_each(|g| g.trim(VERSIONS));
            s.games.iter().map(|g| g.game.clone()).collect()
        })?;
        games.iter().for_each(|g| self.sweep(id, g));
        if enough() { Ok(()) } else { Err(NO_ROOM.into()) }
    }

    /// Where the files of a save from a station go, while it is fetched. `need`: so many bytes aren't here.
    pub(crate) fn begin<'a>(&'a self, id: &str, game: &str, busy: &'a Mutex<()>) -> Result<(std::sync::MutexGuard<'a, ()>, Arc<Blobs>), String> {
        let g = lock(busy);
        if !lock(&self.held).all.contains_key(id) {
            return Err("no such customer".into());
        }
        Ok((g, self.blobs(id, game)?))
    }
    pub(crate) fn busy_of(&self, id: &str) -> Result<Arc<Mutex<()>>, String> {
        self.busy(id)
    }
    pub(crate) fn room_for(&self, id: &str, bytes: u64) -> Result<(), String> {
        self.make_room(id, bytes)
    }

    /// Makes a save count whose files are all here. With `busy` locked.
    pub(crate) fn keep(&self, id: &str, blobs: &Blobs, list: &[u8], save: &Save, base: Option<&str>, from: (&str, &str)) -> Result<Went, String> {
        let blob = blobs.put(list)?;
        blobs.settle(save.files.iter().map(|f| f.blob.sha256.clone())).map_err(|e| e.to_string())?;
        std::fs::File::open(self.at(id)).and_then(|d| d.sync_all()).map_err(|e| e.to_string())?;
        let beside = self.change_saves(&mut lock(&self.held), id, |s| {
            let i = s.games.iter().position(|g| g.game == save.game).unwrap_or_else(|| {
                s.games.push(GameSaves { game: save.game.clone(), ..GameSaves::default() });
                s.games.len() - 1
            });
            s.next += 1;
            let g = &mut s.games[i];
            if !save.title.is_empty() {
                g.title = save.title.clone();
            }
            let new = Version { n: s.next, save: blob, bytes: save.bytes(), files: save.files.len(), when: now_ms(), session: from.0.into(), station: from.1.into(), made_with: save.made_with.clone() };
            // nothing new: also one that came before, whose answer was lost
            if g.current().is_some_and(|c| c.save == new.save) {
                return false;
            }
            let beside = g.add(new, base);
            g.trim(MOST_VERSIONS);
            beside
        })?;
        self.sweep(id, &save.game);
        Ok(if beside { Went::Beside } else { Went::Kept })
    }

    /// Has this version of a game count from now on. The others stay.
    pub fn choose(&self, id: &str, game: &str, n: u64) -> Result<(), String> {
        self.change_saves(&mut lock(&self.held), id, |s| {
            for g in s.games.iter_mut().filter(|g| g.game == game && g.version(n).is_some()) {
                g.now = Some(n);
                g.asks.clear();
            }
        })
    }

    /// Deletes the saves of a game, all versions.
    pub fn drop_game(&self, id: &str, game: &str) -> Result<(), String> {
        let busy = self.busy(id)?;
        let _busy = lock(&busy);
        self.change_saves(&mut lock(&self.held), id, |s| s.games.retain(|g| g.game != game))?;
        self.sweep(id, game);
        Ok(())
    }

    /// The version of each game that counts, with its files, for a copy: `f` is called for each game while nothing of theirs changes.
    pub fn each_save(&self, id: &str, mut f: impl FnMut(&Save, &dyn Fn(&SavedFile) -> PathBuf) -> Result<(), String>) -> Result<(), String> {
        let busy = self.busy(id)?;
        let _busy = lock(&busy);
        for g in self.saves(id) {
            let Some(v) = g.current() else { continue };
            let b = self.blobs(id, &g.game)?;
            let s = b.save(&v.save).ok_or_else(|| format!("the saves of {} can't be read", g.title))?;
            if s.files.iter().any(|x| !b.has(&x.blob)) {
                return Err(format!("the saves of {} can't be read", g.title));
            }
            f(&s, &|x| b.path(&x.blob.sha256))?;
        }
        Ok(())
    }

    /// Takes a folder with the saves of a game, which counts from now on: what was left out of it.
    pub fn take_in(&self, id: &str, saved: &Saved, root: &Path) -> Result<Vec<String>, String> {
        if !is_game(&saved.game) {
            return Err("no name of a game".into());
        }
        let busy = self.busy(id)?;
        let _busy = lock(&busy);
        let most = self.get(id).ok_or("no such customer")?.most;
        let b = self.blobs(id, &saved.game)?;
        let taken = copy(&b, &HashMap::new(), root, most, &|n| self.make_room(id, n).is_ok()).map_err(|e| match e {
            NotKept::TooLarge => "it is too large".into(),
            NotKept::NoRoom => NO_ROOM.into(),
            NotKept::Failed(e) => e,
            NotKept::Visitor => String::new(),
        });
        let (mut files, _, left_out) = match taken {
            Ok(t) => t,
            Err(e) => {
                self.sweep(id, &saved.game);
                return Err(e);
            }
        };
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let save = Save { game: saved.game.clone(), title: crate::clean(&saved.title, 200), made_with: crate::clean(&saved.made_with, 200), files };
        save.check(most)?;
        let base = self.saves(id).iter().find(|g| g.game == save.game).and_then(|g| g.current()).map(|v| v.save.sha256.clone());
        self.keep(id, &b, &serde_json::to_vec(&save).map_err(|e| e.to_string())?, &save, base.as_deref(), ("", ""))?;
        Ok(left_out)
    }

    /// Everything that a station is given of one.
    pub(crate) fn out(&self, id: &str) -> Result<Out, String> {
        let busy = self.busy(id)?;
        let _busy = lock(&busy);
        let (settings, games) = lock(&self.held).all.get(id).map(|o| (o.person.customer.settings.clone(), o.saves.games.clone())).ok_or("no such customer")?;
        let mut all = All { settings, ..All::default() };
        let mut files = HashMap::new();
        for g in games.iter().take(MOST_GAMES) {
            let Some(v) = g.current() else { continue };
            let b = self.blobs(id, &g.game)?;
            let Some(s) = b.save(&v.save) else { return Err(format!("the saves of {} can't be read", g.title)) };
            all.bytes += s.bytes();
            files.extend(s.files.into_iter().map(|f| (f.blob.sha256, b.clone())));
            files.insert(v.save.sha256.clone(), b);
            all.games.push(v.save.clone());
        }
        let list = serde_json::to_vec(&all).map_err(|e| e.to_string())?;
        Ok(Out { all: blob_of(&list), list, files })
    }

    /// Keeps what they chose in a session, unless they have chosen in a later one.
    pub(crate) fn keep_settings(&self, id: &str, session: &str, settings: BTreeMap<String, Value>) -> Result<(), String> {
        self.change_person(&mut lock(&self.held), id, |p| {
            let at = |s: &str| p.visits.iter().position(|v| v.session == s);
            if at(session) >= at(&p.chose) {
                (p.customer.settings, p.chose) = (settings, session.into());
            }
        })
    }

    // ------------------------------------------------------------------------------------------------------- who is where

    fn save_placed(&self, h: &Held) {
        store::write_json(&self.dir.join("placed.json"), &h.placed).unwrap_or_else(crate::log);
    }

    pub(crate) fn who(&self, id: &str) -> Option<Who> {
        self.get(id).map(|c| Who { id: c.id, name: c.name, most: c.most, desk: String::new() })
    }

    /// The station where one is, as far as is known.
    pub fn is_at(&self, id: &str) -> Option<(Public, String)> {
        lock(&self.held).placed.iter().find(|p| p.customer == id).map(|p| (p.key, p.station.clone()))
    }
    /// The customer at a station, in the session that is there.
    pub fn at_station(&self, key: &Public, session: &str) -> Option<String> {
        lock(&self.held).placed.iter().find(|p| p.key == *key && p.session.as_deref() == Some(session)).map(|p| p.customer.clone())
    }

    /// They are about to be put there. On the disk before the order goes out, so that it is known whatever happens then.
    pub(crate) fn place(&self, id: &str, key: &Public, station: &str) -> Result<(), String> {
        let mut h = lock(&self.held);
        let mut new: Vec<Placed> = h.placed.iter().filter(|p| if p.key == *key { p.session.is_some() } else { p.customer != id }).cloned().collect();
        new.push(Placed { key: *key, station: station.into(), customer: id.into(), session: None, ordered: true });
        store::write_json(&self.dir.join("placed.json"), &new)?;
        h.placed = new;
        self.changed();
        Ok(())
    }

    /// The order was refused, or never went out.
    pub(crate) fn not_placed(&self, key: &Public, id: &str) {
        let mut h = lock(&self.held);
        h.placed.retain(|p| p.key != *key || p.customer != id || p.session.is_some());
        self.save_placed(&h);
        self.changed();
    }

    /// What a station says of its session, and whose it says that is. True: their session began.
    pub(crate) fn seen(&self, key: &Public, station: &str, session: Option<(&str, Option<&str>)>, answered: bool) -> bool {
        let mut h = lock(&self.held);
        if !h.placed.iter().any(|p| p.key == *key) {
            return false;
        }
        let was = h.placed.clone();
        let mut new = None;
        let lost: Vec<Maybe> = h.placed.iter().filter(|p| p.key == *key && p.session.is_none() && !p.ordered && !answered && session.is_none_or(|s| s.1 != Some(p.customer.as_str()))).map(|p| Maybe { key: p.key, station: p.station.clone(), customer: p.customer.clone() }).collect();
        if !lost.is_empty() {
            h.maybe.extend(lost);
            let more = h.maybe.len().saturating_sub(200);
            h.maybe.drain(..more);
            store::write_json(&self.dir.join("maybe.json"), &h.maybe).unwrap_or_else(crate::log);
        }
        for p in h.placed.iter_mut().filter(|p| p.key == *key && p.session.is_none()) {
            p.ordered &= !answered;
            // only whom this desk put there
            if let Some((s, _)) = session.filter(|s| s.1 == Some(p.customer.as_str())) {
                if !was.iter().any(|w| w.key == *key && w.session.as_deref() == Some(s)) {
                    p.session = Some(s.into());
                    new = Some((p.customer.clone(), Visit { session: s.into(), key: *key, station: station.into(), when: now_ms() }));
                }
            }
        }
        // what was before is over once another session is there, or none
        h.placed.retain(|p| p.key != *key || match &p.session {
            Some(s) => session.is_some_and(|x| x.0 == s),
            None => p.ordered,
        });
        let keep = |h: &Held| if h.placed != was {
            self.save_placed(h);
            self.changed();
        };
        let Some((id, visit)) = new else {
            keep(&h);
            return false;
        };
        let done = self.change_person(&mut h, &id, |p| {
            p.customer.last = visit.when;
            p.visits.retain(|v| v.session != visit.session);
            p.visits.push(visit);
            let more = p.visits.len().saturating_sub(MOST_VISITS);
            p.visits.drain(..more);
        });
        done.unwrap_or_else(crate::log);
        // the visit first: a session that is known here has it
        keep(&h);
        true
    }

    /// Whether this session at this station was this customer's, so that its saves are theirs.
    pub(crate) fn was_there(&self, id: &str, key: &Public, session: &str) -> bool {
        let mut h = lock(&self.held);
        let known = |v: &Visit| v.key == *key && v.session == session;
        if let Some(o) = h.all.values().find(|o| o.person.visits.iter().any(known)) {
            return o.person.customer.id == id;
        }
        // or in one of which was never heard whether it began
        let Some(i) = h.maybe.iter().position(|m| m.key == *key && m.customer == id) else { return false };
        let m = h.maybe[i].clone();
        let done = self.change_person(&mut h, id, |p| {
            p.customer.last = p.customer.last.max(now_ms());
            p.visits.push(Visit { session: crate::clean(session, 64), key: *key, station: m.station, when: now_ms() });
        });
        if let Err(e) = done {
            crate::log(e);
            return false;
        }
        h.maybe.remove(i);
        store::write_json(&self.dir.join("maybe.json"), &h.maybe).unwrap_or_else(crate::log);
        true
    }

    /// The customer whose session it was.
    pub fn whose(&self, key: &Public, session: &str) -> Option<String> {
        lock(&self.held).all.iter().find(|(_, o)| o.person.visits.iter().any(|v| v.key == *key && v.session == session)).map(|x| x.0.clone())
    }

    pub(crate) fn is_gone(&self, id: &str) -> bool {
        lock(&self.held).gone.iter().any(|g| g.id == id)
    }
    /// Those that a station has to be told aren't any more.
    pub(crate) fn gone_for(&self, key: &Public) -> Vec<String> {
        let key = crate::hex(key);
        lock(&self.held).gone.iter().filter(|g| g.left.contains(&key)).map(|g| g.id.clone()).take(200).collect()
    }
    pub(crate) fn told_gone(&self, key: &Public, ids: &[String]) {
        let key = crate::hex(key);
        let mut h = lock(&self.held);
        h.gone.iter_mut().filter(|g| ids.contains(&g.id)).for_each(|g| g.left.retain(|k| *k != key));
        store::write_json(&self.dir.join("gone.json"), &h.gone).unwrap_or_else(crate::log);
    }
}
