//! The games this desk can send (.pogue files, which stay where they are), what new stations get, and what each station is still
//! to have: kept, so that it goes on after this app or a station was off.
use crate::{hex, App};
use eframe::egui;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{Bundle, Change, Not, Refused, State, Step, Value, Why};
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
/// Games that wait this long at a free station wait for something else than a visitor.
const HELD: Duration = Duration::from_secs(15);
/// Games that aren't there so long after the list was done don't come.
const SHOWN: Duration = Duration::from_secs(300);
/// Left free on the disk when a game is copied.
pub const SPARE: u64 = 2 << 30;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Game {
    pub title: String,
    pub kind: String,
}

/// The game of this computer's own Pogue that a bundle was made of, as it was then.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Origin {
    pub id: String,
    pub size: u64,
    #[serde(default)]
    pub changed: serde_json::Value,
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
    /// Made by this app, in its own folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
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
    /// Games by their titles that visitors are to see once they are installed, and those that they aren't.
    pub show: Vec<String>,
    pub hide: Vec<String>,
    /// The games are sent from then on, in seconds since 1970.
    pub after: Option<i64>,
    /// It is being given everything, which is said in one line.
    pub setup: bool,
}
impl Wanted {
    /// When they are to be sent, while that is still to come.
    pub fn waits(&self) -> Option<i64> {
        self.after.filter(|t| !self.games.is_empty() && {
            let now = chrono::Local::now().timestamp();
            // much later than any hour that can be chosen: the clock was wrong then
            now < *t && *t - now < 49 * 3600
        })
    }
    fn is_empty(&self) -> bool {
        self.games.is_empty() && self.settings.is_empty() && !self.updates && self.show.is_empty() && self.hide.is_empty() && !self.setup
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
type Look = Box<dyn FnOnce() -> Result<Have, String> + Send>;

pub struct Games {
    file: PathBuf,
    kept: Kept,
    adding: Vec<Added>,
    asked: HashMap<Public, Instant>,
    /// The list that was sent last, and when.
    sent: HashMap<Public, (String, Instant)>,
    /// Lists that a station didn't take, or not all of: which, and why.
    pub failed: HashMap<Public, String>,
    /// Free stations where games wait, and since when.
    held: HashMap<Public, Instant>,
    /// Since when games are looked for that visitors are to see.
    looked: HashMap<Public, Instant>,
    /// When it was told to show some.
    told: HashMap<Public, Instant>,
}

fn new_id() -> String {
    format!("games-{:x}", std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos())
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
    // (what it runs on is a short word, whatever the file says)
    let games: Vec<Game> = m.games.into_iter().take(1000).map(|g| Game { title: clean(&g.title), kind: pogue_arcade_protocol::clean(if g.kind == "console" { &g.console } else { &g.kind }, 40) }).collect();
    if games.is_empty() { Err(text(&"no games")) } else { Ok(games) }
}

fn look(file: &Path) -> Result<Have, String> {
    let games = contents(file)?;
    let before = stamp(file).map_err(|e| e.to_string())?;
    let (sha256, size) = pogue_arcade_protocol::update::sha256(file).map_err(|e| e.to_string())?;
    if stamp(file).ok() != Some(before) || before.0 != size {
        return Err(t!("it is still being written").into());
    }
    Ok(Have { file: file.into(), sha256, size, changed: before.1, games, origin: None })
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
        Games { file, kept, adding: vec![], asked: HashMap::new(), sent: HashMap::new(), failed: HashMap::new(), held: HashMap::new(), looked: HashMap::new(), told: HashMap::new() }
    }

    fn save(&self) {
        let r = serde_json::to_vec_pretty(&self.kept).map_err(std::io::Error::from).and_then(|b| crate::write_whole(&self.file, &b));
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
        self.look_at(files.into_iter().map(|f| (f.clone(), Box::new(move || look(&f)) as Look)).collect(), ctx);
    }
    /// One that this app made.
    pub fn add_own(&mut self, file: PathBuf, origin: Origin, ctx: &egui::Context) {
        let f = file.clone();
        self.look_at(vec![(file, Box::new(move || Ok(Have { origin: Some(origin), ..look(&f)? })))], ctx);
    }
    /// A game that came from a station is that one of the Pogue here now.
    pub fn is_now(&mut self, id: &str, new: Origin) {
        let taken = self.kept.have.iter().any(|h| h.origin.as_ref().is_some_and(|o| o.id == new.id && o.id != id));
        if let Some(h) = self.kept.have.iter_mut().find(|h| h.origin.as_ref().is_some_and(|o| o.id == id)).filter(|_| !taken) {
            h.origin = Some(new);
            self.save();
        }
    }
    /// What the game with this id was when it was added.
    pub fn origin(&self, id: &str) -> Option<&Origin> {
        self.kept.have.iter().filter_map(|h| h.origin.as_ref()).find(|o| o.id == id)
    }

    fn look_at(&mut self, files: Vec<(PathBuf, Look)>, ctx: &egui::Context) {
        let mut todo = vec![];
        for (f, look) in files {
            let (tx, rx) = std::sync::mpsc::channel();
            self.adding.push(rx);
            todo.push((f, look, tx));
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for (f, look, tx) in todo {
                let _ = tx.send((f, look()));
                ctx.request_repaint();
            }
        });
    }

    /// Takes a bundle off the list. The file stays, unless this app made it.
    pub fn drop_have(&mut self, sha: &str) {
        if let Some(h) = self.get(sha).filter(|h| h.origin.is_some()) {
            if h.is_there() {
                if let Err(e) = std::fs::remove_file(&h.file) {
                    eprintln!("pogue-manager: {}: {e}", h.file.display());
                }
            }
        }
        self.kept.have.retain(|h| h.sha256 != sha);
        self.kept.new.games.retain(|g| g != sha);
        self.save();
    }

    /// A bundle that was made again takes the place of the one before.
    fn replace(&mut self, old: &str, new: &str) {
        let swap = |all: &mut Vec<String>| {
            let had = all.iter().any(|g| g == old);
            all.iter_mut().filter(|g| *g == old).for_each(|g| *g = new.into());
            had
        };
        swap(&mut self.kept.new.games);
        for w in self.kept.wanted.values_mut() {
            if swap(&mut w.games) {
                w.id = new_id();
            }
        }
    }

    /// Adds to what a station is to have.
    pub fn want(&mut self, key: &Public, games: &[String], settings: BTreeMap<String, Value>, updates: bool) {
        let w = self.kept.wanted.entry(hex(key)).or_default();
        if !games.is_empty() {
            w.games.extend(games.iter().filter(|g| !w.games.contains(g)).cloned().collect::<Vec<_>>());
            // another list has another name, also with the same games
            w.id = new_id();
            self.failed.remove(key);
        }
        w.settings.extend(settings);
        w.updates |= updates;
        self.asked.remove(key);
        self.save();
    }

    /// A setting for all of these stations, now or once they can be reached.
    pub fn set_all(&mut self, stations: &[View], name: &str, value: Value) {
        for v in stations.iter().filter(|v| v.settings.iter().flat_map(|s| s.iter()).any(|s| s.name == name && s.value != value)) {
            self.want(&v.key, &[], [(name.to_string(), value.clone())].into(), false);
        }
    }

    /// Not before this. What was to be sent there anyway waits with it.
    pub fn wait_until(&mut self, key: &Public, after: Option<i64>) {
        if let Some(w) = self.kept.wanted.get_mut(&hex(key)) {
            w.after = after;
            self.save();
        }
    }

    /// Visitors there are to see the games in these bundles once they are installed, and not those in the others.
    fn show(&mut self, key: &Public, shown: &[String], hidden: &[String]) {
        let titles = |all: &[String]| -> Vec<String> { all.iter().filter_map(|b| self.get(b)).flat_map(|h| &h.games).map(|g| g.title.clone()).collect() };
        let (show, hide) = (titles(shown), titles(hidden));
        if !show.is_empty() || !hide.is_empty() {
            let w = self.kept.wanted.entry(hex(key)).or_default();
            (w.show, w.hide) = (show, hide);
            self.looked.remove(key);
            self.told.remove(key);
            self.save();
        }
    }

    /// Nothing more is sent there.
    pub fn forget_games(&mut self, key: &Public) {
        if let Some(w) = self.kept.wanted.get_mut(&hex(key)) {
            w.games.clear();
            w.after = None;
        }
        self.looked.remove(key);
        self.failed.remove(key);
        self.save();
    }

    /// How it is with games at a station, for its tile; "" when there is nothing to say.
    pub fn says(&self, v: &View) -> String {
        if let Some(at) = self.wanted(&v.key).and_then(|w| w.waits()) {
            return t!("Games come at {time}", time = clock(at));
        }
        if self.held.get(&v.key).is_some_and(|t| t.elapsed() > HELD) { t!("Games wait for what they run on").into() } else { says(v) }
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

/// The setting with the minutes after which a session is closed whose time is over.
pub const CLOSE_AFTER: &str = "session.close_after";

pub fn closes_itself(v: &View) -> bool {
    v.settings.iter().flat_map(|s| s.iter()).any(|s| s.name == CLOSE_AFTER)
}

/// The time of day of this moment, here.
fn clock(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0).map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default()
}

/// The next time that it is this hour here.
pub fn next(hour: u32) -> Option<i64> {
    use chrono::{Days, Local, TimeZone};
    let now = Local::now();
    (0..=2).find_map(|d| {
        let day = now.date_naive().checked_add_days(Days::new(d))?;
        // an hour that is left out when the clocks change is the next one
        let at = (hour..24).find_map(|h| Local.from_local_datetime(&day.and_hms_opt(h, 0, 0)?).earliest())?.timestamp();
        (at > now.timestamp()).then_some(at)
    })
}

/// How it is with games at a station; "" when there is nothing to say.
fn says(v: &View) -> String {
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
                    let before = h.origin.as_ref().and_then(|o| self.games.kept.have.iter().find(|x| x.origin.as_ref().is_some_and(|x| x.id == o.id))).map(|x| x.sha256.clone());
                    if let Some(b) = before.filter(|b| *b != h.sha256) {
                        self.games.replace(&b, &h.sha256);
                        self.games.kept.have.retain(|x| x.sha256 != b);
                    }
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
            let free = v.link == Link::Connected && v.status.as_ref().is_some_and(|s| s.state == State::Free && s.contents.as_ref().is_some_and(|c| c.step == Step::Waiting));
            if free { self.games.held.entry(v.key).or_insert_with(Instant::now); } else { self.games.held.remove(&v.key); }
            let Some(w) = self.games.wanted(&v.key).cloned().filter(|_| v.link == Link::Connected && v.takes_games()) else { continue };
            self.finish_games(ctx, &v, &w);
            if w.setup && self.setting_up(&v).is_none() {
                if let Some(w) = self.games.kept.wanted.get_mut(&hex(&v.key)) {
                    w.setup = false;
                }
                self.games.save();
                self.notice(ctx, false, t!("{name} is set up.", name = v.name));
            }
            if w.games.is_empty() && !(w.show.is_empty() && w.hide.is_empty()) {
                self.show_games(&v, &w);
            }
            if self.games.asked.get(&v.key).is_some_and(|t| t.elapsed() < AGAIN) {
                continue;
            }
            // settings first: they are the quickest
            if !w.settings.is_empty() {
                let values = w.settings.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                self.console.change(&v.key, Change::Set { values });
                self.games.asked.insert(v.key, Instant::now());
            }
            if w.updates && !self.updates.how(&v).going() && self.updates.knows() {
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

    /// Shows visitors the games that they are to see, and hides the others, once they are there.
    fn show_games(&mut self, v: &View, w: &Wanted) {
        let Some(games) = &v.games else { return };
        let since = *self.games.looked.entry(v.key).or_insert_with(Instant::now);
        let there = |titles: &[String]| titles.iter().all(|t| games.iter().any(|g| g.sent && g.title == *t));
        let wrong = |titles: &[String], shown: bool| -> Vec<String> { games.iter().filter(|g| g.sent && g.shown != shown && titles.contains(&g.title)).map(|g| g.id.clone()).collect() };
        let (show, hide) = (wrong(&w.show, true), wrong(&w.hide, false));
        let told = self.games.told.get(&v.key).map(|t| t.elapsed());
        let done = there(&w.show) && there(&w.hide) && show.is_empty() && hide.is_empty();
        // one that a station never lists, as it can't be played there, holds up the others for a while only
        let all = there(&w.show) && there(&w.hide) || since.elapsed() > SHOWN;
        // a station may have games that it can't show to anybody, and says why
        if done || told.is_some_and(|t| t > AGAIN) {
            if let Some(w) = self.games.kept.wanted.get_mut(&hex(&v.key)) {
                w.show.clear();
                w.hide.clear();
            }
            self.games.looked.remove(&v.key);
            self.games.save();
        } else if told.is_none() && all {
            for (games, shown) in [(show, true), (hide, false)] {
                if !games.is_empty() {
                    self.console.change(&v.key, Change::Show { games, shown });
                }
            }
            self.games.told.insert(v.key, Instant::now());
        }
    }

    /// Gives a station everything: settings, updates, files and games.
    fn set_up(&mut self, key: &Public, games: &[String], settings: BTreeMap<String, Value>) {
        self.games.want(key, games, settings, true);
        if let Some(w) = self.games.kept.wanted.get_mut(&hex(key)) {
            w.setup = true;
        }
        self.games.save();
    }

    /// The settings of another station, and those of its games that are on this computer. How many aren't.
    pub(crate) fn set_up_like(&mut self, key: &Public, other: &View) -> usize {
        let settings = other.settings.iter().flat_map(|s| s.iter()).filter(|s| crate::station::for_all(&s.name)).map(|s| (s.name.clone(), s.value.clone())).collect();
        let theirs: Vec<&pogue_arcade_protocol::message::Game> = other.games.iter().flat_map(|g| g.iter()).collect();
        let is = |h: &Have, t: &pogue_arcade_protocol::message::Game| h.games.iter().any(|g| g.title == t.title && g.kind == t.kind);
        let (mut some, mut shown, mut hidden) = (vec![], vec![], vec![]);
        for h in self.games.have() {
            if let Some(t) = theirs.iter().find(|t| is(h, t)) {
                some.push(h.sha256.clone());
                if t.shown { &mut shown } else { &mut hidden }.push(h.sha256.clone());
            }
        }
        let not = theirs.iter().filter(|t| !self.games.have().iter().any(|h| is(h, t))).count();
        self.set_up(key, &some, settings);
        self.games.show(key, &shown, &hidden);
        not
    }

    /// How far a station is that is being given everything; None when it isn't, or has it all.
    pub(crate) fn setting_up(&self, v: &View) -> Option<String> {
        let w = self.games.wanted(&v.key).filter(|w| w.setup)?;
        let files = v.sending_files || !crate::shared::says(v).is_empty();
        let left = [!w.settings.is_empty(), w.updates && self.updates.looked().is_some() || self.updates.how(v).going() || matches!(self.updates.how(v), crate::updates::How::Installing), files, !w.games.is_empty() || !w.show.is_empty() || !w.hide.is_empty()];
        let done = left.iter().filter(|l| !**l).count();
        (done < left.len()).then(|| t!("Being set up: {n} of {all} done", n = done, all = left.len()))
    }

    /// The list of games of a station: sent when it hasn't got it, and forgotten once it is done.
    fn finish_games(&mut self, ctx: &egui::Context, v: &View, w: &Wanted) {
        let Some(c) = v.status.as_ref().and_then(|s| s.contents.as_ref()) else { return };
        let sent = self.games.sent.get(&v.key).filter(|s| s.0 == w.id).map(|s| s.1);
        if w.games.is_empty() || w.waits().is_some() || (v.sending_games && sent.is_some()) {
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
        let all_refused = refused.len();
        if refused.is_empty() {
            if let Change::Code { .. } = what {
                self.notice(ctx, false, t!("{name} has the new code.", name));
            }
            return;
        }
        if matches!(what, Change::Set { values } if values.iter().all(|v| v.0 == pogue_arcade_protocol::owner::LINK)) {
            return;
        }
        let whole = refused.iter().any(|r| r.what.is_empty());
        // (it keeps the level it has, and isn't given another one that nobody chose)
        let too_old = |r: &Refused| r.what == "games_net" && matches!(what, Change::Set { values } if values.iter().any(|(n, v)| n == "games_net" && *v == Value::Text(crate::station::REMOTE.into())));
        let refused: Vec<&Refused> = refused.iter().filter(|r| !too_old(r)).collect();
        if refused.len() < all_refused {
            self.notice(ctx, true, t!("{name}: its network setting stays as it was, because its Pogue is too old for \"{level}\". Update it, then choose this again.", name, level = crate::station::choice("games_net", crate::station::REMOTE)));
            if refused.is_empty() {
                return;
            }
        }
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
        self.set_up(key, &new.games, new.settings);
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
        // what it runs on is as short and plain as a title
        bundle(&f, &format!(r#"{{"format":1,"games":[{{"kind":"d\u202eos{}","title":"One"}}]}}"#, "x".repeat(500)));
        let h = look(&f).unwrap();
        assert!(h.games[0].kind.starts_with("dosx") && h.games[0].kind.chars().count() <= 40);
        std::fs::write(&f, "another").unwrap();
        assert!(!h.is_there() && look(&f).is_err());
        for bad in [r#"{"format":2,"games":[{"title":"a"}]}"#, r#"{"format":1,"games":[]}"#, "[]"] {
            bundle(&f, bad);
            assert!(look(&f).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_next_time_it_is_this_hour() {
        let now = chrono::Local::now().timestamp();
        for h in 0..24 {
            let at = super::next(h).unwrap();
            assert!(at > now && at <= now + 25 * 3600);
            assert_eq!(super::clock(at).len(), 5);
        }
    }
}
