//! Stations that pass large files on to each other, over the real connections, and one that lies.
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
use std::net::{TcpListener, TcpStream};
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
    fn took(&self) -> u64 {
        (0..self.all.len()).filter(|i| self.all[*i].is_some()).map(|i| self.near(i).took).sum()
    }
}

const SIZE: u64 = CHUNK * 60 + 80;

#[test]
fn files_and_games() {
    let r = Room::new(6, dir());
    let f = r.file("a", SIZE);
    r.send(std::slice::from_ref(&f));
    until("all have it", || (0..6).all(|i| r.has(i, &f.0)));
    let took = r.took();
    println!("{} MB of {} came from others", took >> 20, SIZE * 6 >> 20);
    assert!(took > SIZE * 2);
    // nobody lacks it any more: nothing is kept for others
    let seeds = |of: &str| (0..6).map(|i| std::fs::read_dir(r.d.0.join(format!("{i}/{of}"))).into_iter().flatten().count()).sum::<usize>();
    until("the seeds go", || seeds("coming") == 0);
    let g = r.file("bb", SIZE);
    for v in r.c.stations() {
        r.c.send_games(&v.key, "g", vec![Load { bundle: Bundle { sha256: g.0.clone(), size: g.1, title: "One".into() }, file: g.2.clone() }]);
    }
    until("all have the game", || r.c.stations().iter().all(|v| v.status.as_ref().unwrap().contents.as_ref().unwrap().step == Step::Done));
    assert!(r.c.stations().iter().all(|v| v.status.as_ref().unwrap().contents.as_ref().unwrap().done == 1));
    println!("{} MB of the game came from others", r.took() - took >> 20);
    assert!(r.took() - took > SIZE * 2);
    until("these seeds go", || seeds("games/pieces") == 0);
}

#[test]
fn one_goes_away_and_one_plays() {
    let mut r = Room::new(5, dir());
    let f = r.file("a", CHUNK * 20);
    let plays = r.c.stations().into_iter().find(|v| v.name == "PC 4").unwrap();
    r.c.give(&plays.key, None, Command::NewSession { secs: 3600 });
    until("it plays", || r.all[4].as_ref().unwrap().status().state == State::Playing);
    r.send(std::slice::from_ref(&f));
    until("something was passed on", || r.took() > 0);
    r.all[1] = None;
    until("the others have it", || [0, 2, 3].iter().all(|i| r.has(*i, &f.0)));
    assert_eq!((r.near(4).took, r.near(4).gave), (0, 0));
}

/// It says that it has everything, and gives something else.
#[test]
fn a_liar() {
    let d = dir();
    let keys = Keys::make().unwrap();
    let hex: String = keys.public.iter().map(|b| format!("{b:02x}")).collect();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::write(d.0.join("desk/stations.json"), json!([{"key": hex, "name": "False", "addr": l.local_addr().unwrap().to_string()}]).to_string()).unwrap();
    let list: Arc<Mutex<Vec<(String, u64)>>> = Arc::default();
    let lies = Arc::new(AtomicU64::new(0));
    let n = lies.clone();
    std::thread::spawn(move || for mut s in l.incoming().flatten() {
        let (keys, list, n) = (keys.clone(), list.clone(), n.clone());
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
                        let all: Vec<_> = list.lock().unwrap().iter().map(|f| json!([f.0, "ff".repeat(of(f.1).div_ceil(8) as usize)])).collect();
                        c.send(&json!({"files": all}))?;
                    }
                    "piece" => {
                        n.fetch_add(1, SeqCst);
                        let mut m = vec![7u8; 60_001];
                        m[0] = 1;
                        let mut left = CHUNK as usize;
                        while left > 0 {
                            let k = left.min(60_000);
                            c.send_bytes(&m[..k + 1])?;
                            left -= k;
                        }
                    }
                    ask => {
                        if ask == "files" {
                            *list.lock().unwrap() = r["files"].as_array().unwrap().iter().map(|f| (f["sha256"].as_str().unwrap().into(), f["size"].as_u64().unwrap())).collect();
                        }
                        let holds: Vec<_> = list.lock().unwrap().iter().map(|f| json!({"sha256": f.0, "pieces": of(f.1), "of": of(f.1)})).collect();
                        c.send(&json!({"status": {"protocol": 1, "name": "False", "version": "1", "state": "free", "left_secs": 0, "game": null, "session": null, "previous": null, "now": {"start": "s", "ms": 1},
                            "files": {"version": 1, "plan": "one", "step": "receiving"}, "near": {"files": holds}}}))?;
                    }
                }
            }
        });
    });
    let r = Room::new(3, d);
    let f = r.file("a", CHUNK * 40);
    r.send(std::slice::from_ref(&f));
    until("all have it all the same", || (0..3).all(|i| r.has(i, &f.0)));
    // each believed it once at most
    println!("{} lies", lies.load(SeqCst));
    assert!((1..=3).contains(&lies.load(SeqCst)));
    until("the desk knows", || r.c.stations().iter().any(|v| v.status.as_ref().unwrap().near.as_ref().is_some_and(|n| n.wrong.len() == 1)));
}

/// Whoever wasn't introduced gets no answer.
#[test]
fn a_stranger() {
    let r = Room::new(1, dir());
    let keys = Keys::make().unwrap();
    let s = r.all[0].as_ref().unwrap();
    let c = TcpStream::connect(("127.0.0.1", s.port())).unwrap();
    assert!(wire::talk(c, &keys, &r.c.stations()[0].key, by()).is_err());
}

/// How long it takes, for `STATIONS` and `MB`.
#[test]
#[ignore]
fn how_long() {
    let of = |n: &str, d: u64| std::env::var(n).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (n, size) = (of("STATIONS", 20) as usize, of("MB", 400) << 20);
    let r = Room::new(n, dir());
    let f = r.file("a", size);
    let cpu = || {
        let s = std::fs::read_to_string("/proc/self/stat").unwrap();
        let v: Vec<u64> = s.rsplit(") ").next().unwrap().split(' ').filter_map(|x| x.parse().ok()).collect();
        (v[10] + v[11]) as f64 / 100.0
    };
    let (began, before) = (Instant::now(), cpu());
    r.send(std::slice::from_ref(&f));
    let mut done = vec![None; n];
    let end = Instant::now() + Duration::from_secs(1500);
    while done.iter().any(Option::is_none) && Instant::now() < end {
        for (i, d) in done.iter_mut().enumerate().filter(|d| d.1.is_none()) {
            *d = r.has(i, &f.0).then(|| began.elapsed().as_secs_f32());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut t: Vec<f32> = done.into_iter().flatten().collect();
    t.sort_by(f32::total_cmp);
    let all = size * n as u64;
    println!("{} of {n} have {} MB: the first after {:.0} s, the last after {:.0} s; the desk alone at its fastest: {} s; from the desk {:.1} times the file; processor {:.0} s",
        t.len(), size >> 20, t[0], t[t.len() - 1], all / (60 << 20), (all - r.took()) as f64 / size as f64, cpu() - before);
}
