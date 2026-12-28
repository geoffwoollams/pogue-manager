//! Visitors log in at real stations over real connections, with what a real desk has of them.
mod left;
use pogue_arcade_protocol::accounts::{Changed, Code, Gift, Settings};
use pogue_arcade_protocol::events::What;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::*;
use pogue_arcade_protocol::owner::*;
use pogue_arcade_protocol::station::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Program {
    arcade: Mutex<Option<std::sync::Weak<Arcade>>>,
    /// The games are stopped.
    stopped: AtomicBool,
    covered: AtomicBool,
    name: Mutex<String>,
    /// None: it can't say.
    runs: Mutex<Option<Vec<Running>>>,
    closed: Mutex<Vec<(String, String)>>,
}
impl Station for Program {
    fn running(&self) -> Option<Vec<Running>> {
        self.runs.lock().unwrap().clone()
    }
    fn close_game(&self, id: &str, by: &str) {
        self.closed.lock().unwrap().push((id.into(), by.into()));
        self.runs.lock().unwrap().iter_mut().for_each(|r| r.retain(|g| g.id != id));
    }
    fn begin(&self, _: &str, _: bool) {}
    fn end(&self, _: &str) {}
    fn lock(&self, _: State) {
        self.stopped.store(true, SeqCst);
        self.covered.store(true, SeqCst);
    }
    fn away(&self) {
        self.covered.store(true, SeqCst);
    }
    fn unlock(&self) {
        self.stopped.store(false, SeqCst);
        self.covered.store(false, SeqCst);
    }
    fn warn(&self, _: u64) {}
    fn message(&self, _: &str) {}
    fn game(&self) -> Option<String> {
        None
    }
    fn rename(&self, name: &str, _: bool) -> Result<String, String> {
        *self.name.lock().unwrap() = name.into();
        Ok(name.into())
    }
    fn prepares(&self) -> bool {
        true
    }
    fn prepare(&self, session: &str, _: How) {
        until("it knows itself", || self.arcade.lock().unwrap().is_some());
        let a = self.arcade.lock().unwrap().as_ref().unwrap().upgrade();
        a.iter().for_each(|a| a.session_ready(session));
    }
    fn customers(&self) -> bool {
        true
    }
    fn accounts(&self) -> bool {
        true
    }
}

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = left::temp("pogue-arcade-logins-").join(format!("pogue-arcade-logins-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Pc {
    a: Arc<Arcade>,
    p: Arc<Program>,
}
impl Pc {
    fn new(dir: &Path, name: &str) -> Pc {
        let p = Arc::new(Program::default());
        let mut o = Options::new(dir.join(name), name, "1");
        (o.port, o.announce) = (0, false);
        let a = Arc::new(Arcade::start(o, p.clone()).unwrap());
        *p.arcade.lock().unwrap() = Some(Arc::downgrade(&a));
        Pc { a, p }
    }
    fn ask(&self, w: Wish) -> Said {
        let id = self.a.ask_desk(w).unwrap();
        until("an answer", || self.a.said(&id).is_some());
        self.a.said(&id).unwrap()
    }
    fn log_in(&self, login: &str, pin: &str) -> Said {
        self.ask(Wish::LogIn { login: Secret(login.into()), pin: Secret(pin.into()), code: None })
    }
    fn code(&self, code: &str) -> Said {
        self.ask(Wish::Code { code: Secret(code.into()) })
    }
    fn state(&self) -> State {
        self.a.status().state
    }
    fn plays(&self) {
        until("it plays", || self.state() == State::Playing);
    }
    fn left(&self) -> u64 {
        self.a.status().left_secs
    }
}

fn desk(dir: &Path) -> Console {
    let d = Console::open(&dir.join("desk"), "desk", Arc::new(|| {})).unwrap();
    d.set_accounts(Settings { on: true, join: true, ..Settings::default() }).unwrap();
    d
}
fn pair(pc: &Pc, d: &Console) -> Public {
    let before: Vec<Public> = d.stations().iter().map(|s| s.key).collect();
    let Pairing::Code { code, .. } = pc.a.start_pairing() else { panic!() };
    d.pair(&format!("127.0.0.1:{}", pc.a.port()), &code).unwrap();
    let key = d.stations().iter().map(|s| s.key).find(|k| !before.contains(k)).unwrap();
    until("logging in is offered", || pc.a.logins().is_some_and(|l| l.0.log_in && l.1));
    key
}
fn customer(d: &Console, name: &str, pin: &str) -> String {
    let id = d.customers().add(name).unwrap();
    d.accounts().set_login(&id, Some(name), Some(pin)).unwrap();
    id
}
const HOUR: Gift = Gift::Credit { secs: 3600 };

#[test]
fn a_visitor_logs_in_and_off() {
    let dir = Dir::new();
    let (a, b, d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    let (ka, kb) = (pair(&a, &d), pair(&b, &d));
    let mia = customer(&d, "mia@example.com", "4711");
    assert_eq!(a.log_in("mia@example.com", "4712"), Said::Wrong);
    assert_eq!(a.log_in("mia@example.com", "4711"), Said::NoCredit);
    assert_eq!(d.put_on(&mia, &HOUR, "", None), Ok(true));
    assert_eq!(a.log_in("Mia@Example.com ", "4711"), Said::Done);
    a.plays();
    assert_eq!(a.a.account().unwrap().0.login, "mia@example.com");
    assert!((3590..=3600).contains(&a.left()));
    assert_eq!(b.log_in("mia@example.com", "4711"), Said::IsAt { station: "a".into() });
    // the desk adds time while they play, and it is there at once
    d.put_on(&mia, &HOUR, "", None).unwrap();
    until("more time", || a.left() > 3700);
    // time isn't given past the account
    let session = a.a.status().session.unwrap().id;
    d.give(&ka, Some(&session), Command::AddTime { secs: 60 });
    until("refused", || d.events().iter().any(|e| matches!(e, Event::Done { refused: Some(Refusal::Account), .. })));
    // a break: covered, and the games go on
    a.a.pause().unwrap();
    until("covered", || a.p.covered.load(SeqCst));
    assert!(!a.p.stopped.load(SeqCst));
    assert_eq!(a.a.resume("1234"), Resumed::Wrong);
    assert_eq!(a.a.resume("4711"), Resumed::Yes);
    until("uncovered", || !a.p.covered.load(SeqCst));
    // or at the desk, as after the program was started again
    a.a.pause().unwrap();
    until("the desk knows", || d.accounts().get(&mia).unwrap().open.iter().any(|o| o.paused));
    assert_eq!(a.log_in("mia@example.com", "4711"), Said::Done);
    a.plays();
    a.a.log_off().unwrap();
    until("counted", || d.accounts().get(&mia).unwrap().open.is_empty() && a.a.status().accounts.unwrap().over.is_empty());
    let p = d.accounts().get(&mia).unwrap();
    let Some(Changed::Used { ms, .. }) = p.changes.last().map(|c| c.what.clone()) else { panic!("{:?}", p.changes) };
    assert_eq!(p.credit_ms(d.accounts().now()) + ms, 7_200_000);
    until("the other one", || b.log_in("mia@example.com", "4711") == Said::Done);
    b.plays();
    // the desk ends it
    assert!(d.log_off(&mia).is_empty());
    until("free", || b.state() == State::Free);
    let _ = kb;
    let told = |f: &dyn Fn(&What) -> bool| d.log().read(|l| l.iter().any(|e| f(&e.what)));
    until("the log", || told(&|w| *w == What::LoggedIn) && told(&|w| *w == What::OnBreak) && told(&|w| matches!(w, What::CreditAdded { secs: 3600, .. })));
    let all = d.log().read(|l| format!("{l:?}"));
    assert!(!all.contains("4711") && !all.contains("4712"));
}

#[test]
fn with_the_desk_away() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    pair(&a, &d);
    let mia = customer(&d, "mia", "4711");
    d.put_on(&mia, &HOUR, "", None).unwrap();
    assert_eq!(a.log_in("mia", "4711"), Said::Done);
    a.plays();
    drop(d);
    until("it isn't there", || !a.a.logins().unwrap().1);
    // playing, a break and logging off go on without it
    assert_eq!(a.state(), State::Playing);
    a.a.pause().unwrap();
    assert_eq!(a.a.resume("4711"), Resumed::Yes);
    a.a.log_off().unwrap();
    let used = a.a.status().accounts.unwrap().over[0].used_ms;
    assert!(used > 5000);
    let d = desk(&dir.0);
    until("counted", || a.a.status().accounts.unwrap().over.is_empty());
    let p = d.accounts().get(&mia).unwrap();
    assert_eq!(p.credit_ms(d.accounts().now()), 3_600_000 - used);
    assert!(p.open.is_empty());
}

#[test]
fn at_two_at_once() {
    let dir = Dir::new();
    let (a, b, d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    pair(&a, &d);
    pair(&b, &d);
    let mia = customer(&d, "mia", "4711");
    d.accounts().set_many(&mia, true).unwrap();
    d.put_on(&mia, &HOUR, "", None).unwrap();
    assert_eq!(a.log_in("mia", "4711"), Said::Done);
    a.plays();
    assert_eq!(b.log_in("mia", "4711"), Said::Done);
    b.plays();
    until("each has half", || a.left() <= 1800 && b.left() <= 1800);
    b.a.log_off().unwrap();
    until("one has the rest", || a.left() > 3500);
    // deleted at the desk: they are logged off, and the station forgets them
    d.drop_customer(&mia).unwrap();
    until("free", || a.state() == State::Free && a.a.status().accounts.unwrap().over.is_empty());
    assert_eq!(a.log_in("mia", "4711"), Said::Wrong);
}

#[test]
fn codes_and_new_accounts() {
    let dir = Dir::new();
    let (a, b, d) = (Pc::new(&dir.0, "a"), Pc::new(&dir.0, "b"), desk(&dir.0));
    pair(&a, &d);
    pair(&b, &d);
    let text = pogue_arcade_protocol::accounts::new_code();
    let id = d.accounts().make_code(Code { text: text.clone(), ..Code::default() }, &[HOUR]).unwrap();
    assert_eq!(a.code("NOSUCHCODE"), Said::Wrong);
    assert_eq!(a.code(&text), Said::Done);
    a.plays();
    assert!(a.a.status().session.unwrap().customer.is_none());
    assert_eq!(b.code(&text), Said::IsAt { station: "a".into() });
    a.a.pause().unwrap();
    assert_eq!(a.a.resume(&text.to_lowercase()), Resumed::Yes);
    a.a.log_off().unwrap();
    until("counted", || d.accounts().get(&id).unwrap().open.is_empty());
    // the rest of it, elsewhere
    assert_eq!(b.code(&text), Said::Done);
    b.plays();
    b.a.log_off().unwrap();

    // one that everybody may know: no break that somebody else could end
    d.accounts().make_code(Code { text: "OPENDAY".into(), gives: Some(HOUR), ..Code::default() }, &[]).unwrap();
    until("free", || b.state() == State::Free);
    assert_eq!(b.code("openday"), Said::Done);
    b.plays();
    assert!(b.a.account().unwrap().0.no_break && b.a.pause().is_err());
    b.a.log_off().unwrap();

    d.accounts().make_code(Code { text: "FREE1HR".into(), gives: Some(HOUR), needs_account: true, ..Code::default() }, &[]).unwrap();
    until("free", || a.state() == State::Free);
    assert_eq!(a.code("free1hr"), Said::NeedsAccount);
    let join = |login: &str, pin: &str| Wish::Join { name: "Bo".into(), login: Secret(login.into()), pin: Secret(pin.into()), code: Some(Secret("free1hr".into())) };
    assert_eq!(a.ask(join("bo", "4711")), Said::BadLogin);
    assert_eq!(a.ask(join("bobo", "47")), Said::BadPin);
    assert_eq!(a.ask(join("bobo", "4711")), Said::Done);
    a.plays();
    assert_eq!(*a.p.name.lock().unwrap(), "Bo");
    assert_eq!(a.code("FREE1HR"), Said::UsedBefore);
    // what is left of the other code goes on this account
    until("counted", || d.accounts().get(&id).unwrap().open.is_empty());
    let Said::Added { secs } = a.code(&text) else { panic!() };
    assert!((3500..3600).contains(&secs));
    until("more time", || a.left() > 7000);
    // a visitor whose time is from the desk makes one
    b.a.command(&Command::NewSession { secs: 600 }).unwrap();
    b.plays();
    until("the desk knows", || d.stations().iter().any(|s| s.name == "b" && s.status.as_ref().is_some_and(|s| s.session.is_some())));
    assert_eq!(b.ask(Wish::Join { name: "Ann".into(), login: Secret("ann".into()), pin: Secret("123456".into()), code: None }), Said::Done);
    until("theirs", || b.a.status().session.unwrap().customer.is_some());
    // not where the desk doesn't let them
    d.set_accounts(Settings { on: true, ..Settings::default() }).unwrap();
    until("told", || !b.a.logins().unwrap().0.join);
    assert_eq!(b.ask(join("carl", "4711")), Said::NotAllowed);
}

#[test]
fn one_game_is_closed_alone() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    let key = pair(&a, &d);
    let mia = customer(&d, "mia", "4711");
    d.put_on(&mia, &HOUR, "", None).unwrap();
    assert_eq!(a.log_in("mia", "4711"), Said::Done);
    a.plays();
    let close = |game: &str| Command::CloseGame { game: game.into(), by: "Sam".into() };
    // a station that can't says so
    d.give(&key, None, close("one"));
    until("refused", || d.events().iter().any(|e| matches!(e, Event::Done { refused: Some(Refusal::Unknown), .. })));
    let game = |id: &str| Running { id: id.into(), title: id.to_uppercase(), closing: false };
    *a.p.runs.lock().unwrap() = Some(vec![game("one"), game("two")]);
    let seen = || d.stations().iter().find(|s| s.key == key).and_then(|s| s.status.as_ref()?.running.clone()).unwrap_or_default().len();
    until("the desk sees both", || seen() == 2);
    // on a break too
    a.a.pause().unwrap();
    d.give(&key, None, close("one"));
    until("the desk sees one", || seen() == 1);
    assert_eq!(*a.p.closed.lock().unwrap(), [("one".to_string(), "Sam".to_string())]);
    // and nothing else has ended
    assert_eq!(a.a.resume("4711"), Resumed::Yes);
    a.plays();
    assert!(a.left() > 3500);
}

#[test]
fn more_time_from_elsewhere_is_for_whoever_logs_in() {
    let dir = Dir::new();
    let (a, d) = (Pc::new(&dir.0, "a"), desk(&dir.0));
    pair(&a, &d);
    let mia = customer(&d, "mia", "4711");
    d.put_on(&mia, &Gift::Credit { secs: 12 }, "", None).unwrap();
    assert_eq!(a.log_in("mia", "4711"), Said::Done);
    until("it is over", || a.state() == State::TimeUp);
    std::thread::sleep(Duration::from_secs(12));
    d.put_on(&mia, &HOUR, "shop", Some("1")).unwrap();
    until("it waits", || a.a.status().accounts.unwrap().using.is_some_and(|u| u.waits));
    assert!(a.state() == State::Locked && a.p.stopped.load(SeqCst));
    assert_eq!(a.log_in("mia", "4712"), Said::Wrong);
    assert_eq!(a.log_in("mia", "4711"), Said::Done);
    a.plays();
    assert!(a.left() > 3500 && !a.p.stopped.load(SeqCst));
}

/// What was given to them while they weren't playing loses their name too, and nobody else's of the same name does.
#[test]
fn deleted_with_what_they_were_given() {
    let dir = Dir::new();
    let d = desk(&dir.0);
    let (one, other) = (customer(&d, "one@example.com", "4711"), customer(&d, "other@example.com", "4711"));
    d.customers().change(&one, |c| c.name = "Miranda".into()).unwrap();
    d.customers().change(&other, |c| c.name = "Miranda".into()).unwrap();
    d.put_on(&one, &HOUR, "Shop", Some("1")).unwrap();
    d.put_on(&one, &Gift::Pass { secs: 86_400 }, "", None).unwrap();
    d.take_off(&one, &Gift::Credit { secs: 60 }).unwrap();
    d.put_on(&other, &HOUR, "", None).unwrap();
    // under the name they had before too
    d.customers().change(&one, |c| c.name = "Mia".into()).unwrap();
    d.put_on(&one, &Gift::Unlimited, "", None).unwrap();
    let made = d.till().make_account("Mona", "mona@example.com", "4711", "Shop").unwrap();
    d.drop_customer(&one).unwrap();
    d.drop_customer(&made).unwrap();
    let all = d.log().read(|l| l.iter().map(|e| serde_json::to_string(&e.what).unwrap()).collect::<Vec<_>>());
    let file: String = std::fs::read_dir(dir.0.join("desk/log")).unwrap().flatten().map(|f| String::from_utf8_lossy(&std::fs::read(f.path()).unwrap()).into_owned()).collect();
    for all in [all.join("\n"), file] {
        assert_eq!(all.matches("Miranda").count(), 1, "{all}");
        assert_eq!(all.matches("\\u0001").count(), 5, "{all}");
        assert!(all.contains(&other) && !all.contains("Mia") && !all.contains("Mona") && all.contains("\"by\":\"Shop\"") && all.contains("86400"), "{all}");
    }
    assert!(d.accounts().get(&one).is_none() && d.accounts().get(&other).is_some());
}
