//! Backups, and going back to them, clicked through without a display.
#[path = "../../protocol/tests/left/mod.rs"]
mod left;
use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pogue_arcade_protocol::accounts::{Accounts, Gift};
use pogue_arcade_protocol::customers::Customers;
use pogue_arcade_protocol::station::Saved;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type App = std::rc::Rc<std::cell::RefCell<Option<pogue_manager::App>>>;
struct Desk(Harness<'static>, App);
impl Desk {
    fn open(d: &Dir) -> Desk {
        let (folder, from) = (d.0.join("app"), d.0.join("net").display().to_string());
        let app: App = Default::default();
        let a = app.clone();
        let h = Harness::builder().with_size(egui::vec2(1180.0, 1000.0)).build(move |ctx| {
            let mut a = a.borrow_mut();
            match &mut *a {
                Some(a) => a.show(ctx),
                None => *a = Some(pogue_manager::App::with(ctx, &folder, Some(from.clone()), Some(from.clone())).unwrap()),
            }
        });
        Desk(h, app)
    }
    fn until(&mut self, what: &str, f: impl Fn(&Harness) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            self.0.step();
            if f(&self.0) {
                return;
            }
            assert!(Instant::now() < end, "never: {what}\n{:#?}", self.0.query_all_by(|_| true).filter_map(|n| n.label()).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn sees(&mut self, text: &str) {
        self.until(text, |h| h.query_all_by_label_contains(text).next().is_some());
    }
    fn click(&mut self, label: &str) {
        self.until(label, |h| h.query_all_by_label(label).next().is_some());
        self.0.query_all_by_label(label).last().unwrap().click();
        self.0.step();
        self.0.step();
    }
    fn write(&mut self, label: &str, text: &str) {
        use egui::accesskit::Role::{PasswordInput, TextInput};
        let role = |h: &Harness| [TextInput, PasswordInput].into_iter().find(|r| h.query_by_role_and_label(*r, label).is_some());
        self.until(label, |h| role(h).is_some());
        let role = role(&self.0).unwrap();
        self.0.get_by_role_and_label(role, label).focus();
        self.0.step();
        self.0.get_by_role_and_label(role, label).type_text(text);
        self.0.step();
    }
    fn close(self) {
        drop(self.0);
        drop(self.1);
    }
    fn backups(&mut self) {
        self.click("Settings");
        self.click("Backups");
    }
}

fn save(d: &Dir, c: &Customers, id: &str, game: &str, text: &str) {
    let root = d.0.join("played");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("slot")).unwrap();
    std::fs::write(root.join("slot/save"), text).unwrap();
    std::fs::write(root.join("always"), "the same").unwrap();
    c.take_in(id, &Saved { game: game.into(), title: game.to_uppercase(), ..Saved::default() }, &root).unwrap();
}
fn saved(c: &Customers, id: &str, game: &str) -> String {
    let mut out = String::new();
    c.each_save(id, |s, path| {
        if s.game == game {
            out = std::fs::read_to_string(path(s.files.iter().find(|f| f.path == "slot/save").unwrap())).unwrap();
        }
        Ok(())
    }).unwrap();
    out
}
fn files(d: &Path) -> Vec<PathBuf> {
    let mut all: Vec<_> = std::fs::read_dir(d).unwrap().flatten().map(|f| f.path()).collect();
    all.sort();
    all
}

/// Two customers, one with credit; and a folder that backups go to.
fn begin(name: &str, settings: &str) -> (Dir, PathBuf, [String; 2]) {
    let d = left::temp("pogue-manager-backups-").join(format!("pogue-manager-backups-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("app")).unwrap();
    std::fs::create_dir_all(d.join("drive")).unwrap();
    std::fs::write(d.join("app/settings.json"), r#"{"language":"en","sound":false}"#).unwrap();
    std::fs::create_dir_all(d.join("app/games")).unwrap();
    std::fs::write(d.join("app/games/a.pogue"), "a game").unwrap();
    let d = Dir(d);
    let c = Customers::open(d.0.join("app/customers")).unwrap();
    let ids = ["Mia", "Kim"].map(|n| c.add(n).unwrap());
    save(&d, &c, &ids[0], "tux", "level 1");
    save(&d, &c, &ids[0], "tux", "level 2");
    save(&d, &c, &ids[0], "chess", "a draw");
    save(&d, &c, &ids[1], "tux", "level 7");
    let a = Accounts::open(d.0.join("app/accounts")).unwrap();
    a.set_login(&ids[0], Some("mia"), Some("1234")).unwrap();
    a.add(&ids[0], &Gift::Credit { secs: 3600 }, "", None).unwrap();
    drop((a, c));
    // the desk's key is made at its first start
    Desk::open(&d).close();
    let key = std::fs::read(d.0.join("app/owner.key")).unwrap();
    let to = d.0.join(format!("drive/pogue-manager-{}", key[32..36].iter().map(|b| format!("{b:02x}")).collect::<String>()));
    std::fs::create_dir(&to).unwrap();
    std::fs::write(d.0.join("app/backup.json"), format!(r#"{{"folders":[{:?},null]{settings}}}"#, d.0.join("drive"))).unwrap();
    (d, to, ids)
}
fn zips(to: &Path) -> Vec<PathBuf> {
    files(to).into_iter().filter(|f| f.extension().is_some_and(|e| e == "zip")).collect()
}

#[test]
fn by_itself_and_everything_back() {
    let (d, to, ids) = begin("all", r#","auto":true"#);
    let mut h = Desk::open(&d);
    h.until("made by itself", |_| !zips(&to).is_empty());
    h.backups();
    h.sees("Last backup: ");
    let kept = files(&to.join("kept"));
    // the two lists and files of three saves, and what is the same in all of them once; no game
    assert!(!kept.is_empty() && kept.iter().all(|f| f.file_name().unwrap().len() == 64));
    // what stays the same isn't stored again
    std::thread::sleep(Duration::from_millis(1100));
    h.click("Back up now");
    h.sees("The backup is made: ");
    // of one day the last stays
    h.until("one of today", |_| zips(&to).len() == 1);
    assert_eq!(files(&to.join("kept")), kept);
    assert!(!d.0.join("app/backup-tmp").exists());
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&zips(&to)[0]).unwrap()).unwrap();
    let names: Vec<String> = (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().to_string()).collect();
    assert!(names.contains(&"files/owner.key".to_string()) && names.contains(&"files/settings.json".into()) && !names.iter().any(|n| n.contains("games/") || n.contains("lock")), "{names:?}");
    h.close();

    // later: she played on, and he is gone
    let c = Customers::open(d.0.join("app/customers")).unwrap();
    save(&d, &c, &ids[0], "tux", "level 9");
    drop(c);
    std::fs::remove_dir_all(d.0.join("app/customers").join(&ids[1])).unwrap();
    let a = Accounts::open(d.0.join("app/accounts")).unwrap();
    a.take(&ids[0], &Gift::Credit { secs: 3000 }).unwrap();
    drop(a);
    let now = std::fs::read(d.0.join("app/backup.json")).unwrap();

    let mut h = Desk::open(&d);
    h.backups();
    h.click("Restore…");
    h.until("a backup", |h| h.query_all_by_label_contains("drive").next().is_some());
    h.0.query_all_by_label_contains("drive").last().unwrap().click();
    h.sees("Everything in this app becomes as it was then:");
    h.click("Restore everything");
    h.sees("The app closes now and opens again");
    h.close();
    let mut h = Desk::open(&d);
    h.backups();
    h.sees("From before a restore");
    h.close();
    let look = || {
        let c = Customers::open(d.0.join("app/customers")).unwrap();
        let a = Accounts::open(d.0.join("app/accounts")).unwrap();
        (saved(&c, &ids[0], "tux"), c.get(&ids[1]).map(|_| saved(&c, &ids[1], "tux")), a.get(&ids[0]).unwrap().credit_ms(a.now()) / 1000)
    };
    assert_eq!(look(), ("level 2".into(), Some("level 7".into()), 3600));
    // games stay, and where backups go too
    assert_eq!(std::fs::read_to_string(d.0.join("app/games/a.pogue")).unwrap(), "a game");
    assert_eq!(std::fs::read(d.0.join("app/backup.json")).unwrap(), now);

    // and back to what was here before
    let mut h = Desk::open(&d);
    h.backups();
    h.click("Go back to it…");
    h.click("Go back to it");
    h.close();
    Desk::open(&d).close();
    assert_eq!(look(), ("level 9".into(), None, 600));
}

#[test]
fn one_customer_with_a_password() {
    let (d, to, ids) = begin("one", "");
    let mut h = Desk::open(&d);
    h.backups();
    h.write("Password", "a long one");
    h.write("Again", "a long one");
    h.click("Set the password");
    h.sees("The password is set.");
    h.click("Back up now");
    h.sees("The backup is made: ");
    h.close();
    // nothing in it says who is a customer, nor what they saved
    for f in zips(&to).into_iter().chain(files(&to.join("kept"))) {
        let b = std::fs::read(&f).unwrap();
        for secret in [&b"Mia"[..], b"level", b"the same", ids[0].as_bytes()] {
            assert!(!b.windows(secret.len()).any(|w| w == secret), "{}", f.display());
        }
    }
    let c = Customers::open(d.0.join("app/customers")).unwrap();
    save(&d, &c, &ids[0], "tux", "level 9");
    save(&d, &c, &ids[0], "chess", "lost");
    drop(c);
    std::fs::write(d.0.join("app/customers/gone.json"), format!(r#"[{{"id":"{}","left":[]}}]"#, ids[1])).unwrap();
    let a = Accounts::open(d.0.join("app/accounts")).unwrap();
    a.take(&ids[0], &Gift::Credit { secs: 3000 }).unwrap();
    drop(a);
    // this desk has forgotten the password
    std::fs::write(d.0.join("app/backup.json"), format!(r#"{{"folders":[{:?},null]}}"#, d.0.join("drive"))).unwrap();

    let mut h = Desk::open(&d);
    h.backups();
    h.click("Restore…");
    h.until("a backup", |h| h.query_all_by_label_contains("drive").next().is_some());
    h.0.query_all_by_label_contains("drive").last().unwrap().click();
    h.write("This backup has a password. Type it in.", "another");
    h.click("Open");
    h.sees("That isn't the password of this backup.");
    h.write("This backup has a password. Type it in.", "a long one");
    h.click("Open");
    h.click("One customer");
    // she is here: one of her games, and nothing else
    h.click("Mia");
    h.until("her games", |h| h.query_all_by_label_contains("CHESS").next().is_some());
    h.0.query_all_by_label_contains("CHESS").last().unwrap().click();
    h.0.step();
    h.click("Restore this customer");
    h.sees("Mia was restored from the backup.");
    // he was deleted, and is somebody new
    h.click("Kim");
    h.sees("This customer was deleted since");
    h.click("Restore this customer");
    h.sees("Kim was restored from the backup.");
    // once more isn't one more of them
    h.click("Kim");
    h.sees("They count from now on.");
    assert!(h.0.query_all_by_label_contains("This customer was deleted since").next().is_none());
    h.click("Restore this customer");
    h.until("done", |h| h.query_all_by_label("Restore this customer").next().is_none() && h.query_all_by_label("Search").next().is_some());
    // her credit, this time
    h.click("Mia");
    h.until("her games", |h| h.query_all_by_label_contains("CHESS").next().is_some());
    for g in ["CHESS", "TUX", "Credit as it was then"] {
        h.0.query_all_by_label_contains(g).last().unwrap().click();
        h.0.step();
    }
    h.click("Restore this customer");
    h.until("done", |h| h.query_all_by_label("Restore this customer").next().is_none() && h.query_all_by_label("Search").next().is_some());
    h.close();
    assert!(!d.0.join("app/bringing-back").exists());

    let c = Customers::open(d.0.join("app/customers")).unwrap();
    assert_eq!((saved(&c, &ids[0], "tux"), saved(&c, &ids[0], "chess")), ("level 2".into(), "lost".into()));
    // what was there before is an earlier one
    assert!(c.saves(&ids[0]).iter().find(|g| g.game == "tux").unwrap().versions.len() >= 4);
    let mut kims = vec![];
    c.read(|c, _, _| if c.name == "Kim" { kims.push(c.id.clone()) });
    assert!(kims.len() == 1 && kims[0] != ids[1]);
    assert_eq!(saved(&c, &kims[0], "tux"), "level 7");
    let a = Accounts::open(d.0.join("app/accounts")).unwrap();
    assert_eq!(a.get(&ids[0]).unwrap().credit_ms(a.now()) / 1000, 3600);
}

#[test]
fn a_drive_that_is_not_there_and_damage() {
    let (d, to, ids) = begin("damage", r#","auto":true"#);
    // not plugged in: it is said, and nothing is made in its place
    std::fs::rename(d.0.join("drive"), d.0.join("away")).unwrap();
    let mut h = Desk::open(&d);
    h.sees("Is the drive plugged in?");
    assert!(!d.0.join("drive").exists());
    std::fs::rename(d.0.join("away"), d.0.join("drive")).unwrap();
    h.backups();
    h.click("Back up now");
    h.sees("The backup is made: ");
    h.until("no longer said", |h| h.query_all_by_label_contains("Is the drive plugged in?").next().is_none());
    h.close();
    // a save in it is damaged, and the rest comes back all the same
    for f in files(&to.join("kept")) {
        let b = std::fs::read(&f).unwrap();
        std::fs::write(&f, &b[..b.len() / 2]).unwrap();
    }
    let restore = |h: &mut Desk| {
        h.backups();
        h.click("Restore…");
        h.until("a backup", |h| h.query_all_by_label_contains("drive").next().is_some());
        h.0.query_all_by_label_contains("drive").last().unwrap().click();
        h.0.step();
    };
    let mut h = Desk::open(&d);
    restore(&mut h);
    h.click("One customer");
    h.click("Mia");
    h.click("Restore this customer");
    h.sees("It didn't work: ");
    h.click("Everything");
    h.click("Restore everything");
    // it is asked again before anything changes
    h.sees("were damaged in the backup and are missing.");
    assert!(!d.0.join("app/restoring/ready").exists());
    h.click("Restore everything");
    h.sees("The app closes now and opens again");
    h.close();
    Desk::open(&d).close();
    let c = Customers::open(d.0.join("app/customers")).unwrap();
    assert!(c.get(&ids[0]).is_some() && c.get(&ids[1]).is_some());
    drop(c);
    // the backup's own file is: nothing is changed
    let zip = &zips(&to)[0];
    let mut b = std::fs::read(zip).unwrap();
    let n = b.len() / 3;
    b[n..n + 200].iter_mut().for_each(|x| *x ^= 0x55);
    std::fs::write(zip, b).unwrap();
    let before = files(&d.0.join("app"));
    let mut h = Desk::open(&d);
    restore(&mut h);
    h.until("refused", |h| ["This backup is damaged", "isn't a backup"].iter().any(|t| h.query_all_by_label_contains(t).next().is_some()) || h.query_all_by_label("Restore everything").next().is_some());
    if h.0.query_all_by_label("Restore everything").next().is_some() {
        h.click("Restore everything");
        h.sees("This backup is damaged");
    }
    h.close();
    assert!(!d.0.join("app/restoring").exists());
    assert_eq!(files(&d.0.join("app")), before);
}

/// Two folders, of which one isn't there; and a new version of the app waits for a backup.
#[test]
fn a_second_folder_and_before_an_update() {
    let (d, to, _) = begin("second", "");
    let second = d.0.join("second").join(to.file_name().unwrap());
    std::fs::create_dir_all(&second).unwrap();
    let set = |rest: &str| std::fs::write(d.0.join("app/backup.json"), format!(r#"{{"folders":[{:?},{:?}]{rest}}}"#, d.0.join("drive"), d.0.join("second"))).unwrap();
    set("");
    std::fs::rename(d.0.join("second"), d.0.join("away")).unwrap();
    let mut h = Desk::open(&d);
    h.backups();
    h.click("Back up now");
    h.sees("The backup is made: ");
    h.sees("Is the drive plugged in?");
    h.close();
    assert_eq!(zips(&to).len(), 1);
    // it gets everything the next time, also what the first has had since
    std::fs::rename(d.0.join("away"), d.0.join("second")).unwrap();
    let mut h = Desk::open(&d);
    h.backups();
    h.click("Back up now");
    h.until("in both", |_| zips(&second).len() == 1);
    h.until("finished", |h| h.query_all_by_label("Back up now").next().is_some());
    h.close();
    let names = |d: &Path| files(&d.join("kept")).iter().map(|f| f.file_name().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(names(&to), names(&second));

    // nothing is deleted unless it is ticked, and as much stays as is chosen
    let old = |n: u32| to.join(format!("pogue-manager-auto-2026-01-{n:02}-050000.zip"));
    for n in 1..=20 {
        std::fs::copy(&zips(&to).pop().unwrap(), old(n)).unwrap();
    }
    // (they are named by the second)
    std::thread::sleep(Duration::from_millis(1100));
    // one that somebody gave another name to keep it, and a file that is none
    std::fs::copy(&zips(&to)[0], to.join("before the tournament.zip")).unwrap();
    std::fs::write(to.join("other.zip"), "something").unwrap();
    for (rest, left) in [(r#","clean":false"#, 24), (r#","days":3,"weeks":1"#, 6)] {
        set(rest);
        let mut h = Desk::open(&d);
        h.backups();
        h.click("Back up now");
        h.sees("The backup is made: ");
        h.close();
        assert_eq!(zips(&to).len(), left, "{rest}");
        std::thread::sleep(Duration::from_millis(1100));
    }
    assert_eq!(names(&to), names(&second));

    // a version that is out
    let file = format!("pogue-manager-{}", std::env::consts::ARCH);
    let new = "#!/bin/sh\necho pogue-manager 99.0\n";
    let put = |at: &str, b: &str| {
        let f = d.0.join("net").join(at);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, b).unwrap();
    };
    put("github.com/new", new);
    put("github.com/sum", &format!("{}  {file}\n", pogue_arcade_protocol::update::sha256(&d.0.join("net/github.com/new")).unwrap().0));
    let asset = |n: &str, at: &str| serde_json::json!({ "name": n, "browser_download_url": format!("https://github.com/{at}") });
    put("api.github.com/repos/geoffwoollams/pogue-manager/releases/latest", &serde_json::json!({ "tag_name": "v99.0", "assets": [asset(&file, "new"), asset(&format!("{file}.sha256"), "sum")] }).to_string());
    pogue_manager::sign_folder(&d.0.join("net"));
    let program = d.0.join("app/pogue-manager");
    std::fs::write(&program, "old").unwrap();
    for f in ["drive", "second"] {
        std::fs::rename(d.0.join(f), d.0.join(format!("{f} away"))).unwrap();
    }
    let mut h = Desk::open(&d);
    h.click("Update…");
    h.click("Yes, update");
    // without one it is asked again
    h.sees("The backup didn't work: ");
    assert_eq!(std::fs::read_to_string(&program).unwrap(), "old");
    for f in ["drive", "second"] {
        std::fs::rename(d.0.join(format!("{f} away")), d.0.join(f)).unwrap();
    }
    h.click("Not now");
    h.click("Update…");
    h.click("Update without a backup");
    h.sees("The new version starts as soon as everything else is finished.");
    assert_eq!(std::fs::read_to_string(&program).unwrap(), new);
    h.close();
    let before = zips(&to);
    std::fs::write(&program, "old").unwrap();
    let mut h = Desk::open(&d);
    h.click("Update…");
    h.click("Yes, update");
    h.sees("The new version starts as soon as everything else is finished.");
    assert_ne!(zips(&to), before);
    h.close();
}

/// What is typed about a customer is kept without a button, whichever way somebody leaves; and it comes back with them.
#[test]
fn notes() {
    let (d, _, ids) = begin("notes", "");
    let note = || Customers::open(d.0.join("app/customers")).unwrap().get(&ids[0]).unwrap().note;
    let mut h = Desk::open(&d);
    let label = "Anything worth knowing about them. Only seen here, and saved as you type.";
    let write = |h: &mut Desk, text: &str| {
        h.click("Notes");
        h.sees(label);
        let role = egui::accesskit::Role::MultilineTextInput;
        h.0.get_by_role_and_label(role, label).focus();
        h.0.step();
        h.0.get_by_role_and_label(role, label).type_text(text);
        h.0.step();
    };
    h.click("Customers");
    h.click("Mia");
    write(&mut h, "Likes the window seat.\nAllergic to nuts.");
    // to another part of the page at once
    h.click("Details");
    h.click("Notes");
    write(&mut h, " Owes $5.");
    // and out of the window
    h.0.press_key(egui::Key::Escape);
    h.0.step();
    h.0.press_key(egui::Key::Escape);
    h.0.step();
    h.0.step();
    h.close();
    let n = note();
    assert!(n.contains("Likes the window seat.\nAllergic to nuts.") && n.contains("Owes $5."), "{n:?}");
    // or nobody leaves, and it is saved by itself
    let mut h = Desk::open(&d);
    h.click("Customers");
    h.click("Mia");
    write(&mut h, "Paid.");
    let file = d.0.join("app/customers").join(&ids[0]).join("person.json");
    h.until("saved by itself", |_| std::fs::read_to_string(&file).unwrap().contains("Paid."));
    // or the app ends in the middle of it
    write(&mut h, "Until next w");
    h.close();
    assert!(note().contains("Until next w"));
}

/// What was renamed still has its files; a damaged save doesn't keep a backup with a password from being made; and a customer whom
/// the app can't read is in it.
#[test]
fn damage_on_this_computer() {
    let (d, to, ids) = begin("here", r#","key":null"#);
    let mut h = Desk::open(&d);
    h.backups();
    h.write("Password", "a long one");
    h.write("Again", "a long one");
    h.click("Set the password");
    h.sees("The password is set.");
    h.close();
    let hers = d.0.join("app/customers").join(&ids[0]);
    let game = files(&hers).into_iter().find(|f| f.is_dir()).unwrap();
    std::fs::write(&files(&game)[0], "x").unwrap();
    std::fs::write(d.0.join("app/customers").join(&ids[1]).join("person.json"), "{").unwrap();
    let mut h = Desk::open(&d);
    h.backups();
    h.click("Back up now");
    h.sees("The backup is made: ");
    h.sees("damaged on this computer");
    h.close();
    assert_eq!(zips(&to).len(), 1);
    // back again, he is as he was: nobody the app can read, and nothing of his is gone
    let his = d.0.join("app/customers").join(&ids[1]);
    let had = files(&his);
    std::fs::remove_dir_all(&his).unwrap();
    let mut h = Desk::open(&d);
    h.backups();
    h.click("Restore…");
    h.until("a backup", |h| h.query_all_by_label_contains("drive").next().is_some());
    h.0.query_all_by_label_contains("drive").last().unwrap().click();
    h.click("Restore everything");
    h.sees("The app closes now and opens again");
    h.close();
    Desk::open(&d).close();
    assert_eq!(files(&his), had);
    assert!(d.0.join("app/accounts").join(format!("{}.json", ids[0])).exists());
}
