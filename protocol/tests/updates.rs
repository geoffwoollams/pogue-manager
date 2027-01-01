//! Updates from the desk, over the real connection, with faults on the way.
mod left;
use pogue_arcade_protocol::clock::ManualClock;
use pogue_arcade_protocol::{keys::Keys, wire};
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::station::*;
use pogue_arcade_protocol::update::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Quiet;
impl Station for Quiet {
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

/// A program with two parts, whose versions are numbers.
struct Program {
    parts: Mutex<Vec<Part>>,
    /// The contents of what was installed, in order.
    did: Mutex<Vec<(String, Vec<u8>)>>,
    outcome: Mutex<Outcome>,
    room: AtomicU64,
    slow: AtomicBool,
}
impl Program {
    fn new() -> Arc<Program> {
        let p = |n: &str| Part { name: n.into(), version: "1".into(), sha256: sha(b"the first") };
        Arc::new(Program { parts: Mutex::new(vec![p("pogue"), p("ps2/runtime")]), did: Mutex::default(), outcome: Mutex::new(Outcome::Done), room: AtomicU64::new(0), slow: AtomicBool::new(false) })
    }
    fn put(&self, i: &Item) {
        let mut parts = self.parts.lock().unwrap();
        let p = parts.iter_mut().find(|p| p.name == i.part).unwrap();
        (p.version, p.sha256) = (i.version.clone(), i.sha256.clone());
    }
    fn version(&self, part: &str) -> String {
        self.parts.lock().unwrap().iter().find(|p| p.name == part).unwrap().version.clone()
    }
    fn count(&self) -> usize {
        self.did.lock().unwrap().len()
    }
}
impl Updates for Program {
    fn parts(&self) -> Vec<Part> {
        self.parts.lock().unwrap().clone()
    }
    fn newer(&self, part: &str, version: &str) -> bool {
        version.parse::<u32>().unwrap_or(0) > self.version(part).parse().unwrap()
    }
    fn room(&self, _: &[Item]) -> u64 {
        self.room.load(SeqCst)
    }
    fn install(&self, files: &[Ready]) -> Outcome {
        while self.slow.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let o = self.outcome.lock().unwrap().clone();
        for f in files {
            self.did.lock().unwrap().push((f.item.part.clone(), std::fs::read(&f.file).unwrap()));
            if o == Outcome::Done {
                self.put(&f.item);
            }
        }
        o
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = left::temp("pogue-arcade-updates-").join(format!("pogue-arcade-updates-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sha(b: &[u8]) -> String {
    let d = Dir::new();
    std::fs::write(d.0.join("f"), b).unwrap();
    sha256(&d.0.join("f")).unwrap().0
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A cable between a desk and a station, that can be pulled, and that counts what goes to the station.
struct Cable {
    addr: SocketAddr,
    out: Arc<AtomicBool>,
    ends: Arc<Mutex<Vec<TcpStream>>>,
    bytes: Arc<AtomicU64>,
}
impl Cable {
    fn new(to: SocketAddr) -> Cable {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = Cable { addr: l.local_addr().unwrap(), out: Arc::default(), ends: Arc::default(), bytes: Arc::default() };
        let (out, ends, bytes) = (c.out.clone(), c.ends.clone(), c.bytes.clone());
        std::thread::spawn(move || {
            for a in l.incoming().flatten() {
                let Ok(b) = TcpStream::connect(to) else { continue };
                if out.load(SeqCst) {
                    continue;
                }
                ends.lock().unwrap().extend([a.try_clone().unwrap(), b.try_clone().unwrap()]);
                let go = |mut from: TcpStream, mut to: TcpStream, count: Option<Arc<AtomicU64>>| {
                    std::thread::spawn(move || {
                        let mut buf = vec![0u8; 1 << 16];
                        while let Ok(k) = from.read(&mut buf) {
                            if k == 0 || to.write_all(&buf[..k]).is_err() {
                                break;
                            }
                            if let Some(c) = &count {
                                c.fetch_add(k as u64, SeqCst);
                            }
                        }
                        let _ = to.shutdown(Shutdown::Both);
                    });
                };
                go(a.try_clone().unwrap(), b.try_clone().unwrap(), Some(bytes.clone()));
                go(b, a, None);
            }
        });
        c
    }
    fn pull(&self) {
        self.out.store(true, SeqCst);
        for s in self.ends.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
    fn put_back(&self) {
        self.out.store(false, SeqCst);
    }
}

struct Bench {
    program: Arc<Program>,
    clock: Arc<ManualClock>,
    station: Option<Arcade>,
    cable: Cable,
    desk: Console,
    // the last: it goes when the others are closed
    dir: Dir,
}
impl Bench {
    fn new() -> Bench {
        let dir = Dir::new();
        let (program, clock) = (Program::new(), Arc::new(ManualClock::new(1_000_000)));
        let station = start(&dir, &program, &clock, 0);
        let cable = Cable::new(([127, 0, 0, 1], station.port()).into());
        let desk = desk(&dir, "desk");
        let b = Bench { dir, program, clock, station: Some(station), cable, desk };
        b.pair(&b.desk);
        b
    }
    fn pair(&self, desk: &Console) {
        let Pairing::Code { code, .. } = self.s().start_pairing() else { panic!() };
        desk.pair(&self.cable.addr.to_string(), &code).unwrap();
        until("its parts", || desk.stations()[0].parts.is_some());
    }
    fn s(&self) -> &Arcade {
        self.station.as_ref().unwrap()
    }
    fn restart(&mut self) {
        let port = self.s().port();
        self.station = None;
        self.station = Some(start(&self.dir, &self.program, &self.clock, port));
    }
    fn now(&self) -> UpdateStatus {
        self.s().update().unwrap()
    }
    fn package(&self, part: &str, version: &str, data: &[u8]) -> Package {
        let file = self.dir.0.join(format!("{}-{version}", part.replace('/', "-")));
        std::fs::write(&file, data).unwrap();
        Package { item: Item { part: part.into(), version: version.into(), size: data.len() as u64, sha256: sha(data) }, file }
    }
    fn give(&self, id: &str, files: &[Package], install: bool) {
        assert!(self.desk.update(&self.desk.stations()[0].key, id, files.to_vec(), install));
    }
    fn step(&self, step: Step) {
        until(&format!("{step:?}"), || self.now().step == step);
    }
    fn refused(&self) -> Why {
        until("refused", || self.desk.stations()[0].refused.is_some());
        self.desk.stations()[0].refused.clone().unwrap().1
    }
    /// What lies in the updates folder but for the lists.
    fn files(&self) -> Vec<String> {
        std::fs::read_dir(self.dir.0.join("updates")).unwrap().flatten().map(|f| f.file_name().to_string_lossy().to_string()).filter(|n| !n.ends_with(".json")).collect()
    }
}

fn start(dir: &Dir, program: &Arc<Program>, clock: &Arc<ManualClock>, port: u16) -> Arcade {
    let updates = Some(Updating { dir: dir.0.join("updates"), with: program.clone() });
    let o = Options { port, announce: false, clock: clock.clone(), updates, ..Options::new(dir.0.join("station"), "PC 1", "1") };
    Arcade::start(o, Arc::new(Quiet)).unwrap()
}

fn desk(dir: &Dir, name: &str) -> Console {
    Console::open(&dir.0.join(name), name, Arc::new(|| {})).unwrap()
}

fn data(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i / 7 + i / 1009) as u8 ^ seed).collect()
}

#[test]
fn two_parts_for_a_free_station() {
    let b = Bench::new();
    let v = &b.desk.stations()[0];
    assert!(v.updates());
    assert_eq!(v.parts.as_ref().unwrap()[1].name, "ps2/runtime");
    let (one, two) = (data(300_000, 1), data(5, 2));
    b.give("a", &[b.package("ps2/runtime", "2", &one), b.package("pogue", "2", &two)], true);
    b.step(Step::Done);
    // the program itself before the rest, whatever the desk's order
    assert_eq!(*b.program.did.lock().unwrap(), [("pogue".to_string(), two), ("ps2/runtime".to_string(), one)]);
    // the desk hears it, and asks again what is there
    until("the new version", || b.desk.stations()[0].parts.as_ref().unwrap().iter().all(|p| p.version == "2"));
    assert_eq!(b.files(), Vec::<String>::new());
}

#[test]
fn sent_and_installed_later() {
    let b = Bench::new();
    let p = [b.package("pogue", "2", &data(100_000, 1))];
    b.give("a", &p, false);
    b.step(Step::Ready);
    until("sent", || !b.desk.stations()[0].sending);
    let before = b.cable.bytes.load(SeqCst);
    b.give("a", &p, true);
    b.step(Step::Done);
    assert!(b.cable.bytes.load(SeqCst) - before < 50_000);
}

#[test]
fn never_while_somebody_is_there() {
    let b = Bench::new();
    let play = |c| b.s().command(&c);
    play(Command::AddTime { secs: 600 }).unwrap();
    b.give("a", &[b.package("pogue", "2", &data(200_000, 1))], true);
    b.step(Step::Waiting);
    for c in [Command::Lock, Command::Unlock, Command::SetTime { secs: 0 }] {
        play(c).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!((b.now().step, b.program.count()), (Step::Waiting, 0));
    }
    assert!(b.s().status().session.is_some());
    // and nobody comes in while it is installed
    b.program.slow.store(true, SeqCst);
    play(Command::EndSession).unwrap();
    b.step(Step::Installing);
    for c in [Command::AddTime { secs: 60 }, Command::SetTime { secs: 60 }, Command::NewSession { secs: 60 }] {
        assert_eq!(play(c), Err(Refusal::Updating));
    }
    b.program.slow.store(false, SeqCst);
    b.step(Step::Done);
    until("open again", || play(Command::AddTime { secs: 60 }).is_ok());
    assert_eq!(b.s().status().left_secs, 60);
}

#[test]
fn the_cable_pulled() {
    let mut b = Bench::new();
    // somebody plays, so it goes slowly
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    until("seen", || b.desk.stations()[0].status.as_ref().unwrap().state == State::Playing);
    let d = data(1_500_000, 3);
    b.give("a", &[b.package("pogue", "2", &d)], true);
    until("a part of it", || b.now().have > 300_000);
    b.cable.pull();
    std::thread::sleep(Duration::from_millis(300));
    let have = b.now().have;
    assert!(have < d.len() as u64);
    // the station is started again meanwhile, and still has it
    b.restart();
    assert_eq!((b.now().step, b.now().have), (Step::Receiving, have));
    let before = b.cable.bytes.load(SeqCst);
    b.cable.put_back();
    b.s().command(&Command::EndSession).unwrap();
    b.step(Step::Done);
    assert!(b.cable.bytes.load(SeqCst) - before < d.len() as u64 - have + 100_000);
    assert_eq!(b.program.did.lock().unwrap()[0].1, d);
}

#[test]
fn a_wrong_file() {
    let b = Bench::new();
    let mut p = b.package("pogue", "2", &data(100_000, 1));
    std::fs::write(&p.file, data(100_000, 9)).unwrap();
    b.give("a", &[p.clone()], true);
    b.step(Step::Failed);
    assert_eq!((b.now().why, b.now().part.as_deref(), b.program.count()), (Some(Why::WrongFile), Some("pogue"), 0));
    assert_eq!(b.files(), Vec::<String>::new());
    // one that is shorter than it should be
    std::fs::write(&p.file, data(50_000, 1)).unwrap();
    b.give("b", &[p.clone()], true);
    assert_eq!(b.refused(), Why::WrongFile);
    // the right one is still taken after that
    p = b.package("pogue", "2", &data(100_000, 1));
    b.give("c", &[p], true);
    b.step(Step::Done);
}

#[test]
fn changed_while_it_waited() {
    let b = Bench::new();
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    b.give("a", &[b.package("pogue", "2", &data(100_000, 1))], true);
    b.step(Step::Waiting);
    std::fs::write(b.dir.0.join("updates").join(&b.files()[0]), data(100_000, 9)).unwrap();
    b.s().command(&Command::EndSession).unwrap();
    b.step(Step::Failed);
    assert_eq!((b.now().why, b.program.count()), (Some(Why::WrongFile), 0));
}

#[test]
fn what_a_station_doesnt_take() {
    let b = Bench::new();
    let good = b.package("pogue", "2", &data(1000, 1));
    let with = |f: &dyn Fn(&mut Item)| {
        let mut p = good.clone();
        f(&mut p.item);
        vec![p]
    };
    let mut twice = with(&|_| {});
    twice.push(good.clone());
    let many = (0..MOST_ITEMS + 1).map(|_| good.clone()).collect();
    let cases: Vec<(Vec<Package>, Why)> = vec![
        (with(&|i| i.version = "1".into()), Why::Older),
        (with(&|i| i.version = "0".into()), Why::Older),
        (with(&|i| i.sha256 = sha(b"the first")), Why::Older),
        (with(&|i| i.part = "ps3/firmware".into()), Why::UnknownPart),
        (with(&|i| i.part = "../pogue".into()), Why::UnknownPart),
        (with(&|i| i.part = "a b".into()), Why::BadList),
        (with(&|i| i.version = "../2".into()), Why::BadList),
        (with(&|i| i.version = "2\n3".into()), Why::BadList),
        (with(&|i| i.sha256 = "../../../etc/passwd".into()), Why::BadList),
        (with(&|i| i.sha256 = i.sha256.to_uppercase()), Why::BadList),
        (with(&|i| i.size = 0), Why::BadList),
        (with(&|i| i.size = LARGEST + 1), Why::TooLarge),
        (with(&|i| i.size = u64::MAX), Why::TooLarge),
        (twice, Why::BadList),
        (many, Why::TooLarge),
    ];
    for (n, (files, why)) in cases.into_iter().enumerate() {
        b.give(&format!("x{n}"), &files, true);
        assert_eq!(b.refused(), why, "case {n}");
        assert_eq!((b.now().step, b.files()), (Step::Idle, vec![]), "case {n}");
    }
    // a full disk: nothing is even sent
    b.program.room.store(u64::MAX, SeqCst);
    b.give("full", &[good.clone()], true);
    assert_eq!(b.refused(), Why::NoRoom);
    assert_eq!((b.now().step, b.program.count(), b.files()), (Step::Idle, 0, vec![]));
    b.program.room.store(0, SeqCst);
    b.give("good", &[good], true);
    b.step(Step::Done);
}

#[test]
fn an_older_one_never_comes_back() {
    let mut b = Bench::new();
    let (two, three) = (b.package("pogue", "2", b"two"), b.package("pogue", "3", b"three"));
    b.give("a", &[two.clone()], true);
    b.step(Step::Done);
    b.give("b", &[three], true);
    until("three", || b.program.version("pogue") == "3" && b.now().step == Step::Done);
    b.restart();
    // the old file under a new number
    let mut lie = two;
    lie.item.version = "4".into();
    until("connected", || b.desk.stations()[0].link == Link::Connected);
    b.give("c", &[lie], true);
    assert_eq!(b.refused(), Why::Older);
    assert_eq!(b.program.version("pogue"), "3");
}

#[test]
fn a_false_desk() {
    let b = Bench::new();
    // one that knows the station, but was never paired
    let stranger = b.dir.0.join("stranger");
    std::fs::create_dir_all(&stranger).unwrap();
    std::fs::copy(b.dir.0.join("desk/stations.json"), stranger.join("stations.json")).unwrap();
    let stranger = desk(&b.dir, "stranger");
    let p = [b.package("pogue", "2", &data(100_000, 1))];
    until("refused", || stranger.stations()[0].link == Link::Refused);
    stranger.update(&stranger.stations()[0].key, "a", p.to_vec(), true);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!((b.now().step, b.program.count()), (Step::Idle, 0));
    // one that is unpaired after it sent something: that is never installed
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    b.give("a", &p, true);
    b.step(Step::Waiting);
    let key = b.s().owners()[0].key;
    b.s().forget(&key).unwrap();
    assert_eq!((b.now().step, b.files()), (Step::Idle, vec![]));
    b.s().command(&Command::EndSession).unwrap();
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(b.program.count(), 0);
}

#[test]
fn two_desks_at_once() {
    let b = Bench::new();
    let other = desk(&b.dir, "other");
    b.pair(&other);
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    b.give("a", &[b.package("pogue", "2", &data(100_000, 1))], true);
    b.step(Step::Waiting);
    let key = other.stations()[0].key;
    other.update(&key, "b", vec![b.package("pogue", "3", &data(100, 1))], true);
    until("refused", || other.stations()[0].refused == Some(("b".into(), Why::Busy)));
    assert_eq!((b.now().plan.as_str(), b.now().step), ("a", Step::Waiting));
    // its own desk takes it back
    b.desk.stop_update(&key);
    b.step(Step::Idle);
    assert_eq!(b.files(), Vec::<String>::new());
}

#[test]
fn a_new_version_that_doesnt_start() {
    let mut b = Bench::new();
    *b.program.outcome.lock().unwrap() = Outcome::Restarts;
    let p = b.package("pogue", "2", &data(1000, 1));
    b.give("a", &[p.clone()], true);
    until("installing", || b.program.count() == 1);
    // the old one is back
    b.restart();
    assert_eq!((b.now().step, b.now().why), (Step::Failed, Some(Why::DidNotStart)));
    until("told", || b.desk.stations()[0].status.as_ref().unwrap().update.as_ref().unwrap().why == Some(Why::DidNotStart));
    assert_eq!(b.program.version("pogue"), "1");
    // not tried again by itself; when it is, and starts this time, it is there
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(b.program.count(), 1);
    until("connected", || b.desk.stations()[0].link == Link::Connected);
    b.give("b", &[p.clone()], true);
    until("again", || b.program.count() == 2);
    b.program.put(&p.item);
    b.restart();
    assert_eq!((b.now().step, b.s().status().state), (Step::Done, State::Free));
}

/// The program itself and a runner, given to a free station whose program starts again for its own part.
fn both() -> (Bench, Vec<Package>) {
    let b = Bench::new();
    *b.program.outcome.lock().unwrap() = Outcome::Restarts;
    let p = vec![b.package("ps2/runtime", "2", &data(300_000, 1)), b.package("pogue", "2", &data(1000, 2))];
    b.give("a", &p, true);
    until("installing", || b.program.count() == 1);
    until("sent", || !b.desk.stations()[0].sending);
    (b, p)
}
impl Program {
    fn names(&self) -> Vec<String> {
        self.did.lock().unwrap().iter().map(|d| d.0.clone()).collect()
    }
    fn says(&self, o: Outcome) {
        *self.outcome.lock().unwrap() = o;
    }
}

#[test]
fn the_new_program_installs_the_rest() {
    let (mut b, p) = both();
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!((b.program.names(), b.now().step), (vec!["pogue".to_string()], Step::Installing));
    let before = b.cable.bytes.load(SeqCst);
    // the new one is there, but hasn't shown yet that it works
    b.program.put(&p[1].item);
    b.program.says(Outcome::Later);
    b.restart();
    until("asked", || b.program.count() == 2);
    b.step(Step::Waiting);
    // the power goes, and somebody plays before it is installed
    b.program.says(Outcome::Done);
    b.program.slow.store(true, SeqCst);
    b.restart();
    b.step(Step::Installing);
    assert_eq!(b.s().command(&Command::AddTime { secs: 60 }), Err(Refusal::Updating));
    b.program.slow.store(false, SeqCst);
    b.step(Step::Done);
    assert_eq!(b.program.names(), ["pogue", "ps2/runtime", "ps2/runtime"]);
    assert_eq!((b.program.version("pogue"), b.program.version("ps2/runtime")), ("2".into(), "2".into()));
    // nothing was sent twice
    assert!(b.cable.bytes.load(SeqCst) - before < 50_000);
    assert_eq!(b.files(), Vec::<String>::new());
    until("the desk knows", || b.desk.stations()[0].status.as_ref().and_then(|s| s.update.clone()).is_some_and(|u| u.step == Step::Done && u.plan == "a"));
}

#[test]
fn the_rest_waits_for_a_visitor() {
    let (mut b, p) = both();
    b.program.put(&p[1].item);
    b.program.says(Outcome::Later);
    b.restart();
    until("asked", || b.program.count() == 2);
    b.step(Step::Waiting);
    until("open", || b.s().command(&Command::AddTime { secs: 600 }).is_ok());
    b.program.says(Outcome::Done);
    b.restart();
    b.step(Step::Waiting);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!((b.program.count(), b.s().status().session.is_some()), (2, true));
    b.s().command(&Command::EndSession).unwrap();
    b.step(Step::Done);
    assert_eq!(b.program.version("ps2/runtime"), "2");
}

#[test]
fn the_rest_is_left_alone_when_the_new_program_doesnt_start() {
    let (mut b, _) = both();
    b.program.says(Outcome::Done);
    for _ in 0..3 {
        b.restart();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(b.program.names(), ["pogue"]);
        assert_eq!(b.program.version("ps2/runtime"), "1");
    }
    // (as it said at the first start)
    let (mut b, _) = both();
    b.restart();
    assert_eq!((b.now().step, b.now().why, b.now().part.as_deref()), (Step::Failed, Some(Why::DidNotStart), Some("pogue")));
    assert_eq!(b.files(), Vec::<String>::new());
    until("told", || b.desk.stations()[0].status.as_ref().unwrap().update.as_ref().unwrap().why == Some(Why::DidNotStart));
}

/// It read the plan, and even wanted to go on with it, but ended before it had shown that it works.
#[test]
fn a_new_program_that_fails_late_is_not_installed_again() {
    let (mut b, p) = both();
    let old = b.program.parts.lock().unwrap().clone();
    b.program.put(&p[1].item);
    b.program.says(Outcome::Later);
    b.restart();
    until("asked", || b.program.count() == 2);
    b.step(Step::Waiting);
    // the old one is back
    *b.program.parts.lock().unwrap() = old;
    b.program.says(Outcome::Done);
    b.restart();
    assert_eq!((b.now().step, b.now().why, b.now().part.as_deref()), (Step::Failed, Some(Why::DidNotStart), Some("pogue")));
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!((b.program.count(), b.program.version("ps2/runtime")), (2, "1".into()));
}

#[test]
fn the_rest_is_checked_again_after_the_start() {
    let (mut b, p) = both();
    b.program.put(&p[1].item);
    b.program.says(Outcome::Done);
    std::fs::write(b.dir.0.join("updates").join(&p[0].item.sha256), data(300_000, 9)).unwrap();
    b.restart();
    b.step(Step::Failed);
    assert_eq!((b.now().why, b.now().part.as_deref(), b.program.count()), (Some(Why::WrongFile), Some("ps2/runtime"), 1));
}

#[test]
fn unpaired_while_the_program_started_again() {
    let (mut b, p) = both();
    b.program.put(&p[1].item);
    b.program.says(Outcome::Done);
    let port = b.s().port();
    b.station = None;
    std::fs::write(b.dir.0.join("station/owners.json"), "[]").unwrap();
    b.station = Some(start(&b.dir, &b.program, &b.clock, port));
    assert_eq!((b.now().step, b.files()), (Step::Idle, vec![]));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(b.program.count(), 1);
}

/// What a program of the version before wrote, which installed its own part last.
#[test]
fn a_plan_of_the_version_before() {
    for there in [true, false] {
        let (mut b, p) = both();
        b.station = None;
        let file = b.dir.0.join("updates/plan.json");
        let mut plan: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(plan.as_object_mut().unwrap().remove("own"), Some(json!(true)));
        plan["begun"] = json!(true);
        std::fs::write(&file, plan.to_string()).unwrap();
        b.program.put(&p[0].item);
        if there {
            b.program.put(&p[1].item);
        }
        b.station = Some(start(&b.dir, &b.program, &b.clock, 0));
        let how = if there { (Step::Done, None, None) } else { (Step::Failed, Some(Why::DidNotStart), Some("pogue".to_string())) };
        assert_eq!((b.now().step, b.now().why, b.now().part), how);
    }
}

#[test]
fn installing_goes_wrong() {
    let b = Bench::new();
    *b.program.outcome.lock().unwrap() = Outcome::Failed("no".into());
    let p = [b.package("pogue", "2", &data(1000, 1))];
    b.give("a", &p, true);
    b.step(Step::Failed);
    assert_eq!((b.now().why, b.now().part.as_deref()), (Some(Why::NotInstalled), Some("pogue")));
    until("open again", || b.s().command(&Command::AddTime { secs: 60 }).is_ok());
    b.s().command(&Command::EndSession).unwrap();
    // not now: it waits, and the station can be used
    *b.program.outcome.lock().unwrap() = Outcome::Later;
    b.give("b", &p, true);
    until("asked", || b.program.count() == 2);
    b.step(Step::Waiting);
    until("open again", || b.s().command(&Command::AddTime { secs: 60 }).is_ok());
}

#[test]
fn the_desk_stays_quick_while_files_go() {
    let b = Bench::new();
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    until("seen", || b.desk.stations()[0].status.as_ref().unwrap().state == State::Playing);
    let d = data(3_000_000, 1);
    let began = Instant::now();
    b.give("a", &[b.package("pogue", "2", &d)], false);
    // slowly, while somebody plays
    until("half of it", || b.now().have > 1_500_000);
    assert!(began.elapsed() > Duration::from_millis(1200) && b.now().step == Step::Receiving, "{:?}", began.elapsed());
    let v = &b.desk.stations()[0];
    let t = Instant::now();
    assert!(b.desk.give(&v.key, None, Command::Lock));
    until("locked", || b.s().status().state == State::Locked);
    assert!(t.elapsed() < Duration::from_millis(1000), "{:?}", t.elapsed());
    b.s().command(&Command::Unlock).unwrap();
    b.step(Step::Ready);
}

#[test]
fn a_station_that_takes_none() {
    let d = Dir::new();
    let s = Arcade::start(Options { port: 0, announce: false, ..Options::new(d.0.join("s"), "PC", "1") }, Arc::new(Quiet)).unwrap();
    let c = desk(&d, "desk");
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    c.pair(&format!("127.0.0.1:{}", s.port()), &code).unwrap();
    until("connected", || c.stations()[0].link == Link::Connected);
    assert!(!c.stations()[0].updates());
    let item = Item { part: "pogue".into(), version: "2".into(), size: 1, sha256: sha(b"a") };
    std::fs::write(d.0.join("f"), b"a").unwrap();
    c.update(&c.stations()[0].key, "a", vec![Package { item, file: d.0.join("f") }], true);
    until("refused", || c.stations()[0].refused.is_some());
    assert!(c.give(&c.stations()[0].key, None, Command::AddTime { secs: 60 }));
    until("time", || s.status().left_secs > 0);
}

/// A large file, which takes a while to hash.
fn large() -> Vec<u8> {
    let mut d = vec![7u8; 20_000_000];
    d[0] = 1;
    d
}

#[test]
fn unpaired_right_before_it_is_installed() {
    let b = Bench::new();
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    b.s().command(&Command::Lock).unwrap();
    until("seen", || b.desk.stations()[0].status.as_ref().unwrap().state == State::Locked);
    let p = b.package("pogue", "2", &large());
    b.give("a", std::slice::from_ref(&p), true);
    b.step(Step::Waiting);
    // written anew meanwhile: it doesn't look as it did when it was compared
    fn find(d: &std::path::Path, name: &str) -> Option<PathBuf> {
        std::fs::read_dir(d).ok()?.flatten().find_map(|f| if f.file_name() == name { Some(f.path()) } else { find(&f.path(), name) })
    }
    std::fs::write(find(&b.dir.0, &p.item.sha256).unwrap(), large()).unwrap();
    b.s().command(&Command::EndSession).unwrap();
    std::thread::sleep(Duration::from_millis(350));
    // it is being hashed again: the station can still be used, and its owner can unpair the desk
    let key = b.s().owners()[0].key;
    b.s().forget(&key).unwrap();
    assert_eq!(b.program.count(), 0);
    b.s().command(&Command::AddTime { secs: 1 }).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((b.program.count(), b.now().step), (0, Step::Idle));
}

struct SlowEnd(Arc<Mutex<Vec<&'static str>>>);
impl Station for SlowEnd {
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {
        self.0.lock().unwrap().push("end begins");
        std::thread::sleep(Duration::from_secs(3));
        self.0.lock().unwrap().push("saves destroyed");
    }
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
}
struct Notes(Arc<Mutex<Vec<&'static str>>>, Mutex<Vec<Part>>);
impl Updates for Notes {
    fn parts(&self) -> Vec<Part> {
        self.1.lock().unwrap().clone()
    }
    fn install(&self, f: &[Ready]) -> Outcome {
        self.0.lock().unwrap().push("install");
        self.1.lock().unwrap()[0].version = f[0].item.version.clone();
        Outcome::Done
    }
}

/// First the visitor's games are closed and what they saved is destroyed.
#[test]
fn never_before_the_session_is_really_over() {
    let dir = Dir::new();
    let said = Arc::new(Mutex::new(vec![]));
    let with = Arc::new(Notes(said.clone(), Mutex::new(vec![Part { name: "pogue".into(), version: "1".into(), sha256: String::new() }])));
    let o = Options { port: 0, announce: false, updates: Some(Updating { dir: dir.0.join("updates"), with }), ..Options::new(dir.0.join("s"), "PC", "1") };
    let s = Arcade::start(o, Arc::new(SlowEnd(said.clone()))).unwrap();
    let c = desk(&dir, "desk");
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    c.pair(&format!("127.0.0.1:{}", s.port()), &code).unwrap();
    until("parts", || c.stations()[0].parts.is_some());
    s.command(&Command::AddTime { secs: 600 }).unwrap();
    std::fs::write(dir.0.join("f"), b"new").unwrap();
    let item = Item { part: "pogue".into(), version: "2".into(), size: 3, sha256: sha(b"new") };
    c.update(&c.stations()[0].key, "a", vec![Package { item, file: dir.0.join("f") }], true);
    until("waiting", || s.update().unwrap().step == Step::Waiting);
    s.command(&Command::EndSession).unwrap();
    until("installed", || s.update().unwrap().step == Step::Done);
    until("ended", || said.lock().unwrap().contains(&"saves destroyed"));
    assert_eq!(*said.lock().unwrap(), ["end begins", "saves destroyed", "install"]);
}


/// Parts whose versions have no order, of which the second can't be installed.
struct Sums(Mutex<Vec<Part>>, Mutex<Vec<Outcome>>);
impl Updates for Sums {
    fn parts(&self) -> Vec<Part> {
        self.0.lock().unwrap().clone()
    }
    fn room(&self, _: &[Item]) -> u64 {
        0
    }
    fn install(&self, files: &[Ready]) -> Outcome {
        let o = self.1.lock().unwrap().remove(0);
        let n = if o == Outcome::Done { files.len() } else { 1 };
        for f in &files[..n] {
            let mut parts = self.0.lock().unwrap();
            let p = parts.iter_mut().find(|p| p.name == f.item.part).unwrap();
            (p.version, p.sha256) = (f.item.version.clone(), f.item.sha256.clone());
        }
        o
    }
}
fn sums(dir: &Dir, outcomes: Vec<Outcome>) -> (Arc<Sums>, Arcade, Console, Vec<Package>) {
    let make = |part: &str, d: &[u8]| {
        let s = sha(d);
        let file = dir.0.join(&s);
        std::fs::write(&file, d).unwrap();
        Package { item: Item { part: part.into(), version: s[..12].into(), size: d.len() as u64, sha256: s }, file }
    };
    let ps = vec![make("ps2/patches", b"old patches"), make("ps2/patches", b"new patches"), make("ps2/runtime", b"new runtime")];
    let old = &ps[0].item;
    let u = Arc::new(Sums(Mutex::new(vec![Part { name: "ps2/patches".into(), version: old.version.clone(), sha256: old.sha256.clone() }, Part { name: "ps2/runtime".into(), version: "a".repeat(40), sha256: String::new() }]), Mutex::new(outcomes)));
    let o = Options { port: 0, announce: false, updates: Some(Updating { dir: dir.0.join("updates"), with: u.clone() }), ..Options::new(dir.0.join("s"), "PC", "1") };
    let s = Arcade::start(o, Arc::new(Quiet)).unwrap();
    let c = desk(dir, "desk");
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    c.pair(&format!("127.0.0.1:{}", s.port()), &code).unwrap();
    until("parts", || c.stations()[0].parts.is_some());
    (u, s, c, ps)
}

#[test]
fn the_old_one_doesnt_come_back_after_half_an_update() {
    let dir = Dir::new();
    let (u, s, c, ps) = sums(&dir, vec![Outcome::Failed("the second one".into()), Outcome::Done]);
    let key = c.stations()[0].key;
    c.update(&key, "a", ps[1..].to_vec(), true);
    until("failed", || s.update().unwrap().step == Step::Failed);
    assert_eq!(u.parts()[0].sha256, ps[1].item.sha256);
    c.update(&key, "b", ps[..1].to_vec(), true);
    until("answered", || c.stations()[0].refused.is_some() || s.update().unwrap().step == Step::Done);
    assert_ne!(u.parts()[0].sha256, ps[0].item.sha256, "never the old one");
}
#[test]
fn nor_after_a_whole_one() {
    let dir = Dir::new();
    let (u, s, c, ps) = sums(&dir, vec![Outcome::Done, Outcome::Done]);
    let key = c.stations()[0].key;
    c.update(&key, "a", ps[1..].to_vec(), true);
    until("done", || s.update().unwrap().step == Step::Done);
    c.update(&key, "b", ps[..1].to_vec(), true);
    until("answered", || c.stations()[0].refused == Some(("b".into(), Why::Older)));
    assert_eq!(u.parts()[0].sha256, ps[1].item.sha256);
}
#[test]
fn the_rest_is_installed_later() {
    let dir = Dir::new();
    let (_u, s, c, ps) = sums(&dir, vec![Outcome::Later, Outcome::Done]);
    c.update(&c.stations()[0].key, "a", ps[1..].to_vec(), true);
    let end = Instant::now() + Duration::from_secs(45);
    while Instant::now() < end && !matches!(s.update().unwrap().step, Step::Done | Step::Failed) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let n = s.update().unwrap();
    assert_eq!((n.step, n.why, n.part), (Step::Done, None, None));
}


/// A cable whose next connection is held up for a while, as by lost packets.
struct Late(SocketAddr, Arc<AtomicU64>, Arc<AtomicU32>);
fn late(to: SocketAddr) -> Late {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let c = Late(l.local_addr().unwrap(), Arc::default(), Arc::default());
    let (ms, n) = (c.1.clone(), c.2.clone());
    std::thread::spawn(move || for a in l.incoming().flatten() {
        n.fetch_add(1, SeqCst);
        let ms = ms.swap(0, SeqCst);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            let b = TcpStream::connect(to).unwrap();
            let (mut a2, mut b2) = (a.try_clone().unwrap(), b.try_clone().unwrap());
            std::thread::spawn(move || { let _ = std::io::copy(&mut a2, &mut b2); let _ = b2.shutdown(Shutdown::Both); });
            let (mut a, mut b) = (a, b);
            let _ = std::io::copy(&mut b, &mut a);
            let _ = a.shutdown(Shutdown::Both);
        });
    });
    c
}
fn over_late() -> (Dir, Arc<Program>, Arcade, Late, Console) {
    let dir = Dir::new();
    let program = Program::new();
    let s = start(&dir, &program, &Arc::new(ManualClock::new(1_000_000)), 0);
    let l = late(([127, 0, 0, 1], s.port()).into());
    let c = desk(&dir, "desk");
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    c.pair(&l.0.to_string(), &code).unwrap();
    until("parts", || c.stations()[0].parts.is_some());
    (dir, program, s, l, c)
}

/// Of two orders the last counts, even if the first comes through after it.
#[test]
fn an_order_taken_back() {
    let (dir, program, s, l, c) = over_late();
    let key = c.stations()[0].key;
    std::fs::write(dir.0.join("f"), b"new").unwrap();
    let p = vec![Package { item: Item { part: "pogue".into(), version: "2".into(), size: 3, sha256: sha(b"new") }, file: dir.0.join("f") }];
    c.update(&key, "a", p.clone(), false);
    until("ready", || s.update().unwrap().step == Step::Ready && !c.stations()[0].sending);
    l.1.store(1500, SeqCst);
    c.update(&key, "a", p.clone(), true);
    std::thread::sleep(Duration::from_millis(400));
    // the owner changes their mind
    c.update(&key, "a", p, false);
    until("sent", || !c.stations()[0].sending);
    std::thread::sleep(Duration::from_millis(3000));
    assert_eq!((program.count(), s.update().unwrap().install), (0, false), "the last word counts");
}
#[test]
fn stopped_before_it_came_through() {
    let (dir, _p, s, l, c) = over_late();
    let key = c.stations()[0].key;
    std::fs::write(dir.0.join("f"), b"new").unwrap();
    let p = vec![Package { item: Item { part: "pogue".into(), version: "2".into(), size: 3, sha256: sha(b"new") }, file: dir.0.join("f") }];
    l.1.store(1500, SeqCst);
    c.update(&key, "a", p, true);
    std::thread::sleep(Duration::from_millis(400));
    c.stop_update(&key);
    until("stopped", || !c.stations()[0].sending);
    std::thread::sleep(Duration::from_millis(3000));
    let n = s.update().unwrap();
    assert_eq!((n.step, n.plan.as_str()), (Step::Idle, ""));
}


fn status(update: Value) -> Value {
    json!({"protocol": 1, "name": "False", "version": "1", "state": "free", "left_secs": 0, "game": null, "session": null, "previous": null, "now": {"start": "s", "ms": 1}, "update": update})
}
type Says = Arc<dyn Fn(&Value) -> Value + Send + Sync>;
/// `says`: to a request; `took`: to a piece.
fn false_station(says: Says, took: Arc<dyn Fn(u64, u64) -> Value + Send + Sync>, bytes: Arc<AtomicU64>) -> (SocketAddr, String) {
    let keys = Keys::make().unwrap();
    let hex = keys.public.iter().map(|b| format!("{b:02x}")).collect();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || for mut s in l.incoming().flatten() {
        let (keys, says, took, bytes) = (keys.clone(), says.clone(), took.clone(), bytes.clone());
        std::thread::spawn(move || -> std::io::Result<()> {
            let by = || Instant::now() + Duration::from_secs(120);
            wire::greeted(&mut s, by())?;
            let mut c = wire::answer_talk(s, &keys, |_| true, by())?;
            loop {
                let r = c.read_bytes(by())?;
                if r[0] == 1 {
                    let at = u64::from_be_bytes(r[33..41].try_into().unwrap());
                    bytes.fetch_add(r.len() as u64 - 41, SeqCst);
                    c.send(&took(at, r.len() as u64 - 41))?;
                } else {
                    c.send(&says(&serde_json::from_slice(&r).unwrap()))?;
                }
            }
        });
    });
    (addr, hex)
}
fn desk_with(dir: &Dir, all: &[(SocketAddr, String)]) -> Console {
    let d = dir.0.join("desk");
    std::fs::create_dir_all(&d).unwrap();
    let kept: Vec<Value> = all.iter().enumerate().map(|(n, (a, k))| json!({"key": k, "name": format!("PC {n}"), "addr": a.to_string()})).collect();
    std::fs::write(d.join("stations.json"), serde_json::to_vec(&kept).unwrap()).unwrap();
    let c = desk(dir, "desk");
    until("connected", || c.stations().iter().all(|s| s.link == Link::Connected));
    c
}
fn ordinary() -> Says {
    Arc::new(|r| {
        let s = status(json!({"version": 1, "rev": 1, "plan": "a", "install": true, "step": "receiving", "have": 0, "size": 1}));
        match r["ask"].as_str().unwrap() {
            "update" => json!({"status": s, "have": r["items"].as_array().unwrap().iter().map(|_| 0).collect::<Vec<_>>()}),
            "parts" => json!({"status": s, "parts": [{"name": "pogue", "version": "1"}]}),
            _ => json!({"status": s}),
        }
    })
}
fn big(dir: &Dir, n: usize) -> Vec<Package> {
    std::fs::write(dir.0.join("big"), vec![5u8; n]).unwrap();
    vec![Package { item: Item { part: "pogue".into(), version: "2".into(), size: n as u64, sha256: sha256(&dir.0.join("big")).unwrap().0 }, file: dir.0.join("big") }]
}

#[test]
fn a_station_that_never_has_enough() {
    let dir = Dir::new();
    let bytes = Arc::new(AtomicU64::new(0));
    let f = false_station(ordinary(), Arc::new(|_, _| json!({"have": 0})), bytes.clone());
    let c = desk_with(&dir, &[f]);
    let p = big(&dir, 120_000);
    c.update(&c.stations()[0].key, "a", p, true);
    std::thread::sleep(Duration::from_secs(8));
    assert!(bytes.load(SeqCst) < 10 * 120_000 && !c.stations()[0].sending);
}

#[test]
fn slow_stations_dont_keep_the_others_out() {
    let dir = Dir::new();
    let program = Program::new();
    let s = start(&dir, &program, &Arc::new(ManualClock::new(1_000_000)), 0);
    let first = desk(&dir, "desk");
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    first.pair(&format!("127.0.0.1:{}", s.port()), &code).unwrap();
    until("parts", || first.stations()[0].parts.is_some());
    let good = first.stations()[0].key;
    drop(first);
    let bytes = Arc::new(AtomicU64::new(0));
    let mut all: Vec<_> = (0..3).map(|_| false_station(ordinary(), Arc::new(|at, n| { std::thread::sleep(Duration::from_secs(2)); json!({"have": at + n}) }), bytes.clone())).collect();
    all.push((([127, 0, 0, 1], s.port()).into(), good.iter().map(|b| format!("{b:02x}")).collect()));
    std::thread::sleep(Duration::from_millis(500));
    let c = desk_with(&dir, &all);
    let p = big(&dir, 20_000_000);
    for v in c.stations().iter().filter(|v| v.key != good) {
        c.update(&v.key, "a", p.clone(), true);
    }
    until("three", || bytes.load(SeqCst) >= 180_000);
    std::fs::write(dir.0.join("f"), b"new").unwrap();
    c.update(&good, "g", vec![Package { item: Item { part: "pogue".into(), version: "2".into(), size: 3, sha256: sha(b"new") }, file: dir.0.join("f") }], true);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(60) && program.count() == 0 {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(program.count(), 1);
}

#[test]
fn turns_are_taken() {
    let dir = Dir::new();
    let bytes: Vec<_> = (0..4).map(|_| Arc::new(AtomicU64::new(0))).collect();
    let all: Vec<_> = bytes.iter().map(|b| false_station(ordinary(), Arc::new(|at, n| json!({"have": at + n})), b.clone())).collect();
    let c = desk_with(&dir, &all);
    let p = big(&dir, 40_000_000);
    for v in &c.stations()[..3] {
        c.update(&v.key, "a", p.clone(), true);
    }
    until("three", || bytes[..3].iter().all(|b| b.load(SeqCst) > 0));
    c.update(&c.stations()[3].key, "a", p, true);
    until("one of them has 25 MB", || bytes.iter().any(|b| b.load(SeqCst) > 25_000_000));
    let got: Vec<u64> = bytes.iter().map(|b| b.load(SeqCst) >> 20).collect();
    assert!(got[3] > 0, "everybody has a turn: {got:?}");
}

#[test]
fn text_of_a_false_station() {
    let dir = Dir::new();
    let text = format!("\u{202e}\n{}", "W".repeat(50_000));
    let e = text.clone();
    let f = false_station(Arc::new(move |_| json!({"status": status(json!({"version": 1, "rev": 1, "plan": "a", "install": true, "step": "failed", "have": 0, "size": 1, "why": "disk", "part": e}))})), Arc::new(|_, _| json!({"have": 0})), Arc::default());
    let c = desk_with(&dir, &[f]);
    let part = c.stations()[0].status.clone().unwrap().update.unwrap().part.unwrap();
    assert!(part.chars().count() <= 200 && !part.contains('\u{202e}'));
}


#[test]
fn a_file_gone_at_the_desk() {
    let b = Bench::new();
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    until("seen", || b.desk.stations()[0].status.as_ref().unwrap().state == State::Playing);
    let p = [b.package("ps2/runtime", "2", &data(1_500_000, 1)), b.package("pogue", "2", &data(1000, 2))];
    b.give("a", &p, true);
    until("begun", || b.now().have > 0);
    std::fs::remove_file(&p[1].file).unwrap();
    let why = b.refused();
    assert_ne!(why, Why::BadList, "it is for the desk to fetch it again");
}


/// It holds up neither the time nor the owner.
#[test]
fn a_disk_that_hangs() {
    let b = Bench::new();
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    until("seen", || b.desk.stations()[0].status.as_ref().unwrap().state == State::Playing);
    let p = [b.package("ps2/runtime", "2", &data(1_000_000, 1)), b.package("pogue", "2", &data(1000, 2))];
    b.give("a", &p, true);
    until("begun", || b.now().have > 0);
    // opening this waits until somebody reads it: never
    let fifo = b.dir.0.join("updates").join(format!("{}.part", p[1].item.sha256));
    assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    until("stuck", || b.now().have == 1_000_000);
    std::thread::sleep(Duration::from_millis(500));
    let t = Instant::now();
    b.s().status();
    b.s().command(&Command::Lock).unwrap();
    assert!(b.desk.give(&b.desk.stations()[0].key, None, Command::Unlock));
    until("unlocked", || b.s().status().state == State::Playing);
    assert!(t.elapsed() < Duration::from_secs(2));
    let (key, out) = (b.s().owners()[0].key, AtomicBool::new(false));
    std::thread::scope(|s| {
        s.spawn(|| { b.s().forget(&key).unwrap(); out.store(true, SeqCst); });
        std::thread::sleep(Duration::from_secs(3));
        let back = out.load(SeqCst);
        // lets it go
        drop(std::fs::File::open(&fifo));
        assert!(back, "unpairing doesn't wait for the disk");
    });
}

/// Everything was in place already when it said "later": it isn't asked again for nothing.
#[test]
fn later_after_the_last_part() {
    let dir = Dir::new();
    let (u, s, c, ps) = sums(&dir, vec![Outcome::Later]);
    c.update(&c.stations()[0].key, "a", ps[1..2].to_vec(), true);
    let end = Instant::now() + Duration::from_secs(45);
    while Instant::now() < end && !matches!(s.update().unwrap().step, Step::Done | Step::Failed) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((s.update().unwrap().step, &u.parts()[0].sha256), (Step::Done, &ps[1].item.sha256));
}

/// One that the station had before doesn't keep the others away.
#[test]
fn one_from_before_among_others() {
    let dir = Dir::new();
    let (u, s, c, ps) = sums(&dir, vec![Outcome::Done, Outcome::Done]);
    let key = c.stations()[0].key;
    c.update(&key, "a", ps[1..2].to_vec(), true);
    until("done", || s.update().unwrap().step == Step::Done && !c.stations()[0].sending);
    c.update(&key, "b", vec![ps[0].clone(), ps[2].clone()], true);
    until("done", || { let n = s.update().unwrap(); n.step == Step::Done && n.plan == "b" });
    assert_eq!([&u.parts()[0].sha256, &u.parts()[1].sha256], [&ps[1].item.sha256, &ps[2].item.sha256]);
}

/// Once the desk says that nothing is sent any more, what it says of the station is from after that.
#[test]
fn stopped_and_known() {
    let b = Bench::new();
    b.s().command(&Command::AddTime { secs: 600 }).unwrap();
    until("seen", || b.desk.stations()[0].status.as_ref().unwrap().state == State::Playing);
    b.give("a", &[b.package("pogue", "2", &data(8_000_000, 1))], true);
    until("on its way", || b.desk.stations()[0].status.as_ref().unwrap().update.as_ref().unwrap().step == Step::Receiving);
    b.desk.stop_update(&b.desk.stations()[0].key);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let v = b.desk.stations().remove(0);
        if !v.sending {
            assert_eq!(v.status.unwrap().update.unwrap().step, Step::Idle);
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(1));
    }
}
