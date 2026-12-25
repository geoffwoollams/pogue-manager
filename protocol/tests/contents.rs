//! Games and settings from the desk, over the real connection, with faults on the way.
mod left;
use pogue_arcade_protocol::contents::*;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::station::*;
use pogue_arcade_protocol::update::{sha256, Outcome, Ready, Updates, Updating};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Pogue {
    games: Mutex<Vec<Game>>,
    settings: Mutex<Vec<(String, Value)>>,
    /// What install was given, and what it said.
    did: Mutex<Vec<(Vec<u8>, Got)>>,
    slow: AtomicBool,
    fails: AtomicBool,
    room: AtomicU64,
    codes: Mutex<Vec<String>>,
    names: Mutex<Vec<String>>,
    /// These calls hang for as long.
    hangs: Mutex<Option<&'static str>>,
}
impl Pogue {
    fn hang(&self, what: &str) {
        while *self.hangs.lock().unwrap() == Some(what) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
fn game(id: &str) -> Game {
    Game { id: id.into(), title: format!("The {id}"), kind: "windows".into(), size: 5, shown: true, sent: true }
}
impl Contents for Pogue {
    fn games(&self) -> Vec<Game> {
        self.hang("games");
        self.games.lock().unwrap().clone()
    }
    fn settings(&self) -> Vec<Setting> {
        let of = |name: &str, value: Value, takes: Takes| {
            let set = self.settings.lock().unwrap().iter().rev().find(|s| s.0 == name).map(|s| s.1.clone());
            Setting { name: name.into(), value: set.unwrap_or(value), takes }
        };
        vec![of("theme", Value::Text("dark".into()), Takes::OneOf(vec!["dark".into(), "light".into()])), of("tiles", Value::On(true), Takes::OnOff),
            of("gamertag", Value::Text("".into()), Takes::Text { longest: 5 }), of("n", Value::Number(1), Takes::Number { from: 0, to: 9 })]
    }
    fn room(&self, _: u64) -> u64 {
        self.hang("room");
        self.room.load(SeqCst)
    }
    fn install(&self, bundle: &Path, stop: &dyn Fn() -> bool) -> Got {
        let data = std::fs::read(bundle).unwrap();
        let got = loop {
            if stop() {
                break Got::Later;
            }
            let waits = *self.hangs.lock().unwrap() == Some("two") && data.starts_with(b"two");
            if !self.slow.load(SeqCst) && !waits {
                let id = String::from_utf8_lossy(&data[..data.len().min(6)]).trim_end_matches('.').to_string();
                if self.fails.load(SeqCst) {
                    break Got::Failed("no".into());
                }
                let mut g = self.games.lock().unwrap();
                if !g.iter().any(|g| g.id == id) {
                    g.push(Game { sent: false, ..game(&id) });
                }
                break Got::Games(vec![id]);
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        self.did.lock().unwrap().push((data, got.clone()));
        got
    }
    fn show(&self, id: &str, shown: bool) -> Result<(), String> {
        self.games.lock().unwrap().iter_mut().find(|g| g.id == id).unwrap().shown = shown;
        Ok(())
    }
    fn remove(&self, id: &str) -> Result<(), String> {
        self.hang("remove");
        self.games.lock().unwrap().retain(|g| g.id != id);
        Ok(())
    }
    fn set(&self, name: &str, value: &Value) -> Result<(), String> {
        self.hang("set");
        self.settings.lock().unwrap().push((name.into(), value.clone()));
        Ok(())
    }
}
/// A part that takes its time.
impl Updates for Pogue {
    fn parts(&self) -> Vec<Part> {
        vec![Part { name: "pogue".into(), version: "1".into(), sha256: String::new() }]
    }
    fn install(&self, _: &[Ready]) -> Outcome {
        self.did.lock().unwrap().push((b"update".to_vec(), Got::Later));
        Outcome::Failed("no".into())
    }
}

struct Screen(Arc<Pogue>);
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
    fn named(&self, name: &str) {
        self.0.names.lock().unwrap().push(name.into());
    }
    fn code(&self, code: &str) -> Result<(), String> {
        self.0.codes.lock().unwrap().push(code.into());
        Ok(())
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = left::temp("pogue-arcade-contents-").join(format!("pogue-arcade-contents-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn station(&self) -> PathBuf {
        self.0.join("station")
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn desk(dir: &Path) -> Console {
    Console::open(dir, "desk", Arc::new(|| {})).unwrap()
}
fn pair(s: &Arcade, port: u16, d: &Console) {
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    d.pair(&format!("127.0.0.1:{port}"), &code).unwrap();
}

struct Bench {
    p: Arc<Pogue>,
    s: Option<Arcade>,
    c: Console,
    port: u16,
    // the last: it goes when the others are closed
    dir: Dir,
}
fn start(dir: &Dir, p: &Arc<Pogue>, port: u16) -> Arcade {
    let q = p.clone();
    let o = Options {
        port, announce: false,
        contents: Some(Holding { dir: dir.station().join("games"), with: p.clone() }),
        updates: Some(Updating { dir: dir.station().join("updates"), with: p.clone() }),
        has_code: Some(Arc::new(move || !q.codes.lock().unwrap().is_empty())),
        ..Options::new(dir.station(), "PC 1", "1")
    };
    Arcade::start(o, Arc::new(Screen(p.clone()))).unwrap()
}
impl Bench {
    fn new() -> Bench {
        let (dir, p) = (Dir::new(), Arc::new(Pogue::default()));
        let s = start(&dir, &p, 0);
        let c = desk(&dir.0.join("desk"));
        let port = s.port();
        pair(&s, port, &c);
        let b = Bench { dir, p, s: Some(s), c, port };
        until("its games", || b.v().games.is_some() && b.v().settings.is_some());
        b
    }
    fn s(&self) -> &Arcade {
        self.s.as_ref().unwrap()
    }
    fn v(&self) -> View {
        self.c.stations().remove(0)
    }
    fn now(&self) -> ContentsStatus {
        self.s().contents().unwrap()
    }
    /// A bundle with the game of this name (six letters at most), of this size.
    fn load(&self, id: &str, size: usize) -> Load {
        let mut data = format!("{id:.<6}").into_bytes();
        data.extend((data.len()..size).map(|i| (i / 7 + i / 1009) as u8));
        let file = self.dir.0.join(format!("{id}.pogue"));
        std::fs::write(&file, data).unwrap();
        let (sha256, size) = sha256(&file).unwrap();
        Load { bundle: Bundle { sha256, size, title: format!("The {id}") }, file }
    }
    fn send(&self, id: &str, all: &[Load]) {
        assert!(self.c.send_games(&self.v().key, id, all.to_vec()));
    }
    fn step(&self, s: Step) {
        until(&format!("{s:?}"), || self.now().step == s);
    }
    fn change(&self, what: Change) -> Vec<Refused> {
        assert!(self.c.change(&self.v().key, what));
        let got = Mutex::new(None);
        until("changed", || {
            for e in self.c.events() {
                if let Event::Changed { refused, .. } = e {
                    *got.lock().unwrap() = Some(refused);
                }
            }
            got.lock().unwrap().is_some()
        });
        got.into_inner().unwrap().unwrap()
    }
    fn files(&self) -> Vec<String> {
        std::fs::read_dir(self.dir.station().join("games")).unwrap().flatten().map(|f| f.file_name().to_string_lossy().to_string()).filter(|n| !n.ends_with(".json")).collect()
    }
    fn did(&self) -> Vec<Got> {
        self.p.did.lock().unwrap().iter().map(|d| d.1.clone()).collect()
    }
}
fn play(b: &Bench, c: Command) {
    b.s().command(&c).unwrap();
}

#[test]
fn games_for_a_free_station() {
    let b = Bench::new();
    b.p.games.lock().unwrap().push(game("own"));
    b.s().changed();
    until("its own game", || b.v().games.unwrap().len() == 1);
    // the program can't say that a game came from a desk
    assert!(!b.v().games.unwrap()[0].sent);
    let all = [b.load("one", 300_001), b.load("own", 7), b.load("two", 1_000_000)];
    b.send("a", &all);
    b.step(Step::Done);
    assert_eq!((b.now().done, b.now().of, b.now().have, b.now().failed.len()), (3, 3, 1_300_008, 0));
    assert!(b.p.did.lock().unwrap()[0].0 == std::fs::read(&all[0].file).unwrap());
    assert!(b.files().is_empty(), "{:?}", b.files());
    until("the desk knows", || b.v().games.unwrap().len() == 3 && !b.v().sending_games);
    let sent = |id: &str| b.v().games.unwrap().iter().find(|g| g.id == id).unwrap().sent;
    assert!(sent("one") && sent("two") && !sent("own"), "one that was here before isn't the desk's");
    // only what a desk sent can be removed from one, and only while nobody plays
    play(&b, Command::AddTime { secs: 600 });
    assert_eq!(b.change(Change::Remove { games: vec!["one".into(), "own".into(), "x".into()] }), ["own", "x"].map(|w| Refused { what: w.into(), why: Not::NotSent }));
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!((b.p.games.lock().unwrap().len(), b.now().removing), (3, 1));
    play(&b, Command::EndSession);
    until("removed", || b.v().games.unwrap().len() == 2);
    assert!(b.p.games.lock().unwrap().iter().all(|g| g.id != "one"));
}

#[test]
fn somebody_comes_while_it_is_installed() {
    let b = Bench::new();
    b.p.slow.store(true, SeqCst);
    b.send("a", &[b.load("one", 50_000), b.load("two", 50_000)]);
    b.step(Step::Installing);
    // the visitor is let in at once, and the next bundle comes meanwhile
    play(&b, Command::AddTime { secs: 600 });
    assert_eq!(b.s().status().state, State::Playing);
    until("given up", || b.did() == [Got::Later]);
    until("both are here", || b.files().len() == 2 && b.files().iter().all(|f| !f.ends_with(".part")));
    b.p.slow.store(false, SeqCst);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!((b.did().len(), b.now().step), (1, Step::Waiting));
}

#[test]
fn it_goes_on_after_a_restart() {
    let mut b = Bench::new();
    play(&b, Command::AddTime { secs: 600 });
    until("seen", || b.v().status.unwrap().state == State::Playing);
    let all = [b.load("one", 3_000_000), b.load("two", 10)];
    b.send("a", &all);
    until("a part of it", || b.now().have > 500_000);
    b.s = None;
    let have = std::fs::metadata(b.dir.station().join("games").join(format!("{}.part", all[0].bundle.sha256))).unwrap().len();
    assert!(have < 3_000_000);
    b.s = Some(start(&b.dir, &b.p, b.port));
    play(&b, Command::EndSession);
    b.step(Step::Done);
    assert!(b.now().done == 2 && b.p.did.lock().unwrap()[0].0 == std::fs::read(&all[0].file).unwrap());
    // what it is at is still known after the next one, and the same list again does nothing
    b.s = None;
    b.s = Some(start(&b.dir, &b.p, b.port));
    assert_eq!((b.now().step, b.now().done), (Step::Done, 2));
    until("connected", || b.v().link == Link::Connected);
    b.send("a", &all);
    until("over", || !b.v().sending_games);
    assert_eq!((b.did().len(), b.v().games_refused), (2, None));
}

#[test]
fn one_that_fails_does_not_stop_the_next() {
    let b = Bench::new();
    // the file is another one than was said
    let mut wrong = b.load("one", 200_000);
    wrong.file = b.load("two", 200_000).file;
    let good = b.load("three", 9);
    b.send("a", &[wrong, good]);
    b.step(Step::Done);
    let s = b.now();
    assert_eq!((s.done, s.failed), (1, vec![NotIn { title: "The one".into(), why: Why::WrongFile }]));
    b.p.fails.store(true, SeqCst);
    b.send("b", &[b.load("four", 9)]);
    until("failed", || b.now().plan == "b" && b.now().step == Step::Done);
    assert_eq!(b.now().failed[0].why, Why::NotInstalled);
    b.p.room.store(u64::MAX, SeqCst);
    b.send("c", &[b.load("five", 9)]);
    until("no room", || b.now().plan == "c" && b.now().failed.first().is_some_and(|f| f.why == Why::NoRoom));
    assert!(b.files().is_empty());
}

#[test]
fn taken_back() {
    let b = Bench::new();
    b.p.slow.store(true, SeqCst);
    b.send("a", &[b.load("one", 9), b.load("two", 9)]);
    b.step(Step::Installing);
    assert!(b.c.stop_games(&b.v().key));
    until("stopped", || b.did() == [Got::Later] && b.now().step == Step::Idle);
    until("nothing is left", || b.files().is_empty());
    // and the desk being unpaired does the same
    b.send("b", &[b.load("one", 9)]);
    b.step(Step::Installing);
    b.s().forget(&b.s().owners()[0].key).unwrap();
    until("stopped", || b.now().step == Step::Idle && b.files().is_empty());
}

#[test]
fn a_list_that_grows_under_way() {
    let b = Bench::new();
    // the second one takes its time
    *b.p.hangs.lock().unwrap() = Some("two");
    let (one, two, three) = (b.load("one", 9), b.load("two", 9), b.load("three", 9));
    b.send("a", &[one.clone(), two.clone()]);
    until("the first", || b.now().done == 1);
    b.send("b", &[one.clone(), two, three]);
    until("the longer list", || b.now().plan == "b");
    *b.p.hangs.lock().unwrap() = None;
    until("all", || b.now().plan == "b" && b.now().step == Step::Done);
    assert_eq!((b.now().done, b.did().iter().filter(|g| **g == Got::Games(vec!["one".into()])).count()), (3, 1));
    // over, so it is meant when it is sent again
    b.send("c", &[one]);
    until("again", || b.now().plan == "c" && b.now().step == Step::Done);
    assert_eq!(b.did().iter().filter(|g| **g == Got::Games(vec!["one".into()])).count(), 2);
}

#[test]
fn updates_go_first() {
    let b = Bench::new();
    play(&b, Command::AddTime { secs: 600 });
    let (one, new) = (b.load("one", 100), b.load("new", 100));
    b.send("a", std::slice::from_ref(&one));
    b.step(Step::Waiting);
    let item = Item { part: "pogue".into(), version: "2".into(), size: 100, sha256: new.bundle.sha256 };
    assert!(b.c.update(&b.v().key, "u", vec![Package { item, file: new.file }], true));
    until("both wait", || b.s().update().unwrap().step == Step::Waiting);
    play(&b, Command::EndSession);
    until("both", || b.did().len() == 2);
    assert_eq!(b.did(), [Got::Later, Got::Games(vec!["one".into()])]);
}

#[test]
fn settings_and_the_name_and_the_code() {
    let b = Bench::new();
    let text = |s: &str| Value::Text(s.into());
    let values = [("theme", text("light")), ("theme", text("pink")), ("tiles", Value::On(false)), ("tiles", Value::Number(1)), ("gamertag", text("abcdef")), ("n", Value::Number(10)), ("owner.key", text("x"))];
    let no = b.change(Change::Set { values: values.map(|(n, v)| (n.to_string(), v)).to_vec() });
    let bad = |w: &str| Refused { what: w.into(), why: Not::BadValue };
    assert_eq!(no, [bad("theme"), bad("tiles"), bad("gamertag"), bad("n"), Refused { what: "owner.key".into(), why: Not::Unknown }]);
    assert_eq!(*b.p.settings.lock().unwrap(), [("theme".to_string(), text("light")), ("tiles".into(), Value::On(false))]);
    until("read back", || b.v().settings.unwrap()[0].value == text("light"));
    assert!(b.change(Change::Name { name: " Window\u{202e} seat\n".into() }).is_empty());
    until("its name", || b.v().name == "Window seat");
    assert_eq!(*b.p.names.lock().unwrap(), ["Window seat"]);
    assert_eq!(b.change(Change::Name { name: "\n".into() })[0].why, Not::BadValue);
    assert_eq!(b.v().status.unwrap().contents.unwrap().code, Some(false));
    let code = Change::Code { code: Secret("4711".into()) };
    assert!(!format!("{code:?}").contains("4711"));
    assert!(b.change(code).is_empty());
    assert_eq!(*b.p.codes.lock().unwrap(), ["4711"]);
    until("it has one", || b.v().status.unwrap().contents.unwrap().code == Some(true));
}

#[test]
fn very_many() {
    let b = Bench::new();
    *b.p.games.lock().unwrap() = (0..3000).map(|n| Game { title: "漢".repeat(150), ..game(&format!("{n}")) }).collect();
    b.s().changed();
    until("all games", || b.v().games.unwrap().len() == 3000);
    assert!(b.v().games.unwrap().iter().enumerate().all(|(n, g)| g.id == n.to_string()));
    let all: Vec<Load> = (0..1000).map(|n| Load { bundle: Bundle { sha256: format!("{n:064x}"), size: 5, title: "漢".repeat(200) }, file: "/nowhere".into() }).collect();
    b.send("a", &all);
    until("the list", || b.now().of == 1000);
    until("none of them is at the desk", || b.now().step == Step::Done && b.now().failed.iter().all(|f| f.why == Why::Gone));
    until("told", || !b.v().sending_games && b.v().games_refused.is_none());
    b.send("b", &[&all[..], &all[..1]].concat());
    until("too many", || b.v().games_refused == Some(("b".into(), Why::TooLarge)));
    assert_eq!(b.now().plan, "a");
    let ids: Vec<String> = (0..3000).map(|n| n.to_string()).collect();
    assert!(b.c.change(&b.v().key, Change::Show { games: ids, shown: false }));
    until("hidden", || b.p.games.lock().unwrap().iter().all(|g| !g.shown));
}

/// Whatever hangs at a station, its commands don't wait for it.
#[test]
fn a_disk_that_hangs() {
    for what in ["set", "games", "room", "remove"] {
        let b = Bench::new();
        b.send("a", &[b.load("one", 9)]);
        b.step(Step::Done);
        until("known", || b.v().games.is_some_and(|g| g.len() == 1 && g[0].sent));
        *b.p.hangs.lock().unwrap() = Some(what);
        match what {
            "remove" => assert!(b.c.change(&b.v().key, Change::Remove { games: vec!["one".into()] })),
            "room" => b.send("b", &[b.load("two", 9)]),
            _ => b.s().changed(),
        }
        std::thread::sleep(Duration::from_millis(500));
        // for "remove" and "room" a change waits behind them
        assert!(b.c.change(&b.v().key, Change::Set { values: vec![("tiles".into(), Value::On(false))] }));
        std::thread::sleep(Duration::from_millis(1500));
        for n in 0..20 {
            let began = Instant::now();
            assert!(b.c.give(&b.v().key, None, if n % 2 == 0 { Command::AddTime { secs: 60 } } else { Command::EndSession }), "{what}");
            until("done", || b.c.events().iter().any(|e| matches!(e, Event::Done { refused: None, .. })));
            assert!(began.elapsed() < Duration::from_secs(1), "{what}: {:?}", began.elapsed());
            std::thread::sleep(Duration::from_millis(100));
        }
        *b.p.hangs.lock().unwrap() = None;
        until("and the change is done", || b.p.settings.lock().unwrap().iter().any(|s| s.0 == "tiles"));
        assert_eq!(b.p.settings.lock().unwrap().len(), 1, "once");
    }
}

#[test]
fn a_file_that_is_gone_or_cut() {
    let b = Bench::new();
    let (gone, cut, good) = (b.load("gone", 500_000), b.load("cut", 500_000), b.load("good", 500_000));
    std::fs::remove_file(&gone.file).unwrap();
    std::fs::write(&cut.file, "short").unwrap();
    b.send("a", &[gone, cut, good]);
    b.step(Step::Done);
    let s = b.now();
    let failed: Vec<_> = s.failed.iter().map(|f| (f.title.as_str(), f.why)).collect();
    assert_eq!((s.done, failed), (1, vec![("The gone", Why::Gone), ("The cut", Why::WrongFile)]));
    until("over", || !b.v().sending_games);
    assert_eq!(b.v().games_refused, None);
}

#[test]
fn too_long_for_a_message() {
    let b = Bench::new();
    for c in [Change::Name { name: "x".repeat(70_000) }, Change::Code { code: Secret("x".repeat(70_000)) }, Change::Set { values: vec![("gamertag".into(), Value::Text("x".repeat(70_000)))] }] {
        assert!(!b.c.change(&b.v().key, c));
    }
    let all: Vec<Load> = (0..60).map(|n| { let mut l = b.load(&format!("g{n}"), 9); l.bundle.title = "x".repeat(5000); l }).collect();
    b.send("a", &all);
    b.step(Step::Done);
    assert_eq!((b.now().done, b.v().link), (60, Link::Connected));
}

/// What a desk ordered isn't begun once it is unpaired.
#[test]
fn unpaired_while_a_change_waits() {
    let b = Bench::new();
    b.send("a", &[b.load("one", 9), b.load("two", 9)]);
    b.step(Step::Done);
    until("known", || b.v().games.is_some_and(|g| g.len() == 2));
    *b.p.hangs.lock().unwrap() = Some("remove");
    assert!(b.c.change(&b.v().key, Change::Remove { games: vec!["one".into(), "two".into()] }));
    until("begun", || b.now().removing == 2);
    std::thread::sleep(Duration::from_millis(500));
    assert!(b.c.change(&b.v().key, Change::Set { values: vec![("tiles".into(), Value::On(false))] }));
    std::thread::sleep(Duration::from_millis(500));
    b.s().forget(&b.s().owners()[0].key).unwrap();
    *b.p.hangs.lock().unwrap() = None;
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(b.p.settings.lock().unwrap().len(), 0);
    // the one that was being removed is gone, the next one isn't
    assert_eq!(b.p.games.lock().unwrap().iter().map(|g| g.id.clone()).collect::<Vec<_>>(), ["two"]);
}

/// The program ends after a game was installed, and before that is written down.
#[test]
fn killed_before_it_was_noted() {
    let mut b = Bench::new();
    b.p.slow.store(true, SeqCst);
    b.send("a", &[b.load("one", 9)]);
    b.step(Step::Installing);
    // as the disk is at that moment
    let plan = std::fs::read(b.dir.station().join("games/plan.json")).unwrap();
    let whole = b.files().into_iter().next().unwrap();
    let data = std::fs::read(b.dir.station().join("games").join(&whole)).unwrap();
    b.p.slow.store(false, SeqCst);
    b.step(Step::Done);
    b.s = None;
    std::fs::write(b.dir.station().join("games/plan.json"), plan).unwrap();
    std::fs::write(b.dir.station().join("games").join(&whole), data).unwrap();
    let _ = std::fs::remove_file(b.dir.station().join("games/ours.json"));
    b.s = Some(start(&b.dir, &b.p, b.port));
    b.step(Step::Done);
    until("it is the desk's", || b.v().games.is_some_and(|g| g.len() == 1 && g[0].sent));
}

#[test]
fn another_game_by_the_same_id() {
    let b = Bench::new();
    b.send("a", &[b.load("one", 9), b.load("two", 9)]);
    b.step(Step::Done);
    let sent = |b: &Bench, id: &str| b.v().games.and_then(|g| g.iter().find(|g| g.id == id).map(|g| g.sent));
    until("sent", || sent(&b, "one") == Some(true));
    // deleted at the station
    b.p.games.lock().unwrap().retain(|g| g.id != "one");
    b.s().changed();
    until("gone", || sent(&b, "one").is_none());
    b.p.games.lock().unwrap().push(game("one"));
    b.s().changed();
    until("its own", || sent(&b, "one") == Some(false));
    assert_eq!(sent(&b, "two"), Some(true));
}
