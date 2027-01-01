//! The owner's side of updates: the files go to each station over a connection of their own, a piece at a time and never faster
//! than leaves room on the network for the games.
use crate::lock;
use crate::message::*;
use crate::owner::{Inner, Line, Load, Package, Stock};
use crate::wire::{self, Channel};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Stations that are sent something at the same time.
const AT_ONCE: u32 = 3;
/// How much one is sent before the next has its turn.
const TURN: u64 = 8 << 20;
const LONGEST_TURN: Duration = Duration::from_secs(10);
/// One that waits for its turn is heard this often: a station closes a connection it hears nothing on.
const HEARD: Duration = Duration::from_secs(5);
/// So often a piece is given whole: no station gets it for ever.
const MOST_GIVEN: u32 = 6;
/// A station may not have taken a piece, but not again and again.
const MOST_LOST: u32 = 2;
/// Bytes a second: to all together, the same while anybody plays, and to a station where somebody does.
pub(crate) const FAST: u64 = 60 << 20;
const GENTLE: u64 = 4 << 20;
/// While anybody plays it goes faster and slower between these: answers that take longer than they could are a network that is
/// filling up, and the games feel that first.
const GENTLEST: u64 = 1 << 20;
const LESS_GENTLE: u64 = 40 << 20;
const LATE: Duration = Duration::from_millis(12);
const JUDGED_EVERY: Duration = Duration::from_millis(500);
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
    /// The bytes that went, over however many connections.
    sent: AtomicU64,
}
impl Run {
    pub fn new(id: String, files: Vec<Package>, install: bool) -> Run {
        Run { id, files, install, stop: AtomicBool::new(false), sent: AtomicU64::new(0) }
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
    /// What was tried, over however many connections: a station that breaks off and comes again doesn't begin anew with it.
    tried: Mutex<Tried>,
    /// The bytes of each that went.
    sent: Mutex<HashMap<String, u64>>,
}

/// How often each piece was turned away, and given.
type Lost = HashMap<(String, u32), (u32, u32)>;

#[derive(Default)]
struct Tried {
    /// How often each was sent whole, and turned away; none is sent for ever.
    whole: HashMap<String, (u32, u32)>,
    without: HashSet<String>,
    lost: Lost,
}
impl GamesRun {
    pub fn large(&self) -> impl Iterator<Item = &String> {
        self.files.iter().filter(|f| f.bundle.size > CHUNK).map(|f| &f.bundle.sha256)
    }
    pub fn new(id: String, files: Vec<Load>) -> GamesRun {
        GamesRun { id, files, stop: AtomicBool::new(false), tried: Mutex::default(), sent: Mutex::default() }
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
    gentle: Mutex<Gentle>,
}

/// How fast it goes while somebody plays.
struct Gentle {
    rate: u64,
    since: Instant,
    good: u32,
    late: u32,
}
impl Default for Gentle {
    fn default() -> Gentle {
        Gentle { rate: GENTLE, since: Instant::now(), good: 0, late: 0 }
    }
}
impl Gentle {
    fn judge(&mut self, late: bool, for_long: bool) {
        if late { self.late += 1 } else { self.good += 1 }
        let all = self.good + self.late;
        if !for_long || all < 8 {
            return;
        }
        // a station that writes to its disk is late now and then
        self.rate = if self.late * 4 > all { self.rate * 7 / 10 } else { self.rate * 9 / 8 }.clamp(GENTLEST, LESS_GENTLE);
        (self.good, self.late, self.since) = (0, 0, Instant::now());
    }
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

    pub fn gentle(&self) -> u64 {
        lock(&self.gentle).rate
    }
    fn answered(&self, late: bool) {
        let mut g = lock(&self.gentle);
        let for_long = g.since.elapsed() > JUDGED_EVERY;
        g.judge(late, for_long);
    }

    /// Waits until this many bytes may go.
    pub fn wait(&self, bytes: u64, rate: u64) {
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

/// The SHA-256 of these digits.
pub(crate) fn digits(hex: &str) -> [u8; 32] {
    let mut sha = [0u8; 32];
    for (i, b) in sha.iter_mut().enumerate() {
        *b = hex.get(2 * i..2 * i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0);
    }
    sha
}

/// What everything large goes to a station through: in turns with the others, and slowly while somebody plays.
struct Tap<'a> {
    inner: &'a Inner,
    line: &'a Line,
    turn: Option<Turn<'a>>,
    began: Instant,
    in_turn: u64,
    /// Whether anybody plays, and whether somebody does there, as was seen then.
    rate: Option<(Instant, bool, bool)>,
    mine: Instant,
    /// One that takes long to answer goes on beside the others, not in the place of one.
    slow: bool,
    /// The quickest answer from there.
    quickest: Duration,
}

impl<'a> Tap<'a> {
    fn new(inner: &'a Inner, line: &'a Line) -> Tap<'a> {
        Tap { inner, line, turn: None, began: Instant::now(), in_turn: 0, rate: None, mine: Instant::now(), slow: false, quickest: ANSWER }
    }

    /// Whether something may be sent now. When it isn't, a turn was waited for, and it is to be asked again.
    fn open(&mut self, c: &mut Channel, stopped: &dyn Fn() -> bool) -> std::io::Result<bool> {
        if !(!self.slow && self.turn.is_none() || self.in_turn >= TURN || self.began.elapsed() > LONGEST_TURN) {
            return Ok(true);
        }
        self.rest();
        self.turn = self.inner.pace.turn(stopped, || {
            c.send(&Request::Status)?;
            c.read::<Answer>(Instant::now() + ANSWER).map(|_| ())
        })?;
        self.began = Instant::now();
        Ok(false)
    }

    /// Gives the turn back.
    fn rest(&mut self) {
        self.turn = None;
        self.in_turn = 0;
    }

    /// Sends a message with `n` bytes of a file, once they may go.
    fn send(&mut self, c: &mut Channel, m: &[u8], n: u64) -> std::io::Result<Took> {
        let (_, any, here) = *self.rate.get_or_insert_with(|| (Instant::now(), self.inner.any_plays(), self.line.plays()));
        if self.rate.is_some_and(|r| r.0.elapsed() > Duration::from_millis(500)) {
            self.rate = None;
        }
        if here {
            std::thread::sleep(self.mine.saturating_duration_since(Instant::now()));
            self.mine = self.mine.max(Instant::now()) + takes(n, PLAYING);
        }
        self.inner.pace.wait(n, if any { self.inner.pace.gentle() } else { FAST });
        c.send_bytes(m)?;
        let sent = Instant::now();
        let t = c.read(Instant::now() + ANSWER)?;
        let took = sent.elapsed();
        self.slow = took > SLOW;
        self.quickest = self.quickest.min(took);
        if any {
            self.inner.pace.answered(took > self.quickest + LATE);
        }
        self.in_turn += n;
        if self.slow {
            self.rest();
            self.began = Instant::now();
        }
        Ok(t)
    }
}

/// The checksums of a file's pieces, counted once however many stations wait for them.
#[derive(Default)]
pub struct Sums(Mutex<HashMap<String, Arc<Counted>>>);
#[derive(Default)]
struct Counted {
    sums: Mutex<Option<Result<Arc<Vec<u8>>, String>>>,
    bell: Condvar,
}

impl Sums {
    /// `heard` is called now and then meanwhile. None when it was stopped.
    fn of(&self, f: &Stock, stopped: &dyn Fn() -> bool, mut heard: impl FnMut() -> std::io::Result<()>) -> std::io::Result<Option<Arc<Vec<u8>>>> {
        let mut all = lock(&self.0);
        let new = !all.contains_key(&f.file.sha256);
        let mine = all.entry(f.file.sha256.clone()).or_default().clone();
        drop(all);
        if new {
            let (f, to) = (f.clone(), mine.clone());
            std::thread::Builder::new().name("arcade-sums".into()).spawn(move || {
                let r = count(&f).map(Arc::new).map_err(|e| format!("{}: {e}", f.path.display()));
                *lock(&to.sums) = Some(r);
                to.bell.notify_all();
            })?;
        }
        let mut last = Instant::now();
        let mut s = lock(&mine.sums);
        loop {
            match &*s {
                Some(Ok(b)) => return Ok(Some(b.clone())),
                Some(Err(e)) => {
                    // the next one tries again
                    lock(&self.0).remove(&f.file.sha256);
                    return Err(std::io::Error::new(ErrorKind::NotFound, e.clone()));
                }
                None => {}
            }
            if stopped() {
                return Ok(None);
            }
            if last.elapsed() > HEARD {
                drop(s);
                heard()?;
                last = Instant::now();
                s = lock(&mine.sums);
                continue;
            }
            s = mine.bell.wait_timeout(s, Duration::from_millis(300)).map(|x| x.0).unwrap_or_else(|e| e.into_inner().0);
        }
    }
}

fn count(f: &Stock) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(&f.path)?;
    let (mut out, mut buf, mut size) = (Vec::new(), Vec::new(), 0);
    loop {
        buf.clear();
        let n = (&mut file).take(CHUNK).read_to_end(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        out.extend(Sha256::digest(&buf));
    }
    if size == f.file.size { Ok(out) } else { Err(std::io::Error::other("another size than it had")) }
}

/// Files on their way to one station.
pub struct FilesRun {
    pub id: String,
    files: Arc<Vec<Stock>>,
    stop: AtomicBool,
    /// The station lacks something that is being sent.
    sends: AtomicBool,
    /// Over however many connections.
    lost: Mutex<Lost>,
}
impl FilesRun {
    pub fn new(id: String, files: Arc<Vec<Stock>>) -> FilesRun {
        FilesRun { id, files, stop: AtomicBool::new(false), sends: AtomicBool::new(false), lost: Mutex::default() }
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}
impl FilesRun {
    pub fn sends(&self) -> bool {
        self.sends.load(Ordering::SeqCst)
    }
    /// Those that go in several pieces.
    pub fn large(&self) -> impl Iterator<Item = &String> {
        self.files.iter().filter(|f| f.file.size > CHUNK).map(|f| &f.file.sha256)
    }
}
/// The files named in one message: with the longest names they fit.
const FILES_PAGE: usize = 100;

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
        // an honest station takes each byte once, and once more when a file came wrong
        let most = run.files.iter().fold(0u64, |n, p| n.saturating_add(p.item.size)).saturating_mul(MOST_WHOLE as u64);
        let may = |n: u64| run.sent.fetch_add(n, Ordering::SeqCst).saturating_add(n) <= most;
        for (p, have) in run.files.iter().zip(have) {
            let stopped = || run.stopped();
            match self.send_file(line, &mut c, &File { path: &p.file, sha256: &p.item.sha256, size: p.item.size }, have, &stopped, &may)? {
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

    /// Sends a file from byte `at` on, in turns with the other stations, and slowly while somebody plays. `may`: whether so many
    /// more bytes may still go.
    fn send_file(&self, line: &Line, c: &mut Channel, file: &File, mut at: u64, stopped: &dyn Fn() -> bool, may: &dyn Fn(u64) -> bool) -> std::io::Result<Sent> {
        let mut tap = Tap::new(self, line);
        let mut lost = 0;
        let mut f = std::fs::File::open(file.path).map_err(|e| std::io::Error::new(ErrorKind::NotFound, format!("{}: {e}", file.path.display())))?;
        f.seek(SeekFrom::Start(at))?;
        let sha = digits(file.sha256);
        while at < file.size {
            if stopped() {
                return Ok(Sent::Stopped);
            }
            if !tap.open(c, stopped)? {
                continue;
            }
            let mut m = vec![PIECE];
            m.extend(sha);
            m.extend(at.to_be_bytes());
            let n = (&mut f).take((file.size - at).min(PIECE_SIZE as u64)).read_to_end(&mut m).map_err(|e| std::io::Error::new(ErrorKind::NotFound, format!("{}: {e}", file.path.display())))? as u64;
            if n == 0 || !may(n) {
                // shorter than it was, or asked for again and again
                return Ok(Sent::Not(Why::WrongFile));
            }
            let t = tap.send(c, &m, n)?;
            if let Some(why) = t.why {
                return Ok(Sent::Not(why));
            }
            lost += (t.have < at + n) as u32;
            if lost > MOST_LOST {
                return Ok(Sent::Not(Why::WrongFile));
            }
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
            let a = ask(&mut c, &Request::Send(SendList { id: run.id.clone(), from, of, bundles, at: at.clone(), pieces: true }))?;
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
        let mut tried = lock(&run.tried);
        let Tried { whole: tries, without, lost } = &mut *tried;
        let mut gone: Vec<(String, Why)> = run.files.iter().filter_map(|f| {
            let why = match f.file.metadata() {
                Ok(m) if m.is_file() && m.len() == f.bundle.size => return None,
                Ok(_) => Why::WrongFile,
                Err(_) => Why::Gone,
            };
            crate::log(format_args!("{}: {why:?}", f.file.display()));
            Some((f.bundle.sha256.clone(), why))
        }).collect();
        // and those it was given often enough before the connection broke
        gone.extend(without.iter().filter(|w| !gone.iter().any(|g| g.0 == **w)).map(|w| (w.clone(), Why::WrongFile)).collect::<Vec<_>>());
        for some in gone.chunks(500) {
            ask(&mut c, &Request::Without { id: run.id.clone(), bundles: some.to_vec() })?;
        }
        let mut pause = Duration::from_millis(50);
        let mut tap = Tap::new(self, line);
        while !run.stopped() && of > 0 {
            let s = ask(&mut c, &Request::Status)?.status.contents.unwrap_or_default();
            if s.plan != run.id {
                return Ok(Some(Why::Overtaken));
            }
            if s.step == Step::Done {
                break;
            }
            // updates go first, and what games run on
            let first = || line.updates() || line.files();
            if !s.needs.is_empty() && !first() {
                let mut gave = false;
                for need in s.needs {
                    let Some(l) = run.files.iter().find(|f| f.bundle.sha256 == need.sha256 && !without.contains(&need.sha256)) else { continue };
                    gave = true;
                    let file = SharedFile { sha256: l.bundle.sha256.clone(), size: l.bundle.size, name: String::new(), version: String::new(), kind: FileKind::Published };
                    let f = Stock { file, path: l.file.clone() };
                    let r = if need.sums { self.give_sums(&mut c, &f, &stopped) } else { self.give_pieces(&mut c, &mut tap, &f, &need.pieces, lost, &|| stopped() || first()) };
                    let not = match r {
                        Ok(not) => not,
                        Err(e) if e.kind() == ErrorKind::NotFound => {
                            crate::log(e);
                            Some(Why::Gone)
                        }
                        Err(e) => return Err(e),
                    };
                    if let Some(why) = not {
                        without.insert(need.sha256.clone());
                        ask(&mut c, &Request::Without { id: run.id.clone(), bundles: vec![(need.sha256, why)] })?;
                    }
                }
                if gave {
                    pause = Duration::from_millis(50);
                    continue;
                }
            }
            tap.rest();
            let Some(w) = s.wants.filter(|_| !first()) else {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(1));
                continue;
            };
            pause = Duration::from_millis(50);
            let Some(f) = run.files.iter().find(|f| f.bundle.sha256 == w.sha256) else { return Ok(Some(Why::BadList)) };
            if without.contains(&w.sha256) {
                return Ok(Some(Why::WrongFile));
            }
            let most = f.bundle.size.saturating_mul(MOST_WHOLE as u64);
            let may = |n: u64| {
                let mut sent = lock(&run.sent);
                let all = sent.entry(w.sha256.clone()).or_default();
                *all = all.saturating_add(n);
                *all <= most
            };
            let sent = self.send_file(line, &mut c, &File { path: &f.file, sha256: &w.sha256, size: f.bundle.size }, w.have.min(f.bundle.size), &|| stopped() || first(), &may);
            let n = tries.entry(w.sha256.clone()).or_default();
            let why = match sent {
                Ok(Sent::Stopped) => None,
                Ok(Sent::All) => {
                    n.0 += 1;
                    (n.0 >= MOST_WHOLE).then_some(Why::WrongFile)
                }
                // all of it went often enough, over however many connections
                Ok(Sent::Not(_)) if lock(&run.sent).get(&w.sha256).is_some_and(|n| *n > most) => Some(Why::WrongFile),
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

    /// Gives a station the files it lacks, whichever it wants next, until it says that nothing is left to do.
    pub fn send_files(&self, line: &Arc<Line>, run: &Arc<FilesRun>) {
        let mut wait = Duration::from_millis(500);
        let stopped = || run.stop.load(Ordering::SeqCst);
        while !stopped() {
            match line.place() {
                Err(()) => return,
                Ok(None) => {}
                Ok(Some((addr, key))) => {
                    let c = TcpStream::connect_timeout(&addr, CONNECT).and_then(|s| wire::talk(s, &self.keys, &key, Instant::now() + ANSWER));
                    match c.and_then(|c| self.send_stock(line, run, c, &mut wait, &stopped)) {
                        Ok(why) => {
                            line.sent_files(run, why);
                            return (self.wake)();
                        }
                        // the cable, or the station: it goes on where it stopped
                        Err(e) => crate::log(format_args!("files: {e}")),
                    }
                    run.sends.store(false, Ordering::SeqCst);
                }
            }
            std::thread::sleep(wait);
            wait = (wait * 2).min(Duration::from_secs(4));
        }
    }

    fn send_stock(&self, line: &Line, run: &FilesRun, mut c: Channel, wait: &mut Duration, stopped: &dyn Fn() -> bool) -> std::io::Result<Option<Why>> {
        c.stream.set_write_timeout(Some(ANSWER))?;
        let ask = |c: &mut Channel, r: &Request| -> std::io::Result<Answer> {
            c.send(r)?;
            c.read(Instant::now() + ANSWER)
        };
        let at = ask(&mut c, &Request::Status)?.status.now;
        let of = run.files.len() as u32;
        let mut from = 0;
        loop {
            if stopped() {
                return Ok(None);
            }
            let files: Vec<SharedFile> = run.files.iter().skip(from as usize).take(FILES_PAGE).map(|f| f.file.clone()).collect();
            let n = files.len() as u32;
            let a = ask(&mut c, &Request::Files(FileList { id: run.id.clone(), from, of, files, at: at.clone() }))?;
            if a.why.is_some() || a.refused.is_some() {
                return Ok(Some(a.why.unwrap_or(Why::Unknown)));
            }
            from += n;
            if from >= of {
                break;
            }
        }
        *wait = Duration::from_millis(500);
        let places: HashMap<&str, &Stock> = run.files.iter().map(|f| (f.file.sha256.as_str(), f)).collect();
        let mut tap = Tap::new(self, line);
        let mut pause = Duration::from_millis(50);
        let mut lost = lock(&run.lost);
        while !stopped() && of > 0 {
            let s = ask(&mut c, &Request::Status)?.status.files.unwrap_or_default();
            if s.plan != run.id {
                return Ok(Some(Why::Overtaken));
            }
            if s.step == Step::Done {
                break;
            }
            run.sends.store(!s.needs.is_empty(), Ordering::SeqCst);
            // updates go first
            if s.needs.is_empty() || line.updates() {
                tap.rest();
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(1));
                continue;
            }
            pause = Duration::from_millis(50);
            for need in s.needs {
                let Some(f) = places.get(need.sha256.as_str()) else { return Ok(Some(Why::BadList)) };
                let r = if need.sums { self.give_sums(&mut c, f, stopped) } else { self.give_pieces(&mut c, &mut tap, f, &need.pieces, &mut lost, &|| stopped() || line.updates()) };
                let not = match r {
                    Ok(not) => not,
                    // the file here
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        crate::log(e);
                        Some(Why::Gone)
                    }
                    Err(e) => return Err(e),
                };
                if let Some(why) = not {
                    // the station goes on with the others
                    ask(&mut c, &Request::NoFiles { files: vec![(need.sha256, why)] })?;
                }
                if stopped() || line.updates() {
                    break;
                }
            }
        }
        Ok(None)
    }

    fn give_sums(&self, c: &mut Channel, f: &Stock, stopped: &dyn Fn() -> bool) -> std::io::Result<Option<Why>> {
        let sums = self.sums.of(f, stopped, || {
            c.send(&Request::Status)?;
            c.read::<Answer>(Instant::now() + ANSWER).map(|_| ())
        })?;
        let Some(sums) = sums else { return Ok(None) };
        for (i, some) in sums.chunks(32 * SUMS_AT_ONCE).enumerate() {
            let mut m = vec![SUMS];
            m.extend(digits(&f.file.sha256));
            m.extend(((i * SUMS_AT_ONCE) as u32).to_be_bytes());
            m.extend(some);
            c.send_bytes(&m)?;
            let t: Took = c.read(Instant::now() + ANSWER)?;
            if t.why.is_some() {
                // it said so in its status too, or has another list now
                break;
            }
        }
        Ok(None)
    }

    /// Why the file can't be given, if it can't.
    fn give_pieces(&self, c: &mut Channel, tap: &mut Tap, f: &Stock, pieces: &[u32], lost: &mut Lost, stopped: &dyn Fn() -> bool) -> std::io::Result<Option<Why>> {
        let here = |e: std::io::Error| std::io::Error::new(ErrorKind::NotFound, format!("{}: {e}", f.path.display()));
        let mut file = std::fs::File::open(&f.path).map_err(here)?;
        if file.metadata().map_err(here)?.len() != f.file.size {
            return Ok(Some(Why::WrongFile));
        }
        for n in pieces {
            let size = crate::files::piece_size(f.file.size, *n);
            if size == 0 {
                return Ok(Some(Why::BadList));
            }
            // no piece is given for ever to one that says it lacks it all the same, or breaks off in the middle of it
            let l = lost.entry((f.file.sha256.clone(), *n)).or_default();
            l.1 += 1;
            if l.1 > MOST_GIVEN {
                return Ok(Some(Why::WrongFile));
            }
            let mut data = vec![0; size as usize];
            file.seek(SeekFrom::Start(*n as u64 * CHUNK)).and_then(|_| file.read_exact(&mut data)).map_err(here)?;
            let mut at = 0;
            while at < data.len() {
                if stopped() {
                    // (it was this side that broke off)
                    lost.entry((f.file.sha256.clone(), *n)).or_default().1 -= 1;
                    return Ok(None);
                }
                if !tap.open(c, stopped)? {
                    continue;
                }
                let some = &data[at..data.len().min(at + PIECE_SIZE)];
                let mut m = vec![FILE];
                m.extend(digits(&f.file.sha256));
                m.extend(n.to_be_bytes());
                m.extend((at as u32).to_be_bytes());
                m.extend(some);
                let t = tap.send(c, &m, some.len() as u64)?;
                if t.why.is_none() && t.have as usize == at + some.len() {
                    at += some.len();
                    continue;
                }
                match t.why {
                    None if t.have as usize >= data.len() => break,
                    // it has another list, or gave this file up: its status says which
                    Some(why) if why != Why::WrongFile => return Ok(None),
                    _ => {}
                }
                let l = lost.entry((f.file.sha256.clone(), *n)).or_default();
                l.0 += 1;
                if l.0 > MOST_LOST {
                    return Ok(Some(Why::WrongFile));
                }
                at = if t.why.is_some() { 0 } else { t.have as usize };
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
    fn as_fast_as_the_network_likes() {
        let mut g = Gentle::default();
        let mut some = |late: u32, of: u32| {
            (0..of).for_each(|i| g.judge(i < late, i + 1 == of));
            g.rate
        };
        assert!((0..40).map(|_| some(1, 10)).last() == Some(LESS_GENTLE));
        assert!(some(5, 10) < LESS_GENTLE);
        assert!((0..40).map(|_| some(10, 10)).last() == Some(GENTLEST));
        assert!(some(0, 10) > GENTLEST);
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
        assert!(got.saturating_sub(free) < Duration::from_secs(2));
    }
}
