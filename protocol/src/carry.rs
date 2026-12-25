//! Carries customers' saves between the desk and its stations, over a connection of its own for each station.
use crate::customers::{Customers, Went, NO_ROOM, SPARE};
use crate::events::What;
use crate::keys::Public;
use crate::lock;
use crate::message::*;
use crate::owner::{Inner, Line, Link};
use crate::saves::*;
use crate::wire::Channel;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Error, ErrorKind, Result};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(1);
const ANSWER: Duration = Duration::from_secs(5);
/// A station may have to read through all that it has first.
const SLOW: Duration = Duration::from_secs(120);
/// What couldn't be kept is tried again after this.
const LATER: Duration = Duration::from_secs(300);
/// The same when there was no room: somebody may be making some.
const SOON: Duration = Duration::from_secs(15);
/// A customer's session waits so long for what another station still has of them.
const FOR_OTHERS: Duration = Duration::from_secs(300);
/// Between two pieces from a station where somebody plays.
const GENTLY: Duration = Duration::from_millis(4);
/// So many pieces are on their way at once: where an answer takes long to come, one at a time would be slow.
const AHEAD: usize = 8;

/// The end of a session, with all that it saves, takes no longer.
const ENDS: Duration = Duration::from_secs(60);
/// So much that couldn't be kept is remembered of a station.
const MOST_LATER: usize = 2000;
const MOST_CHANGES: u32 = 5;
/// The answers before the first that brings something of a file.
const MOVED: u64 = 2;

/// What is remembered between two visits to a station.
#[derive(Default)]
pub(crate) struct Carrying {
    /// Not before this, by the id of what waits; and whose it is.
    later: HashMap<String, (Instant, String)>,
    /// What was written into the log, by customer and game, and up to when it isn't written again.
    told: HashMap<(String, String), Instant>,
    /// How often each wasn't there as the station had said.
    changed: HashMap<String, u32>,
    /// Customers of whom the station has something, as it says, and nothing came: since when.
    nothing: HashMap<String, Instant>,
    /// What a station said that it has when it was last given something, and whether that was more than the time before.
    has: Vec<(Blob, u64)>,
    moved: bool,
    /// The session whose customer's saves can't be read here.
    cant: Option<String>,
    /// The session that waits for saves which another station has, and since when.
    waits: Option<(String, Instant)>,
    /// The session before which what waits at its station was fetched, as far as that can be.
    fetched: Option<String>,
}

enum Do {
    Forget(Vec<String>),
    Bring(String, String),
    /// It can't be given to this session.
    Cant(String),
    /// For this session, which waits for it.
    Fetch(Option<String>),
}

fn other(e: impl ToString) -> Error {
    Error::other(e.to_string())
}
fn bytes_of(hex: &str) -> [u8; 32] {
    std::array::from_fn(|i| hex.get(i * 2..i * 2 + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).unwrap_or(0))
}
fn head(kind: u8, sha: &str, at: u64) -> Vec<u8> {
    let mut b = vec![kind];
    b.extend(bytes_of(sha));
    b.extend(at.to_be_bytes());
    b
}
/// A size for the log.
fn kb(bytes: u64) -> u64 {
    bytes.div_ceil(1024)
}

impl Inner {
    /// For as long as a station is on the list.
    pub fn keep_carrying(&self, line: &Line) {
        let mut mind = Carrying::default();
        let mut wait = Duration::from_millis(300);
        loop {
            let what = {
                let n = lock(&line.now);
                if n.removed {
                    return;
                }
                let key = n.kept.key;
                let what = n.status.as_ref().filter(|_| n.link == Link::Connected).and_then(|(s, _)| {
                    let saves = s.saves.as_ref().filter(|x| x.version == crate::SAVES)?;
                    let gone = self.customers.gone_for(&key);
                    // one that failed waits for its owner, unless only the desk or another station wasn't there
                    let failed = s.preparing.as_ref().and_then(|p| p.failed).is_some_and(|f| !matches!(f, NotReady::NoDesk | NotReady::Elsewhere));
                    let wants = saves.wants.as_ref().filter(|_| !failed).and_then(|w| Some((w.clone(), self.customers.at_station(&key, w)?)));
                    let mine = |w: &String| wants.as_ref().is_some_and(|x| x.1 == *w);
                    if !gone.is_empty() {
                        return Some(Do::Forget(gone));
                    }
                    if let Some(s) = mind.cant.take().filter(|s| wants.as_ref().is_some_and(|w| w.0 == *s)) {
                        return Some(Do::Cant(s));
                    }
                    // first what they left here before
                    if let Some((session, customer)) = wants.clone().filter(|x| !saves.waiting.iter().any(mine) || mind.fetched.as_ref() == Some(&x.0)) {
                        return Some(Do::Bring(session, customer));
                    }
                    mind.later.retain(|_, t| t.0 > Instant::now());
                    mind.told.retain(|_, t| *t > Instant::now());
                    let some = !saves.waiting.is_empty() && (wants.is_some() || !mind.later.contains_key(""));
                    some.then(|| Do::Fetch(wants.map(|w| w.0)))
                });
                if what.is_none() {
                    drop(line.sleep(n, EVERY));
                }
                what
            };
            let Some(what) = what else { continue };
            let gives_up = matches!(what, Do::Cant(_));
            let mut came = 0;
            mind.moved = false;
            let done = self.reach(line).and_then(|mut c| {
                let done = match what {
                    Do::Cant(session) => self.request(&mut c, &Request::Bring { session, all: None, cant: true }, ANSWER).map(|_| ()),
                    Do::Forget(ids) => {
                        let key = c.remote;
                        self.request(&mut c, &Request::Forget { customers: ids.clone() }, SLOW)?;
                        self.customers.told_gone(&key, &ids);
                        Ok(())
                    }
                    Do::Bring(session, customer) => self.bring(line, &mut c, &session, &customer, &mut mind),
                    Do::Fetch(session) => self.fetch_saves(line, &mut c, &mut mind).map(|_| mind.fetched = session),
                };
                came = c.came;
                done
            });
            // over a line that breaks again and again it goes on at once, as long as each time brings something
            let broke = done.as_ref().is_err_and(|e| e.kind() != ErrorKind::Other) && (came > MOVED || mind.moved);
            // the status says what is next, and it has to have been asked for since
            let rest = if done.is_ok() && !gives_up || broke {
                wait = Duration::from_millis(300);
                wait
            } else {
                wait = (wait * 2).min(Duration::from_secs(5));
                wait
            };
            // a connection that breaks is nothing to speak of
            if let Some(e) = done.err().filter(|e| e.kind() == ErrorKind::Other) {
                crate::log(format_args!("saves: {e}"));
            }
            line.ask_now();
            std::thread::sleep(rest);
        }
    }

    fn name_of(&self, customer: &str) -> String {
        self.customers.get(customer).map(|c| c.name).unwrap_or_default()
    }

    fn request(&self, c: &mut Channel, r: &Request, patience: Duration) -> Result<Answer> {
        c.send(r)?;
        c.read(Instant::now() + patience)
    }

    /// The names of the stations, but for this one, that are there and have something of this customer that isn't here.
    fn held_elsewhere(&self, but: &Public, customer: &str) -> bool {
        self.lines().iter().any(|l| {
            let n = lock(&l.now);
            n.kept.key != *but && n.link == Link::Connected && n.status.as_ref().and_then(|s| s.0.saves.as_ref()).is_some_and(|s| s.waiting.iter().any(|w| w == customer)) && !self.customers.is_stuck(&n.kept.key, customer) && self.customers.visits(customer).iter().any(|v| v.key == n.kept.key)
        })
    }

    /// Gives a station what there is of the customer who is to play there.
    fn bring(&self, line: &Line, c: &mut Channel, session: &str, customer: &str, mind: &mut Carrying) -> Result<()> {
        if self.held_elsewhere(&c.remote, customer) {
            let since = mind.waits.take().filter(|w| w.0 == session).map_or(Instant::now(), |w| w.1);
            mind.waits = Some((session.into(), since));
            if since.elapsed() < FOR_OTHERS {
                self.request(c, &Request::Bring { session: session.into(), all: None, cant: false }, ANSWER)?;
                return Ok(());
            }
        }
        // what can't be read here isn't begun without in silence: the station says that the desk doesn't give it
        let out = self.customers.out(customer).map_err(|e| {
            mind.cant = Some(session.into());
            other(e)
        })?;
        let mut sent = 0;
        loop {
            let a = self.request(c, &Request::Bring { session: session.into(), all: Some(out.all.clone()), cant: false }, SLOW)?;
            let lacks = match (a.lacks, a.why) {
                (Some(l), _) => l,
                // it doesn't wait for this any more
                (_, Some(Why::Overtaken)) => return Ok(()),
                (_, why) => return Err(other(format!("a station can't take them: {why:?}"))),
            };
            if lacks.is_empty() {
                let name = lock(&line.now).kept.name.clone();
                self.log.note_in(&c.remote, &name, session, &self.name_of(customer), What::SavesSent { kb: kb(sent) });
                return Ok(());
            }
            // when the line breaks its answers can be lost, and it has what was sent all the same
            if mind.has != lacks {
                (mind.moved, mind.has) = (true, lacks.clone());
            }
            for (b, mut have) in lacks {
                let blobs = out.files.get(&b.sha256);
                if b.sha256 != out.all.sha256 && blobs.is_none() {
                    return Err(other("a station asks for something else"));
                }
                // where the next piece begins, and where each ends that is on its way
                let mut next = have;
                let mut under_way = VecDeque::new();
                // the station is somewhere else in it: what is on its way comes to nothing, and then it goes on from there
                let mut lost = false;
                loop {
                    if self.closed() || line.place().is_err() {
                        return Ok(());
                    }
                    while under_way.is_empty() || !lost && next < b.size && under_way.len() < AHEAD {
                        if under_way.is_empty() {
                            (next, lost) = (have, false);
                        }
                        let mut m = head(SAVE_IN, &b.sha256, next);
                        let from = m.len();
                        match blobs {
                            Some(x) => m.extend(x.read(&b.sha256, next, PIECE_SIZE)),
                            None => m.extend(out.list.iter().skip(next as usize).take(PIECE_SIZE)),
                        }
                        let n = (m.len() - from) as u64;
                        if n == 0 && next < b.size {
                            mind.cant = Some(session.into());
                            return Err(other("a file is gone"));
                        }
                        c.send_bytes(&m)?;
                        next += n;
                        under_way.push_back((next, n));
                    }
                    // the last one is compared with its checksum first
                    let t: Took = c.read(Instant::now() + SLOW)?;
                    let (end, n) = under_way.pop_front().expect("one was sent");
                    match t.why {
                        None if !lost && t.have == end => sent += n,
                        None if t.have <= b.size && (t.have > have || lost && t.have == have) => lost = true,
                        None => return Err(other("a station lost its place")),
                        Some(Why::Overtaken) => return Ok(()),
                        Some(w) => return Err(other(format!("a station can't take them: {w:?}"))),
                    }
                    have = t.have;
                    if have >= b.size && under_way.is_empty() {
                        break;
                    }
                }
            }
        }
    }

    /// Fetches what a station has saved. Only once it is on the disk here, the station hears that it may let go of it.
    fn fetch_saves(&self, line: &Line, c: &mut Channel, mind: &mut Carrying) -> Result<()> {
        if mind.later.len() > MOST_LATER {
            return Ok(());
        }
        let but = mind.later.keys().filter(|k| !k.is_empty()).cloned().collect();
        let a = self.request(c, &Request::Waiting { but }, ANSWER)?;
        let key = c.remote;
        let named = a.status.saves.map(|s| s.waiting).unwrap_or_default();
        let station = lock(&line.now).kept.name.clone();
        let mut list = a.waiting.unwrap_or_default();
        list.truncate(100);
        let mut some = false;
        let listed: HashSet<String> = list.iter().map(|w| w.customer.clone()).collect();
        for w in list {
            if self.closed() || line.place().is_err() {
                return Ok(());
            }
            if mind.later.contains_key(&w.id) || w.id.is_empty() || w.id.len() > 64 {
                continue;
            }
            if self.customers.is_gone(&w.customer) {
                self.request(c, &Request::GotSaves { ids: vec![w.id] }, ANSWER)?;
                continue;
            }
            // only of a session that this desk gave to this customer there
            let there = self.customers.was_there(&w.customer, &key, &w.session);
            let done = if there {
                self.fetch_one(line, c, &w, &station)
            } else {
                Err(Failed::Not("they weren't there".into()))
            };
            let done = match done {
                // another one has taken its place at the station; or it has lost a file, and says the same every time
                Err(Failed::Changed) => {
                    if mind.changed.len() > MOST_LATER {
                        mind.changed.clear();
                    }
                    let n = mind.changed.entry(w.id.clone()).or_default();
                    *n += 1;
                    if *n < MOST_CHANGES {
                        continue;
                    }
                    Err(Failed::Not("the station doesn't have all of it any more".into()))
                }
                done => done,
            };
            mind.changed.remove(&w.id);
            match done {
                Ok(what) => {
                    some = true;
                    // it is safe here: if this doesn't arrive, it comes once more and is known
                    self.request(c, &Request::GotSaves { ids: vec![w.id.clone()] }, SLOW)?;
                    if let Some(what) = what {
                        self.log.note_in(&key, &station, &w.session, &self.name_of(&w.customer), what);
                    }
                    (self.wake)();
                }
                Err(Failed::Connection(e)) => return Err(e),
                Err(Failed::Changed) => {}
                Err(Failed::Not(why)) => {
                    let again = if why == NO_ROOM { SOON } else { LATER };
                    crate::log(format_args!("a save at {station} isn't kept: {why}"));
                    if mind.told.insert((w.customer.clone(), w.game.clone()), Instant::now() + 20 * LATER).is_none() {
                        if self.customers.get(&w.customer).is_some() {
                            // of a session that wasn't theirs nothing is known, and it isn't said to be theirs
                            let name = if there { self.name_of(&w.customer) } else { String::new() };
                            self.log.note_in(&key, &station, &w.session, &name, What::SavesNotKept { game: crate::clean(&w.game, 100), why });
                        }
                    }
                    mind.later.insert(w.id, (Instant::now() + again, w.customer));
                }
            }
        }
        // for whom nobody has to wait elsewhere: nothing of theirs can be had here for now
        mind.nothing.retain(|c, _| named.contains(c) && !listed.contains(c));
        let mut stuck = vec![];
        for c in named {
            let failed = mind.later.iter().any(|(k, l)| !k.is_empty() && l.1 == c);
            if failed || !listed.contains(&c) && mind.nothing.entry(c.clone()).or_insert_with(Instant::now).elapsed() > ENDS {
                stuck.push(c);
            }
        }
        self.customers.stuck_at(&key, stuck, Instant::now() + ENDS);
        if !some {
            mind.later.insert(String::new(), (Instant::now() + Duration::from_secs(5), String::new()));
        }
        Ok(())
    }

    fn fetch_file(&self, line: &Line, c: &mut Channel, customer: &str, b: &Blob, have: u64, each: impl FnMut(u64, &[u8]) -> std::result::Result<(), Failed>) -> std::result::Result<(), Failed> {
        let mut under_way = VecDeque::new();
        let done = self.fetch_pieces(line, c, customer, b, have, each, &mut under_way);
        // the next question gets its own answer
        if !matches!(done, Err(Failed::Connection(_))) {
            for _ in under_way {
                c.read_bytes(Instant::now() + ANSWER).map_err(Failed::Connection)?;
            }
        }
        done
    }

    /// `under_way`: the lengths of those that were asked for and haven't come.
    #[allow(clippy::too_many_arguments)]
    fn fetch_pieces(&self, line: &Line, c: &mut Channel, customer: &str, b: &Blob, mut have: u64, mut each: impl FnMut(u64, &[u8]) -> std::result::Result<(), Failed>, under_way: &mut VecDeque<u64>) -> std::result::Result<(), Failed> {
        if have >= b.size {
            return each(have, &[]);
        }
        let mut next = have;
        while have < b.size {
            if self.closed() || line.place().is_err() {
                return Err(Failed::Changed);
            }
            let ahead = if line.plays() { 1 } else { AHEAD };
            while next < b.size && under_way.len() < ahead {
                let mut ask = head(SAVE_OUT, &b.sha256, next);
                ask.extend(customer.as_bytes());
                c.send_bytes(&ask).map_err(Failed::Connection)?;
                let n = (b.size - next).min(PIECE_SIZE as u64);
                next += n;
                under_way.push_back(n);
            }
            let data = c.read_bytes(Instant::now() + ANSWER).map_err(Failed::Connection)?;
            if under_way.pop_front() != Some(data.len() as u64) {
                return Err(Failed::Changed);
            }
            each(have, &data)?;
            have += data.len() as u64;
            if line.plays() {
                std::thread::sleep(GENTLY);
            }
        }
        Ok(())
    }

    fn fetch_list(&self, line: &Line, c: &mut Channel, customer: &str, b: &Blob, most: u64) -> std::result::Result<Vec<u8>, Failed> {
        if b.size > most || !crate::files::is_sha(&b.sha256) {
            return Err(Failed::Not("a list that can't be right".into()));
        }
        let mut all = Vec::new();
        self.fetch_file(line, c, customer, b, 0, |_, d| {
            all.extend_from_slice(d);
            Ok(())
        })?;
        if blob_of(&all) != *b { Err(Failed::Not("it came damaged".into())) } else { Ok(all) }
    }

    /// What there is to say of it in the log.
    fn fetch_one(&self, line: &Line, c: &mut Channel, w: &WaitingSave, station: &str) -> std::result::Result<Option<What>, Failed> {
        let people: &Customers = &self.customers;
        let id = w.customer.as_str();
        if w.game.is_empty() {
            let b = self.fetch_list(line, c, id, &w.save, LARGEST_SETTINGS)?;
            let s: BTreeMap<String, Value> = serde_json::from_slice(&b).ok().filter(settings_fit).ok_or_else(|| Failed::Not("settings that can't be right".into()))?;
            return people.keep_settings(id, &w.session, w.base.as_deref(), s).map(|_| None).map_err(Failed::Not);
        }
        let list = self.fetch_list(line, c, id, &w.save, LARGEST_LIST)?;
        let most = people.get(id).map_or(0, |c| c.most);
        let save = Save::read(&list, most).ok().filter(|s| s.game == w.game).ok_or_else(|| Failed::Not("a list that can't be right".into()))?;
        let went = self.fetch_files(line, c, w, station, (&list, &save));
        // when the connection broke, it goes on from there
        if matches!(went, Ok(_) | Err(Failed::Not(_))) {
            people.gathered(id, &c.remote);
        }
        let went = went?;
        let game = if save.title.is_empty() { save.game.clone() } else { save.title.clone() };
        Ok(Some(match went {
            Went::Kept => What::SavesKept { game, kb: kb(save.bytes()) },
            Went::Beside => What::SavesTwice { game },
        }))
    }

    fn fetch_files(&self, line: &Line, c: &mut Channel, w: &WaitingSave, station: &str, (list, save): (&[u8], &Save)) -> std::result::Result<Went, Failed> {
        let people: &Customers = &self.customers;
        let id = w.customer.as_str();
        let (new, has) = people.gather(id, &c.remote, save).map_err(Failed::Not)?;
        let lacks: Vec<Blob> = {
            let mut seen = HashSet::new();
            save.files.iter().map(|f| f.blob.clone()).filter(|b| seen.insert(b.sha256.clone()) && !has.has(b) && !new.has(b)).collect()
        };
        people.room_for(id, lacks.iter().map(|b| b.size - new.have(b)).sum()).map_err(Failed::Not)?;
        for b in &lacks {
            self.fetch_file(line, c, id, b, new.have(b), |at, d| {
                match new.add(b, at, d, true) {
                    Ok(n) if n == at + d.len() as u64 => Ok(()),
                    // they were deleted meanwhile
                    Ok(_) | Err(Wrong::Disk) if people.get(id).is_none() => Err(Failed::Changed),
                    Ok(_) | Err(Wrong::Disk) => Err(Failed::Not(if people.free() < SPARE { NO_ROOM.into() } else { "this computer's disk".into() })),
                    Err(Wrong::Damaged) => Err(Failed::Not("a file that isn't right, or that could be run".into())),
                }
            })?;
        }
        people.keep_gathered(id, (&new, &has), list, save, w.base.as_deref(), (&w.session, station)).map_err(Failed::Not)?.ok_or(Failed::Changed)
    }
}

enum Failed {
    Connection(Error),
    /// It isn't there any more as it was.
    Changed,
    /// Why it isn't kept, in English.
    Not(String),
}
