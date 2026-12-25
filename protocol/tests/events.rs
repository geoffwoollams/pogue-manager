//! The log: from a station to the desk, and whose doings they were.
mod left;
use pogue_arcade_protocol::events::{self, What, MOST};
use pogue_arcade_protocol::journal::Entry;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::station::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Pogue {
    dir: PathBuf,
    said: Mutex<Vec<String>>,
    player: Mutex<Option<Player>>,
}
impl Pogue {
    fn say(&self, s: String) {
        self.said.lock().unwrap().push(s);
    }
    fn name(&self, name: &str) {
        events::player(&self.dir, name).unwrap();
        *self.player.lock().unwrap() = Some(Player { name: name.into(), ..Player::default() });
    }
}
impl Station for Pogue {
    fn begin(&self, _: &str, fresh: bool) {
        self.say(format!("begin {fresh}"));
        self.name("PC 1");
    }
    fn end(&self, _: &str) {
        self.say("end".into());
        events::keep(&self.dir, What::LobbyClosed { game: "Tux".into() }).unwrap();
        *self.player.lock().unwrap() = None;
        events::player(&self.dir, "PC 1").unwrap();
    }
    fn lock(&self, why: State) {
        self.say(format!("lock {why:?}"));
    }
    fn unlock(&self) {
        self.say("unlock".into());
    }
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
    fn player(&self) -> Option<Player> {
        self.player.lock().unwrap().clone()
    }
    fn rename(&self, name: &str, fixed: bool) -> Result<String, String> {
        self.say(format!("rename {name} {fixed}"));
        self.name(name);
        self.player.lock().unwrap().as_mut().unwrap().fixed = fixed;
        Ok(name.into())
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = left::temp("pogue-arcade-events-").join(format!("pogue-arcade-events-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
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
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn station(dir: &Path, port: u16) -> (Arcade, Arc<Pogue>) {
    let p = Arc::new(Pogue { dir: dir.into(), said: Mutex::default(), player: Mutex::default() });
    let mut o = Options::new(dir.into(), "PC 1", "1");
    (o.port, o.announce) = (port, false);
    (Arcade::start(o, p.clone()).unwrap(), p)
}
fn desk(dir: &Path) -> Console {
    Console::open(dir, "desk", Arc::new(|| {})).unwrap()
}
fn pair(s: &Arcade, d: &Console) {
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    d.pair(&format!("127.0.0.1:{}", s.port()), &code).unwrap();
}
fn all(d: &Console) -> Vec<Entry> {
    d.log().read(|l| l.iter().map(|e| (**e).clone()).collect())
}
/// Without what the desk wrote by itself.
fn told(d: &Console) -> Vec<Entry> {
    all(d).into_iter().filter(|e| !matches!(e.what, What::StationAdded | What::WentAway | What::CameBack)).collect()
}
fn launched(n: usize) -> What {
    What::Launched { game: format!("Game {n}"), kind: "dos".into(), with: vec![] }
}
fn number(e: &Entry) -> usize {
    match &e.what {
        What::Launched { game, .. } => game[5..].parse().unwrap(),
        w => panic!("{w:?}"),
    }
}

#[test]
fn a_visitor_and_the_next() {
    let d = Dir::new();
    let (s, p) = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, &c);
    let key = c.stations()[0].key;
    until("connected", || c.stations()[0].link == Link::Connected);
    assert!(c.give(&key, None, Command::NewSessionFor { secs: 600, name: "Kiri".into(), fixed: true }));
    until("her name", || c.stations()[0].status.as_ref().unwrap().player == Some(Player { name: "Kiri".into(), asks: false, fixed: true }));
    assert_eq!(*p.said.lock().unwrap(), ["lock Free", "begin true", "rename Kiri true", "unlock"]);
    let tell = |w| events::keep(&d.station(), w).unwrap();
    tell(launched(1));
    tell(What::Invited { to: vec!["Alex".into(), "Sam".into()], game: "Tux".into() });
    assert!(c.give(&key, None, Command::AddTime { secs: 60 }));
    assert!(c.give(&key, None, Command::Lock));
    assert!(c.give(&key, None, Command::Unlock));
    assert!(c.give(&key, None, Command::NewSession { secs: 600 }));
    until("the next one", || p.said.lock().unwrap().iter().filter(|s| *s == "unlock").count() == 3);
    // the game was killed with the session: it says so when the next visitor is there
    tell(What::Ended { game: "Game 1".into(), kind: "dos".into(), secs: 100 });
    p.name("Alex");
    tell(launched(2));
    assert!(c.give(&key, None, Command::EndSession));
    until("all", || told(&c).last().is_some_and(|e| e.what == What::LobbyClosed { game: "Tux".into() }) && told(&c).len() == 13);
    let e = told(&c);
    let names: Vec<&str> = e.iter().map(|e| e.player.as_str()).collect();
    let is: Vec<What> = e.iter().map(|e| e.what.clone()).collect();
    use What::*;
    let tux = || "Tux".to_string();
    assert_eq!(is, [
        SessionBegan { secs: 600 }, launched(1), Invited { to: vec!["Alex".into(), "Sam".into()], game: tux() }, TimeAdded { secs: 60 }, Locked, Unlocked, SessionEnded, SessionBegan { secs: 600 },
        LobbyClosed { game: tux() }, Ended { game: "Game 1".into(), kind: "dos".into(), secs: 100 }, launched(2), SessionEnded, LobbyClosed { game: tux() },
    ]);
    assert_eq!(names, ["", "Kiri", "Kiri", "Kiri", "Kiri", "Kiri", "Kiri", "", "Kiri", "Kiri", "Alex", "Alex", "Alex"]);
    let (first, second) = (&e[0].session, &e[7].session);
    assert!(!first.is_empty() && !second.is_empty() && first != second);
    assert!(e.iter().all(|x| x.session == *if x.player == "Alex" || x.when == e[7].when && x.player.is_empty() { second } else { first }));
    // nobody is there
    tell(WrongCode);
    until("that too", || told(&c).last().is_some_and(|e| e.what == WrongCode && e.session.is_empty() && e.player == "PC 1"));
    assert!(c.give(&key, None, Command::Rename { name: "X".into(), fixed: false }));
    until("refused", || c.events().iter().any(|e| matches!(e, Event::Done { refused: Some(Refusal::NoSession), .. })));
}

/// Nothing is missing and nothing comes twice, whoever of the two is off meanwhile.
#[test]
fn off_and_on_again() {
    let d = Dir::new();
    let (mut s, _) = station(&d.station(), 0);
    let mut c = desk(&d.0.join("desk"));
    pair(&s, &c);
    let port = s.port();
    let mut n = 0;
    for round in 0..4 {
        for _ in 0..150 {
            events::keep(&d.station(), launched(n)).unwrap();
            n += 1;
        }
        match round {
            0 => {
                drop(c);
                c = desk(&d.0.join("desk"));
            }
            1 => {
                drop(s);
                s = station(&d.station(), port).0;
            }
            2 => c.log().clear().unwrap(),
            _ => {}
        }
        until("all", || told(&c).last().is_some_and(|e| number(e) == n - 1));
    }
    let numbers: Vec<usize> = told(&c).iter().map(number).collect();
    let first = numbers[0];
    // some of the third round may have come before it was cleared
    assert!((300..=450).contains(&first), "{first}");
    assert_eq!(numbers, (first..n).collect::<Vec<_>>());
    std::thread::sleep(Duration::from_secs(1));
    // the station keeps none that are there
    assert_eq!(std::fs::read(d.station().join("events/log")).unwrap().len(), 0);
    c.log().clear().unwrap();
    drop(c);
    let c = desk(&d.0.join("desk"));
    until("read", || c.log().is_ready() && c.stations()[0].link == Link::Connected);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(told(&c), []);
}

#[test]
fn more_than_are_kept() {
    let d = Dir::new();
    let more = 6000;
    for n in 0..more {
        events::keep(&d.station(), launched(n)).unwrap();
    }
    let (s, _) = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, &c);
    until("the last", || told(&c).last().is_some_and(|e| number(e) == more - 1));
    let all = told(&c);
    let What::Lost { count } = all[0].what else { panic!("{:?}", all[0]) };
    assert_eq!(count as usize, number(&all[1]));
    assert_eq!(all.len() - 1 + count as usize, more);
    assert!(all.len() as u64 > MOST);
}

#[test]
fn many_programs_at_once() {
    let d = Dir::new();
    let (s, _) = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, &c);
    std::thread::scope(|t| {
        for a in 0..8 {
            let dir = d.station();
            t.spawn(move || (0..100).for_each(|n| events::keep(&dir, launched(a * 100 + n)).unwrap()));
        }
    });
    until("all", || told(&c).len() >= 800);
    let mut n: Vec<usize> = told(&c).iter().map(number).collect();
    n.sort_unstable();
    assert_eq!(n, (0..800).collect::<Vec<_>>());
}

#[test]
fn two_desks() {
    let d = Dir::new();
    let (s, _) = station(&d.station(), 0);
    let (a, b) = (desk(&d.0.join("a")), desk(&d.0.join("b")));
    pair(&s, &a);
    pair(&s, &b);
    drop(b);
    (0..300).for_each(|n| events::keep(&d.station(), launched(n)).unwrap());
    until("one", || told(&a).len() == 300);
    let b = desk(&d.0.join("b"));
    until("and the other", || told(&b).len() == 300);
    assert!(told(&b).iter().enumerate().all(|(i, e)| number(e) == i));
}

/// A line that is cut or damaged loses only itself, at both ends.
#[test]
fn damaged_lines() {
    use std::io::Write;
    let d = Dir::new();
    let harm = |f: PathBuf| std::fs::OpenOptions::new().append(true).open(f).unwrap().write_all(b"{\"n\":7,\xff\n\n{\"n\": 99, \"at\"").unwrap();
    events::keep(&d.station(), launched(0)).unwrap();
    harm(d.station().join("events/log"));
    events::keep(&d.station(), launched(1)).unwrap();
    let (s, _) = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, &c);
    until("both", || told(&c).len() == 2);
    drop(c);
    harm(d.0.join("desk/log/00000001.log"));
    let c = desk(&d.0.join("desk"));
    events::keep(&d.station(), launched(2)).unwrap();
    until("three", || told(&c).len() == 3);
    drop(c);
    let c = desk(&d.0.join("desk"));
    until("read", || c.log().is_ready());
    assert_eq!(told(&c).iter().map(number).collect::<Vec<_>>(), [0, 1, 2]);
    // without its numbers the station begins anew, and nothing comes twice
    std::fs::write(d.station().join("events/kept.json"), "{").unwrap();
    events::keep(&d.station(), launched(3)).unwrap();
    until("four", || told(&c).len() == 4);
}

/// From a newer station.
#[test]
fn what_this_version_does_not_know() {
    let d = Dir::new();
    events::keep(&d.station(), What::Paused).unwrap();
    let f = d.station().join("events/log");
    let s = std::fs::read_to_string(&f).unwrap().replace(r#"{"what":"paused"}"#, r#"{"what":"flew","height":[3,{"x":1}]}"#);
    assert!(s.contains("flew"));
    std::fs::write(&f, s).unwrap();
    let (s, _) = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, &c);
    until("it", || told(&c).iter().any(|e| e.what == What::Other { name: "flew".into() }));
}

/// A script that runs again while the station's program is open has its answer at once.
#[test]
fn a_setup_file_given_again() {
    use pogue_arcade_protocol::setup::{take, NoSetup};
    let d = Dir::new();
    let c = desk(&d.0.join("desk"));
    let soon = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 600;
    let file = d.0.join("setup.json");
    std::fs::write(&file, c.new_setup(soon, None, false).unwrap().1).unwrap();
    take(&d.station(), &file, None).unwrap();
    let (s, _) = station(&d.station(), 0);
    let began = Instant::now();
    take(&d.station(), &file, None).unwrap();
    assert!(c.join_at(&format!("127.0.0.1:{}", s.port())));
    assert_eq!(take(&d.station(), &file, None), Err(NoSetup::HasOwner { same: true }));
    assert!(began.elapsed() < Duration::from_secs(4));
}

/// As after another start of the computer.
fn restarted(station: &Path) {
    let f = station.join("events/kept.json");
    let mut k: serde_json::Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
    k["boot"] = "another".into();
    std::fs::write(f, k.to_string()).unwrap();
}
fn numbers(d: &Console) -> Vec<usize> {
    told(d).iter().map(number).collect()
}

#[test]
fn a_power_cut() {
    let d = Dir::new();
    let (s, _) = station(&d.station(), 0);
    let (c, other) = (desk(&d.0.join("desk")), desk(&d.0.join("other")));
    pair(&s, &c);
    pair(&s, &other);
    // one that is off: the lines stay in the file
    drop(other);
    let port = s.port();
    (0..10).for_each(|n| events::keep(&d.station(), launched(n)).unwrap());
    until("ten", || told(&c).len() == 10);
    let log = d.station().join("events/log");
    let on_disk = std::fs::read(&log).unwrap();
    (10..20).for_each(|n| events::keep(&d.station(), launched(n)).unwrap());
    until("twenty", || told(&c).len() == 20 && std::fs::read_to_string(d.station().join("events/kept.json")).unwrap().contains(":20"));
    drop(s);
    // the last ten never came to the disk
    std::fs::write(&log, on_disk).unwrap();
    restarted(&d.station());
    let _s = station(&d.station(), port);
    (20..35).for_each(|n| events::keep(&d.station(), launched(n)).unwrap());
    until("all of them", || told(&c).len() >= 35);
    assert_eq!(numbers(&c), (0..35).collect::<Vec<_>>());
}

#[test]
fn a_disk_that_is_put_back() {
    let d = Dir::new();
    let (s, _) = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, &c);
    let port = s.port();
    events::keep(&d.station(), launched(0)).unwrap();
    until("one", || told(&c).len() == 1);
    drop(s);
    let image = d.0.join("image");
    let copy = |a: &Path, b: &Path| assert!(std::process::Command::new("cp").arg("-a").arg(a).arg(b).status().unwrap().success());
    copy(&d.station(), &image);
    for day in 0..3 {
        // the one that was stopped is there for a moment longer, and would make the folder again
        until("that it ended", || std::fs::File::open(d.station().join("lock")).unwrap().try_lock().is_ok());
        std::fs::remove_dir_all(d.station()).unwrap();
        copy(&image, &d.station());
        restarted(&d.station());
        let (s, _) = station(&d.station(), port);
        (1..=20).for_each(|n| events::keep(&d.station(), launched(day * 20 + n)).unwrap());
        until("the day's", || numbers(&c).contains(&(day * 20 + 20)));
        drop(s);
    }
    let mut n = numbers(&c);
    n.sort_unstable();
    n.dedup();
    assert_eq!(n, (0..=60).collect::<Vec<_>>());
}

#[test]
fn a_disk_that_hangs() {
    let d = Dir::new();
    let ((s, _), (s2, _)) = (station(&d.station(), 0), station(&d.0.join("station2"), 0));
    let c = Arc::new(desk(&d.0.join("desk")));
    pair(&s, &c);
    pair(&s2, &c);
    until("both", || c.stations().iter().all(|s| s.link == Link::Connected && s.status.is_some()));
    until("its first lines", || c.log().read(|l| l.len()) >= 2);
    let key = c.stations()[1].key;
    // whoever opens this one waits for somebody who reads it
    let f = d.0.join("desk/log/00000001.log");
    std::fs::remove_file(&f).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&f).status().unwrap().success());
    events::keep(&d.station(), launched(1)).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let (tx, rx) = std::sync::mpsc::channel();
    let c2 = c.clone();
    std::thread::spawn(move || {
        c2.log().read(|l| l.len());
        c2.stations();
        tx.send(c2.give(&key, None, Command::Lock)).unwrap();
    });
    assert!(rx.recv_timeout(Duration::from_secs(5)).expect("nobody waits for the disk"));
    // it goes on
    let mut r = std::fs::OpenOptions::new().read(true).write(true).open(&f).unwrap();
    std::io::Read::read(&mut r, &mut [0; 4096]).unwrap();
}

#[test]
fn stopped_while_it_is_emptied() {
    let d = Dir::new();
    let (s, _) = station(&d.station(), 0);
    let (c, other) = (desk(&d.0.join("desk")), desk(&d.0.join("other")));
    pair(&s, &c);
    pair(&s, &other);
    drop(other);
    (0..10).for_each(|n| events::keep(&d.station(), launched(n)).unwrap());
    until("ten", || told(&c).len() == 10);
    // as if this were the newest file, which is the last to go
    let f = d.0.join("desk/log/00000001.log");
    let last = std::fs::read(&f).unwrap();
    c.log().clear().unwrap();
    drop(c);
    std::fs::write(&f, last).unwrap();
    let c = desk(&d.0.join("desk"));
    events::keep(&d.station(), launched(10)).unwrap();
    until("the next", || numbers(&c).contains(&10));
    assert_eq!(numbers(&c), (0..=10).collect::<Vec<_>>());
}

#[test]
fn one_app_for_a_folder() {
    let d = Dir::new();
    let c = desk(&d.0.join("desk"));
    assert!(Console::open(&d.0.join("desk"), "desk", Arc::new(|| {})).is_err());
    drop(c);
    desk(&d.0.join("desk"));
}
