//! The desk's side: it fetches what the games of some stations made, puts together what fits the same computers, and hands it out with
//! the other files. Its owner says which stations give any: whoever plays there could leave something in what a game makes, which would
//! then be used at the others.
use super::*;
use crate::keys::Public;
use crate::lock;
use crate::message::*;
use crate::owner::{Console, Inner, Line, Link, Stock};
use crate::sender::{digits, FAST};
use crate::wire::Channel;

use std::time::{Duration, Instant};

/// All that is kept; what didn't change for longest goes first.
const MOST: u64 = 20 << 30;
/// Left free on the desk's disk.
const SPARE: u64 = 4 << 30;
/// A larger one goes out whole to every station of a kind: only when there is a twentieth more in it than in the last, and only so
/// often, in seconds. Until then a station keeps what it has made.
const SMALL: u64 = 20 << 20;
const APART: u64 = 3600;
/// At so many stations a game has to come to a bad end with a pack before it is thrown away, and so often before there is no more.
const BAD_AT: usize = 2;
const MOST_DROPS: u32 = 3;
const MOST_SEEN: usize = 50;
/// More than a station has games.
const MOST_GAMES: u32 = 20_000;

const EVERY: Duration = Duration::from_secs(1);
const ANSWER: Duration = Duration::from_secs(20);
const LATER: Duration = Duration::from_secs(20);

/// A station, as it was when it last said.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(default)]
struct Seen {
    kind: String,
    card: String,
    driver: String,
    fits: Names,
    /// Those of them that are made there before anybody plays.
    ahead: Names,
    /// What games came to a bad end with there, by what it was for.
    bad: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(default)]
struct Shelf {
    game: String,
    title: String,
    /// The checksum and size of what is handed out now.
    pack: Option<(String, u64)>,
    /// All that was handed out before, and all that was fetched for it.
    was: Vec<String>,
    from: Vec<String>,
    /// The stations that gave any of it, in hex.
    givers: Names,
    drops: u32,
    /// The stations that are to begin anew with it, in hex.
    anew: Names,
    /// Seconds since 1970.
    changed: u64,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(default)]
struct Kept {
    /// By their keys in hex.
    stations: BTreeMap<String, Seen>,
    /// The stations whose games give theirs.
    from: Names,
    shelves: BTreeMap<String, Shelf>,
}

/// Stations that can use the same shaders.
#[derive(Clone, Debug, PartialEq)]
pub struct Alike {
    /// Empty when it isn't known.
    pub card: String,
    pub driver: String,
    pub members: Vec<Member>,
    /// How many games there is something for, and its size.
    pub games: usize,
    pub size: u64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub key: Public,
    pub gives: bool,
}

pub(crate) struct Shelves {
    folder: Folder,
    kept: Noted<Kept>,
    /// One station after another.
    fetching: Mutex<()>,
}

/// What is remembered between two visits to a station.
#[derive(Default)]
struct Mind {
    /// What it was told, and the number of what it said.
    told: Option<bool>,
    coming: Vec<String>,
    rev: u32,
    /// These wait there to be fetched.
    waits: Vec<Shaders>,
    /// These didn't come as they should have.
    wrong: HashSet<String>,
    not_before: Option<Instant>,
    /// Then there is more to fetch.
    later: Option<Instant>,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn remember(all: &mut Vec<String>, one: &str) {
    all.retain(|s| s != one);
    all.push(one.into());
    let n = all.len().saturating_sub(MOST_SEEN);
    all.drain(..n);
}

/// Throws away all that this station had a part in, here and at the others: it may be in what they made since, too.
fn withdraw(k: &mut Kept, key: &str) {
    for (f, s) in k.shelves.iter_mut().filter(|s| s.1.givers.contains(key)) {
        (s.pack, s.was, s.from, s.givers, s.changed) = (None, vec![], vec![], Names::new(), 0);
        s.anew = k.stations.iter().filter(|x| x.1.fits.contains(f)).map(|x| x.0.clone()).collect();
    }
}
/// Whether there is enough more in it than in the last one, which had `had` bytes.
fn is_worth(more: u64, had: u64) -> bool {
    more > 0 && (had < SMALL || more >= had / 20)
}

/// What a station said about this, made safe.
pub(crate) fn tame(s: &mut ShadersStatus) {
    s.kind = crate::clean(&s.kind, 100);
    s.card = crate::clean(&s.card, 200);
    s.driver = crate::clean(&s.driver, 200);
}
fn tame_list(all: &mut Vec<Shaders>) {
    use crate::files::is_sha;
    let mut had = HashSet::new();
    all.retain(|s| is_sha(&s.fits) && had.insert(s.fits.clone()));
    for s in all {
        s.game = crate::clean(&s.game, 200);
        s.title = crate::clean(&s.title, 120);
        s.made = s.made.take().filter(|m| is_sha(&m.0) && (1..=LARGEST_PACK).contains(&m.1));
        s.bad.retain(|b| is_sha(b));
        s.bad.truncate(10);
    }
}

impl Shelves {
    /// `is_there`: whether a station is still on the list.
    pub fn open(dir: PathBuf, is_there: impl Fn(&str) -> bool) -> std::result::Result<Shelves, String> {
        let me = Shelves { folder: Folder::open(dir.clone())?, kept: Noted::open(dir.join("shaders.json")), fetching: Mutex::new(()) };
        me.kept.change(|k| {
            k.stations.retain(|s, _| is_there(s));
            k.from.retain(|s| is_there(s));
            let gone: Names = k.shelves.values().flat_map(|s| &s.givers).filter(|s| !is_there(s)).cloned().collect();
            gone.iter().for_each(|s| withdraw(k, s));
            // what isn't as it was noted isn't handed out
            let there = me.folder.all();
            k.shelves.iter_mut().for_each(|(f, s)| s.pack = s.pack.take().filter(|p| there.get(f) == Some(p)));
        });
        me.clear();
        Ok(me)
    }

    /// Throws away what fits none of the stations any more, and what is too much.
    fn clear(&self) {
        let left = self.kept.change(|k| {
            let stations = &k.stations;
            k.shelves.retain(|f, _| stations.values().any(|s| s.fits.contains(f)));
            let mut all: Vec<(u64, String, u64)> = k.shelves.iter().filter_map(|(f, s)| Some((s.changed, f.clone(), s.pack.as_ref()?.1))).collect();
            all.sort();
            let mut much: u64 = all.iter().map(|x| x.2).sum();
            for (_, f, size) in all {
                if much <= MOST {
                    break;
                }
                k.shelves.remove(&f);
                much -= size;
            }
            k.shelves.iter().filter(|s| s.1.pack.is_some()).map(|s| s.0.clone()).collect::<Names>()
        });
        self.folder.only(&|f| left.contains(f));
    }

    /// What a station said of its games: all of it.
    fn heard(&self, key: &Public, status: &ShadersStatus, list: &[Shaders]) {
        let key = crate::hex(key);
        self.kept.change(|k| {
            k.stations.insert(key.clone(), Seen {
                kind: status.kind.clone(), card: status.card.clone(), driver: status.driver.clone(), fits: list.iter().map(|s| s.fits.clone()).collect(),
                ahead: list.iter().filter(|s| s.ahead).map(|s| s.fits.clone()).collect(),
                bad: list.iter().filter(|s| !s.bad.is_empty()).map(|s| (s.fits.clone(), s.bad.clone())).collect(),
            });
            for s in list.iter().filter(|s| !s.bad.is_empty()) {
                let (all, Some(shelf)) = (&k.stations, k.shelves.get_mut(&s.fits)) else { continue };
                let had = |b: &String| shelf.was.contains(b);
                let at = all.values().filter(|x| x.bad.get(&s.fits).is_some_and(|b| b.iter().any(had))).count();
                if at >= BAD_AT {
                    crate::log(format_args!("{}: it came to a bad end with its shared shaders at {at} stations, and they are thrown away", s.title));
                    (shelf.pack, shelf.was, shelf.from, shelf.givers) = (None, vec![], vec![], Names::new());
                    shelf.drops += 1;
                    shelf.anew = all.iter().filter(|x| x.1.fits.contains(&s.fits)).map(|x| x.0.clone()).collect();
                }
            }
        });
        self.clear();
    }

    fn forget(&self, key: &Public) {
        let key = crate::hex(key);
        self.kept.change(|k| {
            k.stations.remove(&key);
            k.from.remove(&key);
            withdraw(k, &key);
        });
        self.clear();
    }

    fn gives(&self, key: &Public) -> bool {
        lock(&self.kept.is).from.contains(&crate::hex(key))
    }
    fn anew(&self, key: &Public) -> Vec<String> {
        let key = crate::hex(key);
        lock(&self.kept.is).shelves.iter().filter(|s| s.1.anew.contains(&key)).map(|s| s.0.clone()).take(100).collect()
    }
    /// What another station makes ahead and gives, and this one needn't make too. `is_there`: whether one is connected.
    fn coming(&self, key: &Public, is_there: &dyn Fn(&Public) -> bool) -> Vec<String> {
        // (asked before `is` is taken: whoever holds a line may want that)
        let from = lock(&self.kept.is).from.clone();
        let there: Names = from.into_iter().filter(|g| is_there(&digits(g))).collect();
        let (key, k) = (crate::hex(key), lock(&self.kept.is));
        let Some(at) = k.stations.get(&key).filter(|_| !k.from.contains(&key)) else { return vec![] };
        let givers: Vec<&Seen> = k.from.intersection(&there).filter_map(|g| k.stations.get(g)).collect();
        at.ahead.iter().filter(|f| k.shelves.get(*f).is_none_or(|s| s.pack.is_none() && s.drops < MOST_DROPS))
            .filter(|f| givers.iter().any(|g| g.ahead.contains(*f) && !g.bad.contains_key(*f))).take(station::MOST_COMING).cloned().collect()
    }
    fn began_anew(&self, key: &Public, all: &[String]) {
        let key = crate::hex(key);
        self.kept.change(|k| all.iter().for_each(|f| {
            k.shelves.get_mut(f).map(|s| s.anew.remove(&key));
        }));
    }

    /// Whether this is worth fetching: something that wasn't here yet.
    fn wants(&self, key: &Public, s: &Shaders) -> bool {
        let Some((sha, _)) = &s.made else { return false };
        lock(&self.kept.is).shelves.get(&s.fits).is_none_or(|x| x.drops < MOST_DROPS && !x.from.contains(sha) && !x.was.contains(sha) && !x.anew.contains(&crate::hex(key)))
    }

    /// For how long it stays there for now, in seconds.
    fn stays(&self, s: &Shaders) -> u64 {
        let k = lock(&self.kept.is);
        k.shelves.get(&s.fits).filter(|x| x.pack.as_ref().is_some_and(|p| p.1 >= SMALL)).map_or(0, |x| (x.changed + APART).saturating_sub(now()).min(APART))
    }

    /// Whether the games of this station give theirs. What one gave that doesn't any more is thrown away.
    fn give(&self, key: &Public, on: bool) {
        let key = crate::hex(key);
        self.kept.change(|k| {
            if on {
                k.from.insert(key);
            } else if k.from.remove(&key) {
                withdraw(k, &key);
            }
        });
        self.clear();
    }

    /// Puts what came from a station to what there is. The texts are for the log.
    fn take(&self, key: &Public, s: &Shaders, came: &Path) -> std::result::Result<(), String> {
        let Some((sha, _)) = &s.made else { return Ok(()) };
        let new = Pack::open_as(came, sha).map_err(|e| e.to_string())?;
        if new.fits != s.fits {
            return Err("it is for something else".into());
        }
        let old = lock(&self.kept.is).shelves.get(&s.fits).and_then(|x| x.pack.clone());
        let have = old.as_ref().and_then(|p| Pack::open_as(&self.folder.path(&s.fits, &p.0), &p.0).map_err(|e| crate::log(format_args!("shaders that were kept here: {e}"))).ok());
        let to = self.folder.new_file();
        let packs: Vec<&Pack> = have.iter().chain([&new]).collect();
        let w = write(&to, &s.fits, &packs, &[]).map_err(|e| e.to_string())?;
        let worth = w.filter(|w| have.as_ref().is_none_or(|h| is_worth(w.more, h.size())));
        let done = self.kept.change(|k| {
            // (it was told not to give any meanwhile)
            if !k.from.contains(&crate::hex(key)) {
                return Ok(());
            }
            if let Some(w) = &worth {
                self.folder.put(&to, &s.fits, &w.sha256).map_err(|e| e.to_string())?;
            }
            let x = k.shelves.entry(s.fits.clone()).or_default();
            (x.game, x.title) = (s.game.clone(), s.title.clone());
            remember(&mut x.from, sha);
            if let Some(w) = worth {
                remember(&mut x.was, &w.sha256);
                x.givers.insert(crate::hex(key));
                (x.pack, x.changed) = (Some((w.sha256, w.size)), now());
            }
            Ok(())
        });
        let _ = std::fs::remove_file(&to);
        self.clear();
        done
    }

    /// What this station is to have.
    fn stock(&self, key: &Public) -> Vec<Stock> {
        let k = lock(&self.kept.is);
        let Some(at) = k.stations.get(&crate::hex(key)) else { return vec![] };
        let mut had = HashSet::new();
        k.shelves.iter().filter(|(f, _)| at.fits.contains(*f)).filter_map(|(f, s)| {
            let (sha256, size) = s.pack.clone()?;
            let bad = at.bad.get(f).is_some_and(|b| b.len() > 1 || b.contains(&sha256));
            (!bad && !s.anew.contains(&crate::hex(key)) && had.insert(sha256.clone())).then(|| Stock {
                path: self.folder.path(f, &sha256),
                file: SharedFile { sha256, size, name: format!("shaders/{f}"), version: String::new(), kind: FileKind::Shaders },
            })
        }).collect()
    }

    fn alike(&self) -> Vec<Alike> {
        let k = lock(&self.kept.is);
        let mut all: BTreeMap<&str, (Alike, Names)> = BTreeMap::new();
        for (key, s) in &k.stations {
            let a = all.entry(&s.kind).or_insert_with(|| (Alike { card: s.card.clone(), driver: s.driver.clone(), members: vec![], games: 0, size: 0 }, Names::new()));
            a.0.members.push(Member { key: digits(key), gives: k.from.contains(key) });
            a.1.extend(s.fits.iter().cloned());
        }
        let mut all: Vec<Alike> = all.into_values().map(|(mut a, fits)| {
            let packs: Vec<(&str, u64)> = fits.iter().filter_map(|f| k.shelves.get(f)).filter_map(|s| Some((s.game.as_str(), s.pack.as_ref()?.1))).collect();
            // (a game may have two)
            (a.games, a.size) = (packs.iter().map(|p| p.0).collect::<HashSet<_>>().len(), packs.iter().map(|p| p.1).sum());
            a
        }).collect();
        all.sort_by(|a, b| b.members.len().cmp(&a.members.len()).then_with(|| (&a.card, &a.driver).cmp(&(&b.card, &b.driver))));
        all
    }
}

impl Console {
    /// The stations that said which shaders they can use, those that can use the same ones together; the most of one kind first.
    pub fn shaders(&self) -> Vec<Alike> {
        self.inner.shaders.alike()
    }
    /// Another number once what `shaders` and `shaders_for` say may have changed.
    pub fn shaders_changed(&self) -> u64 {
        self.inner.shaders.kept.changes.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// What fits this station now, to be handed out with its other files.
    pub fn shaders_for(&self, key: &Public) -> Vec<Stock> {
        self.inner.shaders.stock(key)
    }
    /// Whether the games of this station give the shaders they make to the others. Once they don't any more, what they gave is thrown
    /// away, at the stations too.
    pub fn take_shaders_from(&self, key: &Public, on: bool) {
        self.inner.shaders.give(key, on);
        if let Some(l) = self.inner.line(key) {
            l.ask_now();
        }
    }
}

fn ask(c: &mut Channel, r: &Request) -> Result<Answer> {
    c.send(r)?;
    c.read(Instant::now() + ANSWER)
}

impl Inner {
    /// For as long as a station is on the list.
    pub fn keep_sharing(&self, line: &Line) {
        let mut mind = Mind::default();
        loop {
            // (it looks at the other lines, so none is held)
            let key = lock(&line.now).kept.key;
            let coming = self.coming(&key);
            let (key, goes) = {
                let n = lock(&line.now);
                let key = n.kept.key;
                if n.removed {
                    drop(n);
                    // unless it is just being paired again
                    std::thread::sleep(EVERY);
                    if self.line(&key).is_none() && !self.closed() {
                        self.shaders.forget(&key);
                    }
                    return;
                }
                let s = n.status.as_ref().filter(|_| n.link == Link::Connected).map(|s| &s.0);
                let quiet = s.is_none_or(|s| matches!(s.state, State::Playing | State::Preparing));
                let said = s.and_then(|s| s.shaders.as_ref()).filter(|x| x.version == crate::SHADERS && x.rev != 0);
                let news = said.is_some_and(|x| x.rev != mind.rev || mind.told != Some(self.shaders.gives(&key)) || !quiet && (!mind.waits.is_empty() || mind.later.is_some_and(|t| t < Instant::now())) || !self.shaders.anew(&key).is_empty() || mind.coming != coming);
                let goes = news && mind.not_before.is_none_or(|t| t < Instant::now());
                if !goes {
                    drop(line.sleep(n, EVERY));
                }
                (key, goes)
            };
            if !goes {
                continue;
            }
            mind.not_before = None;
            if let Err(e) = self.reach(line).and_then(|mut c| self.share(line, &key, &mut c, &mut mind)) {
                if e.kind() == ErrorKind::Other || e.kind() == ErrorKind::InvalidData {
                    crate::log(format_args!("shaders: {e}"));
                }
                mind.not_before = Some(Instant::now() + LATER);
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    fn coming(&self, key: &Public) -> Vec<String> {
        self.shaders.coming(key, &|k| self.line(k).is_some_and(|l| lock(&l.now).link == Link::Connected))
    }

    fn share(&self, line: &Line, key: &Public, c: &mut Channel, mind: &mut Mind) -> Result<()> {
        let (collect, anew, coming) = (self.shaders.gives(key), self.shaders.anew(key), self.coming(key));
        let (mut list, mut rev) = (vec![], None);
        let status = loop {
            let a = ask(c, &Request::Shaders { from: list.len() as u32, collect, anew: anew.clone(), coming: coming.clone() })?;
            let (Some(p), Some(s)) = (a.shaders, a.status.shaders) else { return Err(Error::other("a station doesn't say what fits it")) };
            // it changed in the middle: once more
            if *rev.get_or_insert(p.rev) != p.rev || p.from as usize != list.len() {
                return Ok(());
            }
            let none = p.list.is_empty();
            list.extend(p.list);
            if list.len() as u32 >= p.of.min(MOST_GAMES) {
                break s;
            }
            if none {
                return Err(Error::other("a station says less of what fits it than it has"));
            }
        };
        self.shaders.began_anew(key, &anew);
        let rev = rev.unwrap_or(0);
        if rev == 0 {
            mind.not_before = Some(Instant::now() + EVERY);
            return Ok(());
        }
        let mut status = status;
        tame(&mut status);
        tame_list(&mut list);
        let before = (self.shaders.stock(key), mind.told);
        self.shaders.heard(key, &status, &list);
        (mind.told, mind.coming) = (Some(collect), coming);
        // what it was told changed what there is
        mind.rev = if anew.is_empty() { rev } else { 0 };
        if before != (self.shaders.stock(key), mind.told) {
            (self.wake)();
        }
        let (waits, later): (Vec<Shaders>, Vec<Shaders>) = list.into_iter().filter(|s| collect && self.shaders.wants(key, s) && s.made.as_ref().is_some_and(|m| !mind.wrong.contains(&m.0))).partition(|s| self.shaders.stays(s) == 0);
        mind.waits = waits;
        mind.later = later.iter().map(|s| self.shaders.stays(s)).min().map(|n| Instant::now() + Duration::from_secs(n + 1));
        // one station at a time: what it has stays there
        let Ok(_one) = self.shaders.fetching.try_lock() else {
            mind.not_before = Some(Instant::now() + Duration::from_secs(2));
            return Ok(());
        };
        while let Some(s) = mind.waits.last().cloned() {
            // another one may have brought the same meanwhile
            if self.shaders.wants(key, &s) && !self.fetch_shaders(line, c, &s, mind)? {
                mind.not_before = Some(Instant::now() + LATER);
                return Ok(());
            }
            mind.waits.pop();
        }
        Ok(())
    }

    /// False: not now.
    fn fetch_shaders(&self, line: &Line, c: &mut Channel, s: &Shaders, mind: &mut Mind) -> Result<bool> {
        let Some((sha, size)) = &s.made else { return Ok(true) };
        if crate::update::free(&self.shaders.folder.0) < SPARE + 3 * size {
            return Ok(false);
        }
        let part = self.shaders.folder.0.join(format!("part-{sha}"));
        let mut have = std::fs::symlink_metadata(&part).map_or(0, |m| m.len());
        if have > *size {
            have = 0;
        }
        while have < *size {
            if self.closed() || line.place().is_err() || !self.shaders.gives(&c.remote) {
                return Ok(false);
            }
            let much = (size - have).min(PIECE_SIZE as u64);
            self.pace.wait(much, if self.any_plays() { self.pace.gentle() } else { FAST });
            let mut m = vec![SHADERS];
            m.extend(digits(sha));
            m.extend(have.to_be_bytes());
            c.send_bytes(&m)?;
            let b = c.read_bytes(Instant::now() + ANSWER)?;
            if b == NOT_NOW {
                return Ok(false);
            }
            // it made another one since, which it will say
            if b == NOT_THERE {
                let _ = std::fs::remove_file(&part);
                return Ok(true);
            }
            if !b.starts_with(&m) || b.len() as u64 != SHADERS_HEAD as u64 + much {
                return Err(Error::other("a station gives something else"));
            }
            append(&part, have, &b[SHADERS_HEAD..])?;
            have += much;
        }
        let taken = self.shaders.take(&c.remote, s, &part);
        let _ = std::fs::remove_file(&part);
        match taken {
            Ok(()) => (self.wake)(),
            Err(e) => {
                crate::log(format_args!("{}: its shaders from a station aren't taken: {e}", s.title));
                mind.wrong.insert(sha.clone());
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{dir, files, mesa};
    use super::*;

    fn status(kind: &str) -> ShadersStatus {
        ShadersStatus { version: 1, rev: 1, kind: kind.into(), card: format!("card {kind}"), driver: "1".into() }
    }
    fn game(fits: &str) -> Shaders {
        Shaders { game: "nds:1".into(), title: "A game".into(), fits: fits.into(), ..Shaders::default() }
    }

    #[test]
    fn only_to_those_they_fit_and_no_longer() {
        let d = dir("desk");
        let s = Shelves::open(d.join("s"), |_| true).unwrap();
        let (a, b, c) = ([1; 32], [2; 32], [3; 32]);
        let (f, g) = (fits(&["a"]), fits(&["b"]));
        s.give(&a, true);
        s.heard(&a, &status("x"), &[game(&f)]);
        s.heard(&b, &status("x"), &[game(&f)]);
        s.heard(&c, &status("y"), &[game(&g)]);
        let bring = |fits: &str, n: u8, b: &[u8]| {
            let w = write(&d.join("in"), fits, &[], &files(&d, &[(&mesa(n), b)])).unwrap().unwrap();
            let g = Shaders { made: Some((w.sha256.clone(), w.size)), ..game(fits) };
            assert!(s.wants(&a, &g));
            s.take(&a, &g, &d.join("in")).unwrap();
            assert!(!s.wants(&a, &g));
            w.sha256
        };
        bring(&f, 1, b"one");
        let first = s.stock(&a);
        assert_eq!((first.len(), &first, s.stock(&c).len()), (1, &s.stock(&b), 0));
        assert_eq!(first[0].file.name, format!("shaders/{f}"));
        // more of the same: one with both, and the old one is gone
        bring(&f, 2, b"two");
        let second = s.stock(&b);
        assert_ne!(first, second);
        assert!(!first[0].path.exists());
        assert_eq!(Pack::open_as(&second[0].path, &second[0].file.sha256).unwrap().places().count(), 2);
        // more of a small one always counts. A large one is only sent to all when it is worth it, and not at once again
        bring(&f, 3, &[7; 10_000]);
        let few = s.stock(&b);
        bring(&f, 4, b"4");
        let third = s.stock(&b);
        assert_ne!(third, few);
        assert!(is_worth(1, SMALL - 1) && !is_worth(0, 10) && !is_worth(1 << 20, 200 << 20) && is_worth(10 << 20, 200 << 20));
        assert_eq!(s.stays(&game(&f)), 0);
        let large = |k: &mut Kept, n| k.shelves.get_mut(&f).unwrap().pack.as_mut().unwrap().1 = n;
        let size = third[0].file.size;
        s.kept.change(|k| large(k, SMALL));
        assert!((APART - 5..=APART).contains(&s.stays(&game(&f))));
        s.kept.change(|k| large(k, size));
        // damaged, or for something else
        std::fs::write(d.join("in"), "junk").unwrap();
        assert!(s.take(&a, &Shaders { made: Some(("0".repeat(64), 4)), ..game(&f) }, &d.join("in")).is_err());
        let w = write(&d.join("in"), &g, &[], &files(&d, &[(&mesa(1), b"x")])).unwrap().unwrap();
        assert!(s.take(&a, &Shaders { made: Some((w.sha256, w.size)), ..game(&f) }, &d.join("in")).is_err());
        assert_eq!(s.stock(&b), third);
        // after a restart too, but not what isn't there as it was
        let s2 = Shelves::open(d.join("s"), |_| true).unwrap();
        assert_eq!(s2.stock(&a), third);
        // one station gets a new driver: nothing fits it, and the other one still has it
        s.heard(&a, &status("z"), &[game(&g)]);
        assert_eq!((s.stock(&a).len(), s.stock(&b).len()), (0, 1));
        assert_eq!(s.alike().iter().map(|a| (a.members.len(), a.games)).collect::<Vec<_>>(), [(1, 1), (1, 0), (1, 0)]);
        // the last one too, or it is gone: they are thrown away
        s.forget(&b);
        assert!(!third[0].path.exists() && lock(&s.kept.is).shelves.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_games_dont_get_on_with_goes() {
        let d = dir("spoiled");
        let s = Shelves::open(d.join("s"), |_| true).unwrap();
        let f = fits(&["a"]);
        let all = [[1; 32], [2; 32], [3; 32]];
        all.iter().for_each(|k| s.heard(k, &status("x"), &[game(&f)]));
        s.give(&all[2], true);
        for round in 1..=MOST_DROPS {
            let w = write(&d.join("in"), &f, &[], &files(&d, &[(&mesa(round as u8), b"x")])).unwrap().unwrap();
            s.take(&all[2], &Shaders { made: Some((w.sha256, w.size)), ..game(&f) }, &d.join("in")).unwrap();
            let sha = s.stock(&all[0])[0].file.sha256.clone();
            let bad = |b: &str| Shaders { bad: vec![b.into()], ..game(&f) };
            // at one station it may be the station; what never came from here says nothing
            s.heard(&all[0], &status("x"), &[bad(&sha)]);
            s.heard(&all[1], &status("x"), &[bad(&"0".repeat(64))]);
            assert_eq!((s.stock(&all[0]).len(), s.stock(&all[2]).len()), (0, 1));
            s.heard(&all[1], &status("x"), &[bad(&sha)]);
            assert!(s.stock(&all[2]).is_empty());
            assert_eq!(s.anew(&all[2]), [f.clone()]);
            let made = Shaders { made: Some(("1".repeat(64), 5)), ..game(&f) };
            assert!(!s.wants(&all[2], &made));
            for k in &all {
                s.began_anew(k, &s.anew(k));
                s.heard(k, &status("x"), &[game(&f)]);
            }
            assert_eq!(s.wants(&all[2], &made), round < MOST_DROPS);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn made_ahead_at_one_of_them() {
        let d = dir("ahead");
        let s = Shelves::open(d.join("s"), |_| true).unwrap();
        let (a, b, f) = ([1; 32], [2; 32], fits(&["a"]));
        let ahead = || Shaders { ahead: true, ..game(&f) };
        let there = |_: &Public| true;
        s.heard(&a, &status("x"), &[ahead()]);
        s.heard(&b, &status("y"), &[ahead()]);
        assert!(s.coming(&b, &there).is_empty());
        // one of them gives: the other one waits for it, as long as it is there
        s.give(&a, true);
        assert_eq!((s.coming(&a, &there).len(), s.coming(&b, &there)), (0, vec![f.clone()]));
        assert!(s.coming(&b, &|_| false).is_empty());
        // (whoever is asked may want something of this meanwhile)
        assert_eq!(s.coming(&b, &|_| s.gives(&a)).len(), 1);
        // what games make while somebody plays isn't waited for, nor what didn't work there
        s.heard(&a, &status("x"), &[game(&f)]);
        assert!(s.coming(&b, &there).is_empty());
        s.heard(&a, &status("x"), &[Shaders { bad: vec!["0".repeat(64)], ..ahead() }]);
        assert!(s.coming(&b, &there).is_empty());
        // it is here: handed out, also to another graphics card
        s.heard(&a, &status("x"), &[ahead()]);
        let w = write(&d.join("in"), &f, &[], &files(&d, &[(&mesa(1), b"x")])).unwrap().unwrap();
        s.take(&a, &Shaders { made: Some((w.sha256, w.size)), ..ahead() }, &d.join("in")).unwrap();
        assert_eq!((s.coming(&b, &there).len(), s.stock(&b).len()), (0, 1));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_a_station_gave_goes_with_it() {
        let d = dir("withdrawn");
        let s = Shelves::open(d.join("s"), |_| true).unwrap();
        let (a, b, c, f, g) = ([1; 32], [2; 32], [3; 32], fits(&["a"]), fits(&["b"]));
        for k in [&a, &b, &c] {
            s.heard(k, &status("x"), &[game(&f), game(&g)]);
        }
        let mut n = 0;
        let mut bring = |from: &Public, fits: &str| {
            n += 1;
            let w = write(&d.join("in"), fits, &[], &files(&d, &[(&mesa(n), b"x")])).unwrap().unwrap();
            s.take(from, &Shaders { made: Some((w.sha256, w.size)), ..game(fits) }, &d.join("in")).unwrap();
        };
        // one that doesn't give (any more) isn't taken from, and what there is stays as it is
        bring(&a, &f);
        assert!(s.stock(&c).is_empty());
        s.give(&a, true);
        s.give(&b, true);
        bring(&a, &f);
        let one = s.stock(&c);
        bring(&c, &f);
        assert!(s.stock(&c) == one && one[0].path.exists());
        bring(&b, &f);
        bring(&b, &g);
        let all = s.stock(&c);
        assert_eq!(all.len(), 2);
        // all that it had a part in goes, here and at every station, and is taken anew from the other one after that
        s.give(&a, false);
        let left = s.stock(&c);
        assert!(left.len() == 1 && left[0].file.name.ends_with(&g) && left[0].path.exists());
        assert_eq!(all.iter().filter(|x| x.path.exists()).count(), 1);
        for k in [&a, &b, &c] {
            assert_eq!(s.anew(k), [f.clone()]);
            s.began_anew(k, &[f.clone()]);
        }
        bring(&b, &f);
        assert_eq!(s.stock(&c).len(), 2);
        // it is gone altogether
        s.forget(&b);
        assert!(s.stock(&c).is_empty() && s.anew(&c).len() == 2);
        let _ = std::fs::remove_dir_all(&d);
    }
}
