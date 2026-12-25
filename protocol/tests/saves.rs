//! Customers' saves: from the desk to the stations and back, with faults on the way.
use pogue_arcade_protocol::events::What;
use pogue_arcade_protocol::keys::{Keys, Public};
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::customers::{Customers, GameSaves, NotGiven};
use pogue_arcade_protocol::saves::MOST_BYTES;
use pogue_arcade_protocol::station::*;
use pogue_arcade_protocol::wire;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A program with a folder for each session, and in it one for each game.
#[derive(Default)]
struct Program {
    dir: PathBuf,
    arcade: Mutex<Option<std::sync::Weak<Arcade>>>,
    known: OnceLock<()>,
    settings: Mutex<BTreeMap<String, Value>>,
    out: Mutex<Vec<Result<KeptNow, NotKept>>>,
}
impl Program {
    fn arcade(&self) -> Arc<Arcade> {
        until("it knows itself", || self.arcade.lock().unwrap().is_some());
        self.known.get_or_init(|| ());
        self.arcade.lock().unwrap().as_ref().unwrap().upgrade().expect("it runs")
    }
    fn root(&self, session: &str) -> PathBuf {
        self.dir.join(session)
    }
    fn keep(&self, session: &str) {
        let a = self.arcade();
        for g in std::fs::read_dir(self.root(session)).into_iter().flatten().flatten() {
            let game = g.file_name().to_string_lossy().into_owned();
            let saved = Saved { title: format!("The {game}"), game, made_with: "test 1".into() };
            self.out.lock().unwrap().push(a.keep_saves(session, &saved, &g.path()));
        }
        let s = self.settings.lock().unwrap().clone();
        let _ = a.keep_settings(session, &s);
    }
}
impl Station for Program {
    fn begin(&self, session: &str, _: bool) {
        std::fs::create_dir_all(self.root(session)).unwrap();
    }
    fn end(&self, session: &str) {
        self.keep(session);
        std::fs::remove_dir_all(self.root(session)).unwrap();
        self.settings.lock().unwrap().clear();
    }
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
    fn prepares(&self) -> bool {
        true
    }
    fn customers(&self) -> bool {
        true
    }
    fn prepare(&self, session: &str, _: How) {
        let a = self.arcade();
        if let Some(c) = a.customer(session) {
            *self.settings.lock().unwrap() = c.settings;
            for g in c.saves {
                for f in g.files {
                    let to = self.root(session).join(&g.game).join(&f.path);
                    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                    std::fs::copy(&f.file, &to).unwrap();
                }
            }
        }
        a.session_ready(session);
    }
    fn collect(&self, session: &str) {
        self.keep(session);
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!("pogue-arcade-saves-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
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

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Pc {
    a: Arc<Arcade>,
    p: Arc<Program>,
    dir: PathBuf,
}
impl Pc {
    fn new(dir: &Path, name: &str) -> Pc {
        let dir = dir.join(name);
        let p = Arc::new(Program { dir: dir.join("play"), ..Program::default() });
        let mut o = Options::new(dir.join("arcade"), name, "1");
        (o.port, o.announce) = (0, false);
        let a = Arc::new(Arcade::start(o, p.clone()).unwrap());
        *p.arcade.lock().unwrap() = Some(Arc::downgrade(&a));
        Pc { a, p, dir }
    }
    fn session(&self) -> String {
        self.a.status().session.map(|s| s.id).unwrap_or_default()
    }
    fn file(&self, game: &str, path: &str) -> PathBuf {
        self.p.root(&self.session()).join(game).join(path)
    }
    fn save(&self, game: &str, path: &str, data: &[u8]) {
        let f = self.file(game, path);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, data).unwrap();
    }
    fn load(&self, game: &str, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.file(game, path)).ok()
    }
    fn plays(&self) -> bool {
        self.a.status().state == State::Playing
    }
    fn end(&self) {
        self.a.command(&Command::EndSession).unwrap();
        until("the session is over", || !self.p.dir.exists() || std::fs::read_dir(&self.p.dir).unwrap().count() == 0);
    }
    fn waiting(&self) -> usize {
        self.a.status().saves.unwrap().waiting.len()
    }
}

fn desk(dir: &Path) -> Console {
    Console::open(&dir.join("desk"), "desk", Arc::new(|| {})).unwrap()
}
fn pair_at(pc: &Pc, port: u16, d: &Console) -> Public {
    let before: Vec<Public> = d.stations().iter().map(|s| s.key).collect();
    let Pairing::Code { code, .. } = pc.a.start_pairing() else { panic!() };
    d.pair(&format!("127.0.0.1:{port}"), &code).unwrap();
    let key = d.stations().iter().map(|s| s.key).find(|k| !before.contains(k)).unwrap();
    connected(d, &key);
    key
}
fn pair(pc: &Pc, d: &Console) -> Public {
    pair_at(pc, pc.a.port(), d)
}
fn view(d: &Console, key: &Public) -> View {
    d.stations().into_iter().find(|s| s.key == *key).unwrap()
}
fn connected(d: &Console, key: &Public) {
    until("connected", || {
        let v = view(d, key);
        v.link == Link::Connected && v.status.is_some_and(|s| s.saves.is_some())
    });
}
fn give(d: &Console, key: &Public, pc: &Pc, customer: &str) {
    let before = pc.session();
    // until its last session is known to be over
    until("given", || d.give_to(key, &pc.session(), 600, customer, false, false).is_ok());
    until("begun", || pc.session() != before && pc.plays());
}
fn game(c: &Customers, id: &str, game: &str) -> GameSaves {
    c.saves(id).into_iter().find(|g| g.game == game).unwrap_or_default()
}
fn kept(d: &Console, id: &str, name: &str) -> Option<Vec<u8>> {
    let mut all = None;
    d.customers().each_save(id, |s, at| {
        if s.game == name {
            all = std::fs::read(at(&s.files[0])).ok();
        }
        Ok(())
    }).unwrap();
    all
}
/// Files below a folder.
fn count(dir: &Path) -> usize {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| if f.path().is_dir() { count(&f.path()) } else { 1 }).sum()
}
fn noise(n: usize) -> Vec<u8> {
    let mut x = 88172645463325252u64;
    (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
}

#[test]
fn from_one_station_to_another() {
    let dir = Dir::new();
    let (a, b, d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    let (ka, kb) = (pair(&a, &d), pair(&b, &d));
    let mia = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &mia);
    let big = noise(3_000_000);
    a.save("ps2:1", "cards/1.mcd", &big);
    a.save("win", "Saved Games/ü/1.dat", b"level 1");
    a.save("win", "empty", b"");
    a.p.settings.lock().unwrap().insert("theme".into(), Value::Text("dark".into()));
    // at two stations at once they can't be
    assert_eq!(d.give_to(&kb, "", 60, &mia, false, true), Err(NotGiven::IsAt("a".into())));
    a.end();
    // it goes on by itself, once what they left there is here
    until("given", || d.give_to(&kb, "", 600, &mia, false, false).is_ok());
    until("begun", || b.plays());
    assert_eq!(b.load("ps2:1", "cards/1.mcd").unwrap(), big);
    assert_eq!(b.load("win", "Saved Games/ü/1.dat").unwrap(), b"level 1");
    assert_eq!(b.load("win", "empty").unwrap(), b"");
    assert_eq!(b.p.settings.lock().unwrap()["theme"], Value::Text("dark".into()));
    assert_eq!(b.a.status().left_secs.div_ceil(10), 60);
    b.save("win", "Saved Games/ü/1.dat", b"level 2");
    b.end();
    until("collected", || kept(&d, &mia, "win").is_some() && game(d.customers(), &mia, "win").versions.len() == 2 && b.waiting() == 0);
    let g = game(d.customers(), &mia, "win");
    assert!(g.asks.is_empty() && g.title == "The win" && g.room > 0);
    // nothing changed there
    assert_eq!(game(d.customers(), &mia, "ps2:1").versions.len(), 1);
    assert_eq!(d.customers().visits(&mia).len(), 2);
    assert_eq!(a.waiting(), 0);
    let told = |w: &dyn Fn(&What) -> bool| d.log().read(|l| l.iter().filter(|e| w(&e.what) && !e.session.is_empty()).count());
    assert_eq!((told(&|w| *w == What::CustomerCame), told(&|w| matches!(w, What::SavesSent { .. }))), (2, 2));
    // back to the first one, whose visitor finds nothing of theirs
    a.a.command(&Command::NewSession { secs: 60 }).unwrap();
    until("a visitor", || a.plays());
    assert_eq!(count(&a.p.root(&a.session())), 0);
    assert_eq!(a.a.keep_saves(&a.session(), &Saved { game: "win".into(), ..Saved::default() }, &a.dir), Err(NotKept::Visitor));
    a.end();
    // an earlier one counts again
    d.customers().choose(&mia, "win", g.versions[0].n).unwrap();
    give(&d, &ka, &a, &mia);
    assert_eq!(a.load("win", "Saved Games/ü/1.dat").unwrap(), b"level 1");
}

#[test]
fn a_visitor_becomes_one() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    let ka = pair(&a, &d);
    a.a.command(&Command::NewSession { secs: 600 }).unwrap();
    until("begun", || a.plays());
    a.save("g", "x", b"mine");
    let id = d.customers().add("Ana").unwrap();
    let s = a.session();
    until("asked", || d.keep_as(&ka, &s, &id, false).is_ok());
    // closed at the same moment
    until("known", || a.a.status().session.is_some_and(|s| s.customer.is_some()));
    a.end();
    until("kept", || kept(&d, &id, "g").as_deref() == Some(b"mine"));
    assert!(game(d.customers(), &id, "g").asks.is_empty());
    until("told", || a.waiting() == 0);
    // one that is over isn't theirs
    a.a.command(&Command::NewSession { secs: 600 }).unwrap();
    until("begun", || a.plays() && view(&d, &ka).status.unwrap().session.is_some());
    let other = d.customers().add("Bo").unwrap();
    d.keep_as(&ka, &s, &other, false).unwrap();
    until("refused", || d.customers().is_at(&other).is_none());
    assert!(d.customers().visits(&other).is_empty());
}

#[test]
fn the_desk_away_and_everything_started_again() {
    let dir = Dir::new();
    let (mut a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    let ka = pair(&a, &d);
    let id = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &id);
    drop(d);
    a.save("g", "x", b"one");
    a.p.keep(&a.session());
    a.save("g", "x", b"two");
    a.end();
    // somebody else plays meanwhile, and the station is started again
    a.a.command(&Command::NewSession { secs: 600 }).unwrap();
    until("a visitor", || a.plays());
    assert_eq!(a.waiting(), 1);
    drop(a);
    std::thread::sleep(Duration::from_millis(500));
    a = Pc::new(&dir.0, "a");
    assert_eq!(a.waiting(), 1);
    // it has another port now
    let d = desk(&dir.0);
    let Pairing::Code { code, .. } = a.a.start_pairing() else { panic!() };
    d.pair(&format!("127.0.0.1:{}", a.a.port()), &code).unwrap();
    until("collected", || kept(&d, &id, "g").as_deref() == Some(b"two") && a.waiting() == 0);
    assert_eq!(game(d.customers(), &id, "g").versions.len(), 1);
}

#[test]
fn changed_in_two_places() {
    let dir = Dir::new();
    let (a, b, d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    let (ka, kb) = (pair(&a, &d), pair(&b, &d));
    let id = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &id);
    a.save("g", "x", b"one");
    a.p.keep(&a.session());
    until("collected", || kept(&d, &id, "g").is_some());
    a.save("g", "x", b"two at a");
    // the cable is out: the station goes on
    let (port, dir_a) = (a.a.port(), a.dir.clone());
    drop(a);
    until("gone", || view(&d, &ka).link == Link::Gone);
    assert_eq!(d.give_to(&kb, "", 600, &id, false, false), Err(NotGiven::MayBeAt("a".into())));
    d.give_to(&kb, "", 600, &id, false, true).unwrap();
    until("begun", || b.plays());
    assert_eq!(b.load("g", "x").unwrap(), b"one");
    b.save("g", "x", b"two at b");
    b.end();
    until("collected", || kept(&d, &id, "g").as_deref() == Some(b"two at b"));
    let p = Arc::new(Program { dir: dir_a.join("play"), ..Program::default() });
    let mut o = Options::new(dir_a.join("arcade"), "a", "1");
    (o.port, o.announce) = (port, false);
    let s = Arc::new(Arcade::start(o, p.clone()).unwrap());
    *p.arcade.lock().unwrap() = Some(Arc::downgrade(&s));
    s.command(&Command::EndSession).unwrap();
    until("both are here", || !game(d.customers(), &id, "g").asks.is_empty());
    // nothing was put over the other
    assert_eq!(kept(&d, &id, "g").unwrap(), b"two at b");
    let g = game(d.customers(), &id, "g");
    // of a session its last one
    assert_eq!((g.versions.len(), g.asks.len()), (2, 1));
    until("it is in the log", || d.log().read(|l| l.iter().any(|e| matches!(e.what, What::SavesTwice { .. }))));
    d.customers().choose(&id, "g", g.asks[0]).unwrap();
    assert_eq!(kept(&d, &id, "g").unwrap(), b"two at a");
    assert!(game(d.customers(), &id, "g").asks.is_empty());
}

/// Between a desk and a station: breaks each connection after so many bytes.
fn frail(to: u16, breaks: Arc<AtomicU64>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || for a in l.incoming().flatten() {
        let Ok(b) = TcpStream::connect(("127.0.0.1", to)) else { continue };
        for (mut from, mut into) in [(a.try_clone().unwrap(), b.try_clone().unwrap()), (b, a)] {
            let breaks = breaks.clone();
            std::thread::spawn(move || {
                let (mut n, mut buf) = (0, [0; 16384]);
                while let Ok(k @ 1..) = from.read(&mut buf) {
                    n += k as u64;
                    if n > breaks.load(SeqCst) || into.write_all(&buf[..k]).is_err() {
                        break;
                    }
                }
                let _ = (from.shutdown(Shutdown::Both), into.shutdown(Shutdown::Both));
            });
        }
    });
    port
}

#[test]
fn a_connection_that_breaks_all_the_time() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    let breaks = Arc::new(AtomicU64::new(u64::MAX));
    let ka = pair_at(&a, frail(a.a.port(), breaks.clone()), &d);
    let id = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &id);
    let big = noise(1_500_000);
    a.save("g", "big", &big);
    for i in 0..20 {
        a.save("g", &format!("small/{i}"), format!("{i}").as_bytes());
    }
    breaks.store(400_000, SeqCst);
    a.end();
    until("collected", || kept(&d, &id, "g").is_some() && a.waiting() == 0);
    // a station that has nothing of it any more
    let _ = std::fs::remove_dir_all(a.dir.join("arcade/saves").join(&id).join("files"));
    std::fs::create_dir(a.dir.join("arcade/saves").join(&id).join("files")).unwrap();
    give(&d, &ka, &a, &id);
    assert_eq!(a.load("g", "big").unwrap(), big);
    assert_eq!(a.load("g", "small/19").unwrap(), b"19");
    assert_eq!(a.a.status().left_secs.div_ceil(10), 60);
}

#[test]
fn deleted_while_they_play() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    let ka = pair(&a, &d);
    let id = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &id);
    a.save("g", "x", b"one");
    a.p.keep(&a.session());
    until("collected", || kept(&d, &id, "g").is_some());
    d.drop_customer(&id).unwrap();
    until("the station knows", || a.a.status().session.unwrap().customer.is_none());
    assert!(a.plays());
    a.save("g", "x", b"two");
    a.end();
    assert_eq!((count(&a.dir.join("arcade/saves")), a.waiting()), (0, 0));
    assert!(!dir.0.join("desk/customers").join(&id).exists());
    assert!(d.customers().get(&id).is_none());
    // and after both were started again
    drop(d);
    assert!(desk(&dir.0).customers().get(&id).is_none());
}

#[test]
fn what_isnt_a_save_stays_out() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    let ka = pair(&a, &d);
    let id = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &id);
    std::fs::write(dir.0.join("secret"), b"secret").unwrap();
    a.save("g", "good", b"good");
    a.save("g", "run.exe", b"x");
    a.save("g", "hidden.dat", b"MZ\x90\0a program");
    a.save("g", "elf", b"\x7fELF...");
    std::os::unix::fs::symlink(dir.0.join("secret"), a.file("g", "link")).unwrap();
    std::os::unix::fs::symlink(&dir.0, a.file("g", "folder")).unwrap();
    rustix::fs::mknodat(rustix::fs::CWD, a.file("g", "pipe"), rustix::fs::FileType::Fifo, rustix::fs::Mode::RWXU, 0).unwrap();
    let r = a.a.keep_saves(&a.session(), &Saved { game: "g".into(), ..Saved::default() }, &a.file("g", "")).unwrap();
    let mut out = r.left_out.clone();
    out.sort();
    assert_eq!(out, ["elf", "folder", "hidden.dat", "link", "pipe", "run.exe"]);
    assert_eq!((r.files, r.changed), (1, true));
    assert!(!a.a.keep_saves(&a.session(), &Saved { game: "g".into(), ..Saved::default() }, &a.file("g", "")).unwrap().changed);
    until("collected", || kept(&d, &id, "g").as_deref() == Some(b"good"));
    // more than the owner allows
    let f = std::fs::File::create(a.file("g", "large")).unwrap();
    f.set_len(MOST_BYTES + 1).unwrap();
    assert_eq!(a.a.keep_saves(&a.session(), &Saved { game: "g".into(), ..Saved::default() }, &a.file("g", "")), Err(NotKept::TooLarge));
    assert!(a.a.keep_saves(&a.session(), &Saved { game: "../g\n".into(), ..Saved::default() }, &a.file("g", "")).is_err());
}

#[test]
fn a_file_that_went_bad_at_the_station() {
    let dir = Dir::new();
    let (a, b, d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    let ka = pair(&a, &d);
    let id = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &id);
    a.save("g", "x", b"one");
    a.end();
    until("collected", || kept(&d, &id, "g").is_some() && a.waiting() == 0);
    drop(a);
    // the same length, other bytes: the disk lost it
    for f in std::fs::read_dir(dir.0.join("a/arcade/saves").join(&id).join("files")).unwrap().flatten() {
        let n = f.metadata().unwrap().len();
        std::fs::write(f.path(), vec![0; n as usize]).unwrap();
    }
    let a = Pc::new(&dir.0, "a");
    let d2 = d;
    let Pairing::Code { code, .. } = a.a.start_pairing() else { panic!() };
    d2.pair(&format!("127.0.0.1:{}", a.a.port()), &code).unwrap();
    connected(&d2, &ka);
    give(&d2, &ka, &a, &id);
    assert_eq!(a.load("g", "x").unwrap(), b"one");
    drop(b);
}

/// One that says what it likes: it has the station's key, and nothing of what it says is so.
#[test]
fn a_station_that_lies() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    let ka = pair(&a, &d);
    let (mia, ana) = (d.customers().add("Mia").unwrap(), d.customers().add("Ana").unwrap());
    give(&d, &ka, &a, &mia);
    a.save("g", "x", b"mia's");
    a.end();
    until("collected", || kept(&d, &mia, "g").is_some());
    // it says that Ana is there
    let s = Command::NewSessionOf { secs: 60, customer: Who { id: ana.clone(), name: "Ana".into(), most: MOST_BYTES, desk: String::new() }, name: "Ana".into(), fixed: false };
    a.a.command(&s).unwrap();
    until("the desk has heard", || view(&d, &ka).status.unwrap().session.is_some_and(|s| s.customer.is_some()));
    std::thread::sleep(Duration::from_secs(2));
    assert!(d.customers().is_at(&ana).is_none() && d.customers().visits(&ana).is_empty());
    assert_eq!(a.a.status().state, State::Preparing);
    // one that isn't paired gets no answer
    let c = TcpStream::connect(("127.0.0.1", a.a.port())).unwrap();
    let keys = Keys::load(&dir.0.join("other.key")).unwrap();
    assert!(wire::talk(c, &keys, &ka, Instant::now() + Duration::from_secs(2)).is_err());
}

#[test]
fn without_the_desk_it_says_so() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    let ka = pair(&a, &d);
    let id = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &id);
    a.save("g", "x", b"one");
    a.end();
    until("collected", || kept(&d, &id, "g").is_some() && a.waiting() == 0);
    drop(d);
    let s = Command::NewSessionOf { secs: 600, customer: Who { id: id.clone(), name: "Mia".into(), most: MOST_BYTES, desk: Keys::load(&dir.0.join("desk/owner.key")).map(|k| k.public.iter().map(|b| format!("{b:02x}")).collect()).unwrap() }, name: "Mia".into(), fixed: false };
    a.a.command(&s).unwrap();
    until("it says so", || a.a.status().preparing.is_some_and(|p| p.failed == Some(NotReady::NoDesk)));
    assert_eq!((a.a.status().state, a.a.status().left_secs), (State::Preparing, 600));
    // without them: what this session saves is a version of its own
    a.a.command(&Command::StartAnyway).unwrap();
    until("begun", || a.plays());
    assert_eq!(a.load("g", "x"), None);
    a.save("g", "x", b"anew");
    a.end();
    assert_eq!(a.waiting(), 1);
}

/// Both programs are ended at any moment, again and again: nothing that was kept at the station is lost, and nothing comes twice.
#[test]
fn both_ended_at_any_moment() {
    let dir = Dir::new();
    let mut a = Pc::new(&dir.0, "a");
    let mut d = Some(desk(&dir.0));
    let proxy = Arc::new(AtomicU64::new(a.a.port() as u64));
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let to = proxy.clone();
    std::thread::spawn(move || for c in l.incoming().flatten() {
        let Ok(b) = TcpStream::connect(("127.0.0.1", to.load(SeqCst) as u16)) else { continue };
        for (mut from, mut into) in [(c.try_clone().unwrap(), b.try_clone().unwrap()), (b, c)] {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut from, &mut into);
                let _ = (from.shutdown(Shutdown::Both), into.shutdown(Shutdown::Both));
            });
        }
    });
    let ka = pair_at(&a, port, d.as_ref().unwrap());
    let id = d.as_ref().unwrap().customers().add("Mia").unwrap();
    give(d.as_ref().unwrap(), &ka, &a, &id);
    let mut last = vec![];
    for i in 0..12u64 {
        last = noise(400_000 + i as usize);
        a.save("g", "x", &last);
        a.save("g", "n", i.to_string().as_bytes());
        a.p.keep(&a.session());
        std::thread::sleep(Duration::from_millis(i * 37 % 400));
        if i % 2 == 0 {
            drop(d.take());
            std::thread::sleep(Duration::from_millis(50));
            d = Some(desk(&dir.0));
        } else {
            drop(a);
            std::thread::sleep(Duration::from_millis(400));
            a = Pc::new(&dir.0, "a");
            proxy.store(a.a.port() as u64, SeqCst);
        }
        assert_eq!(a.load("g", "x").unwrap(), last);
    }
    a.p.keep(&a.session());
    let d = d.unwrap();
    until("collected", || a.waiting() == 0 && {
        let mut all = vec![];
        d.customers().each_save(&id, |s, at| { all = std::fs::read(at(s.files.iter().find(|f| f.path == "x").unwrap())).unwrap(); Ok(()) }).unwrap();
        all == last
    });
    let g = game(d.customers(), &id, "g");
    assert_eq!((g.versions.len(), g.asks.len()), (1, 0));
    // nothing is left of what was replaced: two files and their list
    assert_eq!(count(&dir.0.join("desk/customers").join(&id)), 3 + 2);
}

#[test]
fn versions_stay_and_old_ones_go() {
    let dir = Dir::new();
    let c = Customers::open(dir.0.join("c")).unwrap();
    let id = c.add("  Mia\u{202e} ").unwrap();
    assert_eq!(c.get(&id).unwrap().name, "Mia");
    let root = dir.0.join("g");
    std::fs::create_dir(&root).unwrap();
    for i in 0..14 {
        std::fs::write(root.join("x"), format!("{i}")).unwrap();
        c.take_in(&id, &Saved { game: "g".into(), title: "G".into(), made_with: String::new() }, &root).unwrap();
        if i == 2 {
            c.choose(&id, "g", game(&c, &id, "g").versions[0].n).unwrap();
        }
    }
    let g = game(&c, &id, "g");
    assert_eq!((g.versions.len(), g.now, g.asks.len()), (10, g.versions.last().map(|v| v.n), 0));
    // read again as it was
    drop(c);
    let c = Customers::open(dir.0.join("c")).unwrap();
    assert_eq!(game(&c, &id, "g"), g);
    c.drop_game(&id, "g").unwrap();
    assert!(c.saves(&id).is_empty() && count(&dir.0.join("c").join(&id)) == 2);
    assert!(c.add("\n ").is_err());
}

#[test]
fn nothing_of_their_name_is_left() {
    use pogue_arcade_protocol::events::{keep, player, FORMER};
    let dir = Dir::new();
    let (a, b, d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    let (ka, kb) = (pair(&a, &d), pair(&b, &d));
    let (id, bo) = (d.customers().add("Miranda").unwrap(), d.customers().add("Bo").unwrap());
    give(&d, &ka, &a, &id);
    give(&d, &kb, &b, &bo);
    let (ea, eb) = (a.dir.join("arcade"), b.dir.join("arcade"));
    player(&ea, "Miranda").unwrap();
    player(&eb, "Bo").unwrap();
    keep(&ea, What::Launched { game: "Miranda's game".into(), kind: "windows".into(), with: vec!["Bo".into()] }).unwrap();
    keep(&eb, What::Launched { game: "x".into(), kind: "windows".into(), with: vec!["Miranda".into()] }).unwrap();
    keep(&eb, What::Invited { to: vec!["Miranda".into(), "Cy".into()], game: "x".into() }).unwrap();
    until("told", || d.log().read(|l| l.iter().filter(|e| matches!(e.what, What::Launched { .. } | What::Invited { .. })).count() == 3));
    assert_eq!(d.customer_stats()[&bo].with["Miranda"], 1);
    assert_eq!(d.customer_stats()[&id].games["Miranda's game"].starts, 1);
    a.end();
    until("over", || d.customers().is_at(&id).is_none());
    d.drop_customer(&id).unwrap();
    d.log().read(|l| {
        assert!(!l.iter().any(|e| e.player == "Miranda"));
        assert!(l.iter().any(|e| e.player == FORMER && matches!(&e.what, What::Launched { game, .. } if game == "Miranda's game")));
        assert!(l.iter().any(|e| e.player == "Bo" && matches!(&e.what, What::Invited { to, .. } if *to == [FORMER, "Cy"])));
    });
    assert!(d.customer_stats()[&bo].with.is_empty());
    // on the disk neither, but for the name of a game
    fn look(dir: &Path) {
        for f in std::fs::read_dir(dir).unwrap().flatten() {
            if f.path().is_dir() {
                look(&f.path());
            } else {
                let b = String::from_utf8_lossy(&std::fs::read(f.path()).unwrap()).replace("Miranda's game", "");
                assert!(!b.contains("Miranda"), "{}", f.path().display());
            }
        }
    }
    look(&dir.0.join("desk"));
}

/// `SMALL`: a file system of its own with 2 GB.
#[test]
#[ignore]
fn full_disks() {
    let small = PathBuf::from(std::env::var("SMALL").unwrap());
    let filler = small.join("filler");
    let fill = |leave: u64| {
        let _ = std::fs::remove_file(&filler);
        let mut f = std::fs::File::create(&filler).unwrap();
        let block = vec![1u8; 1 << 20];
        let out = std::process::Command::new("df").args(["-B1M", "--output=avail"]).arg(&small).output().unwrap();
        let free: u64 = String::from_utf8(out.stdout).unwrap().split_whitespace().last().unwrap().parse().unwrap();
        for _ in 0..free.checked_sub(leave).unwrap() {
            f.write_all(&block).unwrap();
        }
    };
    let dir = Dir::new();
    let big = noise(200 << 20);
    {
        // the desk's is full: what was saved waits at the station
        let (a, d) = (Pc::new(&dir.0, "a"), desk(&small));
        let ka = pair(&a, &d);
        let mia = d.customers().add("Mia").unwrap();
        give(&d, &ka, &a, &mia);
        fill(1100);
        a.save("win", "big", &big);
        a.end();
        std::thread::sleep(Duration::from_secs(5));
        assert_eq!((a.waiting(), kept(&d, &mia, "win")), (1, None));
        std::fs::remove_file(&filler).unwrap();
        until("it came", || a.waiting() == 0);
        assert!(kept(&d, &mia, "win").unwrap() == big);
    }
    {
        // the station's is full: it says so, and begins once there is room
        let (d, b) = (desk(&dir.0), Pc::new(&small.join("b"), "b"));
        let kb = pair(&b, &d);
        let kim = d.customers().add("Kim").unwrap();
        give(&d, &kb, &b, &kim);
        b.save("win", "big", &big);
        b.end();
        until("it came", || b.waiting() == 0 && kept(&d, &kim, "win").is_some());
        // another station wrote it since, so that it isn't here
        let a = Pc::new(&dir.0, "c");
        let ka = pair(&a, &d);
        give(&d, &ka, &a, &kim);
        let mut other = big.clone();
        other.iter_mut().for_each(|x| *x ^= 0x55);
        a.save("win", "big", &other);
        a.end();
        until("it came", || a.waiting() == 0 && kept(&d, &kim, "win").is_some_and(|x| x == other));
        fill(560);
        until("given", || d.give_to(&kb, "", 600, &kim, false, false).is_ok());
        let why = || b.a.status().preparing.and_then(|p| p.failed);
        until("it says so", || why() == Some(NotReady::NoRoom));
        std::fs::remove_file(&filler).unwrap();
        b.a.command(&Command::TryAgain).unwrap();
        until("it plays", || b.plays());
        assert!(b.load("win", "big").unwrap() == other);
        // and what can't be written there is said to the program
        fill(100);
        b.p.out.lock().unwrap().clear();
        let mut third = big.clone();
        third.iter_mut().for_each(|x| *x ^= 0xaa);
        let from = dir.0.join("third");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("big"), &third).unwrap();
        let r = b.a.keep_saves(&b.session(), &Saved { game: "win".into(), title: "W".into(), made_with: String::new() }, &from);
        assert_eq!(r, Err(NotKept::NoRoom));
        std::fs::remove_file(&filler).unwrap();
        assert!(b.a.keep_saves(&b.session(), &Saved { game: "win".into(), title: "W".into(), made_with: String::new() }, &from).unwrap().changed);
        until("it came", || kept(&d, &kim, "win").is_some_and(|x| x == third));
    }
}

/// Through a slow line, there and back: the desk goes on hearing from the station, and it does what it is told.
#[test]
#[ignore]
fn two_gigabytes_through_a_slow_line() {
    let dir = Dir::new();
    let (a, b, d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    let (ka, kb) = (pair(&a, &d), pair(&b, &d));
    let mia = d.customers().add("Mia").unwrap();
    give(&d, &ka, &a, &mia);
    let some = noise(20 << 20);
    for g in 0..2u8 {
        for f in 0..49u8 {
            let one: Vec<u8> = some.iter().map(|x| x ^ (f + 1 + g * 100)).collect();
            a.save(&format!("g{g}"), &format!("{f}"), &one);
        }
    }
    let t = Instant::now();
    a.end();
    let slowest = Mutex::new(Duration::ZERO);
    let answers = |pc: &Pc, key: &Public| {
        // a message, and how long until it is known to have been taken
        let from = Instant::now();
        assert!(d.give(key, None, Command::Message { text: "Hello".into() }));
        while view(&d, key).waiting {
            assert!(from.elapsed() < Duration::from_secs(8), "the order wasn't answered");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = pc;
        let mut s = slowest.lock().unwrap();
        *s = (*s).max(from.elapsed());
    };
    while a.waiting() > 0 {
        assert!(t.elapsed() < Duration::from_secs(900));
        answers(&a, &ka);
        std::thread::sleep(Duration::from_millis(300));
    }
    eprintln!("back: {:?}, the slowest answer {:?}", t.elapsed(), slowest.lock().unwrap());
    *slowest.lock().unwrap() = Duration::ZERO;
    let t = Instant::now();
    until("given", || d.give_to(&kb, "", 600, &mia, false, false).is_ok());
    while !b.plays() {
        assert!(t.elapsed() < Duration::from_secs(900));
        answers(&b, &kb);
        std::thread::sleep(Duration::from_millis(300));
    }
    eprintln!("there: {:?}, the slowest answer {:?}, {} s given", t.elapsed(), slowest.lock().unwrap(), b.a.status().left_secs);
    assert!(b.a.status().left_secs > 595);
    let one: Vec<u8> = some.iter().map(|x| x ^ (48 + 1 + 100)).collect();
    assert!(b.load("g1", "48").unwrap() == one);
}

/// Stations that couldn't be reached when a customer was deleted tell the desk later what happened before.
#[test]
fn told_after_they_were_deleted() {
    use pogue_arcade_protocol::events::{keep, player, FORMER};
    let dir = Dir::new();
    let (a, b, mut d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    let breaks = Arc::new(AtomicU64::new(u64::MAX));
    let (ka, kb) = (pair_at(&a, frail(a.a.port(), breaks.clone()), &d), pair_at(&b, frail(b.a.port(), breaks.clone()), &d));
    let (id, bo) = (d.customers().add("Miranda").unwrap(), d.customers().add("Bo").unwrap());
    give(&d, &ka, &a, &id);
    give(&d, &kb, &b, &bo);
    breaks.store(0, SeqCst);
    until("cut off", || [ka, kb].iter().all(|k| view(&d, k).link != Link::Connected));
    let (ea, eb) = (a.dir.join("arcade"), b.dir.join("arcade"));
    let plays = |with: &str| What::Launched { game: "x".into(), kind: "windows".into(), with: vec![with.into(), "Cy".into()] };
    player(&ea, "Miranda").unwrap();
    keep(&ea, plays("Bo")).unwrap();
    keep(&ea, What::Renamed { from: "Miranda".into(), to: "Mimi".into(), by_desk: false }).unwrap();
    player(&ea, "Mimi").unwrap();
    keep(&ea, plays("Bo")).unwrap();
    player(&eb, "Bo").unwrap();
    keep(&eb, plays("Miranda")).unwrap();
    d.drop_customer(&id).unwrap();
    drop(d);
    d = desk(&dir.0);
    breaks.store(u64::MAX, SeqCst);
    until("told", || d.log().read(|l| l.iter().filter(|e| matches!(e.what, What::Launched { .. })).count() == 3));
    d.log().read(|l| {
        let all = format!("{l:?}");
        assert!(!all.contains("Miranda") && !all.contains("Mimi"), "{all}");
        assert_eq!(l.iter().filter(|e| e.player == FORMER && matches!(e.what, What::Launched { .. })).count(), 2);
        assert!(l.iter().any(|e| e.player == "Bo" && matches!(&e.what, What::Launched { with, .. } if *with == [FORMER, "Cy"])));
    });
    assert_eq!(d.customer_stats()[&bo].with.keys().collect::<Vec<_>>(), ["Cy"]);
}
