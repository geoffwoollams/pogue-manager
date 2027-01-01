//! The owner's app: all stations at a glance, and time for one or several of them.
#![forbid(unsafe_code)]
#[macro_use]
pub mod i18n;
mod backup;
mod credit;
mod customers;
mod dialogs;
mod fonts;
mod games;
mod happened;
mod here;
mod log;
mod mirror;
mod reports;
mod shade;
mod sidebar;
mod sound;
mod station;
mod theme;
mod tile;
mod net;
mod order;
mod library;
mod own;
mod payments;
mod pull;
mod shaders;
mod shared;
mod signed;
mod updates;
mod itself;
mod web;

#[cfg(debug_assertions)]
#[doc(hidden)]
pub use signed::sign_folder;

use crate::theme::Listed;
use eframe::egui::{self, RichText};
use fonts::Weight;
use pogue_arcade_protocol::clock::SystemClock;
use pogue_arcade_protocol::code::Code;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{Command, Refusal, State, Why};
use pogue_arcade_protocol::owner::{Console, Event, Link, View};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use updates::How;

/// Where everything is kept.
pub fn folder() -> PathBuf {
    let set = |v: &str| std::env::var_os(v).map(PathBuf::from).filter(|p| p.is_absolute());
    set("POGUE_MANAGER_DATA")
        .unwrap_or_else(|| folder_in(&set("XDG_CONFIG_HOME").unwrap_or_else(|| set("HOME").unwrap_or_else(|| "/".into()).join(".config"))))
}

/// The folder it has there. One with the app's former name is taken along, as the stations know this desk by the key in it.
fn folder_in(all: &Path) -> PathBuf {
    let (new, old) = (all.join("pogue-manager"), all.join("pogue-arcade"));
    if new.exists() || !old.join("owner.key").is_file() {
        return new;
    }
    match std::fs::rename(&old, &new) {
        Ok(()) => new,
        Err(e) => {
            eprintln!("pogue-manager: {} couldn't be renamed: {e}", old.display());
            old
        }
    }
}

fn code(dir: &Path) -> Code {
    Code::new(dir.join("code"), Arc::new(SystemClock::default()))
}

/// For an owner who has forgotten the code.
pub fn reset_code() -> Result<(), String> {
    code(&folder()).remove()
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Settings {
    /// None: the system's.
    language: Option<String>,
    sound: bool,
    minutes: u64,
    /// Updates are installed as soon as a station is free, and not only sent.
    install: bool,
    /// The last things that happened are shown under the stations.
    latest: bool,
    /// In minutes, as it was last set for all stations: when a session is closed whose time is over; 0: never.
    close_after: u32,
    /// In which the stations are shown.
    order: order::Order,
    /// How often new versions are looked for.
    look: itself::Often,
}
impl Default for Settings {
    fn default() -> Self {
        Settings { language: None, sound: true, minutes: 30, install: true, latest: true, close_after: 3, order: Default::default(), look: Default::default() }
    }
}

struct Notice {
    text: String,
    bad: bool,
    until: Instant,
}

pub struct App {
    dir: PathBuf,
    /// When it last went on with everything.
    went_on: Instant,
    /// A station or something in the background has something new to say.
    news: Arc<AtomicBool>,
    /// So many pictures more go on with everything, after somebody did something here.
    stir: u8,
    /// Whether a code opens the app, and when that was looked up.
    has_code: (Instant, bool),
    console: Console,
    settings: Settings,
    log: log::Log,
    updates: updates::Updates,
    itself: itself::Itself,
    /// Updates that arrived damaged, whose files were looked at again.
    doubted: HashSet<(Public, String)>,
    /// When an update that had been broken off was last sent again.
    again: HashMap<Public, Instant>,
    code: Arc<Code>,
    /// The code has to be typed in before anything is shown.
    closed: Option<dialogs::Opening>,
    /// By their names.
    stations: Vec<View>,
    /// In the order in which they are shown.
    shown: Vec<Public>,
    /// When the pointer last moved over them.
    touched: Option<Instant>,
    chosen: HashSet<Public>,
    /// Where a choice with Shift goes on from.
    last_chosen: Option<Public>,
    /// Stations whose time ran out and that nobody has looked at since.
    marked: HashSet<Public>,
    /// What has rung: the session and the time it had been given.
    rung: HashMap<Public, (String, u64)>,
    /// The same for what is told more quietly: a session that is closed soon (1), or can't be made ready (2).
    told: HashMap<Public, (String, u64, u8)>,
    message: String,
    /// The name for the next session's player.
    player: (String, bool),
    /// The stations that was typed for.
    named: (HashSet<Public>, Option<String>),
    /// The time given next has no end.
    no_limit: bool,
    /// Who it is for, when it is a customer.
    customer: customers::Pick,
    /// Whether a customer's saves wait for a choice, and the state of the list that is from.
    twice: (u64, bool),
    /// Something slow for a customer, and how often one was done.
    working: Option<customers::Working>,
    /// What is being deleted.
    deleting: Vec<std::sync::mpsc::Receiver<Result<(), String>>>,
    worked: u32,
    /// The last things that happened with what they say, and the state of the log, the language and the day that is from.
    last: (Option<(u64, &'static str, String)>, Vec<(Arc<pogue_arcade_protocol::journal::Entry>, String)>),
    /// When time was last given: a double click isn't to give it twice.
    gave: Option<Instant>,
    dialog: Option<dialogs::Dialog>,
    /// The one that comes in the place of the one that is open.
    next: Option<dialogs::Dialog>,
    notices: Vec<Notice>,
    saving: Option<Saving>,
    /// Reports on crashed games that came from the stations.
    reports: Vec<pogue_arcade_protocol::owner::Received>,
    sending: Option<reports::Sending>,
    reports_to: reports::To,
    games: games::Games,
    shared: shared::Shared,
    library: library::Library,
    /// The Pogue of this computer.
    here: here::Here,
    backups: backup::Backups,
    pulls: pull::Pulls,
    own: own::OwnFiles,
    handed: shaders::Handed,
    pub(crate) web: Arc<web::Web>,
    pub(crate) payments: Arc<payments::Payments>,
    /// When the links on the stations' screens were looked at.
    links: Option<Instant>,
    /// Stations whose link another desk had made.
    took_over: HashSet<Public>,
    /// When a phone gave time to a station.
    phone_gave: HashMap<Public, Instant>,
    /// Stations that phones are adding.
    phone_pairs: Vec<(u64, Instant, std::sync::mpsc::Receiver<Result<String, pogue_arcade_protocol::owner::PairFailed>>)>,
    phone_pair_id: u64,
    /// New stations that wait for an answer.
    asking: Vec<pogue_arcade_protocol::owner::Asking>,
    /// The place chosen for a setup file.
    placing: Option<station::Placing>,
    saved_setup: Option<PathBuf>,
    logo: egui::TextureHandle,
}

/// It goes on with everything this often, and at once with what is new or was done here: not once for every picture.
const EVERY: Duration = Duration::from_millis(500);

/// Whether there is a code is looked up in its file again after this.
const CODE_SEEN: Duration = Duration::from_secs(5);

/// So many seconds before a station closes a session, somebody at the desk is told.
const CLOSES_SOON: u64 = 120;

/// An update that a station keeps breaking off isn't sent again before this.
const AGAIN: Duration = Duration::from_secs(20);

/// What people call this app. The Māori text about another desk has it too.
pub const NAME: &str = "Pogue Manager"; // not translated

/// Where a file was saved, or why not; None when it was cancelled.
type Saving = std::sync::mpsc::Receiver<Option<Result<PathBuf, String>>>;

/// Something slow, on a thread of its own.
fn later<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::sync::mpsc::Receiver<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(f()));
    rx
}

/// What a tile says of a station.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Looking,
    Gone,
    Refused,
    Free,
    /// Its time is given and doesn't run yet.
    Preparing,
    /// That can't be finished: somebody has to say how it goes on.
    NotReady,
    Playing,
    /// Five minutes or less.
    Soon,
    TimeUp,
    Locked,
    Restarted,
}

fn kind(v: &View) -> Kind {
    match (v.link, &v.status) {
        (Link::Looking, _) | (Link::Connected, None) => Kind::Looking,
        (Link::Gone, _) => Kind::Gone,
        (Link::Refused, _) => Kind::Refused,
        (Link::Connected, Some(s)) => match s.state {
            State::Free => Kind::Free,
            State::Preparing if s.preparing.as_ref().is_some_and(|p| p.failed.is_some()) => Kind::NotReady,
            State::Preparing => Kind::Preparing,
            State::Playing if v.left_secs > 300 => Kind::Playing,
            State::Playing => Kind::Soon,
            State::TimeUp => Kind::TimeUp,
            State::Locked => Kind::Locked,
            State::Restarted => Kind::Restarted,
        },
    }
}

/// What is shown for the time left.
fn left(v: &View) -> String {
    if unlimited(v) { t!("Unlimited").into() } else { clock(v.left_secs) }
}
fn unlimited(v: &View) -> bool {
    v.status.as_ref().is_some_and(|s| s.unlimited)
}

/// A station's session now: "" for none.
fn session(v: &View) -> &str {
    v.status.as_ref().and_then(|s| s.session.as_ref()).map(|s| s.id.as_str()).unwrap_or("")
}

/// In how many seconds a station closes its session by itself.
fn closes_in(v: &View) -> Option<u64> {
    let s = v.status.as_ref().filter(|s| s.state == State::TimeUp)?;
    Some(s.closes_in?.saturating_sub(v.silent.map_or(0, |d| d.as_secs())))
}

/// Whether its players have names.
fn has_names(v: &View) -> bool {
    v.status.as_ref().is_some_and(|s| s.events.is_some())
}

/// "PC 2" before "PC 10".
fn natural(s: &str) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    let mut rest = s.to_lowercase();
    while !rest.is_empty() {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).take(18).collect();
        let text: String = rest[digits.len()..].chars().take_while(|c| !c.is_ascii_digit()).collect();
        rest = rest[digits.len() + text.len()..].to_string();
        out.push((digits.parse().unwrap_or(0), text));
    }
    out
}

/// "1:05:09", "14:59".
fn clock(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

fn hex(k: &Public) -> String {
    k.iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes beside the file first, so that what was there stays when the disk is full.
/// It is on the disk before it takes the other's place: after a power cut there is one of the two, whole.
fn write_whole(file: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let new = file.with_extension("new");
    let written = std::fs::File::create(&new).and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all()));
    written.and_then(|_| std::fs::rename(&new, file)).inspect_err(|_| drop(std::fs::remove_file(&new)))?;
    // (the new name too; a disk that can't say so has the file all the same)
    let _ = file.parent().and_then(|d| std::fs::File::open(d).ok()).map(|d| d.sync_all());
    Ok(())
}

/// A file only its owner reads, as what is exported has customers' names in it. One that is there keeps what it allowed.
fn write_private(file: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(file)?.write_all(data)
}

/// The settings as they were saved. What can't be read is set aside, and isn't lost with the next change.
fn read_settings(file: &Path) -> Settings {
    let Ok(b) = std::fs::read(file) else { return Settings::default() };
    serde_json::from_slice(&b).unwrap_or_else(|e| {
        let aside = file.with_extension("damaged");
        eprintln!("pogue-manager: {}: {e}: it is set aside as {}", file.display(), aside.display());
        let _ = std::fs::rename(file, &aside);
        Settings::default()
    })
}

fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().split('.').next().unwrap_or("").to_string()).ok()
        .filter(|s| !s.is_empty()).unwrap_or_else(|| "pogue-manager".into())
}

impl App {
    pub fn new(ctx: &egui::Context, dir: &Path) -> Result<App, String> {
        let set = |v: &str| std::env::var(v).ok().filter(|i| !i.is_empty());
        App::with(ctx, dir, set("POGUE_MANAGER_UPDATES_FROM"), set("POGUE_MANAGER_REPORTS_TO"))
    }

    /// With updates from another place than the internet, and reports sent to another: a folder that has "github.com/…" in it, or
    /// an address.
    pub fn with(ctx: &egui::Context, dir: &Path, updates: Option<String>, reports: Option<String>) -> Result<App, String> {
        let reports_to = match (reports, &updates) {
            (Some(to), _) => reports::To::Instead(to),
            (None, Some(_)) => reports::To::Nowhere,
            (None, None) => reports::To::Developer,
        };
        // a backup that somebody went back to
        backup::restore::finish(dir)?;
        let news = Arc::new(AtomicBool::new(true));
        let (wake, new) = (ctx.clone(), news.clone());
        // what many stations say at nearly the same time is shown in one picture
        let console = Console::open(dir, &host_name(), Arc::new(move || {
            new.store(true, Ordering::SeqCst);
            wake.request_repaint_after(Duration::from_millis(100));
        }))?;
        let told = |ctx: &egui::Context| {
            let (wake, new) = (ctx.clone(), news.clone());
            move || {
                new.store(true, Ordering::SeqCst);
                wake.request_repaint();
            }
        };
        // a test sees nothing of this computer's own
        let local = if updates.is_none() { shared::local() } else { vec![] };
        let shared = shared::Shared::open(&dir.join("files"), updates.clone(), local, told(ctx));
        console.pass_on(shared.passes_on());
        let instead = updates.clone();
        let library = library::Library::new(updates.as_ref().map(|_| dir.join("pogue")), dir.join("games"));
        // and never replaces the program that runs it
        let backups = backup::Backups::open(dir, updates.is_some());
        let program = if updates.is_none() { itself::program() } else { Some(dir.join("pogue-manager")).filter(|p| p.is_file()) };
        let itself = itself::Itself::open(dir.join("itself.json"), updates.clone(), program, told(ctx));
        let updates = updates::Updates::open(&dir.join("updates"), updates, told(ctx));
        let own = own::OwnFiles::open(dir.join("files/own"));
        let here = here::Here::new(library.pogue(), dir.join("installing"), instead, updates.inner());
        let pulls = pull::Pulls::open(dir.join("pulled"), library.dir(), dir.join("files/own"), updates.inner(), shared.inner(), &console);
        let settings = read_settings(&dir.join("settings.json"));
        i18n::set(settings.language.as_deref());
        theme::setup(ctx);
        fonts::setup(ctx);
        let code = Arc::new(code(dir));
        let logo = image::load_from_memory(include_bytes!("../icon.png")).map_err(|e| e.to_string())?.into_rgba8();
        let logo = image::imageops::resize(&logo, 80, 80, image::imageops::FilterType::Triangle);
        let (till, web) = (console.till(), web::Web::open(dir.join("web")));
        Ok(App {
            went_on: Instant::now(),
            news,
            stir: 0,
            has_code: (Instant::now(), code.is_set()),
            console,
            updates,
            itself,
            doubted: HashSet::new(),
            again: HashMap::new(),
            settings,
            log: log::Log::open(dir.join("sessions.json")),
            closed: code.is_set().then(dialogs::Opening::default),
            code,
            stations: vec![],
            shown: vec![],
            touched: None,
            chosen: HashSet::new(),
            last_chosen: None,
            marked: HashSet::new(),
            rung: HashMap::new(),
            told: HashMap::new(),
            message: String::new(),
            player: Default::default(),
            named: Default::default(),
            no_limit: false,
            customer: Default::default(),
            twice: Default::default(),
            working: None,
            deleting: vec![],
            worked: 0,
            last: (None, vec![]),
            gave: None,
            dialog: None,
            next: None,
            notices: vec![],
            saving: None,
            reports: vec![],
            sending: None,
            reports_to,
            games: games::Games::open(dir),
            shared,
            library,
            own,
            handed: Default::default(),
            here,
            backups,
            pulls,
            payments: payments::Payments::open(dir.join("payments"), till, web.clone()),
            web,
            links: None,
            took_over: HashSet::new(),
            phone_pairs: vec![],
            phone_gave: HashMap::new(),
            phone_pair_id: 0,
            asking: vec![],
            placing: None,
            saved_setup: None,
            logo: ctx.load_texture("logo", egui::ColorImage::from_rgba_unmultiplied([80, 80], &logo), egui::TextureOptions::LINEAR),
            dir: dir.into(),
        })
    }

    fn save_settings(&mut self, ctx: &egui::Context) {
        let r = serde_json::to_vec_pretty(&self.settings).map_err(|e| e.to_string())
            .and_then(|d| write_whole(&self.dir.join("settings.json"), &d).map_err(|e| e.to_string()));
        if let Err(error) = r {
            self.notice(ctx, true, t!("The settings couldn't be saved: {error}", error));
        }
    }

    fn notice(&mut self, ctx: &egui::Context, bad: bool, text: impl Into<String>) {
        let text = text.into();
        self.notices.retain(|n| n.text != text);
        let until = Instant::now() + Duration::from_secs(if bad { 20 } else { 5 });
        ctx.request_repaint();
        self.notices.push(Notice { text, bad, until });
        if self.notices.len() > 5 {
            self.notices.remove(0);
        }
    }


    /// The chosen stations, in their order.
    fn chosen(&self) -> Vec<View> {
        self.stations.iter().filter(|v| self.chosen.contains(&v.key)).cloned().collect()
    }

    /// Begins a session: `new` destroys the one there is. One station alone can have its player's name with it.
    fn begin(&mut self, ctx: &egui::Context, views: &[View], secs: u64, new: bool) {
        let (name, fixed) = std::mem::take(&mut self.player);
        let customer = std::mem::take(&mut self.customer);
        if let ([v], Some(id)) = (views, customer.id()) {
            self.give_customer(ctx, v, secs, id, false);
            return;
        }
        let what = match views {
            [v] if has_names(v) && !name.trim().is_empty() => Command::NewSessionFor { secs, name: name.trim().into(), fixed },
            _ if new => Command::NewSession { secs },
            _ => Command::AddTime { secs },
        };
        self.give(ctx, views, &what);
    }

    /// Gives each its command, meant for the session it has in `views`.
    fn give(&mut self, ctx: &egui::Context, views: &[View], what: &Command) {
        let mut missed = Vec::new();
        if matches!(what, Command::AddTime { .. } | Command::NewSession { .. } | Command::NewSessionFor { .. }) {
            self.gave = Some(Instant::now());
        }
        for v in views {
            self.marked.remove(&v.key);
            if !self.console.give(&v.key, Some(session(v)), what.clone()) {
                missed.push(v.name.clone());
            }
        }
        if !missed.is_empty() {
            self.notice(ctx, true, t!("Not reachable, so nothing was done there: {names}", names = missed.join(", ")));
        }
    }

    /// Goes on with everything that doesn't need the window.
    fn go_on(&mut self, ctx: &egui::Context) {
        self.went_on = Instant::now();
        if self.has_code.0.elapsed() > CODE_SEEN {
            self.has_code = (Instant::now(), self.code.is_set());
        }
        self.console.stats().local(customers::offset());
        self.console.accounts().local(customers::offset());
        self.stations = self.console.stations();
        self.stations.sort_by_cached_key(|v| (natural(&v.name), v.key));
        let keys: HashSet<Public> = self.stations.iter().map(|v| v.key).collect();
        self.chosen.retain(|k| keys.contains(k));
        self.marked.retain(|k| keys.contains(k));
        let now = log::now();
        for v in &self.stations {
            let (Some(s), Some(silent)) = (&v.status, v.silent) else { continue };
            // nobody can have back what is destroyed then
            let closing = s.session.as_ref().filter(|_| v.link == Link::Connected && closes_in(v).is_some_and(|c| c <= CLOSES_SOON));
            // one that can't be made ready waits for somebody here
            let stuck = s.session.as_ref().filter(|_| kind(v) == Kind::NotReady);
            for (x, what) in closing.map(|x| (x, 1)).into_iter().chain(stuck.map(|x| (x, 2))) {
                let this = (x.id.clone(), x.given_secs, what);
                if self.told.get(&v.key) != Some(&this) {
                    self.told.insert(v.key, this);
                    self.marked.insert(v.key);
                    if self.settings.sound {
                        sound::quietly(&self.dir);
                    }
                }
            }
            if stuck.is_none() && s.state != State::TimeUp {
                self.told.remove(&v.key);
            }
            if v.link == Link::Connected {
                self.log.see(&hex(&v.key), &v.name, s, now - silent.as_secs() as i64);
            }
            // counted here too, for a station that can't be reached
            let out = s.session.as_ref().filter(|_| v.left_secs == 0 && matches!(s.state, State::TimeUp | State::Playing));
            match out {
                Some(x) => {
                    let this = (x.id.clone(), x.given_secs);
                    if self.rung.get(&v.key) != Some(&this) {
                        self.rung.insert(v.key, this);
                        self.marked.insert(v.key);
                        if self.settings.sound {
                            sound::play(&self.dir);
                        }
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                    }
                }
                None if stuck.is_none() => {
                    self.marked.remove(&v.key);
                }
                None => {}
            }
        }
        for e in self.console.events() {
            let (name, what, refused) = match e {
                Event::Done { name, what, refused, .. } => (name, what, refused),
                Event::Changed { key, name, what, refused } => {
                    self.changed(ctx, &key, &name, &what, &refused);
                    continue;
                }
                Event::Joined { key, name, .. } => {
                    self.joined(ctx, &key, &name);
                    continue;
                }
            };
            let text = match refused {
                None => {
                    if matches!(what, Command::Message { .. }) {
                        self.notice(ctx, false, t!("{name} shows the message.", name));
                    }
                    continue;
                }
                Some(Refusal::Late) => t!("{name}: nothing was done, because it reached the station too late. Try again.", name),
                Some(Refusal::OtherSession | Refusal::NoSession) => t!("{name}: nothing was done, because another session has begun or ended there meanwhile.", name),
                Some(Refusal::NoTime) => t!("{name} has no time left: add some to unlock it.", name),
                Some(Refusal::BadTime) => t!("{name}: nothing was done, because a station can have a week at most.", name),
                Some(Refusal::NotSaved) => t!("{name}: nothing was done, because the station couldn't save it. Its disk may be full.", name),
                Some(Refusal::Updating) => t!("{name}: nothing was done, because an update is being installed there. Try again in a few minutes.", name),
                Some(Refusal::Preparing) => t!("{name}: nothing was done, because it is still getting ready.", name),
                Some(Refusal::Account) => t!("{name}: nothing was done, because it runs on the visitor's own credit. Add credit instead.", name),
                Some(Refusal::Unknown) => t!("{name}: nothing was done, because its Pogue is too old for this. Update it.", name),
            };
            self.notice(ctx, true, text);
        }
        self.go_on_updating();
        self.go_on_with_backups(ctx);
        self.go_on_with_itself(ctx);
        self.go_on_with_files();
        self.go_on_with_library(ctx);
        self.go_on_with_pogue(ctx);
        self.go_on_with_pulls(ctx);
        self.go_on_with_games(ctx);
        self.go_on_with_links();
        self.asking = self.console.asking();
        self.save_setup(ctx);
        self.hear_sending(ctx);
        self.reports = self.console.reports();
        if let Some(r) = self.saving.as_ref().map(|s| s.try_recv()).filter(|r| *r != Err(std::sync::mpsc::TryRecvError::Empty)) {
            self.saving = None;
            match r {
                Ok(Some(Ok(file))) => self.notice(ctx, false, t!("Saved as {file}", file = file.display())),
                Ok(Some(Err(error))) => self.notice(ctx, true, t!("It couldn't be saved: {error}", error)),
                _ => {}
            }
        }
        if let Some(r) = self.working.as_ref().map(|s| s.try_recv()).filter(|r| *r != Err(std::sync::mpsc::TryRecvError::Empty)) {
            (self.working, self.worked) = (None, self.worked + 1);
            match r {
                Ok(Some(Ok(text))) if !text.is_empty() => self.notice(ctx, false, text),
                Ok(Some(Err(error))) => self.notice(ctx, true, t!("It didn't work: {error}", error)),
                _ => {}
            }
        }
        let mut failed = vec![];
        self.deleting.retain(|r| match r.try_recv() {
            Ok(r) => {
                failed.extend(r.err());
                false
            }
            Err(e) => e == std::sync::mpsc::TryRecvError::Empty,
        });
        for error in failed {
            self.notice(ctx, true, t!("It didn't work: {error}", error));
        }
        self.notices.retain(|n| n.until > Instant::now());
        ctx.request_repaint_after(EVERY);
    }

    /// Looks for updates when it is time to, and goes on with those that were on their way.
    fn go_on_updating(&mut self) {
        self.updates.look(&self.stations, self.settings.look, false);
        for v in &self.stations {
            let lately = self.again.get(&v.key).is_some_and(|t| t.elapsed() < AGAIN);
            if let Some((id, files)) = self.updates.broken_off(v).filter(|_| !lately) {
                self.again.insert(v.key, Instant::now());
                self.console.update(&v.key, &id, files, self.settings.install);
            }
            // only of what this app sent
            let u = v.status.as_ref().and_then(|s| s.update.as_ref()).filter(|u| u.why == Some(Why::WrongFile)).map(|u| &u.plan);
            let gone = v.refused.as_ref().filter(|r| r.1 == Why::Gone).map(|r| &r.0);
            if let Some(id) = u.or(gone).filter(|_| self.updates.busy() == updates::Busy::No) {
                if self.updates.package(v).is_some_and(|p| p.0 == *id) && self.doubted.insert((v.key, id.clone())) {
                    self.updates.doubt();
                }
            }
        }
    }

    /// What a station waits for or is given, for its tile.
    fn about(&self, v: &View) -> String {
        let files = shared::says(v);
        let now = if files.is_empty() { self.games.says(v) } else { files };
        let theirs = self.says_of_customer(v);
        let now = if theirs.is_empty() { now } else { theirs };
        let now = if now.is_empty() { station::getting_ready(v) } else { now };
        match self.setting_up(v) {
            // what is coming now has its own percent
            Some(all) if now.is_empty() => all,
            Some(all) => format!("{all}. {now}"),
            None => now,
        }
    }

    /// Those of these stations that can be given an update now.
    fn can_update(&self, views: &[View]) -> Vec<View> {
        views.iter().filter(|v| matches!(self.updates.how(v), How::New | How::Failed(..))).cloned().collect()
    }

    fn send_updates(&mut self, views: &[View]) {
        for v in views {
            if let Some((id, files)) = self.updates.package(v) {
                self.doubted.remove(&(v.key, id.clone()));
                self.updates.sent(&id, &files);
                self.console.update(&v.key, &id, files, self.settings.install);
            }
        }
    }

    /// After the choice between installing and only sending changed: for what is under way too.
    fn change_updates(&mut self) {
        for v in &self.stations {
            let plan = v.status.as_ref().and_then(|s| s.update.as_ref()).map(|u| u.plan.as_str());
            if let Some((id, files)) = self.updates.package(v).filter(|p| self.updates.how(v).going() && (v.sending || plan == Some(p.0.as_str()))) {
                self.console.update(&v.key, &id, files, self.settings.install);
            } else if !self.settings.install && self.updates.stoppable(v) {
                // an older one, which something newer has overtaken
                self.console.stop_update(&v.key);
            }
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        fonts::find(ctx);
        // (the pointer only passing by, or a wheel, changes nothing)
        let did = ctx.input(|i| i.events.iter().any(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::MouseMoved(_) | egui::Event::PointerGone | egui::Event::MouseWheel { .. })));
        if did {
            // and the picture after it shows what came of it
            self.stir = 2;
        }
        if self.news.swap(false, Ordering::SeqCst) || self.stir > 0 || self.went_on.elapsed() >= EVERY {
            self.stir = self.stir.saturating_sub(1);
            self.go_on(ctx);
        }
        if self.closed.is_some() {
            self.show_closed(ctx);
        } else {
            self.top_bar(ctx);
            self.show_notices(ctx);
            self.sidebar(ctx);
            self.latest(ctx);
            self.tiles(ctx);
            self.show_dialog(ctx);
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::NONE.fill(theme::colours(ctx.style().visuals.dark_mode).bar).inner_margin(theme::BAR_PAD);
        let mut foot = None;
        let top = egui::TopBottomPanel::top("top").frame(frame).show_separator_line(false).show(ctx, |ui| {
            // under its controls, once they are laid out
            foot = Some((ui.painter().clone(), ui.painter().add(egui::Shape::Noop)));
            ui.spacing_mut().item_spacing.x = theme::BAR_GAP;
            ui.spacing_mut().button_padding.x = 12.0;
            ui.horizontal(|ui| {
                // the logo is a little higher than the controls, without making the bar any higher
                let (slot, _) = ui.allocate_exact_size(egui::vec2(38.0, theme::HIGH), egui::Sense::hover());
                egui::Image::new(&self.logo).paint_at(ui, egui::Rect::from_center_size(slot.center(), egui::Vec2::splat(42.0)));
                let count = |k: &[Kind]| self.stations.iter().filter(|v| k.contains(&kind(v))).count();
                let (playing, free) = (count(&[Kind::Preparing, Kind::NotReady, Kind::Playing, Kind::Soon]), count(&[Kind::Free]));
                // long words in a small window: the buttons a little closer together
                let words = [t!("Lock this app"), t!("Settings"), t!("Log"), t!("Updates"), t!("Games"), t!("Customers"), t!("Credit"), t!("Add a station")];
                let words = &words[usize::from(!self.has_code.1)..];
                let n = words.len() as f32;
                let wide: f32 = words.iter().map(|w| theme::width(ui, RichText::new(*w).text_style(egui::TextStyle::Button))).sum();
                let s = ui.spacing().clone();
                let over = (wide + n * 2.0 * s.button_padding.x + n * s.item_spacing.x - ui.available_width()).max(0.0);
                ui.spacing_mut().item_spacing.x -= (over / n).min(s.item_spacing.x - 3.0);
                let over = (wide + n * 2.0 * s.button_padding.x + n * ui.spacing().item_spacing.x - ui.available_width()).max(0.0);
                ui.spacing_mut().button_padding.x -= (over / n / 2.0).min(s.button_padding.x - 4.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.has_code.1 && ui.button(t!("Lock this app")).on_hover_text(t!("Asks for the code to open it again. The stations go on.")).clicked() {
                        self.closed = Some(Default::default());
                    }
                    if ui.button(t!("Settings")).clicked() {
                        self.dialog = Some(dialogs::Dialog::settings());
                    }
                    if ui.button(t!("Log")).on_hover_text(t!("Everything that happened at the stations")).clicked() {
                        self.dialog = Some(dialogs::Dialog::Happened(Box::default()));
                    }
                    let new = self.stations.iter().any(|v| matches!(self.updates.how(v), How::New | How::Failed(..))) || self.files_unasked() || self.itself.new().is_some();
                    let text = RichText::new(t!("Updates"));
                    let r = if new { theme::colored(ui, true, theme::FOCUS, text, egui::Vec2::ZERO) } else { ui.button(text) };
                    if r.on_hover_text(t!("New versions of Pogue and what games need, for all stations")).clicked() {
                        self.dialog = Some(dialogs::Dialog::Updates);
                    }
                    if ui.button(t!("Games")).on_hover_text(t!("Games on this computer, to send to the stations")).clicked() {
                        self.dialog = Some(dialogs::Dialog::Games(station::Sending::to(self.chosen())));
                    }
                    let r = if self.has_to_choose() { theme::colored(ui, true, theme::AMBER, RichText::new(t!("Customers")), egui::Vec2::ZERO).on_hover_text(t!("Somebody's saves were changed in two places: choose which count")) } else { ui.button(t!("Customers")).on_hover_text(t!("Those whose saves and settings are kept, and what they played")) };
                    if r.clicked() {
                        self.dialog = Some(dialogs::Dialog::Customers(Box::default()));
                    }
                    if ui.button(t!("Credit")).on_hover_text(t!("Customers log in by themselves and play on their credit, or with a guest code")).clicked() {
                        self.dialog = Some(dialogs::Dialog::Credit(Box::default()));
                    }
                    if ui.button(t!("Add a station")).clicked() {
                        self.dialog = Some(dialogs::Dialog::pair());
                    }
                    // the name and the numbers where there is room left
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let name = RichText::new(NAME).title().size(theme::TITLE);
                        if theme::width(ui, name.clone()) <= ui.available_width() {
                            ui.label(name);
                            let numbers = RichText::new(t!("{playing} playing, {free} free", playing, free)).color(theme::dim(ui));
                            if !self.stations.is_empty() && theme::width(ui, numbers.clone()) + 24.0 <= ui.available_width() {
                                ui.add_space(8.0);
                                ui.label(numbers);
                            }
                        }
                    });
                });
            });
        });
        if let Some((painter, idx)) = foot {
            painter.set(idx, shade::bar_foot(top.response.rect, theme::deep(ctx, theme::colours(ctx.style().visuals.dark_mode).bar)));
        }
    }

    fn show_notices(&mut self, ctx: &egui::Context) {
        let (error, trouble) = (self.log.error(), self.console.log().trouble());
        let behind = self.console.accounts().settings().on && self.console.accounts().is_behind();
        if !behind && error.is_none() && trouble.is_none() && self.notices.is_empty() && !self.itself_told() && !self.backups.told() {
            return;
        }
        egui::TopBottomPanel::bottom("notices").frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(theme::BAR_PAD)).show(ctx, |ui| {
            self.itself_line(ui, true);
            self.backup_line(ui);
            if behind {
                ui.colored_label(theme::red(ui), credit::clock_is_behind());
            }
            if let Some(error) = trouble {
                // not translated: the next line is
                ui.colored_label(theme::red(ui), format!("{}: {}", t!("Log"), t!("It couldn't be saved: {error}", error)));
            }
            if let Some(error) = error {
                ui.colored_label(theme::red(ui), t!("The list of sessions can't be read or saved: {error}", error));
            }
            let mut gone = None;
            for (i, n) in self.notices.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("×").clicked() {
                        gone = Some(i);
                    }
                    let c = if n.bad { theme::warn(ui) } else { ui.visuals().text_color() };
                    ui.add(egui::Label::new(RichText::new(&n.text).color(c)).wrap());
                });
            }
            if let Some(i) = gone {
                self.notices.remove(i);
            }
        });
    }

    fn tiles(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::same(12));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            if self.stations.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.28);
                    ui.label(RichText::new(t!("No stations yet")).title().size(theme::BANNER));
                    ui.label(t!("Turn on arcade mode in Pogue on each computer that visitors use, then add it here."));
                    ui.add_space(10.0);
                    if theme::colored(ui, true, theme::PLAY, RichText::new(t!("Add a station")).size(theme::SUBTITLE), egui::vec2(200.0, theme::MAIN_HIGH)).clicked() {
                        self.dialog = Some(dialogs::Dialog::pair());
                    }
                    ui.add_space(6.0);
                    if ui.button(t!("Set up many at once…")).clicked() {
                        self.dialog = Some(dialogs::Dialog::Many(Default::default()));
                    }
                    self.asking_button(ui);
                    // from stations that were taken off the list
                    self.reports_button(ui);
                });
                return;
            }
            if self.dialog.is_none() && ctx.memory(|m| m.focused()).is_none() {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
                    self.chosen = self.stations.iter().map(|v| v.key).collect();
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                    self.chosen.clear();
                }
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button(t!("Choose all")).clicked() {
                    self.chosen = self.stations.iter().map(|v| v.key).collect();
                }
                if ui.add_enabled(!self.chosen.is_empty(), egui::Button::new(t!("Choose none"))).clicked() {
                    self.chosen.clear();
                }
                if self.stations.len() > 1 {
                    self.order_buttons(ui);
                }
                let up: HashSet<Public> = self.stations.iter().filter(|v| kind(v) == Kind::TimeUp).map(|v| v.key).collect();
                if !up.is_empty() && ui.button(t!("Choose those whose time is up")).clicked() {
                    self.chosen = up;
                }
                self.asking_button(ui);
                self.reports_button(ui);
            });
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                // a chosen one's glow goes on beside them
                ui.set_clip_rect(ui.clip_rect().expand2(egui::vec2(12.0, 0.0)));
                // with room for the outlines
                egui::Frame::NONE.inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                    let gap = 12.0;
                    let width = ui.available_width();
                    let columns = ((width + gap) / (tile::WIDTH + gap)).floor().max(1.0);
                    let w = ((width + gap) / columns - gap).min(tile::WIDTH * 1.45);
                    ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                    self.put_in_order(ui);
                    // (taken out for as long as they are shown, rather than copied)
                    let stations = std::mem::take(&mut self.stations);
                    let list: Vec<&View> = self.shown.iter().filter_map(|k| stations.iter().find(|v| v.key == *k)).collect();
                    let mut clicked = vec![];
                    for row in list.chunks(columns as usize) {
                        ui.horizontal(|ui| {
                            for v in row {
                                let r = tile::show(ui, w, v, crate::customers::at(v).and_then(|c| self.name_of(c)).as_deref(), &self.updates.how(v), &self.about(v), self.chosen.contains(&v.key), self.marked.contains(&v.key));
                                if r.toggled || r.clicked {
                                    clicked.push((v.key, r.toggled));
                                }
                            }
                        });
                    }
                    drop(list);
                    self.stations = stations;
                    for (key, toggled) in clicked {
                        self.choose(ui, key, toggled);
                    }
                });
            });
        });
    }

    fn order_buttons(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.order.clone();
        let mut by = before.by();
        // on a line of its own rather than over the edge, which would make everything below too wide
        let s = ui.spacing();
        let (gap, padding, arrow) = (s.item_spacing.x, 2.0 * s.button_padding.x, s.icon_width + s.icon_spacing);
        let choice = (theme::width(ui, RichText::new(by.text()).text_style(egui::TextStyle::Button)) + arrow + padding).max(s.combo_width + padding);
        if theme::width(ui, t!("Sort by")) + gap * 2.0 + choice + 40.0 > ui.available_size_before_wrap().x {
            ui.end_row();
        }
        let label = ui.label(t!("Sort by")).id;
        egui::ComboBox::from_id_salt("order").selected_text(by.text()).list(ui, |ui| {
            for b in order::By::ALL {
                ui.selectable_value(&mut by, b, b.text());
            }
        }).response.labelled_by(label);
        let back = before.back ^ ui.button(if before.back { "⏷" } else { "⏶" }).on_hover_text(t!("The other way round")).clicked();
        let new = order::Order::new(by, back && by == before.by());
        if (new.by(), new.back) != (before.by(), before.back) {
            self.settings.order = new;
            self.touched = None;
            self.shown.clear();
            self.save_settings(&ui.ctx().clone());
        }
    }

    /// The order the stations have now, for one that they are to be shown in.
    fn ordered(&self, by: &order::Order) -> Vec<usize> {
        by.of(&self.stations, |v| crate::customers::at(v).and_then(|c| self.name_of(c)).or_else(|| v.status.as_ref()?.player.as_ref().map(|p| p.name.clone())))
    }

    fn put_in_order(&mut self, ui: &egui::Ui) {
        let over = ui.input(|i| i.pointer.hover_pos().is_some_and(|p| ui.clip_rect().contains(p)) && (i.pointer.is_moving() || i.pointer.any_down() || i.raw_scroll_delta != egui::Vec2::ZERO));
        if over {
            self.touched = Some(Instant::now());
        }
        let now = self.ordered(&self.settings.order).into_iter().map(|i| self.stations[i].key).collect();
        self.shown = if self.touched.is_some_and(|t| t.elapsed() < order::STILL) { order::keep(&self.shown, now) } else { now };
    }

    fn choose(&mut self, ui: &egui::Ui, key: Public, toggle: bool) {
        let m = ui.input(|i| i.modifiers);
        let place = |k: Public| self.shown.iter().position(|v| *v == k);
        if let (true, Some(a), Some(b)) = (m.shift, self.last_chosen.and_then(place), place(key)) {
            self.chosen.extend(&self.shown[a.min(b)..=a.max(b)]);
        } else if toggle || m.command {
            if !self.chosen.remove(&key) {
                self.chosen.insert(key);
            }
        } else {
            self.chosen = [key].into();
        }
        self.last_chosen = Some(key);
        for k in &self.chosen {
            self.marked.remove(k);
        }
    }
}

/// The app and its window. A window that nobody can see isn't drawn, minimized or behind a dark screen, and the app goes on.
pub struct Window(Arc<Mutex<App>>);

/// Without a picture for this long, it goes on by itself.
const UNSEEN: Duration = Duration::from_secs(2);

impl Window {
    pub fn new(app: App, ctx: &egui::Context) -> Window {
        let web = app.web.clone();
        let app = Arc::new(Mutex::new(app));
        web.serve(Arc::downgrade(&app), ctx.clone());
        lock(&app).payments.start();
        let (weak, ctx) = (Arc::downgrade(&app), ctx.clone());
        std::thread::spawn(move || {
            while let Some(app) = weak.upgrade() {
                let mut a = lock(&app);
                if a.went_on.elapsed() > UNSEEN {
                    a.go_on(&ctx);
                }
                drop(a);
                drop(app);
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        Window(app)
    }
    pub fn app(&self) -> MutexGuard<'_, App> {
        lock(&self.0)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Drop for App {
    fn drop(&mut self) {
        self.keep_typed();
    }
}

impl eframe::App for Window {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        theme::letters(ctx, raw);
        mirror::input(ctx, raw);
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.app().show(ctx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_former_folder_is_taken_along() {
        use super::folder_in;
        let d = std::env::temp_dir().join(format!("pogue-manager-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (new, old) = (d.join("pogue-manager"), d.join("pogue-arcade"));
        std::fs::create_dir_all(&old).unwrap();
        // nothing in it that matters
        assert!(folder_in(&d) == new && old.exists());
        std::fs::write(old.join("owner.key"), "key").unwrap();
        assert!(folder_in(&d) == new && !old.exists());
        assert_eq!(std::fs::read_to_string(new.join("owner.key")).unwrap(), "key");
        // never over one that is there
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("owner.key"), "another").unwrap();
        assert!(folder_in(&d) == new && old.exists());
        assert_eq!(std::fs::read_to_string(new.join("owner.key")).unwrap(), "key");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_was_there_stays_when_it_cant_be_written() {
        let d = std::env::temp_dir().join(format!("pogue-manager-whole-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("settings.json");
        super::write_whole(&f, b"a longer one").unwrap();
        super::write_whole(&f, b"two").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"two");
        // it can't be written
        std::fs::create_dir(d.join("settings.new")).unwrap();
        assert!(super::write_whole(&f, b"three").is_err());
        assert_eq!(std::fs::read(&f).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn settings_that_cant_be_read_are_set_aside() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("pogue-manager-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("settings.json");
        // none yet, and one of an older version
        assert_eq!(super::read_settings(&f).minutes, 30);
        std::fs::write(&f, r#"{"minutes":45,"gone":1}"#).unwrap();
        assert!(super::read_settings(&f).minutes == 45 && !d.join("settings.damaged").exists());
        std::fs::write(&f, r#"{"minutes":4"#).unwrap();
        assert!(super::read_settings(&f).minutes == 30 && !f.exists());
        assert_eq!(std::fs::read(d.join("settings.damaged")).unwrap(), br#"{"minutes":4"#);
        // what is exported is the owner's alone
        super::write_private(&d.join("log.csv"), b"a").unwrap();
        assert_eq!(std::fs::metadata(d.join("log.csv")).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn names_and_times() {
        let mut v = ["PC 10", "pc 2", "Kiosk", "PC 1"];
        v.sort_by_key(|s| super::natural(s));
        assert_eq!(v, ["Kiosk", "PC 1", "pc 2", "PC 10"]);
        super::natural("99999999999999999999999999 ā9");
        assert_eq!((super::clock(3909), super::clock(59)), ("1:05:09".into(), "0:59".into()));
    }
}
