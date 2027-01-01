//! The station's side: what it was lent, what its own games made, and what it tells its desk of both.
use super::*;
use crate::keys::Public;
use crate::lock;
use crate::message::{ShaderPage, Shaders, ShadersStatus, NOT_NOW, NOT_THERE, PIECE_SIZE, SHADERS, SHADERS_HEAD};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What decides on which computers the same shaders can be used, as the program at the station finds it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Kind {
    /// The same on every computer that can use the same ones, and on no other.
    pub id: String,
    /// For the owner to read.
    pub card: String,
    pub driver: String,
}

/// A game of the station, and what fits it there now.
#[derive(Clone, Debug, PartialEq)]
pub struct Fitting {
    pub game: String,
    pub title: String,
    pub fits: String,
    /// The station makes it before anybody plays, whichever graphics card it has.
    pub ahead: bool,
}

/// What the program at a station says for this. Called from one thread, one after another.
pub trait Cards: Send + Sync + 'static {
    /// None: that can't be said now, and nothing is thrown away or given.
    fn kind(&self) -> Option<Kind>;
    /// Every game that could be lent something. None: it can't be said now.
    fn games(&self, kind: &Kind) -> Option<Vec<Fitting>>;
    /// What is made ahead at another station and comes from this desk later: all of it, whenever that says so.
    fn coming(&self, _desk: &str, _fits: Vec<String>) {}
    /// What was lent for these isn't to be used any more, wherever it was put.
    fn anew(&self, _fits: &[String]) {}
}

pub struct Shading {
    /// A folder of its own.
    pub dir: PathBuf,
    pub with: Arc<dyn Cards>,
}

/// After so many that a game didn't get on with, it is lent none until something changes there.
const MOST_BAD: usize = 2;
/// So many are said to be coming at a time.
pub(super) const MOST_COMING: usize = 200;
/// Nothing is put here when the disk is as full as this.
const SPARE: u64 = 4 << 30;

/// What there is at a station, on its disk. More than one process may use it at the same time.
pub struct Shades {
    dir: PathBuf,
    lent: Folder,
    made: Folder,
    bad: Folder,
}

impl Shades {
    pub fn open(dir: &Path) -> std::result::Result<Shades, String> {
        store::folder(dir)?;
        let folder = |n: &str| Folder::open(dir.join(n));
        Ok(Shades { lent: folder("lent")?, made: folder("made")?, bad: folder("bad")?, dir: dir.into() })
    }

    /// Whether something that was made here is kept for the desk.
    pub fn has_made(&self, fits: &str) -> bool {
        self.made.get(fits).is_some()
    }
    /// The checksum of what is lent for this.
    pub fn has(&self, fits: &str) -> Option<String> {
        self.lent.get(fits).map(|x| x.0)
    }
    /// What is lent for this, all of it compared with its checksum. A damaged one is gone after this.
    pub fn lent(&self, fits: &str) -> Option<(Pack, String)> {
        let sha = self.has(fits)?;
        let path = self.lent.path(fits, &sha);
        match Pack::open_as(&path, &sha) {
            Ok(p) if p.fits == fits => Some((p, sha)),
            // taken away or replaced meanwhile
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            r => {
                crate::log(format_args!("shaders that were lent are thrown away: {}", r.err().map_or("they are for something else".into(), |e| e.to_string())));
                let _ = std::fs::remove_file(path);
                None
            }
        }
    }
    /// Takes what came from the desk.
    pub fn take(&self, fits: &str, sha256: &str, path: &Path) -> std::result::Result<(), String> {
        if self.is_bad(fits, sha256) {
            return Err("a game didn't get on with it here".into());
        }
        let p = Pack::open_as(path, sha256).map_err(|e| e.to_string())?;
        if p.fits != fits {
            return Err("it is for something else".into());
        }
        self.lent.put(path, fits, sha256).map_err(|e| e.to_string())
    }

    fn bads(&self, fits: &str) -> Vec<String> {
        let mut all: Vec<String> = std::fs::read_dir(&self.bad.0).into_iter().flatten().flatten()
            .filter_map(|f| f.file_name().to_str()?.strip_prefix(fits)?.strip_prefix('.').map(String::from)).filter(|s| crate::files::is_sha(s)).collect();
        all.sort();
        all
    }
    /// The same for all at once, by what they were for.
    fn all_bads(&self) -> BTreeMap<String, Vec<String>> {
        let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for f in std::fs::read_dir(&self.bad.0).into_iter().flatten().flatten() {
            if let Some((fits, sha)) = f.file_name().to_str().and_then(|n| n.split_once('.')).filter(|x| crate::files::is_sha(x.1)) {
                all.entry(fits.into()).or_default().push(sha.into());
            }
        }
        all.values_mut().for_each(|b| b.sort());
        all
    }
    /// Whether this one isn't to be lent here any more.
    pub fn is_bad(&self, fits: &str, sha256: &str) -> bool {
        let b = self.bads(fits);
        b.len() >= MOST_BAD || b.iter().any(|s| s == sha256)
    }
    /// The game that was lent this came to a bad end. It may not be to blame, but the game is started without it from now on.
    pub fn set_aside(&self, fits: &str, sha256: &str) {
        if !crate::files::is_sha(fits) || !crate::files::is_sha(sha256) {
            return;
        }
        if let Err(e) = std::fs::write(self.bad.path(fits, sha256), "") {
            crate::log(format_args!("shaders that a game didn't get on with can't be noted: {e}"));
        }
        self.lent.remove(fits, None);
        self.made.remove(fits, None);
    }

    /// Whether a desk wants what the games here make.
    pub fn collects(&self) -> bool {
        store::read_json::<Names>(&self.to_file()).ok().flatten().is_some_and(|t| !t.is_empty())
    }
    fn to_file(&self) -> PathBuf {
        self.dir.join("collect.json")
    }
    fn collect_for(&self, change: impl FnOnce(&mut Names)) {
        let old: Names = store::read_json(&self.to_file()).ok().flatten().unwrap_or_default();
        let mut new = old.clone();
        change(&mut new);
        if new != old {
            store::write_json(&self.to_file(), &new).unwrap_or_else(crate::log);
        }
        if new.is_empty() {
            self.made.only(&|_| false);
        }
    }

    /// Keeps what a game made, together with what it made before and what it was lent.
    pub fn keep(&self, fits: &str, files: &[(String, PathBuf)]) -> std::result::Result<(), String> {
        if !crate::files::is_sha(fits) || !self.bads(fits).is_empty() || crate::update::free(&self.dir) < SPARE {
            return Ok(());
        }
        let mine = self.made.get(fits).and_then(|(sha, _)| Pack::open_as(&self.made.path(fits, &sha), &sha).ok()).filter(|p| p.fits == fits);
        let lent = self.lent(fits).map(|x| x.0);
        let packs: Vec<&Pack> = mine.iter().chain(&lent).collect();
        let new = self.made.new_file();
        let Some(w) = write(&new, fits, &packs, files).map_err(|e| e.to_string())? else { return Ok(()) };
        self.made.put(&new, fits, &w.sha256).map_err(|e| {
            let _ = std::fs::remove_file(&new);
            e.to_string()
        })
    }
}

#[derive(Default)]
struct Seen {
    kind: Option<Kind>,
    games: Vec<Fitting>,
    looked: Option<Instant>,
    list: Vec<Shaders>,
    rev: u32,
}

/// The station's half of what the desk and it say to each other about this.
pub(crate) struct Lender {
    pub shades: Shades,
    with: Arc<dyn Cards>,
    seen: Mutex<Seen>,
}

/// So often it is looked whether something changed, and how the computer and its games are.
const LOOK: Duration = Duration::from_secs(2);
const LOOK_AT_GAMES: Duration = Duration::from_secs(30);

impl Lender {
    pub fn open(s: Shading) -> std::result::Result<Lender, String> {
        Ok(Lender { shades: Shades::open(&s.dir)?, with: s.with, seen: Mutex::default() })
    }

    pub fn status(&self) -> ShadersStatus {
        let s = lock(&self.seen);
        let k = s.kind.clone().unwrap_or_default();
        ShadersStatus { version: crate::SHADERS, rev: s.rev, kind: k.id, card: k.card, driver: k.driver }
    }

    /// The games, or what they run on, may be others now.
    pub fn look_again(&self) {
        lock(&self.seen).looked = None;
    }

    /// Called again and again, but not while somebody plays.
    pub fn work(&self, is_owner: &dyn Fn(&str) -> bool) -> Duration {
        let due = lock(&self.seen).looked.is_none_or(|t| t.elapsed() > LOOK_AT_GAMES);
        if due {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.with.kind().and_then(|k| Some((self.with.games(&k)?, k))))).ok().flatten();
            self.shades.collect_for(|t| t.retain(|k| is_owner(k)));
            let mut s = lock(&self.seen);
            s.looked = Some(Instant::now());
            // what can't be said now is as it was, and what was never said is no reason to throw anything away
            let Some((games, kind)) = r else { return LOOK };
            (s.games, s.kind) = (games, Some(kind));
            let fit: HashSet<String> = s.games.iter().map(|g| g.fits.clone()).collect();
            drop(s);
            for f in [&self.shades.lent, &self.shades.made, &self.shades.bad] {
                f.only(&|x| fit.contains(x));
            }
        }
        let (made, lent, bad) = (self.shades.made.all(), self.shades.lent.all(), self.shades.all_bads());
        let mut s = lock(&self.seen);
        let Some(kind) = &s.kind else { return LOOK };
        let mut had = HashSet::new();
        let list: Vec<Shaders> = s.games.iter().filter(|g| crate::files::is_sha(&g.fits) && had.insert(&g.fits)).map(|g| Shaders {
            game: crate::clean(&g.game, 200), title: crate::clean(&g.title, 120), fits: g.fits.clone(), ahead: g.ahead, made: made.get(&g.fits).cloned(),
            lent: lent.get(&g.fits).map(|x| x.0.clone()), bad: bad.get(&g.fits).cloned().unwrap_or_default(),
        }).collect();
        // the same after a restart when nothing changed
        let all = serde_json::to_vec(&(&list, &kind.id)).unwrap_or_default();
        s.rev = u32::from_be_bytes(Sha256::digest(&all)[..4].try_into().expect("four bytes")).max(1);
        s.list = list;
        LOOK
    }

    /// What fits here, from this number on. `collect`: whether this desk wants what the games make; `anew`: these are to begin again
    /// without what there is; `coming`: as `Cards::coming` has it.
    pub fn page(&self, by: &Public, from: u32, collect: bool, anew: &[String], coming: Vec<String>) -> ShaderPage {
        self.shades.collect_for(|t| {
            if collect { t.insert(crate::hex(by)) } else { t.remove(&crate::hex(by)) };
        });
        self.with.coming(&crate::hex(by), coming.into_iter().filter(|f| crate::files::is_sha(f)).take(MOST_COMING).collect());
        let anew: Vec<String> = anew.iter().filter(|f| crate::files::is_sha(f)).cloned().collect();
        for f in &anew {
            [&self.shades.lent, &self.shades.made, &self.shades.bad].iter().for_each(|x| x.remove(f, None));
        }
        if !anew.is_empty() {
            self.with.anew(&anew);
        }
        let s = lock(&self.seen);
        ShaderPage { rev: s.rev, from, of: s.list.len() as u32, list: crate::contents::page(s.list.iter().skip(from as usize).cloned()) }
    }

    /// Some of what the games here made, by its checksum.
    pub fn answer(&self, b: &[u8], quiet: bool) -> Vec<u8> {
        if quiet {
            return NOT_NOW.into();
        }
        if b.len() != SHADERS_HEAD {
            return NOT_THERE.into();
        }
        let sha = crate::hex(&b[1..33]);
        let at = u64::from_be_bytes(b[33..].try_into().expect("eight bytes"));
        let there = lock(&self.seen).list.iter().find_map(|x| x.made.as_ref().filter(|m| m.0 == sha).map(|m| (x.fits.clone(), m.1)));
        let Some((fits, size)) = there.filter(|x| at < x.1) else { return NOT_THERE.into() };
        // (a damaged one is made again, which the desk can't ask for)
        if at == 0 {
            if let Err(e) = Pack::open_as(&self.shades.made.path(&fits, &sha), &sha) {
                crate::log(format_args!("shaders that were made here are thrown away: {e}"));
                self.shades.made.remove(&fits, None);
                return NOT_THERE.into();
            }
        }
        let mut m = b.to_vec();
        m[0] = SHADERS;
        let n = m.len() + (size - at).min(PIECE_SIZE as u64) as usize;
        m.resize(n, 0);
        let read = File::open(self.shades.made.path(&fits, &sha)).and_then(|f| f.read_exact_at(&mut m[SHADERS_HEAD..], at));
        if read.is_ok() { m } else { NOT_THERE.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{dir, files, mesa};
    use super::*;

    struct Pretend(Mutex<(Option<Kind>, Vec<Fitting>)>, Mutex<Vec<String>>);
    impl Cards for Pretend {
        fn kind(&self) -> Option<Kind> {
            lock(&self.0).0.clone()
        }
        fn games(&self, _: &Kind) -> Option<Vec<Fitting>> {
            Some(lock(&self.0).1.clone())
        }
        fn anew(&self, fits: &[String]) {
            lock(&self.1).extend(fits.iter().cloned());
        }
    }

    #[test]
    fn lent_set_aside_and_thrown_away() {
        let d = dir("station");
        let game = |fits: &str| Fitting { game: "nds:1".into(), title: "A game".into(), fits: fits.into(), ahead: false };
        let kind = |id: &str| Some(Kind { id: id.into(), ..Kind::default() });
        let (f, g) = (fits(&["a"]), fits(&["b"]));
        let with = Arc::new(Pretend(Mutex::new((kind("a"), vec![game(&f)])), Mutex::default()));
        let l = Lender::open(Shading { dir: d.join("shades"), with: with.clone() }).unwrap();
        let again = || {
            lock(&l.seen).looked = None;
            l.work(&|_| true);
            lock(&l.seen).list.first().cloned()
        };
        let give = |n: u8, fits: &str| {
            let w = write(&d.join("in"), fits, &[], &files(&d, &[(&mesa(n), b"from the desk")])).unwrap().unwrap();
            (l.shades.take(fits, &w.sha256, &d.join("in")), w.sha256)
        };
        assert!(!l.shades.collects());
        assert_eq!(l.page(&[1; 32], 0, true, &[], vec![]).of, 0);
        assert!(l.shades.collects());
        assert!(give(1, &g).0.is_ok() && l.shades.take(&f, &"0".repeat(64), &d.join("in")).is_err());
        let (r, one) = give(1, &f);
        r.unwrap();
        // what fits nothing here goes, and nothing does while that isn't known
        lock(&with.0).0 = None;
        again();
        assert!(l.shades.has(&g).is_some());
        lock(&with.0).0 = kind("a");
        let said = again().unwrap();
        assert!(l.shades.has(&g).is_none() && said.lent.as_ref() == Some(&one) && said.made.is_none());
        // what the game makes is kept with what was lent, and goes to the desk in pieces
        l.shades.keep(&f, &files(&d, &[(&mesa(2), b"new")])).unwrap();
        let (sha, size) = again().unwrap().made.unwrap();
        let mut ask = vec![SHADERS];
        ask.extend((0..32).map(|i| u8::from_str_radix(&sha[2 * i..2 * i + 2], 16).unwrap()));
        ask.extend(0u64.to_be_bytes());
        assert_eq!(l.answer(&ask, true), NOT_NOW);
        assert_eq!(l.answer(&ask[..40], false), NOT_THERE);
        let b = l.answer(&ask, false);
        assert_eq!((b.len() - SHADERS_HEAD) as u64, size);
        std::fs::write(d.join("came"), &b[SHADERS_HEAD..]).unwrap();
        assert_eq!(Pack::open_as(&d.join("came"), &sha).unwrap().places().count(), 2);
        // a damaged one isn't given, and is made again
        let made = l.shades.made.path(&f, &sha);
        let mut b = std::fs::read(&made).unwrap();
        *b.last_mut().unwrap() ^= 1;
        std::fs::write(&made, b).unwrap();
        assert_eq!(l.answer(&ask, false), NOT_THERE);
        assert!(!l.shades.has_made(&f));
        l.shades.keep(&f, &files(&d, &[(&mesa(2), b"new")])).unwrap();
        assert!(l.shades.has_made(&f) && l.answer(&ask, false).starts_with(&[SHADERS]));
        // a damaged one is never lent
        std::fs::write(l.shades.lent.path(&f, &one), "junk").unwrap();
        assert!(l.shades.lent(&f).is_none() && l.shades.has(&f).is_none());
        // a game that came to a bad end is started without
        give(1, &f).0.unwrap();
        l.shades.set_aside(&f, &one);
        assert!(l.shades.has(&f).is_none() && give(1, &f).0.is_err());
        let (r, two) = give(3, &f);
        r.unwrap();
        l.shades.set_aside(&f, &two);
        assert!(give(4, &f).0.is_err());
        l.shades.keep(&f, &files(&d, &[(&mesa(2), b"new")])).unwrap();
        let said = again().unwrap();
        assert!(said.made.is_none() && said.bad.len() == 2);
        // told to begin anew, and another driver
        assert!(lock(&with.1).is_empty());
        l.page(&[1; 32], 0, true, &[f.clone(), "junk".into()], vec![]);
        assert_eq!(*lock(&with.1), [f.clone()]);
        give(4, &f).0.unwrap();
        *lock(&with.0) = (kind("b"), vec![game(&g)]);
        assert_eq!(again().unwrap().fits, g);
        assert!(l.shades.has(&f).is_none());
        // unpaired
        lock(&l.seen).looked = None;
        l.work(&|_| false);
        assert!(!l.shades.collects());
        let _ = std::fs::remove_dir_all(&d);
    }
}
