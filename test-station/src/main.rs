//! Behaves like a Pogue in arcade mode: test-station FOLDER NAME [PORT]. What it would show goes to standard output, and it takes
//! orders from standard input, one on each line: code, nocode, status, game NAME, crash, save, forget, and time N, secs N, lock, unlock, new N, end
//! as the owner standing at it. With a file FOLDER/parts.json ([{"name": "pogue", "version": "1"}]) it takes updates: they are "installed" into
//! FOLDER/parts, a new "pogue" by starting again, and one whose file begins with "broken" doesn't start.
use pogue_arcade_protocol::update::{Outcome, Ready, Updates, Updating};
use pogue_arcade_protocol::{message::*, station::*};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Screen {
    /// A folder for each visitor.
    saves: PathBuf,
    now: Mutex<(Option<String>, Option<String>)>,
}

impl Station for Screen {
    fn begin(&self, session: &str, fresh: bool) {
        // what a crash left behind of others
        for f in std::fs::read_dir(&self.saves).into_iter().flatten().flatten().filter(|f| f.file_name() != session) {
            let _ = std::fs::remove_dir_all(f.path());
        }
        let _ = std::fs::create_dir_all(self.saves.join(session));
        self.now.lock().unwrap().0 = Some(session.into());
        println!("session {session} {}", if fresh { "begins" } else { "goes on" });
    }
    fn end(&self, session: &str) {
        *self.now.lock().unwrap() = (None, None);
        let _ = std::fs::remove_dir_all(self.saves.join(session));
        println!("session {session} is over, its saves are gone");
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

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (Some(dir), Some(name)) = (a.first(), a.get(1)) else {
        eprintln!("usage: test-station FOLDER NAME [PORT]");
        std::process::exit(2);
    };
    let dir = PathBuf::from(dir);
    let screen = Arc::new(Screen { saves: dir.join("saves"), now: Mutex::default() });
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
    if let Some(p) = a.get(2) {
        o.port = p.parse().expect("a port");
    }
    let s = match Arcade::start(o, screen.clone()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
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
