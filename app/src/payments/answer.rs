//! Who asks, whether they may, and what they get. Whoever isn't let in hears the same in every case.
use super::*;
use http::{Request, Response};
use pogue_arcade_protocol::accounts::{Gift, No, Purse};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// How far the time of a request may be from the time here, in seconds.
pub(super) const AWAY: i64 = 300;
/// So many requests from one address that weren't let in, in ten minutes, and it isn't listened to until they are older.
const MOST_REFUSED: usize = 20;
const REFUSED_FOR: Duration = Duration::from_secs(600);
/// So many addresses are remembered for that.
const MOST_PLACES: usize = 10_000;

/// What a request signs: a line for each.
pub(super) fn signed(system: &str, method: &str, path: &str, time: &str, number: &str, body: &[u8]) -> String {
    let body: String = Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect();
    format!("pogue-manager-1\n{system}\n{method}\n{path}\n{time}\n{number}\n{body}")
}

fn say(status: u16, v: Value) -> Response {
    Response { status, ..Response::json(&v) }
}
fn no(status: u16, error: &str) -> Response {
    say(status, json!({ "error": error }))
}

fn balance(p: &Purse, now: u64) -> Value {
    json!({
        "credit_seconds": p.credit_ms(now) / 1000, "unlimited": p.unlimited, "pass_seconds_left": p.pass_left(now),
        "passes_waiting": p.passes_waiting().map(|x| json!({ "seconds": x.secs })).collect::<Vec<_>>(),
    })
}

/// Why something wasn't done, for the program that asked.
fn why(e: &No) -> Response {
    match e {
        No::Unknown => no(404, "unknown_account"),
        No::BadAmount => no(400, "bad_amount"),
        No::OtherPayment => no(409, "reference_used"),
        No::LoginTaken => no(409, "login_taken"),
        No::BadLogin => no(400, "bad_login"),
        No::BadPin => no(400, "bad_pin"),
        _ => no(500, "failed"),
    }
}

impl Payments {
    /// Too many that weren't let in. Whole networks of IPv6 count as one address.
    fn is_out(&self, from: IpAddr, another: bool) -> bool {
        let from = match from {
            IpAddr::V6(a) => IpAddr::V6(std::net::Ipv6Addr::from_bits(a.to_bits() >> 64 << 64)),
            a => a,
        };
        let mut all = lock(&self.refused);
        if all.len() >= MOST_PLACES {
            all.retain(|_, t| t.back().is_some_and(|t| t.elapsed() < REFUSED_FOR));
        }
        if !another && !all.contains_key(&from) || all.len() >= MOST_PLACES && !all.contains_key(&from) {
            return false;
        }
        let t = all.entry(from).or_default();
        t.retain(|t| t.elapsed() < REFUSED_FOR);
        if another && t.len() < MOST_REFUSED {
            t.push_back(Instant::now());
        }
        t.len() >= MOST_REFUSED
    }

    /// The system that this request is from; else why it isn't let in, for the log here.
    fn whose(&self, r: &Request, from: IpAddr) -> Result<System, (String, &'static str)> {
        let one = |name: &str| {
            let mut all = r.headers.iter().filter(|h| h.0 == name).map(|h| h.1.as_str());
            all.next().filter(|_| all.next().is_none()).unwrap_or_default()
        };
        let (id, time, number, signature) = (one("pogue-system"), one("pogue-time"), one("pogue-number"), one("pogue-signature"));
        let k = lock(&self.kept);
        let s = k.systems.iter().find(|s| s.id == id && !id.is_empty()).cloned().ok_or((String::new(), "unknown system"))?;
        drop(k);
        let not = |why| Err((s.name.clone(), why));
        if !is_in(&s.from, from) {
            return not("not from this address");
        }
        if !keys::is_signed(&s.key, signed(id, &r.method, &r.path, time, number, &r.body).as_bytes(), signature) {
            return not("wrong signature");
        }
        // from here on it is the one with the key
        if !(16..=64).contains(&number.len()) || !number.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return not("wrong one-time number");
        }
        let now = (self.clock)();
        let Some(time) = Some(time).filter(|t| t.bytes().all(|b| b.is_ascii_digit())).and_then(|t| t.parse::<i64>().ok()).filter(|t| (now - AWAY..=now + AWAY).contains(t)) else { return not("wrong time") };
        let mut all = lock(&self.lately);
        let l = all.entry(s.id.clone()).or_default();
        // when this began, others may have come just before
        l.floor = l.floor.max(self.since);
        let old = l.numbers.values().copied().filter(|t| !(now - AWAY..=now + AWAY).contains(t)).max();
        l.floor = l.floor.max(old.unwrap_or(0));
        let floor = l.floor;
        l.numbers.retain(|_, t| *t > floor);
        if time <= floor {
            return not("too old");
        }
        if l.numbers.insert(number.into(), time).is_some() {
            return not("sent twice");
        }
        Ok(s)
    }

    /// The answer, and whether it goes to somebody who belongs here.
    pub(super) fn answer(&self, r: &Request, from: IpAddr) -> (Response, bool) {
        if !self.on() {
            return (no(403, "not_allowed"), false);
        }
        if self.is_out(from, false) {
            return (no(429, "wait"), false);
        }
        let path: String = r.path.chars().filter(|c| !c.is_control()).take(60).collect();
        let s = match self.whose(r, from) {
            Ok(s) => s,
            Err((name, why)) => {
                self.is_out(from, true);
                self.note(from, &name, &path, why);
                return (no(403, "not_allowed"), false);
            }
        };
        {
            let mut all = lock(&self.lately);
            let asked = &mut all.entry(s.id.clone()).or_default().asked;
            asked.retain(|t| t.elapsed() < Duration::from_secs(60));
            if asked.len() >= s.most_a_minute as usize {
                drop(all);
                self.note(from, &s.name, &path, "too many requests");
                return (no(429, "wait"), true);
            }
            asked.push_back(Instant::now());
        }
        let (a, what) = if r.method != "POST" { (no(405, "post_only"), path) } else {
            match serde_json::from_slice::<Value>(&r.body) {
                Ok(b) if b.is_object() => self.does(&s, &r.path, &b),
                _ => (no(400, "bad_json"), path),
            }
        };
        let said = if a.status == 200 { "ok".into() } else { serde_json::from_slice::<Value>(&a.body).ok().and_then(|v| v["error"].as_str().map(String::from)).unwrap_or_default() };
        self.note(from, &s.name, &what, &said);
        (a, true)
    }

    /// The answer, and what was asked for, in words for the log.
    fn does(&self, s: &System, path: &str, b: &Value) -> (Response, String) {
        let text = |n: &str| b[n].as_str().unwrap_or_default();
        let login = pogue_arcade_protocol::clean(text("account"), 100);
        let Some(accounts) = self.till.accounts() else { return (no(503, "failed"), path.into()) };
        let now = accounts.now();
        match path {
            // whether everything is as it should be
            "/v1/hello" => (say(200, json!({ "ok": true, "name": s.name, "rights": { "add": s.add, "passes": s.passes, "read": s.read, "create": s.create } })), "hello".into()),
            "/v1/balance" => {
                let what = format!("balance: {login}");
                if !s.read {
                    return (no(403, "no_right"), what);
                }
                match accounts.by_login(&login).and_then(|id| accounts.get(&id)) {
                    Some(p) => (say(200, balance(&p, now)), what),
                    None => (no(404, "unknown_account"), what),
                }
            }
            "/v1/create" => {
                let what = format!("create: {login}");
                if !s.create {
                    return (no(403, "no_right"), what);
                }
                match self.till.make_account(text("name"), &login, text("pin"), &s.name) {
                    Ok(_) => (say(200, json!({ "ok": true })), what),
                    Err(e) => (why(&e), what),
                }
            }
            "/v1/add" => {
                let gift = match (b["credit_minutes"].as_u64(), b["pass_minutes"].as_u64(), b.get("credit_minutes").is_some() && b.get("pass_minutes").is_some()) {
                    (Some(m), None, false) => Some(Gift::Credit { secs: m.saturating_mul(60) }),
                    (None, Some(m), false) => Some(Gift::Pass { secs: m.saturating_mul(60) }),
                    _ => None,
                }.filter(Gift::is_right);
                let reference = text("reference");
                let good = !reference.is_empty() && reference.len() <= 100 && reference.bytes().all(|c| c.is_ascii_graphic());
                let what = format!("add: {login}, {}, {}", gift.as_ref().map_or("?".into(), crate::credit::gift), if good { reference } else { "?" });
                let Some(gift) = gift else { return (no(400, "bad_amount"), what) };
                if !good {
                    return (no(400, "bad_reference"), what);
                }
                let (may, secs) = match gift { Gift::Credit { secs } => (s.add, secs), _ => (s.passes, 0) };
                if !may {
                    return (no(403, "no_right"), what);
                }
                let Some(id) = accounts.by_login(&login) else { return (no(404, "unknown_account"), what) };
                (self.pays(s, &id, &gift, secs, reference), what)
            }
            _ => (no(404, "unknown_path"), path.chars().filter(|c| !c.is_control()).take(60).collect()),
        }
    }

    fn pays(&self, s: &System, id: &str, gift: &Gift, secs: u64, reference: &str) -> Response {
        // one after another: a payment that comes twice at once is counted once against the day too
        let _one = lock(&self.paying);
        let today = (self.clock)().div_euclid(86400);
        // counted first and given then: what breaks in between is never more than was allowed
        let counted = self.change(|k| {
            let Some(o) = k.systems.iter_mut().find(|o| o.id == s.id) else { return Err(no(403, "not_allowed")) };
            if o.day != today {
                (o.day, o.day_secs, o.day_payments) = (today, 0, 0);
            }
            o.used = (self.clock)();
            Ok(secs <= o.most_once && o.day_secs + secs <= o.most_a_day && o.day_payments < o.most_payments).inspect(|fits| if *fits {
                o.day_secs += secs;
                o.day_payments += 1;
            })
        });
        let give_back = || self.change(|k| if let Some(o) = k.systems.iter_mut().find(|o| o.id == s.id && o.day == today) {
            (o.day_secs, o.day_payments) = (o.day_secs.saturating_sub(secs), o.day_payments.saturating_sub(1));
        });
        let answer = |new: bool| {
            let mut v = json!({ "ok": true, "new": new });
            if let (true, Some(a)) = (s.read, self.till.accounts()) {
                v["balance"] = a.get(id).map_or(Value::Null, |p| balance(&p, a.now()));
            }
            say(200, v)
        };
        match counted {
            Err(e) => {
                eprintln!("pogue-manager: payments: {e}");
                no(500, "failed")
            }
            Ok(Err(no)) => no,
            // one that was counted before is answered as it was then, whatever the limits say now
            Ok(Ok(false)) => match self.till.accounts().map(|a| a.was_paid(id, gift, &s.name, reference)) {
                Some(Ok(true)) => answer(false),
                Some(Err(e)) => why(&e),
                _ => no(429, "over_the_limit"),
            },
            Ok(Ok(true)) => match self.till.put_on(id, gift, &s.name, reference) {
                Ok(true) => answer(true),
                Ok(false) => {
                    let _ = give_back();
                    answer(false)
                }
                Err(e) => {
                    let _ = give_back();
                    why(&e)
                }
            },
        }
    }
}
