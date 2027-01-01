//! The station's side of updates from a desk: what it has, the files that come, and installing them once nobody plays.
//!
//! An update is code that runs here, so a paired desk only says which of the station's own parts a file is for. The station
//! refuses what is older, checks each file against its SHA-256 when it has come and again right before it is installed, and
//! goes on where a broken transfer stopped.
//!
//! A new version of the program itself goes first and alone: the program starts again, and the new one installs the rest.
use crate::keys::{as_hex, Public};
use crate::message::*;
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MOST_ITEMS: usize = 64;
pub const LARGEST: u64 = 4 << 30;
pub const LARGEST_TOGETHER: u64 = 16 << 30;
/// Never filled by an update, so that the station can go on.
const SPARE: u64 = 64 << 20;
/// A desk that was silent for this long doesn't keep another one from updating the station.
const SILENT: Duration = Duration::from_secs(60);
const LATER: Duration = Duration::from_secs(30);
/// A program that said it restarts has done so by then.
const RESTART: Duration = Duration::from_secs(120);
/// The part that is the program itself.
const OWN: &str = "pogue";
/// The SHA-256 of former files remembered.
const REMEMBERED: usize = 500;
/// An order is older than this only if it was held back.
const HELD_BACK_MS: u64 = 60_000;

/// What the program does. `parts`, `newer` and `room` are quick; `install` may take its time.
pub trait Updates: Send + Sync + 'static {
    /// What this station has and wants kept up to date. Nothing else is taken.
    fn parts(&self) -> Vec<Part>;
    /// Whether this version of a part is newer than the one that is here.
    fn newer(&self, part: &str, version: &str) -> bool {
        self.parts().iter().any(|p| p.name == part && newer(version, &p.version))
    }
    /// The free room on the disk, in bytes, that installing these takes.
    fn room(&self, items: &[Item]) -> u64 {
        items.iter().map(|i| i.size).sum::<u64>().saturating_mul(3)
    }
    /// Installs these, in this order: each part whole or not at all. The files have been checked, the station is free, and
    /// no session begins before this returns. The program itself, "pogue", always comes alone and before the others. What
    /// starts again then may still have to show that it works: until it has, it answers `Later`.
    fn install(&self, files: &[Ready]) -> Outcome;
}

pub struct Updating {
    /// Where the files are kept meanwhile: a folder of its own, which no game is given.
    pub dir: PathBuf,
    pub with: Arc<dyn Updates>,
}

/// A file that has been checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Ready {
    pub item: Item,
    pub file: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Done,
    /// The program ends and starts again now: whether the new one is there is seen then.
    Restarts,
    /// Not now: asked again in a while, for the parts that aren't in place then.
    Later,
    /// Why, in English, for the log.
    Failed(String),
}

#[derive(Serialize, Deserialize, Clone)]
struct Plan {
    id: String,
    #[serde(with = "as_hex")]
    by: Public,
    items: Vec<Item>,
    install: bool,
    /// Installing began. Found at a start, it says that the program ended in the middle of it.
    begun: bool,
    /// The program's own part was tried. It never is twice for one plan: a new version that gets as far as reading this and
    /// ends then would otherwise be installed again by the old one, without end.
    #[serde(default)]
    own: bool,
    /// The SHA-256 of what each of these replaces; empty when it isn't known.
    before: Vec<String>,
}

#[derive(Default)]
struct Up {
    plan: Option<Plan>,
    /// Of each file, what is there.
    have: Vec<u64>,
    open: Option<(usize, File)>,
    heard: Option<Instant>,
    later: Option<Instant>,
    /// When each desk last said something, by this station's time.
    said: HashMap<Public, u64>,
    had: Vec<String>,
    /// Those that were compared with their checksums, and how they looked then.
    compared: HashMap<String, Stamp>,
    /// Another number with each plan, for work that is done without the lock.
    turn: u64,
}

pub(crate) struct Updater {
    dir: PathBuf,
    with: Arc<dyn Updates>,
    up: Mutex<Up>,
    /// On its own, as a slow disk may keep `up` busy.
    shown: Mutex<UpdateStatus>,
}

fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_plain(s: &str, more: &[u8]) -> bool {
    !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || more.contains(&b))
}

/// Whether a station takes this as a part's name, and as a version.
pub fn is_name(s: &str) -> bool {
    is_plain(s, b"._/-")
}
pub fn is_version(s: &str) -> bool {
    is_plain(s, b"._+-")
}

/// The SHA-256 of a file and its length, as they are on the disk.
pub fn sha256(file: &Path) -> std::io::Result<(String, u64)> {
    sha256_unless(file, &|| false)
}

/// The same, given up with [`std::io::ErrorKind::Interrupted`] once `stop` says so.
pub fn sha256_unless(file: &Path, stop: &dyn Fn() -> bool) -> std::io::Result<(String, u64)> {
    let mut f = File::open(file)?;
    let (mut h, mut n, mut buf) = (Sha256::new(), 0, vec![0; 1 << 17]);
    loop {
        match f.read(&mut buf) {
            Ok(0) => return Ok((crate::hex(&h.finalize()), n)),
            Ok(k) => {
                h.update(&buf[..k]);
                n += k as u64;
                if n % (16 << 20) < k as u64 && stop() {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Whether one version comes after another, as Pogue and its runners number them: "0.10.0" after "0.9.3", "12.0-pogue15" after
/// "12.0-rc2-pogue14" after "11.22-uwp6". One that is a commit's or a file's checksum has no order: another one is newer.
pub fn newer(candidate: &str, current: &str) -> bool {
    fn is_sum(v: &str) -> bool {
        v.len() >= 12 && v.bytes().all(|b| b.is_ascii_hexdigit())
    }
    fn numbers(v: &str) -> Vec<u64> {
        let mut n: Vec<u64> = v.split(|c: char| !c.is_ascii_digit()).filter(|d| !d.is_empty()).map(|d| d.parse().unwrap_or(u64::MAX)).collect();
        while n.last() == Some(&0) {
            n.pop();
        }
        n
    }
    fn key(v: &str) -> (bool, Vec<u64>, u64, Vec<u64>) {
        let (base, own) = v.rsplit_once("-pogue").or_else(|| v.rsplit_once("-uwp")).unwrap_or((v, ""));
        let (base, rc) = base.split_once("-rc").map_or((base, u64::MAX), |(b, rc)| (b, rc.parse().unwrap_or(0)));
        // (dolphin-pogue2 comes after v0.1.0, and waydroid-pogue5 after android13-pogue4: with only a name before it, the number says it all)
        let base = numbers(base);
        (base.is_empty() && !own.is_empty(), base, rc, numbers(own))
    }
    if is_sum(candidate) || is_sum(current) {
        return candidate != current;
    }
    key(candidate) > key(current)
}

/// By what a file is known not to have changed since it was compared with its checksum: size, times, number.
pub(crate) type Stamp = (u64, i64, i64, i64, i64, u64);
pub(crate) fn stamp(file: &Path) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let m = file.symlink_metadata().ok().filter(|m| m.is_file())?;
    Some((m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec(), m.ino()))
}

/// The free room on a folder's disk, in bytes.
pub fn free(dir: &Path) -> u64 {
    rustix::fs::statvfs(dir).map(|s| s.f_bavail.saturating_mul(s.f_frsize)).unwrap_or(0)
}

impl Updater {
    pub fn open(u: Updating, is_owner: impl Fn(&Public) -> bool) -> Result<Updater, String> {
        store::folder(&u.dir)?;
        let had = store::read_json(&u.dir.join("had.json")).ok().flatten().unwrap_or_default();
        let me = Updater { dir: u.dir, with: u.with, up: Mutex::new(Up { had, ..Up::default() }), shown: Mutex::default() };
        let plan = store::read_json::<Plan>(&me.plan_file()).unwrap_or_else(|e| {
            crate::log(e);
            None
        });
        {
            let mut up = lock(&me.up);
            me.show(|s| (s.version, s.rev) = (crate::UPDATES, u32::from_le_bytes(crate::random::<4>())));
            match plan {
                Some(p) if p.begun => {
                    let to_do = me.to_do(&p.items);
                    let missing = to_do.iter().find(|i| i.part == OWN).or(to_do.first()).map(|i| i.part.clone());
                    me.show(|s| (s.plan, s.install) = (p.id.clone(), p.install));
                    me.remember(&mut up, &p);
                    up.plan = Some(p);
                    match missing {
                        None => me.clear(&mut up, Step::Done),
                        Some(part) => me.fail(&mut up, Why::DidNotStart, Some(part)),
                    }
                }
                Some(p) if p.own => {
                    me.show(|s| (s.plan, s.install) = (p.id.clone(), p.install));
                    me.remember(&mut up, &p);
                    let to_do = me.to_do(&p.items);
                    if to_do.is_empty() {
                        up.plan = Some(p);
                        me.clear(&mut up, Step::Done);
                    } else if to_do.iter().any(|i| i.part == OWN) {
                        up.plan = Some(p);
                        me.fail(&mut up, Why::DidNotStart, Some(OWN.into()));
                    } else if !is_owner(&p.by) {
                        me.clear(&mut up, Step::Idle);
                    } else if let Some((why, part)) = me.wrong(&to_do, &up.had) {
                        me.fail(&mut up, why, part);
                    } else {
                        // the new version is here, and goes on with the rest
                        me.begin(&mut up, p);
                    }
                }
                Some(p) if is_owner(&p.by) && me.wrong(&me.to_do(&p.items), &up.had).is_none() => me.begin(&mut up, p),
                _ => me.clear(&mut up, Step::Idle),
            }
        }
        Ok(me)
    }

    fn plan_file(&self) -> PathBuf {
        self.dir.join("plan.json")
    }
    fn part_file(&self, i: &Item) -> PathBuf {
        self.dir.join(format!("{}.part", i.sha256))
    }
    fn whole_file(&self, i: &Item) -> PathBuf {
        self.dir.join(&i.sha256)
    }

    pub fn status(&self) -> UpdateStatus {
        lock(&self.shown).clone()
    }
    fn show(&self, f: impl FnOnce(&mut UpdateStatus)) {
        f(&mut lock(&self.shown));
    }
    fn step(&self) -> Step {
        lock(&self.shown).step
    }

    pub fn parts(&self) -> Vec<Part> {
        let mut p = catch_unwind(AssertUnwindSafe(|| self.with.parts())).unwrap_or_default();
        p.retain(|p| is_name(&p.name) && p.version.len() <= 80 && (p.sha256.is_empty() || is_sha(&p.sha256)));
        p.truncate(200);
        p
    }

    /// Those that aren't in place.
    fn to_do(&self, items: &[Item]) -> Vec<Item> {
        let here = self.parts();
        items.iter().filter(|i| !here.iter().any(|p| p.name == i.part && p.version == i.version && (p.sha256.is_empty() || p.sha256 == i.sha256))).cloned().collect()
    }
    fn missing(&self, items: &[Item]) -> Option<String> {
        self.to_do(items).first().map(|i| i.part.clone())
    }

    /// What was replaced, even if only some of it was, never comes back.
    fn remember(&self, up: &mut Up, p: &Plan) {
        let here = self.parts();
        for (i, before) in p.items.iter().zip(&p.before) {
            let changed = here.iter().any(|h| h.name == i.part && h.sha256 != *before);
            if changed && is_sha(before) && !up.had.contains(before) {
                up.had.push(before.clone());
            }
        }
        let more = up.had.len().saturating_sub(REMEMBERED);
        up.had.drain(..more);
        // room for it first
        self.keep_only(&if p.begun { vec![] } else { p.items.clone() });
        if let Err(e) = store::write_json(&self.dir.join("had.json"), &up.had) {
            crate::log(e);
        }
    }

    /// What is wrong with a list, and with which part.
    fn wrong(&self, items: &[Item], had: &[String]) -> Option<(Why, Option<String>)> {
        if items.len() > MOST_ITEMS {
            return Some((Why::TooLarge, None));
        }
        let here = self.parts();
        for (n, i) in items.iter().enumerate() {
            let twice = items[..n].iter().any(|o| o.part == i.part || o.sha256 == i.sha256);
            if twice || !is_name(&i.part) || !is_version(&i.version) || !is_sha(&i.sha256) || i.size == 0 {
                return Some((Why::BadList, None));
            }
            let part = Some(i.part.clone());
            if i.size > LARGEST {
                return Some((Why::TooLarge, part));
            }
            let Some(p) = here.iter().find(|p| p.name == i.part) else { return Some((Why::UnknownPart, part)) };
            let newer = || catch_unwind(AssertUnwindSafe(|| self.with.newer(&i.part, &i.version))).unwrap_or(false);
            if p.sha256 == i.sha256 || had.contains(&i.sha256) || !(p.version.is_empty() || newer()) {
                return Some((Why::Older, part));
            }
        }
        (items.iter().map(|i| i.size).sum::<u64>() > LARGEST_TOGETHER).then_some((Why::TooLarge, None))
    }

    /// An update from a desk: how much of each file is there, or why it isn't taken.
    pub fn plan(&self, by: &Public, id: String, items: Vec<Item>, install: bool, at: u64, now: u64) -> Result<Vec<u64>, Why> {
        if !is_plain(&id, b"-") {
            return Err(Why::BadList);
        }
        let mut up = lock(&self.up);
        if now.saturating_sub(at) > HELD_BACK_MS || at > now || up.said.get(by).is_some_and(|t| at < *t) {
            return Err(Why::Overtaken);
        }
        up.said.insert(*by, at);
        let step = self.step();
        if step == Step::Installing {
            return Err(Why::Busy);
        }
        // one that was here before is left out, and doesn't keep the others away
        let sent = items;
        let items: Vec<Item> = sent.iter().filter(|i| !up.had.contains(&i.sha256)).cloned().collect();
        if items.is_empty() && !sent.is_empty() {
            return Err(Why::Older);
        }
        let have = |up: &Up| {
            let mut h = up.have.iter();
            sent.iter().map(|s| if items.contains(s) { h.next().copied().unwrap_or(0) } else { s.size }).collect()
        };
        let going = matches!(step, Step::Receiving | Step::Checking | Step::Ready | Step::Waiting);
        if let Some(p) = up.plan.clone().filter(|_| going) {
            if p.by != *by && up.heard.is_some_and(|t| t.elapsed() < SILENT) {
                return Err(Why::Busy);
            }
            if p.by == *by && p.id == id && p.items == items {
                up.heard = Some(Instant::now());
                if p.install != install {
                    let p = Plan { install, ..p };
                    store::write_json(&self.plan_file(), &p).map_err(|_| Why::Disk)?;
                    up.plan = Some(p);
                    up.later = None;
                    self.show(|s| {
                        s.install = install;
                        if matches!(s.step, Step::Ready | Step::Waiting) {
                            s.step = if install { Step::Waiting } else { Step::Ready };
                        }
                    });
                }
                return Ok(have(&up));
            }
        }
        if items.is_empty() {
            self.clear(&mut up, Step::Idle);
            return Ok(vec![]);
        }
        if let Some((why, _)) = self.wrong(&items, &up.had) {
            return Err(why);
        }
        self.keep_only(&items);
        let wants = catch_unwind(AssertUnwindSafe(|| self.with.room(&items))).unwrap_or(u64::MAX);
        let missing: u64 = items.iter().map(|i| i.size - self.there(i)).sum();
        if free(&self.dir) < wants.saturating_add(missing).saturating_add(SPARE) {
            self.clear(&mut up, Step::Idle);
            return Err(Why::NoRoom);
        }
        let p = Plan { id, by: *by, items: items.clone(), install, begun: false, own: false, before: vec![] };
        if store::write_json(&self.plan_file(), &p).is_err() {
            self.clear(&mut up, Step::Idle);
            return Err(Why::Disk);
        }
        up.heard = Some(Instant::now());
        self.begin(&mut up, p);
        Ok(have(&up))
    }

    /// How much of a file is there.
    fn there(&self, i: &Item) -> u64 {
        let size = |p: PathBuf| p.symlink_metadata().ok().filter(|m| m.is_file()).map(|m| m.len());
        match (size(self.whole_file(i)), size(self.part_file(i))) {
            (Some(n), _) if n == i.size => n,
            (_, Some(n)) if n <= i.size => n,
            _ => {
                let _ = std::fs::remove_file(self.whole_file(i));
                let _ = std::fs::remove_file(self.part_file(i));
                0
            }
        }
    }

    fn begin(&self, up: &mut Up, p: Plan) {
        up.have = p.items.iter().map(|i| self.there(i)).collect();
        up.open = None;
        up.later = None;
        up.compared.clear();
        up.turn += 1;
        let (have, size) = (up.have.iter().sum(), p.items.iter().map(|i| i.size).sum());
        self.show(|s| {
            (s.plan, s.install, s.have, s.size, s.why, s.part) = (p.id.clone(), p.install, have, size, None, None);
            s.step = if have == size { Step::Checking } else { Step::Receiving };
        });
        up.plan = Some(p);
    }

    /// Deletes what isn't of these.
    fn keep_only(&self, items: &[Item]) {
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            let sha = name.strip_suffix(".part").unwrap_or(&name);
            if is_sha(sha) && !items.iter().any(|i| i.sha256 == sha) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }

    /// No update any more: what came of it is deleted.
    fn clear(&self, up: &mut Up, step: Step) {
        up.plan = None;
        up.open = None;
        up.have.clear();
        up.compared.clear();
        up.turn += 1;
        self.keep_only(&[]);
        let _ = std::fs::remove_file(self.plan_file());
        self.show(|s| {
            (s.step, s.why, s.part) = (step, None, None);
            s.rev = s.rev.wrapping_add(1);
            if step == Step::Idle {
                (s.plan, s.have, s.size) = (String::new(), 0, 0);
            }
        });
    }

    fn fail(&self, up: &mut Up, why: Why, part: Option<String>) {
        crate::log(format_args!("the update failed: {why:?} {}", part.as_deref().unwrap_or("")));
        self.clear(up, Step::Failed);
        self.show(|s| (s.why, s.part) = (Some(why), part));
    }

    /// A piece of a file. Anything but the next one of a file that is wanted changes nothing.
    pub fn piece(&self, by: &Public, b: &[u8]) -> Took {
        let mut guard = lock(&self.up);
        let up = &mut *guard;
        let no = |why| Took { have: 0, why: Some(why) };
        if b.len() <= PIECE_HEAD || self.step() != Step::Receiving {
            return no(Why::BadList);
        }
        let sha = crate::hex(&b[1..33]);
        let at = u64::from_be_bytes(b[33..PIECE_HEAD].try_into().expect("eight bytes"));
        let data = &b[PIECE_HEAD..];
        let Some((n, item)) = up.plan.as_ref().filter(|p| p.by == *by).and_then(|p| p.items.iter().cloned().enumerate().find(|(_, i)| i.sha256 == sha)) else { return no(Why::BadList) };
        up.heard = Some(Instant::now());
        if at != up.have[n] || data.len() as u64 > item.size - at {
            return Took { have: up.have[n], why: None };
        }
        if let Err(why) = self.write(up, n, &item, data) {
            // what came of it may have taken the last of the disk
            self.fail(up, why, Some(item.part));
            return no(why);
        }
        up.have[n] += data.len() as u64;
        let have = up.have.iter().sum();
        self.show(|s| {
            s.have = have;
            if s.have == s.size {
                s.step = Step::Checking;
            }
        });
        Took { have: up.have[n], why: None }
    }

    fn write(&self, up: &mut Up, n: usize, item: &Item, data: &[u8]) -> Result<(), Why> {
        let why = |e: std::io::Error| {
            crate::log(e);
            if free(&self.dir) < SPARE { Why::NoRoom } else { Why::Disk }
        };
        if up.open.as_ref().is_none_or(|o| o.0 != n) {
            let f = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(self.part_file(item)).map_err(why)?;
            up.open = Some((n, f));
        }
        // looked at every 4 MB or so
        if up.have[n] % (4 << 20) < data.len() as u64 && free(&self.dir) < SPARE {
            return Err(Why::NoRoom);
        }
        up.open.as_mut().expect("just opened").1.write_all(data).map_err(why)
    }

    /// A desk that is no longer paired.
    pub fn forget(&self, key: &Public) {
        let mut up = lock(&self.up);
        up.said.remove(key);
        if up.plan.as_ref().is_some_and(|p| p.by == *key) && self.step() != Step::Installing {
            self.clear(&mut up, Step::Idle);
        }
    }

    /// To be called often, from a thread of its own: checks what has come, and installs it. `hold` keeps sessions from
    /// beginning, and says whether it could; `release` lets them again; `ends` whether the program ends.
    pub fn work(&self, is_owner: impl Fn(&Public) -> bool, hold: impl Fn() -> bool, release: impl Fn(), ends: impl Fn() -> bool) {
        let (plan, turn, later, known) = {
            let up = lock(&self.up);
            let Some(p) = &up.plan else { return };
            (p.clone(), up.turn, up.later, up.compared.clone())
        };
        match self.step() {
            Step::Checking => {
                let r = self.check(&self.to_do(&plan.items), &known);
                let mut up = lock(&self.up);
                if up.turn == turn {
                    match r {
                        // (told to install or not while it was looked at)
                        Ok(seen) => {
                            up.compared = seen;
                            self.show(|s| s.step = if s.install { Step::Waiting } else { Step::Ready })
                        }
                        Err((why, i)) => self.lost(&mut up, why, &i),
                    }
                }
            }
            Step::Waiting if later.is_none_or(|t| Instant::now() > t) && hold() => {
                // Looked at again, as the files may have waited for hours: one that isn't as it was when it was compared is hashed
                // again. That takes a while, and somebody may come meanwhile
                release();
                let items = self.to_do(&plan.items);
                match self.check(&items, &known) {
                    Err((why, i)) => {
                        let mut up = lock(&self.up);
                        if up.turn == turn {
                            self.lost(&mut up, why, &i);
                        }
                    }
                    Ok(seen) => {
                        {
                            let mut up = lock(&self.up);
                            if up.turn == turn {
                                up.compared = seen;
                            }
                        }
                        if hold() {
                            self.install(turn, items, is_owner, ends);
                            release();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Compares each file with its checksum, and gives those that are right their name. One that still looks as it did when it was
    /// compared, as `known` has it, isn't read again. How they look now.
    fn check(&self, items: &[Item], known: &HashMap<String, Stamp>) -> Result<HashMap<String, Stamp>, (Why, Item)> {
        let mut seen = HashMap::new();
        for i in items {
            let (part, whole) = (self.part_file(i), self.whole_file(i));
            let from = if whole.exists() { &whole } else { &part };
            if let Some(s) = stamp(&whole).filter(|s| s.0 == i.size && known.get(&i.sha256) == Some(s)) {
                seen.insert(i.sha256.clone(), s);
                continue;
            }
            let go = || -> std::io::Result<bool> {
                File::open(from)?.sync_all()?;
                let right = sha256(from)? == (i.sha256.clone(), i.size);
                if right && from == &part {
                    std::fs::rename(&part, &whole)?;
                }
                Ok(right)
            };
            match go() {
                Ok(true) => drop(stamp(&whole).map(|s| seen.insert(i.sha256.clone(), s))),
                Ok(false) => return Err((Why::WrongFile, i.clone())),
                Err(e) => {
                    crate::log(e);
                    return Err((Why::Disk, i.clone()));
                }
            }
        }
        Ok(seen)
    }

    /// One file is no good: the others are kept for another try.
    fn lost(&self, up: &mut Up, why: Why, i: &Item) {
        let _ = std::fs::remove_file(self.part_file(i));
        let _ = std::fs::remove_file(self.whole_file(i));
        let _ = std::fs::remove_file(self.plan_file());
        crate::log(format_args!("the update failed: {why:?} {}", i.part));
        up.plan = None;
        up.open = None;
        up.have.clear();
        up.compared.clear();
        up.turn += 1;
        self.show(|s| (s.step, s.why, s.part) = (Step::Failed, Some(why), Some(i.part.clone())));
    }

    /// Installs these, which have just been checked, or only the program itself if it is one of them. No session begins
    /// meanwhile.
    fn install(&self, turn: u64, mut items: Vec<Item>, is_owner: impl Fn(&Public) -> bool, ends: impl Fn() -> bool) {
        let (plan, tried) = {
            let mut up = lock(&self.up);
            // it may have been taken back, or its desk unpaired, a moment ago
            let Some(p) = up.plan.clone().filter(|_| up.turn == turn && self.step() == Step::Waiting) else { return };
            if !is_owner(&p.by) {
                return self.clear(&mut up, Step::Idle);
            }
            if items.is_empty() {
                self.remember(&mut up, &p);
                return self.clear(&mut up, Step::Done);
            }
            if let Some((why, part)) = self.wrong(&items, &up.had) {
                return self.fail(&mut up, why, part);
            }
            let own = items.iter().any(|i| i.part == OWN);
            if own && p.own {
                return self.fail(&mut up, Why::DidNotStart, Some(OWN.into()));
            }
            if own {
                items.retain(|i| i.part == OWN);
            }
            let here = self.parts();
            let before = p.items.iter().map(|i| here.iter().find(|h| h.name == i.part).map(|h| h.sha256.clone()).unwrap_or_default()).collect();
            let tried = p.own;
            let p = Plan { begun: !own, own: own || tried, before, ..p };
            if store::write_json(&self.plan_file(), &p).is_err() {
                return self.fail(&mut up, Why::Disk, None);
            }
            up.plan = Some(p.clone());
            self.show(|s| s.step = Step::Installing);
            (p, tried)
        };
        // From here on the step keeps every other change away
        let files: Vec<Ready> = items.iter().map(|i| Ready { item: i.clone(), file: self.whole_file(i) }).collect();
        let outcome = catch_unwind(AssertUnwindSafe(|| self.with.install(&files))).unwrap_or_else(|_| Outcome::Failed("it panicked".into()));
        if outcome == Outcome::Restarts {
            let end = Instant::now() + RESTART;
            while Instant::now() < end {
                if ends() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let mut up = lock(&self.up);
        let later = outcome == Outcome::Later;
        let plan = Plan { begun: plan.begun && !later, own: if later { tried } else { plan.own }, ..plan };
        self.remember(&mut up, &plan);
        match outcome {
            Outcome::Done => match self.missing(&items) {
                None if self.missing(&plan.items).is_none() => self.clear(&mut up, Step::Done),
                // without starting again: the rest is next
                None => {
                    up.plan = Some(plan);
                    self.show(|s| s.step = Step::Waiting);
                }
                Some(part) => self.fail(&mut up, Why::NotInstalled, Some(part)),
            },
            Outcome::Later => {
                let _ = store::write_json(&self.plan_file(), &plan);
                up.plan = Some(plan);
                up.later = Some(Instant::now() + LATER);
                self.show(|s| s.step = Step::Waiting);
            }
            Outcome::Restarts => self.fail(&mut up, Why::DidNotStart, self.missing(&items)),
            Outcome::Failed(e) => {
                crate::log(e);
                let part = self.missing(&items);
                self.fail(&mut up, Why::NotInstalled, part);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct One;
    impl Updates for One {
        fn parts(&self) -> Vec<Part> {
            vec![Part { name: "pogue".into(), version: "1".into(), sha256: String::new() }]
        }
        fn newer(&self, _: &str, v: &str) -> bool {
            v > "1"
        }
        fn install(&self, _: &[Ready]) -> Outcome {
            panic!("not here")
        }
    }

    #[test]
    fn which_is_newer() {
        for (new, old) in [("v0.10.0", "0.9.3"), ("0.1.1", "0.1"), ("11.22-uwp6", "11.22-uwp5"), ("11.23-uwp1", "11.22-uwp9"), ("12.0-rc1-pogue13", "11.23-uwp12"),
            ("12.0-rc2-pogue14", "12.0-rc1-pogue13"), ("12.0-pogue15", "12.0-rc2-pogue14"), ("dosbox-x-2026.12.01-pogue4", "dosbox-x-2026.11.30-pogue9"), ("android13-pogue10", "android13-pogue9"),
            ("waydroid-pogue5", "android13-pogue4"), ("waydroid-pogue10", "waydroid-pogue9"), ("dolphin-pogue2", "v0.1.0"), ("dolphin-pogue2", "0.1.0"), ("dosbox-x-pogue8", "dosbox-x-2026.12.27-pogue7")] {
            assert!(newer(new, old) && !newer(old, new), "{new} {old}");
        }
        assert!(!newer("v0.1.0", "0.1") && !newer("0.1", "0.1.0") && !newer("", "1") && !newer("x", "x"));
        let (a, b) = ("6233afac92fa05f988ffe9ac4c79ba4a783979c0", "1b2f9080d45ea626df84b818bcedf23c6edd635b");
        assert!(newer(a, b) && newer(b, a) && !newer(a, a));
    }

    /// A file that was compared is only read again when it doesn't look as it did then.
    #[test]
    fn compared_again_when_it_changed() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-compared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let u = Updater::open(Updating { dir: dir.clone(), with: Arc::new(One) }, |_| true).unwrap();
        let file = vec![3u8; 100];
        let item = Item { part: "pogue".into(), version: "2".into(), size: 100, sha256: crate::hex(&Sha256::digest(&file)) };
        std::fs::write(u.part_file(&item), &file).unwrap();
        let seen = u.check(std::slice::from_ref(&item), &HashMap::new()).unwrap();
        assert_eq!(seen.get(&item.sha256), stamp(&u.whole_file(&item)).as_ref());
        assert_eq!(u.check(std::slice::from_ref(&item), &seen).unwrap(), seen);
        std::fs::write(u.whole_file(&item), vec![4u8; 100]).unwrap();
        assert_eq!(u.check(std::slice::from_ref(&item), &seen).unwrap_err().0, Why::WrongFile);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_next_piece() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-piece-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || Updater::open(Updating { dir: dir.clone(), with: Arc::new(One) }, |_| true).unwrap();
        let u = open();
        let file: Vec<u8> = (0..100).collect();
        let sum: [u8; 32] = Sha256::digest(&file).into();
        let item = Item { part: "pogue".into(), version: "2".into(), size: 100, sha256: crate::hex(&sum) };
        let (me, other) = ([1; 32], [2; 32]);
        let piece = |sum: &[u8; 32], at: u64, d: &[u8]| [&[PIECE][..], sum, &at.to_be_bytes(), d].concat();
        let no = Took { have: 0, why: Some(Why::BadList) };
        assert_eq!(u.piece(&me, &piece(&sum, 0, &file)), no);
        assert_eq!(u.plan(&me, "a".into(), vec![item.clone()], false, 5, 5), Ok(vec![0]));
        assert_eq!(u.piece(&other, &piece(&sum, 0, &file)), no);
        assert_eq!(u.piece(&me, &piece(&[7; 32], 0, &file)), no);
        for short in [&[PIECE][..], &piece(&sum, 0, b""), &piece(&sum, 0, b"")[..20]] {
            assert_eq!(u.piece(&me, short), no);
        }
        let took = |have| Took { have, why: None };
        // not from the beginning, and more than there is
        assert_eq!(u.piece(&me, &piece(&sum, 1, &file[1..])), took(0));
        assert_eq!(u.piece(&me, &piece(&sum, u64::MAX, &file)), took(0));
        assert_eq!(u.piece(&me, &piece(&sum, 0, &[0; 101])), took(0));
        assert_eq!(u.piece(&me, &piece(&sum, 0, &file[..60])), took(60));
        // the same again, as after a lost answer
        assert_eq!(u.piece(&me, &piece(&sum, 0, &file[..60])), took(60));
        assert_eq!(u.piece(&me, &piece(&sum, 60, &[0; 41])), took(60));
        drop(u);
        let u = open();
        assert_eq!(u.status().have, 60);
        assert_eq!(u.piece(&me, &piece(&sum, 60, &file[60..])), took(100));
        assert_eq!(u.status().step, Step::Checking);
        u.work(|_| true, || panic!(), || (), || false);
        assert_eq!(u.status().step, Step::Ready);
        // told to install, but the station isn't free
        assert_eq!(u.plan(&me, "a".into(), vec![item.clone()], true, 7, 9), Ok(vec![100]));
        u.work(|_| true, || false, || panic!(), || false);
        assert_eq!(u.status().step, Step::Waiting);
        // an order from before that one, one of the time to come, and one held back
        for (at, now) in [(6, 9), (10, 9), (8, 70_000)] {
            assert_eq!(u.plan(&me, "a".into(), vec![item.clone()], false, at, now), Err(Why::Overtaken));
        }
        assert!(u.status().install);
        // its desk was unpaired
        u.work(|_| false, || true, || (), || false);
        assert_eq!(u.status().step, Step::Idle);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
