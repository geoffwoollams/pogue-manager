//! Stations of one desk give each other the large files it hands out, so that the desk sends each piece about once. The desk
//! introduces them, for a limited time and file by file. What comes from another station counts only when it has the checksum
//! that the desk gave; nothing goes either way while somebody plays here.
use crate::files::{Keep, Pick};
use crate::keys::{Keys, Public};
use crate::lock;
use crate::message::*;
use crate::sender::Pace;
use crate::wire::{self, Channel};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How many it is introduced to, and how many files each may share with it.
pub(crate) const MOST_FRIENDS: usize = 8;
pub(crate) const MOST_FILES: usize = 40;
const LONGEST_SECS: u64 = 900;
const SLOWEST: u64 = 1 << 20;
const FASTEST: u64 = 100 << 20;
/// Connections that this station answers at the same time.
const MOST_ANSWERED: usize = 2 * MOST_FRIENDS;
const CONNECT: Duration = Duration::from_secs(2);
const ANSWER: Duration = Duration::from_secs(10);
/// A piece that takes longer comes from somebody else.
const PIECE_IN: Duration = Duration::from_secs(20);
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// One that didn't answer is left alone for so long.
const PAUSE: Duration = Duration::from_secs(15);
/// A connection with nothing to fetch ends.
const IDLE: Duration = Duration::from_secs(20);
const MOST_WRONG: usize = 100;

#[derive(Clone)]
struct Known {
    by: Public,
    addr: SocketAddr,
    files: HashSet<String>,
    until: Instant,
}

#[derive(Default)]
struct Held {
    friends: HashMap<Public, Known>,
    wrong: Vec<Public>,
    said: HashMap<Public, u64>,
    /// Those that are being asked.
    busy: HashSet<Public>,
    after: HashMap<Public, Instant>,
    /// Until when what a desk said last is good.
    until: Option<Instant>,
    answered: HashMap<Public, usize>,
    speed: u64,
    took: u64,
    gave: u64,
}

#[derive(Default)]
pub(crate) struct Near {
    held: Mutex<Held>,
    give: Pace,
    take: Pace,
}

/// What the station lets it do.
pub(crate) trait Around: Send + Sync + 'static {
    fn near(&self) -> &Near;
    fn keys(&self) -> &Keys;
    /// The shared files, and the bundles.
    fn keeps(&self) -> Vec<&Keep>;
    /// Whether nothing is to go either way now.
    fn quiet(&self) -> bool;
    fn ends(&self) -> bool;
}

/// A connection's place.
struct Answered<'a>(&'a Near, Public);
impl Drop for Answered<'_> {
    fn drop(&mut self) {
        let mut h = lock(&self.0.held);
        if let Some(n) = h.answered.get_mut(&self.1) {
            *n -= 1;
        }
        h.answered.retain(|_, n| *n > 0);
    }
}

fn to_hex(bits: &[bool]) -> String {
    crate::hex(&bits.chunks(8).map(|c| c.iter().enumerate().fold(0, |b, (i, x)| b | (*x as u8) << i)).collect::<Vec<u8>>())
}
fn from_hex(s: &str, of: usize) -> Option<Vec<bool>> {
    if !s.is_ascii() || s.len() != of.div_ceil(8) * 2 {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect();
    let bytes = bytes?;
    Some((0..of).map(|i| bytes[i / 8] >> (i % 8) & 1 == 1).collect())
}

impl Near {
    /// What a desk says. `at`: when, by this station's clock.
    pub fn introduce(&self, by: &Public, me: &Public, friends: Vec<Friend>, secs: u32, speed: u64, at: u64) -> bool {
        let mut h = lock(&self.held);
        if h.said.get(by).is_some_and(|t| at < *t) {
            return false;
        }
        h.said.insert(*by, at);
        let until = Instant::now() + Duration::from_secs((secs as u64).min(LONGEST_SECS));
        h.until = Some(until);
        h.friends.retain(|_, f| f.by != *by);
        for f in friends.into_iter().filter(|f| f.key != *me).take(MOST_FRIENDS) {
            let files = f.files.into_iter().filter(|s| crate::files::is_sha(s)).take(MOST_FILES).collect();
            // what another desk said of the same one stays
            h.friends.entry(f.key).or_insert(Known { by: *by, addr: f.addr, files, until });
        }
        h.speed = speed.clamp(SLOWEST, FASTEST);
        true
    }

    pub fn forget(&self, by: &Public) {
        let mut h = lock(&self.held);
        h.said.remove(by);
        h.friends.retain(|_, f| f.by != *by);
    }

    fn friend(&self, key: &Public) -> Option<Known> {
        let h = lock(&self.held);
        h.friends.get(key).filter(|f| Instant::now() < f.until && !h.wrong.contains(key)).cloned()
    }

    pub fn knows(&self, key: &Public) -> bool {
        self.friend(key).is_some()
    }

    pub fn status(&self, keeps: &[&Keep]) -> NearStatus {
        let mut files: Vec<Holds> = keeps.iter().flat_map(|k| k.holds()).collect();
        // those that are coming first
        files.sort_by(|a, b| (a.pieces == a.of, &a.sha256).cmp(&(b.pieces == b.of, &b.sha256)));
        files.truncate(MOST_FILES);
        let h = lock(&self.held);
        NearStatus { files, wrong: h.wrong.clone(), took: h.took, gave: h.gave }
    }

    fn wait(&self, pace: &Pace, n: u64) {
        let speed = lock(&self.held).speed.max(SLOWEST);
        pace.wait(n, speed);
    }
}

/// Whether the two may give each other this file: the same desk said so, and it is one of that desk's.
fn shared(a: &dyn Around, f: &Known, sha: &str) -> bool {
    f.files.contains(sha) && a.keeps().iter().any(|k| match k.whose(sha) {
        Some(by) => by == f.by,
        // it is only kept for the others, and the list is another one now
        None => k.bits(sha).is_some(),
    })
}

/// Answers another station. `first` is its first request.
pub(crate) fn answer(a: &dyn Around, mut c: Channel, first: Vec<u8>) -> std::io::Result<()> {
    let near = a.near();
    let _place = {
        let mut h = lock(&near.held);
        if h.answered.values().sum::<usize>() >= MOST_ANSWERED || h.answered.get(&c.remote).is_some_and(|n| *n >= 2) {
            return Ok(());
        }
        *h.answered.entry(c.remote).or_default() += 1;
        Answered(near, c.remote)
    };
    c.stream.set_write_timeout(Some(ANSWER))?;
    let mut request = first;
    loop {
        // looked at each time: its time may be over
        let Some(f) = near.friend(&c.remote).filter(|_| !a.ends()) else { return Ok(()) };
        match serde_json::from_slice(&request).map_err(|_| std::io::Error::from(ErrorKind::InvalidData))? {
            NearAsk::Have { files } => {
                let mut has = NearHas::default();
                let mut room = 50_000usize;
                if !a.quiet() {
                    for sha in files.into_iter().take(MOST_FILES).filter(|s| shared(a, &f, s)) {
                        let Some(bits) = a.keeps().iter().find_map(|k| k.bits(&sha)) else { continue };
                        let bits = to_hex(&bits);
                        let Some(left) = room.checked_sub(bits.len() + 80) else { break };
                        room = left;
                        has.files.push((sha, bits));
                    }
                }
                c.send(&has)?;
                // never asked faster than makes sense
                std::thread::sleep(Duration::from_millis(20));
            }
            NearAsk::Piece { sha256, n } => {
                let data = if a.quiet() || !shared(a, &f, &sha256) { None } else { a.keeps().iter().find_map(|k| k.piece(&sha256, n)) };
                match data {
                    None => {
                        c.send_bytes(&[NOT_HERE])?;
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Some(data) => for some in data.chunks(PIECE_SIZE) {
                        // somebody began to play
                        if a.quiet() {
                            return Ok(());
                        }
                        near.wait(&near.give, some.len() as u64);
                        let mut m = Vec::with_capacity(1 + some.len());
                        m.push(HERE);
                        m.extend(some);
                        c.send_bytes(&m)?;
                        lock(&near.held).gave += some.len() as u64;
                    },
                }
            }
        }
        request = c.read_bytes(Instant::now() + IDLE + ANSWER)?;
    }
}

/// Begins to ask those that may have something. To be called now and then.
pub(crate) fn look<A: Around>(a: &Arc<A>) {
    let near = a.near();
    let now = Instant::now();
    let wanted: HashSet<String> = if a.quiet() { HashSet::new() } else { a.keeps().iter().flat_map(|k| k.lacks()).collect() };
    let ask: Vec<Public> = {
        let mut h = lock(&near.held);
        h.friends.retain(|_, f| now < f.until);
        h.after.retain(|_, t| now < *t);
        if h.friends.is_empty() {
            // it may have what others lack all the same: they aren't free now
            let over = h.until.is_none_or(|t| t <= now);
            drop(h);
            if over {
                a.keeps().iter().for_each(|k| k.seeds_for(None));
            }
            return;
        }
        let h = &mut *h;
        let some: Vec<Public> = h.friends.iter().filter(|(k, f)| !h.wrong.contains(k) && !h.busy.contains(*k) && !h.after.contains_key(*k) && f.files.iter().any(|s| wanted.contains(s))).map(|f| *f.0).collect();
        h.busy.extend(&some);
        some
    };
    for key in ask {
        let me = a.clone();
        let started = std::thread::Builder::new().name("arcade-near".into()).spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fetch(&*me, &key)));
            me.keeps().iter().for_each(|k| k.heard_of(&key, None));
            let mut h = lock(&me.near().held);
            h.busy.remove(&key);
            if !matches!(r, Ok(Ok(()))) {
                h.after.insert(key, Instant::now() + PAUSE);
            }
        });
        if started.is_err() {
            lock(&near.held).busy.remove(&key);
        }
    }
}

/// Gets from one station what it has, until there is nothing more.
fn fetch(a: &dyn Around, key: &Public) -> std::io::Result<()> {
    let near = a.near();
    let Some(f) = near.friend(key) else { return Ok(()) };
    let s = TcpStream::connect_timeout(&f.addr, CONNECT)?;
    let mut c = wire::talk(s, a.keys(), key, Instant::now() + ANSWER)?;
    c.stream.set_write_timeout(Some(ANSWER))?;
    let mut asked: Option<Instant> = None;
    let mut last = Instant::now();
    loop {
        let Some(f) = near.friend(key).filter(|_| !a.ends() && !a.quiet() && last.elapsed() < IDLE) else { return Ok(()) };
        if asked.is_none_or(|t| t.elapsed() > ASK_AGAIN) {
            asked = Some(Instant::now());
            let files: Vec<String> = a.keeps().iter().flat_map(|k| k.lacks()).filter(|s| shared(a, &f, s)).take(MOST_FILES).collect();
            c.send(&NearAsk::Have { files: files.clone() })?;
            let has: NearHas = c.read(Instant::now() + ANSWER)?;
            for k in a.keeps() {
                let of = |(sha, bits): &(String, String)| Some((sha.clone(), from_hex(bits, k.bits(sha).filter(|_| files.contains(sha))?.len())?));
                k.heard_of(key, Some(has.files.iter().filter_map(of).collect()));
            }
        }
        let Some((k, p)) = a.keeps().into_iter().find_map(|k| Some((k, k.pick(key)?))) else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        match piece(a, &mut c, &p) {
            Ok(None) => {
                k.picked(&p, None);
                asked = None;
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(Some(data)) => {
                last = Instant::now();
                if !k.picked(&p, Some(&data)) {
                    crate::log("another station sent something that isn't what it should be");
                    let mut h = lock(&near.held);
                    if h.wrong.len() < MOST_WRONG {
                        h.wrong.push(*key);
                    }
                    return Ok(());
                }
                lock(&near.held).took += data.len() as u64;
            }
            Err(e) => {
                k.picked(&p, None);
                return Err(e);
            }
        }
    }
}

fn piece(a: &dyn Around, c: &mut Channel, p: &Pick) -> std::io::Result<Option<Vec<u8>>> {
    let near = a.near();
    c.send(&NearAsk::Piece { sha256: p.sha.clone(), n: p.n })?;
    let by = Instant::now() + PIECE_IN;
    let mut data = Vec::with_capacity(p.size as usize);
    while (data.len() as u64) < p.size {
        if a.quiet() {
            return Err(ErrorKind::Interrupted.into());
        }
        let m = c.read_bytes(by)?;
        match m.split_first() {
            Some((&HERE, some)) if !some.is_empty() && (data.len() + some.len()) as u64 <= p.size => {
                near.wait(&near.take, some.len() as u64);
                data.extend(some);
            }
            Some((&NOT_HERE, [])) if data.is_empty() => return Ok(None),
            _ => return Err(ErrorKind::InvalidData.into()),
        }
    }
    Ok(Some(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_there_and_back() {
        for of in [1, 7, 8, 9, 100] {
            let b: Vec<bool> = (0..of).map(|i| i % 3 == 0).collect();
            assert_eq!(from_hex(&to_hex(&b), of), Some(b));
        }
        assert!(from_hex("zz", 8).is_none() && from_hex("00", 9).is_none() && from_hex("é", 8).is_none());
    }
}
