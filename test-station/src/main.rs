//! Behaves like a Pogue in arcade mode: test-station FOLDER NAME [PORT]. What it would show goes to standard output, and it takes
//! orders from standard input, one on each line: code, nocode, status, game NAME, save, forget, and time N, secs N, lock, unlock, new N, end
//! as the owner standing at it.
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

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (Some(dir), Some(name)) = (a.first(), a.get(1)) else {
        eprintln!("usage: test-station FOLDER NAME [PORT]");
        std::process::exit(2);
    };
    let dir = PathBuf::from(dir);
    let screen = Arc::new(Screen { saves: dir.join("saves"), now: Mutex::default() });
    let mut o = Options::new(dir.join("arcade"), name, env!("CARGO_PKG_VERSION"));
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
