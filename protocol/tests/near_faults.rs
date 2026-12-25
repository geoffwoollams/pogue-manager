//! What goes wrong while stations pass files on to each other: power cuts, damage, and stations that lie or do nothing.
mod left;
use pogue_arcade_protocol::contents::*;
use pogue_arcade_protocol::files::*;
use pogue_arcade_protocol::keys::Keys;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::station::*;
use pogue_arcade_protocol::update::sha256;
use pogue_arcade_protocol::wire;
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Pogue(PathBuf, Mutex<Vec<Game>>);
impl Files for Pogue {
    fn look(&self, f: &SharedFile) -> Look {
        if self.0.join(&f.sha256).exists() { Look::Here } else { Look::Lacking }
    }
    fn take(&self, f: &SharedFile, path: &Path) -> Put {
        assert_eq!(sha256(path).unwrap().0, f.sha256);
        std::fs::rename(path, self.0.join(&f.sha256)).unwrap();
        Put::Done
    }
}
impl Contents for Pogue {
    fn games(&self) -> Vec<Game> {
        self.1.lock().unwrap().clone()
    }
    fn settings(&self) -> Vec<Setting> {
        vec![]
    }
    fn install(&self, bundle: &Path, _: &dyn Fn() -> bool) -> Got {
        let id = sha256(bundle).unwrap().0;
        self.1.lock().unwrap().push(Game { id: id.clone(), title: "One".into(), kind: "dos".into(), size: 1, shown: true, sent: false });
        Got::Games(vec![id])
    }
    fn show(&self, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn remove(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn set(&self, _: &str, _: &pogue_arcade_protocol::message::Value) -> Result<(), String> {
        Ok(())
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
    let d = left::temp("pogue-arcade-near-").join(format!("pogue-arcade-near-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("desk")).unwrap();
    Dir(d)
}
fn by() -> Instant {
    Instant::now() + Duration::from_secs(60)
}
fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(120);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Room {
    all: Vec<Option<Arcade>>,
    c: Console,
    d: Dir,
}
impl Room {
    fn new(n: usize, d: Dir) -> Room {
        let c = Console::open(&d.0.join("desk"), "desk", Arc::new(|| {})).unwrap();
        let mut r = Room { all: vec![], c, d };
        for i in 0..n {
            r.add(i);
        }
        r
    }
    fn add(&mut self, i: usize) {
        let at = self.d.0.join(i.to_string());
        std::fs::create_dir_all(at.join("have")).unwrap();
        let p = Arc::new(Pogue(at.join("have"), Mutex::default()));
        let o = Options {
            port: 0, announce: false,
            files: Some(Keeping { dir: at.join("coming"), with: p.clone() }),
            contents: Some(Holding { dir: at.join("games"), with: p }),
            ..Options::new(at.join("station"), &format!("PC {i}"), "1")
        };
        let s = Arcade::start(o, Arc::new(Screen)).unwrap();
        let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
        self.c.pair(&format!("127.0.0.1:{}", s.port()), &code).unwrap();
        self.all.push(Some(s));
    }
    fn file(&self, name: &str, size: u64) -> (String, u64, PathBuf) {
        use std::io::Write;
        let path = self.d.0.join(name);
        let mut f = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut x = 0x1234_5678_9abc_def1u64 ^ name.len() as u64;
        for _ in 0..size / 8 {
            x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            f.write_all(&x.to_le_bytes()).unwrap();
        }
        f.into_inner().unwrap().sync_all().unwrap();
        let (sum, size) = sha256(&path).unwrap();
        (sum, size, path)
    }
    fn send(&self, all: &[(String, u64, PathBuf)]) {
        let all: Vec<Stock> = all.iter().map(|(s, n, p)| Stock { file: SharedFile { sha256: s.clone(), size: *n, name: "large".into(), version: String::new(), kind: FileKind::Published }, path: p.clone() }).collect();
        let all = Arc::new(all);
        for v in self.c.stations() {
            until("connected", || self.c.stations().iter().any(|w| w.key == v.key && w.link == Link::Connected && w.takes_files()));
            assert!(self.c.send_files(&v.key, "one", all.clone()));
        }
    }
    fn has(&self, i: usize, sha: &str) -> bool {
        self.d.0.join(i.to_string()).join("have").join(sha).exists()
    }
    fn near(&self, i: usize) -> NearStatus {
        self.all[i].as_ref().unwrap().status().near.unwrap()
    }
}

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

fn crafted(at: &Path, f: &(String, u64, PathBuf), bad_sums: bool, all: bool) {
    use sha2::Digest;
    std::fs::create_dir_all(at).unwrap();
    let b = std::fs::read(&f.2).unwrap();
    let sums: Vec<u8> = b.chunks(CHUNK as usize).flat_map(|c| if bad_sums { vec![0; 32] } else { sha2::Sha256::digest(c).to_vec() }).collect();
    let own = if bad_sums { vec![0; 32] } else { sha2::Sha256::digest(&sums).to_vec() };
    std::fs::write(at.join(format!("{}.sums", f.0)), [&sums[..], &own].concat()).unwrap();
    if all {
        std::fs::write(at.join(format!("{}.part", f.0)), &b).unwrap();
        std::fs::write(at.join(format!("{}.have", f.0)), vec![1u8; sums.len() / 32]).unwrap();
    }
}
fn soon(secs: u64, f: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() { return true; }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// All pieces were here when the program ended, but the whole wasn't compared yet.
#[test]
fn killed_before_the_whole_was_compared() {
    let mut r = Room::new(0, dir());
    let f = r.file("a", CHUNK * 3);
    crafted(&r.d.0.join("0/coming"), &f, false, true);
    r.add(0);
    r.send(std::slice::from_ref(&f));
    let ok = soon(30, || r.has(0, &f.0));
    assert!(ok, "the file never arrives");
}

#[test]
fn killed_before_the_whole_bundle_was_compared() {
    let mut r = Room::new(0, dir());
    let (f, g) = (r.file("a", CHUNK * 3), r.file("bb", 80));
    crafted(&r.d.0.join("0/games/pieces"), &f, false, true);
    r.add(0);
    let k = r.c.stations()[0].key;
    until("connected", || r.c.stations()[0].link == Link::Connected);
    let load = |f: &(String, u64, PathBuf)| Load { bundle: Bundle { sha256: f.0.clone(), size: f.1, title: "One".into() }, file: f.2.clone() };
    r.c.send_games(&k, "g", vec![load(&f), load(&g)]);
    let ok = soon(30, || r.all[0].as_ref().unwrap().status().contents.unwrap().done == 2);
    assert!(ok, "no game arrives");
}

/// The checksums on the disk were damaged by a power cut.
#[test]
fn damaged_sums() {
    let mut r = Room::new(0, dir());
    let f = r.file("a", CHUNK * 3);
    crafted(&r.d.0.join("0/coming"), &f, true, false);
    r.add(0);
    r.send(std::slice::from_ref(&f));
    let ok = soon(30, || r.has(0, &f.0));
    assert!(ok, "the file is given up");
}

#[derive(Default)]
struct False {
    list: Mutex<HashMap<String, u64>>,
    /// The pieces it tells the desk of: None: nothing.
    holds: Option<u32>,
    pieces: Mutex<Option<(PathBuf, Duration)>>,
    near: AtomicU64,
    gave: AtomicU64,
    playing: AtomicBool,
}
fn false_station(d: &Dir, f: Arc<False>) {
    let keys = Keys::make().unwrap();
    let hex: String = keys.public.iter().map(|b| format!("{b:02x}")).collect();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::write(d.0.join("desk/stations.json"), json!([{"key": hex, "name": "False", "addr": l.local_addr().unwrap().to_string()}]).to_string()).unwrap();
    std::thread::spawn(move || for mut s in l.incoming().flatten() {
        let (keys, f) = (keys.clone(), f.clone());
        std::thread::spawn(move || -> std::io::Result<()> {
            wire::greeted(&mut s, by())?;
            let mut c = wire::answer_talk(s, &keys, |_| true, by())?;
            loop {
                let r = c.read_bytes(by())?;
                let Ok(r) = serde_json::from_slice::<Value>(&r) else {
                    c.send(&json!({"have": 0}))?;
                    continue;
                };
                let of = |size: u64| size.div_ceil(CHUNK);
                match r["ask"].as_str().unwrap() {
                    "have" => {
                        let all: Vec<_> = f.list.lock().unwrap().iter().filter(|_| f.pieces.lock().unwrap().is_some()).map(|f| {
                            let n = of(*f.1) as usize;
                            let mut b = vec![0u8; n.div_ceil(8)];
                            (0..n).for_each(|i| b[i / 8] |= 1 << (i % 8));
                            json!([f.0, b.iter().map(|b| format!("{b:02x}")).collect::<String>()])
                        }).collect();
                        c.send(&json!({"files": all}))?;
                    }
                    "piece" => {
                        use std::os::unix::fs::FileExt;
                        let Some((path, wait)) = f.pieces.lock().unwrap().clone() else { c.send_bytes(&[0])?; continue };
                        std::thread::sleep(wait);
                        let file = std::fs::File::open(path)?;
                        let (at, size) = (r["n"].as_u64().unwrap() * CHUNK, file.metadata()?.len());
                        let mut b = vec![0; (size - at).min(CHUNK) as usize];
                        file.read_exact_at(&mut b, at)?;
                        for some in b.chunks(60_000) {
                            c.send_bytes(&[&[1u8], some].concat())?;
                        }
                        f.gave.fetch_add(1, SeqCst);
                    }
                    ask => {
                        let mut id = "one";
                        match ask {
                            "near" => { f.near.fetch_add(1, SeqCst); }
                            "files" | "send" => {
                                let all = if ask == "files" { &r["files"] } else { id = "g"; &r["bundles"] };
                                f.list.lock().unwrap().extend(all.as_array().unwrap().iter().map(|f| (f["sha256"].as_str().unwrap().to_string(), f["size"].as_u64().unwrap())));
                            }
                            _ => {}
                        }
                        let _ = id;
                        let holds: Vec<_> = f.list.lock().unwrap().iter().filter_map(|x| Some(json!({"sha256": x.0, "pieces": f.holds?, "of": of(*x.1)}))).collect();
                        let state = if f.playing.load(SeqCst) { "playing" } else { "free" };
                        c.send(&json!({"status": {"protocol": 1, "name": "False", "version": "1", "state": state, "left_secs": 0, "game": null, "session": null, "previous": null, "now": {"start": "s", "ms": 1},
                            "files": {"version": 1, "plan": "one", "step": "receiving"}, "contents": {"version": 1, "plan": "g", "step": "receiving"}, "near": {"files": holds}}}))?;
                    }
                }
            }
        });
    });
}

/// It has everything, and gives a right piece every nine seconds: is the desk still asked for the others?
#[test]
#[ignore = "takes a minute and a gigabyte"]
fn a_slow_giver() {
    let d = dir();
    let f = Arc::new(False { holds: Some(1), ..False::default() });
    false_station(&d, f.clone());
    let r = Room::new(1, d);
    let file = r.file("a", CHUNK * 250);
    *f.pieces.lock().unwrap() = Some((file.2.clone(), Duration::from_secs(9)));
    r.send(std::slice::from_ref(&file));
    let have = || r.all[0].as_ref().unwrap().status().files.unwrap().have >> 22;
    let began = Instant::now();
    until("the first from it", || f.gave.load(SeqCst) > 0 || r.has(0, &file.0));
    let (t, a) = (began.elapsed(), have());
    std::thread::sleep(Duration::from_secs(3));
    let b = have();
    std::thread::sleep(Duration::from_secs(30));
    let c = have();
    println!("{a} pieces in the first {t:?}, {b} three seconds later, {c} after thirty more, wrong {:?}", r.near(0).wrong.len());
    assert!(r.has(0, &file.0) || c - b > 50, "held up: {} pieces in 30 s", c - b);
}

/// How often a station is told the same.
#[test]
fn told_again_and_again() {
    let d = dir();
    let f = Arc::new(False::default());
    false_station(&d, f.clone());
    let r = Room::new(0, d);
    let all: Vec<_> = (0..6).map(|i| r.file(&"x".repeat(i + 1), CHUNK + 80)).collect();
    r.send(&all);
    std::thread::sleep(Duration::from_secs(30));
    let n = f.near.load(SeqCst);
    assert!(n <= 3, "told {n} times in 30 s");
}

/// One that says for ever that it lacks something of a bundle.
#[test]
#[ignore = "takes two minutes"]
fn seeds_for_ever() {
    let d = dir();
    let f = Arc::new(False { holds: Some(1), ..False::default() });
    false_station(&d, f.clone());
    let r = Room::new(1, d);
    let g = r.file("bb", CHUNK * std::env::var("PIECES").map_or(10, |p| p.parse().unwrap()));
    until("connected", || r.c.stations().iter().all(|v| v.link == Link::Connected));
    for v in r.c.stations() {
        r.c.send_games(&v.key, "g", vec![Load { bundle: Bundle { sha256: g.0.clone(), size: g.1, title: "One".into() }, file: g.2.clone() }]);
    }
    let seed = r.d.0.join(format!("0/games/pieces/{}.seed", g.0));
    let (mut seen, end) = (false, Instant::now() + Duration::from_secs(120));
    while Instant::now() < end && r.all[0].as_ref().unwrap().status().contents.unwrap().done == 0 {
        seen |= seed.exists();
        std::thread::sleep(Duration::from_millis(3));
    }
    println!("seen {seen}");
    until("installed", || r.all[0].as_ref().unwrap().status().contents.unwrap().done == 1);
    let bad = r.c.stations().into_iter().find(|v| v.name == "False").unwrap().key;
    r.c.stop_games(&bad);
    let seed = r.d.0.join(format!("0/games/pieces/{}.seed", g.0));
    println!("a seed: {}", seed.exists());
    assert!(seed.exists(), "no seed: the test shows nothing");
    std::thread::sleep(Duration::from_secs(100));
    assert!(!seed.exists(), "{} MB are still kept 100 s after the desk stopped sending it to anybody", seed.metadata().unwrap().len() >> 20);
}

/// The other one plays: what the first has is wanted, and is it kept?
#[test]
fn wanted_but_no_friends() {
    let r = Room::new(2, dir());
    let plays = r.c.stations().into_iter().find(|v| v.name == "PC 1").unwrap().key;
    until("connected", || r.c.stations().iter().all(|v| v.link == Link::Connected && v.status.is_some()));
    r.c.give(&plays, None, Command::NewSession { secs: 3600 });
    until("it plays", || r.all[1].as_ref().unwrap().status().state == State::Playing);
    let f = r.file("a", CHUNK * 60);
    r.send(std::slice::from_ref(&f));
    until("the first has it", || r.has(0, &f.0));
    println!("PC 1 has {:?}", r.near(1).files);
    std::thread::sleep(Duration::from_secs(5));
    assert!(!r.has(1, &f.0), "too quick for this test");
    assert!(r.d.0.join(format!("0/coming/{}.seed", f.0)).exists(), "the seed is gone while another station lacks the file");
}
