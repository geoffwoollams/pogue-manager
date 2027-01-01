//! How long was played, where, and what: counted from what the stations tell, each thing once, and kept apart from the log.
//!
//! What a session comes to is gathered by itself, and added to its customer's and its station's when it is over.
use crate::customers::Customers;
use crate::events::{Page, What};
use crate::keys::Public;
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;

const MOST_GAMES: usize = 2000;
const MOST_NAMES: usize = 300;
const MOST_DAYS: usize = 400;
/// Sessions of a station that aren't known to be over.
const MOST_LIVE: usize = 20;
const DAY_MS: u64 = 24 * 3600 * 1000;
/// Nothing that takes longer is believed.
const LONGEST_MS: u64 = 14 * DAY_MS;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct GameStats {
    pub kind: String,
    /// Played, in milliseconds.
    pub ms: u64,
    pub starts: u32,
    pub crashes: u32,
    /// When it was started last, in milliseconds since 1970.
    pub last: u64,
}

/// What a customer's visits come to, or all that was played at a station.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Totals {
    pub visits: u32,
    /// When the first and the last began, in milliseconds since 1970.
    pub first: u64,
    pub last: u64,
    /// Played; two games at once count once.
    pub ms: u64,
    /// The time that was given, and that it wasn't locked.
    pub given_ms: u64,
    pub used_ms: u64,
    pub crashes: u32,
    /// By title.
    pub games: BTreeMap<String, GameStats>,
    /// Played on each day, by its number since 1970 where the desk is.
    pub days: BTreeMap<u32, u64>,
    /// In how many games by whom, by the name that was shown.
    pub with: BTreeMap<String, u32>,
}

impl Totals {
    pub fn add(&mut self, o: &Totals) {
        self.visits += o.visits;
        self.first = if self.first == 0 || o.first == 0 { self.first.max(o.first) } else { self.first.min(o.first) };
        self.last = self.last.max(o.last);
        self.ms += o.ms;
        self.given_ms += o.given_ms;
        self.used_ms += o.used_ms;
        self.crashes += o.crashes;
        for (t, g) in &o.games {
            let e = self.games.entry(t.clone()).or_default();
            if !g.kind.is_empty() {
                e.kind = g.kind.clone();
            }
            (e.ms, e.starts, e.crashes, e.last) = (e.ms + g.ms, e.starts + g.starts, e.crashes + g.crashes, e.last.max(g.last));
        }
        o.days.iter().for_each(|(d, ms)| *self.days.entry(*d).or_default() += ms);
        o.with.iter().for_each(|(w, n)| *self.with.entry(w.clone()).or_default() += n);
        self.trim();
    }

    fn trim(&mut self) {
        while self.days.len() > MOST_DAYS {
            self.days.pop_first();
        }
        while self.games.len() > MOST_GAMES {
            let least = self.games.iter().min_by_key(|g| (g.1.ms, g.1.last)).map(|g| g.0.clone()).expect("there are some");
            self.games.remove(&least);
        }
        while self.with.len() > MOST_NAMES {
            let least = self.with.iter().min_by_key(|w| w.1).map(|w| w.0.clone()).expect("there are some");
            self.with.remove(&least);
        }
    }

    /// The games by the time they were played, the longest first.
    pub fn top(&self) -> Vec<(&String, &GameStats)> {
        let mut all: Vec<_> = self.games.iter().collect();
        all.sort_by(|a, b| (b.1.ms, b.1.starts, a.0).cmp(&(a.1.ms, a.1.starts, b.0)));
        all
    }
}

/// A session as far as it is known.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
struct Ledger {
    session: String,
    totals: Totals,
    /// Up to when it is counted.
    at: u64,
    locked: bool,
    paused: bool,
    /// As much is given as is used.
    unlimited: bool,
    /// The games that run, by title, and how often each does.
    open: BTreeMap<String, u32>,
    /// The station's program was started again in the middle: it ran until then, unless something better is known.
    cut: Option<u64>,
}

impl Ledger {
    fn new(session: &str, when: u64) -> Ledger {
        Ledger { session: session.into(), totals: Totals { visits: 1, first: when, last: when, ..Totals::default() }, at: when, ..Ledger::default() }
    }

    /// Counts up to this moment.
    fn advance(&mut self, to: u64, offset_ms: i64) {
        // out of order: it was counted already
        let Some(ms) = to.checked_sub(self.at).filter(|ms| *ms > 0) else { return };
        let from = std::mem::replace(&mut self.at, to);
        if ms > LONGEST_MS || self.locked {
            return;
        }
        self.totals.used_ms += ms;
        if self.unlimited {
            self.totals.given_ms = self.totals.used_ms;
        }
        if self.paused || self.open.is_empty() {
            return;
        }
        self.totals.ms += ms;
        for g in self.open.keys() {
            self.totals.games.entry(g.clone()).or_default().ms += ms;
        }
        let mut t = from;
        while t < to {
            let local = t.saturating_add_signed(offset_ms);
            let end = (local - local % DAY_MS + DAY_MS).saturating_add_signed(-offset_ms).clamp(t + 1, to);
            *self.totals.days.entry((local / DAY_MS) as u32).or_default() += end - t;
            t = end;
        }
    }

    fn close(&mut self, game: &str) {
        if let Some(n) = self.open.get_mut(game) {
            *n -= 1;
            if *n == 0 {
                self.open.remove(game);
            }
        }
    }

    fn note(&mut self, when: u64, what: &What, offset: i64) {
        use What::*;
        if let (Some(cut), false) = (self.cut, matches!(what, CutOff | Started)) {
            // nothing better came
            self.advance(cut, offset);
            (self.at, self.cut) = (self.at.max(when), None);
            self.open.clear();
        }
        if matches!(what, Started) {
            self.cut.get_or_insert(self.at);
            return;
        }
        self.advance(when, offset);
        match what {
            Launched { game, kind, with } => {
                *self.open.entry(game.clone()).or_default() += 1;
                let g = self.totals.games.entry(game.clone()).or_default();
                (g.kind, g.starts, g.last) = (kind.clone(), g.starts + 1, g.last.max(when));
                with.iter().filter(|w| !w.is_empty() && *w != crate::events::FORMER).for_each(|w| *self.totals.with.entry(w.clone()).or_default() += 1);
                self.totals.trim();
            }
            Ended { game, kind, secs } => {
                if self.open.contains_key(game) {
                    self.close(game);
                } else if !self.totals.games.contains_key(game) {
                    // its start was among what is lost
                    let ms = (secs * 1000).min(LONGEST_MS);
                    self.totals.games.insert(game.clone(), GameStats { kind: kind.clone(), ms, starts: 1, last: when.saturating_sub(ms), crashes: 0 });
                    self.totals.trim();
                }
            }
            Crashed { game, kind } => {
                self.close(game);
                let g = self.totals.games.entry(game.clone()).or_default();
                (g.kind, g.crashes) = (kind.clone(), g.crashes + 1);
                self.totals.crashes += 1;
                self.totals.trim();
            }
            Paused => self.paused = true,
            Resumed => self.paused = false,
            SessionReady => {
                // until then it was getting ready
                (self.totals.used_ms, self.totals.ms, self.locked) = (0, 0, false);
                if self.unlimited {
                    self.totals.given_ms = 0;
                }
            }
            SessionBegan { secs } => (self.totals.given_ms, self.unlimited) = (secs * 1000, *secs == 0),
            Unlimited => (self.totals.given_ms, self.unlimited, self.locked) = (self.totals.used_ms, true, false),
            TimeAdded { secs } => {
                self.totals.given_ms += secs * 1000;
                self.locked = false;
            }
            TimeSet { secs } => {
                self.totals.given_ms = self.totals.used_ms + secs * 1000;
                (self.locked, self.unlimited) = (*secs == 0, false);
            }
            Locked | TimeUp => self.locked = true,
            Unlocked => self.locked = false,
            CutOff => {
                // that was its last sign of life
                (self.cut, self.paused) = (Some(self.at), false);
                self.open.clear();
            }
            _ => {}
        }
    }
}

/// What is known of a station.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Station {
    /// Up to where what it told is counted.
    era: String,
    n: u64,
    /// The last ones: after another start of the computer some may come again under another numbering.
    recent: VecDeque<(u64, String, String)>,
    live: Vec<Ledger>,
    totals: Totals,
}

/// What a customer's comes to, and the sessions that were added last.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Theirs {
    totals: Totals,
    done: VecDeque<String>,
}

#[derive(Default)]
struct Held {
    stations: HashMap<Public, Station>,
    customers: HashMap<String, Theirs>,
}

pub struct Stats {
    dir: PathBuf,
    held: Mutex<Held>,
    /// How far the desk's time is from that of 1970, in milliseconds.
    offset: AtomicI64,
    rev: AtomicU64,
}

const FILE: &str = "stats.json";

impl Stats {
    pub(crate) fn open(dir: PathBuf, customers: &Customers) -> Result<Stats, String> {
        store::folder(&dir)?;
        let mut held = Held::default();
        for f in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            let Some(key) = name.strip_suffix(".json").and_then(crate::keys::from_hex) else { continue };
            match store::read_large(&f.path()) {
                Ok(s) => drop(held.stations.insert(key, s.unwrap_or_default())),
                Err(e) => crate::log(e),
            }
        }
        let mut ids = Vec::new();
        customers.read(|c, _, _| ids.push(c.id.clone()));
        for id in ids {
            let Some(d) = customers.at_folder(&id) else { continue };
            match store::read_large(&d.join(FILE)) {
                Ok(s) => drop(held.customers.insert(id, s.unwrap_or_default())),
                Err(e) => crate::log(e),
            }
        }
        Ok(Stats { dir, held: Mutex::new(held), offset: AtomicI64::new(0), rev: AtomicU64::new(1) })
    }

    /// How far the time here is from UTC, for the days.
    pub fn local(&self, secs: i32) {
        self.offset.store(i64::from(secs) * 1000, Ordering::SeqCst);
    }
    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::SeqCst)
    }

    /// Counts what a station told. When it can't be kept, nothing of it counts, and it is to come again.
    pub(crate) fn take(&self, key: &Public, page: &Page, now: u64, customers: &Customers) -> Result<(), String> {
        let offset = self.offset.load(Ordering::SeqCst);
        let mut h = lock(&self.held);
        let mut s = h.stations.get(key).cloned().unwrap_or_default();
        let same = s.era == page.era;
        let mut last = if same { s.n } else { 0 };
        let mut over = Vec::new();
        for t in &page.list {
            if t.n <= last {
                continue;
            }
            last = t.n;
            let what = if t.what.is_desks() { continue } else { t.what.clean() };
            let mark = (t.n, crate::clean(&t.session, 64), what.word_of());
            if !same && s.recent.contains(&mark) {
                continue;
            }
            s.recent.push_back(mark);
            while s.recent.len() > 100 {
                s.recent.pop_front();
            }
            let when = now.saturating_sub(t.ago_ms);
            let session = crate::clean(&t.session, 64);
            if matches!(what, What::Started) {
                s.live.iter_mut().for_each(|l| l.note(when, &what, offset));
                continue;
            }
            if session.is_empty() {
                continue;
            }
            let i = s.live.iter().position(|l| l.session == session).unwrap_or_else(|| {
                // a game that ends after its session belongs to nothing that is still counted
                if !matches!(what, What::Ended { .. } | What::Crashed { .. } | What::Expired { .. } | What::Withdrawn { .. } | What::LobbyClosed { .. } | What::Left { .. } | What::CutOff) {
                    s.live.push(Ledger::new(&session, when));
                    return s.live.len() - 1;
                }
                usize::MAX
            });
            if let Some(l) = s.live.get_mut(i) {
                l.note(when, &what, offset);
                if what == What::SessionEnded {
                    // its games are ended with it, and may say so only afterwards
                    l.open.clear();
                    over.push(s.live.remove(i));
                }
            }
        }
        while s.live.len() > MOST_LIVE {
            over.push(s.live.remove(0));
        }
        (s.era, s.n) = (page.era.clone(), last.max(if same { s.n } else { 0 }));
        for l in over {
            s.totals.add(&l.totals);
            if let Some(id) = customers.whose(key, &l.session) {
                let mut c = h.customers.get(&id).cloned().unwrap_or_default();
                // once, also when what follows here fails and it all comes again
                if c.done.contains(&l.session) {
                    continue;
                }
                c.totals.add(&l.totals);
                c.done.push_back(l.session);
                while c.done.len() > 200 {
                    c.done.pop_front();
                }
                if let Some(d) = customers.at_folder(&id) {
                    store::write_json(&d.join(FILE), &c)?;
                    h.customers.insert(id, c);
                }
            }
        }
        store::write_json(&self.dir.join(format!("{}.json", crate::hex(key))), &s)?;
        h.stations.insert(*key, s);
        self.rev.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// A session that goes on, as it would be if it ended now; `alive`: its station is there.
    fn so_far(&self, l: &Ledger, now: u64, alive: bool) -> Totals {
        let mut l = l.clone();
        if alive && l.cut.is_none() {
            l.advance(now, self.offset.load(Ordering::SeqCst));
        }
        l.totals
    }

    /// Of every customer, with what they play now. `alive` says whether a station is there.
    pub fn customers(&self, customers: &Customers, now: u64, alive: impl Fn(&Public) -> bool) -> HashMap<String, Totals> {
        let mut all: HashMap<String, Totals> = HashMap::new();
        let mut whose = HashMap::new();
        customers.read(|c, v, _| {
            all.insert(c.id.clone(), Totals::default());
            whose.extend(v.iter().rev().take(MOST_LIVE).map(|v| ((v.key, v.session.clone()), c.id.clone())));
        });
        let h = lock(&self.held);
        for (id, t) in &mut all {
            if let Some(c) = h.customers.get(id) {
                *t = c.totals.clone();
            }
        }
        for (key, s) in &h.stations {
            for l in &s.live {
                if let Some(t) = whose.get(&(*key, l.session.clone())).and_then(|id| all.get_mut(id)) {
                    t.add(&self.so_far(l, now, alive(key)));
                }
            }
        }
        all
    }

    pub fn station(&self, key: &Public, now: u64, alive: bool) -> Totals {
        let h = lock(&self.held);
        let Some(s) = h.stations.get(key) else { return Totals::default() };
        let mut t = s.totals.clone();
        s.live.iter().for_each(|l| t.add(&self.so_far(l, now, alive)));
        t
    }

    /// A customer's begin anew.
    pub fn clear(&self, customers: &Customers, id: &str) -> Result<(), String> {
        let mut h = lock(&self.held);
        let d = customers.at_folder(id).ok_or("no such customer")?;
        let mut c = h.customers.get(id).cloned().unwrap_or_default();
        // one that goes on doesn't bring the old ones back; what it had until now goes with them
        c.totals = Totals::default();
        for (key, s) in h.stations.iter().filter(|(k, s)| s.live.iter().any(|l| customers.whose(k, &l.session).as_deref() == Some(id))).map(|(k, s)| (*k, s.clone())).collect::<Vec<_>>() {
            let mut s = s;
            for l in s.live.iter_mut().filter(|l| customers.whose(&key, &l.session).as_deref() == Some(id)) {
                s.totals.add(&Totals { visits: 0, ..l.totals.clone() });
                l.totals = Totals { visits: 1, first: l.at, last: l.at, ..Totals::default() };
            }
            store::write_json(&self.dir.join(format!("{}.json", crate::hex(&key))), &s)?;
            h.stations.insert(key, s);
        }
        store::write_json(&d.join(FILE), &c)?;
        h.customers.insert(id.into(), c);
        self.rev.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Calls `f` while nothing here changes.
    pub(crate) fn still<R>(&self, f: impl FnOnce() -> R) -> R {
        let _h = lock(&self.held);
        f()
    }

    /// Takes what a customer's came to from a copy of their folder.
    pub(crate) fn bring(&self, customers: &Customers, id: &str, from: &Path) -> Result<(), String> {
        let Some(t) = store::read_large::<Theirs>(&from.join(FILE))? else { return Ok(()) };
        let mut h = lock(&self.held);
        store::write_json(&customers.at_folder(id).ok_or("no such customer")?.join(FILE), &t)?;
        h.customers.insert(id.into(), t);
        self.rev.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// The customer was deleted.
    pub(crate) fn forget(&self, id: &str) {
        lock(&self.held).customers.remove(id);
        self.rev.fetch_add(1, Ordering::SeqCst);
    }
    /// These names were theirs.
    pub(crate) fn forget_names(&self, names: &std::collections::HashSet<String>, customers: &Customers) {
        let mut h = lock(&self.held);
        for (id, c) in h.customers.iter_mut().filter(|(_, c)| c.totals.with.keys().any(|w| names.contains(w))) {
            c.totals.with.retain(|w, _| !names.contains(w));
            if let Some(d) = customers.at_folder(id) {
                store::write_json(&d.join(FILE), c).unwrap_or_else(crate::log);
            }
        }
        for (key, s) in &mut h.stations {
            let some = |t: &Totals| t.with.keys().any(|w| names.contains(w));
            if some(&s.totals) || s.live.iter().any(|l| some(&l.totals)) {
                s.totals.with.retain(|w, _| !names.contains(w));
                s.live.iter_mut().for_each(|l| l.totals.with.retain(|w, _| !names.contains(w)));
                store::write_json(&Path::new(&self.dir).join(format!("{}.json", crate::hex(key))), s).unwrap_or_else(crate::log);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Told;
    use What::*;

    const MIN: u64 = 60_000;
    /// A Monday at noon.
    const T: u64 = 1_699_876_800_000;

    struct Bench {
        dir: PathBuf,
        c: Customers,
        s: Stats,
        n: u64,
    }
    impl Bench {
        fn new(name: &str) -> Bench {
            let dir = std::env::temp_dir().join(format!("pogue-arcade-stats-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let c = Customers::open(dir.join("customers")).unwrap();
            let s = Stats::open(dir.join("stats"), &c).unwrap();
            Bench { dir, c, s, n: 0 }
        }
        fn visit(&self, id: &str, key: &Public, session: &str) {
            self.c.place(id, key, "PC", false).unwrap();
            assert!(self.c.seen(key, "PC", Some((session, Some(id))), Some(id)));
        }
        /// Minutes after T, and what happened then.
        fn page(&mut self, session: &str, all: &[(u64, What)]) -> Page {
            let list = all.iter().map(|(m, w)| {
                self.n += 1;
                Told { n: self.n, ago_ms: (10_000 - m) * MIN, session: session.into(), player: String::new(), what: w.clone() }
            }).collect();
            Page { era: "e".into(), list, lost: 0 }
        }
        fn take(&self, key: &Public, p: &Page) {
            self.s.take(key, p, T + 10_000 * MIN, &self.c).unwrap();
        }
        fn of(&self, id: &str) -> Totals {
            self.s.customers(&self.c, T + 10_000 * MIN, |_| false).remove(id).unwrap()
        }
    }
    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    fn starts(g: &str, with: &[&str]) -> What {
        Launched { game: g.into(), kind: "ps2".into(), with: with.iter().map(|w| w.to_string()).collect() }
    }
    fn ends(g: &str, m: u64) -> What {
        Ended { game: g.into(), kind: "ps2".into(), secs: m * 60 }
    }

    #[test]
    fn counted_by_hand() {
        let mut b = Bench::new("hand");
        let k = [1; 32];
        let (mia, other) = (b.c.add("Mia").unwrap(), b.c.add("Mia").unwrap());
        b.visit(&mia, &k, "aa");
        let p = b.page("aa", &[
            (0, SessionBegan { secs: 3600 }),
            // two minutes to get ready don't count
            (2, SessionReady),
            (5, starts("A", &["Bo"])),
            // both at once for ten minutes
            (15, starts("B", &[])),
            (25, ends("A", 20)),
            (30, Paused),
            (40, Resumed),
            (45, Locked),
            (60, Unlocked),
            (65, Crashed { game: "B".into(), kind: "ps2".into() }),
            (66, starts("A", &["Bo", "Cy"])),
            (70, TimeAdded { secs: 600 }),
        ]);
        b.take(&k, &p);
        // the same once more, and a part of it
        b.take(&k, &p);
        // while they are still there, up to the last that was heard
        assert_eq!(b.of(&mia).ms, (25 + 5 + 5 + 4) * MIN);
        let p = b.page("aa", &[(80, ends("A", 14)), (90, SessionEnded)]);
        b.take(&k, &p);
        let t = b.of(&mia);
        assert_eq!((t.visits, t.crashes, t.given_ms, t.used_ms), (1, 1, 70 * MIN, (43 + 30) * MIN));
        assert_eq!(t.ms, (25 + 5 + 5 + 14) * MIN);
        assert_eq!((t.games["A"].ms, t.games["A"].starts, t.games["A"].last), ((20 + 14) * MIN, 2, T + 66 * MIN));
        assert_eq!((t.games["B"].ms, t.games["B"].crashes), ((10 + 5 + 5 + 5) * MIN, 1));
        assert_eq!((t.with["Bo"], t.with["Cy"]), (2, 1));
        assert_eq!(t.days.values().sum::<u64>(), t.ms);
        assert_eq!(b.of(&other), Totals::default());
        assert_eq!(b.s.station(&k, 0, false), t);
        // read again
        let s = Stats::open(b.dir.join("stats"), &b.c).unwrap();
        assert_eq!(s.customers(&b.c, 0, |_| false)[&mia], t);
        b.s.clear(&b.c, &mia).unwrap();
        assert_eq!(b.of(&mia), Totals::default());
        assert_eq!(b.s.station(&k, 0, false), t);
    }

    #[test]
    fn without_a_limit() {
        let mut b = Bench::new("unlimited");
        let k = [4; 32];
        let p = b.page("aa", &[
            (0, SessionBegan { secs: 0 }), (3, SessionReady), (23, Locked), (40, Unlocked), (50, TimeSet { secs: 600 }), (55, Unlimited), (60, SessionEnded),
        ]);
        b.take(&k, &p);
        let t = b.s.station(&k, 0, false);
        assert_eq!((t.given_ms, t.used_ms), (40 * MIN, 40 * MIN));
    }

    #[test]
    fn over_midnight_and_cut_off() {
        let mut b = Bench::new("night");
        let k = [2; 32];
        let mia = b.c.add("Mia").unwrap();
        b.visit(&mia, &k, "aa");
        b.s.local(3600);
        // 23:30 there
        let p = b.page("aa", &[(630, SessionBegan { secs: 7200 }), (630, starts("A", &[]))]);
        b.take(&k, &p);
        // the plug was pulled at 0:20, and it is back at 1:00; it says so in this order
        let p = b.page("aa", &[(720, Started), (680, CutOff), (720, Locked), (730, Unlocked), (731, starts("A", &[])), (741, SessionEnded)]);
        b.take(&k, &p);
        let t = b.of(&mia);
        assert_eq!((t.ms, t.used_ms), ((50 + 10) * MIN, (50 + 11) * MIN));
        let day = (T / DAY_MS) as u32;
        assert_eq!(t.days, BTreeMap::from([(day, 30 * MIN), (day + 1, 30 * MIN)]));
    }

    #[test]
    fn numbers_that_come_again() {
        let mut b = Bench::new("again");
        let k = [3; 32];
        let mia = b.c.add("Mia").unwrap();
        b.visit(&mia, &k, "aa");
        let mut p = b.page("aa", &[(0, SessionBegan { secs: 60 }), (0, starts("A", &[])), (5, ends("A", 5))]);
        b.take(&k, &p);
        // the computer was started again, and the desk's answer had been lost
        p.era = "f".into();
        b.take(&k, &p);
        assert_eq!((b.of(&mia).ms, b.of(&mia).games["A"].starts), (5 * MIN, 1));
        // a clock that jumped back, and hostile numbers
        let mut p = b.page("aa", &[(2, starts("A", &[])), (6, ends("A", 1))]);
        p.era = "f".into();
        p.list[0].ago_ms = u64::MAX;
        b.take(&k, &p);
        assert_eq!(b.of(&mia).games["A"].starts, 2);
        assert!(b.of(&mia).ms <= 6 * MIN);
    }
}
