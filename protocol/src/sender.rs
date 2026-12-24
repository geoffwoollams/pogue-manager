//! The owner's side of updates: the files go to each station over a connection of their own, a piece at a time and never faster
//! than leaves room on the network for the games.
use crate::lock;
use crate::message::*;
use crate::owner::{Inner, Line, Package};
use crate::wire::{self, Channel};
use std::collections::BTreeSet;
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
    fn turn(&self, run: &Run, mut heard: impl FnMut() -> std::io::Result<()>) -> std::io::Result<Option<Turn<'_>>> {
        let mut q = lock(&self.line);
        q.last += 1;
        let me = q.last;
        q.waiting.insert(me);
        let mut last = Instant::now();
        let out = loop {
            if run.stopped() {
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
        let mut turn = None;
        let mut lost = 0;
        let mut turn_began = Instant::now();
        let (mut in_turn, mut rate_at) = (0, None::<(Instant, bool, bool)>);
        let mut mine = Instant::now();
        for (p, have) in run.files.iter().zip(have) {
            let mut at = have;
            let mut f = std::fs::File::open(&p.file).map_err(|e| std::io::Error::new(ErrorKind::NotFound, format!("{}: {e}", p.file.display())))?;
            f.seek(SeekFrom::Start(at))?;
            let mut sha = [0u8; 32];
            for (i, b) in sha.iter_mut().enumerate() {
                *b = p.item.sha256.get(2 * i..2 * i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0);
            }
            while at < p.item.size {
                if run.stopped() {
                    return Ok(End::Over(None));
                }
                if turn.is_none() || in_turn >= TURN || turn_began.elapsed() > LONGEST_TURN {
                    drop(turn.take());
                    in_turn = 0;
                    turn = self.pace.turn(run, || {
                        c.send(&Request::Status)?;
                        c.read::<Answer>(Instant::now() + ANSWER).map(|_| ())
                    })?;
                    turn_began = Instant::now();
                    continue;
                }
                let mut m = vec![PIECE];
                m.extend(sha);
                m.extend(at.to_be_bytes());
                let n = (&mut f).take((p.item.size - at).min(PIECE_SIZE as u64)).read_to_end(&mut m)? as u64;
                if n == 0 {
                    // shorter than it was
                    return Ok(End::Over(Some(Why::WrongFile)));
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
                let t: Took = c.read(Instant::now() + ANSWER)?;
                if let Some(why) = t.why {
                    return Ok(End::Over(Some(why)));
                }
                lost += (t.have < at + n) as u32;
                if lost > MOST_LOST {
                    return Ok(End::Over(Some(Why::WrongFile)));
                }
                in_turn += n;
                at += n;
                if t.have != at {
                    at = t.have.min(p.item.size);
                    f.seek(SeekFrom::Start(at))?;
                }
            }
        }
        drop(turn);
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
        let turns: Vec<_> = (0..AT_ONCE).map(|_| p.turn(&r, || Ok(())).unwrap().unwrap()).collect();
        r.stop();
        assert!(p.turn(&r, || Ok(())).unwrap().is_none());
        drop(turns);
        let r = Run::new("y".into(), vec![], false);
        assert!(p.turn(&r, || Ok(())).unwrap().is_some());
    }

    #[test]
    fn a_silent_one_at_the_front() {
        let p = Arc::new(Pace::default());
        let run = || Run::new("x".into(), vec![], false);
        let turns: Vec<_> = (0..AT_ONCE).map(|_| p.turn(&run(), || Ok(())).unwrap().unwrap()).collect();
        let began = Instant::now();
        let (a, b) = (p.clone(), p.clone());
        let silent = std::thread::spawn(move || { let r = a.turn(&run(), || { std::thread::sleep(ANSWER); Err(ErrorKind::TimedOut.into()) }).map(|_| ()); r.is_err() });
        std::thread::sleep(Duration::from_millis(300));
        let good = std::thread::spawn(move || { let _t = b.turn(&run(), || Ok(())).unwrap().unwrap(); Instant::now() });
        std::thread::sleep(Duration::from_millis(6000));
        drop(turns);
        let free = began.elapsed();
        let got = good.join().unwrap() - began;
        assert!(silent.join().unwrap() && lock(&p.line).waiting.is_empty() && lock(&p.line).busy == 0);
        assert!(got - free < Duration::from_secs(2));
    }
}
