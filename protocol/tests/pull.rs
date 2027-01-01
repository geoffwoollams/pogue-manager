//! What a desk fetches from a station, over the real connection.
mod left;
use pogue_arcade_protocol::files::Put;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::pull::*;
use pogue_arcade_protocol::station::*;
use pogue_arcade_protocol::update::sha256;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Pogue {
    dir: PathBuf,
    list: Mutex<Vec<Given>>,
    listed: AtomicU32,
    packed: AtomicU32,
    /// Packing goes on until this is set.
    slow: AtomicBool,
    fails: AtomicBool,
    /// The list takes until it is to stop.
    long: AtomicBool,
    given_up: AtomicU32,
    busy: AtomicBool,
}
impl Gives for Pogue {
    fn list(&self, stop: &dyn Fn() -> bool) -> Option<Vec<Given>> {
        self.listed.fetch_add(1, SeqCst);
        while self.long.load(SeqCst) {
            if stop() {
                self.given_up.fetch_add(1, SeqCst);
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Some(self.list.lock().unwrap().clone())
    }
    fn busy(&self) -> bool {
        self.busy.load(SeqCst)
    }
    fn make(&self, name: &str, to: &Path, progress: &dyn Fn(u8), stop: &dyn Fn() -> bool) -> Result<(), Why> {
        progress(40);
        while self.slow.load(SeqCst) {
            if stop() {
                return Err(Why::NotInstalled);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if self.fails.load(SeqCst) {
            return Err(Why::NotInstalled);
        }
        self.packed.fetch_add(1, SeqCst);
        std::fs::copy(self.dir.join(name), to).map(|_| ()).map_err(|_| Why::Disk)
    }
}

#[derive(Default)]
struct Desk {
    dir: PathBuf,
    got: Mutex<Vec<(String, String)>>,
    has: Mutex<HashSet<String>>,
}
impl Fetches for Desk {
    fn here(&self, g: &Give) -> bool {
        self.has.lock().unwrap().contains(&g.sha256)
    }
    fn take(&self, g: &Give, path: &Path) -> Put {
        assert_eq!(sha256(path).unwrap(), (g.sha256.clone(), g.size));
        std::fs::rename(path, self.dir.join(&g.sha256)).unwrap();
        self.has.lock().unwrap().insert(g.sha256.clone());
        self.got.lock().unwrap().push((g.name.clone(), g.sha256.clone()));
        Put::Done
    }
}

struct Screen;
impl Station for Screen {
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {}
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Bench {
    c: Option<Console>,
    d: Arc<Desk>,
    p: Arc<Pogue>,
    s: Option<Arcade>,
    port: u16,
    dir: Dir,
}
impl Bench {
    fn new(gives: bool) -> Bench {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = left::temp("pogue-arcade-pull-").join(format!("pogue-arcade-pull-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
        let _ = std::fs::remove_dir_all(&d);
        let dir = Dir(d);
        for x in ["has", "got"] {
            std::fs::create_dir_all(dir.0.join(x)).unwrap();
        }
        let p = Arc::new(Pogue { dir: dir.0.join("has"), list: Mutex::default(), listed: AtomicU32::new(0), packed: AtomicU32::new(0), slow: AtomicBool::new(false), fails: AtomicBool::new(false), long: AtomicBool::new(false), given_up: AtomicU32::new(0), busy: AtomicBool::new(false) });
        let d = Arc::new(Desk { dir: dir.0.join("got"), ..Desk::default() });
        let mut b = Bench { c: None, d, p, s: None, port: 0, dir };
        b.desk();
        b.start(gives);
        let Pairing::Code { code, .. } = b.s().start_pairing() else { panic!() };
        b.c().pair(&format!("127.0.0.1:{}", b.port), &code).unwrap();
        until("connected", || b.v().link == Link::Connected && b.v().status.is_some());
        b
    }
    fn desk(&mut self) {
        self.c = None;
        let c = Console::open(&self.dir.0.join("desk"), "desk", Arc::new(|| {})).unwrap();
        c.takes(&self.dir.0.join("pull"), self.d.clone()).unwrap();
        self.c = Some(c);
    }
    fn start(&mut self, gives: bool) {
        self.s = None;
        let o = Options {
            port: self.port, announce: false,
            gives: gives.then(|| Giving { dir: self.dir.0.join("gives"), with: self.p.clone() }),
            ..Options::new(self.dir.0.join("station"), "PC 1", "1")
        };
        let s = Arcade::start(o, Arc::new(Screen)).unwrap();
        self.port = s.port();
        self.s = Some(s);
    }
    fn c(&self) -> &Console {
        self.c.as_ref().unwrap()
    }
    fn s(&self) -> &Arcade {
        self.s.as_ref().unwrap()
    }
    fn v(&self) -> View {
        self.c().stations().remove(0)
    }
    fn has(&self, kind: GiveKind, name: &str, size: usize) -> Give {
        let path = self.p.dir.join(name.replace('/', "-"));
        let seed = name.bytes().map(usize::from).sum::<usize>();
        std::fs::write(&path, (0..size).map(|i| (i / 7 + i / 100_009 + seed) as u8).collect::<Vec<_>>()).unwrap();
        let game = kind == GiveKind::Game;
        let sha = if game { String::new() } else { sha256(&path).unwrap().0 };
        let give = Give { kind, name: name.into(), version: "1".into(), title: format!("The {name}"), size: size as u64, sha256: sha, ..Give::default() };
        self.p.list.lock().unwrap().push(Given { give: give.clone(), path: (!game).then_some(path) });
        give
    }
    fn list(&self) -> Vec<Give> {
        self.c().ask_gives(&self.v().key);
        until("a list", || matches!(self.c().given_by(&self.v().key), Some(Listing::There(_))));
        let Some(Listing::There(l)) = self.c().given_by(&self.v().key) else { panic!() };
        l.to_vec()
    }
    fn pull(&self, all: Vec<Give>) {
        assert!(self.c().pull(&self.v().key, all));
    }
    fn doing(&self) -> Doing {
        self.c().pulling().unwrap().doing
    }
    fn done(&self) -> Pulling {
        until("fetched", || self.doing() == Doing::Done);
        self.c().pulling().unwrap()
    }
    fn got(&self) -> Vec<String> {
        self.d.got.lock().unwrap().iter().map(|g| g.0.clone()).collect()
    }
    fn left(&self, of: &str) -> usize {
        std::fs::read_dir(self.dir.0.join(of)).map_or(0, |d| d.count())
    }
    fn plays(&self, on: bool) {
        let v = self.v();
        if on {
            self.c().give(&v.key, Some(""), Command::NewSession { secs: 3600 });
        } else {
            self.c().give(&v.key, None, Command::EndSession);
        }
        until("the state", || (self.v().status.unwrap().state == State::Playing) == on);
    }
}

#[test]
fn all_of_it() {
    let b = Bench::new(true);
    let small = b.has(GiveKind::File, "ps2/runtime", 1000);
    let large = b.has(GiveKind::File, "android/system", 9 << 20);
    let own = b.has(GiveKind::Own, "ps2/one", 70_000);
    let game = b.has(GiveKind::Game, "a-game", 5 << 20);
    // what isn't kept as it came is only shown
    b.p.list.lock().unwrap().push(Given { give: Give { kind: GiveKind::File, name: "electron".into(), size: 10, ..Give::default() }, path: None });
    let l = b.list();
    assert_eq!(l[..4], [small, large, own, game]);
    assert_eq!(l.len(), 5);
    b.pull(l);
    let p = b.done();
    assert_eq!((p.done, p.of, p.failed.len(), p.have), (4, 4, 0, p.size));
    let mut got = b.got();
    assert_eq!(got.pop().unwrap(), "a-game");
    got.sort();
    assert_eq!(got, ["android/system", "ps2/one", "ps2/runtime"]);
    until("the packed game is gone", || b.left("gives") == 0);
    assert!(!b.dir.0.join("pull/coming").read_dir().unwrap().any(|f| f.unwrap().file_name().to_string_lossy().ends_with(".part")));
    // once more: only what isn't here comes
    b.c().stop_pull();
    let l = b.list();
    b.pull(l.into_iter().filter(|g| g.kind != GiveKind::Game).collect());
    assert_eq!(b.done().failed.len(), 0);
    assert_eq!(b.got().len(), 4);
}

#[test]
fn nothing_happens_by_itself() {
    let b = Bench::new(true);
    b.has(GiveKind::File, "ps2/runtime", 1000);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(b.p.listed.load(SeqCst), 0);
    assert!(b.c().pulling().is_none() && b.got().is_empty());
}

#[test]
fn not_while_somebody_plays() {
    let b = Bench::new(true);
    b.has(GiveKind::File, "large", 30 << 20);
    b.has(GiveKind::Game, "a-game", 1000);
    let l = b.list();
    b.plays(true);
    let packed = b.p.packed.load(SeqCst);
    b.pull(l.clone());
    until("it waits", || b.doing() == Doing::Quiet);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!((b.c().pulling().unwrap().have, b.p.packed.load(SeqCst)), (0, packed));
    // a list isn't made either
    b.c().ask_gives(&b.v().key);
    until("it says so", || b.c().given_by(&b.v().key) == Some(Listing::Quiet));
    b.plays(false);
    assert_eq!(b.done().failed.len(), 0);
    assert_eq!(b.got(), ["large", "a-game"]);
}

#[test]
fn a_session_ends_the_packing() {
    let b = Bench::new(true);
    b.has(GiveKind::Game, "a-game", 1000);
    let l = b.list();
    b.p.slow.store(true, SeqCst);
    b.pull(l);
    until("it packs", || b.doing() == Doing::Packing(40));
    b.plays(true);
    until("it waits", || b.doing() == Doing::Quiet);
    until("nothing is left of it", || b.left("gives") == 0);
    b.p.slow.store(false, SeqCst);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(b.p.packed.load(SeqCst), 0);
    b.plays(false);
    assert_eq!(b.done().failed.len(), 0);
}

#[test]
fn both_are_started_again() {
    let mut b = Bench::new(true);
    b.has(GiveKind::File, "large", 200 << 20);
    b.has(GiveKind::Game, "a-game", 200 << 20);
    let l = b.list();
    b.pull(l);
    until("some is there", || b.c().pulling().unwrap().have > 20 << 20);
    b.s = None;
    until("it is away", || b.doing() == Doing::Away);
    let had = b.c().pulling().unwrap().have;
    b.start(true);
    until("it goes on", || b.c().pulling().unwrap().have > had);
    b.desk();
    until("it goes on after that too", || b.c().pulling().unwrap().have > had);
    until("the game comes", || b.c().pulling().unwrap().have > 210 << 20);
    b.desk();
    b.start(true);
    assert_eq!(b.done().failed.len(), 0);
    assert_eq!(b.got(), ["large", "a-game"]);
    assert_eq!(b.p.packed.load(SeqCst), 1);
}

/// What has come of a game stays when the station is away for a moment, or the desk is started again: also when files were fetched
/// before it, whose list isn't given a second time.
#[test]
fn a_game_goes_on_where_it_was() {
    let mut b = Bench::new(true);
    b.has(GiveKind::File, "small", 1000);
    b.has(GiveKind::Game, "a-game", 120 << 20);
    let l = b.list();
    b.pull(l);
    // the pieces of the game that are noted as here
    let pieces = |b: &Bench| {
        let noted = b.dir.0.join("pull/coming").read_dir().unwrap().flatten().find(|f| f.file_name().to_string_lossy().ends_with(".have"));
        noted.and_then(|f| std::fs::read(f.path()).ok()).map_or(0, |h| h.iter().filter(|x| **x == 1).count())
    };
    until("some of the game is there", || b.c().pulling().unwrap().have > 40 << 20);
    b.s = None;
    until("it is away", || b.doing() == Doing::Away);
    let n = pieces(&b);
    assert!(n >= 9, "{n}");
    b.start(true);
    until("it goes on", || {
        let p = pieces(&b);
        assert!(p >= n, "it began anew: {p} of {n}");
        p > n
    });
    let n = pieces(&b);
    b.desk();
    until("it goes on after that too", || {
        let p = pieces(&b);
        assert!(p >= n, "it began anew: {p} of {n}");
        p > n
    });
    assert_eq!(b.done().failed.len(), 0);
    assert_eq!(b.got(), ["small", "a-game"]);
    assert_eq!(b.p.packed.load(SeqCst), 1);
}

#[test]
fn stopped_by_the_owner() {
    let b = Bench::new(true);
    b.has(GiveKind::File, "large", 200 << 20);
    let l = b.list();
    b.pull(l.clone());
    assert!(!b.c().pull(&b.v().key, l));
    until("some is there", || b.c().pulling().unwrap().have > 0);
    b.c().stop_pull();
    assert!(b.c().pulling().is_none());
    until("nothing is left of it", || b.left("pull/coming") == 0);
    assert!(b.got().is_empty() && !b.dir.0.join("pull/pull.json").exists());
}

/// A game that is stopped on its way isn't kept at the station, and another can be taken at once.
#[test]
fn a_game_is_stopped_and_another_taken() {
    let mut b = Bench::new(true);
    let large = b.has(GiveKind::Game, "large", 200 << 20);
    let small = b.has(GiveKind::Game, "small", 1000);
    let other = b.has(GiveKind::Game, "other", 2000);
    b.list();
    b.pull(vec![large.clone()]);
    until("some is there", || b.c().pulling().unwrap().have > 0);
    b.c().stop_pull();
    until("the station lets go of it", || b.left("gives") == 0);
    b.pull(vec![small]);
    assert!(b.done().failed.is_empty());
    assert_eq!(b.got(), ["small"]);
    b.c().stop_pull();
    // stopped while the station can't be reached: it still has the one before
    b.pull(vec![large]);
    until("some is there", || b.c().pulling().unwrap().have > 0);
    b.s = None;
    until("away", || b.doing() == Doing::Away);
    b.c().stop_pull();
    b.start(true);
    until("connected", || b.v().link == Link::Connected);
    b.pull(vec![other]);
    assert!(b.done().failed.is_empty());
    assert_eq!(b.got(), ["small", "other"]);
    until("nothing stays there", || b.left("gives") == 0);
}

/// The owner is at the station, without a session: no game is packed, and one that is being packed is begun again.
#[test]
fn not_while_the_station_is_used() {
    let b = Bench::new(true);
    b.has(GiveKind::Game, "a-game", 1000);
    let l = b.list();
    b.p.busy.store(true, SeqCst);
    b.pull(l);
    until("it waits", || b.doing() == Doing::Quiet);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(b.p.packed.load(SeqCst), 0);
    b.p.slow.store(true, SeqCst);
    b.p.busy.store(false, SeqCst);
    until("it is packed", || matches!(b.doing(), Doing::Packing(40)));
    b.p.busy.store(true, SeqCst);
    until("it waits again", || b.doing() == Doing::Quiet);
    b.p.slow.store(false, SeqCst);
    b.p.busy.store(false, SeqCst);
    assert!(b.done().failed.is_empty());
    assert_eq!((b.got(), b.p.packed.load(SeqCst)), (vec!["a-game".to_string()], 1));
}

/// A session that begins isn't kept waiting by a long look at what is there.
#[test]
fn a_session_ends_the_look() {
    let b = Bench::new(true);
    b.has(GiveKind::File, "one", 1000);
    b.p.long.store(true, SeqCst);
    b.c().ask_gives(&b.v().key);
    until("it looks", || b.p.listed.load(SeqCst) > 0);
    b.plays(true);
    until("given up", || b.p.given_up.load(SeqCst) == 1);
    b.p.long.store(false, SeqCst);
    b.plays(false);
    until("a list", || matches!(b.c().given_by(&b.v().key), Some(Listing::There(_))));
}

/// A station that packs far more than it said fills no disk at the desk.
#[test]
fn a_game_far_larger_than_it_said() {
    let b = Bench::new(true);
    b.has(GiveKind::Game, "a-game", 70 << 20);
    b.p.list.lock().unwrap()[0].give.size = 1000;
    let l = b.list();
    b.pull(l);
    let f = b.done().failed;
    assert_eq!(f.iter().map(|f| f.1.clone()).collect::<Vec<_>>(), [Why::TooLarge]);
    assert!(b.got().is_empty());
    until("nothing stays there", || b.left("gives") == 0);
}

#[test]
fn what_goes_wrong_is_told() {
    let b = Bench::new(true);
    let gone = b.has(GiveKind::File, "lost", 1000);
    let changed = b.has(GiveKind::File, "changed", 5 << 20);
    b.has(GiveKind::File, "good", 1000);
    b.has(GiveKind::Game, "a-game", 1000);
    let l = b.list();
    std::fs::remove_file(b.p.dir.join("lost")).unwrap();
    // of the same size, so that only the checksum tells
    std::fs::write(b.p.dir.join("changed"), vec![7; 5 << 20]).unwrap();
    b.p.fails.store(true, SeqCst);
    b.pull(l);
    let mut f = b.done().failed;
    f.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    assert_eq!(f.iter().map(|f| f.0.name.as_str()).collect::<Vec<_>>(), ["a-game", "changed", "lost"]);
    assert_eq!((f[1].0.sha256.clone(), f[2].0.sha256.clone()), (changed.sha256, gone.sha256));
    assert_eq!(b.got(), ["good"]);
}

/// What a station that was tampered with may put on its list: nothing of it gets further than the list.
#[test]
fn a_false_list() {
    let b = Bench::new(true);
    let good = b.has(GiveKind::File, "good", 1000);
    let bad = |f: &dyn Fn(&mut Give)| { let mut g = good.clone(); f(&mut g); Given { give: g, path: None } };
    b.p.list.lock().unwrap().extend([
        bad(&|g| g.name = "../../bin/pogue".into()), bad(&|g| g.name = "/etc/passwd".into()), bad(&|g| g.name = "a\\b".into()), bad(&|g| g.name = String::new()),
        bad(&|g| g.sha256 = "../x".into()), bad(&|g| g.sha256 = "A".repeat(64)), bad(&|g| (g.sha256, g.size) = ("a".repeat(64), 0)), bad(&|g| (g.sha256, g.size) = ("a".repeat(64), u64::MAX)),
        bad(&|g| g.kind = GiveKind::Unknown), bad(&|g| (g.kind, g.sha256, g.name) = (GiveKind::Game, String::new(), "a\u{202e}b".into())),
        // twice the same
        bad(&|g| g.name = "good/again".into()),
    ]);
    assert_eq!(b.list(), std::slice::from_ref(&good));
    let mut wild = good.clone();
    wild.name = "../../bin/pogue".into();
    assert!(!b.c().pull(&b.v().key, vec![wild]));
}

/// A file outside the list, a link in its place, and a file that isn't one.
#[test]
fn only_what_is_listed_is_read() {
    let b = Bench::new(true);
    let secret = b.dir.0.join("secret");
    std::fs::write(&secret, [5; 1000]).unwrap();
    let (sha, size) = sha256(&secret).unwrap();
    let g = Give { kind: GiveKind::File, name: "x".into(), sha256: sha, size, ..Give::default() };
    b.has(GiveKind::File, "other", 10);
    b.list();
    b.pull(vec![g.clone()]);
    assert_eq!(b.done().failed, [(g.clone(), Why::Gone)]);
    b.c().stop_pull();
    let link = b.p.dir.join("link");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    b.p.list.lock().unwrap().push(Given { give: g.clone(), path: Some(link) });
    b.list();
    b.pull(vec![g.clone()]);
    assert_eq!(b.done().failed, [(g, Why::Gone)]);
    assert!(b.got().is_empty());
}

#[test]
fn an_older_station() {
    let b = Bench::new(false);
    assert!(!b.v().gives());
    b.c().ask_gives(&b.v().key);
    until("it says so", || b.c().given_by(&b.v().key) == Some(Listing::Away));
    let b = Bench::new(true);
    assert!(b.v().gives());
}
