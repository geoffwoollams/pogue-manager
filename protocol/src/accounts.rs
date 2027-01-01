//! Accounts and codes that visitors log in with, and what is on them. The desk has every balance; a station only counts how much
//! of it a session has used, a number that only goes up, and what is new of that is taken off here. So nothing is taken off twice
//! when it is heard twice, and nothing is lost when it is heard late. A session is given a limit, and the limits of an account's
//! sessions together are never more than what is on it, whatever breaks.
use crate::keys::{as_hex, Public};
use crate::message::*;
use crate::journal::now_ms;
use crate::{lock, store};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most that one addition gives, and that there can be on an account: about ten years.
pub const MOST_CREDIT_SECS: u64 = 10 * 366 * 86_400;
const MOST_LOTS: usize = 500;
const MOST_CLOSED: usize = 200;
const MOST_CHANGES: usize = 300;
/// So many references of payments are remembered for each account.
const MOST_REFERENCES: usize = 5000;
/// One that was counted in this time isn't forgotten for those that came since: it could count again. Nor are ever more kept.
const REFERENCE_KEPT: u64 = 400 * 86_400;
const MOST_REFERENCES_EVER: usize = 20 * MOST_REFERENCES;
/// What was used is written after so long: until then the station says it again.
const WRITE_EVERY: Duration = Duration::from_secs(30);
/// A session that its station knows nothing of is over after this.
const MISSING: Duration = Duration::from_secs(40);
/// A pass is told again when the station is so far off.
const PASS_OFF_MS: u64 = 10_000;
/// Less than this isn't taken for time that somebody played under a pass while the desk was away.
const PASS_SLACK: u64 = 15;
/// The clock is looked at so often, and is behind when it is so far before the last time that was seen.
const CLOCK_EVERY: Duration = Duration::from_secs(60);
const CLOCK_BEHIND: u64 = 600;
/// A clock that has been behind for so long was put right: the time before it was wrong.
const CLOCK_SETTLED: u64 = 8 * 3600;
pub const SHORTEST_PIN: usize = 4;
pub const LONGEST_PIN: usize = 12;
/// Without those that are taken for others.
const LETTERS: &[u8; 31] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

/// Something that is put on an account.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Gift {
    Credit { secs: u64 },
    /// For so long from the first time it is used, by the calendar.
    Pass { secs: u64 },
    Unlimited,
}
impl Gift {
    pub fn is_right(&self) -> bool {
        match self {
            Gift::Credit { secs } | Gift::Pass { secs } => (1..=MOST_CREDIT_SECS).contains(secs),
            Gift::Unlimited => true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Lot {
    pub ms: u64,
    /// In seconds since 1970; 0: never.
    #[serde(default)]
    pub expires: u64,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Pass {
    pub secs: u64,
    /// 0: not begun.
    #[serde(default)]
    pub ends: u64,
    /// When it was put here: it can't have begun before.
    #[serde(default)]
    since: u64,
    /// When it ends by a clock that is behind the one it began with; 0: none was. It is over by either.
    #[serde(default)]
    other: u64,
}
impl Pass {
    fn is_ahead(&self, now: u64) -> bool {
        self.ends > now + self.secs
    }
    /// When it ends by the clock of now; 0: not begun.
    fn end(&self, now: u64) -> u64 {
        match self.is_ahead(now) {
            true if self.other == 0 || self.other > now + self.secs => now + self.secs,
            true => self.other,
            false => self.ends,
        }
    }
}

/// A session that runs on it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Open {
    pub session: String,
    #[serde(with = "as_hex")]
    pub key: Public,
    pub station: String,
    pub since: u64,
    /// So much of what it used is taken off.
    pub used_ms: u64,
    n: u64,
    limit_ms: u64,
    /// The highest limit that the station may go by.
    held_ms: u64,
    /// The highest it ever had: no station can have used more.
    #[serde(default)]
    most_ms: u64,
    /// The last that the station has said it goes by.
    #[serde(default)]
    has: u64,
    #[serde(default)]
    pub paused: bool,
    /// When the station spoke of it last, and what had run there under passes.
    #[serde(default)]
    heard_at: u64,
    #[serde(default)]
    passed_ms: u64,
    /// More was given by somebody who can see who sits there.
    #[serde(default)]
    opens: bool,
    #[serde(default)]
    told: Lease,
    #[serde(skip)]
    missing: Option<Instant>,
    #[serde(skip)]
    pass_off: bool,
}

/// A session that the desk has done with. Its station may still say something of it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Over {
    session: String,
    #[serde(with = "as_hex")]
    key: Public,
    since: u64,
    used_ms: u64,
    most_ms: u64,
    n: u64,
    /// The station has said that it is over.
    done: bool,
}
impl Over {
    fn of(o: Open, done: bool) -> Over {
        Over { session: o.session, key: o.key, since: o.since, used_ms: o.used_ms, most_ms: o.most_ms, n: o.n, done }
    }
}

/// A line of an account's history.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Change {
    pub when: u64,
    pub what: Changed,
    /// A payment system or a code; empty for the desk.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Changed {
    Added(Gift),
    Taken(Gift),
    /// A session is over, and used so much.
    Used { station: String, ms: u64 },
}

/// What a code is.
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(default)]
pub struct Code {
    pub text: String,
    /// What each visitor gets of a code that many can use; None: the code has its own credit, for one place at a time.
    pub gives: Option<Gift>,
    /// 0: never.
    pub expires: u64,
    /// 0: any number.
    pub most_uses: u32,
    pub uses: u32,
    /// Once for each account, and for nobody without one.
    pub needs_account: bool,
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Code({}, gives {:?}, {} of {} uses, expires {})", shown_code(&self.text), self.gives, self.uses, self.most_uses, self.expires)
    }
}

/// What is on its way from a code to an account: written there first, and then taken from here.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Moving {
    to: String,
    /// How the account knows that it has this.
    mark: String,
    lots: Vec<Lot>,
    passes: Vec<Pass>,
    unlimited: bool,
}

/// An account, a code, or what one visitor got from a code.
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(default)]
pub struct Purse {
    pub id: String,
    pub login: String,
    /// The names they logged in with before.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    before: Vec<String>,
    pin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<Code>,
    /// The code for many that this visitor's part came from.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) from: String,
    pub made: u64,
    pub lots: Vec<Lot>,
    pub passes: Vec<Pass>,
    pub unlimited: bool,
    /// At several stations at once.
    pub many: bool,
    /// Nobody can log in with it.
    pub closed_off: bool,
    pub open: Vec<Open>,
    /// Sessions that are over, and what they used.
    over: Vec<Over>,
    /// Of payments: each counts once.
    references: Vec<String>,
    /// When the last of them were counted, in seconds since 1970: those from before this was kept have none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    referenced: Vec<u64>,
    /// Of what came from codes: the same.
    codes: Vec<String>,
    pub changes: Vec<Change>,
    moving: Vec<Moving>,
}

/// Without the PIN's hash and the names of payments.
impl std::fmt::Debug for Purse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Purse({}, {:?}, {:?}, {:?}, unlimited {}, open {:?})", self.id, self.code, self.lots, self.passes, self.unlimited, self.open)
    }
}

impl Purse {
    fn close(&mut self, i: usize, done: bool) -> Open {
        let o = self.open.remove(i);
        self.over.push(Over::of(o.clone(), done));
        let more = self.over.len().saturating_sub(MOST_CLOSED);
        self.over.drain(..more);
        o
    }
    pub fn has_pin(&self) -> bool {
        !self.pin.is_empty()
    }
    /// The credit that can be used now, without what sessions have used and not said yet.
    pub fn credit_ms(&self, now: u64) -> u64 {
        self.lots.iter().filter(|l| l.expires == 0 || l.expires > now).map(|l| l.ms).sum()
    }
    /// The credit that expires next, and when.
    pub fn expires_next(&self, now: u64) -> Option<(u64, u64)> {
        self.lots.iter().filter(|l| l.expires > now && l.ms > 0).map(|l| (l.expires, l.ms)).min()
    }
    /// How long the pass goes on that runs now. A clock that was put back never makes it longer than it is.
    pub fn pass_left(&self, now: u64) -> u64 {
        self.last_end(now).saturating_sub(now)
    }
    fn last_end(&self, now: u64) -> u64 {
        self.passes.iter().map(|p| p.end(now)).max().unwrap_or(0)
    }
    /// Those that haven't begun.
    pub fn passes_waiting(&self) -> impl Iterator<Item = &Pass> {
        self.passes.iter().filter(|p| p.ends == 0)
    }
    pub fn has_some(&self, now: u64) -> bool {
        self.unlimited || self.credit_ms(now) > 0 || self.pass_left(now) > 0 || self.passes_waiting().next().is_some()
    }
    fn expired(&self, now: u64) -> bool {
        self.code.as_ref().is_some_and(|c| c.expires != 0 && c.expires <= now)
    }

    /// Takes off what a session has used since `since`. Credit that expired after that was still good for it.
    fn take_off(&mut self, mut ms: u64, since: u64) {
        self.lots.sort_by_key(|l| if l.expires == 0 { u64::MAX } else { l.expires });
        for l in self.lots.iter_mut().filter(|l| l.expires == 0 || l.expires > since) {
            let t = ms.min(l.ms);
            l.ms -= t;
            ms -= t;
        }
        self.lots.retain(|l| l.ms > 0);
    }

    fn put(&mut self, gift: &Gift, expires: u64, now: u64) {
        match gift {
            Gift::Credit { secs } => match self.lots.iter_mut().find(|l| l.expires == expires) {
                Some(l) => l.ms += secs * 1000,
                None => self.lots.push(Lot { ms: secs * 1000, expires }),
            },
            Gift::Pass { secs } => self.passes.push(Pass { secs: *secs, ends: 0, since: now, other: 0 }),
            Gift::Unlimited => self.unlimited = true,
        }
    }

    fn write_down(&mut self, now: u64, what: Changed, by: &str) {
        self.changes.push(Change { when: now, what, by: by.into() });
        let more = self.changes.len().saturating_sub(MOST_CHANGES);
        self.changes.drain(..more);
    }

    /// While somebody plays, one pass follows the other.
    fn run_passes(&mut self, now: u64, plays: bool) -> bool {
        let mut new = self.mind_clock(now);
        if plays && !self.unlimited && self.pass_left(now) == 0 {
            if let Some(p) = self.passes.iter_mut().find(|p| p.ends == 0) {
                p.ends = now + p.secs;
                new = true;
            }
        }
        // kept for a while, for a clock that was wrong
        let many = self.passes.len();
        self.lots.retain(|l| l.expires == 0 || l.expires + 366 * 86_400 > now);
        self.passes.retain(|p| p.ends == 0 || p.end(now) + 31 * 86_400 > now);
        new || self.passes.len() != many
    }

    /// While the desk was away somebody played on at a station for so many seconds, up to `end`, after the pass that it knew of.
    fn played_on(&mut self, secs: u64, end: u64, now: u64) -> bool {
        let mut from = end.saturating_sub(secs).max(self.last_end(now));
        let mut new = false;
        while from < end {
            let Some(p) = self.passes.iter_mut().find(|p| p.ends == 0 && p.since < end) else { break };
            p.ends = from.max(p.since) + p.secs;
            from = p.ends;
            new = true;
        }
        new
    }

    /// The clock was put back: from now on a pass that runs also ends by this one.
    fn mind_clock(&mut self, now: u64) -> bool {
        let mut new = false;
        for p in self.passes.iter_mut().filter(|p| p.ends != 0) {
            let other = if p.is_ahead(now) { p.end(now) } else { 0 };
            new |= std::mem::replace(&mut p.other, other) != other;
        }
        new
    }

    /// What one visitor got from a code for many, and nobody has used: it can go back.
    fn is_untouched(&self) -> bool {
        !self.from.is_empty() && self.open.is_empty() && self.moving.is_empty() && self.changes.len() == 1 && self.over.iter().all(|o| o.used_ms == 0 && !o.done)
    }

    fn held_by_others(&self, but: usize) -> u64 {
        self.open.iter().enumerate().filter(|(i, _)| *i != but).map(|(_, o)| o.held_ms.saturating_sub(o.used_ms)).sum()
    }

    /// The limit that a session should have now.
    fn limit_for(&self, i: usize, now: u64) -> u64 {
        let there = self.credit_ms(now);
        let o = &self.open[i];
        let has = o.limit_ms.saturating_sub(o.used_ms);
        let share = there / self.open.len() as u64;
        // several use it unevenly: not each second is worth a new limit
        let near = if self.open.len() > 1 { (share / 20).min(5000) } else { 0 };
        let may = share.min(there.saturating_sub(self.held_by_others(i)));
        if has > share + near || may > has + near {
            o.used_ms + if has > share { share } else { may }
        } else {
            o.limit_ms
        }
    }

    /// What its station is to be told, if that is something new.
    fn lease(&mut self, i: usize, rules: &Settings, now: u64) -> bool {
        let limit = self.limit_for(i, now);
        let waiting: u64 = if self.unlimited { 0 } else { self.passes_waiting().map(|p| p.secs).sum() };
        let pass = if self.unlimited { 0 } else { (self.pass_left(now) + waiting) * 1000 };
        let shown = Shown {
            login: self.login.clone(),
            pass_ends: if self.pass_left(now) > 0 { now + self.pass_left(now) } else { 0 },
            expires: self.expires_next(now).map_or(0, |e| e.0),
            places: self.open.len() as u32,
            no_break: !self.from.is_empty(),
        };
        let o = &mut self.open[i];
        let want = Lease { purse: self.id.clone(), n: o.n, limit_ms: limit, unlimited: self.unlimited, pass_ms: pass, idle_secs: rules.idle_mins * 60, paused_secs: rules.pause_mins * 60, opens: o.opens, shown };
        let near = |a: u64, b: u64| a.abs_diff(b) <= 5;
        let same = Lease { pass_ms: 0, opens: false, shown: Shown { pass_ends: 0, ..want.shown.clone() }, ..want.clone() } == Lease { pass_ms: 0, opens: false, shown: Shown { pass_ends: 0, ..o.told.shown.clone() }, ..o.told.clone() }
            && near(want.shown.pass_ends, o.told.shown.pass_ends) && !o.pass_off && (!o.opens || o.told.opens);
        if same && o.n > 0 {
            return false;
        }
        o.pass_off = false;
        o.n += 1;
        o.limit_ms = limit;
        o.held_ms = o.held_ms.max(limit);
        o.most_ms = o.most_ms.max(limit);
        o.told = Lease { n: o.n, ..want };
        true
    }
}

/// What the desk has set for all of this.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub on: bool,
    /// Visitors can make accounts of their own.
    pub join: bool,
    /// 0: never.
    pub idle_mins: u32,
    pub pause_mins: u32,
    /// Credit is good for so many months; 0: for ever.
    pub months: u32,
}
impl Default for Settings {
    fn default() -> Settings {
        Settings { on: false, join: false, idle_mins: 15, pause_mins: 60, months: 0 }
    }
}

/// Why something can't be done with an account.
#[derive(Debug, Clone, PartialEq)]
pub enum No {
    Unknown,
    /// It can't be a name to log in with; or it is another's.
    BadLogin,
    LoginTaken,
    BadPin,
    BadCode,
    CodeTaken,
    BadAmount,
    /// This payment was counted before, for something else.
    OtherPayment,
    File(String),
}

struct Held {
    all: HashMap<String, Purse>,
    /// Those whose files can't be read. They stay as they are.
    damaged: HashSet<String>,
    settings: Settings,
    /// Those whose sessions may still be heard of.
    gone: Vec<String>,
    is_gone: HashSet<String>,
    /// How many of them are only in the list of what came since the whole was written.
    gone_since: usize,
    /// Those that may have sessions: no other has.
    with_open: HashSet<String>,
    written: HashMap<String, Instant>,
    /// What is new and isn't on the disk yet.
    dirty: HashSet<String>,
    seen: Seen,
}

/// The last time that was seen on the clock, and for how long it has been before that.
#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq)]
#[serde(default)]
struct Seen {
    at: u64,
    behind: u64,
}

pub struct Accounts {
    dir: PathBuf,
    held: Mutex<Held>,
    tries: Mutex<Tries>,
    /// Hashing takes a lot of memory: one at a time.
    hashing: Mutex<()>,
    /// What is compared when there is nobody of a name.
    nobody: std::sync::OnceLock<String>,
    tidied: Mutex<Option<Instant>>,
    looked: Mutex<Option<Instant>>,
    rev: AtomicU64,
    /// How far the time here is from UTC, in seconds.
    offset: AtomicI64,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

/// The same name to log in with, however it is written.
pub fn login_key(login: &str) -> String {
    login.trim().to_lowercase()
}
pub fn is_login(login: &str) -> bool {
    let l = login.trim();
    // nor with something in it that nobody sees, or it looks like another's
    (3..=100).contains(&l.chars().count()) && !l.chars().any(|c| c.is_control() || c.is_whitespace()) && crate::clean(l, 100) == l
        && !l.chars().any(|c| matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180b}'..='\u{180e}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}'))
}
pub fn is_pin(pin: &str) -> bool {
    (SHORTEST_PIN..=LONGEST_PIN).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}
/// A code without what people add to read it: spaces, hyphens, small letters.
pub fn code_key(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_uppercase).take(65).collect()
}
/// A code as the log has it, which is no use to whoever reads that.
pub(crate) fn shown_code(text: &str) -> String {
    let n = text.chars().count();
    if n == 0 { String::new() } else { format!("…{}", text.chars().skip(n - n.min(2)).collect::<String>()) }
}
fn is_code(key: &str) -> bool {
    (4..=40).contains(&key.chars().count())
}
/// One that nobody guesses: 49 bits.
pub fn new_code() -> String {
    let mut s = String::new();
    while s.len() < 11 {
        if s.len() == 5 {
            s.push('-');
        }
        let b = crate::random::<1>()[0] as usize;
        if b < 248 {
            s.push(LETTERS[b % 31] as char);
        }
    }
    s
}

/// The same day so many months later, or the last of that month.
pub fn months_later(secs: u64, months: u32) -> u64 {
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    // civil dates from days, after Howard Hinnant
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    let all = y * 12 + (m - 1) + i64::from(months);
    let (y, m) = (all.div_euclid(12), all.rem_euclid(12) + 1);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let last = match m { 2 => 28 + i64::from(leap), 4 | 6 | 9 | 11 => 30, _ => 31 };
    let d = d.min(last);
    let y = if m <= 2 { y - 1 } else { y };
    let (era, mp) = (y.div_euclid(400), (m + 9) % 12);
    let yoe = y - era * 400;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + d - 1;
    (era * 146_097 + doe - 719_468) as u64 * 86_400 + rest
}

/// When credit expires that is given now: at the end of a day where the desk is, so that there aren't many different ones.
fn expiry(now: u64, months: u32, offset: i64) -> u64 {
    if months == 0 {
        return 0;
    }
    let there = months_later(now.saturating_add_signed(offset), months) / 86_400 * 86_400 + 86_400;
    there.saturating_add_signed(-offset)
}

pub(crate) fn hash(pin: &str) -> Result<String, String> {
    let salt = SaltString::encode_b64(&crate::random::<16>()).map_err(|e| e.to_string())?;
    argon2::Argon2::default().hash_password(pin.as_bytes(), &salt).map(|h| h.to_string()).map_err(|e| e.to_string())
}
pub(crate) fn is_hash_of(pin: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| argon2::Argon2::default().verify_password(pin.as_bytes(), &h).is_ok())
}

/// Wrong tries: of a name at one station, of a name anywhere, and of a station.
#[derive(Serialize, Deserialize, Default)]
struct Tries {
    all: HashMap<String, Tried>,
    /// Where a name was right lately, and when: wrong tries elsewhere don't keep them out there.
    #[serde(default)]
    known: HashMap<String, u64>,
    /// Which lines of what changed since go with this.
    #[serde(default)]
    gen: u64,
    #[serde(skip)]
    lines: usize,
}
/// What changed of the tries since all of them were written: a line each, so that a try costs no more than that.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Since {
    gen: u64,
    all: Vec<(String, Tried)>,
    known: Vec<(String, u64)>,
    gone: Vec<String>,
}
/// After so many lines all is written anew.
const MOST_SINCE: usize = 2000;
#[derive(Serialize, Deserialize, Default, Clone)]
struct Tried {
    wrong: u32,
    /// In milliseconds since 1970.
    last: u64,
}
const MOST_TRIED: usize = 20_000;
/// Of so many that are gone it is known.
const MOST_GONE: usize = 50_000;
/// Free tries, the first wait in seconds, the longest, and after how long all is forgotten.
type Limit = (u32, u64, u64, u64);
const NAME_HERE: Limit = (4, 30, 3600, 24 * 3600);
const NAME: Limit = (10, 60, 7200, 24 * 3600);
/// Of a name at all the stations where it is known, together: whoever tries there isn't kept out by tries elsewhere, and has no
/// more for each station either.
const NAME_KNOWN: Limit = (12, 60, 7200, 24 * 3600);
/// A right try takes so many wrong ones of the name back, and not all.
const TAKEN_BACK: u32 = 3;
const KNOWN_MS: u64 = 30 * 86_400_000;
const PLACE: Limit = (15, 30, 900, 3600);

impl Tries {
    /// All that was tried with this name, anywhere.
    fn forget(&mut self, name: &str) {
        let start = format!("{}-", &crate::sha256_hex(name.as_bytes())[..32]);
        self.all.retain(|k, _| !k.starts_with(&start));
    }
    fn take(&mut self, l: Since) {
        l.gone.iter().for_each(|k| drop(self.all.remove(k)));
        self.all.extend(l.all);
        self.known.extend(l.known);
    }
    /// And where it was right.
    fn forget_whole(&mut self, name: &str) {
        self.forget(name);
        let start = format!("{}-", &crate::sha256_hex(name.as_bytes())[..32]);
        self.known.retain(|k, _| !k.starts_with(&start));
    }
}
impl Tried {
    fn wait(&self, l: &Limit, now: u64) -> u64 {
        let ago = now.saturating_sub(self.last) / 1000;
        if self.wrong < l.0 {
            return 0;
        }
        (l.1 << (self.wrong - l.0).min(12)).min(l.2).saturating_sub(ago)
    }
}

const CODES: Limit = (10, 30, 900, 3600);

/// Where somebody tries to log in: for each a name of its own, and how many it lets through.
fn doors(place: &str, name: &str) -> Vec<(String, Limit)> {
    // what was typed may be a PIN in the wrong field: it isn't kept as it is
    let (name, place) = (&crate::sha256_hex(name.as_bytes())[..32], &crate::sha256_hex(place.as_bytes())[..32]);
    vec![(format!("{name}-{place}"), NAME_HERE), (format!("{name}-"), NAME), (format!("-{place}"), PLACE)]
}
/// The same for codes. A right one between wrong ones doesn't make them forgotten.
fn code_doors(place: &str) -> Vec<(String, Limit)> {
    vec![(format!("code-{}", &crate::sha256_hex(place.as_bytes())[..32]), CODES)]
}

/// Whoever may log in, and what with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Entry {
    Purse(String),
    Said(Said),
}

/// How a payment is kept, up to what it was for.
fn paid(by: &str, reference: &str) -> String {
    format!("pay\n{by}\n{reference}\n")
}
impl Held {
    fn was_paid(&self, id: &str, gift: &Gift, by: &str, reference: &str) -> Result<bool, No> {
        let (r, what) = (paid(by, reference), format!("{gift:?}"));
        match self.all.values().find_map(|p| p.references.iter().find(|x| x.starts_with(&r)).map(|x| p.id == id && x[r.len()..] == what)) {
            Some(true) => Ok(true),
            Some(false) => Err(No::OtherPayment),
            None => Ok(false),
        }
    }
}

impl Accounts {
    pub fn open(dir: PathBuf) -> Result<Accounts, String> {
        Accounts::with(dir, Arc::new(|| now_ms() / 1000))
    }
    /// With another clock, in seconds since 1970.
    pub fn with(dir: PathBuf, clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Result<Accounts, String> {
        store::folder(&dir)?;
        let (mut all, mut damaged) = (HashMap::new(), HashSet::new());
        for d in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
            let name = d.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json").filter(|id| crate::cupboard::is_id(id)) else { continue };
            // one that can't be read isn't taken for one that has nothing: the program says so and leaves it alone
            match store::read_large::<Purse>(&d.path()) {
                Ok(Some(p)) => { all.insert(id.to_string(), Purse { id: id.into(), ..p }); }
                Ok(None) => {}
                Err(e) => {
                    crate::log(e);
                    damaged.insert(id.to_string());
                }
            }
        }
        let settings = store::read_json(&dir.join("rules")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default();
        let mut gone: Vec<String> = store::read_large(&dir.join("gone")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default();
        let mut is_gone: HashSet<String> = gone.iter().cloned().collect();
        // those that went since the list was written
        let since = store::read_large_bytes(&dir.join("gone.log")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default();
        let mut gone_since = 0;
        // a line that wasn't finished stays alone
        if since.last().is_some_and(|c| *c != b'\n') {
            store::append(&dir.join("gone.log"), b"\n").unwrap_or_else(crate::log);
        }
        for id in since.split(|c| *c == b'\n').filter_map(|l| std::str::from_utf8(l).ok()).filter(|id| crate::cupboard::is_id(id)) {
            gone_since += 1;
            if is_gone.insert(id.into()) {
                gone.push(id.into());
            }
        }
        let mut tries: Tries = store::read_large(&dir.join("tries")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default();
        let since = store::read_large_bytes(&dir.join("tries.log")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_default();
        // a line that wasn't finished, or lines that are in the whole already: the next one doesn't go behind them
        let mut whole = since.last().is_none_or(|c| *c == b'\n');
        for l in since.split(|c| *c == b'\n').filter(|l| !l.is_empty()) {
            match serde_json::from_slice::<Since>(l) {
                Ok(l) if l.gen == tries.gen => {
                    tries.take(l);
                    tries.lines += 1;
                }
                _ => whole = false,
            }
        }
        let with_open = all.values().filter(|p: &&Purse| !p.open.is_empty()).map(|p| p.id.clone()).collect();
        // without that, the newest that the accounts say
        let newest = || all.values().flat_map(|p: &Purse| p.changes.iter().map(|c| c.when).chain([p.made])).max().unwrap_or(0);
        let seen = store::read_json(&dir.join("clock")).unwrap_or_else(|e| { crate::log(e); None }).unwrap_or_else(|| Seen { at: newest(), behind: 0 });
        let a = Accounts {
            dir,
            held: Mutex::new(Held { all, damaged, settings, gone, is_gone, gone_since, with_open, written: HashMap::new(), dirty: HashSet::new(), seen }),
            tries: Mutex::new(tries),
            hashing: Mutex::new(()),
            nobody: std::sync::OnceLock::new(),
            tidied: Mutex::new(None),
            looked: Mutex::new(None),
            rev: AtomicU64::new(1),
            offset: AtomicI64::new(0),
            clock,
        };
        if !whole {
            a.write_tries(&mut lock(&a.tries));
        }
        a.finish_moving();
        Ok(a)
    }

    pub fn now(&self) -> u64 {
        (self.clock)()
    }
    /// How far the time here is from UTC, for the day at whose end credit expires.
    pub fn local(&self, secs: i32) {
        self.offset.store(i64::from(secs), Ordering::SeqCst);
    }
    /// Goes up when something changes.
    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::SeqCst)
    }
    fn changed(&self) {
        self.rev.fetch_add(1, Ordering::SeqCst);
    }

    pub fn settings(&self) -> Settings {
        lock(&self.held).settings.clone()
    }
    pub fn set(&self, s: Settings) -> Result<(), String> {
        let s = Settings { idle_mins: s.idle_mins.min(1440), pause_mins: s.pause_mins.min(1440), months: s.months.min(1200), ..s };
        let mut h = lock(&self.held);
        store::write_json(&self.dir.join("rules"), &s)?;
        h.settings = s;
        self.changed();
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<Purse> {
        lock(&self.held).all.get(id).cloned()
    }
    /// The files of accounts that can't be read.
    pub fn damaged(&self) -> Vec<PathBuf> {
        lock(&self.held).damaged.iter().map(|id| self.file(id)).collect()
    }
    /// What somebody logs in with; empty for nothing.
    pub fn login_of(&self, id: &str) -> String {
        lock(&self.held).all.get(id).map(|p| p.login.clone()).unwrap_or_default()
    }
    /// What somebody logs in with and did before, but for what is another's now.
    pub fn logins_of(&self, id: &str) -> Vec<String> {
        let h = lock(&self.held);
        let Some(p) = h.all.get(id) else { return vec![] };
        let others = |l: &str| h.all.values().any(|o| o.id != id && login_key(&o.login) == login_key(l));
        p.before.iter().chain([&p.login]).filter(|l| !l.is_empty() && !others(l)).cloned().collect()
    }
    /// The codes, the newest first.
    pub fn codes(&self) -> Vec<Purse> {
        let mut l: Vec<Purse> = lock(&self.held).all.values().filter(|p| p.code.as_ref().is_some_and(|c| !c.text.is_empty())).cloned().collect();
        l.sort_by(|a, b| b.made.cmp(&a.made).then(a.id.cmp(&b.id)));
        l
    }
    /// Who has this name to log in with.
    pub fn by_login(&self, login: &str) -> Option<String> {
        let key = login_key(login);
        lock(&self.held).all.values().find(|p| !p.login.is_empty() && login_key(&p.login) == key).map(|p| p.id.clone())
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
    fn write(&self, h: &mut Held, p: Purse) -> Result<(), String> {
        store::write_json(&self.file(&p.id), &p)?;
        h.dirty.remove(&p.id);
        h.written.insert(p.id.clone(), Instant::now());
        if !p.open.is_empty() {
            h.with_open.insert(p.id.clone());
        }
        h.all.insert(p.id.clone(), p);
        self.changed();
        Ok(())
    }
    /// Writes one as it is here.
    fn write_this(&self, h: &mut Held, id: &str) -> Result<(), String> {
        let Some(p) = h.all.get(id) else { return Ok(()) };
        store::write_json(&self.file(id), p)?;
        h.dirty.remove(id);
        h.written.insert(id.into(), Instant::now());
        self.changed();
        Ok(())
    }
    /// Changes one, on the disk first: what can't be written isn't done.
    fn change<T>(&self, h: &mut Held, id: &str, f: impl FnOnce(&mut Purse) -> Result<T, No>) -> Result<T, No> {
        let mut p = h.all.get(id).cloned().ok_or(No::Unknown)?;
        let r = f(&mut p)?;
        self.write(h, p).map_err(No::File)?;
        Ok(r)
    }

    /// The account of a customer: made when there is none.
    pub fn account(&self, id: &str) -> Result<Purse, No> {
        let mut h = lock(&self.held);
        if let Some(p) = h.all.get(id) {
            return Ok(p.clone());
        }
        if !crate::cupboard::is_id(id) {
            return Err(No::Unknown);
        }
        if h.damaged.contains(id) {
            return Err(No::File(format!("{} can't be read", self.file(id).display())));
        }
        let p = Purse { id: id.into(), made: self.now(), ..Purse::default() };
        self.write(&mut h, p.clone()).map_err(No::File)?;
        Ok(p)
    }

    /// The name and the PIN; None leaves one as it is. An empty name: they can't log in.
    pub fn set_login(&self, id: &str, login: Option<&str>, pin: Option<&str>) -> Result<(), No> {
        if pin.is_some_and(|p| !is_pin(p)) {
            return Err(No::BadPin);
        }
        let login = login.map(str::trim);
        if login.is_some_and(|l| !l.is_empty() && !is_login(l)) {
            return Err(No::BadLogin);
        }
        let hashed = pin.map(|p| { let _one = lock(&self.hashing); hash(p) }).transpose().map_err(No::File)?;
        self.account(id)?;
        let mut h = lock(&self.held);
        if let Some(l) = login.filter(|l| !l.is_empty()) {
            let key = login_key(l);
            if h.all.values().any(|p| p.id != id && !p.login.is_empty() && login_key(&p.login) == key) {
                return Err(No::LoginTaken);
            }
        }
        self.change(&mut h, id, |p| {
            if let Some(l) = login {
                let old = std::mem::replace(&mut p.login, l.into());
                if !old.is_empty() && login_key(&old) != login_key(l) {
                    p.before.retain(|b| login_key(b) != login_key(&old));
                    p.before.push(old);
                }
            }
            if let Some(x) = hashed {
                p.pin = x;
            }
            Ok(())
        })?;
        // whoever has a new PIN from the desk can use it at once
        if let (Some(p), true) = (h.all.get(id), pin.is_some()) {
            let name = login_key(&p.login);
            drop(h);
            let mut t = lock(&self.tries);
            t.forget(&name);
            self.write_tries(&mut t);
        }
        Ok(())
    }
    pub fn set_many(&self, id: &str, many: bool) -> Result<(), No> {
        self.account(id)?;
        self.change(&mut lock(&self.held), id, |p| { p.many = many; Ok(()) })
    }
    pub fn set_closed(&self, id: &str, closed: bool) -> Result<(), No> {
        self.account(id)?;
        self.change(&mut lock(&self.held), id, |p| { p.closed_off = closed; Ok(()) })
    }

    /// Whether this payment has been counted for this account; an error when it was for something else.
    pub fn was_paid(&self, id: &str, gift: &Gift, by: &str, reference: &str) -> Result<bool, No> {
        lock(&self.held).was_paid(id, gift, by, reference)
    }

    /// Puts something on an account or a code. `reference`: of a payment, which counts once; false when it had been counted.
    pub fn add(&self, id: &str, gift: &Gift, by: &str, reference: Option<&str>) -> Result<bool, No> {
        if !gift.is_right() {
            return Err(No::BadAmount);
        }
        let mut h = lock(&self.held);
        let (now, months, offset) = (self.now(), h.settings.months, self.offset.load(Ordering::SeqCst));
        // the payment, with what it was for
        if reference.map(|r| h.was_paid(id, gift, by, r)).transpose()? == Some(true) {
            return Ok(false);
        }
        let mark = reference.map(|r| paid(by, r) + &format!("{gift:?}"));
        self.change(&mut h, id, |p| {
            if let Gift::Credit { secs } = gift {
                if p.credit_ms(now) / 1000 + secs > MOST_CREDIT_SECS || p.lots.len() >= MOST_LOTS {
                    return Err(No::BadAmount);
                }
            }
            if p.passes.len() >= MOST_LOTS || p.code.as_ref().is_some_and(|c| c.gives.is_some()) {
                return Err(No::BadAmount);
            }
            p.put(gift, expiry(now, months, offset), now);
            p.write_down(now, Changed::Added(*gift), by);
            // whoever gives it at the desk sees who asks for it; nobody knows that of a payment from elsewhere
            if by.is_empty() {
                p.open.iter_mut().for_each(|o| o.opens = true);
            }
            if let Some(m) = mark {
                p.references.push(m);
                p.referenced.push(now);
                let old = p.references.len().saturating_sub(p.referenced.len());
                let more = p.references.len().saturating_sub(MOST_REFERENCES);
                let long_ago = |i: usize| i < old || p.referenced.get(i - old).is_none_or(|t| t + REFERENCE_KEPT < now);
                let goes = (0..more).take_while(|i| long_ago(*i)).count().max(p.references.len().saturating_sub(MOST_REFERENCES_EVER));
                p.references.drain(..goes);
                p.referenced.drain(..goes.saturating_sub(old).min(p.referenced.len()));
            }
            Ok(true)
        })
    }
    /// Takes something away: credit as much as there is, one pass, or that it is without limit.
    pub fn take(&self, id: &str, gift: &Gift) -> Result<(), No> {
        let mut h = lock(&self.held);
        let now = self.now();
        self.change(&mut h, id, |p| {
            match gift {
                Gift::Credit { secs } => {
                    let mut ms = secs.saturating_mul(1000).min(p.credit_ms(now));
                    if ms == 0 {
                        return Err(No::BadAmount);
                    }
                    p.lots.sort_by_key(|l| if l.expires == 0 { u64::MAX } else { l.expires });
                    for l in p.lots.iter_mut().rev().filter(|l| l.expires == 0 || l.expires > now) {
                        let t = ms.min(l.ms);
                        l.ms -= t;
                        ms -= t;
                    }
                    p.lots.retain(|l| l.ms > 0);
                }
                Gift::Pass { secs } => {
                    let i = p.passes.iter().position(|x| x.secs == *secs && x.ends == 0).or(p.passes.iter().position(|x| x.secs == *secs && x.ends > now)).ok_or(No::Unknown)?;
                    p.passes.remove(i);
                }
                Gift::Unlimited => {
                    p.unlimited = false;
                    // what was played without a limit used none of these
                    p.passes.iter_mut().filter(|x| x.ends == 0).for_each(|x| x.since = now);
                }
            }
            p.write_down(now, Changed::Taken(*gift), "");
            Ok(())
        })
    }

    /// Makes a code. With `gives` everybody who uses it gets that; without, it has `own` for whoever has the code.
    pub fn make_code(&self, code: Code, own: &[Gift]) -> Result<String, No> {
        let key = code_key(&code.text);
        if !is_code(&key) {
            return Err(No::BadCode);
        }
        if own.iter().chain(&code.gives).any(|g| !g.is_right()) || own.is_empty() == code.gives.is_none() {
            return Err(No::BadAmount);
        }
        let mut h = lock(&self.held);
        if h.all.values().any(|p| p.code.as_ref().is_some_and(|c| code_key(&c.text) == key)) {
            return Err(No::CodeTaken);
        }
        let now = self.now();
        let mut p = Purse { id: crate::hex(&crate::random::<16>()), made: now, code: Some(Code { uses: 0, text: code.text.trim().to_uppercase(), ..code }), ..Purse::default() };
        for g in own {
            // it has a day of its own on which it expires
            p.put(g, 0, now);
            p.write_down(now, Changed::Added(*g), "");
        }
        let id = p.id.clone();
        self.write(&mut h, p).map_err(No::File)?;
        Ok(id)
    }

    /// Deletes an account or a code. Its sessions have to be ended by the caller.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        let logins = self.logins_of(id);
        let mut h = lock(&self.held);
        if !h.all.contains_key(id) && !h.damaged.contains(id) {
            return Ok(());
        }
        if !h.is_gone.contains(id) {
            // a line for each, and the whole list now and then
            let (log, line) = (self.dir.join("gone.log"), format!("{id}\n"));
            if h.gone_since >= MOST_SINCE || h.gone.len() >= MOST_GONE + MOST_SINCE || store::append(&log, line.as_bytes()).is_err() {
                let more = (h.gone.len() + 1).saturating_sub(MOST_GONE);
                let gone: Vec<&str> = h.gone[more..].iter().map(String::as_str).chain([id]).collect();
                store::write_json(&self.dir.join("gone"), &gone)?;
                let _ = std::fs::remove_file(&log);
                for old in h.gone.drain(..more).collect::<Vec<_>>() {
                    h.is_gone.remove(&old);
                }
                h.gone_since = 0;
            } else {
                h.gone_since += 1;
            }
            h.gone.push(id.into());
            h.is_gone.insert(id.into());
        }
        match std::fs::remove_file(self.file(id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
        h.all.remove(id);
        h.dirty.remove(id);
        h.damaged.remove(id);
        h.with_open.remove(id);
        drop(h);
        if !logins.is_empty() {
            let mut t = lock(&self.tries);
            logins.iter().for_each(|l| t.forget_whole(&login_key(l)));
            // nothing of the name stays in what was listed either
            self.write_tries(&mut t);
        }
        self.changed();
        Ok(())
    }

    /// Somebody at this station put it there: it goes on with that.
    pub(crate) fn opens(&self, id: &str, key: &Public) {
        let r = self.change(&mut lock(&self.held), id, |p| {
            p.open.iter_mut().filter(|o| o.key == *key).for_each(|o| o.opens = true);
            Ok(())
        });
        if let Err(No::File(e)) = r {
            crate::log(e);
        }
    }

    /// The clock shows a time before one that was here already. Passes and credit go by it.
    pub fn is_behind(&self) -> bool {
        self.now() + CLOCK_BEHIND < lock(&self.held).seen.at
    }
    fn look_at_clock(&self) {
        {
            let mut t = lock(&self.looked);
            if t.is_some_and(|t| t.elapsed() < CLOCK_EVERY) {
                return;
            }
            *t = Some(Instant::now());
        }
        self.mind_clock(CLOCK_EVERY.as_secs());
    }
    /// `since`: the seconds since the last time.
    fn mind_clock(&self, since: u64) {
        let now = self.now();
        let mut h = lock(&self.held);
        let was = h.seen;
        h.seen = if now + CLOCK_BEHIND < was.at && was.behind < CLOCK_SETTLED { Seen { behind: was.behind + since, ..was } } else { Seen { at: if now + CLOCK_BEHIND < was.at { now } else { now.max(was.at) }, behind: 0 } };
        store::write_json(&self.dir.join("clock"), &h.seen).unwrap_or_else(crate::log);
        let new: Vec<String> = h.all.values_mut().filter(|p| p.passes.iter().any(|x| x.ends != 0)).filter_map(|p| p.mind_clock(now).then(|| p.id.clone())).collect();
        for id in new {
            self.write_this(&mut h, &id).unwrap_or_else(crate::log);
        }
    }

    // ------------------------------------------------------------------------------------------------------------- the door

    /// Has what changed of these on the disk: a line, or all of them when there are many lines or one can't be added.
    fn keep_tries(&self, t: &mut Tries, keys: &[String], known: Option<&String>) {
        let since = Since {
            gen: t.gen,
            all: keys.iter().filter_map(|k| Some((k.clone(), t.all.get(k)?.clone()))).collect(),
            known: known.and_then(|k| Some((k.clone(), *t.known.get(k)?))).into_iter().collect(),
            gone: keys.iter().filter(|k| !t.all.contains_key(*k)).cloned().collect(),
        };
        let added = t.lines < MOST_SINCE && serde_json::to_vec(&since).map_err(|e| e.to_string()).and_then(|mut b| {
            b.push(b'\n');
            store::append(&self.dir.join("tries.log"), &b)
        }).map_err(crate::log).is_ok();
        if added {
            t.lines += 1;
        } else {
            self.write_tries(t);
        }
    }
    /// All of them anew: the lines that came before aren't needed any more, and don't count beside it.
    fn write_tries(&self, t: &mut Tries) {
        t.gen += 1;
        match store::write_json(&self.dir.join("tries"), &*t) {
            Ok(()) => {
                t.lines = 0;
                let _ = std::fs::remove_file(self.dir.join("tries.log"));
            }
            Err(e) => {
                t.gen -= 1;
                crate::log(e);
            }
        }
    }

    /// Takes a try before anything is looked at, so that many at once are no more than one after another.
    fn try_door(&self, doors: Vec<(String, Limit)>) -> Result<(), Said> {
        let now = now_ms();
        let mut t = lock(&self.tries);
        // a clock that was put back makes nobody wait longer
        for (k, _) in &doors {
            if let Some(x) = t.all.get_mut(k) {
                x.last = x.last.min(now);
            }
        }
        let wait = doors.iter().filter_map(|(k, l)| t.all.get(k).map(|x| x.wait(l, now))).max().unwrap_or(0);
        if wait > 0 {
            return Err(Said::Wait { secs: wait });
        }
        let many = t.all.len() > MOST_TRIED;
        if many {
            t.all.retain(|_, x| now.saturating_sub(x.last) < 3_600_000);
        }
        for (k, l) in &doors {
            let x = t.all.entry(k.clone()).or_default();
            if now.saturating_sub(x.last) > l.3 * 1000 {
                x.wrong = 0;
            }
            (x.wrong, x.last) = (x.wrong.saturating_add(1), now);
        }
        if many {
            self.write_tries(&mut t);
        } else {
            let keys: Vec<String> = doors.into_iter().map(|d| d.0).collect();
            self.keep_tries(&mut t, &keys, None);
        }
        Ok(())
    }
    /// It was right: that try doesn't count. What else was tried at the same place still does. Of this name, what was tried here
    /// is forgotten; of what was tried anywhere only a little, so that whoever guesses gets no more tries each time the one whose
    /// name it is logs in.
    fn was_right(&self, doors: Vec<(String, Limit)>, name: &str) {
        let mut t = lock(&self.tries);
        let mut many = false;
        let here = doors.first().filter(|_| !name.is_empty()).map(|d| d.0.clone());
        if let Some(here) = &here {
            let now = now_ms();
            many = t.known.len() >= MOST_TRIED;
            if many {
                t.known.retain(|_, w| now.saturating_sub(*w) < KNOWN_MS);
            }
            t.known.insert(here.clone(), now);
        }
        for (i, (k, _)) in doors.iter().enumerate() {
            if let Some(x) = t.all.get_mut(k) {
                x.wrong = x.wrong.saturating_sub(if i == 1 && here.is_some() { 1 + TAKEN_BACK } else { 1 });
            }
        }
        if let Some(here) = &here {
            t.all.remove(here);
        }
        if many {
            self.write_tries(&mut t);
        } else {
            let keys: Vec<String> = doors.into_iter().map(|d| d.0).collect();
            self.keep_tries(&mut t, &keys, here.as_ref());
        }
    }

    /// Whose name and PIN these are. It takes as long and says the same when there is nobody of that name.
    pub(crate) fn who_is(&self, place: &str, login: &str, pin: &str) -> Entry {
        let key = login_key(login);
        let mut ways = doors(place, &key);
        // where they are known, wrong tries elsewhere don't keep them out: those at such stations count together instead
        if lock(&self.tries).known.get(&ways[0].0).is_some_and(|w| now_ms().saturating_sub(*w) < KNOWN_MS) {
            ways[1] = (format!("{}+", ways[1].0), NAME_KNOWN);
        }
        if let Err(s) = self.try_door(ways.clone()) {
            return Entry::Said(s);
        }
        let found = { lock(&self.held).all.values().find(|p| !p.login.is_empty() && !p.pin.is_empty() && login_key(&p.login) == key).map(|p| (p.id.clone(), p.pin.clone(), p.closed_off)) };
        let right = {
            let _one = lock(&self.hashing);
            // made whoever it is that comes first
            let nobody = self.nobody.get_or_init(|| hash("nobody").unwrap_or_default());
            is_hash_of(pin, found.as_ref().map_or(nobody, |f| &f.1))
        };
        match found.filter(|f| right && !f.2) {
            Some((id, ..)) => {
                self.was_right(ways, &key);
                Entry::Purse(id)
            }
            None => Entry::Said(Said::Wrong),
        }
    }

    /// The code that this is. `of`: whoever is logged in.
    fn which_code(&self, place: &str, text: &str) -> Result<Purse, Said> {
        let key = code_key(text);
        self.try_door(code_doors(place))?;
        let now = self.now();
        let found = lock(&self.held).all.values().find(|p| !p.closed_off && !p.expired(now) && p.code.as_ref().is_some_and(|c| !c.text.is_empty() && code_key(&c.text) == key)).cloned();
        let p = found.ok_or(Said::Wrong)?;
        self.was_right(code_doors(place), "");
        Ok(p)
    }

    /// The code that somebody types who comes back to what they left.
    pub(crate) fn code_id(&self, place: &str, text: &str) -> Result<String, Said> {
        self.which_code(place, text).map(|p| p.id)
    }

    /// Whether what this visitor plays on is their part of this code for many.
    pub(crate) fn is_from(&self, id: &str, code: &str) -> bool {
        lock(&self.held).all.get(id).is_some_and(|p| !p.from.is_empty() && p.from == code)
    }

    /// Somebody without an account has a code: what they can play on.
    pub(crate) fn enter_code(&self, place: &str, text: &str) -> Entry {
        let p = match self.which_code(place, text) {
            Ok(p) => p,
            Err(s) => return Entry::Said(s),
        };
        let Some((code, gives)) = p.code.as_ref().and_then(|c| Some((c, c.gives?))) else { return Entry::Purse(p.id) };
        if code.needs_account {
            return Entry::Said(Said::NeedsAccount);
        }
        let mut h = lock(&self.held);
        let now = self.now();
        // counted first: a use may be lost when the power goes, and none is given twice
        let used = self.change(&mut h, &p.id, |p| {
            let c = p.code.as_mut().ok_or(No::Unknown)?;
            if c.most_uses != 0 && c.uses >= c.most_uses {
                return Err(No::BadCode);
            }
            c.uses += 1;
            Ok(())
        });
        match used {
            Ok(()) => {}
            Err(No::File(e)) => { crate::log(e); return Entry::Said(Said::Failed) }
            Err(_) => return Entry::Said(Said::Wrong),
        }
        let mut one = Purse { id: crate::hex(&crate::random::<16>()), made: now, code: Some(Code { expires: code.expires, ..Code::default() }), from: p.id.clone(), codes: vec![p.id.clone()], ..Purse::default() };
        one.put(&gives, 0, now);
        one.write_down(now, Changed::Added(gives), &code.text);
        let id = one.id.clone();
        match self.write(&mut h, one) {
            Ok(()) => Entry::Purse(id),
            Err(e) => { crate::log(e); Entry::Said(Said::Failed) }
        }
    }

    /// A visitor's part of a code for many that nobody played on: the code has this use again.
    pub(crate) fn unused(&self, id: &str) {
        let Some(from) = lock(&self.held).all.get(id).filter(|p| p.is_untouched()).map(|p| p.from.clone()) else { return };
        // gone first: a use may be lost when the power goes, and none is given twice
        if let Err(e) = self.remove(id) {
            return crate::log(e);
        }
        let r = self.change(&mut lock(&self.held), &from, |p| {
            p.code.iter_mut().for_each(|c| c.uses = c.uses.saturating_sub(1));
            Ok(())
        });
        if let Err(No::File(e)) = r {
            crate::log(e);
        }
    }

    /// Puts what a code has on an account, or on the code somebody plays on.
    pub(crate) fn redeem(&self, place: &str, text: &str, to: &str) -> Said {
        let p = match self.which_code(place, text) {
            Ok(p) => p,
            Err(s) => return s,
        };
        let now = self.now();
        let mut h = lock(&self.held);
        let Some(taker) = h.all.get(to) else { return Said::Failed };
        let (is_account, mark) = (taker.code.is_none(), p.id.clone());
        let gives = p.code.as_ref().and_then(|c| c.gives);
        if p.id == to {
            return Said::UsedBefore;
        }
        if gives.is_some() {
            if !is_account && p.code.as_ref().is_some_and(|c| c.needs_account) {
                return Said::NeedsAccount;
            }
            if taker.codes.contains(&mark) {
                return Said::UsedBefore;
            }
        }
        // on its way first, so that it is neither lost nor there twice, whenever the power goes
        let moved = self.change(&mut h, &p.id, |p| {
            let m = match gives {
                Some(g) => {
                    let c = p.code.as_mut().ok_or(No::Unknown)?;
                    if c.most_uses != 0 && c.uses >= c.most_uses {
                        return Err(No::BadCode);
                    }
                    c.uses += 1;
                    let mut t = Purse::default();
                    t.put(&g, 0, now);
                    Moving { to: to.into(), mark, lots: t.lots, passes: t.passes, unlimited: t.unlimited }
                }
                None => {
                    if !p.open.is_empty() {
                        return Err(No::CodeTaken);
                    }
                    if !p.has_some(now) {
                        return Err(No::BadAmount);
                    }
                    Moving { to: to.into(), mark: crate::hex(&crate::random::<16>()), lots: std::mem::take(&mut p.lots), passes: std::mem::take(&mut p.passes), unlimited: std::mem::take(&mut p.unlimited) }
                }
            };
            p.moving.push(m.clone());
            Ok(m)
        });
        let m = match moved {
            Ok(m) => m,
            Err(No::CodeTaken) => return Said::Busy,
            Err(No::BadAmount) => return Said::NoCredit,
            Err(No::File(e)) => { crate::log(e); return Said::Failed }
            Err(_) => return Said::Wrong,
        };
        let secs = m.lots.iter().map(|l| l.ms).sum::<u64>() / 1000;
        match self.move_on(&mut h, &p.id) {
            Ok(()) => Said::Added { secs },
            Err(e) => { crate::log(e); Said::Failed }
        }
    }

    /// Puts everything where it was going to from this code.
    fn move_on(&self, h: &mut Held, from: &str) -> Result<(), String> {
        let Some(p) = h.all.get(from).cloned() else { return Ok(()) };
        let (months, now) = (h.settings.months, self.now());
        let by = p.code.as_ref().map(|c| c.text.clone()).unwrap_or_default();
        for m in p.moving.clone() {
            // one whose file can't be read now may be read again: it waits for that
            if h.damaged.contains(&m.to) {
                continue;
            }
            let there = h.all.get(&m.to).cloned();
            // one that is deleted meanwhile takes it along
            if let Some(mut t) = there.filter(|t| !t.codes.contains(&m.mark)) {
                let expires = if t.code.is_some() { 0 } else { expiry(now, months, self.offset.load(Ordering::SeqCst)) };
                for l in &m.lots {
                    t.put(&Gift::Credit { secs: 0 }, expires, now);
                    t.lots.iter_mut().filter(|x| x.expires == expires).take(1).for_each(|x| x.ms += l.ms);
                    t.write_down(now, Changed::Added(Gift::Credit { secs: l.ms / 1000 }), &by);
                }
                for x in &m.passes {
                    t.passes.push(Pass { since: now, ..x.clone() });
                    t.write_down(now, Changed::Added(Gift::Pass { secs: x.secs }), &by);
                }
                if m.unlimited {
                    t.put(&Gift::Unlimited, 0, now);
                    t.write_down(now, Changed::Added(Gift::Unlimited), &by);
                }
                t.codes.push(m.mark.clone());
                self.write(h, t)?;
            }
            let mut p = h.all.get(from).cloned().ok_or("it is gone")?;
            p.moving.retain(|x| *x != m);
            self.write(h, p)?;
        }
        Ok(())
    }
    fn finish_moving(&self) {
        let mut h = lock(&self.held);
        let ids: Vec<String> = h.all.values().filter(|p| !p.moving.is_empty()).map(|p| p.id.clone()).collect();
        for id in ids {
            self.move_on(&mut h, &id).unwrap_or_else(crate::log);
        }
    }

    // ------------------------------------------------------------------------------------------------------------ sessions

    /// Opens a session at a station: it is written down before the station hears of it. The lease has room only once the other
    /// sessions of the account have given up some: [`Accounts::first_lease`].
    pub(crate) fn begin(&self, id: &str, key: &Public, station: &str) -> Result<String, Said> {
        let mut h = lock(&self.held);
        let now = self.now();
        let r = self.change(&mut h, id, |p| {
            // one that was never heard of at this station is over
            while let Some(i) = p.open.iter().position(|o| o.key == *key) {
                p.close(i, false);
            }
            if p.closed_off || p.expired(now) || !p.has_some(now) {
                return Err(No::BadAmount);
            }
            if !p.open.is_empty() && !p.many {
                return Err(No::LoginTaken);
            }
            let session = crate::hex(&crate::random::<16>());
            p.open.push(Open { session: session.clone(), key: *key, station: station.into(), since: now, used_ms: 0, n: 0, limit_ms: 0, held_ms: 0, most_ms: 0, has: 0, paused: false, heard_at: now, passed_ms: 0, opens: false, told: Lease::default(), missing: None, pass_off: false });
            Ok(session)
        });
        r.map_err(|e| match e {
            No::BadAmount => Said::NoCredit,
            No::LoginTaken => Said::IsAt { station: h.all.get(id).and_then(|p| p.open.first()).map(|o| o.station.clone()).unwrap_or_default() },
            No::File(e) => { crate::log(e); Said::Failed }
            _ => Said::Failed,
        })
    }
    /// What the session begins with; None while others still hold all there is.
    pub(crate) fn first_lease(&self, id: &str, session: &str) -> Result<Option<Lease>, String> {
        let mut h = lock(&self.held);
        let (now, rules) = (self.now(), h.settings.clone());
        let mut p = h.all.get(id).cloned().ok_or("it is gone")?;
        let i = p.open.iter().position(|o| o.session == session).ok_or("it is over")?;
        p.run_passes(now, true);
        let free = p.credit_ms(now).saturating_sub(p.held_by_others(i));
        let share = p.credit_ms(now) / p.open.len() as u64;
        if !p.unlimited && p.pass_left(now) == 0 && free < share.saturating_sub(5000).max(1) {
            return Ok(None);
        }
        p.lease(i, &rules, now);
        let l = p.open[i].told.clone();
        self.write(&mut h, p)?;
        Ok(Some(l))
    }
    /// It didn't begin, or the desk gives it up: what is still heard of it counts all the same.
    pub fn give_up(&self, id: &str, session: &str) {
        let mut h = lock(&self.held);
        let r = self.change(&mut h, id, |p| {
            let Some(i) = p.open.iter().position(|o| o.session == session) else { return Err(No::Unknown) };
            let o = p.close(i, false);
            if o.has == 0 && p.open.is_empty() {
                // nobody has played on it: a pass that began with this session hasn't
                p.passes.iter_mut().filter(|x| x.ends != 0 && x.ends >= o.since + x.secs).for_each(|x| (x.ends, x.other) = (0, 0));
            }
            Ok(())
        });
        drop(h);
        if let Err(No::File(e)) = r {
            crate::log(e);
        }
        self.unused(id);
    }
    /// The account or code of a session at a station.
    pub fn at(&self, key: &Public, session: &str) -> Option<String> {
        let h = lock(&self.held);
        h.with_open.iter().filter_map(|id| h.all.get(id)).find(|p| p.open.iter().any(|o| o.key == *key && o.session == session)).map(|p| p.id.clone())
    }

    /// What a station says of its sessions. Those that go on there on an account of this desk, which knows nothing of them: as
    /// after its files were put back to what they were before.
    pub(crate) fn heard(&self, key: &Public, station: &str, a: &AccountsStatus, starting: bool) -> Vec<String> {
        let mut unknown = vec![];
        let mut h = lock(&self.held);
        let now = self.now();
        let said: Vec<(&Using, bool)> = a.over.iter().map(|u| (u, true)).chain(a.using.iter().map(|u| (u, false))).collect();
        for (u, over) in &said {
            if !*over && !starting && h.is_gone.contains(&u.purse) {
                unknown.push(u.session.clone());
            }
            let Some(p) = h.all.get_mut(&u.purse) else { continue };
            let (mut now_write, mut opened) = (false, false);
            let i = match p.open.iter().position(|o| o.session == u.session && o.key == *key) {
                Some(i) => i,
                None => {
                    // only what this desk began at this station, and gave up before the station said that it is over
                    let Some(b) = p.over.iter().position(|o| o.session == u.session && o.key == *key && !o.done) else {
                        if !*over && !starting {
                            unknown.push(u.session.clone());
                        }
                        continue;
                    };
                    if *over && p.over[b].used_ms >= u.used_ms.min(p.over[b].most_ms) {
                        continue;
                    }
                    let o = p.over.remove(b);
                    now_write = true;
                    let limit = u.limit_ms.min(o.most_ms);
                    p.open.push(Open { session: o.session, key: *key, station: station.into(), since: o.since, used_ms: o.used_ms, n: o.n, limit_ms: limit, held_ms: limit, most_ms: o.most_ms, has: u.n.min(o.n), paused: false, heard_at: now, passed_ms: u.passed_ms, opens: false, told: Lease::default(), missing: None, pass_off: false });
                    opened = true;
                    p.open.len() - 1
                }
            };
            let since = p.open[i].since;
            let more = u.used_ms.min(p.open[i].most_ms).saturating_sub(p.open[i].used_ms);
            if more > 0 {
                p.take_off(more, since);
            }
            // what ran under passes there since it was heard last, and isn't in the one that this desk knew of
            let (heard_at, end) = (p.open[i].heard_at, now.saturating_sub(if *over { u.ago_secs } else { 0 }));
            let known = p.last_end(now).min(end).saturating_sub(heard_at);
            let on = (u.passed_ms.saturating_sub(p.open[i].passed_ms) / 1000).min(end.saturating_sub(heard_at)).saturating_sub(known);
            if on > PASS_SLACK && !p.unlimited && p.played_on(on, end, now) {
                now_write = true;
            }
            // what the station has, by the desk's clock
            let pass = p.pass_left(now) * 1000;
            let waiting: u64 = p.passes_waiting().map(|x| x.secs * 1000).sum();
            let o = &mut p.open[i];
            (o.heard_at, o.passed_ms) = (now, o.passed_ms.max(u.passed_ms));
            o.used_ms += more;
            o.missing = None;
            now_write |= o.paused != u.paused;
            o.paused = u.paused;
            if u.n >= o.n {
                o.has = o.n;
                o.held_ms = o.limit_ms;
                // one that hasn't begun waits here, while the station's clock goes on: that needn't be exact
                let want = pass + waiting;
                o.pass_off = !p.unlimited && if pass > 0 || waiting == 0 { u.pass_ms.abs_diff(want) > PASS_OFF_MS } else { u.pass_ms < want / 2 || u.pass_ms > want + PASS_OFF_MS };
                o.opens &= !o.told.opens;
            }
            if *over {
                let o = p.close(i, true);
                p.write_down(now, Changed::Used { station: o.station, ms: o.used_ms }, "");
                now_write = true;
            }
            let id = u.purse.clone();
            if opened {
                h.with_open.insert(id.clone());
            }
            if more > 0 || now_write {
                self.changed();
                h.dirty.insert(id.clone());
            }
            if now_write || h.dirty.contains(&id) && h.written.get(&id).is_none_or(|t| t.elapsed() > WRITE_EVERY) {
                self.write_this(&mut h, &id).unwrap_or_else(crate::log);
            }
        }
        // sessions that this station should have and knows nothing of
        let Held { all, with_open, .. } = &mut *h;
        with_open.retain(|id| all.get(id).is_some_and(|p| !p.open.is_empty()));
        let mut lost: Vec<(String, String)> = vec![];
        for id in with_open.iter() {
            let Some(p) = all.get_mut(id) else { continue };
            for o in p.open.iter_mut().filter(|o| o.key == *key && !said.iter().any(|(u, _)| u.session == o.session)) {
                let since = *o.missing.get_or_insert_with(Instant::now);
                if since.elapsed() > MISSING && !starting {
                    lost.push((p.id.clone(), o.session.clone()));
                }
            }
        }
        drop(h);
        for (id, session) in lost {
            self.give_up(&id, &session);
        }
        unknown
    }

    /// Of the sessions that a station says are over, those that are counted and on the disk.
    /// One that never began here is nothing to say again either.
    pub(crate) fn counted(&self, key: &Public, over: &[Using]) -> Vec<String> {
        let h = lock(&self.held);
        over.iter().filter(|u| match h.all.get(&u.purse) {
            Some(p) => !h.dirty.contains(&u.purse) && match p.over.iter().find(|o| o.session == u.session && o.key == *key) {
                Some(o) => o.used_ms >= u.used_ms.min(o.most_ms),
                None => !p.open.iter().any(|o| o.session == u.session && o.key == *key),
            },
            None => h.is_gone.contains(&u.purse),
        }).map(|u| u.session.clone()).collect()
    }

    /// What the session at a station is to be told now.
    pub(crate) fn news_for(&self, key: &Public, using: &Using) -> Option<(String, Lease)> {
        let mut h = lock(&self.held);
        let (now, rules) = (self.now(), h.settings.clone());
        let p = h.all.get_mut(&using.purse)?;
        let i = p.open.iter().position(|o| o.key == *key && o.session == using.session)?;
        // only what can change, for when it can't be written
        let was = (p.lots.clone(), p.passes.clone(), p.open.clone());
        let passes = p.run_passes(now, using.runs);
        if p.lease(i, &rules, now) || passes {
            // the station never goes by one that isn't on the disk
            if let Err(e) = self.write_this(&mut h, &using.purse) {
                crate::log(e);
                if let Some(p) = h.all.get_mut(&using.purse) {
                    (p.lots, p.passes, p.open) = was;
                }
                return None;
            }
        }
        let o = &h.all.get(&using.purse)?.open[i];
        (using.n < o.n).then(|| (o.session.clone(), o.told.clone()))
    }

    /// What was used and isn't on the disk yet: before the program ends.
    pub fn flush(&self) {
        let mut h = lock(&self.held);
        for id in h.dirty.clone() {
            self.write_this(&mut h, &id).unwrap_or_else(crate::log);
        }
    }

    /// Calls `f` while nothing here changes, with all of it on the disk.
    pub(crate) fn still<R>(&self, f: impl FnOnce() -> R) -> R {
        let mut h = lock(&self.held);
        for id in h.dirty.clone() {
            self.write_this(&mut h, &id).unwrap_or_else(crate::log);
        }
        f()
    }

    /// Gives a customer's account what it had in a copy of its file, made earlier: what somebody logs in with (`login`), and what
    /// was on it (`credit`) in the place of what is on it now. Payments counted since stay counted. False: somebody else logs in
    /// with that name now, so that was left as it is.
    pub fn bring_back(&self, old: &[u8], id: &str, login: bool, credit: bool) -> Result<bool, No> {
        let old: Purse = serde_json::from_slice(old).map_err(|e| No::File(e.to_string()))?;
        if !crate::cupboard::is_id(id) || old.code.is_some() {
            return Err(No::Unknown);
        }
        let now = self.now();
        let mut h = lock(&self.held);
        if h.damaged.contains(id) {
            return Err(No::File(format!("{} can't be read", self.file(id).display())));
        }
        let key = login_key(&old.login);
        let free = old.login.is_empty() || !h.all.values().any(|p| p.id != id && !p.login.is_empty() && login_key(&p.login) == key);
        let mut p = h.all.get(id).cloned().unwrap_or_else(|| Purse {
            id: id.into(), made: old.made, references: old.references.clone(), referenced: old.referenced.clone(), codes: old.codes.clone(),
            changes: old.changes.clone(), ..Purse::default()
        });
        if login {
            if free {
                (p.login, p.pin) = (old.login.clone(), old.pin.clone());
            }
            (p.many, p.closed_off) = (old.many, old.closed_off);
        }
        if credit {
            // what a session uses is taken off what is there
            if !p.open.is_empty() {
                return Err(No::File("somebody plays on it".into()));
            }
            let gifts = |p: &Purse| {
                let credit = Some(Gift::Credit { secs: p.credit_ms(now) / 1000 }).filter(Gift::is_right);
                let passes = p.passes.iter().filter(|x| x.ends == 0 || x.end(now) > now).map(|x| Gift::Pass { secs: x.secs });
                credit.into_iter().chain(passes).chain(p.unlimited.then_some(Gift::Unlimited)).collect::<Vec<_>>()
            };
            let (had, has) = (gifts(&p), gifts(&old));
            (p.lots, p.passes, p.unlimited) = (old.lots, old.passes, old.unlimited);
            if had != has {
                had.into_iter().for_each(|g| p.write_down(now, Changed::Taken(g), ""));
                has.into_iter().for_each(|g| p.write_down(now, Changed::Added(g), ""));
            }
        }
        self.write(&mut h, p).map_err(No::File)?;
        Ok(free || !login)
    }

    pub(crate) fn tidy_now_and_then(&self) {
        self.look_at_clock();
        let mut t = lock(&self.tidied);
        if t.is_none_or(|t| t.elapsed() > Duration::from_secs(3600)) {
            *t = Some(Instant::now());
            drop(t);
            self.tidy();
        }
    }
    /// Clears away what single visitors got from codes once that is used up, and codes long expired.
    pub(crate) fn tidy(&self) {
        let now = self.now();
        let old: Vec<String> = lock(&self.held).all.values().filter(|p| {
            let Some(c) = &p.code else { return false };
            let idle = p.open.is_empty() && p.moving.is_empty();
            // nobody can come back to one without a text
            idle && (c.text.is_empty() && p.made + 86_400 < now || c.expires != 0 && c.expires + 366 * 86_400 < now)
        }).map(|p| p.id.clone()).collect();
        for id in old {
            self.remove(&id).unwrap_or_else(crate::log);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{Clock, ManualClock};
    use crate::keeper::{Effect, Keeper};
    use std::sync::atomic::AtomicU32;

    const DAY: u64 = 86_400;

    struct Desk {
        dir: PathBuf,
        now: Arc<AtomicU64>,
        a: Accounts,
    }
    fn open(dir: &std::path::Path, now: &Arc<AtomicU64>) -> Accounts {
        let n = now.clone();
        Accounts::with(dir.into(), Arc::new(move || n.load(Ordering::SeqCst))).unwrap()
    }
    impl Desk {
        fn new() -> Desk {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!("pogue-arcade-accounts-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
            let _ = std::fs::remove_dir_all(&dir);
            let now = Arc::new(AtomicU64::new(1_800_000_000));
            Desk { a: open(&dir, &now), dir, now }
        }
        /// The power goes: only what is on the disk is left.
        fn crash(&mut self) {
            self.a = open(&self.dir, &self.now);
        }
        fn on(&self, secs: u64) {
            self.now.fetch_add(secs, Ordering::SeqCst);
        }
        fn credit(&self, id: &str) -> u64 {
            self.a.get(id).unwrap().credit_ms(self.a.now()) / 1000
        }
    }
    impl Drop for Desk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    fn hours(n: u64) -> Gift {
        Gift::Credit { secs: n * 3600 }
    }
    const KIM: &str = "00000000000000000000000000000001";
    const BO: &str = "00000000000000000000000000000002";

    #[test]
    fn months_go_by() {
        // 31 January 2026, one month on: the last of February
        let jan = 1_769_817_600;
        assert_eq!(months_later(jan, 1), jan + 28 * DAY);
        assert_eq!(months_later(jan + 5, 12), jan + 365 * DAY + 5);
        // from the last day of a leap year's February
        assert_eq!(months_later(1_835_395_200, 12), 1_835_395_200 + 365 * DAY);
        for d in 0..3000 {
            let t = 1_700_000_000 + d * DAY;
            assert_eq!(months_later(t, 0), t);
            assert_eq!(months_later(months_later(t, 24), 12) / DAY, months_later(t, 36) / DAY);
        }
    }

    #[test]
    fn a_payment_counts_once() {
        let mut d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.account(BO).unwrap();
        assert_eq!(d.a.add(KIM, &hours(1), "shop", Some("42")), Ok(true));
        assert_eq!(d.a.add(KIM, &hours(1), "shop", Some("42")), Ok(false));
        d.crash();
        assert_eq!(d.a.add(KIM, &hours(1), "shop", Some("42")), Ok(false));
        assert_eq!(d.a.add(KIM, &hours(2), "shop", Some("42")), Err(No::OtherPayment));
        assert_eq!(d.a.add(BO, &hours(1), "shop", Some("42")), Err(No::OtherPayment));
        // another system's
        assert_eq!(d.a.add(KIM, &hours(1), "till", Some("42")), Ok(true));
        assert_eq!(d.a.add(KIM, &Gift::Credit { secs: 0 }, "", None), Err(No::BadAmount));
        assert_eq!(d.a.add(KIM, &Gift::Credit { secs: u64::MAX }, "", None), Err(No::BadAmount));
        assert_eq!(d.credit(KIM), 7200);
        d.a.take(KIM, &Gift::Credit { secs: 600 }).unwrap();
        assert_eq!(d.credit(KIM), 6600);
    }

    #[test]
    fn credit_expires_and_the_oldest_goes_first() {
        let d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.add(KIM, &hours(5), "", None).unwrap();
        d.a.set(Settings { months: 1, ..d.a.settings() }).unwrap();
        d.a.add(KIM, &hours(2), "", None).unwrap();
        let mut p = d.a.get(KIM).unwrap();
        p.take_off(3_600_000, d.a.now());
        assert_eq!((p.lots[0].ms, p.lots[1].ms), (3_600_000, 5 * 3_600_000));
        d.on(40 * DAY);
        assert_eq!(d.credit(KIM), 5 * 3600);
        // the clock was wrong
        d.now.fetch_sub(30 * DAY, Ordering::SeqCst);
        assert_eq!(d.credit(KIM), 7 * 3600);
    }

    #[test]
    fn who_logs_in() {
        let d = Desk::new();
        d.a.set_login(KIM, Some("Kim@example.com"), Some("4711")).unwrap();
        assert_eq!(d.a.set_login(BO, Some("kim@EXAMPLE.com"), Some("4711")), Err(No::LoginTaken));
        assert_eq!(d.a.set_login(BO, Some("b"), None), Err(No::BadLogin));
        assert_eq!(d.a.set_login(BO, None, Some("12a4")), Err(No::BadPin));
        d.a.set_login(BO, Some("bo"), None).unwrap_err();
        d.a.set_login(BO, Some("bobo"), None).unwrap();
        assert_eq!(d.a.who_is("s1", " kim@example.com", "4711"), Entry::Purse(KIM.into()));
        // the same words for all that isn't right
        for (who, pin) in [("kim@example.com", "1234"), ("nobody", "4711"), ("bobo", ""), ("bobo", "4711")] {
            assert_eq!(d.a.who_is("s1", who, pin), Entry::Said(Said::Wrong));
        }
        let all: String = std::fs::read_dir(&d.dir).unwrap().flatten().map(|f| std::fs::read_to_string(f.path()).unwrap()).collect();
        assert!(!all.contains("4711") && !all.contains("nobody"));
        for _ in 0..3 {
            d.a.who_is("s1", "kim@example.com", "1234");
        }
        // not even the right one now, here; elsewhere it is
        assert!(matches!(d.a.who_is("s1", "kim@example.com", "4711"), Entry::Said(Said::Wait { .. })));
        assert_eq!(d.a.who_is("s2", "kim@example.com", "4711"), Entry::Purse(KIM.into()));
        d.a.set_closed(KIM, true).unwrap();
        assert_eq!(d.a.who_is("s3", "kim@example.com", "4711"), Entry::Said(Said::Wrong));
    }

    #[test]
    fn tries_are_limited_whoever_is_tried() {
        let mut d = Desk::new();
        d.a.set_login(KIM, Some("kim"), Some("4711")).unwrap();
        // one after another at many stations
        let n = (0..50).filter(|i| d.a.who_is(&format!("s{i}"), "kim", "0000") == Entry::Said(Said::Wrong)).count();
        assert_eq!(n, 10);
        d.crash();
        assert!(matches!(d.a.who_is("x", "kim", "4711"), Entry::Said(Said::Wait { .. })));
        // one with nobody's name is no different
        let n = (0..50).filter(|i| d.a.who_is(&format!("t{i}"), "ann", "0000") == Entry::Said(Said::Wrong)).count();
        assert_eq!(n, 10);
        // many names at one
        let n = (0..50).filter(|i| d.a.who_is("one", &format!("name{i}"), "0000") == Entry::Said(Said::Wrong)).count();
        assert_eq!(n, 15);
        // the desk gives a new one, and it can be used
        d.a.set_login(KIM, None, Some("0815")).unwrap();
        assert_eq!(d.a.who_is("x", "kim", "0815"), Entry::Purse(KIM.into()));
        // a right code between wrong ones doesn't help
        let c = d.a.make_code(Code { text: "GOOD-CODE".into(), ..Code::default() }, &[hours(1)]).unwrap();
        let mut wrong = 0;
        for i in 0..60 {
            wrong += u32::from(d.a.enter_code("here", &format!("WRONG{i}")) == Entry::Said(Said::Wrong));
            let r = d.a.enter_code("here", "good code");
            assert!(r == Entry::Purse(c.clone()) || matches!(r, Entry::Said(Said::Wait { .. })));
        }
        assert_eq!(wrong, 10);
    }

    #[test]
    fn codes() {
        let mut d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.account(BO).unwrap();
        let text = new_code();
        assert_eq!((text.len(), code_key(&text).len()), (11, 10));
        let one = d.a.make_code(Code { text: text.clone(), ..Code::default() }, &[hours(1), Gift::Pass { secs: 3600 }]).unwrap();
        assert_eq!(d.a.make_code(Code { text: text.to_lowercase(), ..Code::default() }, &[hours(1)]), Err(No::CodeTaken));
        assert_eq!(d.a.make_code(Code { text: "A1".into(), ..Code::default() }, &[hours(1)]), Err(No::BadCode));
        assert_eq!(d.a.enter_code("s", &text.to_lowercase()), Entry::Purse(one.clone()));
        // put on an account, it is used up
        assert_eq!(d.a.redeem("s", &text, KIM), Said::Added { secs: 3600 });
        assert_eq!(d.a.redeem("s", &text, BO), Said::NoCredit);
        assert_eq!((d.credit(KIM), d.credit(&one), d.a.get(KIM).unwrap().passes.len()), (3600, 0, 1));
        // and can be given something again
        d.a.add(&one, &hours(1), "", None).unwrap();
        assert_eq!(d.a.redeem("s", &text, KIM), Said::Added { secs: 3600 });
        assert_eq!(d.credit(KIM), 7200);

        let many = Code { text: "FREE1HR".into(), gives: Some(hours(1)), expires: d.a.now() + DAY, most_uses: 3, needs_account: true, uses: 9 };
        let id = d.a.make_code(many.clone(), &[]).unwrap();
        assert_eq!(d.a.enter_code("s", "free1hr"), Entry::Said(Said::NeedsAccount));
        assert_eq!(d.a.redeem("s", "free1hr", KIM), Said::Added { secs: 3600 });
        assert_eq!(d.a.redeem("s", "free1hr", KIM), Said::UsedBefore);
        d.crash();
        assert_eq!(d.a.redeem("s", "FREE 1HR", KIM), Said::UsedBefore);
        assert_eq!(d.a.redeem("s", "free1hr", BO), Said::Added { secs: 3600 });
        assert_eq!(d.a.get(&id).unwrap().code.unwrap().uses, 2);
        d.on(2 * DAY);
        assert_eq!(d.a.redeem("s", "free1hr", BO), Said::Wrong);

        // for everybody: each has their own, up to so many
        d.a.make_code(Code { text: "OPENDAY".into(), needs_account: false, expires: 0, most_uses: 2, ..many }, &[]).unwrap();
        let (a, b) = (d.a.enter_code("s", "openday"), d.a.enter_code("s", "openday"));
        let (Entry::Purse(a), Entry::Purse(b)) = (a, b) else { panic!("no code") };
        // whoever comes back with it is known by it
        assert_eq!(Ok(d.a.get(&a).unwrap().from), d.a.code_id("s", "openday"));
        assert!(!format!("{:?}", d.a.codes()).contains("OPENDAY"));
        assert!(a != b && d.credit(&a) == 3600 && d.credit(&b) == 3600);
        // nor does one of them get it once more on top
        assert_eq!(d.a.redeem("s", "openday", &a), Said::UsedBefore);
        assert!(d.a.is_from(&a, &d.a.code_id("s", "openday").unwrap()) && !d.a.is_from(KIM, &id));
        assert_eq!(d.a.enter_code("s", "openday"), Entry::Said(Said::Wrong));
        assert_eq!(d.a.codes().len(), 3);
        d.on(2 * DAY);
        d.a.tidy();
        assert!(d.a.get(&a).is_none());
    }

    #[test]
    fn what_a_code_gives_arrives_once_whenever_the_power_goes() {
        for many in [false, true] {
            let mut d = Desk::new();
            d.a.account(KIM).unwrap();
            let c = Code { text: "SOMECODE".into(), gives: many.then_some(hours(1)), ..Code::default() };
            let own = [hours(1)];
            d.a.make_code(c, if many { &[] } else { &own }).unwrap();
            // the account can't be written: as when the power goes between the two
            let stuck = d.dir.join(format!("{KIM}.new"));
            std::fs::create_dir(&stuck).unwrap();
            assert_eq!(d.a.redeem("s", "somecode", KIM), Said::Failed);
            assert_eq!(d.credit(KIM), 0);
            std::fs::remove_dir(&stuck).unwrap();
            d.crash();
            assert_eq!(d.credit(KIM), 3600);
            d.crash();
            assert_eq!(d.credit(KIM), 3600);
            assert!(matches!(d.a.redeem("s", "somecode", KIM), Said::NoCredit | Said::UsedBefore));
            // it got there, and the code doesn't know it
            let code = d.a.codes()[0].id.clone();
            let mut p = d.a.get(&code).unwrap();
            let mark = d.a.get(KIM).unwrap().codes[0].clone();
            p.moving = vec![Moving { to: KIM.into(), mark, lots: vec![Lot { ms: 3_600_000, expires: 0 }], passes: vec![], unlimited: false }];
            store::write_json(&d.a.file(&code), &p).unwrap();
            d.crash();
            assert_eq!(d.credit(KIM), 3600);
            assert!(d.a.get(&code).unwrap().moving.is_empty());
        }
    }

    // -------------------------------------------------------------------------------------- the desk with real stations' clocks

    struct Place {
        key: Public,
        clock: ManualClock,
        k: Keeper,
        dir: PathBuf,
        boots: u32,
        /// What every session here has used, as the station knew it last.
        used: HashMap<String, u64>,
        n: u32,
    }
    impl Place {
        fn new(d: &Desk, i: u8) -> Place {
            let dir = d.dir.join(format!("station{i}"));
            store::folder(&dir).unwrap();
            let clock = ManualClock::new(1_000_000);
            let (mut k, _) = Keeper::open(dir.join("s"), &clock, false);
            k.customers = true;
            Place { key: [i; 32], clock, k, dir, boots: 0, used: HashMap::new(), n: 0 }
        }
        fn go(&mut self, what: Command) -> Option<Refusal> {
            self.n += 1;
            let now = self.clock.now();
            let by = self.k.status(now, "", "", None).now;
            self.k.command(&format!("{}-{}", self.boots, self.n), &Moment { ms: now + 5000, ..by }, None, &what, now).0
        }
        fn wait(&mut self, secs: u64) -> Vec<Effect> {
            let mut all = vec![];
            for _ in 0..secs {
                self.clock.forward(1);
                all.extend(self.k.tick(self.clock.now()));
            }
            self.look();
            all
        }
        fn look(&mut self) {
            let (u, over) = self.k.accounts(self.clock.now());
            for x in u.iter().chain(&over) {
                self.used.insert(x.session.clone(), x.used_ms);
            }
        }
        fn restart(&mut self) {
            self.boots += 1;
            self.clock.restart(&format!("boot{}", self.boots));
            self.k = Keeper::open(self.dir.join("s"), &self.clock, false).0;
            self.k.customers = true;
            self.look();
        }
        fn status(&self) -> AccountsStatus {
            let (using, over) = self.k.accounts(self.clock.now());
            AccountsStatus { version: 1, using, over, ..AccountsStatus::default() }
        }
        /// One time that the desk and the station speak. `lost`: what the desk says doesn't arrive.
        fn talk(&mut self, d: &Desk, lost: bool) {
            let s = self.status();
            d.a.heard(&self.key, "PC", &s, false);
            let lease = s.using.as_ref().and_then(|u| d.a.news_for(&self.key, u));
            let counted = d.a.counted(&self.key, &s.over);
            if !lost {
                let now = self.clock.now();
                if let Some((session, l)) = lease {
                    self.k.lease(&session, &l, now);
                }
                self.k.counted(&counted, now);
            }
            self.look();
        }
        fn log_in(&mut self, d: &Desk, id: &str) -> Result<String, Said> {
            let session = d.a.begin(id, &self.key, "PC")?;
            let Some(lease) = d.a.first_lease(id, &session).unwrap() else { return Err(Said::Elsewhere) };
            let r = self.go(Command::LogIn { session: session.clone(), customer: None, name: String::new(), fixed: false, lease });
            assert_eq!(r, None);
            Ok(session)
        }
        fn state(&self) -> State {
            self.k.state()
        }
    }

    #[test]
    fn a_visit_on_credit() {
        let mut d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.add(KIM, &hours(1), "", None).unwrap();
        let (mut p, mut q) = (Place::new(&d, 1), Place::new(&d, 2));
        p.log_in(&d, KIM).unwrap();
        p.wait(600);
        p.talk(&d, false);
        assert_eq!(d.credit(KIM), 3000);
        assert_eq!(q.log_in(&d, KIM), Err(Said::IsAt { station: "PC".into() }));
        // time is added at the desk while they play: the station has it at once
        d.a.add(KIM, &hours(1), "", None).unwrap();
        p.talk(&d, false);
        assert_eq!(p.k.status(p.clock.now(), "", "", None).left_secs, 6600);
        assert_eq!(p.go(Command::AddTime { secs: 60 }), Some(Refusal::Account));
        // the line is cut, the desk is started again, and they log off
        p.wait(600);
        d.crash();
        assert_eq!(p.go(Command::LogOff), None);
        assert_eq!(p.state(), State::Free);
        d.crash();
        p.talk(&d, true);
        p.talk(&d, false);
        p.talk(&d, false);
        assert!(p.status().over.is_empty());
        assert_eq!(d.credit(KIM), 6000);
        assert!(d.a.get(KIM).unwrap().changes.iter().any(|c| matches!(c.what, Changed::Used { ms: 1_200_000, .. })));
        q.log_in(&d, KIM).unwrap();
        // to the end: the desk isn't there, and the station stops where the credit does
        assert!(q.wait(6100).contains(&Effect::Lock(State::TimeUp)));
        q.talk(&d, false);
        assert_eq!(d.credit(KIM), 0);
        // from home, by a payment: it stays locked until they log in, and costs nothing
        d.a.add(KIM, &hours(1), "shop", Some("1")).unwrap();
        q.talk(&d, false);
        q.wait(60);
        q.talk(&d, false);
        assert_eq!((q.state(), d.credit(KIM)), (State::Locked, 3600));
        assert_eq!(q.go(Command::Unlock), None);
        // at the desk: it goes on by itself
        q.wait(3700);
        q.talk(&d, false);
        assert_eq!((q.state(), d.credit(KIM)), (State::TimeUp, 0));
        d.a.add(KIM, &hours(1), "", None).unwrap();
        q.talk(&d, false);
        assert_eq!(q.state(), State::Playing);
        // that was for this time alone
        q.talk(&d, false);
        assert!(!d.a.get(KIM).unwrap().open[0].opens);
        q.wait(3700);
        q.talk(&d, false);
        d.a.add(KIM, &hours(1), "shop", Some("2")).unwrap();
        q.talk(&d, false);
        assert_eq!(q.state(), State::Locked);
    }

    #[test]
    fn passes_wait_while_nobody_plays() {
        let hour = Gift::Pass { secs: 3600 };
        let waiting = |d: &Desk| d.a.get(KIM).unwrap().passes_waiting().count();
        // the power goes, and comes back after half a day
        let d = Desk::new();
        d.a.account(KIM).unwrap();
        (0..10).for_each(|_| { d.a.add(KIM, &hour, "", None).unwrap(); });
        let mut p = Place::new(&d, 1);
        p.log_in(&d, KIM).unwrap();
        p.wait(60);
        d.on(60);
        p.talk(&d, false);
        assert_eq!(waiting(&d), 9);
        d.on(12 * 3600);
        p.restart();
        for _ in 0..5 {
            p.talk(&d, false);
            p.wait(300);
            d.on(300);
        }
        assert_eq!((waiting(&d), p.state()), (9, State::Restarted));
        // they come back: the next one begins now
        assert_eq!(p.go(Command::Unlock), None);
        p.talk(&d, false);
        assert_eq!((waiting(&d), d.a.get(KIM).unwrap().pass_left(d.a.now())), (8, 3600));

        // at two stations, and one of them is off for days
        let d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.set_many(KIM, true).unwrap();
        (0..5).for_each(|_| { d.a.add(KIM, &Gift::Pass { secs: DAY }, "", None).unwrap(); });
        let (mut p, mut q) = (Place::new(&d, 1), Place::new(&d, 2));
        p.log_in(&d, KIM).unwrap();
        p.talk(&d, false);
        q.log_in(&d, KIM).unwrap();
        q.go(Command::LogOff);
        q.talk(&d, false);
        d.on(4 * DAY);
        q.log_in(&d, KIM).unwrap();
        q.talk(&d, false);
        assert_eq!(waiting(&d), 3);
        p.restart();
        p.talk(&d, false);
        assert_eq!(waiting(&d), 3);
    }

    #[test]
    fn passes_go_by_while_somebody_plays_and_the_desk_is_off() {
        for logs_off in [false, true] {
            let mut d = Desk::new();
            d.a.account(KIM).unwrap();
            d.a.add(KIM, &hours(9), "", None).unwrap();
            (0..5).for_each(|_| { d.a.add(KIM, &Gift::Pass { secs: 3600 }, "", None).unwrap(); });
            let mut p = Place::new(&d, 1);
            p.log_in(&d, KIM).unwrap();
            p.wait(600);
            d.on(600);
            p.talk(&d, false);
            // two hours and 40 minutes, with a break in between
            p.wait(5000);
            p.go(Command::Pause);
            p.wait(600);
            p.go(Command::Unlock);
            p.wait(3400);
            if logs_off {
                p.go(Command::LogOff);
            }
            d.on(9000);
            d.crash();
            p.talk(&d, false);
            p.talk(&d, false);
            let k = d.a.get(KIM).unwrap();
            assert_eq!((k.passes_waiting().count(), k.pass_left(d.a.now()), d.credit(KIM)), (2, 3 * 3600 - 9600, 9 * 3600), "{logs_off}");
            // heard again, it counts once
            p.talk(&d, false);
            assert_eq!(d.a.get(KIM).unwrap().passes_waiting().count(), 2);
        }
    }

    #[test]
    fn a_pass_and_a_clock_that_was_wrong() {
        let year = 365 * DAY;
        // ahead when it began, and put right
        let mut d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.add(KIM, &Gift::Pass { secs: DAY }, "", None).unwrap();
        d.on(year);
        let mut p = Place::new(&d, 1);
        p.log_in(&d, KIM).unwrap();
        p.go(Command::LogOff);
        p.talk(&d, false);
        d.now.fetch_sub(year, Ordering::SeqCst);
        d.a.mind_clock(60);
        d.crash();
        d.on(DAY / 2);
        assert_eq!(d.a.get(KIM).unwrap().pass_left(d.a.now()), DAY / 2);
        d.a.mind_clock(60);
        d.on(DAY / 2);
        assert_eq!(d.a.get(KIM).unwrap().pass_left(d.a.now()), 0);
        // behind for a while: what is left of it stays
        d.a.account(BO).unwrap();
        d.a.add(BO, &Gift::Pass { secs: 30 * DAY }, "", None).unwrap();
        p.log_in(&d, BO).unwrap();
        p.go(Command::LogOff);
        p.talk(&d, false);
        d.a.mind_clock(60);
        assert!(!d.a.is_behind());
        d.now.fetch_sub(20 * year, Ordering::SeqCst);
        d.crash();
        assert!(d.a.is_behind());
        d.a.mind_clock(60);
        assert!(d.a.is_behind() && d.a.get(BO).unwrap().pass_left(d.a.now()) == 30 * DAY);
        d.on(20 * year + DAY);
        d.a.mind_clock(60);
        assert_eq!((d.a.is_behind(), d.a.get(BO).unwrap().pass_left(d.a.now())), (false, 29 * DAY));
        // it was the time before that was wrong: that isn't said for ever
        d.now.fetch_sub(year, Ordering::SeqCst);
        d.a.mind_clock(CLOCK_SETTLED);
        assert!(d.a.is_behind());
        d.a.mind_clock(60);
        assert!(!d.a.is_behind());
        // without what was seen last, the accounts say it
        std::fs::remove_file(d.dir.join("clock")).unwrap();
        d.now.fetch_sub(20 * year, Ordering::SeqCst);
        d.crash();
        assert!(d.a.is_behind());
    }

    #[test]
    fn a_use_of_a_code_comes_back() {
        let mut d = Desk::new();
        let id = d.a.make_code(Code { text: "OPENDAY".into(), gives: Some(hours(1)), most_uses: 1, ..Code::default() }, &[]).unwrap();
        let enter = |d: &Desk| match d.a.enter_code("s", "openday") { Entry::Purse(p) => p, e => panic!("{e:?}") };
        let one = enter(&d);
        assert_eq!(d.a.enter_code("s", "openday"), Entry::Said(Said::Wrong));
        // the station couldn't be reached
        d.a.unused(&one);
        assert!(d.a.get(&one).is_none());
        d.crash();
        assert_eq!(d.a.get(&id).unwrap().code.unwrap().uses, 0);
        // it never heard of the session
        let two = enter(&d);
        let s = d.a.begin(&two, &[1; 32], "PC").unwrap();
        d.a.first_lease(&two, &s).unwrap().unwrap();
        d.a.give_up(&two, &s);
        assert_eq!(d.a.get(&id).unwrap().code.unwrap().uses, 0);
        // somebody played
        let three = enter(&d);
        let mut p = Place::new(&d, 1);
        p.log_in(&d, &three).unwrap();
        p.wait(5);
        p.go(Command::LogOff);
        p.talk(&d, false);
        d.a.unused(&three);
        assert_eq!((d.a.get(&id).unwrap().code.unwrap().uses, d.a.get(&three).is_some()), (1, true));
    }

    #[test]
    fn sessions_from_after_a_backup() {
        let mut d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.add(KIM, &hours(5), "", None).unwrap();
        let before = std::fs::read(d.a.file(KIM)).unwrap();
        let mut p = Place::new(&d, 1);
        let session = p.log_in(&d, KIM).unwrap();
        p.wait(600);
        assert!(d.a.heard(&p.key, "PC", &p.status(), false).is_empty());
        std::fs::write(d.a.file(KIM), before).unwrap();
        d.crash();
        // (not while one may be on its way)
        assert!(d.a.heard(&p.key, "PC", &p.status(), true).is_empty());
        assert_eq!(d.a.heard(&p.key, "PC", &p.status(), false), [session]);
        p.go(Command::LogOff);
        assert!(d.a.heard(&p.key, "PC", &p.status(), false).is_empty());
        p.talk(&d, false);
        assert!(p.status().over.is_empty());
        // another desk's
        let u = Using { purse: BO.into(), session: "0123456789abcdef0123456789abcdef".into(), ..Using::default() };
        assert!(d.a.heard(&p.key, "PC", &AccountsStatus { version: 1, using: Some(u), ..AccountsStatus::default() }, false).is_empty());
    }

    #[test]
    fn at_two_stations_it_is_used_twice_as_fast() {
        let d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.set_many(KIM, true).unwrap();
        d.a.add(KIM, &hours(2), "", None).unwrap();
        let (mut p, mut q) = (Place::new(&d, 1), Place::new(&d, 2));
        p.log_in(&d, KIM).unwrap();
        p.talk(&d, false);
        // the first has it all until it has given up half
        let session = d.a.begin(KIM, &q.key, "PC").unwrap();
        assert_eq!(d.a.first_lease(KIM, &session), Ok(None));
        p.talk(&d, false);
        assert_eq!(d.a.first_lease(KIM, &session), Ok(None));
        p.talk(&d, false);
        let lease = d.a.first_lease(KIM, &session).unwrap().unwrap();
        assert_eq!((lease.limit_ms, lease.shown.places), (3_600_000, 2));
        q.go(Command::LogIn { session, customer: None, name: String::new(), fixed: false, lease });
        for _ in 0..60 {
            p.wait(10);
            q.wait(10);
            p.talk(&d, false);
            q.talk(&d, false);
        }
        assert_eq!(d.credit(KIM), 7200 - 1200);
        // one logs off: the other has the rest
        q.go(Command::LogOff);
        q.talk(&d, false);
        p.talk(&d, false);
        assert_eq!(p.k.status(p.clock.now(), "", "", None).left_secs, 6000);
    }

    #[test]
    fn passes_go_first_and_run_by_the_calendar() {
        let mut d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.add(KIM, &hours(1), "", None).unwrap();
        d.a.add(KIM, &Gift::Pass { secs: 3600 }, "", None).unwrap();
        d.on(9 * DAY);
        let mut p = Place::new(&d, 1);
        p.log_in(&d, KIM).unwrap();
        for _ in 0..70 {
            p.wait(60);
            d.on(60);
            p.talk(&d, false);
        }
        assert_eq!(d.credit(KIM), 3000);
        // another one now begins now, not when they came
        d.a.add(KIM, &Gift::Pass { secs: 3600 }, "", None).unwrap();
        p.talk(&d, false);
        assert_eq!(d.a.get(KIM).unwrap().pass_left(d.a.now()), 3600);
        p.go(Command::LogOff);
        p.talk(&d, false);
        d.crash();
        d.on(1800);
        assert_eq!((d.credit(KIM), d.a.get(KIM).unwrap().pass_left(d.a.now())), (3000, 1800));
        // a clock that is put back a year makes it no longer than it is
        d.now.fetch_sub(365 * DAY, Ordering::SeqCst);
        assert_eq!(d.a.get(KIM).unwrap().pass_left(d.a.now()), 3600);
    }

    #[test]
    fn a_pass_doesnt_begin_with_a_session_that_didnt() {
        let d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.add(KIM, &Gift::Pass { secs: 3600 }, "", None).unwrap();
        let s = d.a.begin(KIM, &[1; 32], "PC").unwrap();
        d.a.first_lease(KIM, &s).unwrap().unwrap();
        assert_eq!(d.a.get(KIM).unwrap().pass_left(d.a.now()), 3600);
        d.a.give_up(KIM, &s);
        assert_eq!(d.a.get(KIM).unwrap().passes_waiting().count(), 1);
    }

    /// A station that says what isn't so: it can't take more than it was given, nor from anybody who isn't there.
    #[test]
    fn a_station_that_lies() {
        let mut d = Desk::new();
        for id in [KIM, BO] {
            d.a.account(id).unwrap();
            d.a.set_many(id, true).unwrap();
            d.a.add(id, &hours(10), "", None).unwrap();
        }
        let bad = [9; 32];
        let using = |purse: &str, session: &str, used_ms: u64| Using { purse: purse.into(), session: session.into(), used_ms, n: u64::MAX, limit_ms: u64::MAX / 4, ..Using::default() };
        let using_now = |u: Using| AccountsStatus { version: 1, using: Some(u), ..AccountsStatus::default() };
        let over = |u: Using| AccountsStatus { version: 1, over: vec![u], ..AccountsStatus::default() };
        // sessions that never were
        let made_up = using(BO, "0123456789abcdef0123456789abcdef", 36_000_000);
        d.a.heard(&bad, "PC", &using_now(made_up.clone()), false);
        d.a.heard(&bad, "PC", &over(made_up.clone()), false);
        assert_eq!((d.credit(BO), d.a.get(BO).unwrap().open.len()), (36_000, 0));
        assert_eq!(d.a.counted(&bad, std::slice::from_ref(&made_up)).len(), 1);
        // another station's
        let mut p = Place::new(&d, 1);
        let theirs = p.log_in(&d, BO).unwrap();
        d.a.heard(&bad, "PC", &over(using(BO, &theirs, 36_000_000)), false);
        assert_eq!((d.credit(BO), d.a.get(BO).unwrap().open.len()), (36_000, 1));
        // more than its part
        let (mut p, mut q) = (Place::new(&d, 2), Place::new(&d, 3));
        p.log_in(&d, KIM).unwrap();
        let session = d.a.begin(KIM, &q.key, "PC").unwrap();
        while d.a.first_lease(KIM, &session).unwrap().is_none() {
            p.talk(&d, false);
        }
        d.a.heard(&q.key, "PC", &using_now(using(KIM, &session, 36_000_000)), false);
        assert_eq!(d.credit(KIM), 18_000);
        let end = using(KIM, &session, 36_000_000);
        d.a.heard(&q.key, "PC", &over(end.clone()), false);
        d.a.add(KIM, &hours(5), "", None).unwrap();
        // what is over stays over, also after another start
        d.crash();
        d.a.heard(&q.key, "PC", &over(end.clone()), false);
        d.a.heard(&q.key, "PC", &using_now(end.clone()), false);
        assert_eq!(d.credit(KIM), 36_000);
        assert_eq!(d.a.counted(&q.key, &[end]).len(), 1);
        q.look();
    }

    #[test]
    fn passes_arent_used_by_what_was_no_pass() {
        let d = Desk::new();
        d.a.account(KIM).unwrap();
        d.a.set_many(KIM, true).unwrap();
        d.a.add(KIM, &Gift::Unlimited, "", None).unwrap();
        d.a.add(KIM, &Gift::Pass { secs: 3600 }, "", None).unwrap();
        let mut p = Place::new(&d, 1);
        p.log_in(&d, KIM).unwrap();
        p.wait(7200);
        d.on(7200);
        p.talk(&d, false);
        d.a.take(KIM, &Gift::Unlimited).unwrap();
        p.talk(&d, false);
        assert_eq!(d.a.get(KIM).unwrap().pass_left(d.a.now()), 3600);
        // at a station that has been off for days, and one that they come to now
        d.a.account(BO).unwrap();
        d.a.set_many(BO, true).unwrap();
        d.a.add(BO, &hours(1), "", None).unwrap();
        Place::new(&d, 2).log_in(&d, BO).unwrap();
        d.a.add(BO, &Gift::Pass { secs: DAY }, "", None).unwrap();
        d.on(2 * DAY);
        Place::new(&d, 3).log_in(&d, BO).unwrap();
        assert_eq!(d.a.get(BO).unwrap().pass_left(d.a.now()), DAY);
    }

    #[test]
    fn nobody_is_kept_out_by_others() {
        let mut d = Desk::new();
        d.a.set_login(KIM, Some("kim"), Some("4711")).unwrap();
        assert_eq!(d.a.who_is("s1", "kim", "4711"), Entry::Purse(KIM.into()));
        for i in 0..20 {
            d.a.who_is(&format!("t{i}"), "kim", "0000");
        }
        assert!(matches!(d.a.who_is("s2", "kim", "4711"), Entry::Said(Said::Wait { .. })));
        d.crash();
        // where they are known, only wrong tries there count
        assert_eq!(d.a.who_is("s1", "kim", "4711"), Entry::Purse(KIM.into()));
        let n = (0..20).filter(|_| d.a.who_is("s1", "kim", "0000") == Entry::Said(Said::Wrong)).count();
        assert_eq!(n, 4);
        // tried while the clock was a year ahead
        lock(&d.a.tries).all.values_mut().for_each(|t| (t.last, t.wrong) = (now_ms() + 366 * 86_400_000, 4));
        let Entry::Said(Said::Wait { secs }) = d.a.who_is("s1", "kim", "4711") else { panic!("no wait") };
        assert!(secs <= 30);
        assert!(lock(&d.a.tries).all.values().any(|t| t.last <= now_ms()));
    }

    #[test]
    fn guesses_of_a_name_are_few_wherever_they_are_made() {
        let mut d = Desk::new();
        d.a.set_login(KIM, Some("kim"), Some("4711")).unwrap();
        // a regular, known at many stations
        for i in 0..30 {
            assert_eq!(d.a.who_is(&format!("s{i}"), "kim", "4711"), Entry::Purse(KIM.into()));
        }
        let guess = |d: &Desk| (0..30).filter(|i| (0..6).any(|_| d.a.who_is(&format!("s{i}"), "kim", "0000") == Entry::Said(Said::Wrong))).count();
        let wrong = |d: &Desk| { let n: u32 = (0..30).map(|i| (0..6).filter(|_| d.a.who_is(&format!("s{i}"), "kim", "0000") == Entry::Said(Said::Wrong)).count() as u32).sum(); n };
        assert_eq!(wrong(&d), NAME_KNOWN.0);
        d.crash();
        assert_eq!(guess(&d), 0);
        // nor does it begin anew when they log in where nobody has guessed
        assert_eq!(d.a.who_is("new", "kim", "4711"), Entry::Purse(KIM.into()));
        assert_eq!(wrong(&d), 0);
        // and where they aren't known, it is as many as anywhere
        let n = (0..50).filter(|i| d.a.who_is(&format!("t{i}"), "kim", "0000") == Entry::Said(Said::Wrong)).count();
        assert_eq!(n as u32, NAME.0);
    }

    #[test]
    fn credit_expires_when_the_day_ends_at_the_desk() {
        let d = Desk::new();
        // 15 November 2023, 22:13:20 UTC
        let now = 1_700_086_400;
        assert_eq!(expiry(now, 0, 3600), 0);
        assert_eq!(expiry(now, 1, 0), 1_702_684_800);
        // eight hours behind, it is the afternoon of the same day; ten ahead, the next morning
        assert_eq!(expiry(now, 1, -8 * 3600), 1_702_684_800 + 8 * 3600);
        assert_eq!(expiry(now, 1, 10 * 3600), 1_702_684_800 + 14 * 3600);
        d.a.local(-8 * 3600);
        d.a.account(KIM).unwrap();
        d.a.set(Settings { months: 1, ..d.a.settings() }).unwrap();
        d.a.add(KIM, &hours(1), "", None).unwrap();
        assert_eq!(d.a.get(KIM).unwrap().lots[0].expires % DAY, 8 * 3600);
    }

    #[test]
    fn a_payment_of_long_ago_isnt_forgotten_for_new_ones() {
        let mut d = Desk::new();
        d.a.account(KIM).unwrap();
        let pay = |d: &Desk, n: usize| d.a.add(KIM, &Gift::Credit { secs: 1 }, "shop", Some(&format!("r{n}")));
        assert_eq!(pay(&d, 0), Ok(true));
        // written by what was before: without the times
        let mut p = d.a.get(KIM).unwrap();
        p.references.extend((1..MOST_REFERENCES).map(|n| format!("{}{:?}", paid("shop", &format!("r{n}")), Gift::Credit { secs: 1 })));
        p.referenced.clear();
        store::write_json(&d.a.file(KIM), &p).unwrap();
        d.crash();
        // those go first
        assert_eq!(pay(&d, MOST_REFERENCES), Ok(true));
        assert_eq!((pay(&d, 0), pay(&d, MOST_REFERENCES)), (Ok(true), Ok(false)));
        let mut p = d.a.get(KIM).unwrap();
        assert_eq!((p.references.len(), p.referenced.len()), (MOST_REFERENCES, 2));
        // none that has its time does, however many come
        p.referenced = vec![d.a.now(); MOST_REFERENCES];
        store::write_json(&d.a.file(KIM), &p).unwrap();
        d.crash();
        assert_eq!((pay(&d, MOST_REFERENCES + 1), pay(&d, MOST_REFERENCES + 2)), (Ok(true), Ok(true)));
        assert_eq!((pay(&d, 2), d.a.get(KIM).unwrap().references.len()), (Ok(false), MOST_REFERENCES + 2));
        // until they are from long ago
        d.on(REFERENCE_KEPT + DAY);
        assert_eq!(pay(&d, MOST_REFERENCES + 9), Ok(true));
        let p = d.a.get(KIM).unwrap();
        assert_eq!((p.references.len(), p.referenced.len()), (MOST_REFERENCES, MOST_REFERENCES));
    }

    #[test]
    fn what_is_on_its_way_waits_for_a_file_that_cant_be_read() {
        let mut d = Desk::new();
        d.a.account(KIM).unwrap();
        let code = d.a.make_code(Code { text: "SOMECODE".into(), ..Code::default() }, &[hours(1)]).unwrap();
        let mut p = d.a.get(&code).unwrap();
        p.moving = vec![Moving { to: KIM.into(), mark: "m".into(), lots: std::mem::take(&mut p.lots), passes: vec![], unlimited: false }];
        store::write_json(&d.a.file(&code), &p).unwrap();
        let whole = std::fs::read(d.a.file(KIM)).unwrap();
        std::fs::write(d.a.file(KIM), b"{ half").unwrap();
        d.crash();
        assert_eq!(d.a.get(&code).unwrap().moving.len(), 1);
        std::fs::write(d.a.file(KIM), whole).unwrap();
        d.crash();
        assert_eq!((d.credit(KIM), d.a.get(&code).unwrap().moving.len()), (3600, 0));
    }

    #[test]
    fn those_that_are_gone_are_known_after_a_start() {
        let mut d = Desk::new();
        for n in 0..5 {
            let id = d.a.make_code(Code { text: format!("CODE{n}"), ..Code::default() }, &[hours(1)]).unwrap();
            d.a.remove(&id).unwrap();
            d.crash();
            let u = Using { purse: id.clone(), session: "0123456789abcdef0123456789abcdef".into(), ..Using::default() };
            assert_eq!(d.a.counted(&[1; 32], std::slice::from_ref(&u)).len(), 1);
            assert_eq!(lock(&d.a.held).gone.len(), n + 1);
        }
    }

    #[test]
    fn nothing_is_left_of_a_name() {
        let mut d = Desk::new();
        d.a.set_login(KIM, Some("kim"), Some("4711")).unwrap();
        d.a.set_login(BO, Some("bo@example.com"), Some("4711")).unwrap();
        assert_eq!(d.a.who_is("s1", "kim", "4711"), Entry::Purse(KIM.into()));
        d.a.set_login(KIM, Some("Kim@example.com"), None).unwrap();
        d.a.set_login(KIM, Some("KIM@example.com"), None).unwrap();
        d.a.who_is("s1", "kim@example.com", "0000");
        d.a.who_is("s1", "bo@example.com", "4711");
        assert_eq!(d.a.logins_of(KIM), ["kim", "KIM@example.com"]);
        let of = |d: &Desk, name: &str| {
            let t: String = ["tries", "tries.log"].iter().map(|f| std::fs::read_to_string(d.dir.join(f)).unwrap_or_default()).collect();
            t.contains(&crate::sha256_hex(name.as_bytes())[..32])
        };
        assert!(of(&d, "kim") && of(&d, "kim@example.com") && of(&d, "bo@example.com"));
        // a name that somebody else has now is theirs
        d.a.set_login(BO, Some("KIM"), None).unwrap();
        assert_eq!(d.a.logins_of(KIM), ["KIM@example.com"]);
        d.a.set_login(BO, Some("bo@example.com"), None).unwrap();
        d.a.remove(KIM).unwrap();
        d.crash();
        assert!(!of(&d, "kim") && !of(&d, "kim@example.com") && of(&d, "bo@example.com"));
        assert!(d.a.logins_of(KIM).is_empty());
    }

    #[test]
    fn one_file_that_is_damaged() {
        let mut d = Desk::new();
        for id in [KIM, BO] {
            d.a.account(id).unwrap();
            d.a.add(id, &hours(1), "", None).unwrap();
        }
        let file = d.a.file(KIM);
        std::fs::write(&file, b"{ half of i").unwrap();
        d.crash();
        assert_eq!((d.credit(BO), d.a.damaged()), (3600, vec![file.clone()]));
        assert!(d.a.get(KIM).is_none() && d.a.account(KIM).is_err() && d.a.set_login(KIM, Some("kim"), Some("4711")).is_err() && d.a.add(KIM, &hours(1), "", None).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{ half of i");
        // but it goes with its customer
        d.a.remove(KIM).unwrap();
        assert!(!file.exists() && d.a.damaged().is_empty());
        // nor does the list of those that are gone keep all others from theirs
        std::fs::write(d.dir.join("gone"), b"[ half").unwrap();
        d.crash();
        assert_eq!(d.credit(BO), 3600);
    }

    #[test]
    fn nothing_is_lost_or_counted_twice() {
        // numbers that look random and are the same each time
        let (mut visits, mut all_used) = (0, 0);
        for seed in 1..=60u64 {
            let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut dice = move |n: u64| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 11) % n };
            let mut d = Desk::new();
            d.a.account(KIM).unwrap();
            d.a.set_many(KIM, seed % 2 == 0).unwrap();
            let mut there: Vec<Place> = (1..=3).map(|i| Place::new(&d, i)).collect();
            let mut added = 0;
            for _ in 0..250 {
                let i = dice(3) as usize;
                match dice(14) {
                    0 | 1 => {
                        let secs = 60 + dice(1200);
                        assert_eq!(d.a.add(KIM, &Gift::Credit { secs }, "", None), Ok(true));
                        added += secs * 1000;
                    }
                    2 | 3 => if there[i].state() == State::Free {
                        // what was used here before is known first, as the desk speaks to it all the time
                        there[i].talk(&d, false);
                        if let Err(Said::Elsewhere) = there[i].log_in(&d, KIM) {
                            let o = d.a.get(KIM).unwrap().open.into_iter().find(|o| o.key == there[i].key).unwrap();
                            d.a.give_up(KIM, &o.session);
                        }
                    },
                    4 => { there[i].go(Command::LogOff); }
                    5 => { there[i].go(Command::Pause); }
                    6 => { there[i].go(Command::Unlock); }
                    7 => d.crash(),
                    8 => there[i].restart(),
                    9 => there[i].talk(&d, true),
                    10 => { d.now.store(1_700_000_000 + dice(200_000_000), Ordering::SeqCst); }
                    _ => {
                        for p in &mut there {
                            p.wait(1 + dice(90));
                        }
                        there[i].talk(&d, false);
                    }
                }
                let used: u64 = there.iter().flat_map(|p| p.used.values()).sum();
                assert!(used <= added + 10, "seed {seed}: more used than there was: {used} of {added}");
            }
            for p in &mut there {
                p.go(Command::LogOff);
                for _ in 0..3 {
                    p.talk(&d, false);
                }
                assert!(p.status().over.is_empty());
            }
            d.crash();
            let used: u64 = there.iter().flat_map(|p| p.used.values()).sum();
            let left = d.a.get(KIM).unwrap().credit_ms(d.a.now());
            assert_eq!(left + used, added, "seed {seed}");
            assert!(d.a.get(KIM).unwrap().open.is_empty());
            visits += there.iter().map(|p| p.used.len()).sum::<usize>();
            all_used += used;
        }
        // it was no idle game
        assert!(visits > 300 && all_used > 60 * 900_000, "{visits} visits, {all_used} ms");
    }
}
