//! New stations that add themselves with a file from the desk, and those who would like to.
mod left;
use pogue_arcade_protocol::keys::Keys;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::station::*;
use pogue_arcade_protocol::setup::{take, NoSetup};
use pogue_arcade_protocol::wire;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::Arc;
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

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = left::temp("pogue-arcade-setup-").join(format!("pogue-arcade-setup-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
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

fn station(dir: &Path, name: &str) -> Arcade {
    let mut o = Options::new(dir.into(), name, "1");
    (o.port, o.announce) = (0, false);
    Arcade::start(o, Arc::new(Quiet)).unwrap()
}
fn soon() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600
}
struct Bench {
    c: Console,
    id: String,
    file: PathBuf,
    // the last: it goes when the others are closed
    d: Dir,
}
fn bench(most: Option<u32>) -> Bench {
    let d = Dir::new();
    let c = desk(&d.0.join("desk"));
    let (id, json) = c.new_setup(soon(), most, false).unwrap();
    let file = d.0.join("setup.json");
    std::fs::write(&file, json).unwrap();
    Bench { d, c, id, file }
}
impl Bench {
    fn waiting(&self, name: &str) -> Arcade {
        let dir = self.d.0.join(name);
        take(&dir, &self.file, None).unwrap();
        station(&dir, name)
    }
    fn join(&self, s: &Arcade) -> bool {
        self.c.join_at(&format!("127.0.0.1:{}", s.port()))
    }
}

#[test]
fn it_adds_itself() {
    let b = bench(Some(2));
    let s = b.waiting("PC 1");
    let w = s.waiting().unwrap();
    assert_eq!((w.desk.as_str(), &w.check), ("desk", &b.c.check()));
    assert!(s.status().state.locked() && s.owners().is_empty());
    assert!(b.join(&s));
    assert!(s.waiting().is_none() && s.owners().len() == 1);
    assert!(matches!(&b.c.events()[..], [Event::Joined { name, setup, .. }] if name == "PC 1" && *setup == b.id));
    until("connected", || b.c.stations()[0].link == Link::Connected);
    // the secret is gone once the desk has spoken to it
    until("no secret", || !b.d.0.join("PC 1/setup.json").exists());
    assert!(!b.join(&s));
    // so many and no more
    assert!(b.join(&b.waiting("PC 2")));
    let third = b.waiting("PC 3");
    assert!(!b.join(&third) && third.waiting().is_some());
    assert!(b.c.setups()[0].ended && b.c.setups()[0].used == 2 && b.c.stations().len() == 2);
    // both sides still know it later
    drop(b.c);
    assert!(desk(&b.d.0.join("desk")).setups()[0].ended);
}

#[test]
fn the_file_has_to_be_right() {
    let b = bench(None);
    let dir = b.d.station();
    let bad = b.d.0.join("bad.json");
    let good = std::fs::read_to_string(&b.file).unwrap();
    for t in ["", "{}", &good.replace("setup\":1", "setup\":2"), &good.replace("}", ",\"more\":1}"), &good.replace("secret\":\"", "secret\":\"0"), &format!("{good}{}", " ".repeat(5000))] {
        std::fs::write(&bad, t).unwrap();
        assert_eq!(take(&dir, &bad, None), Err(NoSetup::NotAFile), "{t}");
    }
    assert_eq!(take(&dir, &b.d.0, None), Err(NoSetup::NotAFile));
    let other = desk(&b.d.0.join("other"));
    assert_eq!(take(&dir, &b.file, Some(&other.check())), Err(NoSetup::OtherDesk));
    take(&dir, &b.file, Some(&b.c.check().to_lowercase())).unwrap();
    // it has an owner: only the same desk is a success
    let s = station(&dir, "PC 1");
    assert!(b.join(&s));
    drop(s);
    assert_eq!(take(&dir, &b.file, None), Err(NoSetup::HasOwner { same: true }));
    let (_, json) = other.new_setup(soon(), None, false).unwrap();
    std::fs::write(&bad, json).unwrap();
    assert_eq!(take(&dir, &bad, None), Err(NoSetup::HasOwner { same: false }));
}

#[test]
fn others_get_nothing() {
    let b = bench(None);
    let s = b.waiting("PC 1");
    let by = || Instant::now() + Duration::from_secs(5);
    let connect = || TcpStream::connect(("127.0.0.1", s.port())).unwrap();
    let given: serde_json::Value = serde_json::from_slice(&std::fs::read(&b.file).unwrap()).unwrap();
    let bytes = |k: &str| -> [u8; 32] { std::array::from_fn(|i| u8::from_str_radix(&given[k].as_str().unwrap()[2 * i..2 * i + 2], 16).unwrap()) };
    use sha2::Digest;
    let psk: [u8; 32] = sha2::Sha256::new().chain_update(b"pogue-arcade setup key").chain_update(bytes("secret")).chain_update(bytes("desk")).finalize().into();
    let mallory = Keys::make().unwrap();
    // without the secret nothing is said at all
    assert!(wire::join(connect(), &mallory, &[1; 32], "x", by(), |_, _| panic!("no")).is_err());
    // with it: it isn't the desk
    let c = wire::join(connect(), &mallory, &psk, "x", by(), |_, name| name == "PC 1").unwrap();
    assert!(c.unwrap().read_bytes(by()).is_err());
    assert!(s.owners().is_empty() && s.waiting().is_some());
    // another desk, whose own file this isn't
    let other = desk(&b.d.0.join("other"));
    other.new_setup(soon(), None, false).unwrap();
    assert!(!other.join_at(&format!("127.0.0.1:{}", s.port())));
    // a file that was ended at the desk
    b.c.end_setup(&b.id).unwrap();
    assert!(!b.join(&s) && b.c.stations().is_empty());
    // and once it belongs to a desk that was paired with a code, it waits no more
    pair(&s, s.port(), &other);
    assert!(s.waiting().is_none() && !b.d.0.join("PC 1/setup.json").exists());
}

/// The desk never hears that it was taken: the station goes on waiting for it, and is added the next time.
#[test]
fn an_answer_that_is_lost() {
    let b = bench(Some(1));
    let s = b.waiting("PC 1");
    // the desk's own part, up to where the cable is pulled
    let keys = Keys::load(&b.d.0.join("desk/owner.key")).unwrap();
    let given: serde_json::Value = serde_json::from_slice(&std::fs::read(&b.file).unwrap()).unwrap();
    let bytes = |k: &str| -> [u8; 32] { std::array::from_fn(|i| u8::from_str_radix(&given[k].as_str().unwrap()[2 * i..2 * i + 2], 16).unwrap()) };
    use sha2::Digest;
    let psk: [u8; 32] = sha2::Sha256::new().chain_update(b"pogue-arcade setup key").chain_update(bytes("secret")).chain_update(bytes("desk")).finalize().into();
    drop(wire::join(TcpStream::connect(("127.0.0.1", s.port())).unwrap(), &keys, &psk, "desk", Instant::now() + Duration::from_secs(5), |_, _| true).unwrap());
    until("it has its owner", || s.owners().len() == 1);
    assert!(b.c.stations().is_empty());
    // also when it is started again before that
    drop(s);
    let s = station(&b.d.0.join("PC 1"), "PC 1");
    assert!(b.join(&s) && b.c.setups()[0].used == 1);
    until("connected", || b.c.stations()[0].link == Link::Connected);
}

#[test]
fn a_disk_copied_while_it_waits() {
    let b = bench(None);
    let first = b.d.0.join("PC 1");
    take(&first, &b.file, None).unwrap();
    let second = b.d.0.join("PC 2");
    std::fs::create_dir(&second).unwrap();
    std::fs::copy(first.join("setup.json"), second.join("setup.json")).unwrap();
    let (one, two) = (station(&first, "PC 1"), station(&second, "PC 2"));
    assert!(b.join(&one) && b.join(&two));
    until("both", || b.c.stations().iter().filter(|s| s.link == Link::Connected).count() == 2);
}

/// The desk ended between two writes: the station has its place, and gets in after all.
#[test]
fn a_place_is_a_stations_own() {
    let b = bench(Some(1));
    let s = b.waiting("PC 1");
    // the list of stations can't be written
    let list = b.d.0.join("desk/stations.json");
    let _ = std::fs::remove_file(&list);
    std::fs::create_dir_all(list.join("x")).unwrap();
    for _ in 0..3 {
        assert!(!b.join(&s));
    }
    assert_eq!((b.c.setups()[0].used, b.c.stations().len()), (1, 0));
    std::fs::remove_dir_all(&list).unwrap();
    let Bench { d, c, id, file } = b;
    drop(c);
    let b = Bench { c: desk(&d.0.join("desk")), d, id, file };
    assert!(!b.join(&b.waiting("PC 2")), "the place is taken");
    assert!(b.join(&s));
    assert_eq!((b.c.setups()[0].used, b.c.stations().len()), (1, 1));
}

#[test]
fn never_more_than_was_said() {
    for _ in 0..10 {
        let b = bench(Some(1));
        let all: Vec<Arcade> = (0..4).map(|n| b.waiting(&format!("PC {n}"))).collect();
        let added = std::thread::scope(|s| {
            let all: Vec<_> = all.iter().map(|a| s.spawn(|| b.join(a))).collect();
            all.into_iter().map(|t| t.join().unwrap()).filter(|x| *x).count()
        });
        assert_eq!((added, b.c.stations().len(), b.c.setups()[0].used), (1, 1, 1));
    }
}
