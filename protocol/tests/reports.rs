//! Reports on crashed games: from the station to the desk, with faults on the way.
mod left;
use pogue_arcade_protocol::keys::Keys;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::reports::{keep, LARGEST, MOST};
use pogue_arcade_protocol::station::*;
use pogue_arcade_protocol::wire;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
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
        let d = left::temp("pogue-arcade-reports-").join(format!("pogue-arcade-reports-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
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

fn station(dir: &Path, port: u16) -> Arcade {
    let mut o = Options::new(dir.into(), "PC 1", "1");
    (o.port, o.announce) = (port, false);
    Arcade::start(o, Arc::new(Quiet)).unwrap()
}
fn desk(dir: &Path) -> Console {
    Console::open(dir, "desk", Arc::new(|| {})).unwrap()
}
fn pair(s: &Arcade, port: u16, d: &Console) {
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    d.pair(&format!("127.0.0.1:{port}"), &code).unwrap();
}
/// Not a round number of pieces, and other text in each place.
fn json(size: usize) -> Vec<u8> {
    let mut s = String::from("{ \"report\": \"é ");
    let mut n = 0;
    while s.len() < size {
        s += &format!("{n} ");
        n += 1;
    }
    s.truncate(size - 2);
    (s + "\"}").into_bytes()
}
fn there(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("reports")).map(|d| d.count()).unwrap_or(0)
}

/// Between a desk and a station: breaks the connection after so many bytes from the station.
fn frail(to: SocketAddr, breaks: Arc<AtomicU64>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for a in l.incoming().flatten() {
            let b = TcpStream::connect(to).unwrap();
            let (mut a2, mut b2) = (a.try_clone().unwrap(), b.try_clone().unwrap());
            let (mut a, mut b) = (a, b);
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut a2, &mut b2);
                let _ = b2.shutdown(Shutdown::Both);
            });
            let breaks = breaks.clone();
            std::thread::spawn(move || {
                let mut buf = [0; 1 << 14];
                while let Ok(n) = b.read(&mut buf) {
                    let left = breaks.load(SeqCst);
                    if n == 0 || left < n as u64 || a.write_all(&buf[..n]).is_err() {
                        breaks.store(u64::MAX, SeqCst);
                        break;
                    }
                    breaks.store(left - n as u64, SeqCst);
                }
                let _ = a.shutdown(Shutdown::Both);
            });
        }
    });
    port
}

#[test]
fn it_arrives_as_it_was() {
    let d = Dir::new();
    // kept before anything listens, as by a game's own process
    let (first, second) = (json(LARGEST), json(300_001));
    keep(&d.station(), "Super\u{202e}Tux\n", true, &first).unwrap();
    let s = station(&d.station(), 0);
    let dir = d.0.join("desk");
    let c = desk(&dir);
    let broken = Arc::new(AtomicU64::new(1_000_000));
    pair(&s, frail(([127, 0, 0, 1], s.port()).into(), broken.clone()), &c);
    until("the first", || c.reports().len() == 1);
    assert!(broken.load(SeqCst) > 1 << 40, "the connection was to break once");
    let r = c.reports().remove(0);
    assert_eq!((r.station.as_str(), r.report.title.as_str(), r.report.crashed, r.report.size), ("PC 1", "SuperTux", true, first.len() as u64));
    assert!(c.report(&r.report.id).unwrap() == first);
    until("gone at the station", || there(&d.station()) == 0);
    // one more while it listens, with a visitor there and an order at the same time
    s.command(&Command::AddTime { secs: 600 }).unwrap();
    keep(&d.station(), "Xonotic", false, &second).unwrap();
    until("the second", || c.reports().len() == 2);
    let r = c.reports().remove(1);
    assert!(!r.report.crashed && c.report(&r.report.id).unwrap() == second);
    // they outlast the desk's program, and go when they are deleted
    drop(c);
    let c = desk(&dir);
    assert!(c.reports().len() == 2 && c.reports()[1] == r);
    c.drop_report(&r.report.id);
    assert!(c.report(&r.report.id).is_none() && c.reports().len() == 1 && there(&dir) == 1);
}

#[test]
fn an_order_does_not_wait_for_a_large_one() {
    let d = Dir::new();
    let s = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, s.port(), &c);
    until("connected", || c.stations()[0].link == Link::Connected);
    s.command(&Command::AddTime { secs: 600 }).unwrap();
    until("playing", || c.stations()[0].status.as_ref().is_some_and(|s| s.state == State::Playing));
    keep(&d.station(), "a", true, &json(LARGEST)).unwrap();
    until("seen", || c.stations()[0].status.as_ref().is_some_and(|s| s.reports == 1));
    std::thread::sleep(Duration::from_millis(500));
    assert!(c.give(&c.stations()[0].key, None, Command::Lock));
    let asked = Instant::now();
    until("locked", || s.status().state == State::Locked);
    assert!(asked.elapsed() < Duration::from_millis(500) && c.reports().is_empty(), "{:?}", asked.elapsed());
    until("it comes all the same", || c.reports().len() == 1);
}

#[test]
fn only_reports_and_only_so_many() {
    let d = Dir::new();
    for bad in [&b"[1]"[..], b"", b"{", b"{\"a\":\"\xff\"}", b"{} {}", &json(LARGEST + 1)] {
        assert!(keep(&d.station(), "a", true, bad).is_err());
    }
    assert_eq!(there(&d.station()), 0);
    for n in 0..MOST + 3 {
        keep(&d.station(), &n.to_string(), true, b"{}").unwrap();
    }
    assert_eq!(there(&d.station()), MOST);
    let s = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, s.port(), &c);
    until("all", || c.reports().len() == MOST);
    for _ in 0..MOST {
        keep(&d.station(), "b", true, b"{}").unwrap();
    }
    until("all again", || c.reports().len() == 2 * MOST);
    // one station can't fill the desk
    keep(&d.station(), "c", true, b"{}").unwrap();
    std::thread::sleep(Duration::from_secs(7));
    assert!(c.reports().len() == 2 * MOST && there(&d.station()) == 1);
}

#[test]
fn nothing_else_can_be_read() {
    let d = Dir::new();
    let s = station(&d.station(), 0);
    keep(&d.station(), "a", true, b"{\"a\":1}").unwrap();
    std::fs::write(d.station().join("x.report"), b"{\"title\":\"\",\"when\":0,\"crashed\":true}\nsecret").unwrap();
    // a desk whose key this is
    drop(desk(&d.0.join("desk")));
    let keys = Keys::load(&d.0.join("desk/owner.key")).unwrap();
    let by = || Instant::now() + Duration::from_secs(5);
    let connect = || TcpStream::connect(("127.0.0.1", s.port())).unwrap();
    let station_key = Keys::load(&d.station().join("station.key")).unwrap().public;
    // not without being paired
    let r = wire::talk(connect(), &keys, &station_key, by()).and_then(|mut c| c.send_bytes(b"\x02\0\0\0\0\0\0\0\0a").and_then(|_| c.read_bytes(by())));
    assert!(r.is_err());
    let c = desk(&d.0.join("desk"));
    pair(&s, s.port(), &c);
    until("the good one", || c.reports().len() == 1);
    drop(c);
    let mut c = wire::talk(connect(), &keys, &station_key, by()).unwrap();
    for ask in [&b"\x02"[..], b"\x02\0", b"\x02\0\0\0\0\0\0\0\0", b"\x02\0\0\0\0\0\0\0\0../x", b"\x02\0\0\0\0\0\0\0\0x", b"\x02\xff\xff\xff\xff\xff\xff\xff\xffa", b"\x02\0\0\0\0\0\0\0\0\xff\0"] {
        c.send_bytes(ask).unwrap();
        assert!(c.read_bytes(by()).unwrap().is_empty());
    }
    c.send_bytes(br#"{"ask":"drop_report","id":"../x"}"#).unwrap();
    c.read_bytes(by()).unwrap();
    assert!(d.station().join("x.report").exists());
}

#[test]
fn a_disk_that_hangs_holds_up_no_command() {
    let d = Dir::new();
    let s = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    pair(&s, s.port(), &c);
    until("connected", || c.stations()[0].link == Link::Connected);
    keep(&d.station(), "a", true, b"{}").unwrap();
    until("the first", || c.reports().len() == 1 && there(&d.station()) == 0);
    // reading this waits for ever
    let pipe = d.station().join("reports/1.report");
    rustix::fs::mknodat(rustix::fs::CWD, &pipe, rustix::fs::FileType::Fifo, rustix::fs::Mode::RWXU, 0).unwrap();
    until("seen", || c.stations()[0].status.as_ref().is_some_and(|s| s.reports == 1));
    for _ in 0..12 {
        std::thread::sleep(Duration::from_secs(1));
        s.command(&Command::SetTime { secs: 600 }).unwrap();
        s.command(&Command::Unlock).unwrap();
        assert!(c.stations()[0].link == Link::Connected && c.give(&c.stations()[0].key, None, Command::Lock));
        let asked = Instant::now();
        until("locked", || s.status().state == State::Locked);
        assert!(asked.elapsed() < Duration::from_millis(500), "{:?}", asked.elapsed());
    }
    // so that the waiting thread ends
    std::fs::OpenOptions::new().write(true).open(&pipe).unwrap();
}

#[test]
fn none_comes_twice() {
    let d = Dir::new();
    let s = station(&d.station(), 0);
    let c = desk(&d.0.join("desk"));
    // as when the station never hears that it can go
    keep(&d.station(), "a", true, b"{\"a\":1}").unwrap();
    let name = std::fs::read_dir(d.station().join("reports")).unwrap().next().unwrap().unwrap().file_name();
    let copy = d.0.join("copy");
    std::fs::copy(d.station().join("reports").join(&name), &copy).unwrap();
    pair(&s, s.port(), &c);
    until("it", || c.reports().len() == 1);
    c.drop_report(&c.reports()[0].report.id);
    std::fs::copy(&copy, d.station().join("reports").join(&name)).unwrap();
    until("deleted there again", || there(&d.station()) == 0);
    drop(c);
    let c = desk(&d.0.join("desk"));
    // also when the desk was started again
    std::fs::copy(&copy, d.station().join("reports").join(&name)).unwrap();
    until("deleted there once more", || there(&d.station()) == 0);
    assert!(c.reports().is_empty());
}

#[test]
fn the_newest_is_kept_when_the_clock_was_set_back() {
    let d = Dir::new();
    std::fs::create_dir_all(d.station().join("reports")).unwrap();
    for n in 0..MOST {
        std::fs::write(d.station().join(format!("reports/0999{n:08}-ab.report")), b"{\"title\":\"old\",\"when\":1,\"crashed\":true}\n{}").unwrap();
    }
    keep(&d.station(), "new", true, b"{}").unwrap();
    let all = std::fs::read_dir(d.station().join("reports")).unwrap().flatten().map(|f| std::fs::read_to_string(f.path()).unwrap());
    assert!(all.filter(|t| t.contains("new")).count() == 1 && there(&d.station()) == MOST);
}
