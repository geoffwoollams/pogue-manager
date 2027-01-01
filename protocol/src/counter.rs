//! The desk's side of accounts, for each station: counts what is used there, says how much more may be, and answers the visitors who
//! ask to log in. It goes over a connection of its own: checking a PIN takes a moment, and no command waits for it.
use crate::accounts::{is_login, is_pin, Entry, Gift, No};
use crate::events::What;
use crate::keys::Public;
use crate::message::*;
use crate::customers::NotGiven;
use crate::owner::{Inner, Line, Link};
use crate::wire::Channel;
use crate::{lock, log};
use std::collections::VecDeque;
use std::io::Result;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(1);
const ANSWER: Duration = Duration::from_secs(5);
/// Rules that a station doesn't take, as another desk's count there, are sent again after this.
const RULES_EVERY: Duration = Duration::from_secs(3);
/// The other stations of an account give up some of what they may use in this time.
const FOR_ROOM: Duration = Duration::from_secs(6);
/// New accounts from one station in an hour.
const MOST_JOIN: usize = 6;
/// Too many tries are in the log so often.
const TOLD_EVERY: Duration = Duration::from_secs(600);
/// The key in the log of what happened at the desk itself.
pub const DESK: Public = [0; 32];

#[derive(Default)]
struct Counting {
    rules: Option<Instant>,
    /// The last that was asked, and what was said: the answer may not have arrived.
    said: Option<(String, Said)>,
    joined: VecDeque<Instant>,
    told: Option<Instant>,
    /// A session that this desk doesn't know, which was told to end.
    ended: Option<(String, Instant)>,
    /// What was said last, how often in a row nothing came of what was said, and not to say anything before this.
    last: Option<(Option<(String, Lease)>, Vec<String>)>,
    in_vain: u32,
    not_before: Option<Instant>,
}
/// It is told again after so long.
const END_AGAIN: Duration = Duration::from_secs(10);
/// The connection is kept for so long after it was last used: less than a station keeps one that says nothing.
const KEPT_OPEN: Duration = Duration::from_secs(15);
/// When the same was said again and nothing came of it, or a station has a wish that isn't for this desk, it is asked again
/// after this, and then after twice as long, up to the longest.
const IN_VAIN: Duration = Duration::from_millis(250);
const IN_VAIN_LONGEST: Duration = Duration::from_secs(1);

impl Inner {
    /// For as long as a station is on the list.
    pub fn keep_counting(&self, line: &Line) {
        let mut mind = Counting::default();
        let mut open: Option<(Channel, Instant)> = None;
        let mut wait = Duration::from_millis(300);
        let mut heard: Option<Instant> = None;
        loop {
            let (key, name, a, starting) = {
                let n = lock(&line.now);
                if n.removed {
                    return;
                }
                if let Some(left) = mind.not_before.map(|t| t.saturating_duration_since(Instant::now())).filter(|t| !t.is_zero()) {
                    drop(line.sleep(n, left));
                    continue;
                }
                let new = n.status.as_ref().filter(|s| n.link == Link::Connected && Some(s.1) != heard);
                let Some((a, at)) = new.and_then(|s| Some((s.0.accounts.clone().filter(|a| a.version == crate::ACCOUNTS)?, s.1))) else {
                    if n.link != Link::Connected {
                        open = None;
                    }
                    drop(line.sleep(n, EVERY));
                    continue;
                };
                heard = Some(at);
                (n.kept.key, n.kept.name.clone(), a, n.logs_in())
            };
            let unknown = self.accounts.heard(&key, &name, &a, starting);
            self.accounts.tidy_now_and_then();
            let s = self.accounts.settings();
            // it would play on for nothing; what the station says of its end is in the log
            for session in unknown.into_iter().filter(|_| s.on) {
                if mind.ended.as_ref().is_none_or(|e| e.0 != session || e.1.elapsed() > END_AGAIN) {
                    log(format_args!("{name}: a session on an account that isn't known here is logged off"));
                    self.give(&key, Some(&session), Command::LogOff);
                    mind.ended = Some((session, Instant::now()));
                }
            }
            let mine = Rules { log_in: s.on, join: s.on && s.join };
            let rules = (a.rules.as_ref() != Some(&mine) && (mine.log_in || a.rules.is_some()) && mind.rules.is_none_or(|t| t.elapsed() > RULES_EVERY)).then_some(mine);
            let lease = a.using.as_ref().and_then(|u| self.accounts.news_for(&key, u));
            let counted = self.accounts.counted(&key, &a.over);
            let some = rules.is_some() || lease.is_some() || !counted.is_empty();
            let asks = a.asks && s.on;
            if !some && !asks {
                continue;
            }
            // the same as last time is no news, unless it is the rules, which have their own time
            let said = (lease.clone(), counted.clone());
            let mut gain = rules.is_some() || some && mind.last.as_ref() != Some(&said);
            if some {
                mind.last = Some(said);
            }
            let done = open.take().filter(|o| o.1.elapsed() < KEPT_OPEN).map_or_else(|| self.reach(line), |o| Ok(o.0)).and_then(|mut c| {
                if some {
                    let again = rules.is_some();
                    self.say(&mut c, &Request::Accounts { rules, lease, counted })?;
                    if again {
                        mind.rules = Some(Instant::now());
                    }
                }
                if asks {
                    if let Some(w) = self.say(&mut c, &Request::Wish)?.wish {
                        gain = true;
                        let said = match mind.said.take().filter(|s| s.0 == w.id) {
                            Some(s) => s.1,
                            None => self.grant(line, &key, &name, w.what, &w.session, &mut mind),
                        };
                        mind.said = Some((w.id.clone(), said.clone()));
                        self.say(&mut c, &Request::Said { id: w.id, said })?;
                    }
                }
                Ok(c)
            });
            match done {
                Ok(c) => {
                    open = Some((c, Instant::now()));
                    wait = Duration::from_millis(300);
                }
                Err(_) => {
                    // it may not have arrived: said again, that is as new
                    mind.last = None;
                    std::thread::sleep(wait);
                    wait = (wait * 2).min(Duration::from_secs(4));
                }
            }
            if !gain {
                // nothing new was said or heard: the station isn't asked how it is at once, over and over
                mind.not_before = Some(Instant::now() + (IN_VAIN * (1 << mind.in_vain.min(8))).min(IN_VAIN_LONGEST));
                mind.in_vain = mind.in_vain.saturating_add(1);
                continue;
            }
            (mind.in_vain, mind.not_before) = (0, None);
            line.ask_now();
            (self.wake)();
        }
    }

    fn say(&self, c: &mut Channel, r: &Request) -> Result<Answer> {
        c.send(r)?;
        c.read(Instant::now() + ANSWER)
    }

    /// What a visitor asks for, if that can be.
    fn grant(&self, line: &Line, key: &Public, station: &str, what: Wish, session: &str, mind: &mut Counting) -> Said {
        let place = crate::hex(key);
        let (state, there, using) = {
            let n = lock(&line.now);
            let Some((s, _)) = &n.status else { return Said::Failed };
            (s.state, s.session.clone(), s.accounts.as_ref().and_then(|a| a.using.clone()))
        };
        let here = there.as_ref().map(|s| s.id.as_str()).unwrap_or("");
        // whoever asked isn't there any more
        if session != here {
            return Said::Busy;
        }
        // they come back to what they left
        let back = |id: &str| -> Option<Said> {
            let u = using.as_ref().filter(|u| u.purse == id && (u.paused || u.waits || state == State::Restarted))?;
            Some(if self.give(key, Some(&u.session), Command::Unlock) { Said::Done } else { Said::Failed })
        };
        let said = match what {
            Wish::LogIn { login, pin, code } => match self.accounts.who_is(&place, &login.0, &pin.0) {
                Entry::Said(s) => s,
                Entry::Purse(id) => back(&id).unwrap_or_else(|| {
                    if there.is_some() {
                        return Said::Busy;
                    }
                    match code.map(|c| self.redeem(&place, &c.0, &id)) {
                        Some(Said::Added { .. }) | None => self.log_in(key, station, &id),
                        Some(no) => no,
                    }
                }),
            },
            Wish::Code { code } if there.is_none() => match self.accounts.enter_code(&place, &code.0) {
                Entry::Said(s) => s,
                Entry::Purse(id) => {
                    let said = self.log_in(key, station, &id);
                    if said != Said::Done {
                        self.accounts.unused(&id);
                    }
                    said
                }
            },
            Wish::Code { code } => match &using {
                Some(u) if u.paused || u.waits || state == State::Restarted => match self.accounts.code_id(&place, &code.0) {
                    // on a code for many they play on a part of it
                    Ok(id) => back(&id).or_else(|| if state == State::Restarted && self.accounts.is_from(&u.purse, &id) { back(&u.purse) } else { None }).unwrap_or(Said::Busy),
                    Err(s) => s,
                },
                Some(u) => {
                    let said = self.redeem(&place, &code.0, &u.purse);
                    if matches!(said, Said::Added { .. }) {
                        self.accounts.opens(&u.purse, key);
                    }
                    said
                }
                None => Said::Busy,
            },
            Wish::Join { name, login, pin, code } => self.join_up(key, station, &name, &login.0, &pin.0, code.map(|c| c.0), there.as_ref(), mind),
            Wish::Unknown => Said::Failed,
        };
        if matches!(said, Said::Wait { .. }) && mind.told.is_none_or(|t| t.elapsed() > TOLD_EVERY) {
            mind.told = Some(Instant::now());
            self.log.note_in(key, station, here, "", What::TooManyTries);
        }
        said
    }

    fn redeem(&self, place: &str, code: &str, to: &str) -> Said {
        let said = self.accounts.redeem(place, code, to);
        if let Said::Added { secs } = said {
            self.desk_note(What::CreditAdded { who: self.called(to), secs, by: String::new(), of: to.into() });
            self.ring();
        }
        said
    }

    /// Begins a session on an account or a code at a free station.
    fn log_in(&self, key: &Public, station: &str, id: &str) -> Said {
        let Some(p) = self.accounts.get(id) else { return Said::Failed };
        let customer = p.code.is_none().then(|| self.customers.get(id)).flatten();
        if p.code.is_none() && customer.is_none() {
            return Said::Failed;
        }
        let also = p.many && !p.open.is_empty();
        if customer.is_some() {
            match self.may_give(key, id, false, also) {
                Ok(()) => {}
                Err(NotGiven::IsAt(station)) => return Said::IsAt { station },
                Err(NotGiven::MayBeAt(_)) => return Said::Elsewhere,
                Err(_) => return Said::Busy,
            }
        }
        let session = match self.accounts.begin(id, key, station) {
            Ok(s) => s,
            Err(s) => return s,
        };
        self.ring();
        let end = Instant::now() + FOR_ROOM;
        let lease = loop {
            match self.accounts.first_lease(id, &session) {
                Ok(Some(l)) => break Ok(l),
                Ok(None) if Instant::now() < end && !self.closed() => std::thread::sleep(Duration::from_millis(200)),
                // the other station can't be reached, and has it all
                Ok(None) => break Err(Said::Elsewhere),
                Err(e) => {
                    log(e);
                    break Err(Said::Failed);
                }
            }
        };
        let lease = match lease {
            Ok(l) => l,
            Err(s) => {
                self.accounts.give_up(id, &session);
                return s;
            }
        };
        let order = |who, name: String| Command::LogIn { session: session.clone(), customer: who, name, fixed: false, lease };
        let given = match &customer {
            Some(c) => match self.customers.who(id) {
                Some(who) => self.give_theirs(key, "", id, order(Some(who), c.plays_as().into()), also).is_ok(),
                None => false,
            },
            None => self.give(key, Some(""), order(None, String::new())),
        };
        if !given {
            self.accounts.give_up(id, &session);
            return Said::Failed;
        }
        Said::Done
    }

    /// A visitor makes an account.
    #[allow(clippy::too_many_arguments)]
    fn join_up(&self, key: &Public, station: &str, name: &str, login: &str, pin: &str, code: Option<String>, there: Option<&SessionInfo>, mind: &mut Counting) -> Said {
        if !self.accounts.settings().join {
            return Said::NotAllowed;
        }
        while mind.joined.front().is_some_and(|t| t.elapsed() > Duration::from_secs(3600)) {
            mind.joined.pop_front();
        }
        if let Some(first) = mind.joined.front().filter(|_| mind.joined.len() >= MOST_JOIN) {
            return Said::Wait { secs: 3600 - first.elapsed().as_secs().min(3600) };
        }
        // whether somebody has a name can be found out here: that counts too
        mind.joined.push_back(Instant::now());
        if !is_pin(pin) {
            return Said::BadPin;
        }
        let c = match self.new_customer(name, login, pin) {
            Ok(c) => c,
            Err(No::LoginTaken | No::BadLogin) => return Said::BadLogin,
            Err(No::File(e)) => {
                log(e);
                return Said::Failed;
            }
            Err(_) => return Said::Failed,
        };
        self.log.note_in(key, station, "", "", What::AccountMade { who: c.name.clone(), by: String::new(), of: c.id.clone() });
        if let Some(code) = code {
            match self.redeem(&crate::hex(key), &code, &c.id) {
                Said::Added { .. } => {}
                no => return no,
            }
        }
        match there {
            // what they do now is theirs already
            Some(s) if s.customer.is_none() => {
                if let (Ok(()), Some(who)) = (self.may_give(key, &c.id, false, false), self.customers.who(&c.id)) {
                    let _ = self.give_theirs(key, &s.id, &c.id, Command::KeepAs { customer: who }, false);
                }
                Said::Done
            }
            Some(_) => Said::Done,
            None => match self.log_in(key, station, &c.id) {
                // it is made all the same
                Said::NoCredit => Said::Done,
                s => s,
            },
        }
    }

    /// A customer who can log in, all of it or nothing.
    fn new_customer(&self, name: &str, login: &str, pin: &str) -> std::result::Result<crate::customers::Customer, No> {
        if !is_pin(pin) {
            return Err(No::BadPin);
        }
        if !is_login(login.trim()) {
            return Err(No::BadLogin);
        }
        if self.accounts.by_login(login).is_some() {
            return Err(No::LoginTaken);
        }
        let name = crate::clean(name, LONGEST_PLAYER);
        let c = self.customers.add(if name.is_empty() { login.trim() } else { &name }).and_then(|id| self.customers.get(&id).ok_or_else(|| "it is gone".into())).map_err(No::File)?;
        if let Err(e) = self.accounts.set_login(&c.id, Some(login), Some(pin)) {
            let _ = self.accounts.remove(&c.id);
            let _ = self.customers.remove(&c.id, vec![]);
            return Err(e);
        }
        Ok(c)
    }
    /// The same for a payment system or a website.
    pub fn make_account(&self, name: &str, login: &str, pin: &str, by: &str) -> std::result::Result<String, No> {
        let c = self.new_customer(name, login, pin)?;
        self.desk_note(What::AccountMade { who: c.name, by: by.into(), of: c.id.clone() });
        (self.wake)();
        Ok(c.id)
    }

    /// What an account or a code is called in the log.
    pub fn called(&self, id: &str) -> String {
        self.customers.get(id).map(|c| c.name).or_else(|| self.accounts.get(id).and_then(|p| p.code).map(|c| crate::accounts::shown_code(&c.text))).unwrap_or_default()
    }
    /// Something that happened at the desk, and at no station.
    pub fn desk_note(&self, what: What) {
        self.log.note_in(&DESK, "", "", "", what);
    }
    /// Something is new for the stations: each is asked at once how it is.
    pub fn ring(&self) {
        self.lines().iter().for_each(|l| l.ask_now());
        (self.wake)();
    }

    pub fn put_on(&self, id: &str, gift: &Gift, by: &str, reference: Option<&str>) -> std::result::Result<bool, No> {
        if self.customers.get(id).is_some() {
            self.accounts.account(id)?;
        }
        let new = self.accounts.add(id, gift, by, reference)?;
        if new {
            let (who, by, of) = (self.called(id), by.to_string(), id.to_string());
            self.desk_note(match gift {
                Gift::Credit { secs } => What::CreditAdded { who, secs: *secs, by, of },
                Gift::Pass { secs } => What::PassAdded { who, secs: *secs, by, of },
                Gift::Unlimited => What::UnlimitedAdded { who, by, of },
            });
            self.ring();
        }
        Ok(new)
    }

    pub fn log_off(&self, id: &str) -> Vec<String> {
        let open = self.accounts.get(id).map(|p| p.open).unwrap_or_default();
        open.into_iter().filter(|o| !self.give(&o.key, Some(&o.session), Command::LogOff)).map(|o| o.station).collect()
    }
}
