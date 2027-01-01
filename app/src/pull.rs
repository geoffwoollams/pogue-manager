//! What a station has comes here: into the Pogue of this computer, and to what the other stations are given. Only the owner's
//! click fetches anything. A station isn't trusted: what it gives is compared with the published lists, and the owner has to agree
//! to what can't be.
use crate::theme::Listed;
use crate::dialogs::{megabytes, para, After};
use crate::fonts::Weight;
use crate::games::{Origin, SPARE};
use crate::library::{self, Trouble};
use crate::own;
use crate::shared::{self, Item};
use crate::updates::{self, hex, lock, Found, From, SOURCES};
use crate::{theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::files::Put;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{Give, GiveKind, Why};
use pogue_arcade_protocol::owner::{Link, View};
use pogue_arcade_protocol::pull::{Doing, Fetches, Listing, Pulling};
use pogue_arcade_protocol::update::{free, newer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The published lists themselves, for a computer that is never on the internet.
const PUBLISHED: &str = include_str!("published.txt");
/// The longest list that is read.
const LONGEST: u64 = 32 << 20;
/// How a station calls a whole Windows with all that is in it, among what its games run on.
pub(crate) const WHOLE: &str = "system";
/// What is here is looked up again after this.
const AGAIN: Duration = Duration::from_secs(20);

/// The kinds in the order they are shown.
const KINDS: &[&str] = &["games", "pogue", "windows", "runner", "dosbox-x", "xbox360", "xbox", "psx", "ps2", "ps3", "gamecube", "psp", "dreamcast", "nds", "cartridge",
    "adventure", "flash", "linux", "android", "own", "knownapps", "font"];

fn title(kind: &str) -> &str {
    match kind {
        "games" => t!("Games"),
        "own" => t!("Console files"),
        "font" => t!("Chinese, Japanese and Korean text"),
        "knownapps" => t!("Known games: the list and the pictures"),
        "windows" => t!("What Windows games run on"),
        other => updates::title(other),
    }
}

/// The list of downloads that names it, as the stations call that; none for what has no list.
fn list_of(name: &str) -> Option<String> {
    let first = name.split('/').next().unwrap_or("");
    if matches!(first, "list" | "live" | "knownapps" | "pogue" | "wine-pogue") {
        return None;
    }
    if first == "art" {
        return Some("knownapps".into());
    }
    let file = SOURCES.iter().find(|s| s.0 == first).and_then(|s| if let From::List { file, .. } = s.1 { Some(file) } else { None });
    Some(format!("list/{}", file.unwrap_or("downloads.txt")))
}

fn kind(g: &Give) -> &'static str {
    let first = g.name.split('/').next().unwrap_or("");
    let of = match g.kind {
        GiveKind::Game => "games",
        GiveKind::Own => "own",
        _ => match first {
            "art" => "knownapps",
            "live" => "ps3",
            "list" => SOURCES.iter().find(|s| g.name != "list/downloads.txt" && matches!(s.1, From::List { file, .. } if g.name.strip_prefix("list/") == Some(file))).map_or("windows", |s| s.0),
            f => f,
        },
    };
    KINDS.iter().find(|k| **k == of).copied().unwrap_or("windows")
}

/// The part of an update that it is; none for one of the files for the stations.
fn part(name: &str) -> Option<&str> {
    let first = name.split('/').next().unwrap_or("");
    (SOURCES.iter().any(|s| s.0 == first) && name != "ps3/firmware" && first != "android").then_some(name)
}

/// What a file is called for the owner.
fn label(g: &Give) -> String {
    // not translated: names and versions
    if g.kind == GiveKind::Game {
        return if g.title.is_empty() { g.name.clone() } else { g.title.clone() };
    }
    let of = title(kind(g));
    if g.name.starts_with("list/") || !g.name.contains('/') && g.title.is_empty() {
        return format!("{of} {}", g.version).trim().into();
    }
    let name = if g.title.is_empty() { &g.name } else { &g.title };
    format!("{of}: {name} {}", g.version).trim().into()
}

/// A line of a list.
#[derive(Clone, Debug, PartialEq)]
struct Known {
    name: String,
    version: String,
    min: String,
    from: Vec<String>,
}

/// What published lists say, by the SHA-256.
#[derive(Default, Clone)]
struct Lists(HashMap<String, Vec<Known>>);
impl Lists {
    fn add(&mut self, sha: &str, k: Known) {
        let all = self.0.entry(sha.into()).or_default();
        match all.iter_mut().find(|o| o.name == k.name) {
            Some(o) if o.from.is_empty() => *o = k,
            Some(_) => {}
            None => all.push(k),
        }
    }
    fn get(&self, g: &Give) -> Option<&Known> {
        // a picture is only ever used by its checksum
        self.0.get(&g.sha256)?.iter().find(|k| k.name == g.name || k.name.starts_with("art/") && g.name.starts_with("art/"))
    }

    /// The lines of the list `name`, a file for the stations. Those that an update consists of are read as the updates do.
    fn read(&mut self, name: &str, text: &str) {
        if name == "knownapps" {
            let mut all = vec![];
            if let Ok(v) = serde_json::from_str(text) {
                shared::pictures(&v, &mut all);
            }
            for i in all {
                self.add(&i.sha256, Known { name: i.name, version: i.version, min: String::new(), from: i.from });
            }
            return;
        }
        let file = name.strip_prefix("list/").unwrap_or(name);
        let of: Vec<&str> = SOURCES.iter().filter(|s| matches!(s.1, From::List { file: f, .. } if f == file)).map(|s| s.0).collect();
        for g in &of {
            for f in updates::list(g, text) {
                self.add(&f.sha256, Known { name: f.part, version: f.version, min: f.min, from: f.from });
            }
        }
        let prefix = if file == "downloads.txt" { String::new() } else { of.first().map(|g| format!("{g}/")).unwrap_or_default() };
        for i in shared::read_list(text, &prefix, false, &HashMap::new()) {
            self.add(&i.sha256, Known { name: i.name, version: i.version, min: String::new(), from: i.from });
        }
    }
}

/// Where the files are that this app has.
#[derive(Clone)]
struct Places {
    /// What came and has no place yet.
    came: PathBuf,
    games: PathBuf,
    own: PathBuf,
    updates: Arc<updates::Inner>,
    shared: Arc<shared::Inner>,
}
impl Places {
    fn find(&self, sha: &str) -> Option<PathBuf> {
        if !updates::is_sum(sha) {
            return None;
        }
        [&self.came, &self.shared.dir, &self.updates.dir, &self.own].into_iter().map(|d| d.join(sha)).find(|f| f.is_file())
    }
    /// This very file is among what is handed out or was brought by the owner: that was looked at, or agreed to, before.
    /// Its version, where that is known.
    fn accepted(&self, g: &Give) -> Option<String> {
        if !updates::is_sum(&g.sha256) {
            return None;
        }
        match g.kind {
            GiveKind::Own => self.own.join(&g.sha256).is_file().then(String::new),
            GiveKind::File => part(&g.name).and_then(|p| self.updates.has(p)).filter(|f| f.sha256 == g.sha256).map(|f| f.version)
                .or_else(|| self.shared.names_here().get(&g.name).is_some_and(|s| *s == g.sha256).then(String::new)),
            _ => None,
        }
    }
    fn game(&self, id: &str) -> PathBuf {
        self.came.join(format!("{}.pogue", hex(&Sha256::digest(id))))
    }

    /// What the lists here say. Never what only a station said.
    fn lists(&self) -> Lists {
        let mut l = Lists::default();
        for line in PUBLISHED.lines().filter(|l| !l.starts_with('#')) {
            if let [name, version, sha] = line.split_whitespace().collect::<Vec<_>>()[..] {
                l.add(sha, Known { name: name.into(), version: version.into(), min: String::new(), from: vec![] });
            }
        }
        for f in self.updates.listed() {
            l.add(&f.sha256.clone(), Known { name: f.part, version: f.version, min: f.min, from: f.from });
        }
        for i in self.shared.listed() {
            l.add(&i.sha256.clone(), Known { name: i.name, version: i.version, min: String::new(), from: i.from });
        }
        // and what the lists that are here name in their turn
        let all: Vec<(String, String)> = l.0.iter().flat_map(|(s, k)| k.iter().map(move |k| (s.clone(), k.name.clone()))).filter(|(_, n)| n.starts_with("list/") || n == "knownapps").collect();
        for (sha, name) in all {
            if let Some(text) = self.find(&sha).and_then(|f| read(&f)) {
                l.read(&name, &text);
            }
        }
        l
    }
}

/// Why a file couldn't be read or written, for the owner.
pub(crate) fn unsaved(e: &std::io::Error) -> String {
    eprintln!("pogue-manager: {e}");
    if e.kind() == std::io::ErrorKind::StorageFull { t!("there isn't enough room on this computer's disk") } else { t!("this computer couldn't save it") }.into()
}

/// What the Pogue here says of a file or game it didn't take. Its own words are for the log.
fn refused(of: &str, how: &str, why: &str) -> String {
    eprintln!("pogue-manager: {of}: {}", pogue_arcade_protocol::clean(why, 300));
    match how {
        "noroom" => t!("there isn't enough room on this computer's disk"),
        "damaged" => t!("it arrived damaged"),
        _ => t!("Pogue on this computer can't use it"),
    }.into()
}

fn read(f: &Path) -> Option<String> {
    use std::io::Read;
    let mut s = String::new();
    std::fs::File::open(f).ok()?.take(LONGEST).read_to_string(&mut s).ok()?;
    Some(s)
}

/// Puts what comes aside, until all of it is here.
struct Taker(Places);
impl Fetches for Taker {
    fn here(&self, g: &Give) -> bool {
        self.0.find(&g.sha256).is_some()
    }
    fn take(&self, g: &Give, path: &Path) -> Put {
        let to = if g.kind == GiveKind::Game { self.0.game(&g.name) } else { self.0.came.join(&g.sha256) };
        match std::fs::create_dir_all(&self.0.came).and_then(|()| std::fs::rename(path, to)) {
            Ok(()) => Put::Done,
            Err(e) if e.kind() == std::io::ErrorKind::StorageFull => Put::NoRoom,
            Err(e) => Put::Failed(e.to_string()),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Kept {
    /// What the owner chose and has no place yet.
    picked: Vec<Give>,
    /// Of that, what the owner agreed to although it couldn't be compared, by the SHA-256.
    agreed: BTreeSet<String>,
    /// What the Pogue here is still to be given.
    put: Vec<Give>,
    /// What didn't work, and why.
    failed: Vec<(String, String)>,
}

/// What became of the files.
struct Sorted {
    own: Vec<own::Own>,
    games: Vec<(Give, PathBuf)>,
    put: Vec<Give>,
    failed: Vec<(String, String)>,
}

/// What the Pogue here made of them.
#[derive(Default)]
struct Given {
    /// Those that wait for something else there.
    later: Vec<Give>,
    failed: Vec<(String, String)>,
    /// The ids the games had, and what they are here.
    games: Vec<(String, Origin)>,
}

pub struct Pulls {
    file: PathBuf,
    dir: PathBuf,
    places: Places,
    kept: Kept,
    sorting: Option<Receiver<Sorted>>,
    giving: Option<Receiver<Given>>,
    far: Arc<Mutex<f32>>,
    stop: Arc<AtomicBool>,
    /// The state of the Pogue here with which it was last tried.
    tried: Option<u32>,
}

/// A second name for the file, or a copy where that isn't possible.
fn link(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        return Ok(());
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    if std::fs::hard_link(from, to).is_ok() {
        return Ok(());
    }
    let part = to.with_extension("part");
    std::fs::copy(from, &part).and_then(|_| std::fs::rename(&part, to)).inspect_err(|_| drop(std::fs::remove_file(&part)))
}

/// Gives each file its place among those that are handed out.
fn sort(p: &Places, picked: &[Give], agreed: &BTreeSet<String>) -> Sorted {
    let mut out = Sorted { own: vec![], games: vec![], put: vec![], failed: vec![] };
    let mut known = p.lists();
    // which version can use a file, a list that isn't known says too. That it is the right file it doesn't
    let mut said = Lists::default();
    for g in picked.iter().filter(|g| g.name.starts_with("list/") || g.name == "knownapps") {
        if let Some(text) = p.find(&g.sha256).and_then(|f| read(&f)) {
            if known.get(g).is_some() {
                known.read(&g.name, &text);
            }
            said.read(&g.name, &text);
        }
    }
    for g in picked {
        if g.kind == GiveKind::Game {
            let came = p.game(&g.name);
            if came.is_file() {
                let to = p.games.join(library::file_name(&g.name, &g.title));
                match std::fs::create_dir_all(&p.games).and_then(|()| std::fs::rename(&came, &to)) {
                    Ok(()) => out.games.push((g.clone(), to)),
                    Err(e) => out.failed.push((label(g), unsaved(&e))),
                }
            }
            continue;
        }
        let Some(file) = p.find(&g.sha256) else { continue };
        let is = known.get(g).cloned();
        // which version it is, the list knows better than the station
        let version = |v: &str| if v.is_empty() { g.version.clone() } else { v.to_string() };
        if let Some(v) = p.accepted(g) {
            out.put.push(Give { version: version(is.as_ref().map_or(v.as_str(), |k| k.version.as_str())), ..g.clone() });
            let _ = std::fs::remove_file(p.came.join(&g.sha256));
            continue;
        }
        if is.is_none() && !agreed.contains(&g.sha256) {
            out.failed.push((label(g), t!("it isn't the file that was published").into()));
            let _ = std::fs::remove_file(p.came.join(&g.sha256));
            continue;
        }
        let is = is.or_else(|| said.get(g).cloned().map(|k| Known { from: vec![], ..k })).unwrap_or(Known { name: g.name.clone(), version: g.version.clone(), min: String::new(), from: vec![] });
        let mut r = Ok(());
        if g.kind == GiveKind::Own {
            if let Some((console, name)) = g.name.split_once('/').filter(|(c, _)| updates::consoles().any(|x| x == *c)) {
                r = link(&file, &p.own.join(&g.sha256));
                out.own.push(own::Own { sha256: g.sha256.clone(), size: g.size, console: console.into(), name: own::plain(name) });
            }
        } else {
            if let Some(part) = part(&g.name) {
                r = link(&file, &p.updates.dir.join(&g.sha256));
                if r.is_ok() {
                    let version = if is.version.is_empty() { g.sha256[..12].to_string() } else { is.version.clone() };
                    p.updates.adopt(Found { part: part.into(), version, sha256: g.sha256.clone(), min: is.min.clone(), from: is.from.clone() });
                }
            }
            if r.is_ok() && shared::group(&g.name).is_some() {
                r = link(&file, &p.shared.dir.join(&g.sha256));
                if r.is_ok() {
                    let version = if is.version.is_empty() { "1".into() } else { is.version.clone() };
                    p.shared.adopt(Item { name: is.name.clone(), version, sha256: g.sha256.clone(), size: g.size, from: is.from.clone() });
                }
            }
        }
        match r {
            Ok(()) => out.put.push(Give { version: version(&is.version), ..g.clone() }),
            Err(e) => out.failed.push((label(g), unsaved(&e))),
        }
        // (it is in its place, or nowhere)
        if out.put.last().is_some_and(|l| l.sha256 == g.sha256) && [&p.own, &p.updates.dir, &p.shared.dir].iter().any(|d| d.join(&g.sha256).is_file()) {
            let _ = std::fs::remove_file(p.came.join(&g.sha256));
        }
    }
    p.shared.save_adopted();
    out
}

/// Has the Pogue here put them in place. What is there already stays as it is.
fn give(pogue: &Path, dir: &Path, p: &Places, all: &[Give], games: &HashMap<String, PathBuf>, far: &Mutex<f32>, stop: &AtomicBool, wake: &dyn Fn()) -> Given {
    let mut out = Given::default();
    let _ = std::fs::remove_dir_all(dir);
    let (packed, files): (Vec<&Give>, Vec<&Give>) = all.iter().partition(|g| g.kind == GiveKind::Game);
    let steps = packed.len() as f32 + 1.0;
    let mut list = vec![];
    let mut left: BTreeMap<&str, &Give> = BTreeMap::new();
    for g in files {
        let Some(f) = p.find(&g.sha256) else { continue };
        match link(&f, &dir.join(&g.sha256)) {
            Ok(()) => {
                list.push(serde_json::json!({ "sha256": g.sha256, "size": g.size, "name": g.name, "version": g.version, "own": g.kind == GiveKind::Own }));
                left.insert(&g.sha256, g);
            }
            Err(e) => out.failed.push((label(g), unsaved(&e))),
        }
    }
    let text = |t: Trouble| if let Trouble::Other(e) = t { e } else { t.text() };
    if !list.is_empty() {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Said {
            sha256: String,
            how: String,
            why: String,
        }
        let r = std::fs::write(dir.join("files.json"), serde_json::to_vec(&list).unwrap_or_default()).map_err(|e| unsaved(&e));
        let r = r.and_then(|()| library::run(pogue, &["--take-files".as_ref(), dir.as_os_str()], stop, &mut |l| {
            if let Some(f) = l.strip_prefix("progress ").and_then(|f| f.trim().parse::<f32>().ok()) {
                *lock(far) = f.clamp(0.0, 1.0) / steps;
                wake();
            } else if let Some(s) = l.starts_with('{').then(|| serde_json::from_str::<Said>(l).ok()).flatten() {
                let Some(g) = left.remove(s.sha256.as_str()) else { return };
                match s.how.as_str() {
                    "done" | "here" => {}
                    "later" => out.later.push(g.clone()),
                    how => out.failed.push((label(g), refused(&g.name, how, &s.why))),
                }
            }
        }).map_err(text));
        // what it didn't come to is tried again
        out.later.extend(left.into_values().cloned());
        if let Err(e) = r {
            if !e.is_empty() {
                eprintln!("pogue-manager: Pogue on this computer: {e}");
                out.failed.push(("Pogue".into(), t!("it stopped before everything was in place").into()));
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
    let mut here = None;
    for (n, g) in packed.iter().enumerate() {
        *lock(far) = (n as f32 + 1.0) / steps;
        wake();
        let Some(file) = games.get(&g.name).filter(|f| f.is_file()) else { continue };
        if stop.load(Ordering::SeqCst) {
            out.later.push((*g).clone());
            continue;
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Said {
            how: String,
            ids: Vec<String>,
            why: String,
        }
        let mut said = Said::default();
        let r = library::run(pogue, &["--take-game".as_ref(), file.as_os_str()], stop, &mut |l| {
            if let Some(s) = l.starts_with('{').then(|| serde_json::from_str(l).ok()).flatten() {
                said = s;
            }
        });
        match (r, said.how.as_str()) {
            (_, "done") => {
                here.get_or_insert_with(Vec::new).extend(said.ids.first().map(|i| (g.name.clone(), i.clone())));
            }
            (_, "later") => out.later.push((*g).clone()),
            (Err(e), "") => out.failed.push((label(g), refused(&g.name, "", &text(e)))),
            (_, how) => out.failed.push((label(g), refused(&g.name, how, &said.why))),
        }
    }
    // what they are there from now on, so that they don't count as changed
    if let Some(ids) = here {
        let list = library::list(pogue, stop).unwrap_or_default();
        out.games = ids.into_iter().filter_map(|(was, is)| Some((was, list.iter().find(|i| i.id == is)?.origin()))).collect();
    }
    out
}

impl Pulls {
    pub(crate) fn open(dir: PathBuf, games: PathBuf, own: PathBuf, updates: Arc<updates::Inner>, shared: Arc<shared::Inner>, console: &pogue_arcade_protocol::owner::Console) -> Pulls {
        let places = Places { came: dir.join("came"), games, own, updates, shared };
        if let Err(e) = console.takes(&dir.join("coming"), Arc::new(Taker(places.clone()))) {
            eprintln!("pogue-manager: what stations have can't be fetched: {e}");
        }
        let file = dir.join("pulled.json");
        let kept = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Pulls { file, dir, places, kept, sorting: None, giving: None, far: Default::default(), stop: Default::default(), tried: None }
    }

    fn save(&self) {
        if let Err(e) = serde_json::to_vec(&self.kept).map_err(std::io::Error::from).and_then(|b| crate::write_whole(&self.file, &b)) {
            eprintln!("pogue-manager: {}: {e}", self.file.display());
        }
    }
}
impl Drop for Pulls {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// How something of a station's stands to what is here.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Is {
    Here,
    New,
    /// It can't be given.
    Not,
}

struct Row {
    give: Give,
    kind: &'static str,
    is: Is,
    /// It could be compared, or will be once its list is here.
    known: bool,
}

#[derive(Default)]
pub struct Open {
    key: Option<Public>,
    rows: Vec<Row>,
    looked: Option<(usize, Instant)>,
    looking: Option<Receiver<(Vec<Row>, HashSet<String>)>>,
    /// Of the files that are here, those that lie where the Pogue here can be given them: looked up with the rows.
    found: HashSet<String>,
    /// The kinds, and the games by their ids, that aren't wanted.
    off: HashSet<&'static str>,
    games_off: HashSet<String>,
    /// The whole installations that were left out by themselves, once.
    left_out: HashSet<String>,
    agreed: bool,
}

fn whole(g: &Give) -> bool {
    g.kind == GiveKind::Game && g.runs_on == WHOLE
}

impl Open {
    /// A whole Windows only comes when the owner ticks it: more is in it than a game.
    fn settle(&mut self) {
        let new: HashSet<&str> = self.rows.iter().filter(|r| r.is == Is::New).map(|r| r.give.name.as_str()).collect();
        self.games_off.retain(|n| new.contains(n.as_str()));
        for r in self.rows.iter().filter(|r| r.is == Is::New && whole(&r.give)) {
            if self.left_out.insert(r.give.name.clone()) {
                self.games_off.insert(r.give.name.clone());
            }
        }
    }
}

fn rows(p: &Places, list: &[Give], has: &HashSet<String>) -> Vec<Row> {
    let others = p.shared.names_here();
    let lists = p.lists();
    let known: HashSet<&str> = list.iter().filter(|g| (g.name.starts_with("list/") || g.name == "knownapps") && lists.get(g).is_some()).map(|g| g.name.as_str()).collect();
    list.iter().filter(|g| g.kind != GiveKind::Unknown).map(|g| {
        let version = lists.get(g).map(|k| k.version.as_str()).filter(|v| !v.is_empty()).unwrap_or(&g.version);
        let other = || match part(&g.name) {
            Some(part) => p.updates.has(part).is_some_and(|f| f.sha256 != g.sha256 && !newer(version, &f.version)),
            None => others.get(&g.name).is_some_and(|s| *s != g.sha256),
        };
        let listed = || list_of(&g.name).is_some_and(|l| known.contains(l.as_str()));
        let sure = g.kind == GiveKind::File && (lists.get(g).is_some() || listed());
        let is = match g.kind {
            GiveKind::Game if has.contains(&g.name) => Is::Here,
            GiveKind::Game => if g.size > 0 { Is::New } else { Is::Not },
            _ if g.sha256.is_empty() => Is::Not,
            // (what an earlier pull left lying, nobody has agreed to yet)
            _ if p.accepted(g).is_some() || sure && p.find(&g.sha256).is_some() || g.kind == GiveKind::File && other() => Is::Here,
            _ => Is::New,
        };
        Row { kind: kind(g), is, known: sure, give: g.clone() }
    }).collect()
}

impl App {
    /// The pull that is on, if there is one.
    pub(crate) fn pulls_now(&self) -> Option<Pulling> {
        self.console.pulling().filter(|p| p.doing != Doing::Done)
    }

    /// Gives what came its place, and then to the Pogue here.
    pub(crate) fn go_on_with_pulls(&mut self, ctx: &egui::Context) {
        if let Some(r) = self.pulls.sorting.as_ref().map(|r| r.try_recv()).filter(|r| !matches!(r, Err(TryRecvError::Empty))) {
            self.pulls.sorting = None;
            if let Ok(s) = r {
                self.own.add(s.own);
                for (g, file) in s.games {
                    self.games.add_own(file, Origin { id: g.name.clone(), size: g.size, changed: serde_json::Value::Null }, ctx);
                    self.pulls.kept.put.push(g);
                }
                self.pulls.kept.put.extend(s.put);
                self.pulls.kept.failed.extend(s.failed);
            }
            (self.pulls.kept.picked, self.pulls.kept.agreed) = Default::default();
            self.pulls.tried = None;
            self.pulls.save();
        }
        if let Some(r) = self.pulls.giving.as_ref().map(|r| r.try_recv()).filter(|r| !matches!(r, Err(TryRecvError::Empty))) {
            self.pulls.giving = None;
            if let Ok(g) = r {
                self.pulls.kept.put = g.later;
                self.pulls.kept.failed.extend(g.failed);
                for (was, is) in g.games {
                    self.games.is_now(&was, is);
                }
                self.library.forget();
                self.pulls.save();
            }
        }
        if self.pulls.sorting.is_some() || self.pulls.giving.is_some() {
            return;
        }
        if !self.pulls.kept.picked.is_empty() {
            // stopped, or done
            if self.pulls_now().is_none() {
                let (p, picked, agreed, ctx) = (self.pulls.places.clone(), self.pulls.kept.picked.clone(), self.pulls.kept.agreed.clone(), ctx.clone());
                self.pulls.sorting = Some(crate::later(move || {
                    let r = sort(&p, &picked, &agreed);
                    ctx.request_repaint();
                    r
                }));
            }
            return;
        }
        // the games are in the list first, where their files are found
        if self.pulls.kept.put.is_empty() || self.games.adding() > 0 {
            return;
        }
        if self.here.state().is_none() {
            self.here.look(ctx);
        }
        if self.here.takes() && self.pulls.tried != Some(self.here.rev) {
            self.pulls.tried = Some(self.here.rev);
            let games = self.games.have().iter().filter_map(|h| Some((h.origin.as_ref()?.id.clone(), h.file.clone()))).collect();
            let (pogue, dir, p, all) = (self.library.pogue(), self.pulls.dir.join("put"), self.pulls.places.clone(), self.pulls.kept.put.clone());
            let (far, stop, ctx) = (self.pulls.far.clone(), self.pulls.stop.clone(), ctx.clone());
            *lock(&far) = 0.0;
            self.pulls.giving = Some(crate::later(move || {
                let r = give(&pogue, &dir, &p, &all, &games, &far, &stop, &|| ctx.request_repaint());
                ctx.request_repaint();
                r
            }));
        }
    }

    pub(crate) fn pull_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        let ctx = ui.ctx().clone();
        ui.label(RichText::new(t!("Take from a station")).title().size(theme::HEADING));
        para(ui, RichText::new(t!("Games and what they run on, for Pogue on this computer and for the other stations. No internet is needed. Names, play time and saves are left out, except saves that a game keeps in its own folder, as many DOS and Windows 3.x games do.")).color(theme::dim(ui)));
        ui.add_space(6.0);
        if self.here.state().is_none() {
            self.here.look(&ctx);
        }
        let pulling = self.console.pulling();
        if let Some(p) = &pulling {
            self.pull_going(ui, p);
        } else if self.pulls.sorting.is_none() && self.pulls.giving.is_none() {
            self.pull_choice(ui, open);
        } else {
            self.put_line(ui);
        }
        let mut out = After::Stay;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(t!("Close")).clicked() {
                out = After::Close;
            }
            if ui.button(t!("Back to the games")).clicked() {
                self.next = Some(crate::dialogs::Dialog::Games(Default::default()));
                out = After::Close;
            }
        });
        if let (After::Close, Some(k)) = (&out, open.key) {
            self.console.forget_gives(&k);
        }
        out
    }

    /// How far a pull is, and what became of it.
    fn pull_going(&mut self, ui: &mut Ui, p: &Pulling) {
        let done = p.doing == Doing::Done;
        ui.label(RichText::new(&p.name).bold());
        if !done {
            ui.horizontal(|ui| {
                ui.add(theme::counted(if p.size > 0 { p.have as f32 / p.size as f32 } else { 0.0 }).desired_width(300.0).text(megabytes(p.have)));
                ui.label(RichText::new(t!("{done} of {all}", done = p.done, all = p.of)).color(theme::dim(ui)));
                if ui.button(t!("Stop")).on_hover_text(t!("What is here by then stays.")).clicked() {
                    self.console.stop_pull();
                }
            });
            let title = p.what.as_ref().map(label).unwrap_or_default();
            let text = match p.doing {
                Doing::Away => t!("The station can't be reached. It goes on by itself once it can.").to_string(),
                Doing::Quiet => t!("It goes on once nobody plays there.").into(),
                Doing::Packing(percent) => t!("{title} is being packed there: {percent} %", title, percent),
                _ => title,
            };
            ui.add(egui::Label::new(text).truncate());
            para(ui, RichText::new(t!("You can close this window meanwhile.")).size(theme::NOTE).color(theme::dim(ui)));
            return;
        }
        self.put_line(ui);
        if self.pulls.sorting.is_some() || self.pulls.giving.is_some() || !self.pulls.kept.picked.is_empty() {
            return;
        }
        let why = |w: &Why| match w {
            Why::NoRoom => t!("there isn't enough room on its disk"),
            Why::Gone => t!("the station doesn't have it any more"),
            Why::WrongFile => t!("it arrived damaged"),
            Why::TooLarge => t!("it is much larger than the station said"),
            _ => t!("the station couldn't give it"),
        };
        let mut failed: Vec<String> = p.failed.iter().map(|(g, w)| format!("{}: {}", label(g), why(w))).collect();
        failed.extend(self.pulls.kept.failed.iter().map(|(t, e)| format!("{t}: {e}"))); // not translated: a name and a reason
        if failed.is_empty() {
            ui.label(t!("Everything you chose is here."));
        } else {
            ui.label(RichText::new(tn!(failed.len(), "{n} thing couldn't be taken", "{n} things couldn't be taken")).color(theme::warn(ui)));
            egui::ScrollArea::vertical().id_salt("not taken").max_height(120.0).auto_shrink([false, true]).show(ui, |ui| {
                for f in failed.iter().take(200) {
                    para(ui, RichText::new(f).size(theme::NOTE));
                }
            });
        }
        let old = self.here.state() == Some(&Err(Trouble::TooOld));
        if self.here.takes() {
            if !self.pulls.kept.put.is_empty() {
                para(ui, tn!(self.pulls.kept.put.len(), "{n} thing isn't in Pogue on this computer yet, because something else is missing there or a game is running.", "{n} things aren't in Pogue on this computer yet, because something else is missing there or a game is running."));
                if ui.button(t!("Try again")).clicked() {
                    self.pulls.tried = None;
                }
            }
        } else if !self.pulls.kept.put.is_empty() {
            para(ui, t!("It goes into Pogue on this computer as soon as that is ready."));
        }
        self.pogue_here(ui, old, false);
        para(ui, RichText::new(t!("To give it to the stations: games under Games, new versions under Updates, and the rest under Updates, Files for the stations.")).color(theme::dim(ui)));
        ui.add_space(4.0);
        if ui.horizontal(|ui| theme::colored(ui, true, theme::PLAY, RichText::new(t!("Take more")).bold(), egui::vec2(140.0, theme::HIGH))).inner.clicked() {
            self.console.stop_pull();
            self.pulls.kept.failed.clear();
            self.pulls.save();
        }
    }

    fn put_line(&self, ui: &mut Ui) {
        if self.pulls.giving.is_some() {
            ui.horizontal(|ui| {
                ui.add(theme::counted(*lock(&self.pulls.far)).desired_width(300.0).show_percentage());
                ui.label(t!("Going into Pogue on this computer…"));
            });
        } else if self.pulls.sorting.is_some() || !self.pulls.kept.picked.is_empty() {
            ui.horizontal(|ui| {
                crate::shade::turning(ui);
                ui.label(t!("Checking what came…"));
            });
        }
    }

    fn pull_choice(&mut self, ui: &mut Ui, open: &mut Open) {
        // (taken out for as long as they are shown, rather than copied)
        let views = std::mem::take(&mut self.stations);
        self.pull_choice_of(ui, open, &views);
        self.stations = views;
    }

    fn pull_choice_of(&mut self, ui: &mut Ui, open: &mut Open, views: &[View]) {
        let ctx = ui.ctx().clone();
        if views.is_empty() {
            para(ui, t!("Add a station first: one that has the games and what they run on."));
            return;
        }
        if !views.iter().any(|v| Some(v.key) == open.key) {
            // the first that can
            open.key = views.iter().find(|v| v.link == Link::Connected && v.gives()).or(views.first()).map(|v| v.key);
        }
        let Some(v) = views.iter().find(|v| Some(v.key) == open.key).cloned() else { return };
        ui.horizontal(|ui| {
            let l = ui.label(t!("Station"));
            egui::ComboBox::from_id_salt("from").width(240.0).selected_text(&v.name).list(ui, |ui| {
                for o in views {
                    if ui.selectable_label(o.key == v.key, &o.name).clicked() && o.key != v.key {
                        self.console.forget_gives(&v.key);
                        *open = Open { key: Some(o.key), ..Open::default() };
                    }
                }
            }).response.labelled_by(l.id);
            if v.gives() && ui.button(t!("Look again")).clicked() {
                self.console.ask_gives(&v.key);
            }
        });
        if open.key != Some(v.key) {
            return;
        }
        ui.add_space(4.0);
        let list = match self.console.given_by(&v.key) {
            _ if v.link != Link::Connected => {
                para(ui, t!("The station can't be reached."));
                return;
            }
            _ if !v.gives() => {
                para(ui, RichText::new(t!("Update Pogue there first")).color(theme::warn(ui)));
                return;
            }
            None => {
                self.console.ask_gives(&v.key);
                return;
            }
            Some(Listing::There(l)) => l,
            Some(Listing::Quiet) => {
                para(ui, t!("Somebody plays there. It can be asked once the station is free."));
                return;
            }
            Some(Listing::Away) => {
                para(ui, t!("The station can't be reached."));
                return;
            }
            Some(Listing::Asking) => {
                ui.horizontal(|ui| {
                    crate::shade::turning(ui);
                    ui.label(t!("Asking the station what it has…"));
                });
                return;
            }
        };
        let at = Arc::as_ptr(&list) as usize;
        if open.looked.is_none_or(|l| l.0 != at || l.1.elapsed() > AGAIN) {
            // another list has nothing of the one before
            if open.looked.is_some_and(|l| l.0 != at) {
                open.rows.clear();
            }
            open.looked = Some((at, Instant::now()));
            let has: HashSet<String> = self.games.have().iter().filter_map(|h| Some(h.origin.as_ref()?.id.clone())).collect();
            let (p, list, ctx) = (self.pulls.places.clone(), list.clone(), ctx.clone());
            open.looking = Some(crate::later(move || {
                let r = rows(&p, &list, &has);
                let found = r.iter().filter(|r| r.is == Is::Here && !r.give.sha256.is_empty() && p.find(&r.give.sha256).is_some()).map(|r| r.give.sha256.clone()).collect();
                ctx.request_repaint();
                (r, found)
            }));
        }
        match open.looking.as_ref().map(|l| l.try_recv()) {
            Some(Ok((rows, found))) => {
                (open.rows, open.found, open.looking) = (rows, found, None);
                open.settle();
            }
            // it ended without an answer: the next look may have one
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => open.looking = None,
            _ => {}
        }
        if open.rows.is_empty() && open.looking.is_some() {
            crate::shade::turning(ui);
            return;
        }
        if open.rows.is_empty() {
            para(ui, t!("The station has nothing to give."));
            return;
        }
        let there: Vec<&'static str> = KINDS.iter().copied().filter(|k| open.rows.iter().any(|r| r.kind == *k)).collect();
        let mut all = open.off.is_empty() && open.games_off.is_empty();
        if theme::check(ui, &mut all, t!("Everything")).changed() {
            (open.off, open.games_off) = if all { Default::default() } else { (there.iter().copied().collect(), HashSet::new()) };
        }
        let height = (ctx.screen_rect().height() - 520.0).max(140.0);
        egui::ScrollArea::vertical().id_salt("kinds").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().interact_size.y = theme::ROW;
            for k in &there {
                let of: Vec<&Row> = open.rows.iter().filter(|r| r.kind == *k).collect();
                let count = |is: Is| of.iter().filter(|r| r.is == is).count();
                let size: u64 = of.iter().filter(|r| r.is == Is::New).map(|r| r.give.size).sum();
                let (here, not) = (count(Is::Here), count(Is::Not));
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    ui.allocate_ui_with_layout(egui::vec2(290.0, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_width(290.0);
                        let mut on = !open.off.contains(k);
                        if ui.add_enabled_ui(not < of.len(), |ui| theme::check(ui, &mut on, title(k))).inner.changed() {
                            if on { open.off.remove(k); } else { open.off.insert(k); }
                        }
                    });
                    crate::station::cell(ui, 80.0, RichText::new(if size > 0 { megabytes(size) } else { String::new() }).color(theme::dim(ui)));
                    let mut says = vec![];
                    if here == of.len() {
                        says.push(t!("Here").to_string());
                    } else if here > 0 {
                        says.push(t!("{here} of {files} are here", here, files = of.len()));
                    }
                    if not > 0 {
                        says.push(tn!(not, "{n} can't be given", "{n} can't be given"));
                    }
                    let r = ui.label(RichText::new(says.join(", ")).color(theme::dim(ui)));
                    if not > 0 {
                        let names: Vec<String> = of.iter().filter(|r| r.is == Is::Not).take(30).map(|r| label(&r.give)).collect();
                        r.on_hover_text(format!("{}\n{}", t!("Pogue there has these only unpacked, or a game can't be packed. What it downloads from now on it can give."), names.join("\n")));
                    }
                });
                if *k == "games" && !open.off.contains(k) {
                    for r in of.iter().filter(|r| r.is == Is::New) {
                        ui.horizontal(|ui| {
                            ui.add_space(42.0);
                            ui.allocate_ui_with_layout(egui::vec2(266.0, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.set_min_width(266.0);
                                ui.set_max_width(266.0);
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                let mut on = !open.games_off.contains(&r.give.name);
                                if theme::check(ui, &mut on, &r.give.title).changed() {
                                    if on { open.games_off.remove(&r.give.name); } else { open.games_off.insert(r.give.name.clone()); }
                                }
                            });
                            crate::station::cell(ui, 80.0, RichText::new(megabytes(r.give.size)).color(theme::dim(ui)));
                            ui.label(RichText::new(crate::station::kind(&r.give.runs_on)).color(theme::dim(ui)));
                        });
                    }
                }
            }
        });
        // (a file that is here goes along: the Pogue here may lack it all the same)
        let wanted: Vec<&Row> = open.rows.iter().filter(|r| !open.off.contains(r.kind) && !(r.kind == "games" && open.games_off.contains(&r.give.name))).filter(|r| r.is == Is::New || r.is == Is::Here && open.found.contains(&r.give.sha256)).collect();
        if wanted.iter().any(|r| r.is == Is::New && whole(&r.give)) {
            para(ui, RichText::new(t!("A whole Windows installation is taken as it is, with everything saved in it and its product key.")).color(theme::warn(ui)));
        }
        let unknown: Vec<&Row> = wanted.iter().copied().filter(|r| r.is == Is::New && !r.known).collect();
        ui.add_space(4.0);
        if !unknown.is_empty() {
            let (games, files): (Vec<&Row>, Vec<&Row>) = unknown.iter().copied().partition(|r| r.kind == "games");
            let mut says = vec![];
            if !files.is_empty() {
                says.push(tn!(files.len(), "{n} file couldn't be compared with the published lists.", "{n} files couldn't be compared with the published lists."));
            }
            if !games.is_empty() {
                says.push(t!("Games are in no list, so they can't be compared.").to_string());
            }
            says.push(t!("If somebody has tampered with this station, that could get onto this computer and the other stations.").to_string());
            let names: Vec<String> = files.iter().take(40).map(|r| label(&r.give)).collect();
            let r = ui.add(egui::Label::new(RichText::new(says.join(" ")).color(theme::warn(ui))).wrap());
            if !names.is_empty() {
                r.on_hover_text(names.join("\n"));
            }
            theme::check(ui, &mut open.agreed, t!("Take these too: I trust this station"));
        }
        let picked: Vec<&Row> = wanted.iter().copied().filter(|r| r.known || r.is == Is::Here || open.agreed).collect();
        let new = || picked.iter().filter(|r| r.is == Is::New);
        let size: u64 = new().map(|r| r.give.size).sum();
        // once as it came, and once in Pogue here
        let takes = size.saturating_mul(2);
        let room = free(self.pulls.dir.ancestors().find(|d| d.is_dir()).unwrap_or(Path::new("/"))).saturating_sub(SPARE);
        if size > 0 {
            let text = t!("They take up to {size} on this computer. {room} are free.", size = megabytes(takes), room = megabytes(room));
            ui.label(RichText::new(text).color(if takes > room { theme::warn(ui) } else { theme::dim(ui) }));
        }
        if self.here.state() == Some(&Err(Trouble::Station)) || matches!(self.here.state(), Some(Ok(s)) if s.station) {
            para(ui, RichText::new(Trouble::Station.text()).color(theme::warn(ui)));
        }
        let label = if size > 0 { t!("Take {size}", size = megabytes(size)) } else { t!("Take them").to_string() };
        if ui.horizontal(|ui| theme::colored(ui, !picked.is_empty() && takes <= room, theme::PLAY, RichText::new(label).bold(), egui::vec2(180.0, theme::HIGH))).inner.clicked() {
            let gives: Vec<Give> = picked.iter().map(|r| r.give.clone()).collect();
            // noted first, so that nothing that comes has no owner
            self.pulls.kept.agreed = if open.agreed { picked.iter().filter(|r| !r.known).map(|r| r.give.sha256.clone()).collect() } else { BTreeSet::new() };
            self.pulls.kept.picked = gives.clone();
            self.pulls.kept.failed.clear();
            self.pulls.save();
            if !self.console.pull(&v.key, gives) {
                (self.pulls.kept.picked, self.pulls.kept.agreed) = Default::default();
                self.pulls.save();
            }
            open.looked = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(b: &[u8]) -> String {
        hex(&Sha256::digest(b))
    }
    fn file(p: &Places, kind: GiveKind, name: &str, version: &str, data: &[u8]) -> Give {
        std::fs::create_dir_all(&p.came).unwrap();
        std::fs::write(p.came.join(sum(data)), data).unwrap();
        Give { kind, name: name.into(), version: version.into(), size: data.len() as u64, sha256: sum(data), ..Give::default() }
    }
    fn places(name: &str) -> (PathBuf, Places, updates::Updates, shared::Shared) {
        let d = std::env::temp_dir().join(format!("pogue-manager-pull-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let none = || Some(d.join("no internet").to_string_lossy().to_string());
        let u = updates::Updates::open(&d.join("updates"), none(), || {});
        let s = shared::Shared::open(&d.join("files"), none(), vec![], || {});
        let p = Places { came: d.join("came"), games: d.join("games"), own: d.join("files/own"), updates: u.inner(), shared: s.inner() };
        (d, p, u, s)
    }

    /// A list that is known vouches for what it names, by name and checksum; a station's word doesn't.
    #[test]
    fn only_the_published_or_what_was_agreed_to() {
        let (d, p, _u, _s) = places("known");
        let good = file(&p, GiveKind::File, "ps3/runtime", "v2", b"the runner");
        let swapped = Give { name: "psx/runtime".into(), ..good.clone() };
        let bad = file(&p, GiveKind::File, "ps3/patches", "v2", b"not what was published");
        let list = format!("runtime v2 {} 0.9.0 https://example.org/a\npatches v2 {} 0 https://example.org/b\n", good.sha256, "a".repeat(64));
        let l = file(&p, GiveKind::File, "list/downloads_ps3.txt", "", list.as_bytes());
        // the station's list isn't a known one: nothing is
        let all = [l.clone(), good.clone(), bad.clone(), swapped.clone()];
        assert!(rows(&p, &all, &HashSet::new()).iter().all(|r| !r.known));
        let s = sort(&p, &all[..1], &BTreeSet::new());
        assert_eq!((s.put.len(), s.failed.len(), p.find(&l.sha256)), (0, 1, None));
        // one that this desk has from the internet
        let l = file(&p, GiveKind::File, "list/downloads_ps3.txt", "", list.as_bytes());
        std::fs::create_dir_all(&p.shared.dir).unwrap();
        std::fs::copy(p.came.join(&l.sha256), p.shared.dir.join(&l.sha256)).unwrap();
        p.shared.adopt(Item { name: l.name.clone(), version: "1".into(), sha256: l.sha256.clone(), size: l.size, from: vec!["https://example.org/list".into()] });
        assert!(p.lists().get(&good).is_none(), "one that a station gave is no proof");
        p.shared.published(&l.sha256);
        let k = p.lists();
        assert_eq!(k.get(&good).map(|k| (k.version.as_str(), k.min.as_str())), Some(("v2", "0.9.0")));
        assert!(k.get(&swapped).is_none() && k.get(&bad).is_none());
        let s = sort(&p, &[good.clone(), bad.clone()], &BTreeSet::new());
        assert_eq!((s.put.len(), s.failed.len()), (1, 1));
        assert!(p.updates.has("ps3/runtime").is_some() && p.updates.has("ps3/patches").is_none() && p.find(&bad.sha256).is_none());
        // what the owner agreed to
        let bad = file(&p, GiveKind::File, "ps3/patches", "v2", b"not what was published");
        let s = sort(&p, std::slice::from_ref(&bad), &[bad.sha256.clone()].into());
        assert_eq!((s.put.len(), p.updates.has("ps3/patches").map(|f| f.from)), (1, Some(vec![])));
        // an older one doesn't take the place of what is here
        let old = Give { version: "v1".into(), sha256: "b".repeat(64), size: 5, ..good.clone() };
        let new = Give { version: "v3".into(), sha256: "c".repeat(64), size: 5, ..good };
        assert_eq!(rows(&p, &[old, new], &HashSet::new()).iter().map(|r| r.is).collect::<Vec<_>>(), [Is::Here, Is::New]);
        let _ = std::fs::remove_dir_all(d);
    }

    /// Without internet nothing changes: what came is still handed out, and is still only a station's word.
    #[test]
    fn a_look_without_internet() {
        let (d, p, _u, _s) = places("offline");
        let font = file(&p, GiveKind::File, "framework/Made.Up/x64", "1", b"made up");
        let runner = file(&p, GiveKind::File, "ps3/runtime", "v2", b"made up too");
        assert_eq!(sort(&p, &[font.clone(), runner.clone()], &[font.sha256.clone(), runner.sha256.clone()].into()).put.len(), 2);
        for _ in 0..2 {
            assert!(p.updates.has("ps3/runtime").is_some() && p.updates.listed().is_empty());
            assert!(p.shared.names_here().values().any(|s| *s == font.sha256));
            assert!(p.shared.hands_out() && p.shared.listed().iter().all(|i| i.sha256 != font.sha256));
            assert!(rows(&p, &[font.clone(), runner.clone()], &HashSet::new()).iter().all(|r| !r.known));
            p.updates.look_all(&["ps3".to_string()].into());
            p.shared.look(&["ps3".to_string()].into());
        }
        let _ = std::fs::remove_dir_all(d);
    }

    /// What is here already goes along to the Pogue here without a question, by its very checksum and place; what only lies there from
    /// an earlier pull doesn't.
    #[test]
    fn what_is_here_already() {
        let (d, p, _u, _s) = places("here");
        let own = file(&p, GiveKind::Own, "ps2/one", "", b"brought by the owner");
        std::fs::create_dir_all(&p.own).unwrap();
        std::fs::rename(p.came.join(&own.sha256), p.own.join(&own.sha256)).unwrap();
        let font = file(&p, GiveKind::File, "framework/Made.Up/x64", "1", b"made up");
        let runner = file(&p, GiveKind::File, "ps3/runtime", "v2", b"made up too");
        assert_eq!(sort(&p, &[font.clone(), runner.clone()], &[font.sha256.clone(), runner.sha256.clone()].into()).put.len(), 2);
        let all = [own.clone(), font.clone(), runner.clone()];
        assert_eq!(rows(&p, &all, &HashSet::new()).iter().map(|r| r.is).collect::<Vec<_>>(), [Is::Here; 3]);
        // the station says another version
        let said = [own.clone(), font.clone(), Give { version: "v9".into(), ..runner.clone() }];
        let s = sort(&p, &said, &BTreeSet::new());
        assert_eq!((s.failed, s.put.iter().map(|g| (g.name.as_str(), g.version.as_str())).collect::<Vec<_>>()), (vec![], vec![("ps2/one", ""), ("framework/Made.Up/x64", "1"), ("ps3/runtime", "v2")]));
        // the same file as something else, and one that nobody agreed to
        let swapped = Give { name: "psx/runtime".into(), ..runner };
        let left = file(&p, GiveKind::Own, "ps2/two", "", b"left lying");
        let r = rows(&p, &[swapped.clone(), left.clone()], &HashSet::new());
        assert!(r.iter().all(|r| r.is == Is::New && !r.known));
        let s = sort(&p, &[swapped, left], &BTreeSet::new());
        assert_eq!((s.put.len(), s.failed.len()), (0, 2));
        let _ = std::fs::remove_dir_all(d);
    }

    /// The version that a list says is the one that counts.
    #[test]
    fn a_station_that_lies_about_the_version() {
        let (d, p, _u, _s) = places("version");
        let good = file(&p, GiveKind::File, "ps3/runtime", "v99", b"the runner");
        let list = format!("runtime v2 {} 0.9.0 https://example.org/a\n", good.sha256);
        let l = file(&p, GiveKind::File, "list/downloads_ps3.txt", "", list.as_bytes());
        let s = sort(&p, &[l.clone(), good.clone()], &[l.sha256.clone(), good.sha256.clone()].into());
        assert_eq!(s.put[1].version, "v2");
        p.shared.published(&l.sha256);
        let older = Give { sha256: "b".repeat(64), version: "v1".into(), ..good.clone() };
        assert_eq!(rows(&p, &[good, older], &HashSet::new()).iter().map(|r| r.is).collect::<Vec<_>>(), [Is::Here; 2]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_whole_windows_only_when_ticked() {
        let row = |name: &str, on: &str| Row { give: Give { kind: GiveKind::Game, name: name.into(), runs_on: on.into(), size: 1, ..Give::default() }, kind: "games", is: Is::New, known: false };
        let mut o = Open { rows: vec![row("a", "dos"), row("b", WHOLE)], ..Open::default() };
        o.settle();
        assert_eq!(o.games_off, ["b".to_string()].into());
        // ticked: it stays so when the station is looked at again
        o.games_off.clear();
        o.settle();
        assert!(o.games_off.is_empty());
    }

    #[test]
    fn names_that_lead_elsewhere() {
        let (d, p, _u, _s) = places("names");
        let all = [
            file(&p, GiveKind::Own, "ps2/../../../out", "", b"one"),
            file(&p, GiveKind::Own, "nobody/x", "", b"two"),
            file(&p, GiveKind::File, "list", "", b"three"),
            file(&p, GiveKind::File, "../../out", "", b"four"),
            Give { kind: GiveKind::File, name: "x".into(), sha256: "../../../etc/hostname".into(), size: 1, ..Give::default() },
        ];
        std::fs::write(p.game("../../x"), "a game").unwrap();
        let game = Give { kind: GiveKind::Game, name: "../../x".into(), title: "../../y".into(), size: 6, ..Give::default() };
        let agreed = all.iter().map(|g| g.sha256.clone()).collect();
        assert_eq!(rows(&p, &all, &HashSet::new()).len(), 5);
        let s = sort(&p, &[&all[..], &[game]].concat(), &agreed);
        assert_eq!(s.own.iter().map(|o| (o.console.as_str(), o.name.as_str())).collect::<Vec<_>>(), [("ps2", ".._.._.._out")]);
        assert!(s.games.iter().all(|g| g.1.parent() == Some(p.games.as_path())) && s.games.len() == 1);
        assert!(!d.join("out").exists() && !d.parent().unwrap().join("out").exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn kinds_and_their_lists() {
        let g = |name: &str| Give { kind: GiveKind::File, name: name.into(), ..Give::default() };
        for (name, k, l, up) in [("wine-pogue", "windows", None, true), ("framework/A/x64", "windows", Some("list/downloads.txt"), false), ("ps3/runtime", "ps3", Some("list/downloads_ps3.txt"), true),
            ("ps3/firmware", "ps3", Some("list/downloads_ps3.txt"), false), ("android/system", "android", Some("list/downloads_waydroid.txt"), false), ("runner/ge", "runner", Some("list/downloads_runners.txt"), true),
            ("art/x", "knownapps", Some("knownapps"), false), ("list/downloads.txt", "windows", None, false), ("list/downloads_waydroid.txt", "android", None, false), ("live/ps3-patches", "ps3", None, false),
            ("electron", "windows", Some("list/downloads.txt"), true), ("vb9run.exe", "windows", Some("list/downloads.txt"), false)] {
            assert_eq!((kind(&g(name)), list_of(name).as_deref(), part(name).is_some()), (k, l, up), "{name}");
        }
        assert!(PUBLISHED.lines().filter(|l| !l.starts_with('#')).all(|l| l.split(' ').count() == 3 && l.split(' ').next_back().is_some_and(updates::is_sum)));
    }
}
