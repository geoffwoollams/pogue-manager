//! The app itself, clicked through without a display, with real stations.
use eframe::egui;
use egui::Key;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pogue_arcade_protocol::{message::*, station::*};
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
    let d = std::env::temp_dir().join(format!("pogue-arcade-app-{}-{name}", std::process::id()));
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
    let mut app: Option<pogue_arcade::App> = None;
    Harness::builder().with_size(egui::vec2(1180.0, 900.0)).build(move |ctx| {
        // its fonts are there from the next frame on
        match &mut app {
            Some(a) => a.show(ctx),
            None => app = Some(pogue_arcade::App::new(ctx, &folder).unwrap()),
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
