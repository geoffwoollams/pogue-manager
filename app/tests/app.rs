//! The app itself, clicked through without a display, with real stations.
use eframe::egui;
use egui::Key;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pogue_arcade_protocol::{message::*, station::*, update::*};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Room(Mutex<Vec<String>>);
impl Station for Room {
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {}
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, t: &str) {
        self.0.lock().unwrap().push(t.into());
    }
    fn game(&self) -> Option<String> {
        None
    }
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("pogue-manager-app-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("app")).unwrap();
    std::fs::write(d.join("app/settings.json"), r#"{"language":"en","sound":false}"#).unwrap();
    Dir(d)
}

fn station(d: &Dir, name: &str) -> (Arcade, Arc<Room>) {
    let room = Arc::new(Room::default());
    let o = Options { port: 0, announce: false, ..Options::new(d.0.join(name), name, "1") };
    (Arcade::start(o, room.clone()).unwrap(), room)
}

fn open(d: &Dir) -> Harness<'static> {
    let folder = d.0.join("app");
    // never the internet
    let from = d.0.join("net").display().to_string();
    let mut app: Option<pogue_manager::App> = None;
    Harness::builder().with_size(egui::vec2(1180.0, 900.0)).build(move |ctx| {
        // its fonts are there from the next frame on
        match &mut app {
            Some(a) => a.show(ctx),
            None => app = Some(pogue_manager::App::with(ctx, &folder, Some(from.clone()), Some(from.clone())).unwrap()),
        }
    })
}

fn until(h: &mut Harness, what: &str, f: impl Fn(&Harness) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        h.step();
        if f(h) {
            return;
        }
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

fn write(h: &mut Harness, label: &str, text: &str) {
    use egui::accesskit::Role::{PasswordInput, TextInput};
    let role = |h: &Harness| [TextInput, PasswordInput].into_iter().find(|r| h.query_by_role_and_label(*r, label).is_some());
    until(h, label, |h| role(h).is_some());
    let role = role(h).unwrap();
    h.get_by_role_and_label(role, label).focus();
    h.step();
    h.get_by_role_and_label(role, label).type_text(text);
    h.step();
}

fn pair(h: &mut Harness, s: &Arcade) {
    let Pairing::Code { code, .. } = s.start_pairing() else { panic!() };
    click(h, "Add a station");
    write(h, "Address", &format!("127.0.0.1:{}", s.port()));
    write(h, "Code", &code);
    click(h, "Add");
    until(h, "paired", |_| s.owners().len() == 1);
    until(h, "connected", |h| h.query_by_label(&format!("{}: Free", s.name())).is_some());
}

#[test]
fn an_evening() {
    let d = dir("evening");
    let mut h = open(&d);
    let (one, room) = station(&d, "PC 1");
    let (two, _) = station(&d, "PC 2");
    let (ten, _) = station(&d, "PC 10");
    for s in [&ten, &one, &two] {
        pair(&mut h, s);
    }
    click(&mut h, "PC 1: Free");
    click(&mut h, "Start with 30 minutes");
    until(&mut h, "playing", |h| h.query_by_label("PC 1: Playing").is_some());
    // the second click of a double click gives nothing more
    click(&mut h, "Add 30 minutes");
    std::thread::sleep(Duration::from_millis(1100));
    h.step();
    assert_eq!(one.status().session.unwrap().given_secs, 1800);
    let first = one.status().session.unwrap().id;
    // more, for two at once: the one that plays goes on
    click(&mut h, "Choose PC 2");
    click(&mut h, "15");
    click(&mut h, "Add 15 minutes");
    until(&mut h, "playing", |h| h.query_by_label("PC 2: Playing").is_some());
    assert_eq!((one.status().session.unwrap().given_secs, two.status().session.unwrap().given_secs), (2700, 900));
    assert_eq!((one.status().session.unwrap().id, ten.status().state), (first.clone(), State::Free));
    click(&mut h, "PC 1: Playing");
    click(&mut h, "Lock");
    until(&mut h, "locked", |h| h.query_by_label("PC 1: Locked").is_some());
    click(&mut h, "Unlock");
    until(&mut h, "unlocked", |h| h.query_by_label("PC 1: Playing").is_some());
    // a new session asks first; the answer that destroys nothing is the one Return gives
    one.command(&Command::SetTime { secs: 0 }).unwrap();
    until(&mut h, "time up", |h| h.query_by_label("PC 1: Time is up").is_some());
    click(&mut h, "New session: 15 minutes…");
    until(&mut h, "asked", |h| h.query_by_label("Begin a new session?").is_some());
    h.press_key(Key::Enter);
    until(&mut h, "taken back", |h| h.query_by_label("Begin a new session?").is_none());
    assert_eq!(one.status().session.unwrap().id, first);
    click(&mut h, "New session: 15 minutes…");
    click(&mut h, "Destroy and begin");
    until(&mut h, "another session", |_| one.status().session.is_some_and(|s| s.id != first));
    assert_eq!(room.0.lock().unwrap().len(), 0);
    click(&mut h, "End session…");
    click(&mut h, "Destroy and end");
    until(&mut h, "free", |h| h.query_by_label("PC 1: Free").is_some());
    // the session changed between the question and the answer: the next visitor's isn't destroyed
    one.command(&Command::AddTime { secs: 60 }).unwrap();
    until(&mut h, "playing", |h| h.query_by_label("PC 1: Time is running out").is_some());
    click(&mut h, "End session…");
    one.command(&Command::NewSession { secs: 600 }).unwrap();
    click(&mut h, "Destroy and end");
    until(&mut h, "told", |h| h.query_by_label_contains("another session has begun or ended there").is_some());
    assert_eq!(one.status().state, State::Playing);
    let log: serde_json::Value = serde_json::from_slice(&std::fs::read(d.0.join("app/sessions.json")).unwrap()).unwrap();
    let ones: Vec<_> = log.as_array().unwrap().iter().filter(|e| e["station"] == "PC 1").collect();
    assert_eq!(ones.len(), 4);
    assert!(ones[..3].iter().all(|e| e["over"] == true && e["end"].is_i64()) && ones[3]["over"] == false);
}

/// A Pogue that takes updates, and says nothing of what it does with them.
struct Parts(Mutex<Vec<Part>>);
impl Updates for Parts {
    fn parts(&self) -> Vec<Part> {
        self.0.lock().unwrap().clone()
    }
    fn install(&self, files: &[Ready]) -> Outcome {
        for f in files {
            let mut parts = self.0.lock().unwrap();
            let p = parts.iter_mut().find(|p| p.name == f.item.part).unwrap();
            (p.version, p.sha256) = (f.item.version.clone(), f.item.sha256.clone());
        }
        Outcome::Done
    }
}

#[test]
fn updates_for_all() {
    let d = dir("updates");
    let put = |path: &str, data: &str| {
        let p = d.0.join("net").join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    };
    let new = "the new runner";
    std::fs::write(d.0.join("sum"), new).unwrap();
    let sum = sha256(&d.0.join("sum")).unwrap().0;
    put("raw.githubusercontent.com/geoffwoollams/ps2-pogue/main/downloads_ps2.txt", &format!("runtime v0.2 {sum} 0 https://github.com/r\n"));
    put("github.com/r", new);
    let take = |name: &str| {
        let parts = Arc::new(Parts(Mutex::new(vec![Part { name: "ps2/runtime".into(), version: "v0.1".into(), sha256: String::new() }])));
        let updates = Some(Updating { dir: d.0.join(name).join("updates"), with: parts.clone() });
        let o = Options { port: 0, announce: false, updates, ..Options::new(d.0.join(name), name, "1") };
        (Arcade::start(o, Arc::new(Room::default())).unwrap(), parts)
    };
    let ((one, p1), (two, p2)) = (take("PC 1"), take("PC 2"));
    let (old, _) = station(&d, "PC 3");
    let mut h = open(&d);
    for s in [&one, &two, &old] {
        pair(&mut h, s);
    }
    one.command(&Command::AddTime { secs: 600 }).unwrap();
    click(&mut h, "Updates");
    until(&mut h, "seen", |h| h.query_all_by_label("Update available").count() == 2 && h.query_by_label("Update Pogue there by hand first").is_some());
    click(&mut h, "Download");
    // it was fetched once, and isn't needed there any more
    until(&mut h, "here", |h| h.query_by_label("Not downloaded yet").is_none() && h.query_by_label("Download").is_none());
    std::fs::remove_file(d.0.join("net/github.com/r")).unwrap();
    click(&mut h, "Update all");
    until(&mut h, "one is free, the other isn't", |h| h.query_by_label("Up to date").is_some() && h.query_by_label("Update waits for the visitor").is_some());
    let version = |p: &Parts| p.0.lock().unwrap()[0].version.clone();
    assert_eq!((version(&p1).as_str(), version(&p2).as_str()), ("v0.1", "v0.2"));
    // only sent, not installed
    click(&mut h, "Install as soon as a station is free");
    until(&mut h, "only sent", |h| h.query_by_label("Update ready to install").is_some());
    one.command(&Command::EndSession).unwrap();
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(version(&p1), "v0.1");
    click(&mut h, "Install as soon as a station is free");
    until(&mut h, "both", |h| h.query_all_by_label("Up to date").count() == 2);
    assert_eq!(version(&p1), "v0.2");
    assert!(h.query_by_label("The stations have everything that is new.").is_some());
}

#[test]
fn closed_with_a_code() {
    let d = dir("code");
    let mut h = open(&d);
    click(&mut h, "Settings");
    write(&mut h, "Code", "4711");
    write(&mut h, "Again", "4712");
    click(&mut h, "Set the code");
    until(&mut h, "not the same", |h| h.query_by_label("The two aren't the same.").is_some());
    h.press_key(Key::Backspace);
    h.step();
    write(&mut h, "Again", "1");
    click(&mut h, "Set the code");
    until(&mut h, "set", |h| h.query_by_label("The code is set.").is_some());
    drop(h);
    let mut h = open(&d);
    until(&mut h, "asked", |h| h.query_by_label("Type the code to open it").is_some());
    assert!(h.query_by_label("Add a station").is_none() && h.query_by_label("Settings").is_none());
    write(&mut h, "Type the code to open it", "0000");
    click(&mut h, "Open");
    until(&mut h, "wrong", |h| h.query_by_label("That isn't the code.").is_some());
    write(&mut h, "Type the code to open it", "4711");
    click(&mut h, "Open");
    until(&mut h, "open", |h| h.query_by_label("Settings").is_some());
    click(&mut h, "Lock this app");
    until(&mut h, "closed again", |h| h.query_by_label("Type the code to open it").is_some());
}

/// What is out, in a folder.
struct Net(PathBuf);
impl Net {
    fn put(&self, path: &str, data: &[u8]) {
        let p = self.0.join("net").join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }
    fn out(&self, version: &str, data: &[u8]) {
        std::fs::write(self.0.join("sum"), data).unwrap();
        let sum = sha256(&self.0.join("sum")).unwrap().0;
        self.put("raw.githubusercontent.com/geoffwoollams/ps2-pogue/main/downloads_ps2.txt", format!("runtime {version} {sum} 0 https://github.com/{version}\n").as_bytes());
        self.put(&format!("github.com/{version}"), data);
    }
}
fn one(d: &Dir) -> (Arcade, Arc<Parts>) {
    let parts = Arc::new(Parts(Mutex::new(vec![Part { name: "ps2/runtime".into(), version: "v0.1".into(), sha256: String::new() }])));
    let updates = Some(Updating { dir: d.0.join("PC 1").join("updates"), with: parts.clone() });
    let o = Options { port: 0, announce: false, updates, ..Options::new(d.0.join("PC 1"), "PC 1", "1") };
    (Arcade::start(o, Arc::new(Room::default())).unwrap(), parts)
}
fn sent(d: &Dir, s: &Arcade, wait: Step) -> Harness<'static> {
    let mut h = open(d);
    pair(&mut h, s);
    s.command(&Command::AddTime { secs: 6000 }).unwrap();
    until(&mut h, "playing", |h| h.query_by_label("PC 1: Playing").is_some());
    click(&mut h, "Updates");
    click(&mut h, "Download");
    until(&mut h, "here", |h| h.query_by_label("Not downloaded yet").is_none() && h.query_by_label("Download").is_none());
    click(&mut h, "Update all");
    until(&mut h, "under way", |_| s.update().unwrap().step == wait && s.update().unwrap().have > 0);
    h
}

/// Something newer comes out while an update waits for the visitor, and then the owner turns installing off.
#[test]
fn install_taken_off_after_a_newer_one_came_out() {
    let d = dir("r3");
    let net = Net(d.0.clone());
    net.out("v0.2", b"two");
    let (s, parts) = one(&d);
    let mut h = sent(&d, &s, Step::Waiting);
    net.out("v0.3", b"three");
    click(&mut h, "Look now");
    until(&mut h, "found", |h| h.query_by_label("Not downloaded yet").is_some());
    click(&mut h, "Install as soon as a station is free");
    for _ in 0..100 { h.step(); std::thread::sleep(Duration::from_millis(20)); }
    s.command(&Command::EndSession).unwrap();
    for _ in 0..100 { h.step(); std::thread::sleep(Duration::from_millis(20)); }
    assert_eq!(parts.0.lock().unwrap()[0].version, "v0.1", "nothing is installed");
}

/// Takes the patches, and can't install the runtime.
struct Half(Parts);
impl Updates for Half {
    fn parts(&self) -> Vec<Part> {
        self.0.parts()
    }
    fn install(&self, files: &[Ready]) -> Outcome {
        self.0.install(&files.iter().filter(|f| f.item.part == "ps2/patches").cloned().collect::<Vec<_>>());
        Outcome::Failed("the runtime".into())
    }
}

/// One part went in and the other didn't: the owner still reads that it failed, until something newer is out.
#[test]
fn half_of_it_failed() {
    let d = dir("half");
    let net = Net(d.0.clone());
    let out = |runtime: &str| {
        let line = |name: &str, version: &str| {
            std::fs::write(d.0.join("sum"), version).unwrap();
            net.put(&format!("github.com/{version}"), version.as_bytes());
            format!("{name} {version} {} 0 https://github.com/{version}\n", sha256(&d.0.join("sum")).unwrap().0)
        };
        net.put("raw.githubusercontent.com/geoffwoollams/ps2-pogue/main/downloads_ps2.txt", (line("patches", "p0.2") + &line("runtime", runtime)).as_bytes());
    };
    out("v0.2");
    let part = |name: &str, version: &str| Part { name: name.into(), version: version.into(), sha256: String::new() };
    let half = Arc::new(Half(Parts(Mutex::new(vec![part("ps2/patches", "p0.1"), part("ps2/runtime", "v0.1")]))));
    let updates = Some(Updating { dir: d.0.join("PC 1").join("updates"), with: half.clone() });
    let s = Arcade::start(Options { port: 0, announce: false, updates, ..Options::new(d.0.join("PC 1"), "PC 1", "1") }, Arc::new(Room::default())).unwrap();
    let mut h = open(&d);
    pair(&mut h, &s);
    click(&mut h, "Updates");
    click(&mut h, "Download");
    until(&mut h, "here", |h| h.query_by_label("Not downloaded yet").is_none() && h.query_by_label("Download").is_none());
    click(&mut h, "Update all");
    until(&mut h, "failed", |_| s.update().unwrap().step == Step::Failed);
    let why = "PlayStation 2: It couldn't be installed. The old version is still there.";
    for again in [false, true] {
        if again {
            // the app is started again
            drop(h);
            h = open(&d);
            until(&mut h, "connected", |h| h.query_by_label("PC 1: Free").is_some());
            click(&mut h, "Updates");
        }
        until(&mut h, "why", |h| h.query_by_label(why).is_some());
        // and it stays, once it is known which parts are there now
        for _ in 0..100 {
            h.step();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(h.query_by_label(why).is_some());
    }
    assert_eq!(half.parts()[0].version, "p0.2");
    out("v0.3");
    click(&mut h, "Look now");
    until(&mut h, "something newer", |h| h.query_by_label(why).is_none() && h.query_by_label("Update available").is_some());
}

/// A game crashes at a station: nothing leaves the desk until somebody there sends it.
#[test]
fn a_crash_is_reported() {
    let d = dir("crash");
    let (s, _) = station(&d, "PC 1");
    let mut h = open(&d);
    pair(&mut h, &s);
    let crash = |title: &str, json: &str| pogue_arcade_protocol::reports::keep(&d.0.join("PC 1"), title, true, json.as_bytes()).unwrap();
    crash("SuperTux", r#"{ "app":"SuperTux",  "report":"page fault" }"#);
    until(&mut h, "it came", |h| h.query_by_label("1 crash report").is_some());
    crash("Xonotic", "{}");
    click(&mut h, "2 crash reports");
    click(&mut h, "PC 1: SuperTux");
    until(&mut h, "its text", |h| h.query_by_label("page fault").is_some());
    let sent = d.0.join("net/geoffwoollams.com/pogue_crash_report.php");
    assert!(!sent.exists());
    click(&mut h, "Send to Pogue's developer");
    until(&mut h, "sent", |h| h.query_by_label("The report on SuperTux was sent, and deleted here.").is_some());
    assert_eq!(std::fs::read_to_string(&sent).unwrap(), r#"{ "app":"SuperTux",  "report":"page fault" }"#);
    std::fs::remove_file(&sent).unwrap();
    click(&mut h, "PC 1: Xonotic");
    click(&mut h, "Delete");
    until(&mut h, "none left", |h| h.query_by_label("There are none left.").is_some());
    click(&mut h, "Close");
    until(&mut h, "no button", |h| h.query_by_label_contains("crash report").is_none());
    assert!(!sent.exists());
}
