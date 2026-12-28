//! The station's side of accounts: what a visitor asks of the desk, and what it says. PINs and codes are here only until the desk
//! has fetched them, and never on the disk.
use crate::accounts::{hash, is_hash_of};
use crate::keys::Public;
use crate::lock;
use crate::message::*;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A desk that hasn't asked for so long isn't there.
const DESK_GONE: Duration = Duration::from_secs(8);
/// A visitor waits so long for an answer.
const PATIENCE: Duration = Duration::from_secs(20);
const FREE_TRIES: u32 = 5;
const FIRST_WAIT: u64 = 30;
const LONGEST_WAIT: u64 = 900;

/// How a pause can be ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resumed {
    Yes,
    Wrong,
    /// Too many wrong tries: the seconds to wait.
    Wait(u64),
    /// This program was started again since they logged in: they log in once more.
    LogIn,
}

struct Desk {
    key: Public,
    rules: Rules,
    heard: Instant,
}
struct Asking {
    asked: Asked,
    since: Instant,
    said: Option<Said>,
}

#[derive(Default)]
struct Held {
    desk: Option<Desk>,
    asking: Option<Asking>,
    /// What the session that is here was opened with.
    pin: Option<String>,
    wrong: u32,
    last: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Logins {
    held: Mutex<Held>,
}

impl Logins {
    /// The rules of a desk. While one is there that lets visitors log in, another's don't count.
    pub fn rules(&self, from: &Public, rules: Rules) {
        let mut h = lock(&self.held);
        let other = h.desk.as_ref().is_some_and(|d| d.key != *from && d.heard.elapsed() < DESK_GONE && d.rules.log_in);
        if !other && (rules.log_in || h.desk.as_ref().is_none_or(|d| d.key == *from || !d.rules.log_in)) {
            h.desk = Some(Desk { key: *from, rules, heard: Instant::now() });
        }
    }
    pub fn heard(&self, from: &Public) {
        if let Some(d) = lock(&self.held).desk.as_mut().filter(|d| d.key == *from) {
            d.heard = Instant::now();
        }
    }
    pub fn forget(&self, key: &Public) {
        let mut h = lock(&self.held);
        if h.desk.as_ref().is_some_and(|d| d.key == *key) {
            h.desk = None;
        }
    }
    /// The rules as they are for whoever asks, and whether the desk is there.
    pub fn now(&self) -> Option<(Rules, bool)> {
        lock(&self.held).desk.as_ref().map(|d| (d.rules.clone(), d.heard.elapsed() < DESK_GONE))
    }
    /// For the status: the rules, and whether somebody asks for something.
    pub fn status(&self) -> (Option<Rules>, bool) {
        let h = lock(&self.held);
        (h.desk.as_ref().map(|d| d.rules.clone()), h.asking.as_ref().is_some_and(|a| a.said.is_none() && a.since.elapsed() < PATIENCE))
    }

    /// Asks the desk for something, instead of what was asked before. What it says is had by the name that comes back.
    pub fn ask(&self, what: Wish, session: String) -> String {
        let id = crate::hex(&crate::random::<16>());
        lock(&self.held).asking = Some(Asking { asked: Asked { id: id.clone(), what, session }, since: Instant::now(), said: None });
        id
    }
    /// What is asked, for the desk whose rules count here.
    pub fn wish(&self, from: &Public) -> Option<Asked> {
        let h = lock(&self.held);
        h.desk.as_ref().filter(|d| d.key == *from)?;
        h.asking.as_ref().filter(|a| a.said.is_none() && a.since.elapsed() < PATIENCE).map(|a| a.asked.clone())
    }
    pub fn answer(&self, from: &Public, id: &str, said: Said) {
        let pin = {
            let h = lock(&self.held);
            let Some(a) = h.asking.as_ref().filter(|a| a.asked.id == id && a.said.is_none() && h.desk.as_ref().is_some_and(|d| d.key == *from)) else { return };
            // whoever comes back from a pause types the same again
            match &a.asked.what {
                _ if said != Said::Done => None,
                Wish::LogIn { pin, .. } => Some(pin.clone()),
                Wish::Code { code } if a.asked.session.is_empty() => Some(Secret(crate::accounts::code_key(&code.0))),
                _ => None,
            }
        };
        let pin = pin.and_then(|p| hash(&p.0).map_err(crate::log).ok());
        let mut h = lock(&self.held);
        if pin.is_some() {
            (h.pin, h.wrong) = (pin, 0);
        }
        if let Some(a) = h.asking.as_mut().filter(|a| a.asked.id == id) {
            a.said = Some(said);
            // it isn't needed any more
            a.asked.what = Wish::Unknown;
        }
    }
    /// None: it hasn't answered yet.
    pub fn said(&self, id: &str) -> Option<Said> {
        let h = lock(&self.held);
        let Some(a) = h.asking.as_ref().filter(|a| a.asked.id == id) else { return Some(Said::Failed) };
        a.said.clone().or_else(|| (a.since.elapsed() >= PATIENCE).then_some(Said::Failed))
    }
    pub fn drop_wish(&self) {
        lock(&self.held).asking = None;
    }

    pub fn ended(&self) {
        let mut h = lock(&self.held);
        (h.pin, h.wrong) = (None, 0);
    }
    /// Whether this is what the visitor logged in with. Takes a moment.
    pub fn is_theirs(&self, typed: &str) -> Resumed {
        let pin = {
            let mut h = lock(&self.held);
            let Some(pin) = h.pin.clone() else { return Resumed::LogIn };
            if h.wrong >= FREE_TRIES {
                let wait = (FIRST_WAIT << (h.wrong - FREE_TRIES).min(10)).min(LONGEST_WAIT);
                let left = wait.saturating_sub(h.last.map_or(0, |t| t.elapsed().as_secs()));
                if left > 0 {
                    return Resumed::Wait(left);
                }
            }
            // counted before it is looked at
            (h.wrong, h.last) = (h.wrong.saturating_add(1), Some(Instant::now()));
            pin
        };
        if !is_hash_of(typed, &pin) && !is_hash_of(&crate::accounts::code_key(typed), &pin) {
            return Resumed::Wrong;
        }
        lock(&self.held).wrong = 0;
        Resumed::Yes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_desk_answers() {
        let l = Logins::default();
        let (a, b) = ([1; 32], [2; 32]);
        l.rules(&a, Rules { log_in: true, join: false });
        l.rules(&b, Rules { log_in: true, join: true });
        assert_eq!(l.now(), Some((Rules { log_in: true, join: false }, true)));
        let id = l.ask(Wish::LogIn { login: Secret("kim".into()), pin: Secret("4711".into()), code: None }, String::new());
        assert!(l.wish(&b).is_none() && l.wish(&a).is_some() && l.status().1);
        l.answer(&b, &id, Said::Done);
        assert_eq!(l.said(&id), None);
        l.answer(&a, &id, Said::Done);
        assert_eq!(l.said(&id), Some(Said::Done));
        assert!(l.wish(&a).is_none());
        // an older one has no answer any more
        assert_eq!(l.said("x"), Some(Said::Failed));
        // back from a pause
        assert_eq!(l.is_theirs("1234"), Resumed::Wrong);
        assert_eq!(l.is_theirs("4711"), Resumed::Yes);
        for _ in 0..FREE_TRIES {
            assert_eq!(l.is_theirs("1"), Resumed::Wrong);
        }
        assert!(matches!(l.is_theirs("4711"), Resumed::Wait(1..=30)));
        l.ended();
        assert_eq!(l.is_theirs("4711"), Resumed::LogIn);
        // the other desk, once this one is unpaired
        l.forget(&a);
        l.rules(&b, Rules { log_in: true, join: true });
        assert!(l.now().unwrap().0.join);
    }
}
