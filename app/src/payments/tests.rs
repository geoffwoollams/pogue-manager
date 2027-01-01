//! Payment systems over real connections: what they may do, and those who only pretend to be one.
use super::answer::{signed, AWAY};
use super::*;
use pogue_arcade_protocol::accounts::Gift;
use pogue_arcade_protocol::owner::Console;
use ring::signature::Ed25519KeyPair;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::atomic::AtomicI64;

struct Rig { dir: PathBuf, d: Console, p: Arc<Payments>, kim: String }
impl Drop for Rig {
    fn drop(&mut self) {
        self.p.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
/// What one of them has.
#[derive(Clone)]
struct Theirs { id: String, key: Vec<u8> }

fn wait(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(25), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
static AHEAD: AtomicI64 = AtomicI64::new(0);
fn clock() -> i64 {
    crate::log::now()
}
/// For one test alone.
fn shifted() -> i64 {
    crate::log::now() + AHEAD.load(Ordering::SeqCst)
}

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("pogue-manager-payments-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = Console::open(&dir.join("desk"), "desk", Arc::new(|| {})).unwrap();
        let kim = d.customers().add("Kim").unwrap();
        d.accounts().set_login(&kim, Some("kim@example.com"), Some("4711")).unwrap();
        let p = open(&dir, &d, clock);
        Rig { dir, d, p, kim }
    }
    fn begin(&self) {
        self.p.change(|k| (k.on, k.port) = (true, 0)).unwrap();
        self.p.start();
        wait("it runs", || self.p.is_running());
    }
    fn system(&self, s: System) -> Theirs {
        let key = self.p.add(s).unwrap();
        Theirs { id: self.p.systems().last().unwrap().id.clone(), key: keys::unhex(&key).unwrap() }
    }
    fn credit(&self) -> u64 {
        let a = self.d.accounts();
        a.get(&self.kim).unwrap().credit_ms(a.now()) / 1000
    }
    /// What a request says, right in every way.
    fn right(&self, t: &Theirs, path: &str, body: &str) -> Vec<(&'static str, String)> {
        let number = pogue_arcade_protocol::hex(&pogue_arcade_protocol::random::<16>());
        sign(t, "POST", path, (self.p.clock)(), &number, body)
    }
    fn connect(&self) -> rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
        let c = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.p.web.certificate().unwrap().der().to_vec().into()).unwrap();
        let s = TcpStream::connect(("127.0.0.1", self.p.port())).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        rustls::StreamOwned::new(rustls::ClientConnection::new(Arc::new(c.with_root_certificates(roots).with_no_client_auth()), "127.0.0.1".try_into().unwrap()).unwrap(), s)
    }
    fn send(&self, method: &str, path: &str, headers: &[(&str, String)], body: &str) -> (u16, Value) {
        let mut s = self.connect();
        let more: String = headers.iter().map(|h| format!("{}: {}\r\n", h.0, h.1)).collect();
        if write!(s, "{method} {path} HTTP/1.1\r\nHost: desk\r\nConnection: close\r\n{more}Content-Length: {}\r\n\r\n{body}", body.len()).and_then(|()| s.flush()).is_err() {
            return (0, Value::Null);
        }
        let mut all = String::new();
        let _ = s.read_to_string(&mut all);
        let status = all.split(' ').nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
        (status, all.split_once("\r\n\r\n").and_then(|a| serde_json::from_str(a.1).ok()).unwrap_or_default())
    }
    fn ask(&self, t: &Theirs, path: &str, body: Value) -> (u16, Value) {
        let body = body.to_string();
        self.send("POST", path, &self.right(t, path, &body), &body)
    }
    fn pay(&self, t: &Theirs, minutes: u64, reference: &str) -> (u16, Value) {
        self.ask(t, "/v1/add", json!({ "account": "kim@example.com", "credit_minutes": minutes, "reference": reference }))
    }
}
fn open(dir: &Path, d: &Console, clock: fn() -> i64) -> Arc<Payments> {
    let mut p = Payments::open(dir.join("payments"), d.till(), Web::open(dir.join("web")));
    Arc::get_mut(&mut p).unwrap().clock = clock;
    p
}
fn sign(t: &Theirs, method: &str, path: &str, time: i64, number: &str, body: &str) -> Vec<(&'static str, String)> {
    let s = Ed25519KeyPair::from_seed_unchecked(&t.key).unwrap().sign(signed(&t.id, method, path, &time.to_string(), number, body.as_bytes()).as_bytes());
    vec![("Pogue-System", t.id.clone()), ("Pogue-Time", time.to_string()), ("Pogue-Number", number.into()), ("Pogue-Signature", pogue_arcade_protocol::hex(s.as_ref()))]
}
fn error(r: &(u16, Value)) -> (u16, &str) {
    (r.0, r.1["error"].as_str().unwrap_or_default())
}
fn called(name: &str) -> System {
    System { name: name.into(), ..System::default() }
}

#[test]
fn a_payment_counts_once() {
    let r = Rig::new("once");
    assert!(!r.p.on());
    let shop = r.system(System { read: true, ..called("Shop") });
    r.begin();
    let hello = r.ask(&shop, "/v1/hello", json!({}));
    assert_eq!((hello.0, &hello.1["name"], &hello.1["rights"]["create"]), (200, &json!("Shop"), &json!(false)));
    let a = r.pay(&shop, 60, "order-1");
    assert_eq!((a.0, &a.1["new"], &a.1["balance"]["credit_seconds"]), (200, &json!(true), &json!(3600)));
    // the answer was lost, and it asks again; at once from several sides too
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                let a = r.pay(&shop, 60, "order-1");
                assert_eq!((a.0, &a.1["new"]), (200, &json!(false)));
            });
        }
    });
    assert_eq!(r.credit(), 3600);
    // the same number for something else is a mistake over there
    assert_eq!(error(&r.pay(&shop, 90, "order-1")), (409, "reference_used"));
    // another system has numbers of its own
    let till = r.system(called("Till"));
    let a = r.pay(&till, 30, "order-1");
    assert_eq!((a.0, a.1.get("balance")), (200, None));
    assert_eq!(r.credit(), 5400);
    // it still counts once after a restart, and the systems are still known
    r.p.stop();
    let p = open(&r.dir, &r.d, clock);
    assert_eq!(p.systems(), r.p.systems());
    assert!(r.d.accounts().add(&r.kim, &Gift::Credit { secs: 3600 }, "Shop", Some("order-1")).is_ok_and(|new| !new));
    assert_eq!(r.credit(), 5400);
}

#[test]
fn nobody_else_is_let_in() {
    let r = Rig::new("strangers");
    let shop = r.system(System { read: true, create: true, passes: true, ..called("Shop") });
    let other = r.system(called("Other"));
    r.begin();
    let body = json!({ "account": "kim@example.com", "credit_minutes": 60, "reference": "a" }).to_string();
    let number = "0123456789abcdef";
    let now = clock();
    let good = sign(&shop, "POST", "/v1/add", now, number, &body);
    let without = |n: usize| { let mut h = good.clone(); h.remove(n); h };
    let with = |n: usize, v: &str| { let mut h = good.clone(); h[n].1 = v.into(); h };
    let mut bad = vec![vec![], without(0), without(1), without(2), without(3), with(0, "nobody"), with(0, &other.id), with(1, &(now + 1).to_string()), with(2, "0123456789abcdee"), with(3, "00"), with(3, &"0".repeat(128))];
    // the right key, for another path or way, at another time, or with a number that is none
    bad.push(sign(&shop, "POST", "/v1/balance", now, number, &body));
    bad.push(sign(&shop, "GET", "/v1/add", now, number, &body));
    bad.push(sign(&shop, "POST", "/v1/add", now - AWAY - 5, number, &body));
    bad.push(sign(&shop, "POST", "/v1/add", now + AWAY + 5, number, &body));
    bad.push(sign(&shop, "POST", "/v1/add", now, "short", &body));
    // two of one header: which one counts?
    bad.push([good.clone(), vec![good[0].clone()]].concat());
    for h in &bad {
        // whatever is wrong, the answer is the same
        assert_eq!(r.send("POST", "/v1/add", h, &body), (403, json!({ "error": "not_allowed" })), "{h:?}");
    }
    assert_eq!(r.send("POST", "/v1/add", &good, &body.replace("60", "61")).0, 403);
    lock(&r.p.refused).clear();
    // sent once, it is good; whoever listened in and sends it again gets nothing
    assert_eq!(r.send("POST", "/v1/add", &good, &body).0, 200);
    assert_eq!(r.send("POST", "/v1/add", &good, &body).0, 403);
    assert_eq!(r.credit(), 3600);
    // one that was removed
    r.p.remove(&other.id).unwrap();
    assert_eq!(r.ask(&other, "/v1/hello", json!({})).0, 403);
    // too many of these from one address, and it has to wait, whatever it knows
    for _ in 0..25 {
        r.send("POST", "/v1/hello", &[], "{}");
    }
    assert_eq!(error(&r.send("POST", "/v1/hello", &[], "{}")), (429, "wait"));
    // but no system is kept out by a neighbour
    assert_eq!(r.ask(&shop, "/v1/hello", json!({})).0, 200);
    lock(&r.p.refused).clear();
    // not encrypted: nothing
    let mut s = TcpStream::connect(("127.0.0.1", r.p.port())).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(b"POST /v1/hello HTTP/1.1\r\nHost: a\r\n\r\n").unwrap();
    let mut all = vec![];
    let _ = s.read_to_end(&mut all);
    assert!(all.is_empty());
    // the log has each of them, and no key
    let log = std::fs::read_to_string(r.dir.join("payments/requests.log")).unwrap();
    assert!(log.contains("wrong signature") && log.contains("sent twice") && log.contains("unknown system") && log.contains("wrong time"));
    // but not one line for each that came
    assert!(log.matches("unknown system").count() <= 2, "{log}");
    let secret = pogue_arcade_protocol::hex(&shop.key);
    assert!(!log.contains(&secret) && !std::fs::read_to_string(r.dir.join("payments/payments.json")).unwrap().contains(&secret));
}

#[test]
fn each_does_only_what_it_may() {
    let r = Rig::new("rights");
    let none = r.system(System { add: false, ..called("None") });
    let all = r.system(System { passes: true, read: true, create: true, ..called("All") });
    r.begin();
    let to = |more: Value| { let mut b = json!({ "account": "kim@example.com" }); b.as_object_mut().unwrap().extend(more.as_object().unwrap().clone()); b };
    for (path, b) in [("/v1/add", to(json!({ "credit_minutes": 5, "reference": "x" }))), ("/v1/add", to(json!({ "pass_minutes": 60, "reference": "x" }))), ("/v1/balance", to(json!({}))), ("/v1/create", to(json!({ "name": "A", "pin": "1234" })))] {
        assert_eq!(error(&r.ask(&none, path, b)), (403, "no_right"), "{path}");
    }
    let bad = |b: Value| { let a = r.ask(&all, "/v1/add", b); (a.0, a.1["error"].as_str().unwrap().to_string()) };
    for b in [json!({ "credit_minutes": 0 }), json!({ "credit_minutes": -5 }), json!({ "credit_minutes": 1.5 }), json!({ "credit_minutes": u64::MAX }), json!({ "credit_minutes": "60" }), json!({ "credit_minutes": 5, "pass_minutes": 5 }), json!({ "unlimited": true }), json!({})] {
        let mut b = to(b);
        b["reference"] = "r".into();
        assert_eq!(bad(b), (400, "bad_amount".into()));
    }
    for reference in [json!(""), json!("a b"), json!("a\nb"), json!("x".repeat(101)), json!(5), Value::Null] {
        assert_eq!(bad(to(json!({ "credit_minutes": 5, "reference": reference }))), (400, "bad_reference".into()));
    }
    assert_eq!(bad(json!({ "account": "nobody", "credit_minutes": 5, "reference": "r" })), (404, "unknown_account".into()));
    assert_eq!(bad(json!({ "account": "", "credit_minutes": 5, "reference": "r" })), (404, "unknown_account".into()));
    assert_eq!(r.ask(&all, "/v1/take", to(json!({}))).0, 404);
    assert_eq!(r.ask(&all, "/v1/add", json!([1])).0, 400);
    assert_eq!(r.credit(), 0);
    // a pass, and somebody new
    assert_eq!(r.ask(&all, "/v1/add", to(json!({ "pass_minutes": 1440, "reference": "p" }))).0, 200);
    assert_eq!(r.ask(&all, "/v1/balance", to(json!({}))).1["passes_waiting"], json!([{ "seconds": 86400 }]));
    assert_eq!(r.ask(&all, "/v1/create", json!({ "account": "new@example.com", "name": "New", "pin": "86420" })), (200, json!({ "ok": true })));
    assert!(r.d.accounts().by_login("NEW@example.com").is_some());
    for (login, pin, why) in [("new@example.com", "86420", "login_taken"), ("other@example.com", "1", "bad_pin"), ("a b\u{7}", "86420", "bad_login"), ("kim@exa\u{200b}mple.com", "86420", "bad_login")] {
        assert_eq!(r.ask(&all, "/v1/create", json!({ "account": login, "name": "New", "pin": pin })).1["error"], why, "{login}");
    }
    let mut n = 0;
    r.d.customers().read(|_, _, _| n += 1);
    assert_eq!(n, 2, "what didn't work left nobody behind");
    assert!(!std::fs::read_to_string(r.dir.join("payments/requests.log")).unwrap().contains("86420"));
}

#[test]
fn limits() {
    let r = Rig::new("limits");
    let s = r.system(System { most_once: 2 * HOUR, most_a_day: 5 * HOUR, most_payments: 4, most_a_minute: 12, ..called("Shop") });
    let far = r.system(System { from: vec!["203.0.113.0/24".into()], ..called("Far") });
    r.begin();
    assert_eq!(error(&r.pay(&s, 121, "a")), (429, "over_the_limit"));
    assert_eq!((r.pay(&s, 120, "a").0, r.pay(&s, 120, "b").0), (200, 200));
    assert_eq!(error(&r.pay(&s, 120, "c")), (429, "over_the_limit"));
    // what was paid before is still answered with yes
    assert_eq!(r.pay(&s, 120, "a"), (200, json!({ "ok": true, "new": false })));
    assert_eq!((r.pay(&s, 30, "d").0, r.pay(&s, 30, "e").0), (200, 200));
    assert_eq!(error(&r.pay(&s, 1, "f")), (429, "over_the_limit"));
    assert_eq!(r.credit(), 5 * HOUR);
    // passes and new accounts have limits of their own
    let p = r.system(System { passes: true, create: true, longest_pass: 24 * HOUR, most_passes: 2, most_new: 1, ..called("Passes") });
    let pass = |mins: u64, reference: &str| error(&r.ask(&p, "/v1/add", json!({ "account": "kim@example.com", "pass_minutes": mins, "reference": reference }))).0;
    assert_eq!([pass(1441, "a"), pass(1440, "b"), pass(1440, "b"), pass(60, "c"), pass(60, "d"), pass(60, "c")], [429, 200, 200, 200, 429, 200]);
    let new = |login: &str| r.ask(&p, "/v1/create", json!({ "account": login, "name": "New", "pin": "86420" })).0;
    // (those that nobody was made for don't count)
    assert_eq!([new("kim@example.com"), new("a b"), new("kim@example.com")], [409, 400, 409]);
    assert_eq!([new("one@example.com"), new("two@example.com")], [200, 429]);
    // only from where it may come from
    assert_eq!(r.ask(&far, "/v1/hello", json!({})).0, 403);
    // so many requests in a minute
    let last = (0..12).map(|_| r.ask(&s, "/v1/hello", json!({}))).last().unwrap();
    assert_eq!(error(&last), (429, "wait"));
    r.p.remove(&s.id).unwrap();
    // nobody can come from here any more: the connection isn't even answered
    let mut c = TcpStream::connect(("127.0.0.1", r.p.port())).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    assert!(matches!(c.read(&mut [0; 1]), Ok(0) | Err(_)));
}

#[test]
fn one_system_leaves_room_for_the_others() {
    let r = Rig::new("room");
    let greedy = r.system(System { add: false, most_a_minute: 5, ..called("Greedy") });
    let keen = r.system(System { most_a_minute: 100, ..called("Keen") });
    let shop = r.system(called("Shop"));
    r.begin();
    // each stays open after its answer
    let mut held = vec![];
    let mut many = |of: &Theirs, n: usize, good: usize| {
        for i in 0..n {
            let (mut s, h) = (r.connect(), r.right(of, "/v1/hello", "{}"));
            let more: String = h.iter().map(|h| format!("{}: {}\r\n", h.0, h.1)).collect();
            let _ = write!(s, "POST /v1/hello HTTP/1.1\r\nHost: desk\r\n{more}Content-Length: 2\r\n\r\n{{}}").and_then(|()| s.flush());
            let mut b = [0; 4096];
            let got = s.read(&mut b).unwrap_or(0);
            let said = if i < good { "200" } else { "429" };
            assert!(String::from_utf8_lossy(&b[..got]).split(' ').nth(1) == Some(said), "{i}");
            held.push(s);
        }
        r.p.lines.known()
    };
    // one that asks too often is kept like a stranger
    let known = many(&greedy, 70, 5);
    assert!((1..=5).contains(&known), "{known}");
    // and one that may ask has a few
    let known = many(&keen, 30, 30) - known;
    assert!((1..=8).contains(&known), "{known}");
    assert_eq!(r.pay(&shop, 60, "a").0, 200);
}

#[test]
fn numbers_and_the_clock() {
    let mut r = Rig::new("clock");
    r.p = open(&r.dir, &r.d, shifted);
    let s = r.system(called("Shop"));
    let ask = |headers: &[(&'static str, String)]| {
        let r2 = http::Request::of("POST", "/v1/hello", headers, b"{}");
        r.p.change(|k| k.on = true).unwrap();
        r.p.answer(&r2, "127.0.0.1".parse().unwrap()).0.status
    };
    // signed ahead, as with a clock that is wrong over there: another start doesn't make it good a second time
    let early = sign(&s, "POST", "/v1/hello", shifted() + 200, "0123456789abcdeffedcba", "{}");
    assert_eq!((ask(&early), ask(&early)), (200, 403));
    {
        // (it is told to come again later, as one that signed just before the start would be, and its address isn't blamed)
        let p = open(&r.dir, &r.d, shifted);
        for _ in 0..30 {
            assert_eq!(p.answer(&http::Request::of("POST", "/v1/hello", &early, b"{}"), "127.0.0.1".parse().unwrap()).0.status, 429);
        }
        assert!(lock(&p.refused).is_empty());
        assert_eq!(p.noted(100).iter().filter(|l| l.4.starts_with("signed before the last start")).count(), 1);
    }
    let first = r.right(&s, "/v1/hello", "{}");
    assert_eq!(ask(&first), 200);
    // its number is forgotten once it is too old; a clock that is put back doesn't make it good again
    AHEAD.store(AWAY + 10, Ordering::SeqCst);
    assert_eq!(ask(&r.right(&s, "/v1/hello", "{}")), 200);
    AHEAD.store(0, Ordering::SeqCst);
    assert_eq!(ask(&first), 403);
    // nor does another start
    let p = Payments::open(r.dir.join("payments"), r.d.till(), r.p.web.clone());
    let r2 = http::Request::of("POST", "/v1/hello", &first, b"{}");
    assert_eq!(p.answer(&r2, "127.0.0.1".parse().unwrap()).0.status, 429);
    // what is over isn't kept, however many there were
    AHEAD.store(AWAY + 20, Ordering::SeqCst);
    r.p.change(|k| k.systems[0].most_a_minute = 1000).unwrap();
    for _ in 0..200 {
        assert_eq!(ask(&r.right(&s, "/v1/hello", "{}")), 200);
    }
    AHEAD.store(4 * AWAY, Ordering::SeqCst);
    assert_eq!(ask(&r.right(&s, "/v1/hello", "{}")), 200);
    let all = lock(&r.p.lately);
    assert_eq!((all[&s.id].numbers.len(), all[&s.id].by_time.len()), (1, 1));
    drop(all);
    AHEAD.store(0, Ordering::SeqCst);
}

#[test]
fn addresses_and_networks() {
    let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let a = |s: &str| s.parse::<IpAddr>().unwrap();
    assert!(is_in(&[], a("1.2.3.4")));
    let l = list(&["203.0.113.7", "198.51.100.0/24", "2001:db8::/32"]);
    for (from, there) in [("203.0.113.7", true), ("203.0.113.8", false), ("198.51.100.200", true), ("198.51.101.1", false), ("2001:db8:1::5", true), ("2001:db9::1", false), ("::ffff:203.0.113.7", true)] {
        assert_eq!(is_in(&l, a(from)), there, "{from}");
    }
    // one that can't be read lets nobody in
    assert!(!is_in(&list(&["x"]), a("1.2.3.4")) && !is_in(&list(&["1.2.3.4/33"]), a("1.2.3.4")));
    assert_eq!(dialog::addresses("1.2.3.4, 10.0.0.0/8\n::1"), Ok(list(&["1.2.3.4", "10.0.0.0/8", "::1"])));
    assert_eq!(dialog::addresses("1.2.3.4, shop.example"), Err("shop.example".into()));
}

#[test]
fn a_deleted_customer_goes_out_of_the_log() {
    let r = Rig::new("former");
    let s = r.system(System { read: true, create: true, ..called("Shop") });
    let bo = r.d.customers().add("Bo").unwrap();
    r.d.accounts().set_login(&bo, Some("bokim@example.com"), Some("4711")).unwrap();
    r.d.accounts().set_login(&r.kim, Some("Kimmy"), None).unwrap();
    r.begin();
    let ask = |path: &str, account: &str, reference: &str| r.ask(&s, path, json!({ "account": account, "credit_minutes": 60, "reference": reference })).0;
    assert_eq!(ask("/v1/balance", "KIMMY", ""), 200);
    r.d.accounts().set_login(&r.kim, Some("kim@example.com"), None).unwrap();
    assert_eq!(ask("/v1/balance", "Kim@Example.com", ""), 200);
    assert_eq!(ask("/v1/add", "kim@example.com", "order-7-KIM@example.com"), 200);
    assert_eq!(ask("/v1/add", "bokim@example.com", "order-8"), 200);
    let file = r.dir.join("payments/requests.log");
    // one that can't be read stays as it is
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"half of a l\n").unwrap();
    let logins = r.d.accounts().logins_of(&r.kim);
    r.p.forget(&logins).unwrap();
    r.d.drop_customer(&r.kim).unwrap();
    r.p.forget(&logins).unwrap();
    // the system still asks for them
    assert_eq!(ask("/v1/balance", "kim@example.com", ""), 404);
    let has = |p: &Payments| {
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("half of a l"));
        let small = text.to_lowercase().replace("bokim@example.com", "");
        assert!(!small.contains("kim"), "{text}");
        assert!(!std::fs::read_to_string(r.dir.join("payments/former.json")).unwrap().contains("kim"));
        p.noted(100).into_iter().rev().map(|l| (l.3, l.4)).collect::<Vec<_>>()
    };
    let l = |what: &str, said: &str| (what.to_string(), said.to_string());
    let mut all = vec![l("balance: \u{1}", "ok"), l("balance: \u{1}", "ok"), l("add: \u{1}, 1 h, order-7-\u{1}", "ok"), l("add: bokim@example.com, 1 h, order-8", "ok"), l("balance: \u{1}", "unknown_account")];
    assert_eq!(has(&r.p), all);
    // also after another start
    let p = open(&r.dir, &r.d, clock);
    p.note("127.0.0.1".parse().unwrap(), "Shop", "add: kimmy, 1 h, 9", "unknown_account");
    all.push(l("add: \u{1}, 1 h, 9", "unknown_account"));
    assert_eq!(has(&p), all);
    // somebody who has that name from now on is written down like everybody
    r.d.accounts().set_login(&bo, Some("kimmy"), None).unwrap();
    p.note("127.0.0.1".parse().unwrap(), "Shop", "balance: kimmy", "ok");
    assert_eq!(p.noted(1)[0].3, "balance: kimmy");
}
