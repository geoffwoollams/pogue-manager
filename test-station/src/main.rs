//! Behaves like a Pogue in arcade mode: test-station FOLDER NAME [PORT]. What it would show goes to standard output, and it takes
//! orders from standard input, one on each line: code, nocode, status, game NAME, crash, save, forget, name NAME (the visitor's), tell JSON (for the log), and time N, secs N, lock, unlock, new N, end
//! as the owner standing at it. With a file FOLDER/parts.json ([{"name": "pogue", "version": "1"}]) it takes updates: they are "installed" into
//! FOLDER/parts, a new "pogue" by starting again, and one whose file begins with "broken" doesn't start.
//! It takes games and settings: a bundle is "installed" by listing it, which takes a second for each 100 MB, and one that begins with
//! "broken" fails. FOLDER/games.json ([{"id": "a", "title": "A", "kind": "windows", "size": 1, "shown": true}]) has the games.
//! It takes the files that games run on: they are put in FOLDER/files by their checksums, and listed in FOLDER/files/names. The order
//! want SHA256 asks for one, as a game does.
//! With FOLDER/prepare ("SECONDS", or "SECONDS fail") it makes each session ready for so long before the time runs, and with "fail" it
//! can't the first time. The setting session.close_after is taken. FOLDER/games.json's games are "made ready", one each second.
//! With a file FOLDER/customers it takes customers: a game's saves are the folder FOLDER/saves/SESSION/GAME. The order play GAME TEXT
//! saves something, keep has it kept, and choose NAME TEXT is a choice of the customer's.
//! With a file FOLDER/accounts visitors log in: the orders are login NAME PIN, redeem CODE, off, break and back PIN.
//! With FOLDER/gives.json ([{"kind": "file", "name": "ps3/runtime", "version": "v1", "title": "", "file": "/a/file"}], kind file, own or
//! game) a desk can fetch these; a game, named by its id, is "packed" in as many seconds as FOLDER/packing says.
//! With a file FOLDER/older it doesn't know what newer Pogues let a desk choose.
//! With FOLDER/setup.json, a file from a desk, it waits for that desk, as after a scripted install.
use pogue_arcade_protocol::contents::{Contents, Got, Holding};
use pogue_arcade_protocol::update::{Outcome, Ready, Updates, Updating};
use pogue_arcade_protocol::events::What;
use pogue_arcade_protocol::pull::{Given, Gives, Giving};
use pogue_arcade_protocol::files::{Files, Keeping, Look, Put};
use pogue_arcade_protocol::{message::*, station::*};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Screen {
    /// A folder for each visitor.
    saves: PathBuf,
    now: Mutex<(Option<String>, Option<String>)>,
    has_code: std::sync::atomic::AtomicBool,
    /// The station's folder and name.
    dir: PathBuf,
    name: String,
    player: Mutex<Option<Player>>,
    /// Itself, to say when a session is ready.
    arcade: std::sync::OnceLock<Arc<Arcade>>,
    root: PathBuf,
    ready: Arc<Mutex<GamesReady>>,
    chose: Arc<Mutex<std::collections::BTreeMap<String, Value>>>,
}
impl Screen {
    fn prepare_file(&self) -> Option<(u64, bool)> {
        let s = std::fs::read_to_string(self.root.join("prepare")).ok()?;
        Some((s.split_whitespace().next()?.parse().ok()?, s.contains("fail")))
    }
    fn keep(&self, session: &str) {
        let Some(a) = self.arcade.get().filter(|_| self.customers()) else { return };
        for g in std::fs::read_dir(self.saves.join(session)).into_iter().flatten().flatten().filter(|g| g.path().is_dir()) {
            let game = g.file_name().to_string_lossy().into_owned();
            println!("the saves of {game}: {:?}", a.keep_saves(session, &Saved { title: game.clone(), game: game.clone(), made_with: "test 1".into() }, &g.path()));
        }
        println!("what they chose: {:?}", a.keep_settings(session, &self.chose.lock().unwrap()));
    }
    fn is(&self, p: Option<Player>) {
        let _ = pogue_arcade_protocol::events::player(&self.dir, p.as_ref().map_or(&self.name, |p| &p.name));
        *self.player.lock().unwrap() = p;
    }
}

impl Station for Screen {
    fn begin(&self, session: &str, fresh: bool) {
        // what a crash left behind of others
        for f in std::fs::read_dir(&self.saves).into_iter().flatten().flatten().filter(|f| f.file_name() != session) {
            let _ = std::fs::remove_dir_all(f.path());
        }
        let _ = std::fs::create_dir_all(self.saves.join(session));
        self.now.lock().unwrap().0 = Some(session.into());
        self.is(Some(Player { name: self.name.clone(), asks: fresh, fixed: false }));
        println!("session {session} {}", if fresh { "begins" } else { "goes on" });
    }
    fn end(&self, session: &str) {
        self.keep(session);
        self.chose.lock().unwrap().clear();
        *self.now.lock().unwrap() = (None, None);
        self.is(None);
        let _ = std::fs::remove_dir_all(self.saves.join(session));
        println!("session {session} is over, its saves are gone");
    }
    fn prepares(&self) -> bool {
        self.prepare_file().is_some() || self.customers()
    }
    fn customers(&self) -> bool {
        self.root.join("customers").exists()
    }
    fn accounts(&self) -> bool {
        self.root.join("accounts").exists()
    }
    fn away(&self) {
        println!("a break");
    }
    fn idle(&self, secs: u64) {
        println!("is anybody there? {secs} s");
    }
    fn running(&self) -> Option<Vec<Running>> {
        self.root.join("accounts").exists().then(|| self.game().map(|g| Running { id: g.to_lowercase(), title: g, closing: false }).into_iter().collect())
    }
    fn close_game(&self, id: &str, by: &str) {
        println!("closing {id:?}");
        if let Some(game) = self.now.lock().unwrap().1.take() {
            let _ = pogue_arcade_protocol::events::keep(&self.dir, What::GameClosed { game, how: pogue_arcade_protocol::events::Closed::Force, by: by.into() });
        }
    }
    fn collect(&self, session: &str) {
        self.keep(session);
    }
    fn prepare(&self, session: &str, how: How) {
        println!("getting ready: {how:?}");
        let (secs, fails) = self.prepare_file().unwrap_or_default();
        let (arcade, session, saves, chose) = (self.arcade.get().cloned(), session.to_string(), self.saves.join(session), self.chose.clone());
        std::thread::spawn(move || {
            // as it begins it isn't known yet
            let Some(a) = arcade else { return };
            if let Some(c) = a.customer(&session) {
                println!("{} is here{}", c.name, if c.came { "" } else { ", without their saves" });
                *chose.lock().unwrap() = c.settings;
                for (g, f) in c.saves.iter().flat_map(|g| g.files.iter().map(move |f| (g, f))) {
                    let to = saves.join(&g.game).join(&f.path);
                    let _ = std::fs::create_dir_all(to.parent().expect("a folder"));
                    println!("{} {}: {:?}", g.title, f.path, std::fs::copy(&f.file, to));
                }
            }
            for i in 0..secs * 4 {
                a.preparing(&session, Preparing { percent: Some((i * 25 / secs) as u8), secs_left: Some((secs - i / 4) as u32), failed: None });
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            if fails && how == How::First {
                a.preparing(&session, Preparing { failed: Some(NotReady::NoRoom), ..Preparing::default() });
            } else {
                a.session_ready(&session);
            }
        });
    }
    fn get_games_ready(&self) {
        let games: Vec<Game> = std::fs::read(self.root.join("games.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let ready = self.ready.clone();
        *ready.lock().unwrap() = GamesReady { of: games.len() as u32, ..GamesReady::default() };
        std::thread::spawn(move || for g in games {
            ready.lock().unwrap().title = Some(g.title.clone());
            std::thread::sleep(std::time::Duration::from_secs(1));
            let mut r = ready.lock().unwrap();
            (r.done, r.title) = (r.done + 1, None);
            println!("{} is ready", g.title);
        });
    }
    fn games_ready(&self) -> Option<GamesReady> {
        Some(self.ready.lock().unwrap().clone())
    }
    fn lock(&self, why: State) {
        println!("locked: {why:?}");
    }
    fn unlock(&self) {
        println!("unlocked");
    }
    fn warn(&self, minutes: u64) {
        println!("{minutes} min left");
    }
    fn message(&self, text: &str) {
        println!("message: {text}");
    }
    fn game(&self) -> Option<String> {
        self.now.lock().unwrap().1.clone()
    }
    fn player(&self) -> Option<Player> {
        self.player.lock().unwrap().clone()
    }
    fn rename(&self, name: &str, fixed: bool) -> Result<String, String> {
        let from = self.player().ok_or("nobody is here")?.name;
        let to = if name.is_empty() { self.name.clone() } else { name.chars().take(15).collect() };
        println!("the player is {to}{}", if fixed { " and stays so" } else { "" });
        self.is(Some(Player { name: to.clone(), asks: false, fixed }));
        let _ = pogue_arcade_protocol::events::keep(&self.dir, What::Renamed { from, to: to.clone(), by_desk: true });
        Ok(to)
    }
    fn named(&self, name: &str) {
        println!("its name is {name}");
    }
    fn code(&self, code: &str) -> Result<(), String> {
        println!("its code has {} characters", code.chars().count());
        self.has_code.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

/// Games and settings, in a file each.
struct Library(PathBuf);
impl Library {
    fn read<T: serde::de::DeserializeOwned + Default>(&self, name: &str) -> T {
        std::fs::read(self.0.join(name)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn write(&self, name: &str, what: &impl serde::Serialize) -> Result<(), String> {
        std::fs::write(self.0.join(name), serde_json::to_vec_pretty(what).expect("json")).map_err(|e| e.to_string())
    }
}
impl Contents for Library {
    fn games(&self) -> Vec<Game> {
        self.read("games.json")
    }
    fn settings(&self) -> Vec<Setting> {
        let is: std::collections::BTreeMap<String, Value> = self.read("settings.json");
        let on = |name: &str| (name.to_string(), Value::On(true), Takes::OnOff);
        let one_of = |name: &str, all: &[&str]| (name.to_string(), Value::Text(all[0].into()), Takes::OneOf(all.iter().map(|a| a.to_string()).collect()));
        let size = || Takes::OneOf(["auto", "1", "2", "3", "4"].map(String::from).to_vec());
        let mut all = vec![
            one_of("language", &["", "en", "es", "fr", "de", "it", "pt_BR", "pl", "ru", "tr", "ja", "ko", "zh_CN", "zh_TW", "id", "mi"]), one_of("theme", &["system", "light", "dark"]),
            on("ask_name"), on("play_together"), ("session.close_after".into(), Value::Number(3), Takes::Number { from: 0, to: 240 }), on("reduce_motion"), on("live_tiles"), on("fullscreen_games"), on("tile_web"), on("tray_icon"), on("ge_proton_by_default"), one_of("games_net", if self.0.join("older").exists() { &["internet", "lan", "none"] } else { &["internet", "remote", "lan", "none"] }), on("playstation_circle"), on("spread_instances"), on("heavy_instances"),
            ("resolution.ps2".into(), Value::Text("auto".into()), size()), ("resolution.gamecube".into(), Value::Text("2".into()), size()),
            on("say_keep"), on("own_downloads"), ("gamertag".into(), Value::Text("Player".into()), Takes::Text { longest: 15 }),
        ];
        all.extend(["multiplayer", "parties", "chat", "video", "ugc", "purchases", "friends", "profiles", "sharing"].map(|a| on(&format!("allow.{a}"))));
        all.extend(["title", "free", "time_up", "locked", "restarted", "keep"].map(|a| (format!("lock.{a}"), Value::Text(String::new()), Takes::Text { longest: 200 })));
        all.into_iter().map(|(name, value, takes)| Setting { value: is.get(&name).cloned().unwrap_or(value), name, takes }).collect()
    }
    fn install(&self, bundle: &Path, stop: &dyn Fn() -> bool) -> Got {
        let sha = bundle.file_name().map(|n| n.to_string_lossy()[..8].to_string()).unwrap_or_default();
        let size = std::fs::metadata(bundle).map(|m| m.len()).unwrap_or(0);
        println!("installing the game {sha}");
        for _ in 0..size / 10_000_000 + 1 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if stop() {
                println!("given up: somebody is here");
                return Got::Later;
            }
        }
        let mut head = [0; 6];
        if std::fs::File::open(bundle).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_ok() && head == *b"broken" {
            return Got::Failed("it is broken".into());
        }
        let mut all = self.games();
        all.retain(|g| g.id != sha);
        all.push(Game { id: sha.clone(), title: format!("Game {sha}"), kind: "windows".into(), size, shown: true, ..Game::default() });
        self.write("games.json", &all).map_or_else(Got::Failed, |_| Got::Games(vec![sha]))
    }
    fn show(&self, id: &str, shown: bool) -> Result<(), String> {
        let mut all = self.games();
        all.iter_mut().filter(|g| g.id == id).for_each(|g| g.shown = shown);
        self.write("games.json", &all)
    }
    fn remove(&self, id: &str) -> Result<(), String> {
        println!("removing the game {id}");
        let mut all = self.games();
        all.retain(|g| g.id != id);
        self.write("games.json", &all)
    }
    fn set(&self, name: &str, value: &Value) -> Result<(), String> {
        if self.settings().iter().any(|s| s.name == name && matches!((&s.takes, value), (Takes::OneOf(all), Value::Text(t)) if !all.contains(t))) {
            return Err("it doesn't take this".into());
        }
        println!("{name} is {value:?}");
        let mut is: std::collections::BTreeMap<String, Value> = self.read("settings.json");
        is.insert(name.into(), value.clone());
        self.write("settings.json", &is)
    }
}

struct Stock(PathBuf);
impl Files for Stock {
    fn look(&self, f: &SharedFile) -> Look {
        if self.0.join(&f.sha256).exists() { Look::Here } else { Look::Lacking }
    }
    fn take(&self, f: &SharedFile, path: &Path) -> Put {
        use std::io::Write;
        let go = || {
            std::fs::create_dir_all(&self.0)?;
            std::fs::rename(path, self.0.join(&f.sha256))?;
            writeln!(std::fs::OpenOptions::new().append(true).create(true).open(self.0.join("names"))?, "{} {}", f.sha256, f.name)
        };
        go().map_or_else(|e| Put::Failed(e.to_string()), |_| Put::Done)
    }
}

struct Parts {
    dir: PathBuf,
    /// The program is to start again.
    again: Arc<std::sync::atomic::AtomicBool>,
}

impl Parts {
    fn file(&self) -> PathBuf {
        self.dir.join("parts.json")
    }
}

impl Updates for Parts {
    fn parts(&self) -> Vec<Part> {
        std::fs::read(self.file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn install(&self, files: &[Ready]) -> Outcome {
        let mut parts = self.parts();
        let mut outcome = Outcome::Done;
        let _ = std::fs::create_dir_all(self.dir.join("parts"));
        for f in files {
            println!("installing {} {}", f.item.part, f.item.version);
            std::thread::sleep(std::time::Duration::from_secs(1));
            let data = std::fs::read(&f.file).expect("the file");
            if f.item.part == "pogue" {
                outcome = Outcome::Restarts;
            }
            if data.starts_with(b"broken") {
                println!("the new version doesn't start: back to the old one");
                continue;
            }
            std::fs::write(self.dir.join("parts").join(f.item.part.replace('/', "-")), &data).expect("room for it");
            let p = parts.iter_mut().find(|p| p.name == f.item.part).expect("one of its parts");
            (p.version, p.sha256) = (f.item.version.clone(), f.item.sha256.clone());
        }
        std::fs::write(self.file(), serde_json::to_vec_pretty(&parts).expect("json")).expect("room for it");
        if outcome == Outcome::Restarts {
            self.again.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        outcome
    }
}

/// What a desk can fetch, from a list.
struct Giver(PathBuf);
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Line {
    kind: Option<GiveKind>,
    name: String,
    version: String,
    title: String,
    runs_on: String,
    file: PathBuf,
}
impl Giver {
    fn lines(&self) -> Vec<Line> {
        std::fs::read(self.0.join("gives.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
}
impl Gives for Giver {
    fn list(&self, stop: &dyn Fn() -> bool) -> Option<Vec<Given>> {
        println!("a desk asks what is here");
        let all = self.lines().into_iter().filter_map(|l| {
            let kind = l.kind?;
            let sum = pogue_arcade_protocol::update::sha256_unless(&l.file, stop).ok();
            let game = kind == GiveKind::Game;
            let give = Give {
                kind, name: l.name, version: l.version, title: l.title, runs_on: l.runs_on,
                size: sum.as_ref().map_or(0, |s| s.1), sha256: sum.filter(|_| !game).map(|s| s.0).unwrap_or_default(),
            };
            let path = (!give.sha256.is_empty()).then_some(l.file);
            Some(Given { give, path })
        }).collect();
        (!stop()).then_some(all)
    }
    fn make(&self, name: &str, to: &Path, progress: &dyn Fn(u8), stop: &dyn Fn() -> bool) -> Result<(), Why> {
        println!("packing {name}");
        let secs: u64 = std::fs::read_to_string(self.0.join("packing")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(1);
        for i in 0..secs * 10 {
            if stop() {
                println!("packing is given up");
                return Err(Why::Busy);
            }
            progress((i * 10 / secs.max(1)) as u8);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let l = self.lines().into_iter().find(|l| l.name == name).ok_or(Why::Gone)?;
        std::fs::copy(l.file, to).map(|_| ()).map_err(|_| Why::Disk)
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (Some(dir), Some(name)) = (a.first(), a.get(1)) else {
        eprintln!("usage: test-station FOLDER NAME [PORT]");
        std::process::exit(2);
    };
    let dir = PathBuf::from(dir);
    let screen = Arc::new(Screen { saves: dir.join("saves"), now: Mutex::default(), has_code: Default::default(), dir: dir.join("arcade"), name: name.clone(), player: Mutex::default(), arcade: Default::default(), root: dir.clone(), ready: Default::default(), chose: Default::default() });
    let again = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let parts = Parts { dir: dir.clone(), again: again.clone() };
    let version = parts.parts().into_iter().find(|p| p.name == "pogue").map(|p| p.version).unwrap_or_else(|| env!("CARGO_PKG_VERSION").into());
    let mut o = Options::new(dir.join("arcade"), name, &version);
    if parts.file().exists() {
        o.updates = Some(Updating { dir: dir.join("updates"), with: Arc::new(parts) });
        std::thread::spawn(move || {
            while !again.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            println!("starting again");
            // the same process, so that it keeps its orders
            let e = std::os::unix::process::CommandExt::exec(std::process::Command::new("/proc/self/exe").args(std::env::args().skip(1)));
            eprintln!("{e}");
            std::process::exit(1);
        });
    }
    o.contents = Some(Holding { dir: dir.join("bundles"), with: Arc::new(Library(dir.clone())) });
    o.files = Some(Keeping { dir: dir.join("coming"), with: Arc::new(Stock(dir.join("files"))) });
    if dir.join("gives.json").exists() {
        o.gives = Some(Giving { dir: dir.join("gives"), with: Arc::new(Giver(dir.clone())) });
    }
    let sc = screen.clone();
    o.has_code = Some(Arc::new(move || sc.has_code.load(std::sync::atomic::Ordering::SeqCst)));
    if dir.join("setup.json").exists() {
        println!("{:?}", pogue_arcade_protocol::setup::take(&dir.join("arcade"), &dir.join("setup.json"), None));
    }
    if let Some(p) = a.get(2) {
        o.port = p.parse().expect("a port");
    }
    let at = dir.join("settings.json");
    o.close_after = Some(Arc::new(move || {
        let is: std::collections::BTreeMap<String, Value> = std::fs::read(&at).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if let Some(Value::Number(n)) = is.get("session.close_after") { *n as u32 } else { 3 }
    }));
    let s = match Arcade::start(o, screen.clone()) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let _ = screen.arcade.set(s.clone());
    println!("{name} listens on port {}{}", s.port(), s.trouble().map(|t| format!(": {t}")).unwrap_or_default());
    for line in std::io::stdin().lines().map_while(Result::ok) {
        let (word, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let secs = rest.parse::<u64>().unwrap_or(0) * 60;
        let order = match word {
            "code" => {
                println!("{:?}", s.start_pairing());
                continue;
            }
            "nocode" => {
                s.stop_pairing();
                continue;
            }
            "status" => {
                println!("{:?}", s.status());
                continue;
            }
            "game" => {
                screen.now.lock().unwrap().1 = Some(rest.to_string()).filter(|g| !g.is_empty());
                continue;
            }
            "name" => {
                let from = screen.player().map(|p| p.name).unwrap_or_default();
                screen.is(Some(Player { name: rest.into(), asks: false, fixed: false }));
                let _ = pogue_arcade_protocol::events::keep(&dir.join("arcade"), What::Renamed { from, to: rest.into(), by_desk: false });
                continue;
            }
            "login" | "redeem" => {
                let (login, pin) = rest.split_once(' ').unwrap_or((rest, ""));
                let wish = if word == "login" { Wish::LogIn { login: Secret(login.into()), pin: Secret(pin.into()), code: None } } else { Wish::Code { code: Secret(rest.into()) } };
                let id = s.ask_desk(wish);
                while let Some(None) = id.as_ref().map(|id| s.said(id)) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                println!("{:?}", id.and_then(|id| s.said(&id)));
                continue;
            }
            "off" => {
                println!("{:?}", s.log_off());
                continue;
            }
            "break" => {
                println!("{:?}", s.pause());
                continue;
            }
            "back" => {
                println!("{:?}", s.resume(rest));
                continue;
            }
            "want" => {
                println!("{} {:?}", s.ask_file(rest), s.asked_file(rest));
                continue;
            }
            "tell" => {
                println!("{:?}", serde_json::from_str::<What>(rest).map_err(|e| e.to_string()).and_then(|w| pogue_arcade_protocol::events::keep(&dir.join("arcade"), w)));
                continue;
            }
            "crash" => {
                let title = screen.now.lock().unwrap().1.clone().unwrap_or_else(|| "a game".into());
                let report = format!("{title} crashed.\nUnhandled exception: page fault on read access to 0x0000000000000010\nBacktrace:\n=>0 0x00000001400a1b2c in game (+0xa1b2c)\n  1 0x0000000140001a40 in game (+0x1a40)\n");
                let json = serde_json::json!({ "report_version": 5, "app": title, "kind": "crash", "report": report, "log_gz": "H4sIAAAAAAAA", "system": { "ram_mb": 16000 } });
                println!("{:?}", pogue_arcade_protocol::reports::keep(&dir.join("arcade"), &title, rest != "start", json.to_string().as_bytes()));
                continue;
            }
            "save" => {
                if let Some(id) = &screen.now.lock().unwrap().0 {
                    let _ = std::fs::write(screen.saves.join(id).join("save"), b"progress");
                }
                continue;
            }
            "play" => {
                let (game, text) = rest.split_once(' ').unwrap_or((rest, "1"));
                if let Some(id) = &screen.now.lock().unwrap().0 {
                    let _ = std::fs::create_dir_all(screen.saves.join(id).join(game));
                    println!("{:?}", std::fs::write(screen.saves.join(id).join(game).join("progress"), text));
                }
                continue;
            }
            "keep" => {
                let id = screen.now.lock().unwrap().0.clone();
                id.iter().for_each(|id| screen.keep(id));
                continue;
            }
            "choose" => {
                let (name, text) = rest.split_once(' ').unwrap_or((rest, ""));
                screen.chose.lock().unwrap().insert(name.into(), Value::Text(text.into()));
                continue;
            }
            "forget" => {
                for o in s.owners() {
                    println!("{:?}", s.forget(&o.key));
                }
                continue;
            }
            "time" => Command::AddTime { secs },
            "secs" => Command::SetTime { secs: secs / 60 },
            "new" => Command::NewSession { secs },
            "lock" => Command::Lock,
            "unlock" => Command::Unlock,
            "end" => Command::EndSession,
            _ => {
                println!("?");
                continue;
            }
        };
        println!("{:?}", s.command(&order));
    }
    // without a keyboard it goes on until it is ended
    loop {
        std::thread::park();
    }
}
