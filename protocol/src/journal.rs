//! The log at the desk: what happened at every station, a line each, in files that are only added to.
//!
//! There are at most [`MOST`] lines: the oldest file goes as a whole. A line that is damaged loses only itself.
use crate::events::{loose, EventsNow, Page, What, FORMER};
use crate::keys::{as_hex, Public};
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MOST: usize = 200_000;
const EACH_FILE: usize = 10_000;
/// Left free on this computer's disk.
const SPARE: u64 = 1 << 30;
/// So many can come from one station at once, after this app or the station was off; then so many a minute. The rest waits there.
const AT_ONCE: f64 = 6000.0;
const EACH_MINUTE: f64 = 30.0;
/// Older than this is as old as this.
const OLDEST_MS: u64 = 400 * DAY_MS;
const DAY_MS: u64 = 24 * 3600 * 1000;
/// Of so many deleted customers it is remembered which sessions were theirs.
const MOST_FORMER: usize = 2000;

/// A thing that happened.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    /// In milliseconds since 1970, by this computer's clock.
    pub when: u64,
    #[serde(with = "as_hex")]
    pub key: Public,
    /// The station's name at that time.
    pub station: String,
    /// Empty: outside a session.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    /// Who did it, as others saw them; empty when nobody did.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub player: String,
    #[serde(deserialize_with = "loose")]
    pub what: What,
}

#[derive(Serialize, Deserialize)]
struct Line {
    /// The station's numbering and its number there; none for what this desk wrote itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<(String, u64)>,
    #[serde(flatten)]
    entry: Entry,
}

/// A customer who was deleted, for what is only heard of them afterwards. Their names aren't in it as such.
#[derive(Serialize, Deserialize, Clone)]
struct Former {
    /// Which station, which session there, when it began, and when it went on for the last time as far as is known.
    sessions: Vec<(String, String, u64, u64)>,
    salt: String,
    /// The checksums of the names they had.
    names: HashSet<String>,
    /// Where each session is in the list, and from when to when any of them may have been: made when it is first asked.
    #[serde(skip)]
    at: Option<HashMap<(String, String), usize>>,
    #[serde(skip)]
    span: (u64, u64),
}
impl Former {
    /// The session of theirs that this is, at this station.
    fn session(&mut self, id: &(String, String)) -> Option<&mut (String, String, u64, u64)> {
        if self.at.is_none() {
            let mut at = HashMap::new();
            for (i, s) in self.sessions.iter().enumerate() {
                at.entry((s.0.clone(), s.1.clone())).or_insert(i);
            }
            self.span = (self.sessions.iter().map(|s| s.2.saturating_sub(60_000)).min().unwrap_or(0), self.sessions.iter().map(|s| s.3 + DAY_MS).max().unwrap_or(0));
            self.at = Some(at);
        }
        let i = *self.at.as_ref()?.get(id)?;
        self.sessions.get_mut(i)
    }
    fn sum(&self, name: &str) -> String {
        crate::saves::blob_of(format!("{} {name}", self.salt).as_bytes()).sha256
    }
}

struct Tokens {
    left: f64,
    since: Instant,
    /// Nothing is asked for before this.
    after: Option<Instant>,
}

#[derive(Default)]
struct Held {
    ready: bool,
    /// By their time, the oldest first.
    all: Vec<Arc<Entry>>,
    /// Up to where each station's are here.
    have: HashMap<Public, (String, u64)>,
    tokens: HashMap<Public, Tokens>,
    /// The oldest first.
    former: Vec<Former>,
}
impl Held {
    /// Takes the names of deleted customers out: whether another name of theirs was learned with that.
    fn without_former(&mut self, e: &mut Entry) -> bool {
        let mut learned = false;
        if self.former.is_empty() {
            return false;
        }
        let id = (crate::hex(&e.key), e.session.clone());
        let mut in_it = e.what.names();
        for f in &mut self.former {
            let mut later = 0;
            let own = f.session(&id).filter(|_| !e.session.is_empty()).is_some_and(|s| {
                if e.when > s.3 + DAY_MS / 24 {
                    (s.3, later) = (e.when, e.when + DAY_MS);
                    learned = true;
                }
                true
            });
            f.span.1 = f.span.1.max(later);
            if own {
                let renamed = if let What::Renamed { from, to, .. } = &e.what { vec![from.clone(), to.clone()] } else { vec![] };
                for n in renamed.into_iter().chain([e.player.clone()]).filter(|n| !n.is_empty() && n != FORMER && *n != e.station) {
                    let sum = f.sum(&n);
                    learned |= f.names.len() < 1000 && f.names.insert(sum);
                }
                if !e.player.is_empty() {
                    e.player = FORMER.into();
                }
            }
            if in_it.is_empty() || !own && !((f.span.0..f.span.1).contains(&e.when) && f.sessions.iter().any(|s| (s.2.saturating_sub(60_000)..s.3 + DAY_MS).contains(&e.when))) {
                continue;
            }
            let theirs: HashSet<String> = in_it.iter().filter(|n| f.names.contains(&f.sum(n))).cloned().collect();
            if !theirs.is_empty() {
                e.what = e.what.without(&theirs);
                in_it.retain(|n| !theirs.contains(n));
            }
        }
        learned
    }

    /// What may come from this station now.
    fn tokens(&mut self, key: &Public) -> &mut Tokens {
        let t = self.tokens.entry(*key).or_insert(Tokens { left: AT_ONCE, since: Instant::now(), after: None });
        t.left = (t.left + t.since.elapsed().as_secs_f64() / 60.0 * EACH_MINUTE).min(AT_ONCE);
        t.since = Instant::now();
        t
    }

    /// With a clock that was ahead and is right again: nothing in it can be from later than now.
    fn not_from_later(&mut self) {
        let now = now_ms();
        for e in self.all.iter_mut().rev().take_while(|e| e.when > now + 60_000) {
            Arc::make_mut(e).when = now;
        }
    }
}

/// The files, the oldest first, and the lines in the last one.
#[derive(Default)]
struct Disk {
    files: Vec<u64>,
    lines: usize,
}

pub struct Journal {
    dir: PathBuf,
    /// Locked for the whole of a write, and always before `held`: a slow disk is waited for by nobody who only reads.
    disk: Mutex<Disk>,
    held: Mutex<Held>,
    trouble: Mutex<Option<String>>,
    is_ready: Condvar,
    rev: AtomicU64,
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn insert(all: &mut Vec<Arc<Entry>>, e: Entry) {
    let i = if all.last().is_none_or(|l| l.when <= e.when) { all.len() } else { all.partition_point(|x| x.when <= e.when) };
    all.insert(i, Arc::new(e));
}

impl Journal {
    /// It is read on a thread of its own; until then it is empty.
    pub(crate) fn open(dir: &Path, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Arc<Journal>, String> {
        let me = Arc::new(Journal { dir: dir.join("log"), disk: Mutex::default(), held: Mutex::default(), trouble: Mutex::default(), is_ready: Condvar::new(), rev: AtomicU64::new(1) });
        store::folder(&me.dir)?;
        let j = me.clone();
        std::thread::Builder::new().name("arcade-log".into()).spawn(move || {
            let mut d = lock(&j.disk);
            let h = j.read_all(&mut d);
            *lock(&j.held) = h;
            drop(d);
            j.rev.fetch_add(1, Ordering::SeqCst);
            j.is_ready.notify_all();
            wake();
        }).map_err(|e| e.to_string())?;
        Ok(me)
    }

    fn file(&self, n: u64) -> PathBuf {
        self.dir.join(format!("{n:08}.log"))
    }
    fn have_file(&self) -> PathBuf {
        self.dir.join("have.json")
    }

    fn former_file(&self) -> PathBuf {
        self.dir.join("former.json")
    }

    fn read_all(&self, d: &mut Disk) -> Held {
        let mut h = Held { ready: true, ..Held::default() };
        let kept = store::read_json::<Vec<(String, String, u64)>>(&self.have_file()).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default();
        h.have = kept.into_iter().filter_map(|(k, era, n)| Some((crate::keys::from_hex(&k)?, (era, n)))).collect();
        h.former = store::read_large(&self.former_file()).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default();
        d.files = std::fs::read_dir(&self.dir).into_iter().flatten().flatten().filter_map(|f| f.file_name().to_str()?.strip_suffix(".log")?.parse().ok()).collect();
        d.files.sort_unstable();
        // a line that is there twice, as after a write that failed and had got there all the same, counts once
        let mut told: HashMap<Public, (String, u64)> = HashMap::new();
        for n in &d.files {
            let mut b = Vec::new();
            if let Err(e) = std::fs::File::open(self.file(*n)).and_then(|f| f.take(64 << 20).read_to_end(&mut b)) {
                crate::log(format_args!("{}: {e}", self.file(*n).display()));
            }
            d.lines = 0;
            for l in b.split(|c| *c == b'\n').filter(|l| !l.is_empty()) {
                d.lines += 1;
                let Ok(l) = serde_json::from_slice::<Line>(l) else { continue };
                if let Some((era, n)) = l.from {
                    if told.get(&l.entry.key).is_some_and(|t| t.0 == era && t.1 >= n) {
                        continue;
                    }
                    told.insert(l.entry.key, (era.clone(), n));
                    h.have.insert(l.entry.key, (era, n));
                }
                h.all.push(Arc::new(l.entry));
            }
            // a line that wasn't finished stays alone
            if b.last().is_some_and(|c| *c != b'\n') {
                d.lines = EACH_FILE;
            }
        }
        h.all.sort_by_key(|e| e.when);
        h.all.drain(..h.all.len().saturating_sub(MOST));
        h.not_from_later();
        h
    }

    fn ready(&self) -> MutexGuard<'_, Held> {
        let mut h = lock(&self.held);
        while !h.ready {
            h = self.is_ready.wait(h).unwrap_or_else(|e| e.into_inner());
        }
        h
    }

    /// The files, once they were read.
    fn ready_disk(&self) -> MutexGuard<'_, Disk> {
        drop(self.ready());
        lock(&self.disk)
    }

    /// Why nothing could be written the last time.
    pub fn trouble(&self) -> Option<String> {
        lock(&self.trouble).clone()
    }

    /// Whether it has been read.
    pub fn is_ready(&self) -> bool {
        lock(&self.held).ready
    }
    /// Another number whenever something changed.
    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::SeqCst)
    }
    /// All of it, the oldest first.
    pub fn read<R>(&self, f: impl FnOnce(&[Arc<Entry>]) -> R) -> R {
        f(&lock(&self.held).all)
    }

    /// Deletes everything. What stations had told already doesn't come again.
    pub fn clear(&self) -> Result<(), String> {
        if !self.is_ready() {
            return Err("the log is still being read".into());
        }
        let mut d = lock(&self.disk);
        self.save_have()?;
        // the newest last: until then it says more than the older ones
        while let Some(n) = d.files.first().copied() {
            match std::fs::remove_file(self.file(n)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", self.file(n).display())),
                _ => d.files.remove(0),
            };
        }
        d.lines = 0;
        lock(&self.held).all = vec![];
        self.rev.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Takes somebody's name out of all of it: in what they did in these sessions, and in what others did with them meanwhile. The
    /// names that were theirs. `id`: whose accounts' lines lose it too, whenever they are from. `called`: those that are known. What is only heard later comes without them too.
    pub(crate) fn forget(&self, id: &str, visits: &[crate::customers::Visit], called: [String; 2]) -> Result<HashSet<String>, String> {
        let d = self.ready_disk();
        let mut theirs: HashMap<Public, HashSet<&str>> = HashMap::new();
        for v in visits {
            theirs.entry(v.key).or_default().insert(&v.session);
        }
        let own = |e: &Entry| theirs.get(&e.key).is_some_and(|s| s.contains(e.session.as_str()));
        let mut names: HashSet<String> = called.into();
        let mut when: HashMap<(Public, &str), (u64, u64)> = HashMap::new();
        self.read(|all| for e in all {
            let Some(s) = theirs.get(&e.key).and_then(|s| s.get(e.session.as_str())) else { continue };
            let w = when.entry((e.key, *s)).or_insert((e.when, e.when));
            *w = (w.0.min(e.when), w.1.max(e.when));
            names.insert(e.player.clone());
            if let What::Renamed { from, to, .. } = &e.what {
                names.extend([from.clone(), to.clone()]);
            }
        });
        // one without a name goes by the station's
        self.read(|all| {
            let stations: HashSet<&String> = all.iter().map(|e| &e.station).collect();
            names.retain(|n| !n.is_empty() && n != FORMER && !stations.contains(n));
        });
        {
            let mut h = lock(&self.held);
            let now = now_ms();
            let old = now.saturating_sub(OLDEST_MS);
            // the last one at a station may still go on
            let is_last = |i: usize| !visits[i + 1..].iter().any(|v| v.key == visits[i].key);
            let last = |i: usize, v: &crate::customers::Visit| if is_last(i) { now } else { when.get(&(v.key, v.session.as_str())).map_or(v.when, |w| w.1.max(v.when)) };
            let sessions = visits.iter().enumerate().map(|(i, v)| (crate::hex(&v.key), v.session.clone(), v.when, last(i, v))).filter(|s| s.3 >= old).collect();
            let mut f = Former { sessions, salt: crate::hex(&crate::random::<16>()), names: HashSet::new(), at: None, span: (0, 0) };
            f.names = names.iter().map(|n| f.sum(n)).collect();
            h.former.push(f);
            h.former.retain(|f| f.sessions.iter().any(|s| s.3 >= old));
            let more = h.former.len().saturating_sub(MOST_FORMER);
            h.former.drain(..more);
            store::write_json(&self.former_file(), &h.former)?;
        }
        // one after the other, none inside another: each line is looked up, not held against them all
        let mut all: Vec<(u64, u64)> = when.into_values().map(|w| (w.0.saturating_sub(60_000), w.1 + 60_000)).collect();
        all.sort_unstable();
        let mut when: Vec<(u64, u64)> = Vec::new();
        for w in all {
            match when.last_mut().filter(|l| w.0 <= l.1) {
                Some(l) => l.1 = l.1.max(w.1),
                None => when.push(w),
            }
        }
        let new = |e: &Entry| -> Option<Entry> {
            let own = own(e);
            let near = own || when.get(when.partition_point(|w| w.1 < e.when)).is_some_and(|w| w.0 <= e.when);
            let what = e.what.without_account(id);
            let player = if own && !e.player.is_empty() { FORMER.into() } else { e.player.clone() };
            let new = Entry { player, what: if near { what.without(&names) } else { what }, ..e.clone() };
            (new != *e).then_some(new)
        };
        for n in &d.files {
            let file = self.file(*n);
            let b = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let mut changed = false;
            let mut all = Vec::with_capacity(b.len());
            for l in b.split_inclusive(|c| *c == b'\n') {
                match serde_json::from_slice::<Line>(l).ok().and_then(|l| Some((l.from, new(&l.entry)?))) {
                    Some((from, entry)) => {
                        changed = true;
                        serde_json::to_writer(&mut all, &Line { from, entry }).map_err(|e| e.to_string())?;
                        all.push(b'\n');
                    }
                    None => all.extend(l),
                }
            }
            if changed {
                store::write(&file, &all)?;
            }
        }
        for e in &mut lock(&self.held).all {
            if let Some(n) = new(e) {
                *e = Arc::new(n);
            }
        }
        self.rev.fetch_add(1, Ordering::SeqCst);
        Ok(names)
    }

    fn save_have(&self) -> Result<(), String> {
        let all: Vec<(String, String, u64)> = lock(&self.held).have.iter().map(|(k, (era, n))| (crate::hex(k), era.clone(), *n)).collect();
        store::write_json(&self.have_file(), &all)
    }

    fn write(&self, d: &mut Disk, lines: Vec<Line>) -> Result<(), String> {
        let r = self.write_lines(d, lines);
        *lock(&self.trouble) = r.clone().err();
        r
    }

    /// The same for what a station tells, before anything is counted of it.
    pub(crate) fn without_former(&self, key: &Public, page: &Page, now: u64) -> Page {
        let mut page = page.clone();
        let mut h = self.ready();
        let mut learned = false;
        for t in &mut page.list {
            let mut e = Entry { when: now.saturating_sub(t.ago_ms.min(OLDEST_MS)), key: *key, station: String::new(), session: t.session.clone(), player: String::new(), what: t.what.clone() };
            learned |= h.without_former(&mut e);
            t.what = e.what;
        }
        if learned {
            store::write_json(&self.former_file(), &h.former).unwrap_or_else(crate::log);
        }
        page
    }

    fn write_lines(&self, d: &mut Disk, mut lines: Vec<Line>) -> Result<(), String> {
        if lines.is_empty() {
            return Ok(());
        }
        {
            let mut h = lock(&self.held);
            let learned = lines.iter_mut().fold(false, |l, x| h.without_former(&mut x.entry) || l);
            if learned {
                store::write_json(&self.former_file(), &h.former)?;
            }
        }
        if crate::update::free(&self.dir) < SPARE {
            return Err("the disk is full: the log stops".into());
        }
        if d.files.is_empty() || d.lines >= EACH_FILE {
            // the numbers are known without the lines that go
            self.save_have()?;
            while d.files.len() >= MOST / EACH_FILE {
                let _ = std::fs::remove_file(self.file(d.files.remove(0)));
            }
            d.files.push(d.files.last().map_or(1, |n| n + 1));
            d.lines = 0;
        }
        let mut b = Vec::new();
        for l in &lines {
            serde_json::to_writer(&mut b, l).map_err(|e| e.to_string())?;
            b.push(b'\n');
        }
        let file = self.file(*d.files.last().expect("there is one"));
        let r = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&file).and_then(|mut f| {
            let was = f.metadata()?.len();
            // what is there of it goes again, if that can be: it comes once more
            f.write_all(&b).and_then(|_| f.sync_data()).inspect_err(|_| drop(f.set_len(was)))
        });
        if let Err(e) = r {
            // some of it may be there: the next ones go into another file
            d.lines = EACH_FILE;
            return Err(format!("{}: {e}", file.display()));
        }
        d.lines += lines.len();
        let mut h = lock(&self.held);
        h.not_from_later();
        for l in lines {
            if let Some(from) = l.from {
                h.have.insert(l.entry.key, from);
            }
            insert(&mut h.all, l.entry);
        }
        // some at a time: each time, all the others are moved
        if h.all.len() >= MOST + MOST / 100 {
            let more = h.all.len() - MOST;
            h.all.drain(..more);
        }
        self.rev.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Something that this desk knows by itself.
    pub(crate) fn note(&self, key: &Public, station: &str, when: u64, what: What) {
        self.note_of(key, station, when, ("", ""), what);
    }

    /// The same, in a session, of a customer by this name.
    pub(crate) fn note_in(&self, key: &Public, station: &str, session: &str, name: &str, what: What) {
        self.note_of(key, station, now_ms(), (session, name), what);
    }

    fn note_of(&self, key: &Public, station: &str, when: u64, (session, player): (&str, &str), what: What) {
        // a station can cause these as often as it likes
        if matches!(what, What::Updated | What::WentAway | What::CameBack | What::SavesSent { .. } | What::SavesKept { .. } | What::SavesTwice { .. } | What::SavesNotKept { .. }) {
            let mut h = self.ready();
            let t = h.tokens(key);
            if t.left < 1.0 {
                return;
            }
            t.left -= 1.0;
        }
        let entry = Entry { when, key: *key, station: station.into(), session: session.into(), player: crate::clean(player, 64), what: what.clean() };
        if let Err(e) = self.write(&mut self.ready_disk(), vec![Line { from: None, entry }]) {
            crate::log(e);
        }
    }

    /// Whether a station has something that is to be asked for now: from which number on, in which numbering.
    pub(crate) fn wants(&self, key: &Public, now: &EventsNow) -> Option<(String, u64)> {
        let mut h = lock(&self.held);
        if !h.ready {
            return None;
        }
        let have = h.have.get(key).filter(|x| x.0 == now.era).map_or(0, |x| x.1);
        let t = h.tokens(key);
        (now.last > have && t.left >= 1.0 && t.after.is_none_or(|a| Instant::now() > a)).then(|| (now.era.clone(), have))
    }

    pub(crate) fn has(&self, key: &Public) -> Option<(String, u64)> {
        lock(&self.held).have.get(key).cloned()
    }

    /// Takes what a station told: it is asked for what follows once this is on the disk.
    /// `now`: when it came.
    pub(crate) fn take(&self, key: &Public, station: &str, page: Page, now: u64) -> Result<(), String> {
        let mut d = self.ready_disk();
        let have = self.has(key).filter(|x| x.0 == page.era).map_or(0, |x| x.1);
        let mut lines = Vec::new();
        let mut last = have;
        for t in page.list {
            if t.n <= last || lines.len() >= 1000 {
                continue;
            }
            last = t.n;
            let what = if t.what.is_desks() { What::Other { name: "?".into() } } else { t.what.clean() };
            let entry = Entry { when: now.saturating_sub(t.ago_ms.min(OLDEST_MS)), key: *key, station: station.into(), session: crate::clean(&t.session, 64), player: crate::clean(&t.player, 64), what };
            lines.push(Line { from: Some((crate::clean(&page.era, 64), t.n)), entry });
        }
        if let Some(first) = lines.first().filter(|_| page.lost > 0) {
            // just before those that are left; not a number of its own
            let entry = Entry { when: first.entry.when, session: String::new(), player: String::new(), what: What::Lost { count: page.lost.min(1_000_000_000) }, ..first.entry.clone() };
            lines.insert(0, Line { from: None, entry });
        }
        let n = lines.len();
        let r = self.write(&mut d, lines);
        if let Some(t) = lock(&self.held).tokens.get_mut(key) {
            t.left -= n as f64;
            t.after = match &r {
                Err(_) => Some(Instant::now() + Duration::from_secs(60)),
                Ok(()) if n == 0 => Some(Instant::now() + Duration::from_secs(5)),
                Ok(()) => None,
            };
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::customers::Visit;
    use crate::events::Told;

    fn open(dir: &Path) -> Arc<Journal> {
        store::folder(dir).unwrap();
        Journal::open(dir, Arc::new(|| {})).unwrap()
    }

    /// Customers with as many visits as are kept: who they were is known after a start too.
    #[test]
    fn many_visits_of_former_ones() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-former-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let j = open(&dir);
        for i in 0..9 {
            let v: Vec<_> = (0..5000).map(|n| Visit { session: format!("{:032x}", i * 5000 + n), key: [7; 32], station: "PC".into(), when: now_ms() }).collect();
            j.forget("", &v, [format!("Name{i}"), String::new()]).unwrap();
        }
        drop(j);
        assert_eq!(open(&dir).ready().former.len(), 9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A write that failed and was there all the same: what came again after it is there once.
    #[test]
    fn lines_that_are_there_twice() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-twice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let j = open(&dir);
        let told = |n| Told { n, ago_ms: 0, session: "s".into(), player: "Bo".into(), what: What::Paused };
        j.take(&[8; 32], "PC", Page { era: "e".into(), list: vec![told(1), told(2)], lost: 0 }, now_ms()).unwrap();
        j.note(&[8; 32], "PC", now_ms(), What::StationAdded);
        let file = j.file(1);
        drop(j);
        let b = std::fs::read(&file).unwrap();
        let first: Vec<u8> = b.split_inclusive(|c| *c == b'\n').take(2).flatten().copied().collect();
        std::fs::write(&file, [b, first].concat()).unwrap();
        let j = open(&dir);
        let all = j.ready().all.len();
        assert_eq!((all, j.has(&[8; 32])), (3, Some(("e".into(), 2))));
        j.take(&[8; 32], "PC", Page { era: "e".into(), list: vec![told(2), told(3)], lost: 0 }, now_ms()).unwrap();
        drop(j);
        assert_eq!(open(&dir).ready().all.len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Sessions without an end can last for days.
    #[test]
    fn long_sessions_of_former_ones() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-days-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let j = open(&dir);
        let v = Visit { session: "s".into(), key: [7; 32], station: "PC".into(), when: now_ms() - 3 * DAY_MS };
        j.forget("", &[v], ["Miranda".into(), String::new()]).unwrap();
        let t = Told { n: 1, ago_ms: 0, session: "o".into(), player: "Bo".into(), what: What::Launched { game: "x".into(), kind: "windows".into(), with: vec!["Miranda".into()] } };
        j.take(&[8; 32], "PC 2", Page { era: "e".into(), list: vec![t], lost: 0 }, now_ms()).unwrap();
        assert!(!j.read(|l| format!("{l:?}").contains("Miranda")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
