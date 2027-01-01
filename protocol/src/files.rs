//! The station's side of the files a desk hands out: what games run on, fetched once by the desk for all its stations. They come in
//! pieces, each with a SHA-256 of its own, so that they can come in any order and go on after a break.
//!
//! What a file is for, and where it belongs, only the program knows.
use crate::keys::Public;
use crate::message::*;
use crate::update::{free, sha256_unless, stamp, Stamp};
use crate::{lock, store};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MOST_FILES: usize = 20_000;
pub const LARGEST_FILE: u64 = 200 << 30;
/// The longest name, in characters.
pub const LONGEST_NAME: usize = 200;
/// Files that are asked for at the same time.
pub const MOST_ASKED: usize = 32;
/// A file nobody asked for again for so long isn't waited for.
const ASKED_FOR: Duration = Duration::from_secs(300);
/// Never filled, so that the station can go on.
const SPARE: u64 = 1 << 30;
const SILENT: Duration = Duration::from_secs(60);
const LATER: Duration = Duration::from_secs(30);
const HELD_BACK_MS: u64 = 60_000;
/// Pieces the desk is told of at once.
const MOST_NEEDS: usize = 32;
/// How often a file may turn out wrong once all of it is there.
const MOST_WRONG: u32 = 3;
/// So many of the owner's own files are told of.
const MOST_OWN: usize = 30;
/// While others have given it so many pieces in this time, the desk isn't asked for what they have.
const ENOUGH: usize = 8;
const HELPED: Duration = Duration::from_secs(10);
/// A piece that another station was asked for so long ago may be asked for again.
const FLIES: Duration = Duration::from_secs(60);
/// Files looked at before the others have their turn.
const LOOKS: usize = 200;

/// What the program does with files from a desk. Called from one thread, one after another.
pub trait Files: Send + Sync + 'static {
    /// Whether the station lacks a file. Asked for each file of a list, so it answers quickly. A program that has lists of its own
    /// compares the checksum with them: the names and versions are only what the desk says.
    fn look(&self, file: &SharedFile) -> Look;
    /// Puts a file where it belongs. It has been compared with its SHA-256, and is deleted afterwards if it is still at `path`.
    /// Somebody may be playing.
    fn take(&self, file: &SharedFile, path: &Path) -> Put;
    /// The files of the owner's own that consoles' games need and that are here, for the desk to show. Asked at the start, with
    /// each new list and after such a file was taken.
    fn own(&self) -> Vec<OwnFile> {
        vec![]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Here,
    Lacking,
    /// This station has no use for it.
    NoUse,
}

/// What came of a file. Texts are English, for the log.
#[derive(Clone, Debug, PartialEq)]
pub enum Put {
    Done,
    /// Not now: it is asked again.
    Later,
    NoRoom,
    /// It isn't what it should be, by the program's own check.
    Wrong(String),
    Failed(String),
}

pub struct Keeping {
    /// Where the files are kept while they come: a folder of its own.
    pub dir: PathBuf,
    pub with: Arc<dyn Files>,
}

/// How a file is that the program asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// Nobody asked for it, or so long ago that it was forgotten.
    No,
    /// The desk hasn't said anything about it yet, or fetches it itself.
    Waiting,
    /// So much of it is there.
    Coming { have: u64, size: u64 },
    /// The program was given it.
    Done,
    Not(Why),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    /// The program wasn't asked yet.
    New,
    Coming,
    /// All of it is here; whether it was compared with its checksum.
    Here(bool),
    In,
    NoUse,
    Failed(Why),
}

struct Entry {
    file: SharedFile,
    at: At,
    wrong: u32,
}

struct List {
    id: String,
    by: Public,
    all: Vec<Entry>,
    /// Where each is, by its SHA-256.
    places: HashMap<String, usize>,
}

/// A file that is coming.
struct Open {
    file: File,
    /// Of each piece; empty when it isn't known yet. A file of one piece has none but its own.
    sums: Vec<[u8; 32]>,
    have: Vec<bool>,
    /// Where it is noted which pieces are here, for a file of several.
    bits: Option<File>,
}

/// A file that is in its place, and is kept a while for other stations. Mostly it is the same file on the disk, by another name.
struct Seed {
    size: u64,
    sums: Vec<[u8; 32]>,
}

/// A piece that another station may have.
pub(crate) struct Pick {
    pub sha: String,
    pub n: u32,
    pub size: u64,
}

/// A piece on its way.
struct Flight {
    sha: String,
    n: u32,
    data: Vec<u8>,
}

#[derive(Default)]
struct Held {
    list: Option<List>,
    pages: Option<(Public, String, Vec<SharedFile>)>,
    open: HashMap<String, Open>,
    /// From each that sends.
    flights: HashMap<Public, Flight>,
    heard: Option<Instant>,
    /// Those that the program wants later, and when. The others don't wait for them.
    later: HashMap<String, Instant>,
    said: HashMap<Public, u64>,
    asked: Vec<(String, Instant)>,
    /// Those the desk hasn't got.
    refused: HashMap<String, (Why, Instant)>,
    /// The owner's own that are here, and whether that is how it is now.
    own: Vec<OwnFile>,
    own_known: bool,
    seeds: HashMap<String, Seed>,
    /// What each of the other stations has.
    near: HashMap<Public, HashMap<String, Vec<bool>>>,
    /// In how many of them each piece is.
    around: HashMap<String, Vec<u16>>,
    /// The pieces that others were asked for.
    flying: HashMap<(String, u32), Instant>,
    /// When the last pieces came from others.
    helped: VecDeque<Instant>,
    /// The files that other stations lack, as the desk says.
    others_lack: HashSet<String>,
    /// All of these is here, and is being compared or put in its place: others can have it meanwhile.
    whole: HashMap<String, Open>,
    /// Those that were compared with their checksums and wait for the program, and how they looked then.
    compared: HashMap<String, Stamp>,
    /// Another number with each list, for work that is done without the lock.
    turn: u64,
}

pub(crate) struct Keep {
    dir: PathBuf,
    with: Arc<dyn Files>,
    held: Mutex<Held>,
    shown: Mutex<FilesStatus>,
    /// Each station takes the pieces in an order of its own, so that they have something to give each other.
    salt: u64,
}

pub(crate) fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether a name can be shown and compared. It is never a path.
pub(crate) fn is_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= LONGEST_NAME && s.bytes().all(|b| (b' '..=b'~').contains(&b) && b != b'\\') && !s.starts_with('/') && !s.split('/').any(|p| p == "..")
}

/// How many pieces a file of this size has.
pub fn pieces(size: u64) -> u32 {
    size.div_ceil(CHUNK) as u32
}
/// The size of one of them.
pub(crate) fn piece_size(size: u64, n: u32) -> u64 {
    (size - (n as u64 * CHUNK).min(size)).min(CHUNK)
}

fn in_32s(b: &[u8]) -> Vec<[u8; 32]> {
    b.chunks_exact(32).map(|c| c.try_into().expect("32 bytes")).collect()
}

fn digest(b: &[u8]) -> [u8; 32] {
    Sha256::digest(b).into()
}

impl Keep {
    pub fn open(k: Keeping) -> Result<Keep, String> {
        store::folder(&k.dir)?;
        for f in std::fs::read_dir(&k.dir).into_iter().flatten().flatten() {
            if f.path().extension().is_some_and(|e| e == "seed") {
                let _ = std::fs::remove_file(f.path());
            }
        }
        Ok(Keep { salt: u64::from_le_bytes(crate::random()), dir: k.dir, with: k.with, held: Mutex::default(), shown: Mutex::new(FilesStatus { version: crate::FILES, ..FilesStatus::default() }) })
    }

    /// Puts this in the place of what a file held, whole or not at all.
    fn replace(&self, file: &Path, data: &[u8]) -> std::io::Result<()> {
        let new = file.with_extension("new");
        std::fs::write(&new, data)?;
        std::fs::rename(&new, file)
    }

    /// The checksums of a file's pieces, when all of them were kept.
    fn kept_sums(&self, sha: &str, of: usize) -> Option<Vec<[u8; 32]>> {
        let kept = std::fs::read(self.at(sha, ".sums")).ok().filter(|k| k.len() == 32 * of + 32)?;
        let (sums, own) = kept.split_at(32 * of);
        (digest(sums) == own).then(|| in_32s(sums))
    }

    fn at(&self, sha: &str, what: &str) -> PathBuf {
        self.dir.join(format!("{sha}{what}"))
    }

    pub fn status(&self) -> FilesStatus {
        lock(&self.shown).clone()
    }

    /// Asks the desk for a file. False when too many are asked for already, or that is no checksum.
    pub fn ask(&self, sha: &str) -> bool {
        let sha = sha.to_ascii_lowercase();
        if !is_sha(&sha) {
            return false;
        }
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        if let Some(a) = h.asked.iter_mut().find(|a| a.0 == sha) {
            a.1 = Instant::now();
            return true;
        }
        if h.asked.len() >= MOST_ASKED {
            return false;
        }
        h.asked.push((sha.clone(), Instant::now()));
        h.refused.remove(&sha);
        if let Some(l) = &mut h.list {
            if let Some(n) = l.places.get(&sha) {
                let e = &mut l.all[*n];
                if matches!(e.at, At::New | At::In | At::NoUse | At::Failed(_)) {
                    (e.at, e.wrong) = (At::Coming, 0);
                }
            }
        }
        self.show(h);
        true
    }

    /// How a file is that was asked for.
    pub fn asked(&self, sha: &str) -> Asked {
        let sha = sha.to_ascii_lowercase();
        let h = lock(&self.held);
        if let Some((why, _)) = h.refused.get(&sha) {
            return Asked::Not(*why);
        }
        let known = h.list.as_ref().and_then(|l| Some(&l.all[*l.places.get(&sha)?]));
        match known.map(|e| (e.at, e.file.size)) {
            Some((At::In, _)) => Asked::Done,
            Some((At::Failed(why), _)) => Asked::Not(why),
            Some((At::Coming, size)) => Asked::Coming { have: have_of(&h, &sha, size), size },
            Some((At::Here(_), size)) => Asked::Coming { have: size, size },
            _ if h.asked.iter().any(|a| a.0 == sha) => Asked::Waiting,
            _ => Asked::No,
        }
    }

    /// The first pieces that are to come. Opens the files they belong to.
    fn needs(&self, h: &mut Held) -> Vec<Need> {
        let Some(l) = &mut h.list else { return vec![] };
        h.flying.retain(|_, t| t.elapsed() < FLIES);
        h.helped.retain(|t| t.elapsed() < HELPED);
        // one that says it has everything and gives next to nothing doesn't keep the desk from sending
        let helped = h.helped.len() >= ENOUGH;
        let first: Vec<usize> = h.asked.iter().filter_map(|a| l.places.get(&a.0).copied()).collect();
        let of_first: HashSet<usize> = first.iter().copied().collect();
        let mut out: Vec<Need> = Vec::new();
        let mut pieces_named = 0;
        for n in first.into_iter().chain((0..l.all.len()).filter(|n| !of_first.contains(n))) {
            if pieces_named >= MOST_NEEDS {
                break;
            }
            let e = &mut l.all[n];
            if e.at != At::Coming {
                continue;
            }
            let sha = &e.file.sha256;
            if !h.open.contains_key(sha) {
                match self.begin(&e.file, &mut h.seeds) {
                    // the last time ended before the whole was compared
                    Ok(o) if o.have.len() > 1 && o.have.iter().all(|h| *h) => {
                        h.whole.insert(sha.clone(), o);
                        e.at = At::Here(false);
                        continue;
                    }
                    Ok(o) => {
                        h.open.insert(sha.clone(), o);
                    }
                    Err(why) => {
                        crate::log(format_args!("{}: {why:?}", logged(&e.file)));
                        e.at = At::Failed(why);
                        continue;
                    }
                }
            }
            let o = &h.open[sha];
            if o.sums.is_empty() && o.have.len() > 1 {
                pieces_named += 1;
                out.push(Need { sha256: sha.clone(), sums: true, pieces: vec![] });
                continue;
            }
            let left = MOST_NEEDS - pieces_named;
            let missing = (0..o.have.len() as u32).filter(|p| !o.have[*p as usize]);
            // (a list may name the same one again with another size)
            let some: Vec<u32> = match h.around.get(sha).filter(|a| a.len() == o.have.len()) {
                None => missing.take(left).collect(),
                Some(around) => {
                    let flying: HashSet<u32> = h.flying.keys().filter(|f| f.0 == *sha).map(|f| f.1).collect();
                    let mut all: Vec<(u16, u64, u32)> = missing.filter(|p| !flying.contains(p)).map(|p| (around[p as usize], self.mix(p), p)).filter(|p| !(helped && p.0 > 0)).collect();
                    if all.len() > left {
                        all.select_nth_unstable(left);
                        all.truncate(left);
                    }
                    all.sort_unstable();
                    all.into_iter().map(|p| p.2).collect()
                }
            };
            if !some.is_empty() {
                pieces_named += some.len();
                out.push(Need { sha256: sha.clone(), sums: false, pieces: some });
            }
        }
        out
    }

    /// Opens a file that is to come, with what is there of it already.
    fn begin(&self, f: &SharedFile, seeds: &mut HashMap<String, Seed>) -> Result<Open, Why> {
        // it is taken away while it is empty
        store::folder(&self.dir).map_err(|e| {
            crate::log(e);
            Why::Disk
        })?;
        let part = self.at(&f.sha256, ".part");
        let of = pieces(f.size) as usize;
        let mut sums: Vec<[u8; 32]> = Vec::new();
        let mut have = vec![false; of];
        let there = part.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == f.size);
        if of > 1 {
            if let Some(kept) = self.kept_sums(&f.sha256, of) {
                sums = kept;
                let bits = std::fs::read(self.at(&f.sha256, ".have")).unwrap_or_default();
                if there && bits.len() == of {
                    have = bits.iter().map(|b| *b == 1).collect();
                }
            }
        }
        let missing: u64 = (0..of).filter(|p| !have[*p]).map(|p| piece_size(f.size, p as u32)).sum();
        let needed = missing.saturating_add(SPARE);
        if free(&self.dir) < needed && !self.let_go(seeds, needed) {
            return Err(Why::NoRoom);
        }
        let go = || -> std::io::Result<File> {
            if !there {
                let _ = std::fs::remove_file(&part);
            }
            let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(&part)?;
            file.set_len(f.size)?;
            Ok(file)
        };
        let file = go().map_err(|e| {
            crate::log(&e);
            Why::Disk
        })?;
        // only a help after a break: without it the pieces come again
        let bits = (of > 1).then(|| self.note(&f.sha256, &have)).flatten();
        Ok(Open { file, sums, have, bits })
    }

    /// Writes down which pieces are here, and leaves that open for those that come.
    fn note(&self, sha: &str, have: &[bool]) -> Option<File> {
        let file = self.at(sha, ".have");
        let is: Vec<u8> = have.iter().map(|b| *b as u8).collect();
        if std::fs::read(&file).ok().as_ref() != Some(&is) {
            self.replace(&file, &is).ok()?;
        }
        std::fs::OpenOptions::new().write(true).open(&file).ok()
    }

    fn show(&self, h: &mut Held) {
        h.asked.retain(|a| a.1.elapsed() < ASKED_FOR);
        h.refused.retain(|_, r| r.1.elapsed() < ASKED_FOR);
        let needs = self.needs(h);
        let mut s = FilesStatus { version: crate::FILES, needs, own: h.own.clone(), ..FilesStatus::default() };
        s.wanted = h.asked.iter().filter(|a| !h.list.as_ref().is_some_and(|l| l.places.contains_key(&a.0))).map(|a| a.0.clone()).collect();
        if let Some(l) = &h.list {
            s.plan = l.id.clone();
            let (mut new, mut coming, mut here) = (false, None, None);
            for e in &l.all {
                if e.at == At::NoUse {
                    continue;
                }
                s.of += 1;
                s.size += e.file.size;
                match e.at {
                    At::In => {
                        s.done += 1;
                        s.have += e.file.size;
                    }
                    At::Here(_) => {
                        s.have += e.file.size;
                        here = here.or(Some(&e.file.name));
                    }
                    At::Coming => {
                        s.have += have_of(h, &e.file.sha256, e.file.size);
                        coming = coming.or(Some(&e.file.name));
                    }
                    At::Failed(why) => {
                        s.not += 1;
                        if s.failed.len() < 20 {
                            s.failed.push(NotIn { title: e.file.name.clone(), why });
                        }
                    }
                    At::New => new = true,
                    At::NoUse => {}
                }
            }
            (s.step, s.title) = match (new, coming, here) {
                (true, ..) => (Step::Checking, None),
                (_, Some(c), _) => (Step::Receiving, Some(c.clone())),
                (_, _, Some(f)) => (Step::Installing, Some(f.clone())),
                _ if l.all.is_empty() => (Step::Idle, None),
                _ => (Step::Done, None),
            };
        }
        *lock(&self.shown) = s;
    }

    /// Deletes what belongs to no file of the list.
    fn tidy(&self, h: &Held) {
        let Some(l) = &h.list else { return };
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            let sha = name.split('.').next().unwrap_or("");
            let needed = name.ends_with(".seed") && h.seeds.contains_key(sha) || !name.ends_with(".seed") && l.places.get(sha).is_some_and(|n| matches!(l.all[*n].at, At::New | At::Coming | At::Here(_)));
            if is_sha(sha) && !needed {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }

    /// A part of a list from a desk, as for bundles: the whole of it takes the place of the last one.
    pub fn plan(&self, by: &Public, m: FileList, at: u64, now: u64) -> Result<(), Why> {
        let FileList { id, from, of, files, .. } = m;
        if id.is_empty() || id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(Why::BadList);
        }
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        if now.saturating_sub(at) > HELD_BACK_MS || at > now || h.said.get(by).is_some_and(|t| at < *t) {
            return Err(Why::Overtaken);
        }
        h.said.insert(*by, at);
        let busy = |l: &List| l.by != *by && l.all.iter().any(|e| matches!(e.at, At::New | At::Coming | At::Here(_)));
        if h.list.as_ref().is_some_and(busy) && h.heard.is_some_and(|t| t.elapsed() < SILENT) {
            return Err(Why::Busy);
        }
        if of as usize > MOST_FILES {
            return Err(Why::TooLarge);
        }
        let mut all = match h.pages.take() {
            _ if from == 0 => vec![],
            Some((b, i, all)) if b == *by && i == id && all.len() == from as usize => all,
            _ => return Err(Why::BadList),
        };
        for f in files {
            if f.size > LARGEST_FILE {
                return Err(Why::TooLarge);
            }
            if !is_sha(&f.sha256) || f.size == 0 || !is_name(&f.name) || all.len() >= of as usize {
                return Err(Why::BadList);
            }
            all.push(SharedFile { version: crate::clean(&f.version, 80), ..f });
        }
        if all.len() < of as usize {
            h.pages = Some((*by, id, all));
            return Ok(());
        }
        let places: HashMap<String, usize> = all.iter().enumerate().map(|(n, f)| (f.sha256.clone(), n)).collect();
        if places.len() != all.len() {
            return Err(Why::BadList);
        }
        h.heard = Some(Instant::now());
        if h.list.as_ref().is_some_and(|l| l.by == *by && l.id == id && l.all.iter().map(|e| &e.file).eq(&all)) {
            return Ok(());
        }
        let wanted: HashSet<&str> = h.asked.iter().map(|a| a.0.as_str()).collect();
        let all = all.into_iter().map(|file| Entry { at: if wanted.contains(file.sha256.as_str()) { At::Coming } else { At::New }, file, wrong: 0 }).collect();
        h.list = Some(List { id, by: *by, all, places });
        h.open.clear();
        h.whole.clear();
        h.compared.clear();
        h.around.clear();
        h.flights.clear();
        h.later.clear();
        h.own_known = false;
        h.turn += 1;
        self.tidy(h);
        self.show(h);
        Ok(())
    }

    /// The desk hasn't got these, and why.
    pub fn without(&self, by: &Public, files: &[(String, Why)]) {
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        for (sha, why) in files.iter().filter(|f| is_sha(&f.0)) {
            if h.asked.iter().any(|a| a.0 == *sha) {
                h.asked.retain(|a| a.0 != *sha);
                h.refused.insert(sha.clone(), (*why, Instant::now()));
            }
            let Some(l) = h.list.as_mut().filter(|l| l.by == *by) else { continue };
            if let Some(e) = l.places.get(sha).map(|n| &mut l.all[*n]).filter(|e| matches!(e.at, At::New | At::Coming)) {
                e.at = At::Failed(*why);
                h.open.remove(sha);
            }
        }
        self.tidy(h);
        self.show(h);
    }

    /// The checksums of a file's pieces, from one of them on. `have` in the answer: how many are here.
    pub fn sums(&self, by: &Public, b: &[u8]) -> Took {
        let no = Took { have: 0, why: Some(Why::Overtaken) };
        let Some((sha, from, data)) = head(b) else { return no };
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        if !h.list.as_ref().is_some_and(|l| l.by == *by) {
            return no;
        }
        h.heard = Some(Instant::now());
        let Some(o) = h.open.get_mut(&sha) else { return no };
        let of = o.have.len();
        // those that came before are in the file, until all of them are here
        let file = self.at(&sha, ".sums");
        let mut kept = if from == 0 { vec![] } else { std::fs::read(&file).unwrap_or_default() };
        if !o.sums.is_empty() || data.len() % 32 != 0 || kept.len() != from as usize * 32 || kept.len() + data.len() > of * 32 {
            return Took { have: if o.sums.is_empty() { 0 } else { of as u64 }, why: None };
        }
        kept.extend(data);
        let all = kept.len() == of * 32;
        if all {
            // so that what a power cut left of it isn't taken for them
            kept.extend(digest(&kept));
        }
        if let Err(e) = self.replace(&file, &kept) {
            crate::log(e);
            self.fail(h, &sha, Why::Disk);
            return Took { have: 0, why: Some(Why::Disk) };
        }
        let Some(o) = h.open.get_mut(&sha) else { return no };
        if all {
            o.sums = in_32s(&kept[..of * 32]);
            self.show(h);
        }
        Took { have: (kept.len() as u64 / 32).min(of as u64), why: None }
    }

    fn fail(&self, h: &mut Held, sha: &str, why: Why) {
        if let Some(l) = &mut h.list {
            if let Some(n) = l.places.get(sha) {
                crate::log(format_args!("{}: {why:?}", logged(&l.all[*n].file)));
                l.all[*n].at = At::Failed(why);
            }
        }
        h.asked.retain(|a| a.0 != sha);
        h.open.remove(sha);
        self.tidy(h);
        self.show(h);
    }

    /// Some of a piece. `have` in the answer: how much of the piece is here, all of it when it isn't needed any more.
    pub fn chunk(&self, by: &Public, b: &[u8]) -> Took {
        let no = Took { have: 0, why: Some(Why::Overtaken) };
        let Some((sha, n, data)) = head(b) else { return no };
        let Some((at, data)) = data.split_first_chunk::<4>() else { return no };
        let at = u32::from_be_bytes(*at) as usize;
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        let Some(l) = h.list.as_ref().filter(|l| l.by == *by) else { return no };
        let Some(e) = l.places.get(&sha).map(|n| &l.all[*n]) else { return no };
        let (size, of) = (e.file.size, pieces(e.file.size));
        if n >= of || data.is_empty() {
            return no;
        }
        h.heard = Some(Instant::now());
        let whole = piece_size(size, n);
        let Some(o) = h.open.get_mut(&sha) else { return Took { have: whole, why: None } };
        if o.have[n as usize] {
            return Took { have: whole, why: None };
        }
        let sum: [u8; 32] = match o.sums.get(n as usize) {
            Some(s) => *s,
            None if of == 1 => b[1..33].try_into().expect("32 bytes"),
            None => return no,
        };
        let flight = h.flights.entry(*by).or_insert_with(|| Flight { sha: sha.clone(), n, data: vec![] });
        if flight.sha != sha || flight.n != n {
            *flight = Flight { sha: sha.clone(), n, data: std::mem::take(&mut flight.data) };
            flight.data.clear();
        }
        if at != flight.data.len() || (at + data.len()) as u64 > whole {
            return Took { have: flight.data.len() as u64, why: None };
        }
        flight.data.extend(data);
        if (flight.data.len() as u64) < whole {
            return Took { have: flight.data.len() as u64, why: None };
        }
        let data = h.flights.remove(by).map(|f| f.data).unwrap_or_default();
        if digest(&data) != sum {
            return Took { have: 0, why: Some(Why::WrongFile) };
        }
        match self.write(h, &sha, n, &data) {
            Ok(()) => Took { have: whole, why: None },
            Err(why) => Took { have: 0, why: Some(why) },
        }
    }

    /// Puts a piece that is right into its file.
    fn write(&self, h: &mut Held, sha: &str, n: u32, data: &[u8]) -> Result<(), Why> {
        let Some(o) = h.open.get_mut(sha) else { return Ok(()) };
        let of = o.have.len();
        let full = free(&self.dir) < SPARE && !self.let_go(&mut h.seeds, SPARE);
        let r = if full { Err(std::io::ErrorKind::StorageFull.into()) } else { o.file.write_all_at(data, n as u64 * CHUNK) };
        if let Err(e) = r {
            crate::log(&e);
            let why = if full || e.kind() == std::io::ErrorKind::StorageFull { Why::NoRoom } else { Why::Disk };
            self.fail(h, sha, why);
            return Err(why);
        }
        o.have[n as usize] = true;
        if let Some(b) = &o.bits {
            // only a help after a break: the whole is compared all the same
            let _ = b.write_all_at(&[1], n as u64);
        }
        if o.have.iter().all(|h| *h) {
            if let Some(o) = h.open.remove(sha).filter(|_| of > 1) {
                h.whole.insert(sha.into(), o);
            }
            if let Some(l) = &mut h.list {
                let n = l.places[sha];
                // a file of one piece was compared just now
                l.all[n].at = At::Here(of == 1);
            }
        }
        self.show(h);
        Ok(())
    }

    // ------------------------------------------------------------------------------------- between stations of one desk

    fn mix(&self, n: u32) -> u64 {
        (n as u64 + 1).wrapping_mul(self.salt | 1).rotate_left(29).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }

    /// Lets go of what is only kept for others. Whether there is enough room now.
    pub fn make_room(&self, needed: u64) -> bool {
        self.let_go(&mut lock(&self.held).seeds, needed)
    }
    fn let_go(&self, seeds: &mut HashMap<String, Seed>, needed: u64) -> bool {
        seeds.clear();
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if f.path().extension().is_some_and(|e| e == "seed") {
                let _ = std::fs::remove_file(f.path());
            }
        }
        free(&self.dir) >= needed
    }

    /// Of the files in several pieces: how much is here.
    pub fn holds(&self) -> Vec<Holds> {
        let h = lock(&self.held);
        let all = |n: usize| n as u32;
        let coming = h.open.iter().chain(&h.whole).filter(|o| o.1.have.len() > 1).map(|(s, o)| Holds { sha256: s.clone(), pieces: all(o.have.iter().filter(|h| **h).count()), of: all(o.have.len()) });
        coming.chain(h.seeds.iter().filter(|s| !h.whole.contains_key(s.0)).map(|(s, d)| Holds { sha256: s.clone(), pieces: all(d.sums.len()), of: all(d.sums.len()) })).collect()
    }

    /// The desk whose file this is, if there is something of it.
    pub fn whose(&self, sha: &str) -> Option<Public> {
        let h = lock(&self.held);
        h.list.as_ref().filter(|l| l.places.contains_key(sha)).map(|l| l.by)
    }

    /// Which pieces of a file are here.
    pub fn bits(&self, sha: &str) -> Option<Vec<bool>> {
        let h = lock(&self.held);
        h.open.get(sha).or_else(|| h.whole.get(sha)).filter(|o| o.have.len() > 1).map(|o| o.have.clone()).or_else(|| h.seeds.get(sha).map(|s| vec![true; s.sums.len()]))
    }

    /// The files that others may have something of that is missing here.
    pub fn lacks(&self) -> Vec<String> {
        lock(&self.held).open.iter().filter(|o| !o.1.sums.is_empty()).map(|o| o.0.clone()).collect()
    }

    /// What another station has now; None when nothing is to be had from it any more.
    pub fn heard_of(&self, who: &Public, has: Option<HashMap<String, Vec<bool>>>) {
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        let before = match has {
            Some(has) => h.near.insert(*who, has),
            None => h.near.remove(who),
        };
        if before.is_none() && !h.near.contains_key(who) {
            return;
        }
        h.around.clear();
        for (sha, bits) in h.near.values().flatten() {
            let Some(of) = h.open.get(sha).map(|o| o.have.len()).filter(|of| *of == bits.len()) else { continue };
            let n = h.around.entry(sha.clone()).or_insert_with(|| vec![0; of]);
            n.iter_mut().zip(bits).for_each(|(n, b)| *n += *b as u16);
        }
        self.show(h);
    }

    /// The piece to ask this station for: the one that the fewest have.
    pub fn pick(&self, who: &Public) -> Option<Pick> {
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        let mut best: Option<((u16, u64), Pick)> = None;
        for (sha, bits) in h.near.get(who)? {
            let (Some(o), Some(around)) = (h.open.get(sha), h.around.get(sha)) else { continue };
            if o.sums.is_empty() || bits.len() != o.have.len() || around.len() != bits.len() {
                continue;
            }
            let Some(size) = h.list.as_ref().and_then(|l| Some(l.all[*l.places.get(sha)?].file.size)) else { continue };
            for n in (0..bits.len()).filter(|n| bits[*n] && !o.have[*n]) {
                let (n, is) = (n as u32, (around[n], self.mix(n as u32)));
                if best.as_ref().is_none_or(|b| is < b.0) && !h.flying.get(&(sha.clone(), n)).is_some_and(|t| t.elapsed() < FLIES) {
                    best = Some((is, Pick { sha: sha.clone(), n, size: piece_size(size, n) }));
                }
            }
        }
        let (_, p) = best?;
        h.flying.insert((p.sha.clone(), p.n), Instant::now());
        Some(p)
    }

    /// What came of it: None when it didn't come. False when it isn't what it should be.
    pub fn picked(&self, p: &Pick, data: Option<&[u8]>) -> bool {
        // counted without the lock
        let sum = data.map(digest);
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        h.flying.remove(&(p.sha.clone(), p.n));
        let (Some(data), Some(sum)) = (data, sum) else { return true };
        let Some(o) = h.open.get(&p.sha) else { return true };
        if o.sums.get(p.n as usize).is_none_or(|s| *s != sum) {
            // the list may be another one meanwhile, but then the file isn't open
            return o.sums.is_empty();
        }
        h.helped.push_back(Instant::now());
        if !o.have[p.n as usize] {
            let _ = self.write(h, &p.sha, p.n, data);
        }
        true
    }

    /// A piece for another station. It is compared with its checksum before: what is wrong here isn't given away.
    pub fn piece(&self, sha: &str, n: u32) -> Option<Vec<u8>> {
        let (file, sum, size) = {
            let h = lock(&self.held);
            if let Some(o) = h.open.get(sha).or_else(|| h.whole.get(sha)) {
                if !*o.have.get(n as usize)? {
                    return None;
                }
                let size = h.list.as_ref().and_then(|l| Some(l.all[*l.places.get(sha)?].file.size))?;
                (o.file.try_clone().ok()?, *o.sums.get(n as usize)?, size)
            } else {
                let s = h.seeds.get(sha)?;
                (File::open(self.at(sha, ".seed")).ok()?, *s.sums.get(n as usize)?, s.size)
            }
        };
        let mut b = vec![0; piece_size(size, n) as usize];
        file.read_exact_at(&mut b, n as u64 * CHUNK).ok()?;
        (digest(&b) == sum).then_some(b)
    }

    /// Lets go of the files that no station lacks.
    pub fn seeds_for(&self, wanted: Option<&[String]>) {
        let mut h = lock(&self.held);
        h.others_lack = wanted.into_iter().flatten().cloned().collect();
        let gone: Vec<String> = h.seeds.keys().filter(|s| !wanted.is_some_and(|w| w.contains(s))).cloned().collect();
        for sha in gone {
            h.seeds.remove(&sha);
            let _ = std::fs::remove_file(self.at(&sha, ".seed"));
        }
    }

    // -------------------------------------------------------------------------------- for the bundles, one after another

    /// Takes the folder away when nothing is in it.
    pub fn leave(&self) {
        let _held = lock(&self.held);
        let _ = std::fs::remove_dir(&self.dir);
    }

    /// This file is to come and nothing else is; None: nothing at all.
    pub fn only(&self, by: Option<(Public, SharedFile)>) {
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        let same = match (&h.list, &by) {
            (Some(l), Some((by, f))) => l.by == *by && l.all.len() == 1 && l.all[0].file == *f,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        h.open.clear();
        h.whole.clear();
        h.compared.clear();
        h.around.clear();
        h.flights.clear();
        h.later.clear();
        h.own_known = true;
        h.turn += 1;
        h.list = Some(match by {
            Some((by, file)) => List { id: "one".into(), by, places: [(file.sha256.clone(), 0)].into(), all: vec![Entry { file, at: At::Coming, wrong: 0 }] },
            None => List { id: String::new(), by: [0; 32], all: vec![], places: HashMap::new() },
        });
        self.tidy(h);
        if h.list.as_ref().is_some_and(|l| l.all.is_empty()) {
            h.list = None;
        }
        self.show(h);
    }

    /// Of each file of the list: whether it is through, and how.
    pub fn through(&self) -> Vec<(String, Option<Result<(), Why>>)> {
        let h = lock(&self.held);
        h.list.iter().flat_map(|l| &l.all).map(|e| (e.file.sha256.clone(), match e.at {
            At::In | At::NoUse => Some(Ok(())),
            At::Failed(why) => Some(Err(why)),
            _ => None,
        })).collect()
    }

    /// Its SHA-256.
    pub fn first(&self) -> Option<String> {
        lock(&self.held).list.as_ref().and_then(|l| Some(l.all.first()?.file.sha256.clone()))
    }

    /// The room on the disk that some of a file takes already.
    pub fn room_of(&self, sha: &str) -> u64 {
        use std::os::unix::fs::MetadataExt;
        self.at(sha, ".part").symlink_metadata().map_or(0, |m| m.blocks() * 512)
    }

    /// Of that one: how much is here, and whether it is through.
    pub fn one(&self) -> Option<(u64, Option<Result<(), Why>>)> {
        let h = lock(&self.held);
        let e = h.list.as_ref()?.all.first()?;
        Some(match e.at {
            At::In => (e.file.size, Some(Ok(()))),
            At::Failed(why) => (0, Some(Err(why))),
            At::Here(_) => (e.file.size, None),
            _ => (have_of(&h, &e.file.sha256, e.file.size), None),
        })
    }

    pub fn has_open(&self, sha: &[u8]) -> bool {
        lock(&self.held).open.contains_key(&crate::hex(sha))
    }

    /// Asks the program about new files, and gives it those that have come. To be called often, from a thread of its own.
    pub fn work(&self, ends: impl Fn() -> bool) {
        self.ask_own();
        self.look();
        while !ends() && self.put(&ends) {}
        // what was asked for long ago is forgotten
        let mut h = lock(&self.held);
        if h.asked.iter().any(|a| a.1.elapsed() >= ASKED_FOR) {
            self.show(&mut h);
        }
    }

    fn ask_own(&self) {
        if std::mem::replace(&mut lock(&self.held).own_known, true) {
            return;
        }
        let mut own = catch_unwind(AssertUnwindSafe(|| self.with.own())).unwrap_or_default();
        clean_own(&mut own);
        let mut h = lock(&self.held);
        h.own = own;
        self.show(&mut h);
    }

    fn look(&self) {
        let (turn, some): (u64, Vec<(usize, SharedFile)>) = {
            let h = lock(&self.held);
            let Some(l) = &h.list else { return };
            (h.turn, l.all.iter().enumerate().filter(|e| e.1.at == At::New).take(LOOKS).map(|(n, e)| (n, e.file.clone())).collect())
        };
        if some.is_empty() {
            return;
        }
        let seen: Vec<(usize, At)> = some.iter().map(|(n, f)| (*n, match catch_unwind(AssertUnwindSafe(|| self.with.look(f))) {
            Ok(Look::Here) => At::In,
            Ok(Look::Lacking) if self.at(&f.sha256, "").symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == f.size) => At::Here(false),
            Ok(Look::Lacking) => At::Coming,
            Ok(Look::NoUse) => At::NoUse,
            Err(_) => At::Failed(Why::NotInstalled),
        })).collect();
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        if h.turn != turn {
            return;
        }
        for (n, at) in seen {
            // it may have been asked for meanwhile
            if let Some(e) = h.list.as_mut().and_then(|l| l.all.get_mut(n)).filter(|e| e.at == At::New) {
                e.at = at;
                // the program may have taken it for the list before this one, or just before the power went
                if !matches!(at, At::Coming | At::Here(_)) {
                    self.tidy_one(&e.file.sha256, at);
                }
            }
        }
        self.show(h);
    }

    /// Gives the program one file. False when there is none.
    fn put(&self, ends: &dyn Fn() -> bool) -> bool {
        let (turn, n, file, checked, known) = {
            let mut h = lock(&self.held);
            h.later.retain(|_, t| Instant::now() < *t);
            let Some(l) = &h.list else { return false };
            let here = |e: &Entry| matches!(e.at, At::Here(_)) && !h.later.contains_key(&e.file.sha256);
            let first = h.asked.iter().filter_map(|a| l.places.get(&a.0).copied()).find(|n| here(&l.all[*n]));
            let Some(n) = first.or_else(|| l.all.iter().position(here)) else { return false };
            (h.turn, n, l.all[n].file.clone(), l.all[n].at == At::Here(true), h.compared.get(&l.all[n].file.sha256).copied())
        };
        let (part, whole) = (self.at(&file.sha256, ".part"), self.at(&file.sha256, ""));
        let gone = || ends() || lock(&self.held).turn != turn;
        // what was compared just now is the one that came, not one by its name that was here before
        let checked = checked && part.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == file.size);
        let from = if !checked && whole.exists() { &whole } else { &part };
        // the program said "later" the last time, and it is still as it was then
        let same = from == &whole && known.is_some() && stamp(&whole) == known;
        let right = if checked || same { Ok(true) } else { sha256_unless(from, &gone).map(|r| r == (file.sha256.clone(), file.size)) };
        // a power cut doesn't leave it by its name with nothing in it
        let named = || File::open(&part).and_then(|f| f.sync_all()).and_then(|()| std::fs::rename(&part, &whole));
        let mut seen = None;
        let at = match right {
            _ if gone() => return false,
            Ok(false) => self.again(turn, n, &file, from == &part),
            Err(e) => {
                crate::log(e);
                At::Failed(Why::Disk)
            }
            Ok(true) if from == &part && named().inspect_err(|e| crate::log(e)).is_err() => At::Failed(Why::Disk),
            Ok(true) => match {
                self.keep_for_others(&file, &whole);
                seen = stamp(&whole);
                catch_unwind(AssertUnwindSafe(|| self.with.take(&file, &whole)))
            }.unwrap_or_else(|_| Put::Failed("it panicked".into())) {
                Put::Done => At::In,
                Put::Later => At::Here(false),
                Put::NoRoom => At::Failed(Why::NoRoom),
                Put::Wrong(e) => {
                    log_error(&file, &e);
                    At::Failed(Why::WrongFile)
                }
                Put::Failed(e) => {
                    log_error(&file, &e);
                    At::Failed(Why::NotInstalled)
                }
            },
        };
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        if !matches!(at, At::Here(_)) {
            h.whole.remove(&file.sha256);
        }
        if h.turn != turn {
            // it is looked at again with the new list, or that has no use for it
            let needed = h.list.as_ref().is_some_and(|l| l.places.get(&file.sha256).is_some_and(|n| matches!(l.all[*n].at, At::New | At::Coming | At::Here(_))));
            if !needed {
                self.tidy_one(&file.sha256, At::NoUse);
            }
            return false;
        }
        h.compared.remove(&file.sha256);
        if matches!(at, At::Here(_)) {
            h.later.insert(file.sha256.clone(), Instant::now() + LATER);
            if let Some(s) = seen {
                h.compared.insert(file.sha256.clone(), s);
            }
        }
        if let Some(e) = h.list.as_mut().and_then(|l| l.all.get_mut(n)) {
            e.at = at;
        }
        if matches!(at, At::In | At::Failed(_)) {
            h.asked.retain(|a| a.0 != file.sha256);
        }
        let own = file.kind == FileKind::Own && at == At::In;
        if matches!(at, At::Failed(_)) && h.seeds.remove(&file.sha256).is_some() {
            let _ = std::fs::remove_file(self.at(&file.sha256, ".seed"));
        }
        self.tidy_one(&file.sha256, at);
        self.show(h);
        if own {
            h.own_known = false;
            drop(guard);
            self.ask_own();
        }
        true
    }

    /// It stays here by another name, while other stations may lack it.
    fn keep_for_others(&self, f: &SharedFile, whole: &Path) {
        let of = pieces(f.size) as usize;
        let mut h = lock(&self.held);
        if of < 2 || h.seeds.contains_key(&f.sha256) || !h.others_lack.contains(&f.sha256) {
            return;
        }
        let Some(sums) = self.kept_sums(&f.sha256, of) else { return };
        let seed = self.at(&f.sha256, ".seed");
        let _ = std::fs::remove_file(&seed);
        if std::fs::hard_link(whole, &seed).is_ok() {
            h.seeds.insert(f.sha256.clone(), Seed { size: f.size, sums });
        }
    }

    fn tidy_one(&self, sha: &str, at: At) {
        let gone: &[&str] = match at {
            At::In | At::NoUse | At::Failed(_) => &["", ".part", ".sums", ".have", ".new"],
            At::Here(_) => &[".part", ".sums", ".have"],
            _ => &[],
        };
        for what in gone {
            let _ = std::fs::remove_file(self.at(sha, what));
        }
    }

    /// All of a file is here and isn't what it should be: the pieces that are wrong come again.
    fn again(&self, turn: u64, n: usize, file: &SharedFile, in_pieces: bool) -> At {
        let part = self.at(&file.sha256, ".part");
        let bad = if in_pieces { self.bad_pieces(file, &part) } else { None };
        let mut h = lock(&self.held);
        if h.turn != turn {
            return At::Coming;
        }
        let Some(e) = h.list.as_mut().and_then(|l| l.all.get_mut(n)) else { return At::Coming };
        e.wrong += 1;
        let often = e.wrong >= MOST_WRONG;
        match bad {
            // each piece is what the desk said, and the whole isn't
            Some(b) if b.iter().all(|b| !b) => At::Failed(Why::WrongFile),
            _ if often => At::Failed(Why::WrongFile),
            Some(b) => {
                let _ = self.replace(&self.at(&file.sha256, ".have"), &b.iter().map(|b| !*b as u8).collect::<Vec<_>>());
                At::Coming
            }
            None => {
                for what in ["", ".part", ".sums", ".have"] {
                    let _ = std::fs::remove_file(self.at(&file.sha256, what));
                }
                At::Coming
            }
        }
    }

    /// Which pieces aren't what they should be; None when that can't be told.
    fn bad_pieces(&self, file: &SharedFile, part: &Path) -> Option<Vec<bool>> {
        let of = pieces(file.size);
        let sums = self.kept_sums(&file.sha256, of as usize).filter(|_| of > 1)?;
        let f = File::open(part).ok()?;
        (0..of).map(|n| {
            let mut b = vec![0; piece_size(file.size, n) as usize];
            f.read_exact_at(&mut b, n as u64 * CHUNK).ok()?;
            Some(digest(&b) != sums[n as usize])
        }).collect()
    }

    /// A desk that is no longer paired.
    pub fn forget(&self, key: &Public) {
        let mut guard = lock(&self.held);
        let h = &mut *guard;
        h.said.remove(key);
        h.flights.remove(key);
        if h.pages.as_ref().is_some_and(|p| p.0 == *key) {
            h.pages = None;
        }
        if let Some(l) = h.list.as_mut().filter(|l| l.by == *key) {
            (l.all, l.places) = (vec![], HashMap::new());
            h.open.clear();
            h.whole.clear();
            h.compared.clear();
            h.turn += 1;
            self.tidy(h);
            h.list = None;
            self.show(h);
        }
    }
}

/// What a log calls a file. Of the owner's own only the console is named.
fn logged(f: &SharedFile) -> String {
    match f.kind {
        FileKind::Own => format!("a file of the owner's for {}", f.name.split('/').next().unwrap_or_default()),
        _ => f.name.clone(),
    }
}
fn log_error(f: &SharedFile, e: &str) {
    match f.kind {
        // the error may say what is in it
        FileKind::Own => crate::log(format_args!("{}: it wasn't taken", logged(f))),
        _ => crate::log(format_args!("{}: {e}", f.name)),
    }
}

/// Few enough, and safe to show.
pub(crate) fn clean_own(own: &mut Vec<OwnFile>) {
    own.truncate(MOST_OWN);
    for o in own {
        (o.console, o.title) = (crate::clean(&o.console, 40), crate::clean(&o.title, 120));
        if !is_sha(&o.sha256) {
            o.sha256.clear();
        }
    }
}

/// How much of a file that is coming is there.
fn have_of(h: &Held, sha: &str, size: u64) -> u64 {
    h.open.get(sha).map_or(0, |o| o.have.iter().enumerate().filter(|p| *p.1).map(|p| piece_size(size, p.0 as u32)).sum())
}

/// What the messages about a file begin with: the file's SHA-256 and a number.
fn head(b: &[u8]) -> Option<(String, u32, &[u8])> {
    let (n, rest) = b.get(33..)?.split_first_chunk::<4>()?;
    Some((crate::hex(&b[1..33]), u32::from_be_bytes(*n), rest))
}

#[cfg(test)]
mod tests {
    struct Nobody;
    impl Files for Nobody {
        fn look(&self, _: &SharedFile) -> Look {
            Look::Lacking
        }
        fn take(&self, _: &SharedFile, _: &Path) -> Put {
            Put::Done
        }
    }

    #[test]
    fn what_made_room_isnt_offered() {
        let d = std::env::temp_dir().join(format!("pogue-arcade-keep-{}", std::process::id()));
        let k = Keep::open(Keeping { dir: d.clone(), with: Arc::new(Nobody) }).unwrap();
        let sha = "a".repeat(64);
        let data = vec![1u8; CHUNK as usize + 1];
        std::fs::write(k.at(&sha, ".seed"), &data).unwrap();
        let sums = data.chunks(CHUNK as usize).map(digest).collect();
        lock(&k.held).seeds.insert(sha.clone(), Seed { size: data.len() as u64, sums });
        assert!(k.piece(&sha, 0).is_some() && k.bits(&sha).is_some());
        k.make_room(1);
        assert!(k.piece(&sha, 0).is_none() && k.bits(&sha).is_none() && k.holds().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    use super::*;

    /// Has a file once it was taken, and the list changes just then.
    struct Slow {
        keep: Mutex<Option<std::sync::Weak<Keep>>>,
        /// The next list; without one the desk is forgotten.
        next: Mutex<Option<FileList>>,
        has: std::sync::atomic::AtomicBool,
    }
    impl Files for Slow {
        fn look(&self, _: &SharedFile) -> Look {
            if self.has.load(std::sync::atomic::Ordering::SeqCst) { Look::Here } else { Look::Lacking }
        }
        fn take(&self, _: &SharedFile, whole: &Path) -> Put {
            assert!(whole.exists());
            let k = lock(&self.keep).as_ref().unwrap().upgrade().unwrap();
            match lock(&self.next).take() {
                Some(l) => k.plan(&[1; 32], l, 2, 2).unwrap(),
                None => k.forget(&[1; 32]),
            }
            // as when the list changed just before the file got its name
            std::fs::write(whole, b"whole").unwrap();
            self.has.store(true, std::sync::atomic::Ordering::SeqCst);
            Put::Done
        }
    }

    #[test]
    fn nothing_is_left_when_the_list_changes() {
        let data = vec![7u8; CHUNK as usize + 1];
        let sha = crate::hex(&digest(&data));
        let list = |id: &str, some: bool| {
            let f = SharedFile { sha256: sha.clone(), size: data.len() as u64, name: "made up/a.bin".into(), version: String::new(), kind: FileKind::Published };
            FileList { id: id.into(), files: if some { vec![f] } else { vec![] }, from: 0, of: some as u32, at: Default::default() }
        };
        // the next list has it too, has it no more, or there is none
        for (case, next) in [Some(list("two", true)), Some(list("two", false)), None].into_iter().enumerate() {
            let d = std::env::temp_dir().join(format!("pogue-arcade-keep-{}-{case}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            let slow = Arc::new(Slow { keep: Mutex::default(), next: Mutex::new(next), has: Default::default() });
            let k = Arc::new(Keep::open(Keeping { dir: d.clone(), with: slow.clone() }).unwrap());
            *lock(&slow.keep) = Some(Arc::downgrade(&k));
            k.plan(&[1; 32], list("one", true), 1, 1).unwrap();
            k.work(|| false);
            let sums: Vec<[u8; 32]> = data.chunks(CHUNK as usize).map(digest).collect();
            lock(&k.held).open.get_mut(&sha).unwrap().sums = sums.clone();
            let mut kept = sums.concat();
            kept.extend(digest(&kept));
            std::fs::write(k.at(&sha, ".sums"), kept).unwrap();
            for (n, c) in data.chunks(CHUNK as usize).enumerate() {
                k.write(&mut lock(&k.held), &sha, n as u32, c).unwrap();
            }
            for _ in 0..3 {
                k.work(|| false);
            }
            let left: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|f| f.file_name()).collect();
            assert!(slow.has.load(std::sync::atomic::Ordering::SeqCst) && left.is_empty(), "{case}: {left:?}");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// Keeps what it was given, and says "later" the first so many times.
    #[derive(Default)]
    struct Reads {
        later: std::sync::atomic::AtomicU32,
        got: Mutex<Vec<Vec<u8>>>,
    }
    impl Files for Reads {
        fn look(&self, _: &SharedFile) -> Look {
            Look::Lacking
        }
        fn take(&self, _: &SharedFile, path: &Path) -> Put {
            lock(&self.got).push(std::fs::read(path).unwrap());
            if self.later.fetch_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() { Put::Later } else { Put::Done }
        }
    }
    fn small(case: &str, later: u32) -> (PathBuf, Arc<Reads>, Keep, Vec<u8>, String) {
        let d = std::env::temp_dir().join(format!("pogue-arcade-keep-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let with = Arc::new(Reads { later: later.into(), ..Reads::default() });
        let k = Keep::open(Keeping { dir: d.clone(), with: with.clone() }).unwrap();
        let data = vec![9u8; 1000];
        let sha = crate::hex(&digest(&data));
        (d, with, k, data, sha)
    }
    fn one(sha: &str, size: u64) -> FileList {
        let f = SharedFile { sha256: sha.into(), size, name: "made up/a.bin".into(), version: String::new(), kind: FileKind::Published };
        FileList { id: "one".into(), files: vec![f], from: 0, of: 1, at: Default::default() }
    }
    fn comes(k: &Keep, data: &[u8]) {
        let m = [&[FILE][..], &digest(data), &0u32.to_be_bytes(), &0u32.to_be_bytes(), data].concat();
        assert_eq!(k.chunk(&[1; 32], &m), Took { have: data.len() as u64, why: None });
    }

    /// A file by its name that was here before, with something else in it, isn't what the program is given.
    #[test]
    fn what_came_is_what_is_given() {
        let (d, with, k, data, sha) = small("stale", 0);
        std::fs::write(k.at(&sha, ""), vec![0u8; data.len()]).unwrap();
        // asked for, so that it isn't looked at first
        assert!(k.ask(&sha));
        k.plan(&[1; 32], one(&sha, data.len() as u64), 1, 1).unwrap();
        k.work(|| false);
        comes(&k, &data);
        k.work(|| false);
        assert_eq!(*lock(&with.got), [data]);
        assert_eq!(k.asked(&sha), Asked::Done);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// One that waits for the program isn't read again while it is as it was, and is when it isn't.
    #[test]
    fn what_changed_while_it_waited_is_compared_again() {
        let (d, with, k, data, sha) = small("later", 2);
        k.plan(&[1; 32], one(&sha, data.len() as u64), 1, 1).unwrap();
        k.work(|| false);
        comes(&k, &data);
        k.work(|| false);
        assert!(lock(&k.held).compared.contains_key(&sha));
        lock(&k.held).later.clear();
        k.work(|| false);
        assert_eq!(lock(&with.got).len(), 2);
        std::fs::write(k.at(&sha, ""), vec![0u8; data.len()]).unwrap();
        lock(&k.held).later.clear();
        k.work(|| false);
        assert_eq!(*lock(&with.got), [data.clone(), data]);
        assert!(matches!(k.asked(&sha), Asked::No | Asked::Coming { have: 0, .. }));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A list that names the same file again with another size.
    #[test]
    fn another_size_by_the_same_name() {
        let (d, _, k, _, sha) = small("sizes", 0);
        k.plan(&[1; 32], one(&sha, 2 * CHUNK), 1, 1).unwrap();
        k.work(|| false);
        lock(&k.held).open.get_mut(&sha).unwrap().sums = vec![[0; 32]; 2];
        k.heard_of(&[2; 32], Some([(sha.clone(), vec![true, true])].into()));
        assert_eq!(lock(&k.held).around[&sha].len(), 2);
        k.plan(&[1; 32], FileList { id: "two".into(), ..one(&sha, 3 * CHUNK) }, 2, 2).unwrap();
        lock(&k.held).around.insert(sha.clone(), vec![1, 1]);
        k.work(|| false);
        assert_eq!(k.status().needs.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_a_log_says() {
        let f = |kind| SharedFile { sha256: String::new(), size: 1, name: "made up/secret.bin".into(), version: String::new(), kind };
        assert_eq!(logged(&f(FileKind::Published)), "made up/secret.bin");
        assert_eq!(logged(&f(FileKind::Own)), "a file of the owner's for made up");
    }
}
