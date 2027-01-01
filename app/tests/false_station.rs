//! A false station against the app itself: nothing goes on without end.
#[path = "../../protocol/tests/left/mod.rs"]
mod left;
use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pogue_arcade_protocol::{keys::Keys, update::sha256, wire};
use serde_json::{json, Value};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn run(name: &str, says: impl Fn(&Value, u32, &Mutex<String>) -> Value + Send + Sync + 'static) -> (Harness<'static>, Arc<AtomicU32>, std::path::PathBuf) {
    let d = left::temp("pogue-manager-false-").join(format!("pogue-manager-false-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let put = |p: &str, b: &[u8]| { let p = d.join(p); std::fs::create_dir_all(p.parent().unwrap()).unwrap(); std::fs::write(p, b).unwrap(); };
    let data = vec![3u8; if name == "doubt" { 60_000_000 } else { 3_000_000 }];
    put("net/github.com/r", &data);
    let sum = sha256(&d.join("net/github.com/r")).unwrap().0;
    put("net/raw.githubusercontent.com/geoffwoollams/ps2-pogue/main/downloads_ps2.txt", format!("runtime v0.2 {sum} 0 https://github.com/r\n").as_bytes());
    pogue_manager::sign_folder(&d.join("net"));
    put("app/settings.json", br#"{"language":"en","sound":false}"#);
    let keys = Keys::make().unwrap();
    let hex: String = keys.public.iter().map(|b| format!("{b:02x}")).collect();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    for f in ["app/stations.json", "app/arcade/stations.json"] {
        put(f, json!([{"key": hex, "name": "False", "addr": addr.to_string()}]).to_string().as_bytes());
    }
    let (n, updates, plan) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU32::new(0)), Arc::new(Mutex::new(String::new())));
    let (says, u) = (Arc::new(says), updates.clone());
    std::thread::spawn(move || for mut s in l.incoming().flatten() {
        let (keys, says, n, u, plan) = (keys.clone(), says.clone(), n.clone(), u.clone(), plan.clone());
        std::thread::spawn(move || -> std::io::Result<()> {
            let by = || Instant::now() + Duration::from_secs(60);
            wire::greeted(&mut s, by())?;
            let mut c = wire::answer_talk(s, &keys, |_| true, by())?;
            loop {
                let r: Value = c.read(by())?;
                if r["ask"] == "update" {
                    u.fetch_add(1, SeqCst);
                    *plan.lock().unwrap() = r["id"].as_str().unwrap().into();
                }
                let mut a = json!({"status": {"protocol": 1, "name": "False", "version": "1", "state": "free", "left_secs": 0, "game": null, "session": null, "previous": null, "now": {"start": "s", "ms": 1}, "update": says(&r, n.fetch_add(1, SeqCst) as u32, &plan)}});
                match r["ask"].as_str().unwrap() {
                    "update" => a["have"] = r["items"].as_array().unwrap().iter().map(|i| i["size"].clone()).collect(),
                    "parts" => a["parts"] = json!([{"name": "ps2/runtime", "version": "v0.1"}]),
                    _ => {}
                }
                c.send(&a)?;
            }
        });
    });
    let (folder, from) = (d.join("app"), d.join("net").display().to_string());
    let mut app: Option<pogue_manager::App> = None;
    let h = Harness::builder().with_size(egui::vec2(1180.0, 900.0)).build(move |ctx| match &mut app {
        Some(a) => a.show(ctx),
        None => app = Some(pogue_manager::App::with(ctx, &folder, Some(from.clone()), Some(from.clone())).unwrap()),
    });
    (h, updates, d)
}
fn until(h: &mut Harness, what: &str, f: impl Fn(&Harness) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        h.step();
        if f(h) { return }
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn click(h: &mut Harness, label: &str) {
    until(h, label, |h| h.query_all_by_label(label).next().is_some());
    h.query_all_by_label(label).last().unwrap().click();
    h.step();
    h.step();
}

/// It has all of it, it says, and then that it is still receiving.
#[test]
fn sent_again_and_again() {
    let just = std::sync::atomic::AtomicBool::new(false);
    let (mut h, updates, d) = run("again", move |r, _, plan| {
        let idle = if r["ask"] == "update" { just.store(true, SeqCst); true } else { just.swap(false, SeqCst) || plan.lock().unwrap().is_empty() };
        json!({"version": 1, "rev": 1, "plan": *plan.lock().unwrap(), "install": true, "step": if idle { "idle" } else { "receiving" }, "have": 1, "size": 2})
    });
    click(&mut h, "Updates");
    click(&mut h, "Download");
    until(&mut h, "here", |h| h.query_by_label("Download").is_none() && h.query_by_label("Not downloaded yet").is_none());
    click(&mut h, "Update all");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(10) { h.step(); std::thread::sleep(Duration::from_millis(16)); }
    let _ = std::fs::remove_dir_all(&d);
    assert!(updates.load(SeqCst) <= 5);
}

/// What came was damaged, it says, and names another update each time.
#[test]
fn doubted_again_and_again() {
    let (mut h, _, d) = run("doubt", |_, n, _| json!({"version": 1, "rev": 1, "plan": format!("{n}{}", "x".repeat(50_000)), "install": true, "step": "failed", "have": 1, "size": 2, "why": "wrong_file"}));
    click(&mut h, "Updates");
    until(&mut h, "found", |h| h.query_by_label("Download").is_some());
    click(&mut h, "Download");
    until(&mut h, "here", |h| h.query_by_label("Not downloaded yet").is_none());
    let (t, mut looking, mut all) = (Instant::now(), 0, 0);
    while t.elapsed() < Duration::from_secs(10) {
        h.step();
        all += 1;
        looking += h.query_by_label("Looking for updates…").is_some() as u32;
        std::thread::sleep(Duration::from_millis(16));
    }
    let _ = std::fs::remove_dir_all(&d);
    assert!(looking * 10 < all);
}
