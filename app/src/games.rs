//! The games this desk can send (.pogue files, which stay where they are), what new stations get, and what each station is still
//! to have: kept, so that it goes on after this app or a station was off.
use crate::{hex, App};
use eframe::egui;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{Bundle, Change, Not, Refused, Step, Value, Why};
use pogue_arcade_protocol::owner::{Link, Load, View};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The longest list of contents that is read from a bundle.
const LONGEST: u64 = 8 << 20;
/// What a station didn't answer isn't asked again before this.
const AGAIN: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Game {
    pub title: String,
    pub kind: String,
}

/// A bundle on this computer.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Have {
    pub file: PathBuf,
    pub sha256: String,
    pub size: u64,
    /// When the file was changed last, as it was when it was looked at.
    changed: u64,
    pub games: Vec<Game>,
}
impl Have {
    pub fn title(&self) -> String {
        self.games.iter().map(|g| g.title.as_str()).collect::<Vec<_>>().join(", ")
    }
    /// The file is still what it was.
    pub fn is_there(&self) -> bool {
        stamp(&self.file).is_ok_and(|s| s == (self.size, self.changed))
    }
}

/// What a station is still to have.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Wanted {
    /// The name of the list of games, and the bundles in it by their SHA-256.
    pub id: String,
    pub games: Vec<String>,
    pub settings: BTreeMap<String, Value>,
    /// What is new, too.
    pub updates: bool,
}
impl Wanted {
    fn is_empty(&self) -> bool {
        self.games.is_empty() && self.settings.is_empty() && !self.updates
    }
}

/// What new stations get.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct New {
    pub games: Vec<String>,
    pub settings: BTreeMap<String, Value>,
    /// The station the settings were taken from.
    pub from: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Kept {
    have: Vec<Have>,
    new: New,
    /// By the station's key.
    wanted: BTreeMap<String, Wanted>,
}

type Added = Receiver<(PathBuf, Result<Have, String>)>;

pub struct Games {
    file: PathBuf,
    kept: Kept,
    adding: Vec<Added>,
    asked: HashMap<Public, Instant>,
    /// The list that was sent last, and when.
    sent: HashMap<Public, (String, Instant)>,
    /// Lists that a station didn't take, or not all of: which, and why.
    pub failed: HashMap<Public, String>,
}

fn stamp(p: &Path) -> std::io::Result<(u64, u64)> {
    let m = p.metadata()?;
    Ok((m.len(), m.modified()?.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)))
}

/// What is in a bundle, as Pogue wrote it there.
fn contents(file: &Path) -> Result<Vec<Game>, String> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Item {
        kind: String,
        title: String,
        console: String,
    }
    #[derive(Deserialize)]
    struct Manifest {
        format: u32,
        games: Vec<Item>,
    }
    let text = |e: &dyn std::fmt::Display| {
        eprintln!("pogue-manager: {}: {e}", file.display());
        t!("it isn't a .pogue bundle").to_string()
    };
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(file).map_err(|e| e.to_string())?)).map_err(|e| text(&e))?;
    let mut b = Vec::new();
    zip.by_name("pogue.json").map_err(|e| text(&e))?.take(LONGEST).read_to_end(&mut b).map_err(|e| text(&e))?;
    let m: Manifest = serde_json::from_slice(&b).map_err(|e| text(&e))?;
    if m.format != 1 {
        return Err(t!("it was made by a newer Pogue").into());
    }
    let clean = |s: &str| pogue_arcade_protocol::clean(s, 200);
    let games: Vec<Game> = m.games.into_iter().take(1000).map(|g| Game { title: clean(&g.title), kind: if g.kind == "console" { g.console } else { g.kind } }).collect();
    if games.is_empty() { Err(text(&"no games")) } else { Ok(games) }
}

fn look(file: &Path) -> Result<Have, String> {
    let games = contents(file)?;
    let before = stamp(file).map_err(|e| e.to_string())?;
    let (sha256, size) = pogue_arcade_protocol::update::sha256(file).map_err(|e| e.to_string())?;
    if stamp(file).ok() != Some(before) || before.0 != size {
        return Err(t!("it is still being written").into());
    }
    Ok(Have { file: file.into(), sha256, size, changed: before.1, games })
}

/// Why something isn't installed at a station, in a few words.
pub fn why(w: Why) -> &'static str {
    match w {
        Why::NoRoom | Why::Disk => t!("there isn't enough room on its disk"),
        Why::Gone => t!("its file isn't on this computer any more"),
        Why::Overtaken | Why::Busy => t!("another desk is sending games there"),
        Why::WrongFile => t!("it arrived damaged"),
        _ => t!("it couldn't be installed"),
    }
}

impl Games {
    pub fn open(dir: &Path) -> Games {
        let file = dir.join("games.json");
        let kept = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                eprintln!("pogue-manager: {}: {e}", file.display());
                let _ = std::fs::rename(&file, file.with_extension("damaged"));
                Kept::default()
            }),
            Err(_) => Kept::default(),
        };
        Games { file, kept, adding: vec![], asked: HashMap::new(), sent: HashMap::new(), failed: HashMap::new() }
    }

    fn save(&self) {
        let new = self.file.with_extension("new");
        let r = serde_json::to_vec_pretty(&self.kept).map_err(std::io::Error::from).and_then(|b| std::fs::write(&new, b)).and_then(|_| std::fs::rename(&new, &self.file));
        if let Err(e) = r {
            eprintln!("pogue-manager: {}: {e}", self.file.display());
        }
    }

    pub fn have(&self) -> &[Have] {
        &self.kept.have
    }
    fn get(&self, sha: &str) -> Option<&Have> {
        self.kept.have.iter().find(|h| h.sha256 == sha)
    }
    pub fn new_ones(&self) -> &New {
        &self.kept.new
    }
    pub fn set_new(&mut self, new: New) {
        self.kept.new = new;
        self.save();
    }
    pub fn wanted(&self, key: &Public) -> Option<&Wanted> {
        self.kept.wanted.get(&hex(key))
    }
    /// How many files are being looked at.
    pub fn adding(&self) -> usize {
        self.adding.len()
    }

    /// Looks at these files on a thread of its own, one after the other.
    pub fn add(&mut self, files: Vec<PathBuf>, ctx: &egui::Context) {
        let mut todo = vec![];
        for f in files {
            let (tx, rx) = std::sync::mpsc::channel();
            self.adding.push(rx);
            todo.push((f, tx));
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for (f, tx) in todo {
                let _ = tx.send((f.clone(), look(&f)));
                ctx.request_repaint();
            }
        });
    }

    /// Takes a bundle off the list. The file stays.
    pub fn drop_have(&mut self, sha: &str) {
        self.kept.have.retain(|h| h.sha256 != sha);
        self.kept.new.games.retain(|g| g != sha);
        self.save();
    }

    /// Adds to what a station is to have.
    pub fn want(&mut self, key: &Public, games: &[String], settings: BTreeMap<String, Value>, updates: bool) {
        let w = self.kept.wanted.entry(hex(key)).or_default();
        if !games.is_empty() {
            w.games.extend(games.iter().filter(|g| !w.games.contains(g)).cloned().collect::<Vec<_>>());
            // another list has another name, also with the same games
            let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            w.id = format!("games-{now:x}");
            self.failed.remove(key);
        }
        w.settings.extend(settings);
        w.updates |= updates;
        self.asked.remove(key);
        self.save();
    }

    /// Nothing more is sent there.
    pub fn forget_games(&mut self, key: &Public) {
        if let Some(w) = self.kept.wanted.get_mut(&hex(key)) {
            w.games.clear();
        }
        self.failed.remove(key);
        self.save();
    }

    /// Only for stations that are still on the list.
    fn tidy(&mut self, stations: &[View]) {
        let before = self.kept.wanted.len();
        self.kept.wanted.retain(|k, w| !w.is_empty() && stations.iter().any(|v| hex(&v.key) == *k));
        if self.kept.wanted.len() != before {
            self.save();
        }
    }
}

/// How it is with games at a station, for its tile; "" when there is nothing to say.
pub fn says(v: &View) -> String {
    let Some(c) = v.status.as_ref().filter(|_| v.link == Link::Connected).and_then(|s| s.contents.as_ref()) else { return String::new() };
    let percent = (c.have.min(c.size) * 100).checked_div(c.size).unwrap_or(0);
    match c.step {
        Step::Receiving | Step::Checking => t!("Games are coming: {percent} %", percent),
        Step::Waiting | Step::Ready => t!("Games wait until it is free").into(),
        Step::Installing => t!("Games are being installed").into(),
        Step::Done if !c.failed.is_empty() => tn!(c.of - c.done, "{n} game isn't installed", "{n} games aren't installed"),
        _ => String::new(),
    }
}

impl App {
    /// Sends what stations are still to have, and hears what became of files that were added.
    pub(crate) fn go_on_with_games(&mut self, ctx: &egui::Context) {
        let mut came = vec![];
        self.games.adding.retain(|rx| match rx.try_recv() {
            Ok(r) => {
                came.push(r);
                false
            }
            Err(e) => e == TryRecvError::Empty,
        });
        for (file, r) in came {
            match r {
                Ok(h) => {
                    let all = &mut self.games.kept.have;
                    all.retain(|o| o.sha256 != h.sha256);
                    all.push(h);
                    all.sort_by_cached_key(|h| h.title().to_lowercase());
                    self.games.save();
                }
                Err(error) => {
                    let file = file.file_name().unwrap_or_default().to_string_lossy().to_string();
                    self.notice(ctx, true, t!("{file} wasn't added: {error}", file, error));
                }
            }
        }
        self.games.tidy(&self.stations);
        for v in self.stations.clone() {
            let Some(w) = self.games.wanted(&v.key).cloned().filter(|_| v.link == Link::Connected && v.takes_games()) else { continue };
            self.finish_games(ctx, &v, &w);
            if self.games.asked.get(&v.key).is_some_and(|t| t.elapsed() < AGAIN) {
                continue;
            }
            // settings first: they are the quickest
            if !w.settings.is_empty() {
                let values = w.settings.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                self.console.change(&v.key, Change::Set { values });
                self.games.asked.insert(v.key, Instant::now());
            }
            if w.updates && !self.updates.how(&v).going() && self.updates.looked().is_some() {
                if self.updates.package(&v).is_some() {
                    self.send_updates(std::slice::from_ref(&v));
                    self.games.asked.insert(v.key, Instant::now());
                }
                // with nothing to send, or files that aren't here yet, it is up to the owner
                if let Some(w) = self.games.kept.wanted.get_mut(&hex(&v.key)) {
                    w.updates = false;
                }
                self.games.save();
            }
        }
    }

    /// The list of games of a station: sent when it hasn't got it, and forgotten once it is done.
    fn finish_games(&mut self, ctx: &egui::Context, v: &View, w: &Wanted) {
        let Some(c) = v.status.as_ref().and_then(|s| s.contents.as_ref()) else { return };
        let sent = self.games.sent.get(&v.key).filter(|s| s.0 == w.id).map(|s| s.1);
        if w.games.is_empty() || (v.sending_games && sent.is_some()) {
            return;
        }
        if c.plan == w.id && c.step == Step::Done {
            self.games.forget_games(&v.key);
            if c.failed.is_empty() {
                self.notice(ctx, false, t!("{name} has its games.", name = v.name));
            } else {
                self.games.failed.insert(v.key, c.failed.iter().map(|f| format!("{}: {}", f.title, why(f.why))).collect::<Vec<_>>().join("\n"));
                self.notice(ctx, true, tn!(c.failed.len(), "{name}: {n} game wasn't installed.", "{name}: {n} games weren't installed.", name = v.name));
            }
            return;
        }
        match v.games_refused.as_ref().filter(|r| r.0 == w.id).map(|r| r.1) {
            // another desk's turn, or this app was too slow: later
            Some(Why::Busy | Why::Gone) | None => {}
            Some(other) => {
                self.games.forget_games(&v.key);
                self.games.failed.insert(v.key, why(other).into());
                return self.notice(ctx, true, t!("{name} doesn't take the games: {error}", name = v.name, error = why(other)));
            }
        }
        if sent.is_some_and(|t| t.elapsed() < AGAIN) {
            return;
        }
        let (there, gone): (Vec<&String>, Vec<&String>) = w.games.iter().partition(|g| self.games.get(g).is_some_and(|h| h.is_there()));
        if !gone.is_empty() {
            let names: Vec<String> = gone.iter().map(|g| self.games.get(g).map(|h| h.title()).unwrap_or_else(|| "?".into())).collect();
            let left: Vec<String> = there.into_iter().cloned().collect();
            self.games.forget_games(&v.key);
            if !left.is_empty() {
                self.games.want(&v.key, &left, BTreeMap::new(), false);
            }
            return self.notice(ctx, true, t!("The files of these games were moved or changed. Add them again: {names}", names = names.join(", ")));
        }
        let files = there.iter().filter_map(|g| self.games.get(g)).map(|h| Load { bundle: Bundle { sha256: h.sha256.clone(), size: h.size, title: h.title() }, file: h.file.clone() }).collect();
        self.console.send_games(&v.key, &w.id, files);
        self.games.sent.insert(v.key, (w.id.clone(), Instant::now()));
    }

    /// Hears what became of a change.
    pub(crate) fn changed(&mut self, ctx: &egui::Context, key: &Public, name: &str, what: &Change, refused: &[Refused]) {
        let late = refused.iter().any(|r| r.what.is_empty() && r.why == Not::Late);
        if let (Change::Set { values }, Some(w)) = (what, self.games.kept.wanted.get_mut(&hex(key))) {
            if !late {
                w.settings.retain(|k, v| !values.iter().any(|(n, x)| n == k && x == v));
                self.games.save();
            } else if values.iter().any(|(n, _)| w.settings.contains_key(n)) {
                // it is asked again
                return;
            }
        }
        if refused.is_empty() {
            if let Change::Code { .. } = what {
                self.notice(ctx, false, t!("{name} has the new code.", name));
            }
            return;
        }
        let whole = refused.iter().any(|r| r.what.is_empty());
        let text = match (what, refused[0].why) {
            _ if late => t!("{name}: nothing was done, because it reached the station too late. Try again.", name),
            (_, Not::Unknown) if whole => t!("{name}: nothing was done, because its Pogue is too old for this. Update it.", name),
            (Change::Code { .. }, _) => t!("{name} couldn't save the code.", name),
            (Change::Show { .. } | Change::Remove { .. }, _) => t!("{name} couldn't change some of its games.", name),
            _ => {
                let names: Vec<&str> = refused.iter().map(|r| crate::station::setting(&r.what).unwrap_or(&r.what)).filter(|n| !n.is_empty()).collect();
                t!("{name} didn't take these settings: {names}", name, names = names.join(", "))
            }
        };
        self.notice(ctx, true, text);
    }

    /// A station that added itself gets what new ones get.
    pub(crate) fn joined(&mut self, ctx: &egui::Context, key: &Public, name: &str) {
        let new = self.games.new_ones().clone();
        self.games.want(key, &new.games, new.settings, true);
        self.notice(ctx, false, t!("{name} was added.", name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn bundle(file: &Path, manifest: &str) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(file).unwrap());
        z.start_file("pogue.json", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(manifest.as_bytes()).unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn what_is_in_a_bundle() {
        let d = std::env::temp_dir().join(format!("pogue-manager-bundle-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.pogue");
        bundle(&f, r#"{"format":1,"new":{},"games":[{"kind":"console","console":"ps2","title":"One\u202e"},{"kind":"dos","title":"Two","more":1}]}"#);
        let h = look(&f).unwrap();
        assert_eq!((h.title().as_str(), h.games[0].kind.as_str(), h.is_there()), ("One, Two", "ps2", true));
        std::fs::write(&f, "another").unwrap();
        assert!(!h.is_there() && look(&f).is_err());
        for bad in [r#"{"format":2,"games":[{"title":"a"}]}"#, r#"{"format":1,"games":[]}"#, "[]"] {
            bundle(&f, bad);
            assert!(look(&f).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
