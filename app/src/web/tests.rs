//! The page for phones against those who mean it harm, and against bad luck.
use super::*;
use crate::{App, Window};
use pogue_arcade_protocol::{message::State, station::*};
use std::io::{Read, Write};

#[derive(Default)]
struct Room(Mutex<Vec<String>>);
impl Station for Room {
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {}
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, t: &str) { self.0.lock().unwrap().push(t.into()); }
    fn game(&self) -> Option<String> { None }
}
type Tls = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;
struct Rig { dir: PathBuf, w: Window, web: Arc<Web>, ctx: egui::Context, port: u16, ca: Vec<u8> }
fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() { assert!(t.elapsed() < Duration::from_secs(25), "never: {what}"); std::thread::sleep(Duration::from_millis(20)); }
}
const PW: &str = "long password";
fn rig(name: &str) -> Rig {
    let dir = std::env::temp_dir().join(format!("pogue-manager-web-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    std::fs::write(dir.join("app/settings.json"), r#"{"language":"en","sound":false}"#).unwrap();
    let ctx = egui::Context::default();
    let from = Some(dir.join("net").display().to_string());
    let app = App::with(&ctx, &dir.join("app"), from.clone(), from).unwrap();
    let web = app.web.clone();
    let w = Window::new(app, &ctx);
    web.set_password(PW).unwrap();
    lock(&web.kept).port = 0;
    web.turn(true, 0);
    wait("running", || web.is_running());
    let port = web.port();
    let ca = lock(&web.authority).as_ref().unwrap().der().to_vec();
    Rig { dir, w, web, ctx, port, ca }
}
impl Rig {
    fn tls(&self) -> std::io::Result<Tls> {
        let c = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.ca.clone().into()).unwrap();
        let c = Arc::new(c.with_root_certificates(roots).with_no_client_auth());
        let s = TcpStream::connect(("127.0.0.1", self.port))?;
        s.set_read_timeout(Some(Duration::from_secs(8)))?;
        let mut s = rustls::StreamOwned::new(rustls::ClientConnection::new(c, "127.0.0.1".try_into().unwrap()).unwrap(), s);
        s.flush()?;
        Ok(s)
    }
    fn put(&self, s: &mut Tls, what: &str, body: &Value, cookie: &str) {
        let h = format!("127.0.0.1:{}", self.port);
        let b = body.to_string();
        s.write_all(format!("POST /api/{what} HTTP/1.1\r\nHost: {h}\r\nOrigin: https://{h}\r\nX-Pogue: 1\r\nContent-Type: application/json\r\nCookie: {COOKIE}={cookie}\r\nContent-Length: {}\r\n\r\n{b}", b.len()).as_bytes()).unwrap();
        s.flush().unwrap();
    }
    fn take(s: &mut Tls) -> std::io::Result<(String, Value)> {
        let mut all = vec![];
        let mut b = [0u8; 65536];
        loop {
            if let Some(n) = all.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&all[..n]).to_string();
                let len: usize = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).unwrap().parse().unwrap();
                if all.len() >= n + 4 + len { return Ok((head, serde_json::from_slice(&all[n + 4..]).unwrap_or_default())); }
            }
            let n = s.read(&mut b)?;
            if n == 0 { return Err(std::io::ErrorKind::UnexpectedEof.into()); }
            all.extend_from_slice(&b[..n]);
        }
    }
    fn ask(&self, what: &str, body: Value, cookie: &str) -> Value {
        let mut s = self.tls().unwrap();
        self.put(&mut s, what, &body, cookie);
        Rig::take(&mut s).unwrap().1
    }
    fn phone(&self) -> String { let l = self.web.invite(); self.web.join(&l, PW, "Kim").unwrap() }
    fn station(&self, name: &str) -> (Arcade, Arc<Room>, String) {
        let room = Arc::new(Room::default());
        let a = Arcade::start(Options { port: 0, announce: false, ..Options::new(self.dir.join(name), name, "1") }, room.clone()).unwrap();
        let Pairing::Code { code, .. } = a.start_pairing() else { panic!() };
        let rx = self.w.app().console.pair_later(format!("127.0.0.1:{}", a.port()), code);
        rx.recv().unwrap().map_err(|_| "pair").unwrap();
        self.until("connected", |v| v["stations"][0]["connected"] == true);
        let id = self.look()["stations"][0]["id"].as_str().unwrap().to_string();
        (a, room, id)
    }
    fn look(&self) -> Value { let mut a = self.w.app(); a.go_on(&self.ctx); a.from_phone(&self.ctx, "", "look", &json!({})).unwrap() }
    fn until(&self, what: &str, f: impl Fn(&Value) -> bool) { wait(what, || f(&self.look())) }
}
impl Drop for Rig { fn drop(&mut self) { self.web.stop(); let _ = std::fs::remove_dir_all(&self.dir); } }

#[test]
fn strangers_dont_shut_a_phone_out() {
    let r = rig("lines");
    let c = r.phone();
    let mut own = r.tls().unwrap();
    r.put(&mut own, "look", &json!({}), &c);
    Rig::take(&mut own).unwrap();
    let mut held = vec![];
    for _ in 0..100 {
        let mut s = r.tls().unwrap();
        let _ = s.write_all(b"GET /x HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        held.push(s);
    }
    assert!(lock(&r.web.lines.all).len() <= MOST_FROM_ONE + 1);
    // the one that is signed in keeps its connection, and gets another
    r.put(&mut own, "look", &json!({}), &c);
    assert!(Rig::take(&mut own).is_ok());
    assert!(r.ask("look", json!({}), &c)["stations"].is_array());
}

#[test]
fn nothing_is_done_once_it_is_off_or_signed_out() {
    let r = rig("off");
    let c = r.phone();
    let (one, _, id) = r.station("PC 1");
    let start = json!({ "what": "start", "minutes": 15, "to": [{ "id": id, "session": "" }] });
    // the order waits while the desk's window is drawn, and meanwhile all are signed out
    let mut s = r.tls().unwrap();
    {
        let _app = r.w.app();
        r.put(&mut s, "give", &start, &c);
        std::thread::sleep(Duration::from_millis(400));
        r.web.sign_out(None).unwrap();
    }
    assert!(Rig::take(&mut s).unwrap().0.contains(" 401 "));
    let c = r.phone();
    let mut s = r.tls().unwrap();
    r.put(&mut s, "look", &json!({}), &c);
    Rig::take(&mut s).unwrap();
    r.web.turn(false, 0);
    r.put(&mut s, "give", &start, &c);
    assert!(Rig::take(&mut s).is_err());
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(one.status().state, State::Free);
}

#[test]
fn twice_and_to_another_visitor() {
    let r = rig("twice");
    let c = r.phone();
    let (one, room, id) = r.station("PC 1");
    let to = |session: &Value| json!([{ "id": id, "session": session }]);
    r.ask("give", json!({ "what": "start", "minutes": 15, "to": to(&json!("")) }), &c);
    r.until("playing", |v| v["stations"][0]["session"] != "" && v["stations"][0]["waiting"] == false);
    std::thread::sleep(Duration::from_secs(1));
    let old = r.look()["stations"][0]["session"].clone();
    let add = json!({ "what": "add", "minutes": 60, "to": to(&old) });
    assert_eq!(r.ask("give", add.clone(), &c), json!({}));
    assert!(r.ask("give", add, &c)["error"].as_str().unwrap().contains("a moment ago"));
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(one.status().session.unwrap().given_secs, 4500);
    r.ask("give", json!({ "what": "new", "minutes": 15, "to": to(&old) }), &c);
    r.until("another", |v| v["stations"][0]["session"] != "" && v["stations"][0]["session"] != old);
    assert!(r.ask("message", json!({ "text": "for the last visitor", "to": to(&old) }), &c)["error"].is_string());
    std::thread::sleep(Duration::from_millis(500));
    assert!(room.0.lock().unwrap().is_empty());
}

#[test]
fn wrong_passwords_are_nobody_elses_trouble() {
    let r = rig("tries");
    let (lost, own) = (r.phone(), r.phone());
    lock(&r.web.kept).phones.iter_mut().for_each(|p| p.used -= ASLEEP + 60);
    let link = r.web.invite();
    for _ in 0..MOST_WRONG {
        assert!(r.ask("wake", json!({ "password": "guess" }), &lost)["error"].is_string());
        assert!(r.ask("join", json!({ "link": link, "password": "guess" }), "")["error"].is_string());
    }
    // neither has another try, not even with the right one
    r.ask("wake", json!({ "password": PW }), &lost);
    assert_eq!(r.ask("hello", json!({}), &lost)["state"], "out");
    assert!(r.web.is_invited(&link) && r.web.join(&link, PW, "x").is_err() && !r.web.is_invited(&link));
    // and the others don't wait
    assert_eq!(r.ask("wake", json!({ "password": PW }), &own), json!({}));
    let _ = r.phone();
}

#[test]
fn what_wasnt_saved_is_said() {
    let r = rig("unsaved");
    let _ = r.phone();
    std::fs::create_dir_all(r.dir.join("app/web/web.new/x")).unwrap();
    assert!(r.web.sign_out(None).is_err() && r.web.unsaved().is_some() && r.web.set_password("another one").is_err());
    std::fs::remove_dir_all(r.dir.join("app/web/web.new")).unwrap();
    r.web.sign_out(None).unwrap();
    assert!(r.web.unsaved().is_none() && Web::open(r.dir.join("app/web")).phones().is_empty());
}

#[test]
fn signed_out_while_it_joins() {
    let r = rig("race");
    for n in 0..5 {
        let link = r.web.invite();
        let k = lock(&r.web.kept);
        let w = r.web.clone();
        let t = std::thread::spawn(move || w.join(&link, PW, "late"));
        std::thread::sleep(Duration::from_millis(300 * n));
        drop(k);
        r.web.sign_out(None).unwrap();
        let _ = t.join().unwrap();
        // it came before or not at all
        assert!(r.web.phones().is_empty() || { r.web.sign_out(None).unwrap(); r.web.phones().is_empty() });
    }
}

#[test]
fn a_certificate_for_what_it_can_be_for() {
    let r = rig("cert");
    let a = lock(&r.web.authority).clone().unwrap();
    // an address of the internet in it would make it wrong for all
    a.sign(&["127.0.0.1".parse().unwrap(), "2001:db8:1::5".parse().unwrap()]).unwrap();
    assert!(r.ask("hello", json!({}), "")["state"] == "out");
    let local = |a: &str| cert::is_local(a.parse().unwrap());
    assert!(["10.1.2.3", "172.31.0.1", "192.168.1.1", "fd00::1", "fe80::1", "::ffff:10.0.0.1"].iter().filter(|a| local(a)).count() == 5);
    assert!(!["172.32.0.1", "8.8.8.8", "2001:db8::1", "192.169.0.1"].iter().any(|a| local(a)));
    // one made with a wrong clock ended long ago, or begins one day
    let d = r.dir.join("other");
    std::fs::create_dir_all(&d).unwrap();
    let old = Authority::open_at(&d, "desk", 1000).unwrap().der().to_vec();
    let new = Authority::open(&d, "desk").unwrap().der().to_vec();
    use rustls::pki_types::{pem::PemObject, CertificateDer};
    assert_eq!(CertificateDer::from_pem_slice(Authority::open(&d, "desk").unwrap().pem().as_bytes()).unwrap().as_ref(), new);
    assert!(old != new && Authority::open(&d, "desk").unwrap().der() == new);
    assert!(Authority::open_at(&d, "desk", 5_000_000_000).unwrap().der() != new);
}

#[test]
fn odd_orders_for_the_log() {
    let r = rig("log");
    let c = r.phone();
    assert!(r.ask("log", json!({ "skip": u64::MAX }), &c)["lines"].is_array());
    assert!(r.ask("log", json!({ "skip": -1, "find": 7, "id": [] }), &c)["lines"].is_array() && !r.w.0.is_poisoned());
}

#[test]
fn nothing_is_said_twice() {
    let r = rig("same");
    let c = r.phone();
    let mut s = r.tls().unwrap();
    // a phone that is used gets its cookie again, for the browser to keep it longer: not each time
    r.put(&mut s, "look", &json!({}), &c);
    let (head, first) = Rig::take(&mut s).unwrap();
    assert!(head.contains(&format!("Set-Cookie: {COOKIE}={c}; ")) && head.contains(&format!("Max-Age={FORGOTTEN}")) && first["rev"].is_string(), "{head}");
    r.put(&mut s, "look", &json!({ "rev": first["rev"], "ends": first["ends"] }), &c);
    let (head, again) = Rig::take(&mut s).unwrap();
    assert!(!head.contains("Set-Cookie") && again == json!({ "same": true }), "{head} {again}");
    assert!(r.ask("look", json!({ "rev": "another", "ends": [] }), &c)["stations"].is_array());
    let log = r.ask("log", json!({}), &c);
    assert_eq!(r.ask("log", json!({ "rev": log["rev"] }), &c), json!({ "same": true }));
    // the page's own files are kept by the browser for as long as they are the same
    let get = |more: &str| {
        let mut s = r.tls().unwrap();
        s.write_all(format!("GET /page.js HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{more}\r\n", r.port).as_bytes()).unwrap();
        s.flush().unwrap();
        Rig::take(&mut s).unwrap().0
    };
    let head = get("");
    let tag = head.lines().find_map(|l| l.strip_prefix("ETag: ")).unwrap().to_string();
    assert!(head.starts_with("HTTP/1.1 200") && get(&format!("If-None-Match: {tag}\r\n")).starts_with("HTTP/1.1 304 ") && get("If-None-Match: \"0\"\r\n").starts_with("HTTP/1.1 200"));
}

#[test]
fn nobody_waits_for_ever() {
    let r = rig("all at once");
    let c = r.phone();
    let (_one, _, id) = r.station("PC 1");
    let end = Instant::now() + Duration::from_secs(6);
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| while Instant::now() < end {
                let Ok(mut t) = r.tls() else { continue };
                for w in ["look", "hello", "log", "station", "updates", "games"] {
                    r.put(&mut t, w, &json!({ "id": id }), &c);
                    if Rig::take(&mut t).is_err() {
                        break;
                    }
                }
            });
        }
        s.spawn(|| while Instant::now() < end {
            let mut a = r.w.app();
            a.links = None;
            a.go_on(&r.ctx);
            let _ = (a.web.phones(), a.web.addresses(), a.web.invite(), a.web.fingerprint());
        });
        s.spawn(|| while Instant::now() < end {
            let _ = (r.web.find_addrs(), r.web.port(), r.web.link("k", "127.0.0.1:1".parse().ok()));
        });
    });
}

/// It takes customers, and nothing is saved there.
#[derive(Default)]
struct Club(Mutex<Option<std::sync::Weak<Arcade>>>);
impl Station for Club {
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {}
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> { None }
    fn prepares(&self) -> bool { true }
    fn customers(&self) -> bool { true }
    fn prepare(&self, session: &str, _: How) { self.0.lock().unwrap().as_ref().unwrap().upgrade().unwrap().session_ready(session); }
}

#[test]
fn customers_from_a_phone() {
    let r = rig("club");
    let make = |name: &str| {
        let c = Arc::new(Club::default());
        let a = Arc::new(Arcade::start(Options { port: 0, announce: false, ..Options::new(r.dir.join(name), name, "1") }, c.clone()).unwrap());
        *c.0.lock().unwrap() = Some(Arc::downgrade(&a));
        let Pairing::Code { code, .. } = a.start_pairing() else { panic!() };
        r.w.app().console.pair(&format!("127.0.0.1:{}", a.port()), &code).unwrap();
        a
    };
    let (_a, _b) = (make("PC 1"), make("PC 2"));
    let is = |v: &Value, n: usize| v["stations"][n].clone();
    r.until("both", |v| (0..2).all(|n| is(v, n)["takes"] == true));
    let c = r.phone();
    let to = |n: usize| { let s = is(&r.look(), n); json!([{ "id": s["id"], "session": s["session"] }]) };
    assert!(r.ask("give", json!({ "what": "start", "to": to(0), "minutes": 30 }), &c).get("error").is_none());
    r.until("plays", |v| is(v, 0)["can_lock"] == true);
    // without a name, and by somebody who doesn't exist
    assert!(r.ask("keep", json!({ "to": to(0), "name": "  " }), &c)["error"].is_string());
    assert!(r.ask("keep", json!({ "to": to(0), "customer": "../../x" }), &c)["error"].is_string());
    r.ask("hold", json!({ "to": to(0) }), &c);
    assert_eq!(r.ask("keep", json!({ "to": to(0), "name": "Mia" }), &c), json!({}));
    r.until("theirs", |v| is(v, 0)["customer"]["name"] == "Mia");
    let list = r.ask("customers", json!({ "find": "MI" }), &c);
    let id = list["customers"][0]["id"].clone();
    assert_eq!((list["customers"].as_array().unwrap().len(), &list["customers"][0]["name"]), (1, &json!("Mia")));
    // twice, and at two places
    assert!(r.ask("keep", json!({ "to": to(0), "name": "Mia" }), &c)["error"].is_string());
    std::thread::sleep(Duration::from_millis(1100));
    let give = |n: usize, more: Value| { let mut b = json!({ "what": "start", "to": to(n), "minutes": 30, "customer": id }); b.as_object_mut().unwrap().extend(more.as_object().unwrap().clone()); r.ask("give", b, &c) };
    assert!(give(1, json!({}))["error"].as_str().unwrap().contains("Mia is playing at PC 1"));
    assert!(give(1, json!({ "all_the_same": true }))["error"].is_string());
    let page = r.ask("customer", json!({ "id": id }), &c);
    assert!(page["name"] == "Mia" && page["at"] == "Is at PC 1 now" && page["figures"].as_array().unwrap().len() >= 5, "{page}");
    r.ask("give", json!({ "what": "end", "to": to(0) }), &c);
    r.until("ended", |v| is(v, 0)["session"] == "" && is(v, 0)["customer"].is_null());
    r.until("free to go", |_| r.w.app().console.customers().is_at(id.as_str().unwrap()).is_none());
    assert_eq!(give(1, json!({})), json!({}));
    r.until("at the other", |v| is(v, 1)["customer"]["name"] == "Mia" && is(v, 1)["can_lock"] == true);
    // without a limit, and with one again
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(r.ask("give", json!({ "what": "start", "to": to(0), "minutes": 30, "unlimited": true }), &c), json!({}));
    r.until("no limit", |v| is(v, 0)["unlimited"] == true && is(v, 0)["can_lock"] == true);
    r.ask("give", json!({ "what": "lock", "to": to(0) }), &c);
    r.until("locked", |v| is(v, 0)["can_unlock"] == true);
    r.ask("give", json!({ "what": "unlock", "to": to(0) }), &c);
    r.until("goes on", |v| is(v, 0)["unlimited"] == true && is(v, 0)["can_lock"] == true);
    r.ask("give", json!({ "what": "time", "to": to(0), "minutes": 10 }), &c);
    r.until("ten minutes", |v| is(v, 0)["unlimited"] == false && (590..=600).contains(&is(v, 0)["left"].as_u64().unwrap()));
}
