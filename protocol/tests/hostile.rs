//! A station that does what no station does, against the desk.
mod left;
use pogue_arcade_protocol::keys::Keys;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::{update::sha256, wire};
use serde_json::{json, Value};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn by() -> Instant {
    Instant::now() + Duration::from_secs(30)
}
fn dir(name: &str) -> PathBuf {
    let d = left::temp("pogue-arcade-hostile-").join(format!("pogue-arcade-hostile-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("desk")).unwrap();
    d
}
fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A desk that has this station on its list. `says`: what it answers beside its status, and what it says of its games.
fn against(name: &str, says: impl Fn(&[u8]) -> (Value, Value) + Send + Sync + 'static) -> (Console, PathBuf) {
    let d = dir(name);
    let keys = Keys::make().unwrap();
    let hex: String = keys.public.iter().map(|b| format!("{b:02x}")).collect();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::write(d.join("desk/stations.json"), json!([{"key": hex, "name": "False", "addr": l.local_addr().unwrap().to_string()}]).to_string()).unwrap();
    let says = Arc::new(says);
    std::thread::spawn(move || for mut s in l.incoming().flatten() {
        let (keys, says) = (keys.clone(), says.clone());
        std::thread::spawn(move || -> std::io::Result<()> {
            wire::greeted(&mut s, by())?;
            let mut c = wire::answer_talk(s, &keys, |_| true, by())?;
            loop {
                let r = c.read_bytes(by())?;
                let (mut a, contents) = says(&r);
                if a.get("piece").is_none() {
                    a["status"] = json!({"protocol": 1, "name": "False", "version": "1", "state": "free", "left_secs": 0, "game": null, "session": null, "previous": null, "now": {"start": "s", "ms": 1}, "contents": contents, "events": contents["log"]});
                    for (k, v) in contents["status"].as_object().into_iter().flatten() {
                        a["status"][k] = v.clone();
                    }
                } else {
                    a = a["piece"].clone();
                }
                c.send(&a)?;
            }
        });
    });
    (Console::open(&d.join("desk"), "desk", Arc::new(|| {})).unwrap(), d)
}

#[test]
fn games_with_endless_names() {
    let asked = Arc::new(AtomicU64::new(0));
    let n = asked.clone();
    let (c, d) = against("names", move |r| {
        let r: Value = serde_json::from_slice(r).unwrap();
        let a = if r["ask"] == "games" {
            n.fetch_add(1, SeqCst);
            json!({"games": {"from": r["from"], "of": 10_000, "list": [{"id": "x".repeat(60_000), "title": "", "kind": "", "size": 1, "shown": true, "sent": true}]}})
        } else {
            json!({"settings": []})
        };
        (a, json!({"version": 1, "rev": 7}))
    });
    until("asked", || c.stations()[0].games.is_some());
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((c.stations()[0].games.as_ref().unwrap().len(), asked.load(SeqCst)), (0, 1));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn it_wants_the_same_one_for_ever() {
    const SIZE: usize = 300_000;
    let (got, plan) = (Arc::new(AtomicU64::new(0)), Mutex::new((String::new(), String::new(), 0u64)));
    let n = got.clone();
    let (c, d) = against("ever", move |r| {
        let mut p = plan.lock().unwrap();
        let mut a = json!({"settings": [], "games": {"from": 0, "of": 0, "list": []}});
        match serde_json::from_slice::<Value>(r) {
            Ok(r) if r["ask"] == "send" => (p.0, p.1) = (r["id"].as_str().unwrap().into(), r["bundles"][0]["sha256"].as_str().unwrap().into()),
            Ok(_) => {}
            // a piece: one byte that says so, the checksum, where it begins
            Err(_) => {
                let len = r.len() as u64 - 41;
                n.fetch_add(len, SeqCst);
                let have = p.2 + len;
                p.2 = if have >= SIZE as u64 { 0 } else { have };
                a = json!({"piece": {"have": have}});
            }
        }
        (a, json!({"version": 1, "rev": 7, "plan": p.0, "step": "receiving", "wants": {"sha256": p.1, "have": 0}}))
    });
    let file = d.join("a.pogue");
    std::fs::write(&file, vec![5u8; SIZE]).unwrap();
    let (sum, size) = sha256(&file).unwrap();
    until("connected", || c.stations()[0].takes_games());
    c.send_games(&c.stations()[0].key, "a", vec![Load { bundle: Bundle { sha256: sum, size, title: "A".into() }, file }]);
    until("given up", || c.stations()[0].games_refused == Some(("a".into(), Why::WrongFile)));
    assert_eq!(got.load(SeqCst), 3 * SIZE as u64);
    let _ = std::fs::remove_dir_all(d);
}

/// The same, but it breaks off each time all of it has come: what it was given before counts all the same.
#[test]
fn it_breaks_off_and_wants_it_again() {
    const SIZE: usize = 300_000;
    let (got, plan) = (Arc::new(AtomicU64::new(0)), Mutex::new((String::new(), String::new(), 0u64)));
    let n = got.clone();
    let (c, d) = against("breaks", move |r| {
        let mut p = plan.lock().unwrap();
        let mut a = json!({"settings": [], "games": {"from": 0, "of": 0, "list": []}});
        match serde_json::from_slice::<Value>(r) {
            Ok(r) if r["ask"] == "send" => (p.0, p.1) = (r["id"].as_str().unwrap().into(), r["bundles"][0]["sha256"].as_str().unwrap().into()),
            Ok(_) => {}
            Err(_) => {
                let len = r.len() as u64 - 41;
                n.fetch_add(len, SeqCst);
                p.2 += len;
                if p.2 >= SIZE as u64 {
                    p.2 = 0;
                    drop(p);
                    // the connection ends without a word
                    std::panic::resume_unwind(Box::new(()));
                }
                a = json!({"piece": {"have": p.2}});
            }
        }
        (a, json!({"version": 1, "rev": 7, "plan": p.0, "step": "receiving", "wants": {"sha256": p.1, "have": 0}}))
    });
    let file = d.join("a.pogue");
    std::fs::write(&file, vec![5u8; SIZE]).unwrap();
    let (sum, size) = sha256(&file).unwrap();
    until("connected", || c.stations()[0].takes_games());
    c.send_games(&c.stations()[0].key, "a", vec![Load { bundle: Bundle { sha256: sum, size, title: "A".into() }, file }]);
    until("given up", || c.stations()[0].games_refused == Some(("a".into(), Why::WrongFile)));
    assert_eq!(got.load(SeqCst), 3 * SIZE as u64);
    let _ = std::fs::remove_dir_all(d);
}

/// The setup file is ended while a station takes its time to answer.
#[test]
fn too_late_to_be_added() {
    use sha2::Digest;
    let d = dir("late");
    let c = Arc::new(Console::open(&d.join("desk"), "desk", Arc::new(|| {})).unwrap());
    let soon = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600;
    let (id, given) = c.new_setup(soon, None, false).unwrap();
    let given: Value = serde_json::from_slice(&given).unwrap();
    let bytes = |k: &str| -> [u8; 32] { std::array::from_fn(|i| u8::from_str_radix(&given[k].as_str().unwrap()[2 * i..2 * i + 2], 16).unwrap()) };
    let desk = bytes("desk");
    let psk: [u8; 32] = sha2::Sha256::new().chain_update(b"pogue-arcade setup key").chain_update(bytes("secret")).chain_update(desk).finalize().into();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let c2 = c.clone();
    let joined = std::thread::spawn(move || c2.join_at(&addr));
    let (mut s, _): (TcpStream, _) = l.accept().unwrap();
    wire::greeted(&mut s, by()).unwrap();
    let (mut s, _) = wire::answer_join(s, &Keys::make().unwrap(), &psk, &desk, "Late", by()).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    c.end_setup(&id).unwrap();
    s.send(&json!({"protocol": 1, "name": "Late"})).unwrap();
    assert!(!joined.join().unwrap());
    assert!(c.stations().is_empty() && c.events().is_empty());
    let _ = std::fs::remove_dir_all(d);
}

/// Its log has no end, its numbers go back and its texts are too long, and it says what only a desk can.
#[test]
fn a_log_without_end() {
    use pogue_arcade_protocol::events::What;
    let n = AtomicU64::new(0);
    let (c, d) = against("log", move |r| {
        let r: Value = serde_json::from_slice(r).unwrap();
        let mut a = json!({});
        if r["ask"] == "events" {
            let i = n.fetch_add(1, SeqCst);
            let long = |c: &str| c.repeat(300);
            let mut list: Vec<Value> = (0..30).map(|k| json!({"n": k + 1, "ago_ms": if k == 0 { u64::MAX } else { k }, "session": long("s"), "player": format!("\u{202e}{}\n", long("p")),
                "what": {"what": "left", "host": long("h"), "game": long("g")}})).collect();
            list.push(json!({"n": 1, "ago_ms": 0, "session": "", "player": "", "what": {"what": "paused"}}));
            list.push(json!({"n": 61, "ago_ms": 0, "session": "", "player": "", "what": {"what": "station_removed"}}));
            a["events"] = json!({"era": format!("e{i}"), "lost": u64::MAX, "list": list});
        }
        (a, json!({"version": 9, "log": {"era": "e", "last": u64::MAX}}))
    });
    let count = || c.log().read(|l| l.len());
    until("a lot", || count() > 5900);
    std::thread::sleep(Duration::from_secs(3));
    assert!(count() < 6200, "{}", count());
    c.log().read(|l| for e in l {
        assert!(e.session.len() <= 64 && e.player.chars().all(|c| c == 'p') && e.player.len() <= 64);
        match &e.what {
            What::Left { host, game } => assert_eq!((host.len(), game.len()), (64, 200)),
            What::Lost { .. } | What::Other { .. } => {}
            w => panic!("{w:?}"),
        }
    });
    assert!(c.stations()[0].link == Link::Connected);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn updated_again_and_again() {
    use pogue_arcade_protocol::events::What;
    let n = Arc::new(AtomicU64::new(0));
    let m = n.clone();
    let (c, d) = against("flips", move |r| {
        let r: Value = serde_json::from_slice(r).unwrap();
        let i = if r["ask"] == "status" { m.fetch_add(1, SeqCst) } else { m.load(SeqCst) };
        (json!({"parts": []}), json!({"status": {"contents": null, "update": {"version": 9, "rev": 1, "plan": "p", "install": true, "step": if i % 2 == 0 { "waiting" } else { "done" }, "have": 0, "size": 0}}}))
    });
    until("some of it", || n.load(SeqCst) > 9);
    assert_eq!(c.log().read(|l| l.iter().filter(|e| e.what == What::Updated).count()), 1);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn numbers_at_the_end() {
    let (c, d) = against("numbers", |_| (json!({}), json!({"status": {
        "contents": {"version": 1, "have": u64::MAX, "size": u64::MAX, "of": 1, "done": 9}, "now": {"start": "s", "ms": u64::MAX}, "left_secs": u64::MAX,
        "session": {"id": "x".repeat(5000), "age_secs": u64::MAX, "given_secs": u64::MAX, "idle_secs": u64::MAX}, "previous": {"id": "y".repeat(5000), "given_secs": u64::MAX, "ago_secs": u64::MAX}}})));
    until("there", || c.stations()[0].status.is_some());
    let v = &c.stations()[0];
    let s = v.status.as_ref().unwrap();
    let (x, p) = (s.session.as_ref().unwrap(), s.previous.as_ref().unwrap());
    assert!(x.id.len() == 64 && p.id.len() == 64 && [x.age_secs, x.given_secs, x.idle_secs, p.given_secs, p.ago_secs, s.left_secs, v.left_secs].iter().all(|n| *n < 1 << 40));
    let g = s.contents.as_ref().unwrap();
    assert!(g.have.checked_mul(100).is_some() && g.done <= g.of);
    assert!(c.give(&v.key, None, Command::Lock));
    let _ = std::fs::remove_dir_all(d);
}
