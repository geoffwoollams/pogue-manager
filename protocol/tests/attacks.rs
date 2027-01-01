//! Someone on the same network who wants to play for free, tried against a real station and a real owner's app.
mod left;
use pogue_arcade_protocol::clock::ManualClock;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::station::*;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Room {
    did: Mutex<Vec<String>>,
}
impl Room {
    fn add(&self, s: String) {
        self.did.lock().unwrap().push(s);
    }
    fn count(&self, s: &str) -> usize {
        self.did.lock().unwrap().iter().filter(|x| x.starts_with(s)).count()
    }
}
impl Station for Room {
    fn begin(&self, s: &str, fresh: bool) {
        self.add(format!("begin {fresh} {s}"));
    }
    fn end(&self, s: &str) {
        self.add(format!("end {s}"));
    }
    fn lock(&self, why: State) {
        self.add(format!("lock {why:?}"));
    }
    fn unlock(&self) {
        self.add("unlock".into());
    }
    fn warn(&self, m: u64) {
        self.add(format!("warn {m}"));
    }
    fn message(&self, t: &str) {
        self.add(format!("message {t}"));
    }
    fn game(&self) -> Option<String> {
        Some("A game".into())
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = left::temp("pogue-arcade-test-").join(format!("pogue-arcade-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&d);
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Bench {
    clock: Arc<ManualClock>,
    room: Arc<Room>,
    station: Option<Arcade>,
    // the last: it goes when the others are closed
    dir: Dir,
}
impl Bench {
    fn new() -> Bench {
        let mut b = Bench { dir: Dir::new(), clock: Arc::new(ManualClock::new(1_000_000)), room: Arc::default(), station: None };
        b.start(0);
        b
    }
    fn start(&mut self, port: u16) {
        self.station = None;
        let o = Options { port, announce: false, clock: self.clock.clone(), ..Options::new(self.dir.0.clone(), "Station 1", "1.0") };
        self.station = Some(Arcade::start(o, self.room.clone()).unwrap());
    }
    fn s(&self) -> &Arcade {
        self.station.as_ref().unwrap()
    }
    fn addr(&self) -> SocketAddr {
        ([127, 0, 0, 1], self.s().port()).into()
    }
    fn code(&self) -> String {
        match self.s().start_pairing() {
            Pairing::Code { code, .. } => code,
            p => panic!("{p:?}"),
        }
    }
    fn paired(&self) -> (Dir, Console) {
        let (d, c) = console();
        assert_eq!(c.pair(&self.addr().to_string(), &self.code()), Ok("Station 1".into()));
        until("connected", || c.stations()[0].link == Link::Connected);
        (d, c)
    }
    fn left(&self) -> u64 {
        self.s().status().left_secs
    }
}

fn console() -> (Dir, Console) {
    let d = Dir::new();
    let c = Console::open(&d.0, "Desk", Arc::new(|| {})).unwrap();
    (d, c)
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn result(c: &Console) -> Option<Refusal> {
    let got = Mutex::new(vec![]);
    until("an answer", || { got.lock().unwrap().extend(c.events()); !got.lock().unwrap().is_empty() });
    let Event::Done { refused, .. } = got.lock().unwrap().remove(0) else { panic!("another event") };
    refused
}

fn add(c: &Console, secs: u64) -> bool {
    let v = &c.stations()[0];
    c.give(&v.key, None, Command::AddTime { secs })
}

/// Everything a station says to these bytes before it closes.
fn say(to: SocketAddr, b: &[u8]) -> Vec<u8> {
    let mut s = TcpStream::connect(to).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    let _ = s.write_all(b);
    let _ = s.shutdown(Shutdown::Write);
    let mut out = vec![];
    let _ = s.read_to_end(&mut out);
    out
}

/// Someone in the middle, who sees and keeps all that passes, and can hold it back or cut it.
struct Middle {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
    hold_answers: Arc<AtomicBool>,
    hold_requests: Arc<AtomicBool>,
    cut: Arc<Mutex<Vec<TcpStream>>>,
}
impl Middle {
    fn new(to: SocketAddr) -> Middle {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let m = Middle { addr: l.local_addr().unwrap(), seen: Arc::default(), hold_answers: Arc::default(), hold_requests: Arc::default(), cut: Arc::default() };
        let (seen, ha, hr, cut) = (m.seen.clone(), m.hold_answers.clone(), m.hold_requests.clone(), m.cut.clone());
        std::thread::spawn(move || {
            for a in l.incoming().flatten() {
                let Ok(b) = TcpStream::connect(to) else { continue };
                let n = { let mut s = seen.lock().unwrap(); s.push(vec![]); s.len() - 1 };
                cut.lock().unwrap().extend([a.try_clone().unwrap(), b.try_clone().unwrap()]);
                let go = |mut from: TcpStream, mut to: TcpStream, hold: Arc<AtomicBool>, seen: Option<Arc<Mutex<Vec<Vec<u8>>>>>| {
                    std::thread::spawn(move || {
                        let mut buf = [0u8; 4096];
                        while let Ok(k) = from.read(&mut buf) {
                            if k == 0 { break }
                            if let Some(s) = &seen { s.lock().unwrap()[n].extend(&buf[..k]); }
                            while hold.load(Ordering::SeqCst) { std::thread::sleep(Duration::from_millis(10)); }
                            if to.write_all(&buf[..k]).is_err() { break }
                        }
                        let _ = to.shutdown(Shutdown::Both);
                    });
                };
                go(a.try_clone().unwrap(), b.try_clone().unwrap(), hr.clone(), Some(seen.clone()));
                go(b, a, ha.clone(), None);
            }
        });
        m
    }
    fn cut(&self) {
        for s in self.cut.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

#[test]
fn a_day_at_the_desk() {
    let b = Bench::new();
    let (_d, c) = b.paired();
    assert!(add(&c, 900));
    assert_eq!(result(&c), None);
    assert_eq!(b.left(), 900);
    until("unlocked", || b.room.count("unlock") == 1);
    let v = c.stations()[0].clone();
    assert_eq!((v.left_secs, v.status.clone().unwrap().game.as_deref()), (900, Some("A game")));
    let session = v.status.unwrap().session.unwrap().id;
    c.give(&v.key, Some(&session), Command::Message { text: "Kia\u{202e} ora\n!".into() });
    assert_eq!(result(&c), None);
    until("the message", || b.room.count("message Kia ora !") == 1);
    b.clock.forward(901);
    until("time up", || c.stations()[0].status.as_ref().unwrap().state == State::TimeUp);
    c.give(&v.key, Some(&session), Command::NewSession { secs: 60 });
    assert_eq!(result(&c), None);
    until("saves destroyed", || b.room.count(&format!("end {session}")) == 1);
    // a command for the visitor who has gone doesn't reach the next one
    c.give(&v.key, Some(&session), Command::EndSession);
    assert_eq!(result(&c), Some(Refusal::OtherSession));
    assert_eq!(b.s().status().state, State::Playing);
}

#[test]
fn strangers_get_no_answer() {
    let b = Bench::new();
    let (_d, _c) = b.paired();
    // another app, not paired, that somehow knows the station's key
    let (d2, c2) = console();
    drop(c2);
    std::fs::copy(_d.0.join("stations.json"), d2.0.join("stations.json")).unwrap();
    let c2 = Console::open(&d2.0, "Thief", Arc::new(|| {})).unwrap();
    until("refused", || c2.stations()[0].link == Link::Refused);
    assert!(!add(&c2, 600));
    for bytes in [&b"GET / HTTP/1.1\r\n\r\n"[..], b"POGUE-ARCADE\x01P\x00\x21", b"POGUE-ARCADE\x01T\x00\x60", b"POGUE-ARCADE\x02T", b"POGUE-ARCADE\x01T\xff\xff", b"", &[0xff; 5000]] {
        assert_eq!(say(b.addr(), bytes), b"", "{bytes:?}");
    }
    // a whole first message for pairing, while the station isn't pairing
    let mut pake = b"POGUE-ARCADE\x01P\x00\x21A".to_vec();
    pake.extend([7; 32]);
    assert_eq!(say(b.addr(), &pake), b"");
    let mut hello = b"POGUE-ARCADE\x01T\x00\x60".to_vec();
    hello.extend([7; 96]);
    assert_eq!(say(b.addr(), &hello), b"");
    assert_eq!(b.left(), 0);
}

#[test]
fn guessing_the_code() {
    let b = Bench::new();
    let (_d, c) = console();
    let to = b.addr().to_string();
    assert_eq!(c.pair(&to, "12345678"), Err(PairFailed::NotPairing));
    let code = b.code();
    let wrong = if code == "00000000" { "00000001" } else { "00000000" };
    // one computer gets three tries, however many it makes at once
    let wrongs = AtomicU32::new(0);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                for _ in 0..4 {
                    if c.pair(&to, wrong) == Err(PairFailed::WrongCode) {
                        wrongs.fetch_add(1, Ordering::SeqCst);
                    }
                }
            });
        }
    });
    assert_eq!(wrongs.load(Ordering::SeqCst), 3);
    assert_eq!(c.pair(&to, &code), Err(PairFailed::NotPairing));
    let code = b.code();
    // too late
    b.clock.forward(300);
    assert_eq!(c.pair(&to, &code), Err(PairFailed::NotPairing));
}

/// A connection from another address of this computer.
fn from(ip: [u8; 4], to: SocketAddr) -> TcpStream {
    use rustix::net::*;
    let s = socket(AddressFamily::INET, SocketType::STREAM, None).unwrap();
    bind(&s, &SocketAddr::from((ip, 0))).unwrap();
    connect(&s, &to).unwrap();
    s.into()
}

/// A try at pairing that goes as far as costing one. Whether it was answered.
fn try_from(ip: [u8; 4], to: SocketAddr) -> bool {
    let mut m = b"POGUE-ARCADE\x01P\x00\x21A\x58".to_vec();
    m.extend([0x66; 31]);
    let mut s = from(ip, to);
    let _ = s.write_all(&m);
    let _ = s.shutdown(Shutdown::Write);
    let mut out = vec![];
    let _ = s.read_to_end(&mut out);
    !out.is_empty()
}

#[test]
fn others_cant_use_up_the_code() {
    let b = Bench::new();
    let code = b.code();
    assert_eq!((0..30).filter(|_| try_from([127, 0, 0, 2], b.addr())).count(), 3);
    let (_d, c) = console();
    assert!(c.pair(&b.addr().to_string(), &code).is_ok());
}

#[test]
fn many_guessing_together() {
    let b = Bench::new();
    let to = b.addr();
    // from 110 addresses, three times each
    let guess = |net: u8| -> usize {
        let one = |t: u8| (0..11u8).map(|i| (0..3).filter(|_| try_from([127, 0, net, t * 11 + i + 1], to)).count()).sum::<usize>();
        std::thread::scope(|s| (0..10).map(|t| s.spawn(move || one(t))).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).sum())
    };
    b.code();
    assert_eq!(guess(1), 300);
    assert_eq!(b.s().start_pairing(), Pairing::Wait { secs: 30 });
    b.clock.forward(30);
    b.code();
    guess(2);
    // longer each time
    assert_eq!(b.s().start_pairing(), Pairing::Wait { secs: 60 });
}

#[test]
fn a_flood_from_many_addresses() {
    let mut b = Bench::new();
    let (_d, c) = b.paired();
    let port = b.addr().port();
    b.station = None;
    until("gone", || c.stations()[0].link != Link::Connected);
    b.start(port);
    let (stop, to) = (AtomicBool::new(false), b.addr());
    std::thread::scope(|s| {
        for t in 0..4u8 {
            let stop = &stop;
            s.spawn(move || {
                let mut open = std::collections::VecDeque::new();
                let mut i = 0u8;
                while !stop.load(Ordering::SeqCst) {
                    i = i % 250 + 1;
                    open.push_back(from([127, 0, 10 + t, i], to));
                    if open.len() > 100 {
                        open.pop_front();
                    }
                }
            });
        }
        let began = Instant::now();
        while c.stations()[0].link != Link::Connected && began.elapsed() < Duration::from_secs(20) {
            assert_ne!(c.stations()[0].link, Link::Refused);
            std::thread::sleep(Duration::from_millis(10));
        }
        let took = began.elapsed();
        stop.store(true, Ordering::SeqCst);
        assert!(took < Duration::from_secs(5), "{took:?}");
    });
}

/// A program with a fault in most of what it does.
#[derive(Default)]
struct Faulty(Room);
impl Station for Faulty {
    fn begin(&self, _: &str, _: bool) {
        panic!("begin")
    }
    fn end(&self, _: &str) {
        panic!("end")
    }
    fn lock(&self, why: State) {
        self.0.lock(why)
    }
    fn unlock(&self) {
        self.0.unlock()
    }
    fn warn(&self, _: u64) {
        panic!("warn")
    }
    fn message(&self, _: &str) {
        panic!("message")
    }
    fn game(&self) -> Option<String> {
        panic!("game")
    }
}

#[test]
fn a_fault_in_the_program() {
    let (d, clock, room) = (Dir::new(), Arc::new(ManualClock::new(1_000_000)), Arc::new(Faulty::default()));
    let a = Arcade::start(Options { port: 0, announce: false, clock: clock.clone(), ..Options::new(d.0.clone(), "x", "1") }, room.clone()).unwrap();
    a.command(&Command::AddTime { secs: 310 }).unwrap();
    a.command(&Command::Message { text: "a".into() }).unwrap();
    until("unlocked", || room.0.count("unlock") == 1);
    clock.forward(20);
    assert_eq!(a.status().state, State::Playing);
    clock.forward(400);
    // twice when the warning failed only now
    until("locked", || room.0.count("lock TimeUp") >= 1);
    a.command(&Command::EndSession).unwrap();
    until("locked for the next", || room.0.count("lock Free") >= 2);
}

#[test]
fn half_a_pairing_costs_a_try() {
    let b = Bench::new();
    let code = b.code();
    // the generator's own point, as SPAKE2's first message: a station answers it, and learns nothing more
    let mut m = b"POGUE-ARCADE\x01P\x00\x21A\x58".to_vec();
    m.extend([0x66; 31]);
    for _ in 0..3 {
        assert_eq!(say(b.addr(), &m).len(), 35);
    }
    assert_eq!(say(b.addr(), &m), b"");
    let (_d, c) = console();
    assert_eq!(c.pair(&b.addr().to_string(), &code), Err(PairFailed::NotPairing));
}

#[test]
fn a_code_is_for_one_app() {
    let b = Bench::new();
    let code = b.code();
    let (_d, c) = console();
    let (_d2, c2) = console();
    let to = b.addr().to_string();
    assert!(c.pair(&to, &code).is_ok());
    assert_eq!(c2.pair(&to, &code), Err(PairFailed::NotPairing));
    assert_eq!(b.s().owners().len(), 1);
}

#[test]
fn a_false_station() {
    // it shows a code of its own, in the place of the real one, whose code the owner types in
    let (real, fake) = (Bench::new(), Bench::new());
    let code = real.code();
    while fake.code() == code {}
    let (_d, c) = console();
    assert_eq!(c.pair(&fake.addr().to_string(), &code), Err(PairFailed::WrongCode));
    assert!(c.stations().is_empty() && fake.s().owners().is_empty());
    // and it takes the place of a station that is paired
    let (_d, c) = real.paired();
    let mut real = real;
    let port = real.addr().port();
    real.station = None;
    until("gone", || c.stations()[0].link != Link::Connected);
    let mut fake = fake;
    fake.start(port);
    until("refused", || c.stations()[0].link == Link::Refused);
    assert!(!add(&c, 60));
    fake.station = None;
    real.start(port);
    until("back", || c.stations()[0].link == Link::Connected);
}

#[test]
fn replayed() {
    let b = Bench::new();
    let m = Middle::new(b.addr());
    let (_d, c) = console();
    c.pair(&m.addr.to_string(), &b.code()).unwrap();
    until("connected", || c.stations()[0].link == Link::Connected);
    add(&c, 600);
    assert_eq!(result(&c), None);
    drop(c);
    b.clock.forward(1);
    let all = m.seen.lock().unwrap().clone();
    assert!(all.len() >= 2 && all.iter().any(|x| x.len() > 300));
    // every conversation again, byte for byte, and with its messages in another order (one may have ended before a word was said)
    for t in all.iter().filter(|t| t.len() > 14) {
        for _ in 0..3 {
            say(b.addr(), t);
        }
        let mut twice = t.clone();
        twice.extend(&t[14..]);
        say(b.addr(), &twice);
    }
    assert_eq!(b.left(), 599);
    assert_eq!(b.s().owners().len(), 1);
}

#[test]
fn a_lost_answer_isnt_done_twice() {
    let b = Bench::new();
    let m = Middle::new(b.addr());
    let (_d, c) = console();
    c.pair(&m.addr.to_string(), &b.code()).unwrap();
    until("connected", || c.stations()[0].link == Link::Connected);
    m.hold_answers.store(true, Ordering::SeqCst);
    assert!(add(&c, 600));
    until("the station did it", || b.left() == 600);
    // the cable is pulled before the answer comes
    m.cut();
    m.hold_answers.store(false, Ordering::SeqCst);
    assert_eq!(result(&c), None);
    assert_eq!(b.left(), 600);
    assert!(!c.stations()[0].waiting);
}

#[test]
fn held_back_until_too_late() {
    let b = Bench::new();
    let m = Middle::new(b.addr());
    let (_d, c) = console();
    c.pair(&m.addr.to_string(), &b.code()).unwrap();
    until("connected", || c.stations()[0].link == Link::Connected);
    m.hold_requests.store(true, Ordering::SeqCst);
    assert!(add(&c, 600));
    std::thread::sleep(Duration::from_millis(200));
    b.clock.forward(30);
    m.hold_requests.store(false, Ordering::SeqCst);
    // the owner hears that it wasn't done, and it never is
    assert_eq!(result(&c), Some(Refusal::Late));
    assert_eq!(b.left(), 0);
    assert!(add(&c, 60));
    assert_eq!(result(&c), None);
    assert_eq!(b.left(), 60);
}

#[test]
fn changed_on_the_way() {
    let b = Bench::new();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let to = b.addr();
    let flip = Arc::new(AtomicBool::new(false));
    let f = flip.clone();
    std::thread::spawn(move || {
        for mut a in l.incoming().flatten() {
            let mut s = TcpStream::connect(to).unwrap();
            let (mut a2, mut s2) = (a.try_clone().unwrap(), s.try_clone().unwrap());
            std::thread::spawn(move || { let _ = std::io::copy(&mut s2, &mut a2); });
            let f = f.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n @ 1..) = a.read(&mut buf) {
                    if f.load(Ordering::SeqCst) { buf[n - 1] ^= 1; }
                    if s.write_all(&buf[..n]).is_err() { break }
                }
                let _ = s.shutdown(Shutdown::Both);
            });
        }
    });
    let (_d, c) = console();
    c.pair(&addr.to_string(), &b.code()).unwrap();
    until("connected", || c.stations()[0].link == Link::Connected);
    flip.store(true, Ordering::SeqCst);
    add(&c, 600);
    until("noticed", || c.stations()[0].link != Link::Connected);
    assert_eq!(b.left(), 0);
}

#[test]
fn the_cable_pulled() {
    let mut b = Bench::new();
    let (_d, c) = b.paired();
    add(&c, 600);
    assert_eq!(result(&c), None);
    let port = b.addr().port();
    let m = b.station.take();
    drop(m);
    until("gone", || c.stations()[0].link != Link::Connected);
    assert!(!add(&c, 600), "nothing is kept for later");
    // the station counts on without the network
    b.start(port);
    drop(c);
    b.clock.forward(601);
    until("locked", || b.room.count("lock TimeUp") == 1);
    assert_eq!(b.s().status().state, State::TimeUp);
}

#[test]
fn the_computer_started_again() {
    let mut b = Bench::new();
    let (_d, c) = b.paired();
    add(&c, 600);
    assert_eq!(result(&c), None);
    let port = b.addr().port();
    b.station = None;
    b.clock.restart("boot-2");
    b.start(port);
    until("back", || c.stations()[0].status.as_ref().unwrap().state == State::Restarted);
    assert!((580..=590).contains(&c.stations()[0].left_secs));
    assert_eq!(b.room.count("begin false"), 1);
    c.give(&c.stations()[0].key.clone(), None, Command::Unlock);
    assert_eq!(result(&c), None);
    assert_eq!(b.s().status().state, State::Playing);
}

#[test]
fn two_owners() {
    let b = Bench::new();
    let (_d, c) = b.paired();
    let (_d2, c2) = b.paired();
    assert_eq!(b.s().owners().len(), 2);
    add(&c, 600);
    add(&c2, 60);
    assert_eq!((result(&c), result(&c2)), (None, None));
    assert_eq!(b.left(), 660);
    // one is unpaired: its open connection ends too
    let key = b.s().owners()[1].key;
    b.s().forget(&key).unwrap();
    until("unpaired", || c2.stations()[0].link == Link::Refused);
    assert!(!add(&c2, 60));
    assert!(add(&c, 60));
    assert_eq!(result(&c), None);
    assert_eq!(b.left(), 720);
}

#[test]
fn a_flood_of_connections() {
    let b = Bench::new();
    let (_d, c) = b.paired();
    let stop = AtomicBool::new(false);
    let to = b.addr();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                let mut open = vec![];
                while !stop.load(Ordering::SeqCst) {
                    if let Ok(mut x) = TcpStream::connect_timeout(&to, Duration::from_millis(300)) {
                        let _ = x.write_all(b"POGUE-ARCADE\x01T\x00");
                        open.push(x);
                    }
                    if open.len() > 40 {
                        open.remove(0);
                    }
                }
            });
        }
        // the owner's connection isn't touched by it
        std::thread::sleep(Duration::from_secs(2));
        for i in 1..=5 {
            assert!(add(&c, 10));
            assert_eq!(result(&c), None);
            assert_eq!(b.left(), 10 * i);
        }
        let threads = std::fs::read_dir("/proc/self/task").unwrap().flatten()
            .filter(|t| std::fs::read_to_string(t.path().join("comm")).is_ok_and(|n| n.trim() == "arcade-talk")).count();
        assert!(threads < 200, "{threads} threads");
        stop.store(true, Ordering::SeqCst);
    });
}

#[test]
fn a_slow_talker_is_cut_off() {
    let b = Bench::new();
    let mut s = TcpStream::connect(b.addr()).unwrap();
    let began = Instant::now();
    for c in b"POGUE-ARCADE\x01T\x00\x60aaaaaaaaaaaaaaaaaaaaaaaaaaaa" {
        if s.write_all(&[*c]).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    assert!(began.elapsed() < Duration::from_secs(8));
}

/// A station that closes the connection whenever it is told to show a message, and answers everything else.
#[test]
fn a_command_without_an_answer_holds_up_no_other() {
    use pogue_arcade_protocol::{keys::Keys, wire};
    let d = Dir::new();
    let keys = Keys::make().unwrap();
    let hex: String = keys.public.iter().map(|b| format!("{b:02x}")).collect();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::create_dir_all(&d.0).unwrap();
    std::fs::write(d.0.join("stations.json"), serde_json::json!([{"key": hex, "name": "False", "addr": l.local_addr().unwrap().to_string()}]).to_string()).unwrap();
    let began = Instant::now();
    std::thread::spawn(move || for mut s in l.incoming().flatten() {
        let keys = keys.clone();
        std::thread::spawn(move || -> std::io::Result<()> {
            let by = || Instant::now() + Duration::from_secs(30);
            wire::greeted(&mut s, by())?;
            let mut c = wire::answer_talk(s, &keys, |_| true, by())?;
            loop {
                let r: serde_json::Value = serde_json::from_slice(&c.read_bytes(by())?).unwrap_or_default();
                if r["what"]["do"] == "message" {
                    return Ok(());
                }
                c.send(&serde_json::json!({"status": {"protocol": 1, "name": "False", "version": "1", "state": "free", "left_secs": 0, "game": null, "session": null, "previous": null, "now": {"start": "s", "ms": began.elapsed().as_millis() as u64}}}))?;
            }
        });
    });
    let c = Console::open(&d.0, "Desk", Arc::new(|| {})).unwrap();
    until("it is there", || c.stations()[0].link == Link::Connected);
    let key = c.stations()[0].key;
    assert!(c.give(&key, None, Command::Message { text: "hello".into() }));
    assert!(c.give(&key, None, Command::Lock));
    let got = Mutex::new(vec![]);
    let end = Instant::now() + Duration::from_secs(60);
    while got.lock().unwrap().len() < 2 {
        assert!(Instant::now() < end, "the second command was never given");
        got.lock().unwrap().extend(c.events());
        std::thread::sleep(Duration::from_millis(50));
    }
    let done: Vec<(bool, Option<Refusal>)> = got.lock().unwrap().iter().map(|e| match e {
        Event::Done { what, refused, .. } => (matches!(what, Command::Message { .. }), *refused),
        _ => panic!("another event"),
    }).collect();
    assert_eq!(done, [(true, Some(Refusal::Late)), (false, None)]);
}
