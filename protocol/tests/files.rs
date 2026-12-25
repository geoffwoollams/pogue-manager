//! The files that games run on, from the desk, over the real connection.
mod left;
use pogue_arcade_protocol::files::*;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::station::*;
use pogue_arcade_protocol::update::sha256;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Pogue {
    dir: PathBuf,
    /// The names of what it was given, in that order.
    took: Mutex<Vec<String>>,
    own: Mutex<Vec<OwnFile>>,
    later: AtomicBool,
    looked: AtomicU32,
}
impl Files for Pogue {
    fn look(&self, f: &SharedFile) -> Look {
        self.looked.fetch_add(1, SeqCst);
        if f.name.starts_with("arm") { Look::NoUse } else if self.dir.join(&f.sha256).exists() { Look::Here } else { Look::Lacking }
    }
    fn take(&self, f: &SharedFile, path: &Path) -> Put {
        assert_eq!(sha256(path).unwrap(), (f.sha256.clone(), f.size));
        if self.later.load(SeqCst) || f.name.starts_with("later") {
            return Put::Later;
        }
        if f.name.contains("unknown") {
            return Put::Wrong("nobody knows it".into());
        }
        if f.kind == FileKind::Own {
            // a stand-in for a runner's own check
            let Some(title) = std::fs::read_to_string(path).unwrap().strip_prefix("for tests: ").map(String::from) else { return Put::Wrong("no such file".into()) };
            let console = f.name.split('/').next().unwrap().to_string();
            self.own.lock().unwrap().push(OwnFile { sha256: f.sha256.clone(), console, title });
        }
        std::fs::rename(path, self.dir.join(&f.sha256)).unwrap();
        self.took.lock().unwrap().push(f.name.clone());
        Put::Done
    }
    fn own(&self) -> Vec<OwnFile> {
        self.own.lock().unwrap().clone()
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
fn dir() -> Dir {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = left::temp("pogue-arcade-files-").join(format!("pogue-arcade-files-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Bench {
    c: Console,
    p: Arc<Pogue>,
    s: Option<Arcade>,
    port: u16,
    dir: Dir,
}
impl Bench {
    fn new() -> Bench {
        let dir = dir();
        std::fs::create_dir_all(dir.0.join("have")).unwrap();
        let p = Arc::new(Pogue { dir: dir.0.join("have"), took: Mutex::default(), own: Mutex::default(), later: AtomicBool::new(false), looked: AtomicU32::new(0) });
        let c = Console::open(&dir.0.join("desk"), "desk", Arc::new(|| {})).unwrap();
        let mut b = Bench { c, p, s: None, port: 0, dir };
        b.start();
        let Pairing::Code { code, .. } = b.s().start_pairing() else { panic!() };
        b.c.pair(&format!("127.0.0.1:{}", b.port), &code).unwrap();
        until("connected", || b.v().link == Link::Connected && b.v().takes_files());
        b
    }
    fn start(&mut self) {
        let o = Options {
            port: self.port, announce: false,
            files: Some(Keeping { dir: self.dir.0.join("coming"), with: self.p.clone() }),
            ..Options::new(self.dir.0.join("station"), "PC 1", "1")
        };
        let s = Arcade::start(o, Arc::new(Screen)).unwrap();
        self.port = s.port();
        self.s = Some(s);
    }
    fn s(&self) -> &Arcade {
        self.s.as_ref().unwrap()
    }
    fn v(&self) -> View {
        self.c.stations().remove(0)
    }
    fn now(&self) -> FilesStatus {
        self.s().files().unwrap()
    }
    fn stock(&self, name: &str, size: usize) -> Stock {
        let path = self.dir.0.join(name.replace('/', "-"));
        let seed = name.bytes().map(usize::from).sum::<usize>();
        std::fs::write(&path, (0..size).map(|i| (i / 7 + i / 100_009 + seed) as u8).collect::<Vec<_>>()).unwrap();
        let (sha256, size) = sha256(&path).unwrap();
        Stock { file: SharedFile { sha256, size, name: name.into(), version: "1".into(), kind: FileKind::Published }, path }
    }
    fn send(&self, id: &str, all: Vec<Stock>) {
        assert!(self.c.send_files(&self.v().key, id, Arc::new(all)));
    }
    fn done(&self, id: &str) {
        until("done", || self.now().plan == id && self.now().step == Step::Done);
        until("the desk is through", || !self.v().sending_files);
    }
    fn took(&self) -> Vec<String> {
        self.p.took.lock().unwrap().clone()
    }
    fn left(&self) -> usize {
        std::fs::read_dir(self.dir.0.join("coming")).unwrap().count()
    }
}

#[test]
fn small_and_large_ones() {
    let b = Bench::new();
    let mut all: Vec<Stock> = (0..250).map(|i| b.stock(&format!("art/{i}.png"), 1000 + i)).collect();
    all.push(b.stock("runtime/large", (CHUNK * 3 + 5) as usize));
    all.push(b.stock("runtime/exact", (CHUNK * 2) as usize));
    all.push(b.stock("arm/no use", 10));
    all.push(b.stock("own/unknown", 10));
    let have = b.stock("art/here", 77);
    std::fs::copy(&have.path, b.p.dir.join(&have.file.sha256)).unwrap();
    all.push(have);
    b.send("one", all.clone());
    b.done("one");
    let s = b.now();
    assert_eq!((s.of, s.done, s.not, s.have + 10, b.took().len(), b.left()), (254, 253, 1, s.size, 252, 0));
    assert_eq!(s.failed, [NotIn { title: "own/unknown".into(), why: Why::WrongFile }]);
    for f in all.iter().filter(|f| !f.file.name.contains("unknown") && !f.file.name.contains("no use")) {
        assert_eq!(sha256(&b.p.dir.join(&f.file.sha256)).unwrap().0, f.file.sha256);
    }
    // one more on the list: nothing else comes again
    all.push(b.stock("runtime/new", 5000));
    b.send("two", all);
    b.done("two");
    assert_eq!(b.took().last().unwrap(), "runtime/new");
    assert_eq!(b.took().len(), 253);
}

#[test]
fn wrong_at_the_desk() {
    let b = Bench::new();
    let (small, large, gone, short) = (b.stock("small", 9000), b.stock("large", CHUNK as usize * 2 + 9), b.stock("gone", 10), b.stock("short", CHUNK as usize * 2));
    std::fs::write(&small.path, vec![1; 9000]).unwrap();
    // of the same size, but another file: its pieces are what the desk says, and the whole isn't
    std::fs::write(&large.path, vec![1; CHUNK as usize * 2 + 9]).unwrap();
    std::fs::remove_file(&gone.path).unwrap();
    std::fs::write(&short.path, b"short").unwrap();
    b.send("one", vec![small, large, gone, short, b.stock("good", 11)]);
    b.done("one");
    let mut not: Vec<(String, Why)> = b.now().failed.into_iter().map(|f| (f.title, f.why)).collect();
    not.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(not, [("gone".into(), Why::Gone), ("large".into(), Why::WrongFile), ("short".into(), Why::Gone), ("small".into(), Why::WrongFile)]);
    assert_eq!((b.took(), b.left()), (vec!["good".to_string()], 0));
}

#[test]
fn it_goes_on_after_a_break() {
    let mut b = Bench::new();
    let large = b.stock("large", CHUNK as usize * 30 + 9);
    b.send("one", vec![large.clone()]);
    until("some of it", || b.now().have > CHUNK * 4);
    b.s = None;
    let part = b.dir.0.join("coming").join(format!("{}.have", large.file.sha256));
    let had = std::fs::read(&part).unwrap().iter().filter(|b| **b == 1).count() as u64;
    assert!(had >= 4);
    // a piece that didn't reach the disk
    let file = std::fs::OpenOptions::new().write(true).open(b.dir.0.join("coming").join(format!("{}.part", large.file.sha256))).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&file, b"damaged", CHUNK).unwrap();
    b.start();
    until("it goes on", || b.now().plan == "one" && b.now().have >= had * CHUNK);
    b.done("one");
    assert_eq!((b.took(), b.now().not, b.left()), (vec!["large".to_string()], 0, 0));
}

#[test]
fn one_for_later_holds_up_nothing() {
    let b = Bench::new();
    b.send("one", ["later1", "a", "later2", "b"].map(|n| b.stock(n, 5000)).into());
    until("the others", || b.took().len() == 2);
    assert_eq!(b.took(), ["a", "b"]);
    assert_ne!(b.now().step, Step::Done);
}

#[test]
fn a_game_waits_for_one() {
    let b = Bench::new();
    let mut all: Vec<Stock> = (0..6).map(|i| b.stock(&format!("large{i}"), CHUNK as usize * 6)).collect();
    let (wanted, other) = (b.stock("wanted", 5000), b.stock("other", 5000));
    all.push(wanted.clone());
    assert!(!b.s().ask_file("no checksum"));
    assert_eq!(b.s().asked_file(&wanted.file.sha256), Asked::No);
    assert!(b.s().ask_file(&other.file.sha256));
    assert_eq!(b.s().asked_file(&other.file.sha256), Asked::Waiting);
    until("the desk hears it", || b.v().status.unwrap().files.unwrap().wanted == [other.file.sha256.clone()]);
    b.send("one", all.clone());
    until("it is coming", || b.now().have > 0);
    assert!(b.s().ask_file(&wanted.file.sha256));
    until("it is here", || b.s().asked_file(&wanted.file.sha256) == Asked::Done);
    assert!(b.took().len() < 7, "it came first");
    // on the next list, though the station was asked what it lacks before
    all.push(other.clone());
    b.send("two", all.clone());
    until("the other", || b.s().asked_file(&other.file.sha256) == Asked::Done);
    b.done("two");
    assert!(b.now().wanted.is_empty());
    // one that isn't to be had
    let none = "ab".repeat(32);
    assert!(b.s().ask_file(&none));
    until("heard", || b.v().status.unwrap().files.unwrap().wanted == [none.clone()]);
    assert!(b.c.no_files(&b.v().key, &[(none.clone(), Why::Gone)]));
    until("said", || b.s().asked_file(&none) == Asked::Not(Why::Gone));
    assert!(b.now().wanted.is_empty());
    // what went missing comes again when it is asked for, without another list
    std::fs::remove_file(b.p.dir.join(&other.file.sha256)).unwrap();
    assert!(b.s().ask_file(&other.file.sha256));
    until("coming", || !b.now().needs.is_empty());
    b.send("two", all);
    until("again", || b.p.dir.join(&other.file.sha256).exists());
    // no more than so many
    assert_eq!((0..100).filter(|i| b.s().ask_file(&format!("{i:064x}"))).count(), MOST_ASKED);
}

#[test]
fn lists_that_cannot_be_right() {
    let b = Bench::new();
    let good = b.stock("good", 10);
    let with = |f: &dyn Fn(&mut SharedFile)| {
        let mut g = good.clone();
        f(&mut g.file);
        vec![g]
    };
    let bad: Vec<(Vec<Stock>, Why)> = vec![
        (with(&|f| f.name = "../../etc/x".into()), Why::BadList), (with(&|f| f.name = "/etc/x".into()), Why::BadList), (with(&|f| f.name = "a\nb".into()), Why::BadList),
        (with(&|f| f.sha256 = "../x".into()), Why::BadList), (with(&|f| f.size = 0), Why::BadList), (with(&|f| f.size = u64::MAX), Why::TooLarge), (vec![good.clone(), good.clone()], Why::BadList),
    ];
    for (n, (list, why)) in bad.into_iter().enumerate() {
        let id = format!("bad{n}");
        b.send(&id, list);
        until("refused", || b.v().files_refused == Some((id.clone(), why)));
    }
    assert_eq!(b.now().plan, "");
    // larger than the disk
    b.send("huge", with(&|f| f.size = LARGEST_FILE));
    b.done("huge");
    assert_eq!(b.now().not, 1);
    b.send("good", vec![good]);
    b.done("good");
    assert_eq!(b.took(), ["good"]);
}

#[test]
fn a_desk_that_is_unpaired() {
    let b = Bench::new();
    let large = b.stock("large", CHUNK as usize * 40);
    b.send("one", vec![large]);
    until("some of it", || b.now().have > CHUNK);
    b.s().forget(&b.s().owners()[0].key).unwrap();
    until("nothing is left", || b.now().plan.is_empty() && b.left() == 0);
    std::thread::sleep(Duration::from_millis(500));
    assert!(b.took().is_empty() && b.left() == 0);
}

#[test]
fn the_owners_own() {
    let b = Bench::new();
    b.p.own.lock().unwrap().push(OwnFile { sha256: "x".into(), console: "made up".into(), title: "there\u{202e} before".into() });
    let own = |name: &str, text: &str| {
        let path = b.dir.0.join("own");
        std::fs::write(&path, text).unwrap();
        let (sha256, size) = sha256(&path).unwrap();
        let to = b.dir.0.join(&sha256);
        std::fs::rename(path, &to).unwrap();
        Stock { file: SharedFile { sha256, size, name: name.into(), version: String::new(), kind: FileKind::Own }, path: to }
    };
    let (good, bad) = (own("made up/one.bin", "for tests: Version 1"), own("made up/two.bin", "something else"));
    b.send("one", vec![good.clone(), bad, b.stock("art/1", 10)]);
    b.done("one");
    assert_eq!(b.now().failed, [NotIn { title: "made up/two.bin".into(), why: Why::WrongFile }]);
    until("the desk knows", || b.v().status.unwrap().files.unwrap().own.len() == 2);
    let said = b.v().status.unwrap().files.unwrap().own;
    assert_eq!((said[0].sha256.as_str(), said[0].title.as_str()), ("", "there before"));
    assert_eq!((said[1].sha256.as_str(), said[1].title.as_str()), (good.file.sha256.as_str(), "Version 1"));
}
