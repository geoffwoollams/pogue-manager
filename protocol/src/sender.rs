//! The owner's side of updates: the files go to each station over a connection of their own, a piece at a time and never faster
//! than leaves room on the network for the games.
use crate::lock;
use crate::message::*;
use crate::owner::{Inner, Line, Load, Package};
use crate::wire::{self, Channel};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Stations that are sent something at the same time.
const AT_ONCE: u32 = 3;
/// How much one is sent before the next has its turn.
const TURN: u64 = 8 << 20;
const LONGEST_TURN: Duration = Duration::from_secs(10);
/// One that waits for its turn is heard this often: a station closes a connection it hears nothing on.
const HEARD: Duration = Duration::from_secs(5);
/// A station may not have taken a piece, but not again and again.
const MOST_LOST: u32 = 2;
/// Bytes a second: to all together, the same while anybody plays, and to a station where somebody does.
const FAST: u64 = 60 << 20;
const GENTLE: u64 = 4 << 20;
const PLAYING: u64 = 1 << 20;
const CONNECT: Duration = Duration::from_secs(2);
const SLOW: Duration = Duration::from_secs(3);
/// A bundle is sent whole at most so often: an honest station asks for it once more when it came wrong.
const MOST_WHOLE: u32 = 3;
/// How often a station may turn one away.
const MOST_NOT: u32 = 6;
/// A station with a slow disk is given this long for an answer.
const ANSWER: Duration = Duration::from_secs(30);

/// One update on its way to one station.
pub struct Run {
    pub id: String,
    files: Vec<Package>,
    install: bool,
    stop: AtomicBool,
}
impl Run {
    pub fn new(id: String, files: Vec<Package>, install: bool) -> Run {
        Run { id, files, install, stop: AtomicBool::new(false) }
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

/// Bundles on their way to one station.
pub struct GamesRun {
    pub id: String,
    files: Vec<Load>,
    stop: AtomicBool,
}
impl GamesRun {
    pub fn new(id: String, files: Vec<Load>) -> GamesRun {
        GamesRun { id, files, stop: AtomicBool::new(false) }
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}
/// The bundles named in one message.
const PAGE: usize = 50;

struct File<'a> {
    path: &'a std::path::Path,
    sha256: &'a str,
    size: u64,
}
enum Sent {
    All,
    Stopped,
    /// The station won't have it.
    Not(Why),
}

/// How fast everything goes together, and whose turn it is.
#[derive(Default)]
pub struct Pace {
    next: Mutex<Option<Instant>>,
    line: Mutex<Queue>,
    bell: Condvar,
}

#[derive(Default)]
struct Queue {
    busy: u32,
    /// Who waits, the first come first.
    waiting: BTreeSet<u64>,
    last: u64,
}

/// A turn, given back however it ends.
struct Turn<'a>(&'a Pace);
impl Drop for Turn<'_> {
    fn drop(&mut self) {
        lock(&self.0.line).busy -= 1;
        self.0.bell.notify_all();
    }
}

fn takes(bytes: u64, rate: u64) -> Duration {
    Duration::from_secs_f64(bytes as f64 / rate as f64)
}

impl Pace {
    /// Waits for a turn; None when the run was stopped. `heard` is called now and then meanwhile.
    fn turn(&self, stopped: &dyn Fn() -> bool, mut heard: impl FnMut() -> std::io::Result<()>) -> std::io::Result<Option<Turn<'_>>> {
        let mut q = lock(&self.line);
        q.last += 1;
        let me = q.last;
        q.waiting.insert(me);
        let mut last = Instant::now();
        let out = loop {
            if stopped() {
                break Ok(None);
            }
            if q.busy < AT_ONCE && q.waiting.first() == Some(&me) {
                q.busy += 1;
                break Ok(Some(Turn(self)));
            }
            if last.elapsed() > HEARD {
                // the others don't wait for its answer; it keeps its place
                q.waiting.remove(&me);
                drop(q);
                self.bell.notify_all();
                let r = heard();
                q = lock(&self.line);
                q.waiting.insert(me);
                last = Instant::now();
                if let Err(e) = r {
                    break Err(e);
                }
                continue;
            }
            q = self.bell.wait_timeout(q, Duration::from_millis(500)).map(|x| x.0).unwrap_or_else(|e| e.into_inner().0);
        };
        q.waiting.remove(&me);
        drop(q);
        self.bell.notify_all();
        out
    }

    /// Waits until this many bytes may go.
    fn wait(&self, bytes: u64, rate: u64) {
        let until = {
            let mut n = lock(&self.next);
            let now = Instant::now();
            let at = n.filter(|t| *t > now).unwrap_or(now);
            *n = Some(at + takes(bytes, rate));
            at
        };
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
    }
}

enum End {
    /// It is there, or the station said why it won't take it.
    Over(Option<Why>),
    /// Something that came was no good though it was right here: once more from the start.
    Again,
}

impl Inner {
    pub fn send(&self, line: &Arc<Line>, run: &Arc<Run>) {
        let mut wait = Duration::from_millis(500);
        let mut again = false;
        while !run.stopped() {
            match line.place() {
                Err(()) => return,
                Ok(None) => {}
                Ok(Some((addr, key))) => {
                    let c = TcpStream::connect_timeout(&addr, CONNECT).and_then(|s| wire::talk(s, &self.keys, &key, Instant::now() + ANSWER));
                    match c.and_then(|c| self.send_all(line, run, c)) {
                        Ok(End::Again) if !again => {
                            again = true;
                            continue;
                        }
                        Ok(End::Again) => return self.sent(line, run, Some(Why::WrongFile)),
                        Ok(End::Over(why)) => return self.sent(line, run, why),
                        // the cable, or the station: it goes on where it stopped
                        Err(e) if e.kind() != ErrorKind::NotFound => {}
                        Err(e) => {
                            crate::log(e);
                            return self.sent(line, run, Some(Why::Gone));
                        }
                    }
                }
            }
            std::thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_secs(4));
        }
    }

    fn sent(&self, line: &Line, run: &Arc<Run>, why: Option<Why>) {
        line.sent(run, why);
        (self.wake)();
    }

    fn send_all(&self, line: &Line, run: &Run, mut c: Channel) -> std::io::Result<End> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        let mut ask = |r: &Request| -> std::io::Result<Answer> {
            c.send(r)?;
            c.read(Instant::now() + ANSWER)
        };
        let at = ask(&Request::Status)?.status.now;
        if run.stopped() {
            return Ok(End::Over(None));
        }
        let a = ask(&Request::Update {
            at,
            id: run.id.clone(), items: run.files.iter().map(|p| p.item.clone()).collect(), install: run.install })?;
        let have = match (a.have, a.why) {
            (Some(h), None) if h.len() == run.files.len() => h,
            (_, why) => return Ok(End::Over(Some(why.unwrap_or(Why::Unknown)))),
        };
        let resumed = have.iter().any(|h| *h > 0);
        for (p, have) in run.files.iter().zip(have) {
            let stopped = || run.stopped();
            match self.send_file(line, &mut c, &File { path: &p.file, sha256: &p.item.sha256, size: p.item.size }, have, &stopped)? {
                Sent::All => {}
                Sent::Stopped => return Ok(End::Over(None)),
                Sent::Not(why) => return Ok(End::Over(Some(why))),
            }
        }
        // until it has looked at what came
        while !run.stopped() && !run.files.is_empty() {
            c.send(&Request::Status)?;
            let a: Answer = c.read(Instant::now() + ANSWER)?;
            let u = a.status.update.filter(|u| u.plan == run.id).unwrap_or_default();
            match (u.step, u.why) {
                (Step::Checking | Step::Receiving, _) => std::thread::sleep(Duration::from_millis(300)),
                (Step::Failed, Some(Why::WrongFile)) if resumed => return Ok(End::Again),
                _ => break,
            }
        }
        Ok(End::Over(None))
    }

    /// Sends a file from byte `at` on, in turns with the other stations, and slowly while somebody plays.
    fn send_file(&self, line: &Line, c: &mut Channel, file: &File, mut at: u64, stopped: &dyn Fn() -> bool) -> std::io::Result<Sent> {
        let mut turn = None;
        let mut lost = 0;
        let mut turn_began = Instant::now();
        let (mut in_turn, mut rate_at) = (0, None::<(Instant, bool, bool)>);
        let mut mine = Instant::now();
        // one that takes long to answer goes on beside the others, not in the place of one
        let mut slow = false;
        let mut f = std::fs::File::open(file.path).map_err(|e| std::io::Error::new(ErrorKind::NotFound, format!("{}: {e}", file.path.display())))?;
        f.seek(SeekFrom::Start(at))?;
        let mut sha = [0u8; 32];
        for (i, b) in sha.iter_mut().enumerate() {
            *b = file.sha256.get(2 * i..2 * i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0);
        }
        while at < file.size {
            if stopped() {
                return Ok(Sent::Stopped);
            }
            if !slow && turn.is_none() || in_turn >= TURN || turn_began.elapsed() > LONGEST_TURN {
                drop(turn.take());
                in_turn = 0;
                turn = self.pace.turn(stopped, || {
                    c.send(&Request::Status)?;
                    c.read::<Answer>(Instant::now() + ANSWER).map(|_| ())
                })?;
                turn_began = Instant::now();
                continue;
            }
            let mut m = vec![PIECE];
            m.extend(sha);
            m.extend(at.to_be_bytes());
            let n = (&mut f).take((file.size - at).min(PIECE_SIZE as u64)).read_to_end(&mut m).map_err(|e| std::io::Error::new(ErrorKind::NotFound, format!("{}: {e}", file.path.display())))? as u64;
            if n == 0 {
                // shorter than it was
                return Ok(Sent::Not(Why::WrongFile));
            }
            let (_, any, here) = *rate_at.get_or_insert_with(|| (Instant::now(), self.any_plays(), line.plays()));
            if rate_at.is_some_and(|r| r.0.elapsed() > Duration::from_millis(500)) {
                rate_at = None;
            }
            if here {
                std::thread::sleep(mine.saturating_duration_since(Instant::now()));
                mine = mine.max(Instant::now()) + takes(n, PLAYING);
            }
            self.pace.wait(n, if any { GENTLE } else { FAST });
            c.send_bytes(&m)?;
            let sent = Instant::now();
            let t: Took = c.read(Instant::now() + ANSWER)?;
            slow = sent.elapsed() > SLOW;
            if slow {
                drop(turn.take());
                (in_turn, turn_began) = (0, Instant::now());
            }
            if let Some(why) = t.why {
                return Ok(Sent::Not(why));
            }
            lost += (t.have < at + n) as u32;
            if lost > MOST_LOST {
                return Ok(Sent::Not(Why::WrongFile));
            }
            in_turn += n;
            at += n;
            if t.have != at {
                at = t.have.min(file.size);
                f.seek(SeekFrom::Start(at))?;
            }
        }
        Ok(Sent::All)
    }

    /// Gives a station its bundles, whichever it wants next, until it says that nothing is left to do.
    pub fn send_games(&self, line: &Arc<Line>, run: &Arc<GamesRun>) {
        let mut wait = Duration::from_millis(500);
        while !run.stopped() {
            match line.place() {
                Err(()) => return,
                Ok(None) => {}
                Ok(Some((addr, key))) => {
                    let c = TcpStream::connect_timeout(&addr, CONNECT).and_then(|s| wire::talk(s, &self.keys, &key, Instant::now() + ANSWER));
                    match c.and_then(|c| self.send_list(line, run, c, &mut wait)) {
                        Ok(why) => {
                            line.sent_games(run, why);
                            return (self.wake)();
                        }
                        Err(e) if e.kind() != ErrorKind::NotFound => {}
                        Err(e) => {
                            crate::log(e);
                            line.sent_games(run, Some(Why::Gone));
                            return (self.wake)();
                        }
                    }
                }
            }
            std::thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_secs(4));
        }
    }

    fn send_list(&self, line: &Line, run: &GamesRun, mut c: Channel, wait: &mut Duration) -> std::io::Result<Option<Why>> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        let ask = |c: &mut Channel, r: &Request| -> std::io::Result<Answer> {
            c.send(r)?;
            c.read(Instant::now() + ANSWER)
        };
        let at = ask(&mut c, &Request::Status)?.status.now;
        let of = run.files.len() as u32;
        let mut from = 0;
        loop {
            if run.stopped() {
                return Ok(None);
            }
            let bundles: Vec<Bundle> = run.files.iter().skip(from as usize).take(PAGE).map(|f| Bundle { title: crate::clean(&f.bundle.title, crate::contents::LONGEST), ..f.bundle.clone() }).collect();
            let n = bundles.len() as u32;
            let a = ask(&mut c, &Request::Send(SendList { id: run.id.clone(), from, of, bundles, at: at.clone() }))?;
            if a.why.is_some() || a.refused.is_some() {
                return Ok(Some(a.why.unwrap_or(Why::Unknown)));
            }
            from += n;
            if from >= of {
                break;
            }
        }
        *wait = Duration::from_millis(500);
        let stopped = || run.stopped();
        // those that aren't here, or aren't what they were: said at once, so that the others don't wait for them
        let gone: Vec<(String, Why)> = run.files.iter().filter_map(|f| {
            let why = match f.file.metadata() {
                Ok(m) if m.is_file() && m.len() == f.bundle.size => return None,
                Ok(_) => Why::WrongFile,
                Err(_) => Why::Gone,
            };
            crate::log(format_args!("{}: {why:?}", f.file.display()));
            Some((f.bundle.sha256.clone(), why))
        }).collect();
        for some in gone.chunks(500) {
            ask(&mut c, &Request::Without { id: run.id.clone(), bundles: some.to_vec() })?;
        }
        let mut pause = Duration::from_millis(50);
        // how often each was sent, and turned away; none is sent for ever
        let mut tries: HashMap<String, (u32, u32)> = HashMap::new();
        let mut without: HashSet<String> = HashSet::new();
        while !run.stopped() && of > 0 {
            let s = ask(&mut c, &Request::Status)?.status.contents.unwrap_or_default();
            if s.plan != run.id {
                return Ok(Some(Why::Overtaken));
            }
            if s.step == Step::Done {
                break;
            }
            // updates go first
            let Some(w) = s.wants.filter(|_| !line.updates()) else {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(1));
                continue;
            };
            pause = Duration::from_millis(50);
            let Some(f) = run.files.iter().find(|f| f.bundle.sha256 == w.sha256) else { return Ok(Some(Why::BadList)) };
            if without.contains(&w.sha256) {
                return Ok(Some(Why::WrongFile));
            }
            let sent = self.send_file(line, &mut c, &File { path: &f.file, sha256: &w.sha256, size: f.bundle.size }, w.have.min(f.bundle.size), &|| stopped() || line.updates());
            let n = tries.entry(w.sha256.clone()).or_default();
            let why = match sent {
                Ok(Sent::Stopped) => None,
                Ok(Sent::All) => {
                    n.0 += 1;
                    (n.0 >= MOST_WHOLE).then_some(Why::WrongFile)
                }
                Ok(Sent::Not(why)) => {
                    n.1 += 1;
                    std::thread::sleep(Duration::from_secs(1));
                    (n.1 >= MOST_NOT).then_some(why)
                }
                // the file here
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    crate::log(e);
                    Some(Why::Gone)
                }
                Err(e) => return Err(e),
            };
            if let Some(why) = why {
                // the station goes on with the next
                without.insert(w.sha256.clone());
                ask(&mut c, &Request::Without { id: run.id.clone(), bundles: vec![(w.sha256, why)] })?;
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_faster_than_that() {
        let p = Arc::new(Pace::default());
        let began = Instant::now();
        let all: Vec<_> = (0..4).map(|_| {
            let p = p.clone();
            std::thread::spawn(move || (0..5).for_each(|_| p.wait(100_000, 4_000_000)))
        }).collect();
        all.into_iter().for_each(|t| t.join().unwrap());
        // 2 MB at 4 MB a second, but for the last piece
        assert!(began.elapsed() >= Duration::from_millis(470));
        let r = Run::new("x".into(), vec![], false);
        let turns: Vec<_> = (0..AT_ONCE).map(|_| p.turn(&|| r.stopped(), || Ok(())).unwrap().unwrap()).collect();
        r.stop();
        assert!(p.turn(&|| r.stopped(), || Ok(())).unwrap().is_none());
        drop(turns);
        let r = Run::new("y".into(), vec![], false);
        assert!(p.turn(&|| r.stopped(), || Ok(())).unwrap().is_some());
    }

    #[test]
    fn a_silent_one_at_the_front() {
        let p = Arc::new(Pace::default());
        let turns: Vec<_> = (0..AT_ONCE).map(|_| p.turn(&|| false, || Ok(())).unwrap().unwrap()).collect();
        let began = Instant::now();
        let (a, b) = (p.clone(), p.clone());
        let silent = std::thread::spawn(move || { let r = a.turn(&|| false, || { std::thread::sleep(ANSWER); Err(ErrorKind::TimedOut.into()) }).map(|_| ()); r.is_err() });
        std::thread::sleep(Duration::from_millis(300));
        let good = std::thread::spawn(move || { let _t = b.turn(&|| false, || Ok(())).unwrap().unwrap(); Instant::now() });
        std::thread::sleep(Duration::from_millis(6000));
        drop(turns);
        let free = began.elapsed();
        let got = good.join().unwrap() - began;
        assert!(silent.join().unwrap() && lock(&p.line).waiting.is_empty() && lock(&p.line).busy == 0);
        assert!(got - free < Duration::from_secs(2));
    }
}
