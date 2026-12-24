//! The station's session and its time, kept in one file with the commands already carried out, so that neither can be there
//! without the other after a crash.
use crate::clock::Clock;
use crate::events::What;
use crate::message::*;
use crate::store;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;

/// How often the time left is written while playing. As much is taken off after the computer was started again, so that doing
/// that never gains time.
const SAVE_EVERY_MS: u64 = 10_000;
/// Not saved is tried again after so long.
const AGAIN_MS: u64 = 1000;
/// When the time can't be saved, the station locks after this long.
const UNSAVED_MOST_MS: u64 = 60_000;
/// Room kept on the disk for the session's file, for when a game has filled the rest.
const SPARE: usize = 256 * 1024;
/// The commands remembered.
const REMEMBERED: usize = 1000;
/// Before the end, in minutes.
const WARNINGS: [u64; 2] = [5, 1];

/// What the station's program is to do, in this order.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Begin { session: String, fresh: bool },
    End { session: String },
    Lock(State),
    Unlock,
    Warn(u64),
    Message(String),
    Rename { name: String, fixed: bool },
}

#[derive(Serialize, Deserialize, Clone)]
struct Session {
    id: String,
    given_ms: u64,
    /// Moments by the clock of `Saved::boot`; before that start of the computer they are below zero.
    began: i64,
    stopped: i64,
}

#[derive(Serialize, Deserialize, Clone)]
struct Before {
    id: String,
    given_ms: u64,
    stopped: i64,
}

#[derive(Serialize, Deserialize, Clone)]
struct Done {
    id: String,
    refused: Option<Refusal>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Saved {
    state: State,
    session: Option<Session>,
    before: Option<Before>,
    left_ms: u64,
    boot: String,
    /// When `left_ms` was right.
    at: u64,
    done: VecDeque<Done>,
}

pub struct Keeper {
    file: PathBuf,
    s: Saved,
    /// When it was last written, or that was tried.
    written: u64,
    /// Since when it can't be saved.
    unsaved: Option<u64>,
    start: String,
    /// An update is being installed: no session begins.
    held: bool,
    /// What happened, and in which session: for the log, to be taken from here.
    pub told: Vec<(String, What)>,
}

fn new_id() -> String {
    crate::hex(&crate::random::<16>())
}

impl Keeper {
    /// The session as it was left, and what the program has to do to be where it was.
    pub fn open(file: PathBuf, clock: &dyn Clock) -> (Keeper, Vec<Effect>) {
        let (now, boot) = (clock.now(), clock.boot());
        let kept = store::read_json::<Saved>(&file).unwrap_or_else(|e| {
            crate::log(format_args!("the session couldn't be read, so the station starts locked: {e}"));
            None
        });
        let s = kept.unwrap_or(Saved { state: State::Free, session: None, before: None, left_ms: 0, boot: boot.clone(), at: now, done: VecDeque::new() });
        let mut k = Keeper { file, s, written: now, unsaved: None, start: new_id(), held: false, told: vec![] };
        if k.s.boot != boot {
            let shift = now as i64 - k.s.at as i64;
            if let Some(x) = &mut k.s.session {
                x.began += shift;
                x.stopped += shift;
            }
            if let Some(b) = &mut k.s.before {
                b.stopped += shift;
            }
            if k.s.state == State::Playing {
                k.s.left_ms = k.s.left_ms.saturating_sub(SAVE_EVERY_MS);
                k.stop(if k.s.left_ms == 0 { State::TimeUp } else { State::Restarted }, now);
            }
            k.s.boot = boot;
            k.s.at = now;
        }
        k.advance(now);
        let mut todo = Vec::new();
        if let Some(x) = &k.s.session {
            todo.push(Effect::Begin { session: x.id.clone(), fresh: false });
        }
        todo.push(if k.s.state == State::Playing { Effect::Unlock } else { Effect::Lock(k.s.state) });
        k.save(now);
        (k, todo)
    }

    /// Whether it is saved. If not, [`Keeper::tick`] tries again until it is.
    fn save(&mut self, now: u64) -> bool {
        self.written = now;
        let spare = self.file.with_extension("spare");
        let mut done = store::write_json(&self.file, &self.s);
        if done.is_err() && std::fs::remove_file(&spare).is_ok() {
            done = store::write_json(&self.file, &self.s);
        }
        match done {
            Ok(()) => {
                self.unsaved = None;
                if !spare.exists() {
                    // random, so that no file system makes it smaller
                    let mut room = vec![0; SPARE];
                    if getrandom::fill(&mut room).is_ok() {
                        let _ = store::write(&spare, &room);
                    }
                }
                true
            }
            Err(e) => {
                if self.unsaved.is_none() {
                    crate::log(format_args!("the session can't be saved: {e}"));
                    self.unsaved = Some(now);
                }
                false
            }
        }
    }

    fn stop(&mut self, why: State, at: u64) {
        self.s.state = why;
        if let Some(x) = &mut self.s.session {
            x.stopped = at as i64;
        }
    }

    /// Counts the time up to now. Whether it ran out.
    fn advance(&mut self, now: u64) -> bool {
        let passed = now.saturating_sub(self.s.at);
        let end = self.s.at + self.s.left_ms;
        self.s.at = self.s.at.max(now);
        if self.s.state != State::Playing {
            return false;
        }
        self.s.left_ms = self.s.left_ms.saturating_sub(passed);
        if self.s.left_ms == 0 {
            self.stop(State::TimeUp, end);
        }
        self.s.left_ms == 0
    }

    /// To be called often: counts, warns and locks.
    pub fn tick(&mut self, now: u64) -> Vec<Effect> {
        let was = self.s.left_ms;
        let mut todo = Vec::new();
        if self.advance(now) {
            self.tell(What::TimeUp);
            todo.push(Effect::Lock(State::TimeUp));
        } else if self.s.state == State::Playing {
            let left = self.s.left_ms;
            // the last one passed only: after a sleep there may be two
            if let Some(m) = WARNINGS.iter().rev().find(|m| was > **m * 60_000 && left <= **m * 60_000) {
                todo.push(Effect::Warn(*m));
            }
        }
        let since = now.saturating_sub(self.written);
        if !todo.is_empty() || (self.s.state == State::Playing && since >= SAVE_EVERY_MS) || (self.unsaved.is_some() && since >= AGAIN_MS) {
            self.save(now);
        }
        if self.s.state == State::Playing && self.unsaved.is_some_and(|t| now.saturating_sub(t) >= UNSAVED_MOST_MS) {
            self.stop(State::Locked, now);
            self.tell(What::Locked);
            todo.push(Effect::Lock(State::Locked));
        }
        todo
    }

    fn tell(&mut self, what: What) {
        let session = self.s.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
        self.told.push((session, what));
    }

    fn begin(&mut self, secs: u64, now: u64, todo: &mut Vec<Effect>) {
        let id = new_id();
        todo.push(Effect::Begin { session: id.clone(), fresh: true });
        self.s.left_ms = 0;
        self.s.session = Some(Session { id, given_ms: 0, began: now as i64, stopped: now as i64 });
        self.tell(What::SessionBegan { secs });
    }

    fn end(&mut self, todo: &mut Vec<Effect>) {
        if self.s.state != State::Free {
            todo.push(Effect::Lock(State::Free));
        }
        if self.s.session.is_some() {
            self.tell(What::SessionEnded);
        }
        if let Some(x) = self.s.session.take() {
            todo.push(Effect::End { session: x.id.clone() });
            self.s.before = Some(Before { id: x.id, given_ms: x.given_ms, stopped: x.stopped });
        }
        self.s.left_ms = 0;
        self.s.state = State::Free;
    }

    fn give(&mut self, left_ms: u64, todo: &mut Vec<Effect>) {
        if let Some(x) = &mut self.s.session {
            x.given_ms = (x.given_ms + left_ms).saturating_sub(self.s.left_ms);
        }
        self.s.left_ms = left_ms;
        if self.s.state != State::Playing {
            self.s.state = State::Playing;
            todo.push(Effect::Unlock);
        }
    }

    fn carry_out(&mut self, what: &Command, now: u64) -> Result<Vec<Effect>, Refusal> {
        if self.held && matches!(what, Command::AddTime { .. } | Command::SetTime { secs: 1.. } | Command::NewSession { .. } | Command::NewSessionFor { .. } | Command::Unlock) {
            return Err(Refusal::Updating);
        }
        let mut todo = Vec::new();
        let fits = |secs: u64| if secs <= MOST_SECS { Ok(secs * 1000) } else { Err(Refusal::BadTime) };
        match what {
            Command::AddTime { secs } => {
                let ms = fits(*secs)?;
                let left = self.s.left_ms + ms;
                if ms == 0 || left > MOST_SECS * 1000 {
                    return Err(Refusal::BadTime);
                }
                if self.s.session.is_none() {
                    self.begin(*secs, now, &mut todo);
                } else {
                    self.tell(What::TimeAdded { secs: *secs });
                }
                self.give(left, &mut todo);
            }
            Command::SetTime { secs: 0 } => {
                if self.s.session.is_some() {
                    self.give_back_unused();
                    if self.s.state == State::Playing {
                        self.stop(State::TimeUp, now);
                    }
                    self.s.state = State::TimeUp;
                    self.tell(What::TimeSet { secs: 0 });
                    todo.push(Effect::Lock(State::TimeUp));
                }
            }
            Command::SetTime { secs } => {
                let ms = fits(*secs)?;
                if self.s.session.is_none() {
                    self.begin(*secs, now, &mut todo);
                } else {
                    self.tell(What::TimeSet { secs: *secs });
                }
                self.give(ms, &mut todo);
            }
            Command::Lock => {
                if self.s.state == State::Playing {
                    self.stop(State::Locked, now);
                    self.tell(What::Locked);
                    todo.push(Effect::Lock(State::Locked));
                }
            }
            Command::Unlock => {
                if self.s.session.is_none() || self.s.left_ms == 0 {
                    return Err(Refusal::NoTime);
                }
                if self.s.state != State::Playing {
                    self.tell(What::Unlocked);
                }
                self.give(self.s.left_ms, &mut todo);
            }
            Command::NewSession { secs } | Command::NewSessionFor { secs, .. } => {
                let ms = fits(*secs)?;
                if ms == 0 {
                    return Err(Refusal::BadTime);
                }
                self.end(&mut todo);
                self.begin(*secs, now, &mut todo);
                // before it is uncovered, so that nobody is asked
                if let Command::NewSessionFor { name, fixed, .. } = what {
                    todo.push(Effect::Rename { name: crate::clean(name, LONGEST_PLAYER), fixed: *fixed });
                }
                self.give(ms, &mut todo);
            }
            Command::EndSession => self.end(&mut todo),
            Command::Rename { name, fixed } => {
                if self.s.session.is_none() {
                    return Err(Refusal::NoSession);
                }
                todo.push(Effect::Rename { name: crate::clean(name, LONGEST_PLAYER), fixed: *fixed });
            }
            Command::Message { text } => {
                let text = crate::clean(text, LONGEST_MESSAGE);
                if !text.is_empty() {
                    todo.push(Effect::Message(text));
                }
            }
        }
        Ok(todo)
    }

    fn give_back_unused(&mut self) {
        if let Some(x) = &mut self.s.session {
            x.given_ms = x.given_ms.saturating_sub(self.s.left_ms);
        }
        self.s.left_ms = 0;
    }

    /// A command from the network: carried out once, however often it comes.
    pub fn command(&mut self, id: &str, by: &Moment, session: Option<&str>, what: &Command, now: u64) -> (Option<Refusal>, Vec<Effect>) {
        let mut todo = self.tick(now);
        if let Some(d) = self.s.done.iter().find(|d| d.id == id) {
            return (d.refused, todo);
        }
        // a command made to be good for longer than one can be isn't one of ours
        if by.start != self.start || now > by.ms || by.ms - now > 2 * GOOD_FOR_MS || id.len() > 64 {
            return (Some(Refusal::Late), todo);
        }
        let (before, told) = (self.s.clone(), self.told.len());
        let here = self.s.session.as_ref().map(|s| s.id.as_str()).unwrap_or("");
        let result = if session.is_some_and(|s| s != here) { Err(Refusal::OtherSession) } else { self.carry_out(what, now) };
        self.s.done.push_back(Done { id: id.into(), refused: result.as_ref().err().copied() });
        while self.s.done.len() > REMEMBERED {
            self.s.done.pop_front();
        }
        // one that takes time away is carried out all the same, and saved as soon as that can be
        let takes = matches!(what, Command::Lock | Command::SetTime { secs: 0 } | Command::EndSession);
        if !self.save(now) && !(takes && result.is_ok()) {
            // not kept: then it isn't done either, and may be sent again
            self.s = before;
            self.told.truncate(told);
            return (Some(Refusal::NotSaved), todo);
        }
        match result {
            Ok(more) => {
                todo.extend(more);
                (None, todo)
            }
            Err(r) => (Some(r), todo),
        }
    }

    /// A command from the station's own program.
    pub fn local(&mut self, what: &Command, now: u64) -> (Option<Refusal>, Vec<Effect>) {
        let by = Moment { start: self.start.clone(), ms: now };
        self.command(&new_id(), &by, None, what, now)
    }

    /// Keeps sessions from beginning until `release`, if there is none now.
    pub fn hold(&mut self) -> bool {
        self.held |= self.s.state == State::Free && self.s.session.is_none();
        self.held
    }
    pub fn release(&mut self) {
        self.held = false;
    }

    /// Nobody is here, and no session begins only because an update is installed.
    pub fn is_free(&self) -> bool {
        self.s.state == State::Free && self.s.session.is_none() && !self.held
    }

    pub fn state(&self) -> State {
        self.s.state
    }

    pub fn status(&self, now: u64, name: &str, version: &str, game: Option<String>) -> Status {
        let ago = |t: i64| (now as i64 - t).max(0) as u64 / 1000;
        Status {
            protocol: crate::PROTOCOL,
            name: name.into(),
            version: version.into(),
            state: self.s.state,
            left_secs: self.s.left_ms.div_ceil(1000),
            game,
            session: self.s.session.as_ref().map(|x| SessionInfo {
                id: x.id.clone(),
                age_secs: ago(x.began),
                given_secs: x.given_ms / 1000,
                idle_secs: if self.s.state == State::Playing { 0 } else { ago(x.stopped) },
            }),
            previous: self.s.before.as_ref().map(|b| Ended { id: b.id.clone(), given_secs: b.given_ms / 1000, ago_secs: ago(b.stopped) }),
            update: None,
            reports: 0,
            contents: None,
            player: None,
            events: None,
            files: None, near: None,
            now: Moment { start: self.start.clone(), ms: now },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    struct Bench {
        clock: ManualClock,
        k: Keeper,
        dir: PathBuf,
        n: u32,
    }
    impl Bench {
        fn new(name: &str) -> Bench {
            let dir = std::env::temp_dir().join(format!("pogue-arcade-keeper-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            store::folder(&dir).unwrap();
            let clock = ManualClock::new(1_000_000);
            let (k, todo) = Keeper::open(dir.join("s"), &clock);
            assert_eq!(todo, [Effect::Lock(State::Free)]);
            Bench { clock, k, dir, n: 0 }
        }
        fn again(&mut self) -> Vec<Effect> {
            let (k, todo) = Keeper::open(self.dir.join("s"), &self.clock);
            self.k = k;
            todo
        }
        fn go(&mut self, what: Command) -> (Option<Refusal>, Vec<Effect>) {
            self.n += 1;
            let by = Moment { start: self.k.start.clone(), ms: self.clock.now() + 5000 };
            self.k.command(&format!("c{}", self.n), &by, None, &what, self.clock.now())
        }
        fn status(&self) -> Status {
            self.k.status(self.clock.now(), "a", "1", None)
        }
        fn wait(&mut self, secs: u64) -> Vec<Effect> {
            let mut all = vec![];
            for _ in 0..secs {
                self.clock.forward(1);
                all.extend(self.k.tick(self.clock.now()));
            }
            all
        }
    }
    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_visit() {
        let mut b = Bench::new("visit");
        let (r, todo) = b.go(Command::AddTime { secs: 600 });
        assert_eq!(r, None);
        assert!(matches!(&todo[..], [Effect::Begin { fresh: true, .. }, Effect::Unlock]));
        let id = b.status().session.unwrap().id;
        assert_eq!(b.wait(599), [Effect::Warn(5), Effect::Warn(1)]);
        assert_eq!(b.status().left_secs, 1);
        assert_eq!(b.wait(5), [Effect::Lock(State::TimeUp)]);
        b.wait(60);
        assert_eq!(b.status().session.unwrap().idle_secs, 64);
        // the same visitor goes on
        let (_, todo) = b.go(Command::AddTime { secs: 120 });
        assert_eq!(todo, [Effect::Unlock]);
        assert_eq!(b.status().session.unwrap(), SessionInfo { id: id.clone(), age_secs: 664, given_secs: 720, idle_secs: 0 });
        // locked by the owner: the time stands still
        b.wait(20);
        b.go(Command::Lock);
        b.wait(1000);
        assert_eq!((b.status().state, b.status().left_secs), (State::Locked, 100));
        b.go(Command::Unlock);
        // the next visitor
        let (_, todo) = b.go(Command::NewSession { secs: 60 });
        assert!(matches!(&todo[..], [Effect::Lock(State::Free), Effect::End { session }, Effect::Begin { fresh: true, .. }, Effect::Unlock] if *session == id));
        assert_eq!(b.status().previous.unwrap().id, id);
        assert_eq!(b.status().left_secs, 60);
        b.go(Command::EndSession);
        assert_eq!((b.status().state, b.status().left_secs, b.status().session), (State::Free, 0, None));
        assert_eq!(b.go(Command::Unlock).0, Some(Refusal::NoTime));
    }

    #[test]
    fn times() {
        let mut b = Bench::new("times");
        for secs in [0, MOST_SECS + 1, u64::MAX] {
            assert_eq!(b.go(Command::AddTime { secs }).0, Some(Refusal::BadTime), "{secs}");
            assert_eq!(b.go(Command::NewSession { secs }).0, Some(Refusal::BadTime), "{secs}");
        }
        assert_eq!(b.go(Command::SetTime { secs: u64::MAX }).0, Some(Refusal::BadTime));
        assert_eq!(b.status().state, State::Free);
        b.go(Command::AddTime { secs: MOST_SECS });
        assert_eq!(b.go(Command::AddTime { secs: 1 }).0, Some(Refusal::BadTime));
        b.go(Command::SetTime { secs: 90 });
        assert_eq!((b.status().left_secs, b.status().session.unwrap().given_secs), (90, 90));
        b.wait(30);
        assert_eq!(b.go(Command::SetTime { secs: 0 }).1, [Effect::Lock(State::TimeUp)]);
        assert_eq!((b.status().left_secs, b.status().session.unwrap().given_secs), (0, 30));
    }

    #[test]
    fn once_only() {
        let mut b = Bench::new("once");
        let by = Moment { start: b.k.start.clone(), ms: b.clock.now() + 5000 };
        let add = Command::AddTime { secs: 60 };
        for _ in 0..5 {
            assert_eq!(b.k.command("x", &by, Some(""), &add, b.clock.now()).0, None);
        }
        assert_eq!(b.status().left_secs, 60);
        // long after, and after a crash: still known to be done
        b.wait(30);
        b.again();
        assert_eq!(b.k.command("x", &by, Some(""), &add, b.clock.now()), (None, vec![]));
        assert_eq!(b.status().left_secs, 30);
        // one held back until too late, or meant for before the program was started again
        let late = Moment { start: b.k.start.clone(), ms: b.clock.now() - 1 };
        assert_eq!(b.k.command("y", &late, None, &add, b.clock.now()).0, Some(Refusal::Late));
        let old = Moment { start: by.start, ms: b.clock.now() + 5000 };
        assert_eq!(b.k.command("z", &old, None, &add, b.clock.now()).0, Some(Refusal::Late));
        let far = Moment { start: b.k.start.clone(), ms: u64::MAX };
        assert_eq!(b.k.command("f", &far, None, &add, b.clock.now()).0, Some(Refusal::Late));
        // meant for a visitor who has left
        let by = Moment { start: b.k.start.clone(), ms: b.clock.now() + 5000 };
        assert_eq!(b.k.command("w", &by, Some("someone"), &add, b.clock.now()).0, Some(Refusal::OtherSession));
        assert_eq!(b.status().left_secs, 30);
    }

    #[test]
    fn a_crash_gains_nothing() {
        let mut b = Bench::new("crash");
        b.go(Command::AddTime { secs: 100 });
        b.wait(7);
        b.clock.forward(20);
        // the program was gone for those 20 seconds
        assert!(matches!(&b.again()[..], [Effect::Begin { fresh: false, .. }, Effect::Unlock]));
        assert_eq!(b.status().left_secs, 73);
        b.clock.forward(500);
        assert!(matches!(&b.again()[..], [Effect::Begin { fresh: false, .. }, Effect::Lock(State::TimeUp)]));
        assert_eq!(b.status().session.unwrap().idle_secs, 427);
    }

    #[test]
    fn starting_the_computer_again_gains_nothing() {
        let mut b = Bench::new("boot");
        b.go(Command::AddTime { secs: 100 });
        let mut played = 0;
        for i in 0..50 {
            // just before the time is written
            b.wait(9);
            played += 9;
            b.clock.restart(&format!("again-{i}"));
            let todo = b.again();
            let s = b.status();
            assert!(s.left_secs <= 100 - played, "{} left after {played}", s.left_secs);
            assert_ne!(s.state, State::Playing);
            assert!(matches!(&todo[..], [Effect::Begin { fresh: false, .. }, Effect::Lock(_)]));
            if s.left_secs == 0 {
                assert_eq!(s.state, State::TimeUp);
                return;
            }
            assert_eq!(s.state, State::Restarted);
            b.go(Command::Unlock);
        }
        panic!("it never ran out");
    }

    #[test]
    fn asleep_counts() {
        let mut b = Bench::new("sleep");
        b.go(Command::AddTime { secs: 1000 });
        b.clock.forward(950);
        assert_eq!(b.k.tick(b.clock.now()), [Effect::Warn(1)]);
        b.clock.forward(5000);
        assert_eq!(b.k.tick(b.clock.now()), [Effect::Lock(State::TimeUp)]);
    }

    #[test]
    fn a_damaged_file_locks() {
        let mut b = Bench::new("damaged");
        b.go(Command::AddTime { secs: 1000 });
        std::fs::write(b.dir.join("s"), b"{\"state\":\"playing\"").unwrap();
        assert_eq!(b.again(), [Effect::Lock(State::Free)]);
    }

    #[test]
    fn a_full_disk_does_nothing_by_halves() {
        let mut b = Bench::new("full");
        // a folder in the way of the file being written
        std::fs::create_dir(b.dir.join("s.new")).unwrap();
        assert_eq!(b.go(Command::AddTime { secs: 60 }), (Some(Refusal::NotSaved), vec![]));
        assert_eq!(b.status().state, State::Free);
    }

    #[test]
    fn a_full_disk_soon_locks() {
        let mut b = Bench::new("full-gain");
        b.go(Command::AddTime { secs: 3600 });
        let block = b.dir.join("s.new");
        std::fs::create_dir(&block).unwrap();
        // it is locked soon, with the time that is left
        assert_eq!(b.wait(100), [Effect::Lock(State::Locked)]);
        assert!((3520..3540).contains(&b.status().left_secs), "{}", b.status().left_secs);
        assert_eq!(b.go(Command::Unlock).0, Some(Refusal::NotSaved));
        assert_eq!(b.status().state, State::Locked);
        // and saved once that can be, in whatever state it is
        std::fs::remove_dir(&block).unwrap();
        b.wait(2);
        let left = b.status().left_secs;
        b.clock.restart("again");
        b.again();
        assert_eq!((b.status().state, b.status().left_secs), (State::Locked, left));
    }

    #[test]
    fn a_full_disk_still_locks() {
        let mut b = Bench::new("full-lock");
        for (what, state) in [(Command::Lock, State::Locked), (Command::SetTime { secs: 0 }, State::TimeUp), (Command::EndSession, State::Free)] {
            b.go(Command::AddTime { secs: 600 });
            assert_eq!(b.status().state, State::Playing);
            std::fs::create_dir(b.dir.join("s.new")).unwrap();
            let (refused, todo) = b.go(what);
            assert_eq!((refused, &todo[0]), (None, &Effect::Lock(state)));
            assert_eq!(b.status().state, state);
            std::fs::remove_dir(b.dir.join("s.new")).unwrap();
            b.wait(2);
        }
    }

    #[test]
    fn room_is_kept_for_the_time() {
        let mut b = Bench::new("spare");
        b.go(Command::AddTime { secs: 600 });
        assert_eq!(std::fs::metadata(b.dir.join("s.spare")).unwrap().len(), SPARE as u64);
    }
}
