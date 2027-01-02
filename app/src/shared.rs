//! What games run on, for the stations: fetched once, kept by checksum, and handed out from here. Which files there are, and where
//! they come from, only the published lists and the ones built in say. A station names no more than the checksum of one of them.
use crate::dialogs::{megabytes, para, After};
use crate::fonts::Weight;
use crate::net::Net;
use crate::updates::{hex, is_sum, lock, From, SOURCES};
use crate::{theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::files::LARGEST_FILE;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{FileKind, SharedFile, Step, Value, Why};
use pogue_arcade_protocol::owner::{Link, Stock, View};
use pogue_arcade_protocol::update::sha256;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Looked for this often, in seconds, and after it didn't work.
const EVERY: i64 = 24 * 3600;
const AGAIN: Duration = Duration::from_secs(1800);
/// A station isn't sent the same list again before this.
const SAME: Duration = Duration::from_secs(60);
/// While files are being fetched the stations get what is here this often.
const MEANWHILE: Duration = Duration::from_secs(60);
/// The size of a picture whose size isn't known.
const PICTURE: u64 = 43_000;
/// Files on this computer that are looked at, and how deep in its folders.
const MOST_LOCAL: usize = 50_000;
const DEEPEST: usize = 5;
/// One of a size that no file is known to have is only looked at when it is no larger.
const SMALL: u64 = 2 << 20;

/// What is in no published list, and how large the files of the lists are.
const BUILT_IN: &str = include_str!("files.txt");
const SIZES: &str = include_str!("sizes.txt");
const RAW: &str = "https://raw.githubusercontent.com/geoffwoollams";
/// These change too often to have a checksum in a list.
const LIVE: &[(&str, &str, &str)] = &[
    ("ps3", "live/ps3-settings", "https://api.rpcs3.net/config/?api=v1"),
    ("ps3", "live/ps3-patches", "https://rpcs3.net/compatibility?patch&api=v1&v=1.2"),
];
/// In the order they are sent. "" is what always goes along.
const GROUPS: &[&str] = &["", "windows", "runner", "store", "win3x", "ps3", "font", "art", "android"];

/// The group of a file, by its name; None: it isn't handed out.
pub(crate) fn group(name: &str) -> Option<&'static str> {
    Some(match name.split('/').next().unwrap_or("") {
        "list" => "",
        "vcredist" | "vb" | "physx" | "mono" | "directx" => "windows",
        "framework" | "clr" => "store",
        // (plain Wine only when a station asks for it)
        "runner" => if name == "runner/wine" { "wine" } else { "runner" },
        "font" => "font",
        "art" => "art",
        "ps3" => "ps3",
        "live" => "ps3",
        "android" => "android",
        // the updates bring these, and the codec only its maker hands out
        "dosbox-x" | "electron" | "codec" => return None,
        _ if !name.contains('/') => "win3x",
        _ => return None,
    })
}

fn title(group: &str) -> &'static str {
    match group {
        "windows" => t!("Windows games"),
        "runner" => "GE-Proton",
        "store" => t!("Store apps"),
        "win3x" => t!("Windows 3.x games"),
        "ps3" => "PlayStation 3",
        "font" => t!("Chinese, Japanese and Korean text"),
        "art" => t!("Pictures of known games"),
        "android" => "Android",
        _ => "",
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Item {
    pub name: String,
    pub version: String,
    pub sha256: String,
    /// 0 when it isn't known.
    pub size: u64,
    /// An address, or one of a ZIP and "#" and what is in it. None for one that came from a station.
    pub from: Vec<String>,
}
impl Item {
    fn group(&self) -> &'static str {
        group(&self.name).unwrap_or("")
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Kept {
    /// Files are fetched, also new ones.
    on: bool,
    /// Only for the kinds of games there are.
    needed: bool,
    /// Groups that aren't wanted.
    off: BTreeSet<String>,
    looked: i64,
    items: Vec<Item>,
    /// Those that came from a station, by their SHA-256: they stay until a list has something newer.
    pulled: BTreeSet<String>,
    /// What Android games run on is handed out too: large, so only when the owner says so.
    android: bool,
    /// Stations don't pass files on to each other.
    alone: bool,
}

#[derive(Default)]
struct Now {
    kept: Kept,
    looking: bool,
    /// Those still to be fetched, and how much of the one that is coming is here.
    todo: Vec<Item>,
    coming: Option<(Item, u64, u64)>,
    /// Asked for by a station: fetched beside the others.
    urgent: HashSet<String>,
    fetching: bool,
    /// The owner stopped it.
    paused: bool,
    error: Option<String>,
    /// By their SHA-256: which, and why.
    failed: BTreeMap<String, String>,
    tried: Option<Instant>,
    /// The size of each file that is here, by its SHA-256.
    here: HashMap<String, u64>,
    /// Another number with each change of what is here.
    rev: u64,
}

pub(crate) struct Inner {
    pub dir: PathBuf,
    net: Net,
    now: Mutex<Now>,
    /// Where this computer's own Pogue keeps such files.
    local: Vec<PathBuf>,
    wake: Box<dyn Fn() + Send + Sync>,
}

/// The list of files for the stations, and its name.
type List = (String, Arc<Vec<Stock>>);

pub struct Shared {
    inner: Arc<Inner>,
    /// What it was made of, and when.
    list: Option<(u64, BTreeSet<&'static str>, Instant, List)>,
    /// The list a station was sent last, and when.
    sent: HashMap<Public, (String, Instant)>,
    /// What a station was told isn't here.
    told: HashSet<(Public, String)>,
}

/// The files of one kind.
pub struct Row {
    pub group: &'static str,
    pub files: usize,
    pub here: usize,
    /// Of those that aren't here.
    pub missing: u64,
    pub size: u64,
}

/// The lines of a list of downloads that are handed out: "name version sha256 number address...". `prefix` goes before the names.
pub(crate) fn read_list(text: &str, prefix: &str, number_is_size: bool, sizes: &HashMap<&str, u64>) -> Vec<Item> {
    text.lines().map(str::trim).filter(|l| !l.starts_with('#')).filter_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let [name, version, sum, number, from @ ..] = f.as_slice() else { return None };
        let (name, sum) = (format!("{prefix}{name}"), sum.to_lowercase());
        let from: Vec<String> = from.iter().filter(|u| u.starts_with("https://") || u.starts_with("http://")).map(|u| u.to_string()).collect();
        let good = is_sum(&sum) && !from.is_empty() && group(&name).is_some() && !name.ends_with("/arm64") && is_plain(&name) && is_plain(version);
        let size = if number_is_size { number.parse().ok() } else { sizes.get(sum.as_str()).copied() }.unwrap_or(0);
        good.then(|| Item { name, version: version.to_string(), sha256: sum, size, from })
    }).collect()
}

/// Whether a station takes it for a name.
pub(crate) fn is_plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && s.bytes().all(|b| (b' '..=b'~').contains(&b) && b != b'\\') && !s.starts_with('/') && !s.split('/').any(|p| p == "..")
}

/// The pictures that the list of known games names.
pub(crate) fn pictures(v: &serde_json::Value, out: &mut Vec<Item>) {
    match v {
        serde_json::Value::Object(o) => {
            if let (Some(sum), Some(file)) = (o.get("sha256").and_then(|s| s.as_str()), o.get("file").and_then(|f| f.as_str())) {
                let (sum, name) = (sum.to_lowercase(), format!("art/{}", file.strip_prefix("art/").unwrap_or(file)));
                if is_sum(&sum) && is_plain(&name) && is_plain(file) && !file.contains(['?', '#', '%']) {
                    out.push(Item { name, version: "1".into(), sha256: sum, size: 0, from: vec![format!("{RAW}/pogue-data/main/{file}")] });
                }
            }
            o.values().for_each(|v| pictures(v, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|v| pictures(v, out)),
        _ => {}
    }
}

/// "a b" of "a%20b".
fn plain(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let two = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(two.unwrap_or(b[i]));
        i += if two.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into()
}

impl Inner {
    fn file(&self, sha: &str) -> PathBuf {
        self.dir.join(sha)
    }

    fn save(&self, k: &Kept) {
        let file = self.dir.join("files.json");
        let r = serde_json::to_vec(k).map_err(std::io::Error::from).and_then(|b| crate::write_whole(&file, &b));
        if let Err(e) = r {
            eprintln!("pogue-manager: {}: {e}", file.display());
        }
    }

    /// Reads the lists. A list, and what has none, is fetched right away: it is small.
    pub(crate) fn look(&self, consoles: &BTreeSet<String>) {
        let sizes: HashMap<&str, u64> = SIZES.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once(' ')).filter_map(|(s, n)| Some((s, n.trim().parse().ok()?))).collect();
        let mut items: Vec<Item> = Vec::new();
        let signed = self.net.signed(&self.dir);
        // (what was known stays beside what the kept list has)
        let mut error = signed.as_ref().ok().and_then(|s| s.unasked.clone());
        // a list is what the signed list has of it
        let listed = |file: &str| signed.as_ref().map_err(|e| crate::net::Failed::Other(match e { crate::net::Failed::Other(e) => e.clone(), crate::net::Failed::Nothing => String::new() })).and_then(|s| s.list(file)).map(|l| l.as_bytes().to_vec());
        let mut fetch = |name: &str, url: &str, came: Result<Vec<u8>, crate::net::Failed>| -> Option<(Item, Vec<u8>)> {
            match came {
                Ok(b) => {
                    let sum = hex(&Sha256::digest(&b));
                    let kept = b.is_empty() || std::fs::write(self.dir.join(format!("{sum}.part")), &b).and_then(|_| std::fs::rename(self.dir.join(format!("{sum}.part")), self.file(&sum))).is_ok();
                    (kept && !b.is_empty()).then(|| (Item { name: name.into(), version: sum[..12].into(), sha256: sum, size: b.len() as u64, from: std::iter::once(url.to_string()).chain(crate::signed::second_of(url)).collect() }, b))
                }
                Err(crate::net::Failed::Nothing) => None,
                Err(crate::net::Failed::Other(e)) => {
                    error.get_or_insert(e);
                    None
                }
            }
        };
        if let Some((i, b)) = fetch("list/downloads.txt", &format!("{RAW}/pogue-data/main/downloads.txt"), listed("downloads.txt")) {
            items.push(i);
            items.extend(read_list(&String::from_utf8_lossy(&b), "", false, &sizes));
        }
        items.extend(read_list(BUILT_IN, "", true, &sizes));
        for (console, from) in SOURCES {
            let From::List { repo, file } = from else { continue };
            // (no station says that it has none of the runners: they are looked for with Windows games)
            let there = consoles.contains(*console) || *console == "runner" && consoles.contains("wine-pogue");
            if *file == "downloads.txt" || !there {
                continue;
            }
            if let Some((i, b)) = fetch(&format!("list/{file}"), &format!("{RAW}/{repo}/main/{file}"), listed(file)) {
                items.push(i);
                // what belongs to the runner comes with the updates
                items.extend(read_list(&String::from_utf8_lossy(&b), &format!("{console}/"), false, &sizes).into_iter().filter(|i| i.name == "ps3/firmware" || i.name.starts_with("runner/")));
            }
        }
        for (console, name, url) in LIVE {
            if consoles.contains(*console) {
                // it does without them
                items.extend(self.net.read(url).ok().filter(|b| serde_json::from_slice::<serde::de::IgnoredAny>(b).is_ok()).and_then(|b| fetch(name, url, Ok(b))).map(|f| f.0));
            }
        }
        match listed(crate::signed::KNOWN).map(|b| serde_json::from_slice::<serde_json::Value>(&b)) {
            Ok(Ok(v)) => pictures(&v, &mut items),
            Ok(Err(e)) => error = error.or(Some(e.to_string())),
            Err(e) => error = error.or(Some(e.text())),
        }
        let mut n = lock(&self.now);
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut all: Vec<Item> = Vec::new();
        // (only what a list said just now is no longer a station's word alone)
        let listed: HashSet<String> = items.iter().map(|i| i.sha256.clone()).collect();
        // with something missing, what was known before stays
        let before = if error.is_some() { std::mem::take(&mut n.kept.items) } else { vec![] };
        for i in items.into_iter().chain(before) {
            match at.get(&i.sha256) {
                Some(n) => {
                    let more: Vec<String> = i.from.into_iter().filter(|f| !all[*n].from.contains(f)).collect();
                    all[*n].from.extend(more);
                    all[*n].size = all[*n].size.max(i.size);
                }
                None => {
                    at.insert(i.sha256.clone(), all.len());
                    all.push(i);
                }
            }
        }
        // what a station gave stays, unless a list has another one by that name now
        let names: HashSet<String> = all.iter().map(|i| i.name.clone()).collect();
        all.extend(n.kept.items.iter().filter(|i| n.kept.pulled.contains(&i.sha256) && !names.contains(&i.name) && !at.contains_key(&i.sha256)).cloned());
        n.kept.pulled = all.iter().map(|i| i.sha256.clone()).filter(|s| n.kept.pulled.contains(s) && !listed.contains(s)).collect();
        all.sort_by_key(|i| GROUPS.iter().position(|g| *g == i.group()));
        n.kept.items = all;
        if error.is_none() {
            n.kept.looked = crate::log::now();
        }
        n.error = error;
        n.failed.clear();
        self.save(&n.kept);
        drop(n);
        self.tidy();
    }

    /// Notes what is here, and deletes what is in no list any more.
    fn tidy(&self) {
        let mut n = lock(&self.now);
        let known: HashSet<&str> = n.kept.items.iter().map(|i| i.sha256.as_str()).collect();
        let mut here = HashMap::new();
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            if is_sum(&name) && known.contains(name.as_str()) {
                here.insert(name, f.metadata().map(|m| m.len()).unwrap_or(0));
            } else if name.split('.').next().is_some_and(is_sum) && !known.contains(name.split('.').next().unwrap_or("")) && !n.fetching && n.urgent.is_empty() {
                let _ = std::fs::remove_file(f.path());
            }
        }
        if here != n.here {
            n.here = here;
            n.rev += 1;
        }
    }

    /// A file that came from a station, and lies in this folder already.
    pub fn adopt(&self, i: Item) {
        let sha = i.sha256.clone();
        {
            let mut n = lock(&self.now);
            if !n.kept.items.iter().any(|o| o.sha256 == sha) {
                n.kept.items.retain(|o| o.name != i.name);
                n.kept.pulled.insert(sha.clone());
                n.kept.items.push(i);
                n.kept.items.sort_by_key(|i| GROUPS.iter().position(|g| *g == i.group()));
            }
        }
        self.came(&sha);
    }
    #[cfg(test)]
    pub fn published(&self, sha: &str) {
        lock(&self.now).kept.pulled.remove(sha);
    }
    pub fn save_adopted(&self) {
        self.save(&lock(&self.now).kept);
    }
    /// Something is known of what there is: it was looked, or came from a station.
    pub fn hands_out(&self) -> bool {
        let n = lock(&self.now);
        n.kept.looked > 0 || !n.kept.pulled.is_empty()
    }
    /// The names of the files that are here, with their SHA-256.
    pub fn names_here(&self) -> HashMap<String, String> {
        let n = lock(&self.now);
        n.kept.items.iter().filter(|i| n.here.contains_key(&i.sha256)).map(|i| (i.name.clone(), i.sha256.clone())).collect()
    }
    /// What the lists name, by the SHA-256; not what only a station said.
    pub fn listed(&self) -> Vec<Item> {
        let n = lock(&self.now);
        n.kept.items.iter().filter(|i| !n.kept.pulled.contains(&i.sha256)).cloned().chain(read_list(BUILT_IN, "", true, &HashMap::new())).collect()
    }

    fn came(&self, sha: &str) {
        let size = self.file(sha).metadata().map(|m| m.len()).unwrap_or(0);
        let mut n = lock(&self.now);
        n.here.insert(sha.into(), size);
        n.failed.remove(sha);
        n.rev += 1;
    }

    /// Copies what this computer's own Pogue has already. Nothing there is changed.
    fn take_local(&self, wanted: &[Item]) {
        let by: HashMap<&str, &Item> = wanted.iter().map(|i| (i.sha256.as_str(), i)).collect();
        let sizes: HashSet<u64> = wanted.iter().map(|i| i.size).collect();
        let mut todo: Vec<(PathBuf, usize)> = self.local.iter().map(|d| (d.clone(), 0)).collect();
        let mut seen = 0;
        while let Some((d, deep)) = todo.pop() {
            for f in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                seen += 1;
                if self.net.stopped() || seen > MOST_LOCAL {
                    return;
                }
                let Ok(m) = f.metadata() else { continue };
                if m.is_dir() && deep < DEEPEST {
                    todo.push((f.path(), deep + 1));
                }
                let named = by.contains_key(f.file_name().to_string_lossy().as_ref());
                if !m.is_file() || m.len() == 0 || !(named || m.len() <= SMALL || sizes.contains(&m.len())) {
                    continue;
                }
                let Some(i) = sha256(&f.path()).ok().and_then(|s| by.get(s.0.as_str())).filter(|i| !self.file(&i.sha256).exists()) else { continue };
                let part = self.dir.join(format!("{}.part", i.sha256));
                // the copy is what counts
                if std::fs::copy(f.path(), &part).is_ok() && sha256(&part).is_ok_and(|s| s.0 == i.sha256) && std::fs::rename(&part, self.file(&i.sha256)).is_ok() {
                    self.came(&i.sha256);
                } else {
                    let _ = std::fs::remove_file(&part);
                }
            }
        }
    }

    fn fetch(&self, i: &Item, urgent: bool) -> Result<(), String> {
        let mut error = String::new();
        // one that a game waits for may be coming with the others too
        let part = self.dir.join(format!("{}{}.part", i.sha256, if urgent { ".now" } else { "" }));
        for url in &i.from {
            // a second time, from the beginning, if what was here already was no good
            for _ in 0..2 {
                let had = part.exists();
                let r = match url.split_once('#') {
                    Some((zip, member)) => self.fetch_from_zip(i, zip, &plain(member), &part, urgent),
                    None => self.net.download(url, &part, LARGEST_FILE, &mut |have, size| self.progress(i, have, size, urgent)),
                };
                match r.and_then(|_| sha256(&part).map_err(|e| e.to_string())) {
                    Ok((sum, _)) if sum == i.sha256 => {
                        std::fs::rename(&part, self.file(&i.sha256)).map_err(|e| e.to_string())?;
                        self.came(&i.sha256);
                        return Ok(());
                    }
                    Ok(_) => {
                        let _ = std::fs::remove_file(&part);
                        error = "what came isn't the file that was published".into();
                        if !had {
                            break;
                        }
                    }
                    Err(e) => {
                        error = e;
                        break;
                    }
                }
                if self.net.stopped() {
                    return Err(error);
                }
            }
        }
        Err(error)
    }

    /// The ZIP is kept until something else is fetched: others of its files may be wanted too.
    fn fetch_from_zip(&self, i: &Item, url: &str, member: &str, part: &Path, urgent: bool) -> Result<(), String> {
        let sum = hex(&Sha256::digest(url));
        let ending = if urgent { ".one.zip" } else { ".all.zip" };
        let (whole, coming) = (self.dir.join(format!("{sum}{ending}")), self.dir.join(format!("{sum}{ending}.part")));
        if !whole.exists() {
            for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten().filter(|f| f.file_name().to_string_lossy().ends_with(ending)) {
                let _ = std::fs::remove_file(f.path());
            }
            self.net.download(url, &coming, LARGEST_FILE, &mut |have, size| self.progress(i, have, size, urgent))?;
            std::fs::rename(&coming, &whole).map_err(|e| e.to_string())?;
        }
        let out = |e: &dyn std::fmt::Display| {
            let _ = std::fs::remove_file(&whole);
            e.to_string()
        };
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(&whole).map_err(|e| out(&e))?)).map_err(|e| out(&e))?;
        let mut f = zip.by_name(member).map_err(|e| out(&e))?;
        let most = if i.size > 0 { i.size } else { 4 << 30 };
        let mut to = std::fs::File::create(part).map_err(|e| e.to_string())?;
        std::io::copy(&mut std::io::Read::take(&mut f, most), &mut to).map_err(|e| out(&e))?;
        if urgent {
            let _ = std::fs::remove_file(&whole);
        }
        Ok(())
    }

    fn progress(&self, i: &Item, have: u64, size: u64, urgent: bool) {
        if !urgent {
            lock(&self.now).coming = Some((i.clone(), have, size));
        }
        (self.wake)();
    }

    fn fetch_all(&self) {
        let wanted = lock(&self.now).todo.clone();
        self.take_local(&wanted);
        loop {
            let i = {
                let mut n = lock(&self.now);
                let n = &mut *n;
                n.todo.retain(|i| !n.here.contains_key(&i.sha256));
                if n.todo.is_empty() || self.net.stopped() {
                    n.todo.clear();
                    (n.coming, n.fetching) = (None, false);
                    break;
                }
                n.todo[0].clone()
            };
            let r = self.fetch(&i, false);
            let mut n = lock(&self.now);
            n.todo.retain(|t| t.sha256 != i.sha256);
            if let Err(e) = r {
                if !self.net.stopped() {
                    eprintln!("pogue-manager: {}: {e}", i.name);
                    // not translated: the file's name and the reason
                    n.failed.insert(i.sha256.clone(), format!("{}: {e}", i.name));
                }
            }
        }
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten().filter(|f| f.file_name().to_string_lossy().ends_with(".all.zip")) {
            let _ = std::fs::remove_file(f.path());
        }
        self.net.stop(false);
        self.tidy();
    }
}

/// How many bytes are missing, as well as that is known.
fn missing(i: &Item) -> u64 {
    if i.size == 0 && i.group() == "art" { PICTURE } else { i.size }
}

impl Shared {
    pub fn open(dir: &Path, instead: Option<String>, local: Vec<PathBuf>, wake: impl Fn() + Send + Sync + 'static) -> Shared {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("pogue-manager: {}: {e}", dir.display());
        }
        let kept: Kept = std::fs::read(dir.join("files.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let inner = Arc::new(Inner { dir: dir.into(), net: Net::new(instead), now: Mutex::new(Now { kept, ..Now::default() }), local, wake: Box::new(wake) });
        inner.tidy();
        Shared { inner, list: None, sent: HashMap::new(), told: HashSet::new() }
    }

    fn spawn(&self, what: impl FnOnce(&Inner) + Send + 'static, after: impl Fn(&mut Now) + Send + 'static) {
        let me = self.inner.clone();
        std::thread::spawn(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| what(&me)));
            after(&mut lock(&me.now));
            (me.wake)();
        });
    }

    /// Reads the lists when it is time to.
    fn look(&self, stations: &[View], now: bool) {
        {
            let mut n = lock(&self.inner.now);
            let age = crate::log::now() - n.kept.looked;
            let wait = n.tried.is_some_and(|t| t.elapsed() < AGAIN);
            if n.looking || n.fetching || !(now || (n.error.is_some() || !n.failed.is_empty() || !(0..EVERY).contains(&age)) && !wait) {
                return;
            }
            (n.looking, n.tried) = (true, Some(Instant::now()));
        }
        let consoles = stations.iter().filter_map(|v| v.parts.as_ref()).flatten().map(|p| crate::updates::group(&p.name).to_string()).collect();
        self.spawn(move |i| i.look(&consoles), |n| n.looking = false);
    }

    /// Fetches what is wanted and isn't here.
    fn fetch(&self, groups: &BTreeSet<&'static str>) {
        {
            let mut n = lock(&self.inner.now);
            if n.fetching || n.looking {
                return;
            }
            let todo: Vec<Item> = n.kept.items.iter().filter(|i| !i.from.is_empty() && groups.contains(i.group()) && !n.here.contains_key(&i.sha256)).cloned().collect();
            if todo.is_empty() {
                return;
            }
            (n.todo, n.fetching, n.error, n.paused) = (todo, true, None, false);
            n.failed.clear();
        }
        self.inner.net.stop(false);
        self.spawn(Inner::fetch_all, |n| (n.fetching, n.coming) = (false, None));
    }

    /// Fetches one that a game waits for, beside the others.
    fn fetch_now(&self, i: &Item) {
        {
            let mut n = lock(&self.inner.now);
            if n.failed.contains_key(&i.sha256) || !n.urgent.insert(i.sha256.clone()) {
                return;
            }
        }
        let (i, sha) = (i.clone(), i.sha256.clone());
        self.spawn(move |me| {
            me.take_local(std::slice::from_ref(&i));
            if !me.file(&i.sha256).exists() {
                if let Err(e) = me.fetch(&i, true) {
                    eprintln!("pogue-manager: {}: {e}", i.name);
                    if !me.net.stopped() {
                        lock(&me.now).failed.insert(i.sha256.clone(), format!("{}: {e}", i.name)); // not translated: a name and a reason
                    }
                }
            }
        }, move |n| {
            n.urgent.remove(&sha);
        });
    }

    /// The groups that are wanted, with these kinds of games.
    fn groups(&self, kinds: &HashSet<String>) -> BTreeSet<&'static str> {
        let n = lock(&self.inner.now);
        GROUPS.iter().filter(|g| {
            let needed = match **g {
                "windows" => ["windows", "store"].iter().any(|k| kinds.contains(*k)),
                "store" | "win3x" | "ps3" | "runner" => kinds.contains(**g),
                _ => true,
            };
            // large, and of use only where games are set to run on it
            g.is_empty() || if **g == "runner" { kinds.contains("runner") } else if **g == "android" { n.kept.android } else if n.kept.needed { needed } else { !n.kept.off.contains(**g) }
        }).copied().collect()
    }

    pub(crate) fn inner(&self) -> Arc<Inner> {
        self.inner.clone()
    }

    pub fn rows(&self, groups: &BTreeSet<&'static str>) -> Vec<Row> {
        let n = lock(&self.inner.now);
        GROUPS.iter().filter(|g| !g.is_empty()).filter_map(|g| {
            let mut r = Row { group: g, files: 0, here: 0, missing: 0, size: 0 };
            for i in n.kept.items.iter().filter(|i| i.group() == *g) {
                r.files += 1;
                match n.here.get(&i.sha256) {
                    Some(size) => {
                        r.here += 1;
                        r.size += size;
                    }
                    None => {
                        r.size += missing(i);
                        r.missing += if groups.contains(g) { missing(i) } else { 0 };
                    }
                }
            }
            (r.files > 0 && (*g != "runner" || groups.contains(g))).then_some(r)
        }).collect()
    }

    /// What the stations get: all that is here and wanted.
    fn list(&mut self, groups: &BTreeSet<&'static str>, asked: &HashSet<String>) -> List {
        let n = lock(&self.inner.now);
        if let Some((rev, g, made, l)) = &self.list {
            let has_asked = asked.iter().all(|a| !n.here.contains_key(a) || l.1.iter().any(|f| f.file.sha256 == *a));
            // not a new list with every file that comes, unless a game waits for it
            if g == groups && has_asked && (*rev == n.rev || n.fetching && made.elapsed() < MEANWHILE) {
                return l.clone();
            }
        }
        let mut names = HashSet::new();
        let files: Vec<Stock> = n.kept.items.iter().filter(|i| groups.contains(i.group()) || asked.contains(&i.sha256)).filter_map(|i| {
            let size = *n.here.get(&i.sha256).filter(|s| **s > 0)?;
            names.insert(i.sha256.as_str()).then(|| Stock {
                file: SharedFile { sha256: i.sha256.clone(), size, name: i.name.clone(), version: i.version.clone(), kind: FileKind::Published },
                path: self.inner.file(&i.sha256),
            })
        }).collect();
        let mut h = Sha256::new();
        files.iter().for_each(|f| h.update(&f.file.sha256));
        let l = (format!("files-{}", &hex(&h.finalize())[..16]), Arc::new(files));
        self.list = Some((n.rev, groups.clone(), Instant::now(), l.clone()));
        l
    }
}

/// How it is with these files at a station; "" when there is nothing to say.
pub fn says(v: &View) -> String {
    let Some(f) = v.status.as_ref().filter(|_| v.link == Link::Connected).and_then(|s| s.files.as_ref()) else { return String::new() };
    let percent = (f.have.min(f.size) * 100).checked_div(f.size).unwrap_or(0);
    match f.step {
        _ if !f.wanted.is_empty() => t!("A game waits for a file").into(),
        Step::Receiving | Step::Checking | Step::Installing => t!("Files for games are coming: {percent} %", percent),
        _ => String::new(),
    }
}

impl App {
    fn kinds(&self) -> HashSet<String> {
        let here = self.games.have().iter().flat_map(|h| &h.games).map(|g| g.kind.clone());
        let runner = self.stations.iter().filter_map(|v| v.settings.as_ref()).flat_map(|s| s.iter()).any(|s| s.name == "ge_proton_by_default" && s.value == Value::On(true));
        here.chain(runner.then(|| "runner".to_string())).chain(self.stations.iter().filter_map(|v| v.games.as_ref()).flat_map(|g| g.iter()).map(|g| g.kind.clone())).collect()
    }

    /// The stations could have files from here, and the owner hasn't said whether they should.
    pub(crate) fn files_unasked(&self) -> bool {
        self.stations.iter().any(|v| v.takes_files()) && !lock(&self.shared.inner.now).kept.on
    }

    /// Reads the lists, fetches what is new, and gives each station what it lacks.
    pub(crate) fn go_on_with_files(&mut self) {
        let stations: Vec<View> = self.stations.iter().filter(|v| v.link == Link::Connected && v.takes_files()).cloned().collect();
        if stations.is_empty() {
            return;
        }
        self.shared.look(&self.stations, false);
        let groups = self.shared.groups(&self.kinds());
        let looked = self.shared.inner.hands_out();
        let (on, stopped) = {
            let n = lock(&self.shared.inner.now);
            if n.looking {
                return;
            }
            (n.kept.on, !n.failed.is_empty() || n.error.is_some() || n.paused)
        };
        if on && looked && !stopped {
            self.shared.fetch(&groups);
        }
        // what games wait for, whatever is chosen
        let mut asked = HashSet::new();
        for v in stations.iter().filter(|_| looked) {
            for sha in v.status.iter().filter_map(|s| s.files.as_ref()).flat_map(|f| &f.wanted) {
                let (item, here, failed) = {
                    let n = lock(&self.shared.inner.now);
                    (n.kept.items.iter().find(|i| i.sha256 == *sha).cloned(), n.here.contains_key(sha), n.failed.contains_key(sha))
                };
                asked.insert(sha.clone());
                match item {
                    Some(_) if here => {}
                    Some(i) if !failed => self.shared.fetch_now(&i),
                    _ => {
                        if self.shared.told.insert((v.key, sha.clone())) {
                            self.console.no_files(&v.key, &[(sha.clone(), Why::Gone)]);
                        }
                    }
                }
            }
        }
        self.shared.told.retain(|(k, s)| stations.iter().any(|v| v.key == *k) && asked.contains(s));
        let groups = if on { groups } else { [""].into() };
        let base = if looked && (on || !asked.is_empty()) { self.shared.list(&groups, &asked) } else { Default::default() };
        let mut lists: HashMap<String, Arc<Vec<Stock>>> = HashMap::new();
        for v in &stations {
            let mut own = self.own.stock(&v.key);
            own.extend(self.shaders_for(&v.key).iter().cloned());
            let id = if own.is_empty() {
                base.0.clone()
            } else {
                let mut h = Sha256::new();
                h.update(&base.0);
                own.iter().for_each(|f| h.update(&f.file.sha256));
                format!("own-{}", &hex(&h.finalize())[..16])
            };
            let Some(f) = v.status.as_ref().and_then(|s| s.files.as_ref()) else { continue };
            let lately = self.shared.sent.get(&v.key).is_some_and(|s| s.0 == id && s.1.elapsed() < SAME);
            // it has the list and lacks something of it all the same: a game asked for it, or it was broken off
            let lacks = f.plan == id && !f.needs.is_empty() && !v.sending_files;
            if own.is_empty() && base.1.is_empty() {
                // nothing is for it any more
                if v.sending_files {
                    self.console.stop_files(&v.key);
                }
                continue;
            }
            if !(f.plan != id && !lately || lacks) {
                continue;
            }
            let files = if own.is_empty() {
                base.1.clone()
            } else {
                let make = || Arc::new(own.iter().chain(base.1.iter().filter(|b| own.iter().all(|o| o.file.sha256 != b.file.sha256))).cloned().collect());
                lists.entry(id.clone()).or_insert_with(make).clone()
            };
            self.console.send_files(&v.key, &id, files);
            self.shared.sent.insert(v.key, (id.clone(), Instant::now()));
        }
    }

    pub(crate) fn files_dialog(&mut self, ui: &mut Ui) -> After {
        ui.label(RichText::new(t!("Files for the stations")).title().size(theme::HEADING));
        para(ui, RichText::new(t!("What games run on besides Pogue itself. It is downloaded once, to this computer, and every station gets what it lacks from here.")).color(theme::dim(ui)));
        ui.add_space(6.0);
        let (mut kept, looking, fetching, coming, left, error, failed) = {
            let n = lock(&self.shared.inner.now);
            let left: u64 = n.todo.iter().map(missing).sum();
            let k = Kept { items: vec![], ..n.kept.clone() };
            // not translated: names of files and reasons
            let failed = (n.failed.len(), n.failed.values().take(40).cloned().collect::<Vec<_>>().join("\n"));
            (k, n.looking, n.fetching, n.coming.clone(), left, n.error.clone(), failed)
        };
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= theme::radio(ui, &mut kept.needed, false, t!("Everything")).changed();
            changed |= theme::radio(ui, &mut kept.needed, true, t!("Only what my games need")).on_hover_text(t!("The games in the list here and at the stations. If a game needs something else, its station asks for it and it is downloaded then.")).changed();
        });
        let groups = self.shared.groups(&self.kinds());
        let rows = self.shared.rows(&groups);
        ui.add_space(4.0);
        if looking {
            ui.horizontal(|ui| {
                crate::shade::turning(ui);
                ui.label(t!("Looking what there is…"));
            });
        }
        egui::Grid::new("files").num_columns(3).spacing([24.0, 6.0]).show(ui, |ui| {
            for r in &rows {
                let mut on = groups.contains(r.group);
                if ui.add_enabled_ui(r.group == "android" || !kept.needed && r.group != "runner", |ui| theme::check(ui, &mut on, title(r.group))).inner.changed() {
                    if r.group == "android" { kept.android = on; } else if on { kept.off.remove(r.group); } else { kept.off.insert(r.group.into()); }
                    changed = true;
                }
                ui.label(RichText::new(megabytes(r.size)).color(theme::dim(ui)));
                let text = if r.here == r.files { t!("Here").to_string() } else { t!("{here} of {files} are here", here = r.here, files = r.files) };
                ui.label(RichText::new(text).color(theme::dim(ui)));
                ui.end_row();
            }
        });
        if changed {
            let mut n = lock(&self.shared.inner.now);
            (n.kept.needed, n.kept.off, n.kept.android) = (kept.needed, kept.off.clone(), kept.android);
            self.shared.inner.save(&n.kept);
        }
        let missing: u64 = rows.iter().map(|r| r.missing).sum();
        if failed.0 > 0 {
            let text = tn!(failed.0, "{n} file couldn't be downloaded", "{n} files couldn't be downloaded");
            ui.label(RichText::new(text).color(theme::warn(ui))).on_hover_text(failed.1);
        } else if let Some(error) = error {
            ui.add(egui::Label::new(RichText::new(t!("It didn't work: {error}", error)).color(theme::warn(ui))).wrap());
        }
        ui.add_space(6.0);
        if fetching {
            ui.horizontal(|ui| {
                match &coming {
                    Some((i, have, size)) => {
                        ui.add(theme::counted(if *size > 0 { *have as f32 / *size as f32 } else { 0.0 }).desired_width(260.0).text(megabytes(*have)));
                        ui.label(title(i.group()));
                    }
                    None => {
                        crate::shade::turning(ui);
                        ui.label(t!("Looking what this computer has already…"));
                    }
                }
                ui.label(RichText::new(t!("{size} left", size = megabytes(left))).color(theme::dim(ui)));
                if ui.button(t!("Stop")).clicked() {
                    lock(&self.shared.inner.now).paused = true;
                    self.shared.inner.net.stop(true);
                }
            });
        } else if missing > 0 {
            let text = RichText::new(t!("Download {size}", size = megabytes(missing))).bold();
            if ui.horizontal(|ui| theme::colored(ui, !looking, theme::PLAY, text, egui::vec2(180.0, theme::HIGH))).inner.clicked() {
                self.shared.turn_on(true);
                self.shared.fetch(&groups);
            }
            para(ui, RichText::new(t!("What Pogue on this computer has already is taken from there.")).size(theme::NOTE).color(theme::dim(ui)));
        }
        if kept.on || (missing == 0 || !kept.pulled.is_empty()) && !rows.is_empty() {
            let mut on = kept.on;
            if theme::check(ui, &mut on, t!("Keep them up to date and give them to every station")).changed() {
                self.shared.turn_on(on);
            }
        }
        let all: Vec<&View> = self.stations.iter().filter(|v| v.link == Link::Connected).collect();
        let mut pass = !kept.alone;
        if theme::check(ui, &mut pass, t!("Stations pass large files on to each other")).on_hover_text(t!("Files and games get to many stations sooner that way. A station where somebody plays takes no part.")).changed() {
            self.shared.pass_on(pass);
            self.console.pass_on(pass);
        }
        let near = || all.iter().filter_map(|v| v.status.as_ref()?.near.as_ref());
        let took: u64 = near().map(|n| n.took).sum();
        if took > 0 {
            ui.label(RichText::new(t!("{size} came from other stations", size = megabytes(took))).color(theme::dim(ui)));
        }
        // as the stations are treated: what a single one says of another isn't enough
        let wrong: Vec<&str> = self.stations.iter().filter(|v| near().filter(|n| n.wrong.contains(&v.key)).count() > 1).map(|v| v.name.as_str()).collect();
        if !wrong.is_empty() {
            para(ui, RichText::new(t!("Left out, because what they sent other stations wasn't right: {names}", names = wrong.join(", "))).color(theme::warn(ui)));
        }
        if !all.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new(t!("Stations")).bold());
            let height = (ui.ctx().screen_rect().height() - 600.0).max(100.0);
            egui::ScrollArea::vertical().id_salt("files stations").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().interact_size.y = theme::ROW;
                egui::Grid::new("who").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
                    for v in all {
                        ui.label(&v.name);
                        let (text, why) = state(v, missing > 0 || fetching);
                        let r = ui.label(RichText::new(text).color(if why.is_empty() { theme::dim(ui) } else { theme::warn(ui) }));
                        if !why.is_empty() {
                            r.on_hover_text(why);
                        }
                        ui.end_row();
                    }
                });
            });
        }
        ui.add_space(8.0);
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            if ui.button(t!("Close")).clicked() {
                out = After::Close;
            }
            if ui.add_enabled(!looking && !fetching, egui::Button::new(t!("Look now"))).clicked() {
                self.shared.look(&self.stations, true);
            }
            if ui.button(t!("Console files…")).clicked() {
                self.next = Some(crate::dialogs::Dialog::Own);
                out = After::Close;
            }
            if ui.button(t!("Shared shaders…")).clicked() {
                self.next = Some(crate::dialogs::Dialog::Shaders);
                out = After::Close;
            }
        });
        out
    }
}

/// How a station is with these files, and what is wrong.
fn state(v: &View, more: bool) -> (String, String) {
    let Some(f) = v.status.as_ref().and_then(|s| s.files.as_ref()).filter(|_| v.takes_files()) else { return (t!("Update Pogue there first").into(), String::new()) };
    let s = says(v);
    if !s.is_empty() {
        return (s, String::new());
    }
    if f.plan.is_empty() || f.of == 0 {
        return (t!("Nothing yet").into(), String::new());
    }
    if f.not > 0 {
        // not translated: names of files and reasons
        let why = f.failed.iter().map(|x| format!("{}: {}", x.title, crate::games::why(x.why))).collect::<Vec<_>>().join("\n");
        return (tn!(f.not, "{n} file is missing", "{n} files are missing"), why);
    }
    (if more { t!("Has what is here so far") } else { t!("Has everything") }.into(), String::new())
}

impl App {
    /// The files as a phone shows them.
    pub(crate) fn files_for_phone(&self) -> serde_json::Value {
        let rows = self.shared.rows(&self.shared.groups(&self.kinds()));
        let n = lock(&self.shared.inner.now);
        let missing: u64 = rows.iter().map(|r| r.missing).sum();
        serde_json::json!({
            "on": n.kept.on, "looking": n.looking, "fetching": n.fetching, "error": n.error.as_ref().map(|error| t!("It didn't work: {error}", error)),
            "missing": (missing > 0).then(|| t!("Download {size}", size = megabytes(missing))), "left": t!("{size} left", size = megabytes(n.todo.iter().map(self::missing).sum())),
            "rows": rows.iter().map(|r| serde_json::json!({ "title": title(r.group), "size": megabytes(r.size),
                "here": if r.here == r.files { t!("Here").to_string() } else { t!("{here} of {files} are here", here = r.here, files = r.files) } })).collect::<Vec<_>>(),
        })
    }
    pub(crate) fn files_on(&mut self, on: bool) {
        self.shared.turn_on(on);
        if on {
            let groups = self.shared.groups(&self.kinds());
            self.shared.fetch(&groups);
        }
    }
}

impl Shared {
    pub fn look_now(&self, stations: &[View]) {
        self.look(stations, true);
    }
    pub fn pause(&self) {
        lock(&self.inner.now).paused = true;
        self.inner.net.stop(true);
    }
    pub fn passes_on(&self) -> bool {
        !lock(&self.inner.now).kept.alone
    }
    fn pass_on(&self, on: bool) {
        let mut n = lock(&self.inner.now);
        n.kept.alone = !on;
        self.inner.save(&n.kept);
    }
    fn turn_on(&self, on: bool) {
        let mut n = lock(&self.inner.now);
        self.inner.net.stop(!on && n.fetching);
        (n.kept.on, n.error, n.paused) = (on, None, false);
        n.failed.clear();
        self.inner.save(&n.kept);
    }
}

/// Where Pogue and wine-pogue on this computer keep what they downloaded.
pub fn local() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return vec![] };
    let or = |v: &str, d: &str| std::env::var_os(v).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(d));
    let (data, cache) = (or("XDG_DATA_HOME", ".local/share"), or("XDG_CACHE_HOME", ".cache"));
    vec![data.join("wine-pogue/frameworks"), cache.join("wine/win16"), cache.join("pogue/known-art"), cache.join("pogue/ps3"), data.join("pogue/fonts")]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_lists_say() {
        let s = |c: char| c.to_string().repeat(64);
        let sum = s('a');
        let sizes: HashMap<&str, u64> = [(sum.as_str(), 7)].into();
        let text = format!("# no\nframework/A/x64 1 {} 0 https://a/z.zip#b%20c\nframework/A/arm64 1 {} 0 https://a/1\nelectron/x64 1 {} 0 https://a/1\ncodec/x 1 {} 0 https://a/1\nold.exe 1 {} 0 ftp://a/1\n../x 1 {} 0 https://a/1\nold.exe 2 {} 0 file:///etc/passwd https://a/2\nfirmware 4 short 0 https://a/1",
            s('A'), s('b'), s('c'), s('d'), s('e'), s('f'), s('1'));
        let l = read_list(&text, "", false, &sizes);
        assert_eq!(l.iter().map(|i| (i.name.as_str(), i.size, i.from.len())).collect::<Vec<_>>(), [("framework/A/x64", 7, 1), ("old.exe", 0, 1)]);
        let l = read_list(&format!("runtime 1 {} 0 https://a/1\nfirmware 4 {} 0 http://a/2", s('1'), s('2')), "ps3/", false, &sizes);
        assert_eq!(l.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["ps3/runtime", "ps3/firmware"]);
        let v = serde_json::json!({ "apps": [{ "a": { "file": "art/a.png", "sha256": s('1') }, "b": { "file": "../b.png", "sha256": s('2') }, "c": { "file": "art/c.png?x", "sha256": s('3') } }] });
        let mut p = vec![];
        pictures(&v, &mut p);
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].name.as_str(), plain("a%20b%zz%4").as_str()), ("art/a.png", "a b%zz%4"));
        // by the names that Pogue has for the kinds of games
        let d = std::env::temp_dir().join(format!("pogue-manager-groups-{}", std::process::id()));
        let s = Shared::open(&d, Some("/nonexistent".into()), vec![], || ());
        lock(&s.inner.now).kept.needed = true;
        let of = |k: &[&str]| s.groups(&k.iter().map(|k| k.to_string()).collect()).into_iter().collect::<Vec<_>>();
        assert_eq!(of(&["dos"]), ["", "art", "font"]);
        assert_eq!(of(&["store"]), ["", "art", "font", "store", "windows"]);
        assert_eq!(of(&["windows", "ps3"]), ["", "art", "font", "ps3", "windows"]);
        assert_eq!(of(&["dos", "runner"]), ["", "art", "font", "runner"]);
        lock(&s.inner.now).kept.needed = false;
        // not with everything either, unless a station's games are to run on it
        assert!(!of(&["windows"]).contains(&"runner") && of(&["runner"]).contains(&"runner"));
        assert_eq!([group("runner/ge-proton"), group("runner/steamrt4"), group("runner/wine")], [Some("runner"), Some("runner"), Some("wine")]);
        let _ = std::fs::remove_dir_all(&d);
        // every file that is built in has a size and a group, and nothing is there twice
        let l = read_list(BUILT_IN, "", true, &sizes);
        assert_eq!(l.len(), BUILT_IN.lines().filter(|l| !l.starts_with('#')).count());
        assert!(l.iter().all(|i| i.size > 0));
        assert_eq!(l.iter().map(|i| &i.sha256).collect::<HashSet<_>>().len(), l.len());
    }

    #[test]
    fn what_this_computer_has() {
        let d = std::env::temp_dir().join(format!("pogue-manager-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("local/a/b")).unwrap();
        std::fs::write(d.join("local/a/b/x.msi"), b"a runtime").unwrap();
        std::fs::write(d.join("local/other"), b"no matter").unwrap();
        let s = Shared::open(&d.join("files"), Some(d.join("net").display().to_string()), vec![d.join("local"), d.join("gone")], || ());
        let i = |b: &[u8]| Item { name: "mono/x86".into(), version: "1".into(), sha256: hex(&Sha256::digest(b)), size: 9, from: vec!["https://example.org/x".into()] };
        let all = [i(b"a runtime"), i(b"something")];
        s.inner.take_local(&all);
        assert_eq!(std::fs::read(s.inner.file(&all[0].sha256)).unwrap(), b"a runtime");
        assert!(!s.inner.file(&all[1].sha256).exists() && d.join("local/a/b/x.msi").exists());
        assert_eq!(lock(&s.inner.now).here.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}
