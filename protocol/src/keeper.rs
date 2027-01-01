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
/// How often while the time is over and nothing is closed for that.
const SAVE_IDLE_EVERY_MS: u64 = 300_000;
/// Not saved is tried again after so long.
const AGAIN_MS: u64 = 1000;
/// When the time can't be saved, the station locks after this long.
const UNSAVED_MOST_MS: u64 = 60_000;
/// Room kept on the disk for the session's file, for when a game has filled the rest.
const SPARE: usize = 256 * 1024;
/// The commands remembered.
const REMEMBERED: usize = 1000;
/// The sessions remembered whose end the program hasn't carried out.
const MOST_ENDING: usize = 20;
/// The longest that a session is kept from closing at once.
const MOST_OPEN_SECS: u64 = 300;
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
    Prepare { session: String, how: How },
    GetGamesReady,
    CloseGame { game: String, by: String },
    /// The session is a customer's: what the desk has of them is to come, unless they are `new`.
    Customer { session: String, who: Who, new: bool },
    /// It begins without that.
    WithoutSaves { session: String },
    /// Keep what it has saved so far.
    Collect { session: String },
    /// Its visitor is away for a while: covered, and the games go on.
    Away,
    /// Nobody has touched anything for long: the session ends in so many seconds. 0: somebody has.
    Idle(u64),
}

/// How a session is made ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    First,
    /// It was begun before and not finished: the computer or the program was started again, it failed, or its time was taken away
    /// and given again.
    Again,
    /// Without what couldn't be had.
    Without,
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone)]
struct Session {
    id: String,
    given_ms: u64,
    /// Moments by the clock of `Saved::boot`; before that start of the computer they are below zero.
    began: i64,
    stopped: i64,
    /// Everything was made ready for it, so that its time can run.
    #[serde(default = "yes")]
    ready: bool,
    #[serde(default)]
    customer: Option<Who>,
    /// What the desk has of them is here, or isn't waited for.
    #[serde(default = "yes")]
    came: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<Account>,
}

/// What a session runs on that an account or a code pays for.
#[derive(Serialize, Deserialize, Clone)]
struct Account {
    lease: Lease,
    /// Until this moment nothing is used.
    pass_until: i64,
    /// Used of the credit, in tenths of milliseconds: a pause uses one for each millisecond.
    used: u64,
    paused: bool,
    /// How long nobody was there: paused, or since the computer was started again.
    away_ms: u64,
    /// There is time again after it was over, but whoever has the account may have left: they log in first.
    #[serde(default)]
    waits: bool,
    /// What ran under passes, in milliseconds.
    #[serde(default)]
    passed_ms: u64,
}

/// A session of one that is over, until the desk has counted it.
#[derive(Serialize, Deserialize, Clone)]
struct Over {
    session: String,
    purse: String,
    used_ms: u64,
    n: u64,
    limit_ms: u64,
    ended: i64,
    #[serde(default)]
    passed_ms: u64,
}

/// The longest that a desk can let a session run: ten years.
const LONGEST_LEASE_MS: u64 = 10 * 366 * 86_400_000;
/// Sessions that no desk has counted yet.
const MOST_OVER: usize = 5000;
/// So many of them are told at once, and the same ones for so long.
const MOST_TOLD: usize = 50;
const TOLD_FOR_MS: u64 = 10_000;
/// So long before a session ends because nobody is there, it is said.
const IDLE_WARNING_MS: u64 = 60_000;
/// Time that comes so soon after the end is still for whoever sits there.
const STILL_THERE_MS: u64 = 10_000;

impl Account {
    fn new(lease: &Lease, now: u64) -> Account {
        let mut a = Account { lease: Lease::default(), pass_until: 0, used: 0, paused: false, away_ms: 0, waits: false, passed_ms: 0 };
        a.take(lease, now);
        a
    }
    fn take(&mut self, lease: &Lease, now: u64) {
        self.lease = Lease { limit_ms: lease.limit_ms.min(LONGEST_LEASE_MS), pass_ms: lease.pass_ms.min(LONGEST_LEASE_MS), ..lease.clone() };
        self.pass_until = (now + self.lease.pass_ms) as i64;
    }
    fn used_ms(&self) -> u64 {
        self.used.div_ceil(10)
    }
    fn pass_left(&self, now: u64) -> u64 {
        (self.pass_until - now as i64).max(0) as u64
    }
    /// How long it goes on for somebody who plays.
    fn left_ms(&self, now: u64) -> u64 {
        self.pass_left(now) + (self.lease.limit_ms * 10).saturating_sub(self.used) / 10
    }
    /// Uses what the time from one moment to another costs. When there wasn't enough: for how long.
    fn pay(&mut self, from: u64, to: u64) -> Option<u64> {
        let began = from as i64;
        let from = began.max(self.pass_until).min(to as i64);
        let ms = (to as i64 - from) as u64;
        if !self.lease.unlimited {
            self.passed_ms += (from - began).max(0) as u64;
        }
        if self.lease.unlimited || ms == 0 {
            return None;
        }
        let each = if self.paused { 1 } else { 10 };
        let there = (self.lease.limit_ms * 10).saturating_sub(self.used);
        let costs = ms * each;
        self.used += costs.min(there);
        (costs >= there).then(|| (costs - there) / each)
    }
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
    /// No time runs out; then `left_ms` is 0.
    #[serde(default)]
    unlimited: bool,
    boot: String,
    /// When `left_ms` was right.
    at: u64,
    done: VecDeque<Done>,
    /// How long the time has been over.
    #[serde(default)]
    over_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    over: Vec<Over>,
    /// Sessions that are over, which the program hasn't said it is done with, the oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ending: Vec<String>,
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
    /// The program makes sessions ready, and says when they are.
    prepares: bool,
    /// It has customers' saves put in their places.
    pub customers: bool,
    /// How the program is to make the session ready once its saves are here.
    then: How,
    how_far: Preparing,
    /// A session is closed when its time has been over for so long; 0: never. None: the program knows nothing of it.
    pub close_after_ms: Option<u64>,
    /// Not before this.
    open_until: u64,
    /// When somebody last touched a controller, the keyboard, the mouse or the screen; None: the program doesn't say.
    touched: Option<u64>,
    warned: bool,
    /// What happened, and in which session: for the log, to be taken from here.
    pub told: Vec<(String, What)>,
}

fn new_id() -> String {
    crate::hex(&crate::random::<16>())
}

impl Keeper {
    /// The session as it was left, and what the program has to do to be where it was.
    pub fn open(file: PathBuf, clock: &dyn Clock, prepares: bool) -> (Keeper, Vec<Effect>) {
        let (now, boot) = (clock.now(), clock.boot());
        let kept = store::read_json::<Saved>(&file).unwrap_or_else(|e| {
            crate::log(format_args!("the session couldn't be read, so the station starts locked: {e}"));
            None
        });
        let s = kept.unwrap_or(Saved { state: State::Free, session: None, before: None, left_ms: 0, unlimited: false, boot: boot.clone(), at: now, done: VecDeque::new(), over_ms: 0, over: vec![], ending: vec![] });
        let mut k = Keeper { file, s, written: now, unsaved: None, start: new_id(), held: false, prepares, customers: false, then: How::First, how_far: Preparing::default(), close_after_ms: None, open_until: 0, touched: None, warned: false, told: vec![] };
        if k.s.boot != boot {
            let shift = now as i64 - k.s.at as i64;
            if let Some(x) = &mut k.s.session {
                x.began += shift;
                x.stopped += shift;
            }
            if let Some(b) = &mut k.s.before {
                b.stopped += shift;
            }
            k.s.over.iter_mut().for_each(|o| o.ended += shift);
            let playing = k.s.state == State::Playing;
            if let Some(a) = k.s.session.as_mut().and_then(|x| x.account.as_mut()) {
                if playing || a.paused {
                    a.pay(k.s.at, k.s.at + SAVE_EVERY_MS);
                }
                // how long the computer was off isn't known here: the desk says what is left of a pass
                a.pass_until = 0;
                if playing {
                    k.stop(State::Restarted, now);
                    k.tell(What::Locked);
                }
            }
            if k.s.state == State::Playing {
                k.s.left_ms = k.s.left_ms.saturating_sub(SAVE_EVERY_MS);
                let over = k.s.left_ms == 0 && !k.s.unlimited;
                k.stop(if over { State::TimeUp } else { State::Restarted }, now);
                k.tell(if over { What::TimeUp } else { What::Locked });
            }
            k.s.boot = boot;
            k.s.at = now;
        }
        k.recount(now);
        k.advance(now);
        // those whose end was cut off come first: what is left of them is to be kept before another one begins
        let mut todo: Vec<Effect> = k.s.ending.iter().map(|id| Effect::End { session: id.clone() }).collect();
        if let Some(x) = &k.s.session {
            todo.push(Effect::Begin { session: x.id.clone(), fresh: false });
            // it may have become a customer's just before
            if let Some(who) = x.customer.clone().filter(|_| x.came) {
                todo.push(Effect::Customer { session: x.id.clone(), who, new: true });
            }
        }
        todo.push(match k.s.state {
            State::Playing => Effect::Unlock,
            State::Locked if k.paused() => Effect::Away,
            why => Effect::Lock(why),
        });
        if k.s.state == State::Preparing {
            k.prepare(How::Again, &mut todo);
        }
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

    fn account(&self) -> Option<&Account> {
        self.s.session.as_ref()?.account.as_ref()
    }
    fn paused(&self) -> bool {
        self.account().is_some_and(|a| a.paused)
    }

    fn waits(&self) -> bool {
        self.account().is_some_and(|a| a.waits)
    }

    /// The time left of a session that runs on an account, from what it may use and has used.
    fn recount(&mut self, now: u64) {
        if let Some((left, unlimited)) = self.account().map(|a| (a.left_ms(now), a.lease.unlimited)) {
            (self.s.left_ms, self.s.unlimited) = (if unlimited { 0 } else { left }, unlimited);
        }
    }

    /// [`Keeper::advance`] for one that runs on an account.
    fn advance_account(&mut self, now: u64) -> bool {
        let (state, from) = (self.s.state, self.s.at);
        let to = now.max(from);
        self.s.at = to;
        if state == State::TimeUp {
            self.s.over_ms += to - from;
        }
        let Some(x) = self.s.session.as_mut() else { return false };
        let Some(a) = x.account.as_mut() else { return false };
        if state == State::Restarted || a.paused || a.waits {
            a.away_ms += to - from;
        }
        let runs = state == State::Playing || state == State::Locked && a.paused;
        let short = if runs { a.pay(from, to) } else { None };
        if state == State::Playing {
            x.given_ms += (to - from).saturating_sub(short.unwrap_or(0));
        }
        self.recount(now);
        // a pass may end just when there is no credit
        let over = runs && self.s.left_ms == 0 && !self.s.unlimited;
        if over {
            let short = short.unwrap_or(0);
            self.stop(State::TimeUp, to - short);
            self.s.over_ms = short;
        }
        over
    }

    /// Counts the time up to now. Whether it ran out.
    fn advance(&mut self, now: u64) -> bool {
        if self.account().is_some() {
            return self.advance_account(now);
        }
        let passed = now.saturating_sub(self.s.at);
        let end = self.s.at + self.s.left_ms;
        self.s.at = self.s.at.max(now);
        if self.s.state == State::TimeUp {
            self.s.over_ms += passed;
        }
        if self.s.state != State::Playing {
            return false;
        }
        if self.s.unlimited {
            // as much as is used is given
            if let Some(x) = &mut self.s.session {
                x.given_ms += passed;
            }
            return false;
        }
        self.s.left_ms = self.s.left_ms.saturating_sub(passed);
        if self.s.left_ms == 0 {
            self.stop(State::TimeUp, end);
            self.s.over_ms = now.saturating_sub(end);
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
        if self.closes_in(now) == Some(0) {
            self.tell(What::ClosedByItself);
            self.end(&mut todo);
        }
        self.look_who_is_there(now, &mut todo);
        let since = now.saturating_sub(self.written);
        let every = match self.s.state {
            State::Playing => Some(SAVE_EVERY_MS),
            State::Locked if self.paused() || self.waits() => Some(SAVE_EVERY_MS),
            State::Restarted if self.account().is_some() => Some(SAVE_EVERY_MS),
            State::TimeUp if self.closes_in(now).is_some() => Some(SAVE_EVERY_MS),
            State::TimeUp => Some(SAVE_IDLE_EVERY_MS),
            _ => None,
        };
        if !todo.is_empty() || every.is_some_and(|e| since >= e) || (self.unsaved.is_some() && since >= AGAIN_MS) {
            self.save(now);
        }
        if self.s.state == State::Playing && self.unsaved.is_some_and(|t| now.saturating_sub(t) >= UNSAVED_MOST_MS) {
            self.stop(State::Locked, now);
            self.tell(What::Locked);
            todo.push(Effect::Lock(State::Locked));
        }
        todo
    }

    /// Ends a session on an account that nobody uses any more.
    fn look_who_is_there(&mut self, now: u64, todo: &mut Vec<Effect>) {
        let Some((idle, away, for_ms)) = self.account().map(|a| (u64::from(a.lease.idle_secs) * 1000, u64::from(a.lease.paused_secs) * 1000, a.away_ms)) else { return };
        if self.s.state != State::Playing {
            self.stay(now, todo);
            if away > 0 && for_ms >= away {
                self.tell(What::LoggedOff { idle: true });
                self.end(todo);
            }
            return;
        }
        let Some(touched) = self.touched.filter(|_| idle > 0) else { return self.stay(now, todo) };
        let left = idle.saturating_sub(now.saturating_sub(touched));
        if left == 0 {
            self.stay(now, todo);
            self.tell(What::LoggedOff { idle: true });
            self.end(todo);
        } else if left <= IDLE_WARNING_MS.min(idle / 2) {
            if !std::mem::replace(&mut self.warned, true) {
                todo.push(Effect::Idle(left.div_ceil(1000)));
            }
        } else if std::mem::take(&mut self.warned) {
            todo.push(Effect::Idle(0));
        }
    }
    /// Somebody is there, or it doesn't matter now.
    fn stay(&mut self, now: u64, todo: &mut Vec<Effect>) {
        self.touched = self.touched.map(|t| t.max(now));
        if std::mem::take(&mut self.warned) {
            todo.push(Effect::Idle(0));
        }
    }
    /// How long ago somebody last touched anything, as the program says.
    pub fn untouched(&mut self, ms: Option<u64>, now: u64) {
        self.touched = ms.map(|ms| now.saturating_sub(ms).max(self.touched.unwrap_or(0)));
    }

    /// How long until a session is closed whose time is over.
    fn closes_in(&self, now: u64) -> Option<u64> {
        let after = self.close_after_ms.filter(|ms| *ms > 0 && self.s.state == State::TimeUp && self.s.session.is_some())?;
        Some(after.saturating_sub(self.s.over_ms).max(self.open_until.saturating_sub(now)))
    }

    /// Tells the program to make the session ready: its time waits for that.
    fn prepare(&mut self, how: How, todo: &mut Vec<Effect>) {
        self.how_far = Preparing::default();
        self.s.state = State::Preparing;
        self.then = how;
        if let Some(x) = &mut self.s.session {
            if let Some(who) = x.customer.as_ref().filter(|_| !x.came) {
                if how != How::Without {
                    todo.push(Effect::Customer { session: x.id.clone(), who: who.clone(), new: false });
                    return;
                }
                x.came = true;
                todo.push(Effect::WithoutSaves { session: x.id.clone() });
            }
            todo.push(Effect::Prepare { session: x.id.clone(), how });
        }
    }

    /// The program made this session ready: its time begins.
    pub fn ready(&mut self, session: &str, now: u64) -> Vec<Effect> {
        let mut todo = self.tick(now);
        let Some(x) = self.s.session.as_mut().filter(|x| x.id == session && !x.ready) else { return todo };
        x.ready = true;
        if self.s.state == State::Preparing {
            self.s.state = State::Playing;
            self.tell(What::SessionReady);
            todo.push(Effect::Unlock);
        }
        // not saved: it is tried again, and the station locks when that goes on
        self.save(now);
        todo
    }

    /// The program carried out the end of this session: what it had to keep of it is kept.
    pub fn ended(&mut self, session: &str, now: u64) {
        let was = self.s.ending.len();
        self.s.ending.retain(|id| id != session);
        if self.s.ending.len() != was {
            // not saved: it is tried again, and at worst the end is carried out once more
            self.save(now);
        }
    }

    /// Everything that the desk has of the customer is here: the program goes on.
    pub fn came(&mut self, session: &str, now: u64) -> Vec<Effect> {
        let mut todo = self.tick(now);
        let Some(x) = self.s.session.as_mut().filter(|x| x.id == session && !x.came) else { return todo };
        x.came = true;
        if self.s.state == State::Preparing {
            self.prepare(self.then, &mut todo);
        }
        self.save(now);
        todo
    }

    /// The customer isn't one any more: the session goes on as a visitor's.
    pub fn forget(&mut self, customers: &[String], now: u64) -> Vec<Effect> {
        let mut todo = Vec::new();
        let Some(x) = self.s.session.as_mut().filter(|x| x.customer.as_ref().is_some_and(|c| customers.contains(&c.id))) else { return todo };
        x.customer = None;
        if !std::mem::replace(&mut x.came, true) && self.s.state == State::Preparing {
            self.prepare(self.then, &mut todo);
        }
        self.save(now);
        todo
    }

    /// The session that waits for what the desk has.
    pub fn waits_for_saves(&self) -> Option<&str> {
        self.s.session.as_ref().filter(|x| !x.came && self.s.state == State::Preparing).map(|x| x.id.as_str())
    }

    /// How far the program is with it, or that it can't be done.
    pub fn how_far(&mut self, session: &str, far: Preparing) {
        if self.s.state == State::Preparing && self.s.session.as_ref().is_some_and(|x| x.id == session && !x.ready) {
            if let Some(why) = far.failed.filter(|_| self.how_far.failed.is_none()) {
                self.tell(What::SessionNotReady { why });
            }
            self.how_far = far;
        }
    }

    fn tell(&mut self, what: What) {
        let session = self.s.session.as_ref().map(|s| s.id.clone()).unwrap_or_default();
        self.told.push((session, what));
    }

    fn begin(&mut self, secs: u64, now: u64, todo: &mut Vec<Effect>) {
        self.begin_as(new_id(), if secs == UNLIMITED { 0 } else { secs }, now, todo);
    }
    /// `secs`: for the log; 0 for no limit.
    fn begin_as(&mut self, id: String, secs: u64, now: u64, todo: &mut Vec<Effect>) {
        todo.push(Effect::Begin { session: id.clone(), fresh: true });
        (self.s.left_ms, self.s.unlimited) = (0, false);
        self.s.session = Some(Session { id, given_ms: 0, began: now as i64, stopped: now as i64, ready: !self.prepares, customer: None, came: true, account: None });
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
            if let Some(a) = &x.account {
                self.s.over.push(Over { session: x.id.clone(), purse: a.lease.purse.clone(), used_ms: a.used_ms(), n: a.lease.n, limit_ms: a.lease.limit_ms, ended: self.s.at as i64, passed_ms: a.passed_ms });
                let more = self.s.over.len().saturating_sub(MOST_OVER);
                if more > 0 {
                    crate::log("no desk counts what was used here: the oldest is forgotten");
                    self.s.over.drain(..more);
                }
            }
            todo.push(Effect::End { session: x.id.clone() });
            // until the program has carried that out, it is told again after a restart
            self.s.ending.push(x.id.clone());
            let more = self.s.ending.len().saturating_sub(MOST_ENDING);
            self.s.ending.drain(..more);
            self.s.before = Some(Before { id: x.id, given_ms: x.given_ms, stopped: x.stopped });
        }
        (self.s.left_ms, self.s.unlimited) = (0, false);
        self.s.state = State::Free;
    }

    fn give(&mut self, left_ms: u64, todo: &mut Vec<Effect>) {
        if let Some(x) = &mut self.s.session {
            x.given_ms = (x.given_ms + left_ms).saturating_sub(self.s.left_ms);
        }
        (self.s.left_ms, self.s.unlimited) = (left_ms, false);
        self.uncover(todo);
    }

    /// No time runs out from now on.
    fn unlimit(&mut self, todo: &mut Vec<Effect>) {
        self.give_back_unused();
        self.s.unlimited = true;
        self.uncover(todo);
    }

    /// The desk lets this session use more or less.
    pub fn lease(&mut self, session: &str, lease: &Lease, now: u64) -> Vec<Effect> {
        let mut todo = self.tick(now);
        let Some(a) = self.s.session.as_mut().filter(|x| x.id == session).and_then(|x| x.account.as_mut()) else { return todo };
        if a.lease.purse != lease.purse || a.lease.n >= lease.n {
            return todo;
        }
        a.take(lease, now);
        self.recount(now);
        if self.s.state == State::TimeUp && (self.s.left_ms > 0 || self.s.unlimited) {
            if self.paused() {
                // whoever has it isn't there
                self.s.state = State::Locked;
                (self.s.over_ms, self.open_until) = (0, 0);
                todo.push(Effect::Away);
            } else if lease.opens || self.s.over_ms < STILL_THERE_MS {
                self.uncover(&mut todo);
            } else {
                // it may have come from far away, and somebody else sits here
                if let Some(a) = self.s.session.as_mut().and_then(|x| x.account.as_mut()) {
                    (a.waits, a.away_ms) = (true, 0);
                }
                self.s.state = State::Locked;
                (self.s.over_ms, self.open_until) = (0, 0);
                self.tell(What::Locked);
                todo.push(Effect::Lock(State::Locked));
            }
        }
        // not saved: it is tried again, and what was used isn't forgotten meanwhile
        self.save(now);
        todo
    }
    /// The desk has counted these.
    pub fn counted(&mut self, sessions: &[String], now: u64) {
        let was = self.s.over.len();
        self.s.over.retain(|o| !sessions.contains(&o.session));
        if self.s.over.len() != was {
            self.save(now);
        }
    }
    /// The session that runs on an account, and those that are over.
    pub fn accounts(&self, now: u64) -> (Option<Using>, Vec<Using>) {
        let using = self.s.session.as_ref().and_then(|x| Some((x, x.account.as_ref()?))).map(|(x, a)| Using {
            session: x.id.clone(),
            purse: a.lease.purse.clone(),
            used_ms: a.used_ms(),
            n: a.lease.n,
            limit_ms: a.lease.limit_ms,
            pass_ms: a.pass_left(now),
            paused: a.paused,
            runs: self.s.state == State::Playing || self.s.state == State::Locked && a.paused,
            waits: a.waits,
            passed_ms: a.passed_ms,
            ago_secs: 0,
        });
        // the oldest first, and no more than fit into an answer. When there are more, it is others every few seconds, and always
        // the newest: those that no desk here counts don't keep the rest from being told
        let (all, room) = (self.s.over.len(), MOST_TOLD - 1);
        let from = if all > MOST_TOLD { (now / TOLD_FOR_MS) as usize % (all - 1).div_ceil(room) * room } else { 0 };
        let newest = self.s.over.last().filter(|_| all > MOST_TOLD);
        let over = self.s.over.iter().take(if all > MOST_TOLD { all - 1 } else { all }).skip(from).take(if all > MOST_TOLD { room } else { MOST_TOLD }).chain(newest).map(|o| Using {
            session: o.session.clone(),
            purse: o.purse.clone(),
            used_ms: o.used_ms,
            n: o.n,
            limit_ms: o.limit_ms,
            passed_ms: o.passed_ms,
            ago_secs: (now as i64 - o.ended).max(0) as u64 / 1000,
            ..Using::default()
        });
        (using, over.collect())
    }
    /// What the visitor sees of the account their session runs on.
    pub fn shown(&self) -> Option<Shown> {
        self.account().map(|a| a.lease.shown.clone())
    }

    /// Goes on, or is made ready first.
    fn uncover(&mut self, todo: &mut Vec<Effect>) {
        if let Some(a) = self.s.session.as_mut().and_then(|x| x.account.as_mut()) {
            (a.paused, a.waits, a.away_ms) = (false, false, 0);
        }
        self.touched = self.touched.map(|t| t.max(self.s.at));
        self.s.over_ms = 0;
        self.open_until = 0;
        if let Some(x) = self.s.session.as_ref().filter(|x| !x.ready) {
            let how = if todo.iter().any(|e| matches!(e, Effect::Begin { session, .. } if *session == x.id)) { How::First } else { How::Again };
            if self.s.state != State::Preparing {
                todo.push(Effect::Lock(State::Preparing));
                self.prepare(how, todo);
            }
        } else if self.s.state != State::Playing {
            self.s.state = State::Playing;
            todo.push(Effect::Unlock);
        }
    }

    fn carry_out(&mut self, what: &Command, now: u64) -> Result<Vec<Effect>, Refusal> {
        if self.held && matches!(what, Command::AddTime { .. } | Command::SetTime { secs: 1.. } | Command::NewSession { .. } | Command::NewSessionFor { .. } | Command::NewSessionOf { .. } | Command::LogIn { .. } | Command::Unlock) {
            return Err(Refusal::Updating);
        }
        let mut todo = Vec::new();
        let fits = |secs: u64| if secs <= MOST_SECS { Ok(secs * 1000) } else { Err(Refusal::BadTime) };
        match what {
            Command::AddTime { .. } | Command::SetTime { .. } if self.account().is_some() => return Err(Refusal::Account),
            Command::LogIn { session, customer, name, fixed, lease } => {
                if self.s.session.is_some() {
                    return Err(Refusal::OtherSession);
                }
                if !crate::cupboard::is_id(session) || customer.as_ref().is_some_and(|c| !self.customers || !crate::cupboard::is_id(&c.id)) {
                    return Err(Refusal::Unknown);
                }
                let account = Account::new(lease, now);
                if account.left_ms(now) == 0 && !lease.unlimited {
                    return Err(Refusal::NoTime);
                }
                self.begin_as(session.clone(), if lease.unlimited { 0 } else { account.left_ms(now) / 1000 }, now, &mut todo);
                if let Some(x) = &mut self.s.session {
                    (x.came, x.customer, x.account) = (customer.is_none(), customer.clone(), Some(account));
                }
                self.tell(What::LoggedIn);
                self.recount(now);
                todo.push(Effect::Rename { name: crate::clean(name, LONGEST_PLAYER), fixed: *fixed });
                self.uncover(&mut todo);
            }
            Command::LogOff | Command::Pause if self.account().is_none() => return Err(Refusal::NoSession),
            Command::LogOff => {
                self.tell(What::LoggedOff { idle: false });
                self.end(&mut todo);
            }
            Command::Pause if self.s.state == State::Preparing => return Err(Refusal::Preparing),
            Command::Pause if self.account().is_some_and(|a| a.lease.shown.no_break) => return Err(Refusal::Account),
            Command::Pause => {
                if self.s.state == State::Playing {
                    self.stop(State::Locked, now);
                    if let Some(a) = self.s.session.as_mut().and_then(|x| x.account.as_mut()) {
                        (a.paused, a.away_ms) = (true, 0);
                    }
                    self.tell(What::OnBreak);
                    todo.push(Effect::Away);
                }
            }
            Command::AddTime { secs: UNLIMITED } | Command::SetTime { secs: UNLIMITED } => {
                if self.s.session.is_none() {
                    self.begin(UNLIMITED, now, &mut todo);
                } else if !self.s.unlimited {
                    self.tell(What::Unlimited);
                } else if matches!(self.s.state, State::Locked | State::Restarted) {
                    self.tell(What::Unlocked);
                }
                self.unlimit(&mut todo);
            }
            // there is nothing to add to: it goes on without a limit
            Command::AddTime { secs } if self.s.unlimited => {
                if fits(*secs)? == 0 {
                    return Err(Refusal::BadTime);
                }
                if matches!(self.s.state, State::Locked | State::Restarted) {
                    self.tell(What::Unlocked);
                }
                self.uncover(&mut todo);
            }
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
                if self.s.session.is_some() && self.s.state != State::TimeUp {
                    self.give_back_unused();
                    if self.s.state == State::Playing {
                        self.stop(State::TimeUp, now);
                    }
                    self.s.state = State::TimeUp;
                    self.s.unlimited = false;
                    (self.s.over_ms, self.open_until) = (0, 0);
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
            Command::Lock | Command::Unlock if self.s.state == State::Preparing => return Err(Refusal::Preparing),
            Command::TryAgain | Command::StartAnyway => {
                // the second click of a double click
                if self.s.state == State::Preparing && self.how_far.failed.is_some() {
                    self.prepare(if *what == Command::TryAgain { How::Again } else { How::Without }, &mut todo);
                }
            }
            Command::KeepOpen { secs } => self.open_until = now + (*secs).min(MOST_OPEN_SECS) * 1000,
            Command::GetGamesReady => todo.push(Effect::GetGamesReady),
            Command::CloseGame { .. } if self.s.session.is_none() => return Err(Refusal::NoSession),
            Command::CloseGame { game, by } => todo.push(Effect::CloseGame { game: game.clone(), by: crate::clean(by, 40) }),
            Command::Lock => {
                if self.s.state == State::Playing {
                    self.stop(State::Locked, now);
                    self.tell(What::Locked);
                    todo.push(Effect::Lock(State::Locked));
                }
            }
            Command::Unlock => {
                if self.s.session.is_none() || self.s.left_ms == 0 && !self.s.unlimited {
                    return Err(Refusal::NoTime);
                }
                if self.s.state != State::Playing {
                    self.tell(if self.paused() { What::BackFromBreak } else { What::Unlocked });
                }
                self.uncover(&mut todo);
            }
            Command::NewSessionOf { customer, .. } | Command::KeepAs { customer } if !self.customers || !crate::cupboard::is_id(&customer.id) => return Err(Refusal::Unknown),
            Command::KeepAs { customer } => {
                let x = self.s.session.as_mut().ok_or(Refusal::NoSession)?;
                match &x.customer {
                    Some(c) if c.id == customer.id => {}
                    Some(_) => return Err(Refusal::OtherSession),
                    None => {
                        x.customer = Some(customer.clone());
                        todo.push(Effect::Customer { session: x.id.clone(), who: customer.clone(), new: true });
                        todo.push(Effect::Collect { session: x.id.clone() });
                    }
                }
            }
            Command::NewSession { secs } | Command::NewSessionFor { secs, .. } | Command::NewSessionOf { secs, .. } => {
                let ms = if *secs == UNLIMITED { 1 } else { fits(*secs)? };
                if ms == 0 {
                    return Err(Refusal::BadTime);
                }
                self.end(&mut todo);
                self.begin(*secs, now, &mut todo);
                // before it is uncovered, so that nobody is asked
                if let (Command::NewSessionOf { customer, .. }, Some(x)) = (what, &mut self.s.session) {
                    (x.customer, x.came) = (Some(customer.clone()), false);
                }
                if let Command::NewSessionFor { name, fixed, .. } | Command::NewSessionOf { name, fixed, .. } = what {
                    todo.push(Effect::Rename { name: crate::clean(name, LONGEST_PLAYER), fixed: *fixed });
                }
                if *secs == UNLIMITED { self.unlimit(&mut todo) } else { self.give(ms, &mut todo) }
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
        let takes = matches!(what, Command::Lock | Command::Pause | Command::LogOff | Command::SetTime { secs: 0 } | Command::EndSession);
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

    /// The session there is.
    pub fn session(&self) -> Option<String> {
        self.s.session.as_ref().map(|x| x.id.clone())
    }

    /// The session in which somebody plays now.
    pub fn playing(&self) -> Option<String> {
        self.s.session.as_ref().filter(|_| self.s.state == State::Playing).map(|x| x.id.clone())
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
            left_secs: if self.s.unlimited { MOST_SECS } else { self.s.left_ms.div_ceil(1000) },
            unlimited: self.s.unlimited,
            game,
            session: self.s.session.as_ref().map(|x| SessionInfo {
                id: x.id.clone(),
                age_secs: ago(x.began),
                given_secs: x.given_ms / 1000,
                idle_secs: if matches!(self.s.state, State::Playing | State::Preparing) { 0 } else { ago(x.stopped) },
                customer: x.customer.as_ref().map(|c| c.id.clone()),
            }),
            previous: self.s.before.as_ref().map(|b| Ended { id: b.id.clone(), given_secs: b.given_ms / 1000, ago_secs: ago(b.stopped) }),
            update: None,
            reports: 0,
            contents: None,
            player: None,
            events: None,
            files: None, near: None,
            preparing: (self.s.state == State::Preparing).then(|| self.how_far.clone()),
            close_after: self.close_after_ms.map(|ms| (ms / 60_000) as u32),
            closes_in: self.closes_in(now).map(|ms| ms.div_ceil(1000)),
            games_ready: None,
            running: None, gives: None, shaders: None,
            saves: None,
            accounts: None,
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
            let (k, todo) = Keeper::open(dir.join("s"), &clock, false);
            assert_eq!(todo, [Effect::Lock(State::Free)]);
            Bench { clock, k, dir, n: 0 }
        }
        fn again(&mut self) -> Vec<Effect> {
            let (k, todo) = Keeper::open(self.dir.join("s"), &self.clock, self.k.prepares);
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
    fn an_end_that_was_cut_off_is_carried_out_again() {
        let mut b = Bench::new("cut-off");
        b.go(Command::AddTime { secs: 600 });
        let first = b.status().session.unwrap().id;
        b.wait(100);
        let (_, todo) = b.go(Command::EndSession);
        assert!(todo.contains(&Effect::End { session: first.clone() }));
        // the program is gone before it could say so: also after the computer was started again
        let end = Effect::End { session: first.clone() };
        assert_eq!(b.again(), [end.clone(), Effect::Lock(State::Free)]);
        b.clock.restart("other");
        assert_eq!(b.again(), [end.clone(), Effect::Lock(State::Free)]);
        // another session meanwhile: the old one's end comes before it, and takes nothing of its time
        let (_, todo) = b.go(Command::AddTime { secs: 300 });
        assert!(matches!(&todo[..], [Effect::Begin { fresh: true, .. }, Effect::Unlock]));
        let second = b.status().session.unwrap();
        let todo = b.again();
        assert!(matches!(&todo[..], [e, Effect::Begin { session, fresh: false }, Effect::Unlock] if *e == end && *session == second.id));
        assert_eq!((b.status().left_secs, b.status().session.unwrap().given_secs), (300, 300));
        // carried out: it is over, and the other one goes on
        b.k.ended(&first, b.clock.now());
        assert!(matches!(&b.again()[..], [Effect::Begin { .. }, Effect::Unlock]));
        assert_eq!((b.status().session.unwrap().id, b.status().left_secs), (second.id.clone(), 300));
        // one that follows another at once, and both cut off
        b.go(Command::NewSession { secs: 60 });
        let third = b.status().session.unwrap().id;
        b.go(Command::EndSession);
        assert_eq!(b.again(), [Effect::End { session: second.id.clone() }, Effect::End { session: third.clone() }, Effect::Lock(State::Free)]);
        b.k.ended(&third, b.clock.now());
        b.k.ended(&second.id, b.clock.now());
        assert_eq!(b.again(), [Effect::Lock(State::Free)]);
        // nothing of it is written when there is none, so that what was before reads it
        assert!(!std::fs::read_to_string(b.dir.join("s")).unwrap().contains("ending"));
    }

    #[test]
    fn a_time_that_is_over_is_seldom_written() {
        let mut b = Bench::new("seldom");
        let writes = |b: &mut Bench, secs: u64| {
            let mut n = 0;
            for _ in 0..secs {
                let _ = std::fs::remove_file(b.dir.join("s"));
                b.wait(1);
                n += u32::from(b.dir.join("s").exists());
            }
            n
        };
        b.go(Command::AddTime { secs: 60 });
        assert_eq!(writes(&mut b, 50), 5);
        b.wait(20);
        assert_eq!(b.status().state, State::TimeUp);
        assert_eq!(writes(&mut b, 600), 2);
        // how long it has been over counts for one that is closed
        b.k.close_after_ms = Some(3_600_000);
        b.wait(300);
        assert_eq!(writes(&mut b, 100), 10);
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
        assert_eq!(b.status().session.unwrap(), SessionInfo { id: id.clone(), age_secs: 664, given_secs: 720, idle_secs: 0, customer: None });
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
        for secs in [0, MOST_SECS + 1, u64::MAX - 1] {
            assert_eq!(b.go(Command::AddTime { secs }).0, Some(Refusal::BadTime), "{secs}");
            assert_eq!(b.go(Command::NewSession { secs }).0, Some(Refusal::BadTime), "{secs}");
        }
        assert_eq!(b.go(Command::SetTime { secs: u64::MAX - 1 }).0, Some(Refusal::BadTime));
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
    fn without_a_limit() {
        let mut b = Bench::new("unlimited");
        let is = |b: &Bench| (b.status().state, b.status().unlimited, b.status().session.map_or(0, |x| x.given_secs));
        let (r, todo) = b.go(Command::AddTime { secs: UNLIMITED });
        assert!(r.is_none() && matches!(&todo[..], [Effect::Begin { fresh: true, .. }, Effect::Unlock]));
        let id = b.status().session.unwrap().id;
        // for longer than any time that can be given, and nobody is warned
        assert_eq!(b.wait(MOST_SECS + 1000), []);
        assert_eq!(is(&b), (State::Playing, true, MOST_SECS + 1000));
        // more time isn't an end
        assert_eq!(b.go(Command::AddTime { secs: 60 }), (None, vec![]));
        b.wait(120);
        assert_eq!(b.go(Command::Lock).1, [Effect::Lock(State::Locked)]);
        b.wait(500);
        assert_eq!(is(&b), (State::Locked, true, MOST_SECS + 1120));
        assert_eq!(b.go(Command::Unlock), (None, vec![Effect::Unlock]));
        // the program, then the computer is started again
        assert!(matches!(&b.again()[..], [Effect::Begin { fresh: false, .. }, Effect::Unlock]));
        b.clock.restart("other");
        assert!(matches!(&b.again()[..], [Effect::Begin { fresh: false, .. }, Effect::Lock(State::Restarted)]));
        assert_eq!(b.go(Command::Unlock).1, [Effect::Unlock]);
        assert!(b.status().unlimited && b.status().session.unwrap().id == id);
        // a limit after all, and none again: the same visitor
        let given = is(&b).2;
        b.go(Command::SetTime { secs: 600 });
        assert_eq!((is(&b), b.status().left_secs), ((State::Playing, false, given + 600), 600));
        b.wait(100);
        b.go(Command::SetTime { secs: UNLIMITED });
        assert_eq!(is(&b), (State::Playing, true, given + 100));
        assert_eq!(b.wait(5000), []);
        // over at once
        assert_eq!(b.go(Command::SetTime { secs: 0 }).1, [Effect::Lock(State::TimeUp)]);
        assert_eq!((is(&b), b.status().left_secs), ((State::TimeUp, false, given + 5100), 0));
        assert_eq!(b.go(Command::Unlock).0, Some(Refusal::NoTime));
        b.go(Command::AddTime { secs: UNLIMITED });
        assert_eq!(b.status().session.unwrap().id, id);
        // nothing of it is left to the next
        b.go(Command::NewSession { secs: 60 });
        assert_eq!((is(&b), b.status().left_secs), ((State::Playing, false, 60), 60));
        b.go(Command::NewSession { secs: UNLIMITED });
        b.go(Command::EndSession);
        assert_eq!((is(&b), b.status().left_secs), ((State::Free, false, 0), 0));
        assert_eq!(b.go(Command::Unlock).0, Some(Refusal::NoTime));
        b.k.told.clear();
        b.go(Command::NewSession { secs: UNLIMITED });
        b.go(Command::SetTime { secs: 60 });
        b.go(Command::SetTime { secs: UNLIMITED });
        let told: Vec<What> = b.k.told.drain(..).map(|t| t.1).collect();
        assert_eq!(told, [What::SessionBegan { secs: 0 }, What::TimeSet { secs: 60 }, What::Unlimited]);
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

    fn far(failed: Option<NotReady>) -> Preparing {
        Preparing { percent: Some(40), secs_left: None, failed }
    }

    #[test]
    fn ready_first_then_the_time() {
        let mut b = Bench::new("ready");
        b.k.prepares = true;
        let (_, todo) = b.go(Command::NewSessionFor { secs: 600, name: "Mia".into(), fixed: false });
        let id = b.status().session.unwrap().id;
        assert!(matches!(&todo[..], [Effect::Begin { fresh: true, .. }, Effect::Rename { .. }, Effect::Lock(State::Preparing), Effect::Prepare { how: How::First, session }] if *session == id));
        b.wait(300);
        assert_eq!((b.status().state, b.status().left_secs, b.status().session.unwrap().idle_secs), (State::Preparing, 600, 0));
        // what can't be done now isn't done, and more time is only added
        assert_eq!((b.go(Command::Unlock).0, b.go(Command::Lock).0), (Some(Refusal::Preparing), Some(Refusal::Preparing)));
        assert_eq!(b.go(Command::AddTime { secs: 60 }), (None, vec![]));
        assert_eq!(b.go(Command::TryAgain), (None, vec![]));
        // the computer is started again in the middle
        for (boot, _) in [("two", 0), ("three", 0)] {
            b.wait(5);
            b.clock.restart(boot);
            assert!(matches!(&b.again()[..], [Effect::Begin { fresh: false, .. }, Effect::Lock(State::Preparing), Effect::Prepare { how: How::Again, .. }]));
            assert_eq!(b.status().left_secs, 660);
        }
        // it fails, and is tried again: once for two clicks
        b.k.told.clear();
        b.k.how_far(&id, far(Some(NotReady::NoDesk)));
        b.k.how_far(&id, far(Some(NotReady::NoDesk)));
        b.k.how_far("another", Preparing::default());
        assert_eq!(b.status().preparing, Some(far(Some(NotReady::NoDesk))));
        assert_eq!(b.k.told.len(), 1);
        assert_eq!(b.go(Command::TryAgain).1, [Effect::Prepare { session: id.clone(), how: How::Again }]);
        assert_eq!(b.go(Command::TryAgain).1, []);
        b.k.how_far(&id, far(Some(NotReady::Damaged)));
        assert_eq!(b.go(Command::StartAnyway).1, [Effect::Prepare { session: id.clone(), how: How::Without }]);
        // another one's word changes nothing
        assert_eq!(b.k.ready("another", b.clock.now()), []);
        assert_eq!(b.k.ready(&id, b.clock.now()), [Effect::Unlock]);
        assert_eq!(b.k.ready(&id, b.clock.now()), []);
        b.wait(10);
        assert_eq!((b.status().state, b.status().left_secs, b.status().preparing), (State::Playing, 650, None));
        b.clock.restart("four");
        b.again();
        assert_eq!(b.status().state, State::Restarted);
        assert_eq!(b.go(Command::Unlock).1, [Effect::Unlock]);
    }

    #[test]
    fn nobody_plays_what_isnt_ready() {
        let mut b = Bench::new("unready");
        b.k.prepares = true;
        b.go(Command::AddTime { secs: 600 });
        let id = b.status().session.unwrap().id;
        assert_eq!(b.go(Command::SetTime { secs: 0 }).1, [Effect::Lock(State::TimeUp)]);
        assert!(matches!(&b.go(Command::AddTime { secs: 60 }).1[..], [Effect::Lock(State::Preparing), Effect::Prepare { how: How::Again, .. }]));
        // ready while its time is taken away: it goes on when there is some again
        b.go(Command::SetTime { secs: 0 });
        assert_eq!(b.k.ready(&id, b.clock.now()), []);
        assert_eq!(b.go(Command::AddTime { secs: 60 }).1, [Effect::Unlock]);
        // ended in the middle: too late a word begins nothing
        b.go(Command::NewSession { secs: 60 });
        let id = b.status().session.unwrap().id;
        assert!(matches!(&b.go(Command::EndSession).1[..], [Effect::Lock(State::Free), Effect::End { .. }]));
        assert_eq!(b.k.ready(&id, b.clock.now()), []);
        assert_eq!(b.status().state, State::Free);
    }

    #[test]
    fn closed_by_itself() {
        let mut b = Bench::new("closes");
        b.k.close_after_ms = Some(600_000);
        b.go(Command::AddTime { secs: 60 });
        assert_eq!(b.status().closes_in, None);
        assert_eq!(b.wait(60), [Effect::Lock(State::TimeUp)]);
        assert_eq!((b.status().close_after, b.status().closes_in), (Some(10), Some(600)));
        b.wait(300);
        // the computer was started again: it goes on where it was, less what wasn't written
        b.clock.restart("again");
        b.again();
        b.k.close_after_ms = Some(600_000);
        assert!((300..=310).contains(&b.status().closes_in.unwrap()));
        // more time in between, and it begins anew
        b.go(Command::AddTime { secs: 60 });
        b.wait(60);
        assert_eq!(b.wait(599), []);
        // somebody is at it
        b.go(Command::KeepOpen { secs: 9999 });
        assert_eq!(b.wait(299), []);
        assert_eq!(b.status().closes_in, Some(1));
        b.k.told.clear();
        assert!(matches!(&b.wait(1)[..], [Effect::Lock(State::Free), Effect::End { .. }]));
        assert!(matches!(&b.k.told[..], [(_, What::ClosedByItself), (_, What::SessionEnded)]));
        assert_eq!((b.status().state, b.status().closes_in), (State::Free, None));
        // never: with the setting, and for one that the owner locked with time left
        b.go(Command::AddTime { secs: 60 });
        b.go(Command::Lock);
        assert_eq!(b.wait(1000), []);
        b.go(Command::SetTime { secs: 0 });
        b.k.close_after_ms = Some(0);
        assert_eq!(b.wait(1000), []);
        // the time was over long ago while the computer slept
        b.go(Command::AddTime { secs: 60 });
        b.k.close_after_ms = Some(600_000);
        b.clock.forward(5000);
        assert!(matches!(&b.k.tick(b.clock.now())[..], [Effect::Lock(State::TimeUp), Effect::Lock(State::Free), Effect::End { .. }]));
    }

    #[test]
    fn room_is_kept_for_the_time() {
        let mut b = Bench::new("spare");
        b.go(Command::AddTime { secs: 600 });
        assert_eq!(std::fs::metadata(b.dir.join("s.spare")).unwrap().len(), SPARE as u64);
    }

    fn lease(n: u64, limit_secs: u64) -> Lease {
        Lease { purse: "aaaaaaaa".into(), n, limit_ms: limit_secs * 1000, idle_secs: 900, paused_secs: 3600, ..Lease::default() }
    }
    fn log_in(b: &mut Bench, session: &str, lease: Lease) -> Option<Refusal> {
        b.go(Command::LogIn { session: session.into(), customer: None, name: "Kim".into(), fixed: false, lease }).0
    }
    fn used(b: &Bench) -> u64 {
        b.k.accounts(b.clock.now()).0.unwrap().used_ms
    }

    #[test]
    fn a_pause_costs_a_tenth_and_ends() {
        let mut b = Bench::new("pause");
        assert_eq!(log_in(&mut b, "bbbbbbbb", lease(1, 1000)), None);
        assert_eq!(log_in(&mut b, "cccccccc", lease(1, 1000)), Some(Refusal::OtherSession));
        b.wait(100);
        assert_eq!(b.go(Command::Pause), (None, vec![Effect::Away]));
        b.wait(1000);
        assert_eq!((used(&b), b.status().state, b.status().left_secs), (200_000, State::Locked, 800));
        assert_eq!(b.go(Command::Unlock), (None, vec![Effect::Unlock]));
        b.wait(10);
        assert_eq!(used(&b), 210_000);
        // forgotten: it ends by itself
        b.go(Command::Pause);
        let all = b.wait(3600);
        assert!(all.contains(&Effect::End { session: "bbbbbbbb".into() }));
        assert_eq!(b.k.accounts(b.clock.now()).1[0].used_ms, 570_000);
        // a desk that has counted it says so
        b.k.counted(&["bbbbbbbb".into()], b.clock.now());
        assert!(b.k.accounts(b.clock.now()).1.is_empty());
    }

    #[test]
    fn sessions_that_nobody_counts_dont_keep_the_others_back() {
        let mut b = Bench::new("many-over");
        let id = |n: u32| format!("{n:032x}");
        for n in 0..120 {
            assert_eq!(log_in(&mut b, &id(n), lease(1, 1000)), None);
            b.wait(1);
            b.go(Command::LogOff);
        }
        // as the desk does: it counts its own, and the first hundred are another's
        let mut told = std::collections::HashSet::new();
        for _ in 0..4 {
            let over = b.k.accounts(b.clock.now()).1;
            assert!(over.len() <= MOST_TOLD && over.last().unwrap().session == id(119));
            told.extend(over.into_iter().map(|u| u.session));
            b.wait(10);
        }
        assert_eq!(told.len(), 120);
        let mine: Vec<String> = (100..120).map(id).collect();
        b.k.counted(&mine, b.clock.now());
        assert!(!b.k.accounts(b.clock.now()).1.iter().any(|u| mine.contains(&u.session)));
    }

    #[test]
    fn credit_that_ends_in_a_pause_uncovers_nothing_when_there_is_more() {
        let mut b = Bench::new("pause-end");
        log_in(&mut b, "bbbbbbbb", lease(1, 20));
        b.wait(10);
        b.go(Command::Pause);
        assert!(b.wait(101).contains(&Effect::Lock(State::TimeUp)));
        let now = b.clock.now();
        assert_eq!(b.k.lease("bbbbbbbb", &lease(2, 100), now), [Effect::Away]);
        assert_eq!(b.status().state, State::Locked);
    }

    #[test]
    fn time_that_comes_after_the_end() {
        let mut b = Bench::new("after-the-end");
        log_in(&mut b, "bbbbbbbb", lease(1, 20));
        assert!(b.wait(20).contains(&Effect::Lock(State::TimeUp)));
        // at once: whoever plays is still there
        b.wait(3);
        assert_eq!(b.k.lease("bbbbbbbb", &lease(2, 30), b.clock.now()), [Effect::Unlock]);
        // later, from elsewhere: it stays covered and costs nothing until they have logged in
        b.wait(3600);
        assert_eq!(b.status().state, State::TimeUp);
        assert_eq!(b.k.lease("bbbbbbbb", &lease(3, 100), b.clock.now()), [Effect::Lock(State::Locked)]);
        b.wait(60);
        let u = b.k.accounts(b.clock.now()).0.unwrap();
        assert!(u.waits && !u.runs && !u.paused && u.used_ms == 30_000);
        assert_eq!((b.status().state, b.status().left_secs), (State::Locked, 70));
        b.again();
        assert_eq!(b.status().state, State::Locked);
        assert_eq!(b.go(Command::Unlock), (None, vec![Effect::Unlock]));
        assert!(!b.k.accounts(b.clock.now()).0.unwrap().waits);
        // later, from somebody at the desk
        b.wait(600);
        assert_eq!(b.status().state, State::TimeUp);
        assert_eq!(b.k.lease("bbbbbbbb", &Lease { opens: true, ..lease(4, 200) }, b.clock.now()), [Effect::Unlock]);
        // nobody comes: the session ends by itself
        b.wait(600);
        b.k.lease("bbbbbbbb", &lease(5, 300), b.clock.now());
        assert!(b.wait(3601).contains(&Effect::End { session: "bbbbbbbb".into() }));
        assert_eq!(b.k.accounts(b.clock.now()).1[0].used_ms, 200_000);
    }

    #[test]
    fn no_break_where_nobody_could_tell_who_comes_back() {
        let mut b = Bench::new("no-break");
        log_in(&mut b, "bbbbbbbb", Lease { shown: Shown { no_break: true, ..Shown::default() }, ..lease(1, 1000) });
        assert_eq!(b.go(Command::Pause), (Some(Refusal::Account), vec![]));
        assert_eq!(b.status().state, State::Playing);
    }

    #[test]
    fn nobody_is_there() {
        let mut b = Bench::new("idle");
        log_in(&mut b, "bbbbbbbb", lease(1, 10_000));
        // a program that doesn't know never ends one
        b.wait(2000);
        assert_eq!(b.status().state, State::Playing);
        let mut touched = b.clock.now();
        let mut go = |b: &mut Bench, secs: u64, touch: bool| {
            let mut all = vec![];
            for _ in 0..secs {
                b.clock.forward(1);
                let now = b.clock.now();
                if touch {
                    touched = now;
                }
                b.k.untouched(Some(now - touched), now);
                all.extend(b.k.tick(now));
            }
            all
        };
        assert_eq!(go(&mut b, 850, false), [Effect::Idle(60)]);
        assert_eq!(go(&mut b, 1, true), [Effect::Idle(0)]);
        assert!(go(&mut b, 800, false).is_empty());
        // not while it is paused: that has its own time
        b.go(Command::Pause);
        assert!(go(&mut b, 1000, false).is_empty());
        b.go(Command::Unlock);
        assert!(go(&mut b, 800, false).is_empty());
        let all = go(&mut b, 100, false);
        assert!(all.contains(&Effect::Idle(60)) && all.contains(&Effect::End { session: "bbbbbbbb".into() }));
        // time from the desk never ends like that
        b.go(Command::AddTime { secs: 5000 });
        assert!(!go(&mut b, 2000, false).iter().any(|e| matches!(e, Effect::Idle(_) | Effect::End { .. })));
    }

    #[test]
    fn a_pass_and_an_old_lease() {
        let mut b = Bench::new("pass");
        log_in(&mut b, "bbbbbbbb", Lease { pass_ms: 60_000, ..lease(1, 30) });
        b.wait(50);
        assert_eq!((used(&b), b.status().left_secs), (0, 40));
        b.wait(20);
        assert_eq!((used(&b), b.status().left_secs), (10_000, 20));
        let now = b.clock.now();
        b.k.lease("bbbbbbbb", &lease(5, 100), now);
        // one that comes late, and one for another account
        b.k.lease("bbbbbbbb", &lease(4, 1000), now);
        b.k.lease("bbbbbbbb", &Lease { purse: "dddddddd".into(), ..lease(9, 1000) }, now);
        assert_eq!(b.status().left_secs, 90);
        b.k.lease("bbbbbbbb", &Lease { unlimited: true, ..lease(6, 100) }, now);
        b.wait(500);
        assert_eq!((used(&b), b.status().unlimited), (10_000, true));
        // the computer is started again: never for free, and only whoever has the account goes on
        b.k.lease("bbbbbbbb", &lease(7, 100), b.clock.now());
        b.clock.restart("two");
        b.again();
        assert_eq!((used(&b), b.status().state), (20_000, State::Restarted));
        assert!(b.wait(3601).contains(&Effect::End { session: "bbbbbbbb".into() }));
    }
}
