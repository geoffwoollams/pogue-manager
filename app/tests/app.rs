//! The app itself, clicked through without a display, with real stations.
#[path = "../../protocol/tests/left/mod.rs"]
mod left;
use eframe::egui;
use egui::Key;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pogue_arcade_protocol::events::{self, What};
use pogue_arcade_protocol::{message::*, station::*, update::*};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Room(Mutex<Vec<String>>, Mutex<Option<Player>>);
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
    fn player(&self) -> Option<Player> {
        self.1.lock().unwrap().clone()
    }
    fn rename(&self, name: &str, fixed: bool) -> Result<String, String> {
        *self.1.lock().unwrap() = Some(Player { name: name.into(), asks: false, fixed });
        Ok(name.into())
    }
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn dir(name: &str) -> Dir {
    let d = left::temp("pogue-manager-app-").join(format!("pogue-manager-app-{}-{name}", std::process::id()));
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
    // never the internet
    open_with(d, d.0.join("net").display().to_string())
}
fn open_with(d: &Dir, from: String) -> Harness<'static> {
    let folder = d.0.join("app");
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
    use egui::accesskit::Role::{MultilineTextInput, PasswordInput, TextInput};
    let role = |h: &Harness| [TextInput, PasswordInput, MultilineTextInput].into_iter().find(|r| h.query_by_role_and_label(*r, label).is_some());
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
    // the minutes that were chosen are there after the next start
    assert!(std::fs::read_to_string(d.0.join("app/settings.json")).unwrap().contains("\"minutes\": 15"));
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
    // (written a moment after it is known)
    let sessions = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(d.0.join("app/sessions.json")).unwrap_or_default()).unwrap_or_default();
    until(&mut h, "written", |_| sessions().as_array().is_some_and(|all| all.iter().filter(|e| e["station"] == "PC 1").count() >= 4));
    let log = sessions();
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
fn without_a_time_limit() {
    let d = dir("unlimited");
    let mut h = open(&d);
    let (one, _) = station(&d, "PC 1");
    pair(&mut h, &one);
    click(&mut h, "PC 1: Free");
    click(&mut h, "Unlimited");
    click(&mut h, "Start without a time limit");
    until(&mut h, "playing", |h| one.status().unlimited && h.query_by_label("PC 1: Playing").is_some());
    std::thread::sleep(Duration::from_millis(1100));
    // locked and unlocked again, it still has none
    click(&mut h, "Lock");
    until(&mut h, "locked", |h| h.query_by_label("PC 1: Locked").is_some());
    click(&mut h, "Unlock");
    until(&mut h, "unlocked", |h| one.status().unlimited && h.query_by_label("PC 1: Playing").is_some());
    // it isn't chosen for the next: there the minutes are a limit
    let id = one.status().session.unwrap().id;
    click(&mut h, "Set the time left to 30 minutes");
    until(&mut h, "limited", |_| !one.status().unlimited && (1790..=1800).contains(&one.status().left_secs));
    std::thread::sleep(Duration::from_millis(1100));
    h.step();
    click(&mut h, "Unlimited");
    click(&mut h, "Go on without a time limit");
    until(&mut h, "unlimited again", |_| one.status().unlimited);
    assert_eq!(one.status().session.unwrap().id, id);
}

#[test]
fn stations_in_order() {
    let d = dir("order");
    let mut h = open(&d);
    let all: Vec<_> = ["PC 1", "PC 2", "PC 3"].map(|n| station(&d, n).0).into();
    all.iter().for_each(|a| pair(&mut h, a));
    for (i, secs) in [(0, 3000), (1, 1200)] {
        all[i].command(&Command::NewSession { secs }).unwrap();
    }
    let shown = |h: &Harness| {
        let mut all: Vec<_> = h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("PC ") && l.contains(": "))).map(|n| (n.raw_bounds().map_or(0, |r| r.y0 as i32), n.raw_bounds().map_or(0, |r| r.x0 as i32), n.label().unwrap()[..4].to_string())).collect();
        all.sort();
        all.into_iter().map(|x| x.2).collect::<Vec<_>>().join(", ")
    };
    until(&mut h, "both play", |h| h.query_all_by(|n| n.label().is_some_and(|l| l.ends_with(": Playing"))).count() == 2);
    assert_eq!(shown(&h), "PC 1, PC 2, PC 3");
    h.get_by_role(egui::accesskit::Role::ComboBox).click();
    h.run_steps(3);
    click(&mut h, "Time left");
    until(&mut h, "by time", |h| shown(h) == "PC 2, PC 1, PC 3");
    click(&mut h, "⏶");
    until(&mut h, "the most first", |h| shown(h) == "PC 1, PC 2, PC 3");
    assert!(std::fs::read_to_string(d.0.join("app/settings.json")).unwrap().contains("\"time\""));
}

#[test]
fn updates_for_all() {
    let d = dir("updates");
    let put = |path: &str, data: &str| {
        let p = d.0.join("net").join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
        pogue_manager::sign_folder(&d.0.join("net"));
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
    until(&mut h, "one is free, the other isn't", |h| h.query_by_label("Up to date").is_some() && h.query_by_label("Updates when the visitor has finished").is_some());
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
    click(&mut h, "Security");
    write(&mut h, "Code for this app", "4711");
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

/// The settings have the whole height, whatever small window was open before.
#[test]
fn a_window_is_as_high_as_it_needs() {
    let d = dir("height");
    // it is in the middle, so as much is free below it as above: nothing of it has to be scrolled to
    let fits = |h: &mut Harness| {
        click(h, "Settings");
        h.run_steps(5);
        let at = |l: &str| h.query_all_by_label(l).last().unwrap().raw_bounds().unwrap();
        let (top, end) = (at("Settings").y0, at("Close").y1);
        assert!((top + end - 900.0).abs() < 8.0, "{top} {end}");
        click(h, "Close");
    };
    let mut h = open(&d);
    fits(&mut h);
    click(&mut h, "Add a station");
    h.run_steps(5);
    click(&mut h, "Cancel");
    fits(&mut h);
}

/// What is out, in a folder.
struct Net(PathBuf);
impl Net {
    fn put(&self, path: &str, data: &[u8]) {
        let p = self.0.join("net").join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
        pogue_manager::sign_folder(&self.0.join("net"));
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

/// A new version of the app itself: it is told of, and nothing happens before somebody says yes.
#[test]
fn the_app_itself() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("itself");
    let net = Net(d.0.clone());
    let file = format!("pogue-manager-{}", std::env::consts::ARCH);
    let new = "#!/bin/sh\necho pogue-manager 99.0\n";
    let out = |version: &str| {
        net.put("github.com/new", new.as_bytes());
        std::fs::write(d.0.join("sum"), new).unwrap();
        net.put("github.com/sum", format!("{}  {file}\n", sha256(&d.0.join("sum")).unwrap().0).as_bytes());
        let asset = |n: &str, at: &str| serde_json::json!({ "name": n, "browser_download_url": format!("https://github.com/{at}") });
        let r = serde_json::json!({ "tag_name": version, "assets": [asset(&file, "new"), asset(&format!("{file}.sha256"), "sum")] });
        net.put("api.github.com/repos/geoffwoollams/pogue-manager/releases/latest", r.to_string().as_bytes());
    };
    let program = d.0.join("app/pogue-manager");
    std::fs::write(&program, "old").unwrap();
    let wait = |h: &mut Harness| for _ in 0..50 { h.step(); std::thread::sleep(Duration::from_millis(20)); };
    // the version this is
    out(concat!("v", env!("CARGO_PKG_VERSION")));
    let mut h = open(&d);
    wait(&mut h);
    assert!(h.query_by_label_contains("is available").is_none());
    // only when it is asked for
    click(&mut h, "Settings");
    h.query_all_by_label("Updates").last().unwrap().click();
    h.run_steps(3);
    h.get_all_by_role(egui::accesskit::Role::ComboBox).last().unwrap().click();
    h.run_steps(3);
    click(&mut h, "Only when I ask");
    click(&mut h, "Close");
    drop(h);
    std::fs::remove_file(d.0.join("app/itself.json")).unwrap();
    out("v99.0");
    let mut h = open(&d);
    wait(&mut h);
    assert!(h.query_by_label_contains("is available").is_none() && !d.0.join("app/itself.json").exists());
    click(&mut h, "Updates");
    click(&mut h, "Look now");
    until(&mut h, "found", |h| h.query_all_by_label("Pogue Manager 99.0 is available.").count() > 0);
    click(&mut h, "Close");
    // told, and nothing else
    wait(&mut h);
    let is = || std::fs::read_to_string(&program).unwrap();
    assert!(h.query_by_label("Pogue Manager 99.0 is available.").is_some() && is() == "old");
    click(&mut h, "Update…");
    until(&mut h, "asked", |h| h.query_by_label("Update Pogue Manager?").is_some());
    // the answer that Return gives changes nothing
    h.press_key(Key::Enter);
    until(&mut h, "not now", |h| h.query_by_label("Update Pogue Manager?").is_none());
    wait(&mut h);
    assert_eq!(is(), "old");
    // what came is another file
    net.put("github.com/new", b"another");
    click(&mut h, "Update…");
    click(&mut h, "Yes, update");
    until(&mut h, "said", |h| h.query_by_label_contains("It didn't work").is_some());
    assert_eq!(is(), "old");
    out("v99.0");
    click(&mut h, "Yes, update");
    until(&mut h, "in place", |h| h.query_by_label("The new version starts as soon as everything else is finished.").is_some());
    assert_eq!(is(), new);
    assert!(program.metadata().unwrap().permissions().mode() & 0o777 == 0o755);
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

/// A Pogue that takes games and settings.
#[derive(Default)]
struct Library(Mutex<Vec<Game>>, Mutex<Vec<(String, Value)>>, Mutex<Vec<String>>, std::sync::atomic::AtomicBool);
impl pogue_arcade_protocol::contents::Contents for Library {
    fn games(&self) -> Vec<Game> {
        self.0.lock().unwrap().clone()
    }
    fn settings(&self) -> Vec<Setting> {
        let is = |n: &str, v: Value| self.1.lock().unwrap().iter().rev().find(|s| s.0 == n).map_or(v, |s| s.1.clone());
        // the last says whether it is new enough for all levels
        let newer = self.3.load(std::sync::atomic::Ordering::SeqCst);
        let levels = ["internet", "remote", "lan", "none"].iter().filter(|l| newer || **l != "remote").map(|l| l.to_string()).collect();
        vec![Setting { name: "games_net".into(), value: is("games_net", Value::Text(if newer { "remote" } else { "lan" }.into())), takes: Takes::OneOf(levels) },
            Setting { name: "live_tiles".into(), value: is("live_tiles", Value::On(true)), takes: Takes::OnOff },
            Setting { name: "lock.title".into(), value: is("lock.title", Value::Text("".into())), takes: Takes::Text { longest: 200 } },
            Setting { name: "lock.page".into(), value: is("lock.page", Value::Text("".into())), takes: Takes::Text { longest: 200 } },
            Setting { name: "something.new".into(), value: Value::On(true), takes: Takes::OnOff }]
    }
    fn install(&self, _: &std::path::Path, _: &dyn Fn() -> bool) -> pogue_arcade_protocol::contents::Got {
        self.0.lock().unwrap().push(Game { id: "a".into(), title: "SuperTux".into(), kind: "windows".into(), size: 5, shown: true, ..Game::default() });
        pogue_arcade_protocol::contents::Got::Games(vec!["a".into()])
    }
    fn show(&self, _: &str, shown: bool) -> Result<(), String> {
        self.0.lock().unwrap()[0].shown = shown;
        Ok(())
    }
    fn remove(&self, _: &str) -> Result<(), String> {
        self.0.lock().unwrap().clear();
        Ok(())
    }
    fn set(&self, name: &str, value: &Value) -> Result<(), String> {
        self.1.lock().unwrap().push((name.into(), value.clone()));
        Ok(())
    }
}
struct WithCode(Arc<Library>);
impl Station for WithCode {
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {}
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
    fn code(&self, code: &str) -> Result<(), String> {
        self.0 .2.lock().unwrap().push(code.into());
        Ok(())
    }
}

#[test]
fn games_and_settings() {
    let d = dir("games");
    let file = d.0.join("tux.pogue");
    std::fs::write(&file, "a bundle").unwrap();
    let (sha, size) = sha256(&file).unwrap();
    let changed = file.metadata().unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let have = serde_json::json!({ "have": [{ "file": file, "sha256": sha, "size": size, "changed": changed, "games": [{ "title": "SuperTux", "kind": "windows" }] }] });
    std::fs::write(d.0.join("app/games.json"), have.to_string()).unwrap();
    let start = |name: &str| {
        let l = Arc::new(Library::default());
        let o = Options {
            port: 0, announce: false,
            contents: Some(pogue_arcade_protocol::contents::Holding { dir: d.0.join(name).join("games"), with: l.clone() }),
            ..Options::new(d.0.join(name), name, "1")
        };
        (Arcade::start(o, Arc::new(WithCode(l.clone()))).unwrap(), l)
    };
    let ((one, lib), (two, lib2)) = (start("PC 1"), start("PC 2"));
    lib.3.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut h = open(&d);
    pair(&mut h, &one);
    pair(&mut h, &two);
    click(&mut h, "PC 1: Free");
    click(&mut h, "Games and settings…");
    until(&mut h, "none yet", |h| h.query_by_label("There are no games at this station yet.").is_some());
    click(&mut h, "Send games…");
    click(&mut h, "SuperTux");
    // later first, and then now after all
    click(&mut h, "Send them at");
    click(&mut h, "Send to 1 station");
    until(&mut h, "later", |h| h.query_all_by_label_contains("Games come at").next().is_some());
    std::thread::sleep(Duration::from_millis(500));
    (0..5).for_each(|_| h.step());
    assert!(lib.0.lock().unwrap().is_empty() && one.contents().unwrap().plan.is_empty());
    click(&mut h, "SuperTux");
    click(&mut h, "Send them now");
    click(&mut h, "Send to 1 station");
    until(&mut h, "installed", |_| lib.0.lock().unwrap().len() == 1);
    until(&mut h, "told", |h| h.query_by_label("PC 1 has its games.").is_some());
    click(&mut h, "Close");
    assert!(lib2.0.lock().unwrap().is_empty());
    // hidden from visitors, and removed: that is asked about
    click(&mut h, "Games and settings…");
    // the desk hears of it, too
    until(&mut h, "heard", |h| h.query_all_by_label("SuperTux").any(|n| n.toggled() == Some(egui::accesskit::Toggled::True)));
    click(&mut h, "SuperTux");
    until(&mut h, "hidden", |_| !lib.0.lock().unwrap()[0].shown);
    click(&mut h, "Remove…");
    click(&mut h, "Remove it");
    until(&mut h, "removed", |_| lib.0.lock().unwrap().is_empty());
    // settings: nothing is sent before it is saved, and what this app doesn't know isn't shown
    click(&mut h, "Settings");
    click(&mut h, "Live tiles");
    write(&mut h, "Heading", "Closed");
    assert!(lib.1.lock().unwrap().is_empty() && h.query_by_label_contains("something").is_none());
    click(&mut h, "Save");
    until(&mut h, "both", |_| *lib.1.lock().unwrap() == [("live_tiles".to_string(), Value::On(false)), ("lock.title".into(), Value::Text("Closed".into()))]);
    // and the same for the others
    std::thread::sleep(Duration::from_millis(1500));
    click(&mut h, "Set all stations like this");
    until(&mut h, "the other too", |_| lib2.1.lock().unwrap().iter().any(|s| *s == ("lock.title".to_string(), Value::Text("Closed".into()))));
    // an older Pogue keeps the level it has, and that is said
    until(&mut h, "too old", |h| h.query_by_label_contains("PC 2: its network setting stays as it was").is_some());
    assert!(lib2.1.lock().unwrap().iter().all(|s| s.0 != "games_net"));
    click(&mut h, "The owner's code");
    write(&mut h, "New code", "4711");
    write(&mut h, "Again", "4712");
    click(&mut h, "Set the code");
    until(&mut h, "not the same", |h| h.query_by_label("The two aren't the same.").is_some());
    assert!(lib.2.lock().unwrap().is_empty());
}

/// What a station is still to have is kept when this app is closed, and a file that was changed isn't sent.
#[test]
fn games_for_a_station_that_was_off() {
    let d = dir("later");
    let (one, _) = station(&d, "PC 1");
    let mut h = open(&d);
    pair(&mut h, &one);
    drop(h);
    let stations: serde_json::Value = serde_json::from_slice(&std::fs::read(d.0.join("app/stations.json")).unwrap()).unwrap();
    let key = stations[0]["key"].as_str().unwrap().to_string();
    let file = d.0.join("tux.pogue");
    std::fs::write(&file, "changed since").unwrap();
    let kept = serde_json::json!({ "have": [{ "file": file, "sha256": "ab".repeat(32), "size": 5, "changed": 1, "games": [{ "title": "SuperTux", "kind": "linux" }] }],
        "wanted": { key: { "id": "games-1", "games": ["ab".repeat(32)] } } });
    std::fs::write(d.0.join("app/games.json"), kept.to_string()).unwrap();
    let port = one.port();
    drop(one);
    let mut h = open(&d);
    until(&mut h, "off", |h| h.query_by_label("PC 1: Not reachable").is_some());
    let l = Arc::new(Library::default());
    let o = Options { port, announce: false, contents: Some(pogue_arcade_protocol::contents::Holding { dir: d.0.join("g"), with: l.clone() }), ..Options::new(d.0.join("PC 1"), "PC 1", "1") };
    let _one = Arcade::start(o, Arc::new(WithCode(l.clone()))).unwrap();
    until(&mut h, "told", |h| h.query_by_label_contains("were moved or changed").is_some());
    assert!(l.0.lock().unwrap().is_empty());
}

#[test]
fn one_like_another() {
    let d = dir("like");
    let start = |name: &str| {
        let l = Arc::new(Library::default());
        let o = Options { port: 0, announce: false, contents: Some(pogue_arcade_protocol::contents::Holding { dir: d.0.join(name).join("games"), with: l.clone() }), ..Options::new(d.0.join(name), name, "1") };
        (Arcade::start(o, Arc::new(WithCode(l.clone()))).unwrap(), l)
    };
    let ((one, lib), (two, lib2)) = (start("PC 1"), start("PC 2"));
    let file = d.0.join("tux.pogue");
    std::fs::write(&file, "a bundle").unwrap();
    let (sha, size) = sha256(&file).unwrap();
    let changed = file.metadata().unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let have = serde_json::json!({ "have": [{ "file": file, "sha256": sha, "size": size, "changed": changed, "games": [{ "title": "SuperTux", "kind": "windows" }] }] });
    std::fs::write(d.0.join("app/games.json"), have.to_string()).unwrap();
    let mut h = open(&d);
    pair(&mut h, &one);
    pair(&mut h, &two);
    click(&mut h, "PC 1: Free");
    click(&mut h, "Games and settings…");
    click(&mut h, "Send games…");
    click(&mut h, "SuperTux");
    click(&mut h, "Send to 1 station");
    until(&mut h, "installed", |_| lib.0.lock().unwrap().first().is_some_and(|g| g.shown));
    click(&mut h, "Close");
    // the desk hears of it, too
    click(&mut h, "Games and settings…");
    until(&mut h, "heard", |h| h.query_all_by_label("SuperTux").any(|n| n.toggled() == Some(egui::accesskit::Toggled::True)));
    click(&mut h, "SuperTux");
    until(&mut h, "hidden", |_| !lib.0.lock().unwrap()[0].shown);
    until(&mut h, "heard", |h| h.query_all_by_label("SuperTux").any(|n| n.toggled() == Some(egui::accesskit::Toggled::False)));
    click(&mut h, "Close");
    click(&mut h, "PC 2: Free");
    click(&mut h, "Games and settings…");
    until(&mut h, "heard", |h| h.query_by_label("Set it up like…").is_some());
    click(&mut h, "Set it up like…");
    click(&mut h, "PC 1");
    until(&mut h, "said", |h| h.query_by_label("It gets the settings, games and files that PC 1 has.").is_some());
    until(&mut h, "set up", |h| h.query_by_label("PC 2 is set up.").is_some());
    // hidden there, hidden here
    assert!(!lib2.0.lock().unwrap()[0].shown);
    assert!(!lib2.1.lock().unwrap().is_empty());
}

/// With its window minimized, or the screen dark.
#[test]
fn games_at_night() {
    let d = dir("night");
    let l = Arc::new(Library::default());
    let o = Options { port: 0, announce: false, contents: Some(pogue_arcade_protocol::contents::Holding { dir: d.0.join("g"), with: l.clone() }), ..Options::new(d.0.join("PC 1"), "PC 1", "1") };
    let one = Arcade::start(o, Arc::new(WithCode(l.clone()))).unwrap();
    let mut h = open(&d);
    pair(&mut h, &one);
    drop(h);
    let stations: serde_json::Value = serde_json::from_slice(&std::fs::read(d.0.join("app/stations.json")).unwrap()).unwrap();
    let key = stations[0]["key"].as_str().unwrap().to_string();
    let file = d.0.join("tux.pogue");
    std::fs::write(&file, "a bundle").unwrap();
    let (sha, size) = sha256(&file).unwrap();
    let time = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).unwrap();
    let changed = time(file.metadata().unwrap().modified().unwrap()).as_millis() as u64;
    let kept = serde_json::json!({ "have": [{ "file": file, "sha256": sha, "size": size, "changed": changed, "games": [{ "title": "SuperTux", "kind": "linux" }] }],
        "wanted": { key: { "id": "games-1", "games": [sha], "after": time(std::time::SystemTime::now()).as_secs() + 6 } } });
    std::fs::write(d.0.join("app/games.json"), kept.to_string()).unwrap();
    let ctx = egui::Context::default();
    let from = Some(d.0.join("net").display().to_string());
    let _window = pogue_manager::Window::new(pogue_manager::App::with(&ctx, &d.0.join("app"), from.clone(), from).unwrap(), &ctx);
    let began = Instant::now();
    while l.0.lock().unwrap().is_empty() {
        assert!(began.elapsed() < Duration::from_secs(30), "never");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(began.elapsed() > Duration::from_secs(4));
}

#[test]
fn names_and_the_log() {
    let d = dir("log");
    let mut h = open(&d);
    let (one, room) = station(&d, "PC 1");
    let (two, _) = station(&d, "PC 2");
    pair(&mut h, &one);
    pair(&mut h, &two);
    click(&mut h, "PC 1: Free");
    write(&mut h, "Name (optional)", "Alex");
    click(&mut h, "Start with 30 minutes");
    until(&mut h, "playing", |h| h.query_by_label("PC 1: Playing").is_some());
    until(&mut h, "named", |_| room.player() == Some(Player { name: "Alex".into(), asks: false, fixed: false }));
    click(&mut h, "Rename the player…");
    // in place of the name that they have
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Name").focus();
    h.step();
    h.press_key_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.step();
    write(&mut h, "Name", "Sam");
    click(&mut h, "The visitor can't change it again");
    click(&mut h, "Rename");
    until(&mut h, "renamed", |_| room.player().is_some_and(|p| p.name == "Sam" && p.fixed));
    // what was typed for one isn't meant for another
    click(&mut h, "PC 2: Free");
    write(&mut h, "Name (optional)", "Zoe");
    click(&mut h, "PC 1: Playing");
    click(&mut h, "PC 2: Free");
    std::thread::sleep(Duration::from_millis(1100));
    click(&mut h, "Start with 30 minutes");
    until(&mut h, "playing", |h| h.query_by_label("PC 2: Playing").is_some());
    let at = d.0.join("PC 1");
    events::player(&at, "Sam").unwrap();
    events::keep(&at, What::Invited { to: vec!["Zoe".into()], game: "Quake".into() }).unwrap();
    // it comes by itself, also under the stations
    let line = "Sam (PC 1) invited Zoe to play Quake";
    until(&mut h, "the line", |h| h.query_all_by_label(line).next().is_some());
    // what is heard later would be there after the log was emptied
    let began = |t: &str| t.lines().any(|l| l.contains("\"PC 2\"") && l.contains("session_began"));
    until(&mut h, "all heard", |_| std::fs::read_dir(d.0.join("app/log")).unwrap().flatten().any(|f| std::fs::read_to_string(f.path()).is_ok_and(|t| began(&t))));
    click(&mut h, "Log");
    until(&mut h, "added", |h| h.query_all_by_label("PC 2 was added to the stations").count() == 2);
    write(&mut h, "Search", "invited quake");
    // the one that is left is under the stations
    until(&mut h, "found", |h| h.query_all_by_label("PC 2 was added to the stations").count() == 1 && h.query_all_by_label(line).count() == 2);
    click(&mut h, "Empty the log…");
    click(&mut h, "Empty it");
    click(&mut h, "Show all");
    until(&mut h, "empty", |h| h.query_by_label("Nothing has happened yet").is_some());
    click(&mut h, "Close");
    // one station's own
    events::keep(&at, What::WrongCode).unwrap();
    click(&mut h, "PC 2: Playing");
    click(&mut h, "Log…");
    until(&mut h, "nothing there", |h| h.query_by_label("Nothing like that is in the log").is_some());
}

/// Where a station puts the files that games run on.
struct Stock(PathBuf, Mutex<Vec<OwnFile>>);
impl pogue_arcade_protocol::files::Files for Stock {
    fn look(&self, f: &SharedFile) -> pogue_arcade_protocol::files::Look {
        use pogue_arcade_protocol::files::Look;
        if self.0.join(&f.sha256).exists() { Look::Here } else { Look::Lacking }
    }
    fn take(&self, f: &SharedFile, path: &std::path::Path) -> pogue_arcade_protocol::files::Put {
        if f.kind == FileKind::Own {
            // in place of a runner's own check
            let Some(title) = std::fs::read_to_string(path).ok().and_then(|t| Some(t.strip_prefix("made up: ")?.to_string())) else { return pogue_arcade_protocol::files::Put::Wrong("not one".into()) };
            self.1.lock().unwrap().push(OwnFile { sha256: f.sha256.clone(), console: f.name.split('/').next().unwrap().into(), title });
        }
        std::fs::rename(path, self.0.join(&f.sha256)).unwrap();
        pogue_arcade_protocol::files::Put::Done
    }
    fn own(&self) -> Vec<OwnFile> {
        self.1.lock().unwrap().clone()
    }
}

/// An internet of these files that counts what it is asked for.
fn internet(files: std::collections::HashMap<String, Vec<u8>>) -> (String, Arc<Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let from = format!("http://{}", l.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(vec![]));
    let (a, files) = (asked.clone(), Arc::new(files));
    std::thread::spawn(move || for mut s in l.incoming().flatten() {
        let (a, files) = (a.clone(), files.clone());
        std::thread::spawn(move || {
            let head: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
            let path = head[0].split(' ').nth(1).unwrap().trim_start_matches('/').to_string();
            let _ = match files.get(&path) {
                Some(b) => {
                    a.lock().unwrap().push(path);
                    write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).and_then(|_| s.write_all(b))
                }
                None => write!(s, "HTTP/1.1 404 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            };
        });
    });
    (from, asked)
}

#[test]
fn files_for_the_stations() {
    use pogue_arcade_protocol::files::{Asked, Keeping};
    use std::io::Write;
    let d = dir("files");
    let sum = |b: &[u8]| {
        std::fs::write(d.0.join("sum"), b).unwrap();
        sha256(&d.0.join("sum")).unwrap().0
    };
    let (x64, x86, old, picture) = (b"a framework".repeat(500_000), b"another one".to_vec(), b"a runtime".to_vec(), b"a picture".to_vec());
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    for (name, data) in [("in it/x64 one.appx", &x64), ("x86.appx", &x86)] {
        z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(data).unwrap();
    }
    let raw = "raw.githubusercontent.com/geoffwoollams/pogue-data/main";
    let list = format!("# a comment\nframework/One/x64 1.0 {} 0 https://example.org/all.zip#in%20it/x64%20one.appx\nframework/One/x86 1.0 {} 0 https://example.org/gone https://example.org/all.zip#x86.appx\nold.exe 1 {} 0 https://example.org/old\ndosbox-x 1 {} 0 https://example.org/not-this\ncodec/x 1 {} 0 https://example.org/not-this\n",
        sum(&x64), sum(&x86), sum(&old), "1".repeat(64), "2".repeat(64));
    let known = format!(r#"{{"apps":[{{"cover":{{"file":"art/a.png","sha256":"{}"}}}}]}}"#, sum(&picture));
    // the lists as they are signed
    let signed = {
        let net = Net(d.0.clone());
        net.put(&format!("{raw}/downloads.txt"), list.as_bytes());
        net.put(&format!("{raw}/knownapps.json"), known.as_bytes());
        std::fs::read(d.0.join("net").join(raw).join("signed.txt")).unwrap()
    };
    let (from, asked) = internet([
        (format!("{raw}/signed.txt"), signed), (format!("{raw}/downloads.txt"), list.clone().into_bytes()), (format!("{raw}/knownapps.json"), known.into_bytes()), (format!("{raw}/art/a.png"), picture.clone()),
        ("example.org/all.zip".into(), z.finish().unwrap().into_inner()), ("example.org/old".into(), old.clone()), ("example.org/not-this".into(), b"no".to_vec()),
    ].into());
    let take = |name: &str| {
        let have = d.0.join(name).join("have");
        std::fs::create_dir_all(&have).unwrap();
        let files = Some(Keeping { dir: d.0.join(name).join("coming"), with: Arc::new(Stock(have.clone(), Mutex::default())) });
        let o = Options { port: 0, announce: false, files, ..Options::new(d.0.join(name), name, "1") };
        (Arcade::start(o, Arc::new(Room::default())).unwrap(), have)
    };
    let all: Vec<_> = ["PC 1", "PC 2", "PC 3"].into_iter().map(take).collect();
    let mut h = open_with(&d, from);
    for s in &all {
        pair(&mut h, &s.0);
    }
    click(&mut h, "Updates");
    click(&mut h, "Files for the stations");
    until(&mut h, "it knows what there is", |h| h.query_by_label("Pictures of known games").is_some());
    assert_eq!(asked.lock().unwrap().len(), 1, "nothing is downloaded before the owner says so");
    click(&mut h, "Pictures of known games");
    until(&mut h, "its size", |h| h.query_by_label_contains("Download ").is_some());
    let size = h.query_all_by_label_contains("Download ").next().unwrap();
    size.click();
    h.step();
    let has = |i: usize, b: &[u8], s: &str| std::fs::read(all[i].1.join(s)).is_ok_and(|r| r == b);
    let (s64, s86, so, sp) = (sum(&x64), sum(&x86), sum(&old), sum(&picture));
    until(&mut h, "all have them", |_| (0..3).all(|i| has(i, &x64, &s64) && has(i, &x86, &s86) && has(i, &old, &so) && has(i, list.as_bytes(), &sum(list.as_bytes()))));
    // what is built in isn't on this internet
    until(&mut h, "it says so", |h| h.query_all_by_label("Has what is here so far").count() == 3 && h.query_by_label_contains("couldn't be downloaded").is_some());
    let count = |p: &str| asked.lock().unwrap().iter().filter(|a| a.ends_with(p)).count();
    assert_eq!((count("all.zip"), count("old"), count("a.png"), count("not-this")), (1, 1, 0, 0));
    // a game at one of them needs what the owner left out
    assert!(all[1].0.ask_file(&sp));
    until(&mut h, "it comes", |_| has(1, &picture, &sp) && all[1].0.asked_file(&sp) == Asked::Done);
    assert_eq!(count("a.png"), 1);
    // and one a file that is in no list
    assert!(all[2].0.ask_file(&"ab".repeat(32)));
    until(&mut h, "not here", |_| all[2].0.asked_file(&"ab".repeat(32)) == Asked::Not(Why::Gone));
    // everything is still known after a start, and nothing is fetched again
    drop(h);
    let before = asked.lock().unwrap().iter().filter(|a| a.starts_with("example.org")).count();
    std::fs::remove_file(all[0].1.join(&so)).unwrap();
    assert!(all[0].0.ask_file(&so));
    let mut h = open(&d);
    until(&mut h, "again", |_| has(0, &old, &so));
    assert_eq!(asked.lock().unwrap().iter().filter(|a| a.starts_with("example.org")).count(), before);
}

/// A name that was typed for one visitor isn't the next one's.
#[test]
fn a_name_that_was_not_used() {
    let d = dir("next");
    let mut h = open(&d);
    let (one, room) = station(&d, "PC 1");
    pair(&mut h, &one);
    click(&mut h, "PC 1: Free");
    click(&mut h, "Start with 30 minutes");
    until(&mut h, "playing", |h| h.query_by_label("PC 1: Playing").is_some());
    // the station says that it is a session
    until(&mut h, "its button", |h| h.query_by_label("New session: 30 minutes…").is_some());
    std::thread::sleep(Duration::from_millis(1100));
    click(&mut h, "New session: 30 minutes…");
    write(&mut h, "Name (optional)", "Kiri");
    click(&mut h, "Cancel");
    click(&mut h, "End session…");
    click(&mut h, "Destroy and end");
    until(&mut h, "free", |h| h.query_by_label("PC 1: Free").is_some());
    std::thread::sleep(Duration::from_millis(1100));
    click(&mut h, "Start with 30 minutes");
    until(&mut h, "playing again", |h| h.query_by_label("PC 1: Playing").is_some());
    assert_ne!(room.player().map(|p| p.name).as_deref(), Some("Kiri"));
}

/// Games that the Pogue on this computer has. It is a script here: a list, and "bundles" with what a game is now.
#[test]
fn games_of_the_pogue_here() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let d = dir("library");
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    z.start_file("pogue.json", zip::write::SimpleFileOptions::default()).unwrap();
    z.write_all(br#"{"format":1,"games":[{"kind":"dos","title":"Commander"}]}"#).unwrap();
    let file = d.0.join("bundle");
    std::fs::write(&file, z.finish().unwrap().into_inner()).unwrap();
    let list = |size: u32| {
        let all = serde_json::json!([
            { "id": "win:one", "title": "Commander", "kind": "dos", "size": size, "cover": null, "whole": true, "why": null },
            { "id": "win:two", "title": "Installed", "kind": "windows", "size": 5_000_000, "cover": "/nonexistent.png", "whole": false, "why": null },
            { "id": "ps3:three", "title": "On a console", "kind": "ps3", "size": 7, "cover": null, "whole": null, "why": "It is installed on the console" },
            { "id": "win:slow", "title": "Never ends", "kind": "dos", "size": 7, "cover": null, "whole": true, "why": null },
        ]);
        std::fs::write(d.0.join("list"), all.to_string()).unwrap();
    };
    list(1000);
    let pogue = d.0.join("app/pogue");
    let script = format!(r#"#!/bin/sh
case "$1" in
  --games-for-stations) echo "something else first"; cat "{0}/list" ;;
  --bundle) echo "$@" >> "{0}/asked"; [ "$2" = --for-stations ] || exit 2
    case "$4" in
      win:two) echo "progress 0.10"; echo "a warning" >&2; echo "error: the disk is on fire" >&2; exit 1 ;;
      win:slow) echo "progress 0.25"; echo x > "$3"; exec sleep 60 ;;
      *) echo "progress 0.50"; cat "{0}/bundle" "{0}/more" > "$3" 2>/dev/null; echo "progress 1.00" ;;
    esac ;;
  *) echo "unknown option $1" >&2; exit 2 ;;
esac
"#, d.0.display());
    std::fs::write(&pogue, script).unwrap();
    std::fs::set_permissions(&pogue, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bundles = || -> Vec<PathBuf> { std::fs::read_dir(d.0.join("app/games")).into_iter().flatten().flatten().map(|f| f.path()).collect() };
    let mut h = open(&d);
    click(&mut h, "Games");
    click(&mut h, "Add from Pogue on this computer…");
    until(&mut h, "its games", |h| h.query_by_label("Commander").is_some() && h.query_by_label("It is installed on the console").is_some());
    assert!(h.query_by_label("Shares its prefix: what its installer put elsewhere stays behind").is_some());
    click(&mut h, "Commander");
    click(&mut h, "Installed");
    click(&mut h, "Add 2 games");
    until(&mut h, "what went wrong", |h| h.query_by_label("Installed wasn't added: the disk is on fire").is_some());
    until(&mut h, "added", |h| h.query_by_label("Added").is_some());
    assert_eq!(bundles().len(), 1);
    // stopped: nothing of it stays
    click(&mut h, "Never ends");
    click(&mut h, "Add 1 game");
    until(&mut h, "it goes", |h| h.query_by_label("Never ends is being taken from Pogue").is_some() && d.0.join("app/games/new/game.pogue").exists());
    click(&mut h, "Stop");
    until(&mut h, "it stopped", |h| h.query_by_label("Never ends is being taken from Pogue").is_none());
    assert_eq!(bundles().len(), 1);
    // it changed: the new copy takes the place of the old one
    list(2000);
    std::fs::write(d.0.join("more"), "").unwrap();
    click(&mut h, "Look again");
    until(&mut h, "it changed", |h| h.query_by_label("Changed since you added it").is_some());
    let before = std::fs::read_to_string(d.0.join("app/games.json")).unwrap();
    click(&mut h, "Make 1 changed game again");
    until(&mut h, "again", |h| h.query_by_label("Added").is_some());
    assert_ne!(std::fs::read_to_string(d.0.join("app/games.json")).unwrap(), before);
    assert_eq!(bundles().len(), 1);
    click(&mut h, "Back to the games");
    until(&mut h, "in the list", |h| h.query_all_by_label("Commander").count() == 1);
    // taken off the list: the copy goes, as nothing else knows of it
    click(&mut h, "×");
    until(&mut h, "gone", |_| bundles().is_empty());
    // a Pogue that doesn't know this
    std::fs::write(&pogue, "#!/bin/sh\necho \"unknown option $1\" >&2\nexit 2\n").unwrap();
    click(&mut h, "Add from Pogue on this computer…");
    until(&mut h, "too old", |h| h.query_by_label("The Pogue on this computer is too old for this. Update it first.").is_some());
    std::fs::remove_file(&pogue).unwrap();
    click(&mut h, "Look again");
    until(&mut h, "none", |h| h.query_by_label_contains("There is no Pogue in this account").is_some());
}

/// Files of the owner's own, made up, without any internet.
#[test]
fn files_for_consoles() {
    use pogue_arcade_protocol::files::Keeping;
    use std::os::unix::fs::PermissionsExt;
    let d = dir("own");
    std::fs::write(d.0.join("one.bin"), "made up: Version 1").unwrap();
    std::fs::write(d.0.join("two.bin"), "nothing of the kind").unwrap();
    let pogue = d.0.join("app/pogue");
    let all = serde_json::json!([{ "console": "ps2", "title": "Version 1", "file": d.0.join("one.bin") }, { "console": "psx", "title": "?", "file": d.0.join("two.bin") }, { "console": "nobody's", "title": "?", "file": "/etc/hostname" }]);
    std::fs::write(d.0.join("list"), all.to_string()).unwrap();
    std::fs::write(&pogue, format!("#!/bin/sh\n[ \"$1\" = --console-files ] && cat '{}'\n", d.0.join("list").display())).unwrap();
    std::fs::set_permissions(&pogue, std::fs::Permissions::from_mode(0o755)).unwrap();
    let take = |name: &str| {
        let have = d.0.join(name).join("have");
        std::fs::create_dir_all(&have).unwrap();
        let files = Some(Keeping { dir: d.0.join(name).join("coming"), with: Arc::new(Stock(have.clone(), Mutex::default())) });
        let o = Options { port: 0, announce: false, files, ..Options::new(d.0.join(name), name, "1") };
        (Arcade::start(o, Arc::new(Room::default())).unwrap(), have)
    };
    let (one, two) = (take("PC 1"), take("PC 2"));
    let mut h = open(&d);
    pair(&mut h, &one.0);
    pair(&mut h, &two.0);
    click(&mut h, "Updates");
    click(&mut h, "Files for the stations");
    click(&mut h, "Console files…");
    // only for the first one
    click(&mut h, "Only for those I tick");
    click(&mut h, "PC 2");
    click(&mut h, "Take them from Pogue on this computer");
    until(&mut h, "they are here", |h| h.query_by_label("one.bin").is_some() && h.query_by_label("two.bin").is_some());
    until(&mut h, "one isn't known there", |h| h.query_by_label("It doesn't recognise two.bin").is_some());
    let files = |have: &PathBuf| std::fs::read_dir(have).unwrap().count();
    assert_eq!((files(&one.1), files(&two.1)), (1, 0));
    click(&mut h, "×");
    until(&mut h, "it goes", |h| h.query_by_label("two.bin").is_none());
    until(&mut h, "what it is", |h| h.query_by_label("PlayStation 2 Version 1").is_some());
    click(&mut h, "For all stations");
    until(&mut h, "the other one too", |h| h.query_all_by_label("PlayStation 2 Version 1").count() == 2);
    assert_eq!(files(&two.1), 1);
    assert_eq!(std::fs::read_dir(d.0.join("app/files/own")).unwrap().count(), 2, "the file and the list");
}

/// A phone's browser, as far as this needs one. It trusts nothing but the certificate of the page.
struct Phone {
    port: u16,
    host: String,
    tls: Arc<rustls::ClientConfig>,
    cookie: String,
}
impl Phone {
    fn new(port: u16, ca: Option<Vec<u8>>) -> Phone {
        let c = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions().unwrap();
        let mut roots = rustls::RootCertStore::empty();
        if let Some(ca) = ca {
            roots.add(ca.into()).unwrap();
        }
        Phone { port, host: format!("127.0.0.1:{port}"), tls: Arc::new(c.with_root_certificates(roots).with_no_client_auth()), cookie: String::new() }
    }
    fn send(&self, text: &str) -> std::io::Result<(String, Vec<u8>)> {
        use std::io::{Read, Write};
        let s = std::net::TcpStream::connect(("127.0.0.1", self.port))?;
        s.set_read_timeout(Some(Duration::from_secs(20)))?;
        let c = rustls::ClientConnection::new(self.tls.clone(), "127.0.0.1".try_into().unwrap()).unwrap();
        let mut s = rustls::StreamOwned::new(c, s);
        s.write_all(text.as_bytes())?;
        let mut all = vec![];
        s.read_to_end(&mut all)?;
        let n = all.windows(4).position(|w| w == b"\r\n\r\n").ok_or(std::io::ErrorKind::InvalidData)?;
        Ok((String::from_utf8_lossy(&all[..n]).to_string(), all[n + 4..].to_vec()))
    }
    fn get(&self, path: &str) -> (String, Vec<u8>) {
        self.send(&format!("GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", self.host)).unwrap()
    }
    fn post(&self, what: &str, body: &serde_json::Value, more: &str) -> (String, serde_json::Value) {
        let body = body.to_string();
        let more = if more.is_empty() { format!("Origin: https://{}\r\nX-Pogue: 1\r\nContent-Type: application/json\r\n", self.host) } else { more.into() };
        let (h, b) = self.send(&format!("POST /api/{what} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nCookie: {}\r\n{more}Content-Length: {}\r\n\r\n{body}", self.host, self.cookie, body.len())).unwrap();
        (h, serde_json::from_slice(&b).unwrap_or_default())
    }
    fn ask(&self, what: &str, body: serde_json::Value) -> serde_json::Value {
        self.post(what, &body, "").1
    }
}

/// A station's graphics card, its one game, and what that made.
struct Card(Mutex<&'static str>);
impl pogue_arcade_protocol::shaders::Cards for Card {
    fn kind(&self) -> Option<pogue_arcade_protocol::shaders::Kind> {
        let driver = *self.0.lock().unwrap();
        Some(pogue_arcade_protocol::shaders::Kind { id: driver.into(), card: "A card".into(), driver: driver.into() })
    }
    fn games(&self, k: &pogue_arcade_protocol::shaders::Kind) -> Option<Vec<pogue_arcade_protocol::shaders::Fitting>> {
        Some(vec![pogue_arcade_protocol::shaders::Fitting { game: "nds:1".into(), title: "A game".into(), fits: self.fits(&k.id), ahead: false }])
    }
}
impl Card {
    fn fits(&self, driver: &str) -> String {
        pogue_arcade_protocol::shaders::fits(&[driver, "nds:1"])
    }
}
/// Puts what comes where the games find it, as Pogue does.
struct Lends(PathBuf);
impl pogue_arcade_protocol::files::Files for Lends {
    fn look(&self, f: &SharedFile) -> pogue_arcade_protocol::files::Look {
        use pogue_arcade_protocol::files::Look;
        assert_eq!(f.kind, FileKind::Shaders);
        let s = pogue_arcade_protocol::shaders::Shades::open(&self.0).unwrap();
        if s.has(f.name.strip_prefix("shaders/").unwrap()).as_ref() == Some(&f.sha256) { Look::Here } else { Look::Lacking }
    }
    fn take(&self, f: &SharedFile, path: &std::path::Path) -> pogue_arcade_protocol::files::Put {
        use pogue_arcade_protocol::files::Put;
        let s = pogue_arcade_protocol::shaders::Shades::open(&self.0).unwrap();
        s.take(f.name.strip_prefix("shaders/").unwrap(), &f.sha256, path).map_or_else(Put::Wrong, |()| Put::Done)
    }
}

#[test]
fn shaders_for_those_alike() {
    use pogue_arcade_protocol::shaders::Shading;
    let d = dir("shaders");
    let take = |name: &str, driver: &'static str| {
        let (at, card) = (d.0.join(name), Arc::new(Card(Mutex::new(driver))));
        let files = Some(pogue_arcade_protocol::files::Keeping { dir: at.join("coming"), with: Arc::new(Lends(at.join("shaders"))) });
        let shaders = Some(Shading { dir: at.join("shaders"), with: card.clone() });
        let o = Options { port: 0, announce: false, files, shaders, ..Options::new(at, name, "1") };
        (Arcade::start(o, Arc::new(Room::default())).unwrap(), card)
    };
    let (one, two, other) = (take("PC 1", "v1"), take("PC 2", "v1"), take("PC 3", "v9"));
    let made = |s: &(Arcade, Arc<Card>), n: u8, size: usize| {
        let f = d.0.join(format!("made-{n}"));
        std::fs::write(&f, vec![n; size]).unwrap();
        let fits = s.1.fits(*s.1 .0.lock().unwrap());
        s.0.shaders().unwrap().keep(&fits, &[(format!("mesa/{n:02x}/{}", "a".repeat(38)), f)]).unwrap();
        fits
    };
    let lent = |s: &(Arcade, Arc<Card>)| s.0.shaders().unwrap().lent(&s.1.fits(*s.1 .0.lock().unwrap())).map_or(0, |p| p.0.places().count());
    let mut h = open(&d);
    for s in [&one, &two, &other] {
        pair(&mut h, &s.0);
    }
    click(&mut h, "Updates");
    click(&mut h, "Files for the stations");
    click(&mut h, "Shared shaders…");
    until(&mut h, "all of them", |h| ["PC 1", "PC 2", "PC 3", "Driver v1", "Driver v9"].iter().all(|l| h.query_by_label(l).is_some()));
    assert!(!one.0.shaders().unwrap().collects());
    click(&mut h, "PC 1");
    until(&mut h, "it was told", |_| one.0.shaders().unwrap().collects());
    assert!(!two.0.shaders().unwrap().collects());
    // what it made goes to the one that is alike, and to itself
    let fits = made(&one, 1, 3_000_000);
    until(&mut h, "it is there", |_| lent(&two) == 1 && lent(&one) == 1);
    until(&mut h, "shown", |h| h.query_by_label("For 1 game, 3.0 MB").is_some());
    assert_eq!(lent(&other), 0);
    // more of it takes the place of the first; nothing is fetched while somebody plays
    one.0.command(&Command::NewSession { secs: 600 }).unwrap();
    made(&one, 2, 3_000_000);
    std::thread::sleep(Duration::from_secs(3));
    h.step();
    assert_eq!(lent(&two), 1);
    one.0.command(&Command::EndSession).unwrap();
    until(&mut h, "both are there", |_| lent(&two) == 2);
    // a damaged one isn't lent, and comes again
    let at = d.0.join("PC 2/shaders/lent");
    let file = std::fs::read_dir(&at).unwrap().flatten().next().unwrap().path();
    let mut b = std::fs::read(&file).unwrap();
    *b.last_mut().unwrap() ^= 1;
    std::fs::write(&file, b).unwrap();
    assert_eq!(lent(&two), 0);
    // the ticked one gets a new driver: what was there goes, there and then at the other one
    *one.1 .0.lock().unwrap() = "v2";
    one.0.changed();
    until(&mut h, "it is gone there", |_| one.0.shaders().unwrap().has(&fits).is_none());
    *two.1 .0.lock().unwrap() = "v2";
    two.0.changed();
    let kept = |ext: &str| std::fs::read_dir(d.0.join("app/shaders")).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().starts_with(ext)).count();
    until(&mut h, "nothing is kept that fits nobody", |_| kept(&fits) == 0);
    assert_eq!((lent(&one), lent(&two)), (0, 0));
    // and is replaced once it was made anew
    let new = made(&one, 3, 100_000);
    until(&mut h, "the new one is there", |_| lent(&two) == 1 && lent(&one) == 1);
    assert!(new != fits && lent(&other) == 0 && kept(&new) == 1);
    // the game doesn't get on with it: at one station only that one does without, at two all do
    let sha = two.0.shaders().unwrap().has(&new).unwrap();
    two.0.shaders().unwrap().set_aside(&new, &sha);
    std::thread::sleep(Duration::from_secs(3));
    h.step();
    assert_eq!((lent(&one), lent(&two), kept(&new)), (1, 0, 1));
    one.0.shaders().unwrap().set_aside(&new, &sha);
    until(&mut h, "it is thrown away", |_| kept(&new) == 0);
}

#[test]
fn from_a_phone() {
    use serde_json::json;
    let d = dir("phone");
    let l = Arc::new(Library::default());
    let o = Options { port: 0, announce: false, contents: Some(pogue_arcade_protocol::contents::Holding { dir: d.0.join("g"), with: l.clone() }), ..Options::new(d.0.join("PC 1"), "PC 1", "1") };
    let one = Arcade::start(o, Arc::new(WithCode(l.clone()))).unwrap();
    let (folder, from) = (d.0.join("app"), Some(d.0.join("net").display().to_string()));
    let mut window: Option<pogue_manager::Window> = None;
    let mut h = Harness::builder().with_size(egui::vec2(1180.0, 900.0)).build(move |ctx| match &window {
        Some(w) => w.app().show(ctx),
        None => window = Some(pogue_manager::Window::new(pogue_manager::App::with(ctx, &folder, from.clone(), from.clone()).unwrap(), ctx)),
    });
    pair(&mut h, &one);
    click(&mut h, "Settings");
    click(&mut h, "Phones");
    write(&mut h, "Password", "short");
    write(&mut h, "Again", "short");
    click(&mut h, "Turn it on");
    until(&mut h, "too short", |h| h.query_by_label("At least 8 characters, please.").is_some());
    let port = 5555;
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    write(&mut h, "Password", " and longer");
    write(&mut h, "Again", " and longer");
    click(&mut h, "Turn it on");
    click(&mut h, "Show a code for a phone");
    let link = |h: &Harness| h.query_all_by_label_contains("/#").next().map(|n| n.label().unwrap());
    until(&mut h, "a link", |h| link(h).is_some());
    let token = link(&h).unwrap().split_once("/#").unwrap().1.to_string();

    // without the certificate the browser warns; with it, it doesn't
    let ca = std::fs::read(d.0.join("app/web/authority.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).unwrap();
    let ca: Vec<u8> = serde_json::from_value(ca["cert"].clone()).unwrap();
    assert!(Phone::new(port, None).send("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").is_err());
    let mut p = Phone::new(port, Some(ca.clone()));
    let (head, page) = p.get("/");
    assert!(head.starts_with("HTTP/1.1 200") && head.contains("frame-ancestors 'none'") && page.starts_with(b"<!DOCTYPE html>"));
    assert_eq!(p.get("/pogue-manager.crt").1, ca);
    assert!(p.get("/api/look").0.contains(" 404 ") && p.get("/../code").0.contains(" 404 "));

    // http leads to https and says nothing else
    {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET /api/look HTTP/1.1\r\nHost: evil\r\n\r\n").unwrap();
        let mut t = String::new();
        s.read_to_string(&mut t).unwrap();
        assert!(t.starts_with("HTTP/1.1 302") && t.contains("Location: https://") && !t.contains("evil"));
    }

    // nobody who isn't signed in
    for what in ["look", "give", "log", "station", "leave", "wake"] {
        assert!(p.post(what, &json!({}), "").0.contains(" 401 "), "{what}");
    }
    assert_eq!(p.ask("hello", json!({}))["state"], "out");
    assert!(p.ask("join", json!({ "link": "00", "password": "short and longer" }))["error"].as_str().unwrap().contains("link isn't good"));
    assert_eq!(p.ask("join", json!({ "link": token, "password": "wrong" }))["error"], "That isn't the password.");
    let (head, _) = p.post("join", &json!({ "link": token, "password": "short and longer", "name": "Kim\u{202e}" }), "");
    let cookie = head.lines().find_map(|l| l.strip_prefix("Set-Cookie: ")).unwrap().to_string();
    assert!(cookie.starts_with("__Host-desk=") && ["; Secure", "; HttpOnly", "; SameSite=Strict"].iter().all(|a| cookie.contains(a)));
    p.cookie = cookie.split(';').next().unwrap().into();
    // the link was good once
    assert!(Phone::new(port, Some(ca.clone())).ask("join", json!({ "link": token, "password": "short and longer" }))["error"].is_string());
    until(&mut h, "said", |h| h.query_by_label("Kim").is_some() && h.query_by_label("It was used, or its time is over.").is_some());
    click(&mut h, "Close");

    // it does what the desk does
    let look = p.ask("look", json!({}));
    let s = &look["stations"][0];
    assert_eq!((&s["name"], &s["says"], look["head"].as_str().unwrap()), (&json!("PC 1"), &json!("Free"), "0 playing, 1 free"));
    let id = s["id"].clone();
    let to = json!([{ "id": id, "session": "" }]);
    assert_eq!(p.ask("give", json!({ "what": "start", "to": to, "minutes": 15 })), json!({}));
    until(&mut h, "playing", |_| one.status().state == State::Playing);
    until(&mut h, "heard", |_| p.ask("look", json!({}))["stations"][0]["says"] == "Playing");
    // what it saw is over: another session has begun
    assert!(p.ask("give", json!({ "what": "new", "to": to, "minutes": 15 }))["error"].as_str().unwrap().contains("another session"));
    assert_eq!(one.status().session.unwrap().given_secs, 900);
    for bad in [json!({ "what": "add", "to": to, "minutes": 999999999999u64 }), json!({ "what": "add", "to": to, "minutes": -1 }), json!({ "what": "x", "to": to }), json!({ "to": 5 }), json!([])] {
        assert!(p.ask("give", bad)["error"].is_string());
    }
    let to = json!([{ "id": id, "session": p.ask("look", json!({}))["stations"][0]["session"] }]);
    // not at once after the start: that could be the same finger
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(p.ask("give", json!({ "what": "add", "to": to, "minutes": 5 })), json!({}));
    until(&mut h, "more", |_| one.status().session.unwrap().given_secs == 1200);
    assert_eq!(p.ask("set", json!({ "id": id, "what": "setting", "name": "live_tiles", "value": false })), json!({}));
    until(&mut h, "set", |_| l.1.lock().unwrap().iter().any(|s| *s == ("live_tiles".into(), Value::On(false))));
    // what the page has no field for can't be set from it either
    assert!(p.ask("set", json!({ "id": id, "what": "setting", "name": "lock.page", "value": "http://x" }))["error"].is_string());
    until(&mut h, "log", |_| p.ask("log", json!({ "find": "session of 15" }))["lines"].as_array().unwrap().len() == 1);

    // a backup, once the desk has a folder for them
    let b = p.ask("backup", json!({}));
    assert!(b["can"] == false && b["text"] == "Automatic backups are off." && p.ask("backup", json!({ "now": true }))["error"].is_string());

    // credit and codes
    let made = p.ask("credit", json!({ "what": "code", "many": true, "code": "free1hr", "sort": "credit", "minutes": 60, "days": 7 }));
    assert_eq!(made["code"], "FREE1HR");
    assert!(p.ask("credit", json!({ "what": "code", "many": true, "code": "FREE 1HR", "sort": "credit", "minutes": 60 }))["error"].is_string());
    let code = p.ask("codes", json!({}))["codes"][0].clone();
    assert_eq!((&code["code"], &code["line"]), (&json!("FREE1HR"), &json!("1 h · Used so far: 0")));
    for bad in [json!({ "what": "code", "sort": "credit", "minutes": 0 }), json!({ "what": "add", "id": "nobody", "sort": "credit", "minutes": 5 }), json!({ "what": "drop", "id": "../rules" }), json!({ "what": 5 }), json!([])] {
        assert!(p.ask("credit", bad)["error"].is_string());
    }
    assert_eq!(p.ask("credit", json!({ "what": "drop", "id": code["id"] })), json!({}));
    assert_eq!(p.ask("codes", json!({}))["codes"], json!([]));

    // the station's screen has a link that says nothing but which station it is
    let shown = || l.1.lock().unwrap().iter().rev().find(|s| s.0 == "lock.page").map(|s| s.1.clone());
    until(&mut h, "a link there", |_| shown().is_some());
    let Some(Value::Text(t)) = shown() else { panic!() };
    let end = t.strip_prefix(&format!("https://127.0.0.1:{port}")).unwrap().to_string();
    assert!(end.starts_with("/s/") && end.len() == 19 && p.get(&end).0.contains(" 200 "));
    assert_eq!(p.ask("link", json!({ "link": &end[3..] }))["station"], id);
    // and it isn't in the log
    assert_eq!(p.ask("log", json!({ "find": "lock.page" }))["lines"], json!([]));

    // orders from other pages, and by another name
    let good = format!("Origin: https://127.0.0.1:{port}\r\nX-Pogue: 1\r\nContent-Type: application/json\r\n");
    assert!(p.post("look", &json!({}), &good).0.contains(" 200 "));
    for bad in [good.replace("127.0.0.1", "evil.example"), good.replace("X-Pogue: 1\r\n", ""), good.replace("application/json", "text/plain"), format!("{good}Sec-Fetch-Site: cross-site\r\n"), "X-Pogue: 1\r\nContent-Type: application/json\r\n".into()] {
        assert!(p.post("look", &json!({}), &bad).0.contains(" 403 "), "{bad}");
    }
    let mut other = Phone::new(port, Some(ca.clone()));
    (other.host, other.cookie) = (format!("evil.example:{port}"), p.cookie.clone());
    assert!(other.get("/").0.contains(" 421 ") && other.post("look", &json!({}), "").0.contains(" 421 "));

    // signed out at the desk
    click(&mut h, "Settings");
    click(&mut h, "Phones");
    click(&mut h, "Sign out");
    until(&mut h, "out", |_| p.post("look", &json!({}), "").0.contains(" 401 "));
    click(&mut h, "Turn the page off");
    until(&mut h, "off", |_| std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    until(&mut h, "no link", |_| shown() == Some(Value::Text("".into())));
}

/// One that makes each session ready, as it is told to.
#[derive(Default)]
struct Slow(Mutex<Vec<(String, How)>>, Mutex<GamesReady>);
impl Station for Slow {
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {}
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
    fn prepares(&self) -> bool {
        true
    }
    fn prepare(&self, session: &str, how: How) {
        self.0.lock().unwrap().push((session.into(), how));
    }
    fn get_games_ready(&self) {
        *self.1.lock().unwrap() = GamesReady { done: 1, of: 3, title: Some("SuperTux".into()), ..GamesReady::default() };
    }
    fn games_ready(&self) -> Option<GamesReady> {
        Some(self.1.lock().unwrap().clone())
    }
}

#[test]
fn ready_first_and_closed_by_itself() {
    let d = dir("ready");
    let (room, minutes) = (Arc::new(Slow::default()), Arc::new(Mutex::new(10u32)));
    let m = minutes.clone();
    let o = Options { port: 0, announce: false, close_after: Some(Arc::new(move || *m.lock().unwrap())), ..Options::new(d.0.join("PC 1"), "PC 1", "1") };
    let one = Arcade::start(o, room.clone()).unwrap();
    let mut h = open(&d);
    pair(&mut h, &one);
    click(&mut h, "PC 1: Free");
    click(&mut h, "Get games ready");
    until(&mut h, "games", |h| h.query_by_label("Getting the games ready: 1 of 3").is_some());
    *room.1.lock().unwrap() = GamesReady { done: 3, of: 3, title: None, waits: false, failed: vec!["SuperTux".into()] };
    until(&mut h, "one failed", |h| h.query_by_label("Not ready to be played: SuperTux").is_some());

    click(&mut h, "Start with 30 minutes");
    until(&mut h, "asked", |_| !room.0.lock().unwrap().is_empty());
    let id = room.0.lock().unwrap()[0].0.clone();
    one.preparing(&id, Preparing { percent: Some(40), secs_left: Some(75), failed: None });
    until(&mut h, "how far", |h| h.query_by_label("PC 1: Getting ready: 40 %, 1:15 left").is_some());
    assert!(h.query_by_label("Try again").is_none());
    one.preparing(&id, Preparing { failed: Some(NotReady::NoRoom), ..Preparing::default() });
    until(&mut h, "failed", |h| h.query_by_label("There isn't enough room on its disk.").is_some());
    click(&mut h, "Try again");
    until(&mut h, "again", |_| room.0.lock().unwrap().len() == 2);
    one.preparing(&id, Preparing { failed: Some(NotReady::NoDesk), ..Preparing::default() });
    until(&mut h, "failed again", |h| h.query_by_label("It needs something from this app, and couldn't reach it.").is_some());
    click(&mut h, "Start anyway");
    until(&mut h, "without", |_| room.0.lock().unwrap().len() == 3);
    assert_eq!(room.0.lock().unwrap().iter().map(|p| p.1).collect::<Vec<_>>(), [How::First, How::Again, How::Without]);
    // all of the time is there
    assert_eq!(one.status().left_secs, 1800);
    one.session_ready(&id);
    until(&mut h, "playing", |h| h.query_by_label("PC 1: Playing").is_some());

    // its time is over, and then its session
    one.command(&Command::SetTime { secs: 1 }).unwrap();
    until(&mut h, "closes", |h| h.query_all_by_label_contains("Time is up. Closes in 9:").next().is_some());
    one.command(&Command::KeepOpen { secs: 3 }).unwrap();
    *minutes.lock().unwrap() = 1;
    until(&mut h, "marked", |h| h.query_all_by_label_contains("Time is up. Closes in 0:").next().is_some());
    *minutes.lock().unwrap() = 0;
    until(&mut h, "never", |h| h.query_by_label("PC 1: Time is up").is_some());
    assert!(one.status().session.is_some());
}

/// A station whose games save files, in a folder for each session.
#[derive(Default)]
struct Saving {
    dir: PathBuf,
    me: Mutex<Option<std::sync::Weak<Arcade>>>,
}
impl Saving {
    fn arcade(&self) -> Arc<Arcade> {
        self.me.lock().unwrap().as_ref().unwrap().upgrade().unwrap()
    }
    fn keep(&self, session: &str) {
        for g in std::fs::read_dir(self.dir.join(session)).into_iter().flatten().flatten() {
            let game = g.file_name().to_string_lossy().into_owned();
            self.arcade().keep_saves(session, &Saved { title: format!("The {game}"), game, made_with: "test".into() }, &g.path()).ok();
        }
    }
}
impl Station for Saving {
    fn begin(&self, session: &str, _: bool) {
        std::fs::create_dir_all(self.dir.join(session)).unwrap();
    }
    fn end(&self, session: &str) {
        self.keep(session);
        std::fs::remove_dir_all(self.dir.join(session)).unwrap();
    }
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
    fn prepares(&self) -> bool {
        true
    }
    fn customers(&self) -> bool {
        true
    }
    fn prepare(&self, session: &str, _: How) {
        let a = self.arcade();
        for (g, f) in a.customer(session).iter().flat_map(|c| &c.saves).flat_map(|g| g.files.iter().map(move |f| (g, f))) {
            let to = self.dir.join(session).join(&g.game);
            std::fs::create_dir_all(&to).unwrap();
            std::fs::copy(&f.file, to.join(&f.path)).unwrap();
        }
        a.session_ready(session);
    }
    fn collect(&self, session: &str) {
        self.keep(session);
    }
}

#[test]
fn a_visitor_who_comes_back() {
    let d = dir("customers");
    let mut h = open(&d);
    let make = |name: &str| {
        let p = Arc::new(Saving { dir: d.0.join(format!("{name} plays")), ..Saving::default() });
        let a = Arc::new(Arcade::start(Options { port: 0, announce: false, ..Options::new(d.0.join(name), name, "1") }, p.clone()).unwrap());
        *p.me.lock().unwrap() = Some(Arc::downgrade(&a));
        (a, p)
    };
    let ((one, saves), (two, saves2)) = (make("PC 1"), make("PC 2"));
    pair(&mut h, &one);
    pair(&mut h, &two);
    let session = |a: &Arcade| a.status().session.map(|s| s.id).unwrap_or_default();
    click(&mut h, "PC 1: Free");
    click(&mut h, "Start with 30 minutes");
    until(&mut h, "playing", |h| h.query_by_label("PC 1: Playing").is_some());
    let save = |p: &Saving, a: &Arcade, text: &str| {
        let g = p.dir.join(session(a)).join("tux");
        std::fs::create_dir_all(&g).unwrap();
        std::fs::write(g.join("save"), text).unwrap();
    };
    save(&saves, &one, "level 3");
    // kept from the question at the end
    click(&mut h, "End session…");
    click(&mut h, "Keep as a customer…");
    write(&mut h, "Name", "Mia Example");
    click(&mut h, "Keep");
    until(&mut h, "a customer", |_| one.status().session.is_some_and(|s| s.customer.is_some()));
    until(&mut h, "it is said", |h| h.query_by_label("Mia Example is a customer now, and what they saved is being fetched.").is_some());
    until(&mut h, "fetched", |_| one.status().saves.unwrap().waiting.is_empty());
    // at two at once nobody can be
    click(&mut h, "PC 2: Free");
    write(&mut h, "Customer", "mi");
    // a name that was begun starts nothing
    click(&mut h, "Start with 30 minutes");
    assert_eq!(two.status().state, State::Free);
    let today = pogue_today();
    click(&mut h, &format!("Mia Example   {today}"));
    std::thread::sleep(Duration::from_millis(1100));
    click(&mut h, "Start with 30 minutes");
    until(&mut h, "it says where they are", |h| h.query_by_label("Mia Example is playing at PC 1. End that session first.").is_some());
    click(&mut h, "PC 1: Playing");
    click(&mut h, "End session…");
    until(&mut h, "nothing goes", |h| h.query_by_label("The games there are closed. What a customer saved is kept on this computer.").is_some());
    click(&mut h, "End it");
    until(&mut h, "free", |h| h.query_by_label("PC 1: Free").is_some());
    click(&mut h, "PC 2: Free");
    write(&mut h, "Customer", "mia");
    click(&mut h, &format!("Mia Example   {today}"));
    std::thread::sleep(Duration::from_millis(1100));
    click(&mut h, "Start with 30 minutes");
    until(&mut h, "there", |h| h.query_by_label("PC 2: Playing").is_some());
    assert_eq!(std::fs::read_to_string(saves2.dir.join(session(&two)).join("tux/save")).unwrap(), "level 3");
    events::keep(&d.0.join("PC 2"), What::Launched { game: "Tux".into(), kind: "linux".into(), with: vec![] }).unwrap();
    save(&saves2, &two, "level 4");
    click(&mut h, "End session…");
    click(&mut h, "End it");
    until(&mut h, "free", |h| h.query_by_label("PC 2: Free").is_some());
    // their page
    click(&mut h, "Customers");
    click(&mut h, "Mia Example");
    until(&mut h, "both visits", |h| h.query_all_by_label("Tux").next().is_some());
    click(&mut h, "Saves");
    until(&mut h, "an earlier one", |h| h.query_by_label("Go back to this one").is_some());
    click(&mut h, "Go back to this one");
    until(&mut h, "it counts", |h| h.query_by_label("Counts now").is_some());
    click(&mut h, "Log");
    until(&mut h, "the log", |h| h.query_all_by_label("PC 2 started Tux").count() > 1);
    assert!(h.query_by_label("PC 2 was added to the stations").is_none());
    click(&mut h, "Details");
    click(&mut h, "Delete this customer…");
    click(&mut h, "Delete");
    until(&mut h, "nobody", |h| h.query_by_label("No customers yet. Add one here, or choose “Keep as a customer…” while a visitor plays.").is_some());
}

fn pogue_today() -> String {
    let o = std::process::Command::new("date").arg("+%Y-%m-%d").output().unwrap();
    String::from_utf8(o.stdout).unwrap().trim().into()
}

/// A station whose visitors log in.
#[derive(Default)]
struct Till(Mutex<Option<std::sync::Weak<Arcade>>>);
impl Station for Till {
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {}
    fn lock(&self, _: State) {}
    fn unlock(&self) {}
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
    fn prepares(&self) -> bool {
        true
    }
    fn prepare(&self, session: &str, _: How) {
        self.0.lock().unwrap().as_ref().and_then(|a| a.upgrade()).unwrap().session_ready(session);
    }
    fn customers(&self) -> bool {
        true
    }
    fn accounts(&self) -> bool {
        true
    }
}

#[test]
fn credit_and_codes() {
    use pogue_arcade_protocol::accounts::Accounts;
    let d = dir("credit");
    let mut h = open(&d);
    let o = Options { port: 0, announce: false, ..Options::new(d.0.join("PC 1"), "PC 1", "1") };
    let till = Arc::new(Till::default());
    let one = Arc::new(Arcade::start(o, till.clone()).unwrap());
    *till.0.lock().unwrap() = Some(Arc::downgrade(&one));
    pair(&mut h, &one);
    // the desk allows it
    click(&mut h, "Credit");
    click(&mut h, "Customers can log in at the stations by themselves");
    until(&mut h, "the station knows", |_| one.logins().is_some_and(|(r, there)| r.log_in && there));
    // a code for one place
    click(&mut h, "Guest codes");
    click(&mut h, "30 min");
    write(&mut h, "Code", "tea4two");
    click(&mut h, "Make the code");
    until(&mut h, "made", |h| h.query_all_by_label("TEA4TWO").next().is_some());
    click(&mut h, "Close");
    // it is used at the station
    let id = one.ask_desk(Wish::Code { code: Secret("tea4two".into()) }).unwrap();
    until(&mut h, "logged in", |_| one.said(&id) == Some(Said::Done));
    until(&mut h, "playing", |h| h.query_by_label("PC 1: Playing").is_some());
    // more time goes to the code, not to the session
    click(&mut h, "PC 1: Playing");
    click(&mut h, "15");
    click(&mut h, "Add 15 minutes");
    // the second click of a double click gives nothing more
    click(&mut h, "Add 15 minutes");
    until(&mut h, "it has more", |_| one.account().is_some_and(|(_, u)| u.limit_ms == 45 * 60_000));
    std::thread::sleep(Duration::from_millis(1100));
    h.step();
    assert_eq!(one.account().unwrap().1.limit_ms, 45 * 60_000);
    click(&mut h, "Log off");
    until(&mut h, "off", |h| h.query_by_label("PC 1: Free").is_some());
    // a customer with a PIN
    click(&mut h, "Customers");
    write(&mut h, "Name", "Kim");
    click(&mut h, "Add a customer");
    click(&mut h, "Credit");
    write(&mut h, "Email address or username", "kim@example.com");
    write(&mut h, "PIN", "12");
    click(&mut h, "Save");
    until(&mut h, "too short", |h| h.query_by_label("A PIN has 4 to 12 digits.").is_some());
    write(&mut h, "PIN", "34");
    click(&mut h, "Save");
    click(&mut h, "Pass");
    click(&mut h, "1 week");
    click(&mut h, "Add Pass for 7 days");
    // nor on their page
    click(&mut h, "Add Pass for 7 days");
    until(&mut h, "added", |h| h.query_by_label("Added: Pass for 7 days").is_some());
    assert_eq!(h.query_all_by_label("Not begun yet: Pass for 7 days").count(), 1);
    let log_in = |pin: &str| one.ask_desk(Wish::LogIn { login: Secret("Kim@example.com".into()), pin: Secret(pin.into()), code: None }).unwrap();
    let id = log_in("4321");
    until(&mut h, "refused", |_| one.said(&id) == Some(Said::Wrong));
    let id = log_in("1234");
    until(&mut h, "logged in", |_| one.said(&id) == Some(Said::Done));
    until(&mut h, "seen there", |h| h.query_by_label("Logged in at PC 1").is_some());
    // nothing that is secret is in the files
    let mut all = vec![d.0.clone()];
    while let Some(f) = all.pop() {
        if f.is_dir() {
            all.extend(std::fs::read_dir(&f).unwrap().flatten().map(|e| e.path()));
        } else {
            let text = std::fs::read(&f).unwrap_or_default();
            assert!(!text.windows(6).any(|w| w == b"\"1234\""), "{}", f.display());
        }
    }
    drop(h);
    let a = Accounts::open(d.0.join("app/accounts")).unwrap();
    assert!(a.codes()[0].credit_ms(a.now()) > 44 * 60_000);
}

/// As the program has it: whoever draws the window holds the app.
#[test]
fn the_certificate_is_copied() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let d = dir("certificate");
        std::fs::create_dir_all(d.0.join("app/payments")).unwrap();
        std::fs::write(d.0.join("app/payments/payments.json"), r#"{"on":true,"port":0}"#).unwrap();
        let (folder, from) = (d.0.join("app"), d.0.join("net").display().to_string());
        let mut w: Option<pogue_manager::Window> = None;
        let mut h = Harness::builder().with_size(egui::vec2(1180.0, 900.0)).build(move |ctx| match &w {
            Some(w) => w.app().show(ctx),
            None => w = Some(pogue_manager::Window::new(pogue_manager::App::with(ctx, &folder, Some(from.clone()), Some(from.clone())).unwrap(), ctx)),
        });
        click(&mut h, "Credit");
        click(&mut h, "Payments and websites");
        click(&mut h, "Address and certificate");
        until(&mut h, "the button", |h| h.query_by_label("Copy the certificate").is_some());
        h.get_by_label("Copy the certificate").click();
        let copied = (0..5).any(|_| {
            h.step();
            h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t.contains("BEGIN CERTIFICATE")))
        });
        let _ = tx.send(copied);
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(90)), Ok(true), "the window hangs");
}

/// A station that others can be filled from, with made-up files.
struct Full {
    all: Vec<pogue_arcade_protocol::pull::Given>,
    bundle: Vec<u8>,
}
impl pogue_arcade_protocol::pull::Gives for Full {
    fn list(&self, _: &dyn Fn() -> bool) -> Option<Vec<pogue_arcade_protocol::pull::Given>> {
        Some(self.all.clone())
    }
    fn make(&self, name: &str, to: &std::path::Path, progress: &dyn Fn(u8), _: &dyn Fn() -> bool) -> Result<(), Why> {
        assert_eq!(name, "win:one");
        progress(50);
        std::fs::write(to, &self.bundle).map_err(|_| Why::Disk)
    }
}

/// No internet anywhere: one station fills a new desk, whose Pogue is installed from there too, and another station gets it from the desk.
#[test]
fn a_station_fills_a_new_desk() {
    use pogue_arcade_protocol::files::Keeping;
    use pogue_arcade_protocol::message::{Give, GiveKind};
    use pogue_arcade_protocol::pull::{Given, Giving};
    use std::io::Write;
    let d = dir("pull");
    let from = d.0.join("from");
    std::fs::create_dir_all(&from).unwrap();
    let mut n = 0;
    let mut file = |kind: GiveKind, name: &str, version: &str, data: &[u8]| {
        n += 1;
        let path = from.join(n.to_string());
        std::fs::write(&path, data).unwrap();
        let (sha256, size) = sha256(&path).unwrap();
        Given { give: Give { kind, name: name.into(), version: version.into(), size, sha256, ..Give::default() }, path: Some(path) }
    };
    // it installs itself, notes what it is asked, and says it has what it is given
    let (app, log) = (d.0.join("app"), d.0.join("asked"));
    let here = app.join("pogue");
    let pogue = format!(r#"#!/bin/sh
echo "$1" >> "{log}"
case "$1" in
  --version) echo "pogue 0.9.2" ;;
  --install-self) cp "$0" "{here}.new" && mv "{here}.new" "{here}" ;;
  --desk-state) [ -e "{app}/own" ] && o=true || o=false; [ -e "{app}/station" ] && s=true || s=false
    echo '{{"version":"0.9.2","station":'$s',"own_prefixes":'$o'}}' ;;
  --own-prefixes) touch "{app}/own" ;;
  --take-files) cp "$2/files.json" "{app}/took.json"
    for f in $(ls "$2" | grep -v json); do echo '{{"sha256":"'$f'","how":"done","why":""}}'; done; echo "progress 1.00" ;;
  --take-game) cp "$2" "{app}/took.pogue"; echo '{{"how":"done","ids":["win:here"],"why":""}}' ;;
  --games-for-stations) echo '[{{"id":"win:here","title":"Commander","kind":"dos","size":5,"whole":true,"changed":7}}]' ;;
  *) exit 2 ;;
esac
"#, log = log.display(), here = here.display(), app = app.display());
    let sum = |b: &[u8]| {
        std::fs::write(d.0.join("sum"), b).unwrap();
        sha256(&d.0.join("sum")).unwrap().0
    };
    let (runner, system, firmware) = (b"a made-up runner".to_vec(), b"a made-up system".repeat(400_000), b"made-up software".to_vec());
    let list = format!("runtime v7 {} 0.9.0 https://example.org/a\nfirmware 4.93 {} 0 https://example.org/b\n", sum(&runner), sum(&firmware));
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    z.start_file("pogue.json", zip::write::SimpleFileOptions::default()).unwrap();
    z.write_all(br#"{"format":1,"games":[{"kind":"dos","title":"Commander"}]}"#).unwrap();
    let bundle = z.finish().unwrap().into_inner();
    let mut all = vec![
        file(GiveKind::File, "pogue", "0.9.2", pogue.as_bytes()),
        file(GiveKind::File, "list/downloads_ps3.txt", "", list.as_bytes()),
        file(GiveKind::File, "ps3/runtime", "v7", &runner),
        file(GiveKind::File, "ps3/firmware", "4.93", &firmware),
        file(GiveKind::File, "android/system", "1", &system),
        file(GiveKind::File, "vb9run.exe", "1", b"for old games"),
        file(GiveKind::Own, "ps2/made up.bin", "", b"made up: Version 1"),
    ];
    all.push(Given { give: Give { kind: GiveKind::Game, name: "win:one".into(), title: "Commander".into(), runs_on: "dos".into(), size: bundle.len() as u64, ..Give::default() }, path: None });
    all.push(Given { give: Give { kind: GiveKind::File, name: "dosbox-x".into(), version: "1".into(), size: 0, ..Give::default() }, path: None });
    let gives = Some(Giving { dir: d.0.join("one/gives"), with: Arc::new(Full { all, bundle: bundle.clone() }) });
    let one = Arcade::start(Options { port: 0, announce: false, gives, ..Options::new(d.0.join("one"), "PC 1", "0.9.2") }, Arc::new(Room::default())).unwrap();
    // one that lacks everything, and is too old to give anything
    let have = d.0.join("two/have");
    std::fs::create_dir_all(&have).unwrap();
    let files = Some(Keeping { dir: d.0.join("two/coming"), with: Arc::new(Stock(have.clone(), Mutex::default())) });
    let two = Arcade::start(Options { port: 0, announce: false, files, ..Options::new(d.0.join("two"), "PC 2", "0.9.1") }, Arc::new(Room::default())).unwrap();

    let mut h = open(&d);
    pair(&mut h, &one);
    pair(&mut h, &two);
    click(&mut h, "Games");
    click(&mut h, "Add from Pogue on this computer…");
    until(&mut h, "there is none", |h| h.query_by_label("Install Pogue").is_some());
    // without internet, and with no copy here
    click(&mut h, "Install Pogue");
    until(&mut h, "it says so", |h| h.query_by_label_contains("It didn't work").is_some());
    assert!(!here.exists());
    click(&mut h, "From a station…");
    until(&mut h, "what it has", |h| h.query_by_label("Android").is_some() && h.query_by_label("Commander").is_some());
    // nothing comes that the owner didn't agree to, as none of it is published
    let came = || std::fs::read_dir(app.join("pulled/came")).map_or(0, |d| d.count());
    until(&mut h, "it can't be compared", |h| h.query_by_label_contains("couldn't be compared with the published lists").is_some());
    assert!(h.query_by_label("1 can't be given").is_some());
    click(&mut h, "Take them");
    for _ in 0..20 {
        h.step();
    }
    assert_eq!(came(), 0);
    click(&mut h, "Take these too: I trust this station");
    until(&mut h, "how much", |h| h.query_by_label("Take 6.4 MB").is_some());
    click(&mut h, "Take 6.4 MB");
    until(&mut h, "it is here", |h| h.query_by_label("Everything you chose is here.").is_some() && h.query_by_label("Install Pogue").is_some());
    assert_eq!(came(), 0, "each has its place");
    click(&mut h, "Install Pogue");
    until(&mut h, "it went into Pogue", |_| app.join("took.json").is_file() && app.join("took.pogue").is_file());
    assert!(app.join("own").exists(), "each game can be packed by itself");
    let took: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(app.join("took.json")).unwrap()).unwrap();
    assert_eq!(took.len(), 7);
    assert!(took.iter().any(|t| t["name"] == "ps2/made up.bin" && t["own"] == true));
    assert_eq!(std::fs::read(app.join("took.pogue")).unwrap(), bundle);
    until(&mut h, "it can be started", |h| h.query_by_label("Start Pogue").is_some());
    assert!(h.query_by_label("Give each its own prefix").is_none());
    // the game is that of the Pogue here now
    let games = || std::fs::read_to_string(app.join("games.json")).unwrap();
    until(&mut h, "it is known", |_| games().contains("win:here"));
    // the runner is among the updates, with what the list says of it
    let found = std::fs::read_to_string(app.join("updates/found.json")).unwrap();
    assert!(found.contains("ps3/runtime") && found.contains("\"0.9.0\"") && !found.contains("firmware"), "{found}");

    // and the other station gets it from here; Android only when the owner says so
    click(&mut h, "Back to the games");
    click(&mut h, "Close");
    until(&mut h, "the BIOS", |_| have.join(sum(b"made up: Version 1")).is_file());
    click(&mut h, "Updates");
    click(&mut h, "Files for the stations");
    click(&mut h, "Keep them up to date and give them to every station");
    until(&mut h, "it comes", |_| have.join(sum(&firmware)).is_file() && have.join(sum(b"for old games")).is_file() && have.join(sum(list.as_bytes())).is_file());
    assert!(!have.join(sum(&system)).exists());
    click(&mut h, "Android");
    until(&mut h, "that too", |_| have.join(sum(&system)).is_file());
    click(&mut h, "Close");

    // all of it is known to be here now
    click(&mut h, "Games");
    click(&mut h, "Take from a station…");
    until(&mut h, "the last one", |h| h.query_by_label("Take more").is_some());
    click(&mut h, "Take more");
    until(&mut h, "all is here", |h| h.query_by_label("Android").is_some() && h.query_by_label("Take them").is_some());
    drop(one);
    drop(h);
    // at a computer that is a station the Pogue isn't worked with
    std::fs::write(app.join("station"), "").unwrap();
    std::fs::write(&log, "").unwrap();
    let mut h = open(&d);
    click(&mut h, "Games");
    click(&mut h, "Add from Pogue on this computer…");
    until(&mut h, "it says so", |h| h.query_by_label_contains("This computer is set up as a station").is_some());
    assert!(!std::fs::read_to_string(&log).unwrap().contains("--games"));
}
