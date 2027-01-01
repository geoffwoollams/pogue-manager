//! The station's side of games and settings from a desk: the bundles that come, one after another, and installing them while
//! nobody plays. The station says which bundle it wants next, so whatever breaks off goes on where it was.
//!
//! What a bundle is only the program knows. Here it is a file with a size and a SHA-256.
use crate::events::What;
use crate::files::{Files, Keep, Keeping, Look, Put};
use crate::keys::{as_hex, Public};
use crate::message::*;
use crate::update::{free, sha256_unless, stamp, Stamp};
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MOST_BUNDLES: usize = 1000;
pub const LARGEST_BUNDLE: u64 = 200 << 30;
pub const MOST_GAMES: usize = 10_000;
pub const MOST_SETTINGS: usize = 200;
/// The longest title, id or text, in characters.
pub const LONGEST: usize = 200;
/// Never filled by games, so that the station can go on.
const SPARE: u64 = 1 << 30;
const SILENT: Duration = Duration::from_secs(60);
const LATER: Duration = Duration::from_secs(30);
const HELD_BACK_MS: u64 = 60_000;
/// How often installing a bundle is begun when the program ends in the middle of it.
const MOST_TRIES: u32 = 3;
/// What fits in one answer, with room for the rest of it.
const PAGE: usize = 45_000;

/// What the program does. None of the calls that change something comes while another one runs, but for `install`, during which
/// the others may come.
pub trait Contents: Send + Sync + 'static {
    /// The games that are here. Asked for now and then, from any thread.
    fn games(&self) -> Vec<Game>;
    /// What can be set from a desk, and how it is set now.
    fn settings(&self) -> Vec<Setting>;
    /// The free room on the disk, in bytes, that installing a bundle of this size takes beside the bundle.
    fn room(&self, size: u64) -> u64 {
        size.saturating_mul(2)
    }
    /// Installs a bundle, which has been checked. The station is free, but sessions may begin: when `stop` turns true somebody
    /// has come, or the desk has taken it back. Then it leaves nothing half done and says [`Got::Later`] soon.
    fn install(&self, bundle: &Path, stop: &dyn Fn() -> bool) -> Got;
    /// Offers a game to visitors, or doesn't.
    fn show(&self, id: &str, shown: bool) -> Result<(), String>;
    /// Removes a game that came from a desk. The station is free.
    fn remove(&self, id: &str) -> Result<(), String>;
    /// Only ever a value that fits what `settings` said.
    fn set(&self, name: &str, value: &Value) -> Result<(), String>;
}

pub struct Holding {
    /// Where the bundles are kept meanwhile: a folder of its own, which no game is given.
    pub dir: PathBuf,
    pub with: Arc<dyn Contents>,
}

/// What came of installing a bundle. Texts are English, for the log.
#[derive(Clone, Debug, PartialEq)]
pub enum Got {
    /// The ids of its games, also of those that were here before.
    Games(Vec<String>),
    /// Not now: it is asked again.
    Later,
    NoRoom,
    Failed(String),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
enum At {
    #[default]
    Coming,
    /// All of it is here.
    Here,
    In,
    Failed(Why),
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Entry {
    bundle: Bundle,
    at: At,
    tries: u32,
    /// The games that were here before it was installed, from when that is begun until it is done.
    #[serde(default)]
    before: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Plan {
    id: String,
    #[serde(with = "as_hex")]
    by: Public,
    list: Vec<Entry>,
    /// Its desk gives large ones in pieces.
    #[serde(default)]
    pieces: bool,
}

/// The games that came from desks, and those that are to go once the station is free.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Ours {
    games: Vec<String>,
    removing: Vec<Going>,
}
/// A game that is to go, and the desk that said so.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Going {
    id: String,
    #[serde(with = "as_hex")]
    by: Public,
}

/// The bundle that is coming.
struct Wanted {
    n: usize,
    have: u64,
    file: Option<File>,
    /// It comes in pieces.
    pieces: bool,
}

/// Where a bundle goes that came in pieces.
struct ToHere(PathBuf);
impl Files for ToHere {
    fn look(&self, _: &SharedFile) -> Look {
        Look::Lacking
    }
    fn take(&self, f: &SharedFile, path: &Path) -> Put {
        std::fs::rename(path, self.0.join(&f.sha256)).map_or_else(|e| Put::Failed(e.to_string()), |_| Put::Done)
    }
}

#[derive(Default)]
struct Held {
    plan: Option<Plan>,
    ours: Ours,
    /// The pages of a list, until all of them are here.
    pages: Option<(Public, String, Vec<Bundle>)>,
    wanted: Option<Wanted>,
    heard: Option<Instant>,
    later: Option<Instant>,
    said: HashMap<Public, u64>,
    /// How each looked when it was found to be right: one that doesn't look so any more is compared again before it is installed.
    checked: HashMap<String, Stamp>,
    /// Those that came wrong once.
    wrong: HashSet<String>,
    /// Another number with each plan, for work that is done without the lock.
    turn: u64,
    installing: Option<usize>,
}

pub(crate) struct Holder {
    dir: PathBuf,
    with: Arc<dyn Contents>,
    /// The bundle that comes in pieces.
    pub pieces: Keep,
    held: Mutex<Held>,
    shown: Mutex<ContentsStatus>,
    /// One change at a time.
    doing: Mutex<VecDeque<(String, Vec<Refused>)>>,
    /// For the log.
    tell: Box<dyn Fn(What) + Send + Sync>,
}

fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn is_text(s: &str, longest: usize) -> bool {
    s.chars().count() <= longest && !s.chars().any(char::is_control)
}
fn is_id(s: &str) -> bool {
    !s.is_empty() && is_text(s, LONGEST)
}

impl Value {
    /// Whether a setting that takes `t` can be this.
    pub fn fits(&self, t: &Takes) -> bool {
        match (self, t) {
            (Value::On(_), Takes::OnOff) => true,
            (Value::Number(n), Takes::Number { from, to }) => (from..=to).contains(&n),
            (Value::Text(s), Takes::OneOf(all)) => all.contains(s),
            (Value::Text(s), Takes::Text { longest }) => is_text(s, *longest as usize),
            _ => false,
        }
    }
}

/// As many as fit in an answer.
pub(crate) fn page<T: Serialize>(all: impl Iterator<Item = T>) -> Vec<T> {
    let mut size = 0;
    all.take_while(|x| {
        size += serde_json::to_vec(x).map(|b| b.len() + 1).unwrap_or(PAGE);
        size < PAGE
    }).collect()
}

impl Holder {
    pub fn open(h: Holding, tell: Box<dyn Fn(What) + Send + Sync>, is_owner: impl Fn(&Public) -> bool) -> Result<Holder, String> {
        store::folder(&h.dir)?;
        let pieces = Keep::open(Keeping { dir: h.dir.join("pieces"), with: Arc::new(ToHere(h.dir.clone())) })?;
        let me = Holder { pieces, dir: h.dir, with: h.with, held: Mutex::default(), shown: Mutex::default(), doing: Mutex::default(), tell };
        let read = |e| {
            crate::log(e);
            None
        };
        let plan = store::read_json::<Plan>(&me.dir.join("plan.json")).unwrap_or_else(read).filter(|p| is_owner(&p.by));
        {
            let mut held = lock(&me.held);
            held.ours = store::read_json(&me.dir.join("ours.json")).unwrap_or_else(|e| {
                crate::log(e);
                None
            }).unwrap_or_default();
            held.plan = plan;
            if let Some(p) = &mut held.plan {
                for e in &mut p.list {
                    // the program may have ended just before that was written down
                    if e.at == At::Coming && me.size(&e.bundle.sha256) == Some(e.bundle.size) {
                        e.at = At::Here;
                    } else if e.at == At::Here && me.size(&e.bundle.sha256) != Some(e.bundle.size) {
                        e.at = At::Coming;
                    }
                }
            }
            lock(&me.shown).rev = u32::from_le_bytes(crate::random::<4>());
            me.tidy(&held);
            me.show(&held);
        }
        Ok(me)
    }

    fn part(&self, sha: &str) -> PathBuf {
        self.dir.join(format!("{sha}.part"))
    }
    fn whole(&self, sha: &str) -> PathBuf {
        self.dir.join(sha)
    }
    fn size(&self, sha: &str) -> Option<u64> {
        self.whole(sha).symlink_metadata().ok().filter(|m| m.is_file()).map(|m| m.len())
    }

    pub fn status(&self) -> ContentsStatus {
        ContentsStatus { needs: self.pieces.status().needs, ..lock(&self.shown).clone() }
    }
    /// The games or settings are others now.
    pub fn changed(&self) {
        let mut s = lock(&self.shown);
        s.rev = s.rev.wrapping_add(1);
    }

    fn show(&self, h: &Held) {
        let mut s = lock(&self.shown);
        s.version = crate::CONTENTS;
        s.removing = h.ours.removing.len() as u32;
        let list = h.plan.as_ref().map(|p| p.list.as_slice()).unwrap_or_default();
        s.plan = h.plan.as_ref().map(|p| p.id.clone()).unwrap_or_default();
        s.of = list.len() as u32;
        s.done = list.iter().filter(|e| e.at == At::In).count() as u32;
        s.size = list.iter().map(|e| e.bundle.size).sum();
        s.have = list.iter().filter(|e| e.at != At::Coming).map(|e| e.bundle.size).sum::<u64>() + h.wanted.as_ref().map_or(0, |w| w.have);
        s.failed = list.iter().filter_map(|e| if let At::Failed(why) = e.at { Some(NotIn { title: e.bundle.title.clone(), why }) } else { None }).take(20).collect();
        s.wants = h.wanted.as_ref().filter(|w| !w.pieces).map(|w| (list[w.n].bundle.clone(), w.have)).filter(|(b, have)| *have < b.size).map(|(b, have)| Wants { sha256: b.sha256, have });
        let over = list.iter().all(|e| matches!(e.at, At::In | At::Failed(_)));
        let here = list.iter().find(|e| e.at == At::Here);
        (s.step, s.title) = match (h.installing, &h.wanted) {
            _ if list.is_empty() => (Step::Idle, None),
            _ if over => (Step::Done, None),
            (Some(n), _) => (Step::Installing, list.get(n).map(|e| e.bundle.title.clone())),
            (_, Some(w)) => (Step::Receiving, Some(list[w.n].bundle.title.clone())),
            _ if list.iter().any(|e| e.at == At::Coming) => (Step::Receiving, None),
            _ => (Step::Waiting, here.map(|e| e.bundle.title.clone())),
        };
    }

    /// Deletes the files that nothing needs.
    fn tidy(&self, h: &Held) {
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            let sha = name.strip_suffix(".part").unwrap_or(&name);
            let needed = |e: &Entry| e.bundle.sha256 == sha && matches!(e.at, At::Coming | At::Here);
            if is_sha(sha) && !h.plan.as_ref().is_some_and(|p| p.list.iter().any(needed)) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        self.pieces.leave();
    }

    fn save(&self, h: &Held) -> Result<(), String> {
        match &h.plan {
            Some(p) => store::write_json(&self.dir.join("plan.json"), p),
            None => match std::fs::remove_file(self.dir.join("plan.json")) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            },
        }
    }
    fn save_ours(&self, h: &Held) -> Result<(), String> {
        store::write_json(&self.dir.join("ours.json"), &h.ours)
    }

    /// Another state for one of the plan, if it is still the same plan.
    fn set_at(&self, h: &mut Held, n: usize, at: At) {
        if let Some(e) = h.plan.as_mut().and_then(|p| p.list.get_mut(n)) {
            if let At::Failed(why) = at {
                crate::log(format_args!("a bundle isn't installed: {why:?}"));
            }
            e.at = at;
            if matches!(at, At::In | At::Failed(_)) {
                e.before = None;
            }
        }
        if let Err(e) = self.save(h) {
            crate::log(e);
        }
        self.tidy(h);
        self.show(h);
    }

    /// A part of a list from a desk, which begins with number `from` of `of` bundles. The whole of it takes the place of the
    /// last list; one of nothing only takes that back.
    pub fn plan(&self, by: &Public, m: SendList, at: u64, now: u64) -> Result<(), Why> {
        let SendList { id, from, of, bundles, pieces, .. } = m;
        if id.is_empty() || id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(Why::BadList);
        }
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        if now.saturating_sub(at) > HELD_BACK_MS || at > now || h.said.get(by).is_some_and(|t| at < *t) {
            return Err(Why::Overtaken);
        }
        h.said.insert(*by, at);
        let over = |p: &Plan| p.list.iter().all(|e| matches!(e.at, At::In | At::Failed(_)));
        if h.plan.as_ref().is_some_and(|p| p.by != *by && !over(p)) && h.heard.is_some_and(|t| t.elapsed() < SILENT) {
            return Err(Why::Busy);
        }
        if of as usize > MOST_BUNDLES {
            return Err(Why::TooLarge);
        }
        let mut all = match h.pages.take() {
            _ if from == 0 => vec![],
            Some((b, i, all)) if b == *by && i == id && all.len() == from as usize => all,
            _ => return Err(Why::BadList),
        };
        for b in bundles {
            if b.size > LARGEST_BUNDLE {
                return Err(Why::TooLarge);
            }
            if !is_sha(&b.sha256) || b.size == 0 || all.len() >= of as usize {
                return Err(Why::BadList);
            }
            all.push(Bundle { title: crate::clean(&b.title, LONGEST), ..b });
        }
        if all.len() < of as usize {
            h.pages = Some((*by, id, all));
            return Ok(());
        }
        let mut seen = HashSet::new();
        if !all.iter().all(|b| seen.insert(b.sha256.as_str())) {
            return Err(Why::BadList);
        }
        h.heard = Some(Instant::now());
        if let Some(p) = h.plan.as_mut().filter(|p| p.by == *by && p.id == id && p.list.iter().map(|e| &e.bundle).eq(all.iter())) {
            p.pieces = pieces;
            return Ok(());
        }
        // what is here of the last list already is used
        let before = h.plan.take();
        // and what it has installed isn't installed again, when that desk only adds to it while it is under way
        let done: HashSet<&str> = before.iter().filter(|p| p.by == *by && !over(p)).flat_map(|p| &p.list).filter(|e| matches!(e.at, At::In)).map(|e| e.bundle.sha256.as_str()).collect();
        let list = all.into_iter().map(|bundle| {
            let here = self.size(&bundle.sha256) == Some(bundle.size);
            let at = if done.contains(bundle.sha256.as_str()) { At::In } else if here { At::Here } else { At::Coming };
            Entry { bundle, at, tries: 0, before: None }
        }).collect::<Vec<_>>();
        h.plan = Some(Plan { id, by: *by, list, pieces }).filter(|p| !p.list.is_empty());
        if self.save(h).is_err() {
            h.plan = before;
            return Err(Why::Disk);
        }
        (h.wanted, h.later) = (None, None);
        h.wrong.clear();
        h.turn += 1;
        self.drop_pieces(h);
        self.tidy(h);
        self.show(h);
        Ok(())
    }

    /// Whether a piece is of the bundle that is coming.
    pub fn wants(&self, sha: &[u8]) -> bool {
        let sha = crate::hex(sha);
        lock(&self.shown).wants.as_ref().is_some_and(|w| w.sha256 == sha)
    }

    /// A piece of a bundle, as for updates: anything but the next one changes nothing.
    pub fn piece(&self, by: &Public, b: &[u8]) -> Took {
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        let no = Took { have: 0, why: Some(Why::Overtaken) };
        if b.len() <= PIECE_HEAD {
            return no;
        }
        let (sha, at, data) = (crate::hex(&b[1..33]), u64::from_be_bytes(b[33..PIECE_HEAD].try_into().expect("eight bytes")), &b[PIECE_HEAD..]);
        let (Some(w), Some(p)) = (&mut h.wanted, h.plan.as_ref().filter(|p| p.by == *by)) else { return no };
        let bundle = &p.list[w.n].bundle;
        if bundle.sha256 != sha {
            return no;
        }
        h.heard = Some(Instant::now());
        if at != w.have || data.len() as u64 > bundle.size - at {
            return Took { have: w.have, why: None };
        }
        let write = |w: &mut Wanted| -> std::io::Result<()> {
            if w.file.is_none() {
                w.file = Some(std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(self.part(&sha))?);
            }
            w.file.as_mut().expect("just opened").write_all(data)
        };
        let full = w.have % (4 << 20) < data.len() as u64 && free(&self.dir) < SPARE;
        let r = if full { Err(std::io::ErrorKind::StorageFull.into()) } else { write(w) };
        if let Err(e) = r {
            crate::log(&e);
            let why = if full || free(&self.dir) < SPARE { Why::NoRoom } else { Why::Disk };
            let n = w.n;
            h.wanted = None;
            self.set_at(h, n, At::Failed(why));
            return Took { have: 0, why: Some(why) };
        }
        w.have += data.len() as u64;
        let (have, size) = (w.have, bundle.size);
        // only what a piece changes
        let mut s = lock(&self.shown);
        s.have += data.len() as u64;
        match &mut s.wants {
            Some(w) if have < size => w.have = have,
            w => *w = None,
        }
        Took { have, why: None }
    }

    /// Chooses the next bundle to come, and checks it when all of it is here. To be called often, from a thread of its own.
    pub fn receive(&self, ends: impl Fn() -> bool) {
        self.pieces.work(&ends);
        self.receive_next(ends);
    }

    /// Lets go of what is coming in pieces, unless the list still wants it.
    fn drop_pieces(&self, h: &Held) {
        let wanted = |sha: &str| h.plan.as_ref().is_some_and(|p| p.pieces && p.list.iter().any(|e| e.at == At::Coming && e.bundle.sha256 == sha));
        if self.pieces.first().is_some_and(|sha| !wanted(&sha)) {
            self.pieces.only(None);
        }
    }

    fn receive_next(&self, ends: impl Fn() -> bool) {
        let (turn, n, bundle) = {
            let mut guard = lock(&self.held);
            let h = &mut *guard;
            let Some(p) = &h.plan else { return };
            match &mut h.wanted {
                Some(w) if w.pieces => {
                    let Some((have, over)) = self.pieces.one() else {
                        // somebody has let go of it
                        h.wanted = None;
                        return self.show(h);
                    };
                    let (n, sha) = (w.n, p.list[w.n].bundle.sha256.clone());
                    let new = std::mem::replace(&mut w.have, have) != have;
                    let at = match over {
                        None if new => return self.show(h),
                        None => return,
                        Some(Ok(())) => {
                            if let Some(s) = stamp(&self.whole(&sha)) {
                                h.checked.insert(sha, s);
                            }
                            At::Here
                        }
                        Some(Err(why)) => At::Failed(why),
                    };
                    h.wanted = None;
                    return self.set_at(h, n, at);
                }
                Some(w) if w.have < p.list[w.n].bundle.size => return,
                Some(w) => {
                    // nothing more is written to it
                    if let Some(f) = w.file.take() {
                        let _ = f.sync_all();
                    }
                    (h.turn, w.n, p.list[w.n].bundle.clone())
                }
                None => {
                    // the one that some of is here goes on
                    let begun = self.pieces.first();
                    let coming = |e: &Entry| e.at == At::Coming;
                    let Some(n) = p.list.iter().position(|e| coming(e) && Some(&e.bundle.sha256) == begun.as_ref()).or_else(|| p.list.iter().position(coming)) else { return };
                    let b = &p.list[n].bundle;
                    let pieces = p.pieces && b.size > CHUNK;
                    let part = self.part(&b.sha256);
                    let have = if pieces { self.pieces.room_of(&b.sha256).min(b.size) } else { match part.symlink_metadata() {
                        Ok(m) if m.is_file() && m.len() <= b.size => m.len(),
                        Ok(_) => {
                            let _ = std::fs::remove_file(&part);
                            0
                        }
                        Err(_) => 0,
                    } };
                    // each that waits here takes its room too
                    let room = |b: &Bundle| catch_unwind(AssertUnwindSafe(|| self.with.room(b.size))).unwrap_or(u64::MAX);
                    let waiting: Vec<&Entry> = p.list.iter().filter(|e| e.at == At::Here).collect();
                    let others = waiting.iter().fold(0u64, |s, e| s.saturating_add(room(&e.bundle)));
                    let needs = (b.size - have).saturating_add(room(b)).saturating_add(others).saturating_add(SPARE);
                    if free(&self.dir) >= needs || self.pieces.make_room(needs) {
                        if pieces {
                            let file = SharedFile { sha256: b.sha256.clone(), size: b.size, name: "a game".into(), version: String::new(), kind: FileKind::Published };
                            self.pieces.only(Some((p.by, file)));
                        }
                        h.wanted = Some(Wanted { n, have: if pieces { 0 } else { have }, file: None, pieces });
                        self.show(h);
                    } else if waiting.is_empty() {
                        self.set_at(h, n, At::Failed(Why::NoRoom));
                    }
                    return;
                }
            }
        };
        let right = sha256_unless(&self.part(&bundle.sha256), &|| ends() || lock(&self.held).turn != turn);
        if ends() {
            return;
        }
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        if h.turn != turn {
            return;
        }
        h.wanted = None;
        let at = match right {
            Ok(r) if r == (bundle.sha256.clone(), bundle.size) => match std::fs::rename(self.part(&bundle.sha256), self.whole(&bundle.sha256)) {
                Ok(()) => {
                    if let Some(s) = stamp(&self.whole(&bundle.sha256)) {
                        h.checked.insert(bundle.sha256.clone(), s);
                    }
                    At::Here
                }
                Err(_) => At::Failed(Why::Disk),
            },
            Ok(_) => self.once_more(h, &bundle),
            Err(e) => {
                crate::log(e);
                At::Failed(Why::Disk)
            }
        };
        self.set_at(h, n, at);
    }

    /// A file that isn't what it should be comes once more, from its beginning.
    fn once_more(&self, h: &mut Held, b: &Bundle) -> At {
        let _ = std::fs::remove_file(self.part(&b.sha256));
        let _ = std::fs::remove_file(self.whole(&b.sha256));
        if h.wrong.insert(b.sha256.clone()) { At::Coming } else { At::Failed(Why::WrongFile) }
    }

    /// Installs what is here and removes what is to go, while the station is free. To be called often, from a thread of its own.
    /// `claim` says whether the station is free and nothing else is being installed, and `is_free` whether it still is.
    pub fn work(&self, claim: impl Fn() -> bool, release: impl Fn(), is_free: impl Fn() -> bool) {
        let next = |h: &Held| h.plan.as_ref().and_then(|p| p.list.iter().position(|e| e.at == At::Here));
        {
            let h = lock(&self.held);
            let waits = h.later.is_some_and(|t| Instant::now() < t);
            if h.ours.removing.is_empty() && (waits || next(&h).is_none()) {
                return;
            }
        }
        if !claim() {
            return;
        }
        self.remove_some(&is_free);
        let todo = {
            let mut h = lock(&self.held);
            next(&h).filter(|_| h.later.is_none_or(|t| Instant::now() > t)).map(|n| {
                h.installing = Some(n);
                self.show(&h);
                (h.turn, n, h.plan.as_ref().expect("it has one").list[n].clone())
            })
        };
        if let Some((turn, n, e)) = todo {
            let stop = || !is_free() || lock(&self.held).turn != turn;
            let at = self.install(turn, n, e, &stop);
            let mut guard = lock(&self.held);
            let h = &mut *guard;
            h.installing = None;
            match at {
                Some(at) if h.turn == turn => self.set_at(h, n, at),
                _ => {
                    self.tidy(h);
                    self.show(h);
                }
            }
        }
        release();
    }

    /// None when the plan is another one now.
    fn install(&self, turn: u64, n: usize, e: Entry, stop: &dyn Fn() -> bool) -> Option<At> {
        let file = self.whole(&e.bundle.sha256);
        let later = |h: &mut Held| {
            h.later = Some(Instant::now() + LATER);
            Some(At::Here)
        };
        let fresh = lock(&self.held).checked.get(&e.bundle.sha256).is_some_and(|s| s.0 == e.bundle.size && stamp(&file) == Some(*s));
        if !fresh {
            let right = sha256_unless(&file, stop);
            let mut h = lock(&self.held);
            if stop_now(&h, turn) {
                return None;
            }
            match right {
                Ok(r) if r == (e.bundle.sha256.clone(), e.bundle.size) => {
                    if let Some(s) = stamp(&file) {
                        h.checked.insert(e.bundle.sha256.clone(), s);
                    }
                }
                // somebody has come
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return Some(At::Here),
                Ok(_) => return Some(self.once_more(&mut h, &e.bundle)),
                Err(e) => {
                    crate::log(e);
                    return Some(At::Failed(Why::Disk));
                }
            }
        }
        if e.tries >= MOST_TRIES {
            return Some(At::Failed(Why::NotInstalled));
        }
        // when the program ended in the middle of it, a game may be here that came with it
        let before = e.before.clone().unwrap_or_else(|| self.games().into_iter().map(|g| g.id).collect());
        let tries = |by: i32, before: Option<&Vec<String>>| {
            let mut h = lock(&self.held);
            if h.turn != turn {
                return Err(());
            }
            if let Some(x) = h.plan.as_mut().and_then(|p| p.list.get_mut(n)) {
                x.tries = x.tries.saturating_add_signed(by);
                x.before = before.cloned();
            }
            self.save(&h).map_err(crate::log)
        };
        if tries(1, Some(&before)).is_err() {
            let mut h = lock(&self.held);
            return if h.turn == turn { later(&mut h) } else { None };
        }
        let before: HashSet<String> = before.into_iter().collect();
        let got = catch_unwind(AssertUnwindSafe(|| self.with.install(&file, stop))).unwrap_or_else(|_| Got::Failed("it panicked".into()));
        self.changed();
        match got {
            Got::Games(ids) => {
                let mut h = lock(&self.held);
                // also when the list was taken back meanwhile: they are here
                for id in ids.into_iter().filter(|i| is_id(i) && !before.contains(i)) {
                    if !h.ours.games.contains(&id) && h.ours.games.len() < MOST_GAMES {
                        h.ours.games.push(id);
                    }
                }
                if let Err(e) = self.save_ours(&h) {
                    crate::log(e);
                }
                drop(h);
                (self.tell)(What::GameInstalled { game: e.bundle.title.clone() });
                Some(At::In)
            }
            Got::Later => {
                let _ = tries(-1, None);
                let mut h = lock(&self.held);
                later(&mut h)
            }
            Got::NoRoom => Some(At::Failed(Why::NoRoom)),
            Got::Failed(e) => {
                crate::log(e);
                Some(At::Failed(Why::NotInstalled))
            }
        }
    }

    fn remove_some(&self, is_free: &impl Fn() -> bool) {
        let all = lock(&self.held).ours.removing.clone();
        for Going { id, .. } in all {
            if !is_free() {
                return;
            }
            let title = self.games().into_iter().find(|g| g.id == id).map(|g| g.title);
            let r = {
                let _one = lock(&self.doing);
                // its desk may have been unpaired meanwhile
                if !lock(&self.held).ours.removing.iter().any(|x| x.id == id) {
                    continue;
                }
                catch_unwind(AssertUnwindSafe(|| self.with.remove(&id))).unwrap_or_else(|_| Err("it panicked".into()))
            };
            let mut h = lock(&self.held);
            h.ours.removing.retain(|x| x.id != id);
            match r {
                Ok(()) => {
                    h.ours.games.retain(|x| *x != id);
                    (self.tell)(What::GameRemoved { game: title.unwrap_or_default() });
                }
                Err(e) => crate::log(format_args!("a game wasn't removed: {e}")),
            }
            if let Err(e) = self.save_ours(&h) {
                crate::log(e);
            }
            self.show(&h);
            self.changed();
        }
    }

    fn games(&self) -> Vec<Game> {
        let mut g = catch_unwind(AssertUnwindSafe(|| self.with.games())).unwrap_or_default();
        g.retain(|g| is_id(&g.id));
        g.truncate(MOST_GAMES);
        g
    }
    fn settings(&self) -> Vec<Setting> {
        let mut s = catch_unwind(AssertUnwindSafe(|| self.with.settings())).unwrap_or_default();
        s.retain(|s| is_id(&s.name));
        s.truncate(MOST_SETTINGS);
        s
    }

    /// The games from number `from` on, and how many there are.
    pub fn games_page(&self, from: u32) -> Games {
        let ours = lock(&self.held).ours.games.iter().cloned().collect::<HashSet<_>>();
        let all = self.games();
        // one that was deleted here: another game by that id later isn't the desk's
        let here: HashSet<&str> = all.iter().map(|g| g.id.as_str()).collect();
        if from == 0 && !all.is_empty() && ours.iter().any(|o| !here.contains(o.as_str())) {
            let mut h = lock(&self.held);
            h.ours.games.retain(|g| !ours.contains(g) || here.contains(g.as_str()));
            if let Err(e) = self.save_ours(&h) {
                crate::log(e);
            }
        }
        let of = all.len() as u32;
        let list = page(all.into_iter().skip(from as usize).map(|g| Game {
            title: crate::clean(&g.title, LONGEST), kind: crate::clean(&g.kind, 40), sent: ours.contains(&g.id), ..g
        }));
        Games { from, of, list }
    }
    pub fn settings_page(&self) -> Vec<Setting> {
        page(self.settings().into_iter())
    }

    /// Bundles of the list that won't come.
    pub fn without(&self, by: &Public, id: &str, bundles: &[(String, Why)]) {
        let not: HashMap<&str, Why> = bundles.iter().map(|b| (b.0.as_str(), b.1)).collect();
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        let Some(p) = h.plan.as_mut().filter(|p| p.by == *by && p.id == id) else { return };
        for (n, e) in p.list.iter_mut().enumerate() {
            let Some(why) = not.get(e.bundle.sha256.as_str()).filter(|_| e.at == At::Coming) else { continue };
            if let Some(w) = h.wanted.as_ref().filter(|w| w.n == n) {
                if w.have >= e.bundle.size {
                    // all of it is here after all, and is looked at
                    continue;
                }
                h.wanted = None;
            }
            e.at = At::Failed(*why);
        }
        self.drop_pieces(h);
        crate::log(format_args!("{} bundles won't come", bundles.len()));
        if let Err(e) = self.save(h) {
            crate::log(e);
        }
        self.tidy(h);
        self.show(h);
    }

    /// Carries out what a desk changes, once however often it comes. What was refused, and why. `paired`: whether it still is.
    pub fn change(&self, by: &Public, id: &str, what: &Change, paired: &dyn Fn() -> bool) -> Vec<Refused> {
        let mut done = lock(&self.doing);
        if let Some(d) = done.iter().find(|d| d.0 == id) {
            return d.1.clone();
        }
        let mut no = Vec::new();
        let call = |f: &dyn Fn() -> Result<(), String>| catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("it panicked".into())).map_err(|e| {
            crate::log(e);
            Not::Failed
        });
        let mut say = |what: &str, r: Result<(), Not>| {
            if let Err(why) = r {
                no.push(Refused { what: crate::clean(what, LONGEST), why });
            }
        };
        match what {
            Change::Show { games, shown } => {
                let here = self.games();
                for g in games.iter().take_while(|_| paired()) {
                    say(g, if here.iter().any(|h| h.id == *g) { call(&|| self.with.show(g, *shown)) } else { Err(Not::Unknown) });
                }
            }
            Change::Set { values } => {
                let all = self.settings();
                for (name, value) in values.iter().take_while(|_| paired()) {
                    say(name, match all.iter().find(|s| s.name == *name) {
                        None => Err(Not::Unknown),
                        Some(s) if !value.fits(&s.takes) => Err(Not::BadValue),
                        Some(_) => call(&|| self.with.set(name, value)),
                    });
                }
            }
            Change::Remove { games } => {
                let mut h = lock(&self.held);
                let before = h.ours.clone();
                let mut taken = Vec::new();
                for g in games.iter().take_while(|_| paired()) {
                    if !h.ours.games.contains(g) {
                        say(g, Err(Not::NotSent));
                    } else if !h.ours.removing.iter().any(|x| x.id == *g) {
                        h.ours.removing.push(Going { id: g.clone(), by: *by });
                        taken.push(g);
                    }
                }
                if !taken.is_empty() && self.save_ours(&h).map_err(crate::log).is_err() {
                    h.ours = before;
                    taken.into_iter().for_each(|g| say(g, Err(Not::Failed)));
                }
                self.show(&h);
            }
            // the station's own
            Change::Name { .. } | Change::Code { .. } | Change::Unknown => say("", Err(Not::Unknown)),
        }
        no.truncate(100);
        done.push_back((id.into(), no.clone()));
        if done.len() > 100 {
            done.pop_front();
        }
        drop(done);
        self.changed();
        no
    }

    /// A desk that is no longer paired.
    pub fn forget(&self, key: &Public) {
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        h.said.remove(key);
        // what it wanted removed stays, but for what is being removed now
        let removing = h.ours.removing.len();
        h.ours.removing.retain(|x| x.by != *key);
        if h.ours.removing.len() != removing {
            if let Err(e) = self.save_ours(h) {
                crate::log(e);
            }
            self.show(h);
        }
        if h.pages.as_ref().is_some_and(|p| p.0 == *key) {
            h.pages = None;
        }
        if h.plan.as_ref().is_some_and(|p| p.by == *key) {
            (h.plan, h.wanted) = (None, None);
            self.drop_pieces(h);
            h.turn += 1;
            if let Err(e) = self.save(h) {
                crate::log(e);
            }
            self.tidy(h);
            self.show(h);
        }
    }
}

fn stop_now(h: &Held, turn: u64) -> bool {
    h.turn != turn
}
