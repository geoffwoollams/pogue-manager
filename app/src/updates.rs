//! Updates for the stations: what is new is looked up here, each file is fetched once, and the stations get it from this app.
//!
//! Every file is compared with its SHA-256 before a station is offered it, and the station compares it again. What Pogue calls its parts, and where they come from, is the list below.
use pogue_arcade_protocol::message::{Item, Part, State, Step, Why};
use pogue_arcade_protocol::owner::{Link, Package, View};
use pogue_arcade_protocol::update::{is_name, is_version, newer, sha256, LARGEST, MOST_ITEMS};
use crate::itself::Often;
use crate::net::{Failed, Net};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// After it didn't work.
const AGAIN: Duration = Duration::from_secs(1800);
/// So many updates that were sent are remembered.
const REMEMBERED: usize = 50;
/// For all lists.
const LOOK_TIME: Duration = Duration::from_secs(300);

/// Where a part, or a console's parts, come from.
pub(crate) enum From {
    /// A project's latest release: the first of these files that it has, beside its ".sha256".
    Release { repo: &'static str, files: &'static [&'static str] },
    /// A list of downloads: name, version, SHA-256, the oldest version that can use it, and addresses.
    List { repo: &'static str, file: &'static str },
    /// The file itself.
    File { repo: &'static str, file: &'static str },
}

pub(crate) const SOURCES: &[(&str, From)] = &[
    ("pogue", From::Release { repo: "pogue", files: &["pogue-x86_64"] }),
    // (some old releases have both, and only the first is what stations install)
    ("wine-pogue", From::Release { repo: "wine-pogue", files: &["wine-pogue-runner-x86_64.tar.xz", "wine-pogue-x86_64.tar.xz"] }),
    ("knownapps", From::File { repo: "pogue-data", file: "knownapps.json" }),
    ("dosbox-x", From::List { repo: "pogue-data", file: "downloads.txt" }),
    ("runner", From::List { repo: "pogue-data", file: "downloads_runners.txt" }),
    ("electron", From::List { repo: "pogue-data", file: "downloads.txt" }),
    ("android", From::List { repo: "waydroid-pogue", file: "downloads_waydroid.txt" }),
    ("xbox360", From::List { repo: "xenia-pogue", file: "downloads_xenia.txt" }),
    ("xbox", From::List { repo: "xbox-pogue", file: "downloads_xbox.txt" }),
    ("psx", From::List { repo: "psx-pogue", file: "downloads_psx.txt" }),
    ("ps2", From::List { repo: "ps2-pogue", file: "downloads_ps2.txt" }),
    ("ps3", From::List { repo: "ps3-pogue", file: "downloads_ps3.txt" }),
    ("gamecube", From::List { repo: "dolphin-pogue", file: "downloads_gamecube.txt" }),
    ("psp", From::List { repo: "ppsspp-pogue", file: "downloads_psp.txt" }),
    ("dreamcast", From::List { repo: "flycast-pogue", file: "downloads_dreamcast.txt" }),
    ("nds", From::List { repo: "melonds-pogue", file: "downloads_nds.txt" }),
    ("cartridge", From::List { repo: "retro-pogue", file: "downloads_retro.txt" }),
    ("adventure", From::List { repo: "scummvm-pogue", file: "downloads_scummvm.txt" }),
    ("flash", From::List { repo: "ruffle-pogue", file: "downloads_ruffle.txt" }),
    ("linux", From::List { repo: "linux-pogue", file: "downloads_linux.txt" }),
];

/// The consoles whose games may need files of the owner's own.
pub(crate) fn consoles() -> impl Iterator<Item = &'static str> {
    SOURCES.iter().skip_while(|s| s.0 != "xbox360").map(|s| s.0).take_while(|s| *s != "adventure")
}

/// What the owner reads for a part.
pub fn title(group: &str) -> &str {
    match group {
        "pogue" => "Pogue",
        "wine-pogue" => t!("Windows games"),
        "knownapps" => t!("The list of known games"),
        "dosbox-x" => t!("DOS games"),
        "runner" => t!("Other runners for Windows games"),
        "electron" => t!("Web pages in Windows apps"),
        "android" => "Android",
        "xbox360" => "Xbox 360",
        "xbox" => "Xbox",
        "psx" => "PlayStation",
        "ps2" => "PlayStation 2",
        "ps3" => "PlayStation 3",
        "gamecube" => t!("GameCube and Wii"),
        "psp" => "PSP",
        "dreamcast" => "Dreamcast",
        "nds" => "Nintendo DS",
        "cartridge" => t!("Nintendo and Sega"),
        "adventure" => t!("Classic adventures"),
        "flash" => "Flash",
        "linux" => "Linux",
        other => other,
    }
}

/// "ps2" of "ps2/patches".
pub fn group(part: &str) -> &str {
    part.split('/').next().unwrap_or(part)
}

/// A file that is out.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Found {
    pub part: String,
    pub version: String,
    pub sha256: String,
    /// The oldest version of what uses it that can.
    #[serde(default)]
    pub min: String,
    pub from: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Known {
    looked: i64,
    /// The groups it was looked for.
    groups: BTreeSet<String>,
    found: Vec<Found>,
    /// The SHA-256 of those that something newer has just replaced: they may still be on their way to a station.
    before: Vec<String>,
    /// The last updates that were sent: the name of each, and the SHA-256 of its files.
    sent: Vec<(String, Vec<String>)>,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub enum Busy {
    #[default]
    No,
    Looking,
    /// The part that is coming, bytes of it, and of how many when that is known.
    Fetching { part: String, have: u64, size: u64 },
}

#[derive(Default)]
struct Now {
    known: Known,
    busy: Busy,
    /// Of what, and why it didn't work.
    error: Option<(String, String)>,
    /// The SHA-256 of files that couldn't be fetched: the stations are updated without them.
    failed: Vec<String>,
    tried: Option<Instant>,
    /// The groups it was looked for since the start.
    since: BTreeSet<String>,
    /// The size of each file that is here, by its SHA-256.
    here: Vec<(String, u64)>,
}

pub(crate) struct Inner {
    pub dir: PathBuf,
    net: Net,
    now: Mutex<Now>,
    wake: Box<dyn Fn() + Send + Sync>,
}

pub struct Updates(Arc<Inner>);

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn is_sum(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// A project's latest release: its version, and the SHA-256 and address of the first of these files that is in it.
pub(crate) fn release(net: &Net, repo: &str, files: &[&str]) -> Result<(String, String, String), Failed> {
    #[derive(Deserialize)]
    struct Asset {
        name: String,
        browser_download_url: String,
    }
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        assets: Vec<Asset>,
    }
    let other = |e: &dyn std::fmt::Display| Failed::Other(e.to_string());
    let r: Release = serde_json::from_slice(&net.read(&format!("https://api.github.com/repos/geoffwoollams/{repo}/releases/latest"))?).map_err(|e| other(&e))?;
    let asset = |n: &str| r.assets.iter().find(|a| a.name == n).map(|a| a.browser_download_url.clone());
    let Some((url, sum)) = files.iter().find_map(|f| asset(f).zip(asset(&format!("{f}.sha256")))) else { return Err(Failed::Nothing) };
    if !url.starts_with("https://") || !sum.starts_with("https://") {
        return Err(other(&"not an https address"));
    }
    let sum = String::from_utf8_lossy(&net.read(&sum)?).split_whitespace().next().unwrap_or("").to_lowercase();
    if !is_sum(&sum) {
        return Err(other(&"its checksum can't be read"));
    }
    let version = r.tag_name.trim_start_matches('v');
    if !is_version(version) {
        return Err(other(&"its version can't be read"));
    }
    Ok((version.into(), sum, url))
}

/// A release only counts when the signed list names its file. One that is out and not signed yet is as good as not out.
pub(crate) fn named(r: (String, String, String), signed: &crate::signed::List, name: &str) -> Result<(String, String, String), Failed> {
    if signed.names(name, &r.1) {
        return Ok(r);
    }
    eprintln!("pogue-manager: {name} {}: the signed list doesn't name it", r.0);
    // (a kept list says nothing of what is out now: that couldn't be looked up)
    Err(signed.unasked.clone().map_or(Failed::Nothing, Failed::Other))
}

impl Inner {
    /// A file that came from a station, and lies in this folder already: it takes the place of what isn't here.
    pub fn adopt(&self, f: Found) {
        {
            let mut n = lock(&self.now);
            if !n.known.found.iter().any(|o| o.sha256 == f.sha256 && o.part == f.part) {
                n.known.found.retain(|o| o.part != f.part);
                n.known.found.push(f);
            }
            self.keep(&n.known);
        }
        self.tidy();
    }
    /// The file of a part that is here: the last that is named.
    pub fn has(&self, part: &str) -> Option<Found> {
        let n = lock(&self.now);
        n.known.found.iter().rfind(|f| f.part == part && n.here.iter().any(|h| h.0 == f.sha256)).cloned()
    }
    /// What the lists name; not what only a station said.
    pub fn listed(&self) -> Vec<Found> {
        lock(&self.now).known.found.iter().filter(|f| !f.from.is_empty()).cloned().collect()
    }

    fn file(&self, sha: &str) -> PathBuf {
        self.dir.join(sha)
    }

    /// What is out of one group, as the signed list has it.
    fn look(&self, group: &str, from: &From, signed: &crate::signed::List) -> Result<Vec<Found>, Failed> {
        let other = |e: &dyn std::fmt::Display| Failed::Other(e.to_string());
        let raw = |repo: &str, file: &str| format!("https://raw.githubusercontent.com/geoffwoollams/{repo}/main/{file}");
        match from {
            From::Release { repo, files } => {
                let (version, sha256, url) = named(release(&self.net, repo, files)?, signed, group)?;
                Ok(vec![Found { part: group.into(), version, sha256, min: String::new(), from: vec![url] }])
            }
            From::File { repo, file } => {
                let b = signed.list(file)?.as_bytes();
                serde_json::from_slice::<serde::de::IgnoredAny>(b).map_err(|e| other(&e))?;
                let sum = hex(&Sha256::digest(b));
                // it is here already, as it was signed: what the address has by now may be newer
                if !self.file(&sum).exists() {
                    crate::write_whole(&self.file(&sum), b).map_err(|e| other(&e))?;
                }
                let url = raw(repo, file);
                let from = std::iter::once(url.clone()).chain(crate::signed::second_of(&url)).collect();
                Ok(vec![Found { part: group.into(), version: sum[..12].into(), sha256: sum, min: String::new(), from }])
            }
            From::List { file, .. } => Ok(list(group, signed.list(file)?)),
        }
    }

    pub(crate) fn look_all(&self, groups: &BTreeSet<String>) {
        let (mut found, mut done, mut error) = (Vec::new(), BTreeSet::new(), None);
        // of these nothing is out where it was looked: what is here stays, as it may have come from a station
        let mut nothing = BTreeSet::new();
        let end = Instant::now() + LOOK_TIME;
        let signed = self.net.signed(&self.dir).map_err(|e| {
            let e = e.text();
            eprintln!("pogue-manager: updates: {e}");
            error = Some((String::new(), e));
        });
        // what the kept list has is still there to fetch, but it wasn't looked up
        if let Some(why) = signed.as_ref().ok().and_then(|s| s.unasked.clone()) {
            error = Some((String::new(), why));
        }
        for (g, from) in SOURCES.iter().filter(|(g, _)| groups.contains(*g)) {
            let Ok(signed) = &signed else { break };
            if Instant::now() > end {
                error = error.or(Some((String::new(), "it took too long".into())));
                break;
            }
            match self.look(g, from, signed) {
                Ok(f) => {
                    found.extend(f);
                    done.insert(g.to_string());
                }
                Err(Failed::Nothing) => {
                    done.insert(g.to_string());
                    nothing.insert(g.to_string());
                }
                Err(Failed::Other(e)) => {
                    eprintln!("pogue-manager: updates of {g}: {e}");
                    error = error.or(Some((g.to_string(), e)));
                }
            }
        }
        let mut n = lock(&self.now);
        // what couldn't be looked up stays as it was
        found.extend(n.known.found.iter().filter(|f| !done.contains(group(&f.part)) || nothing.contains(group(&f.part)) && n.here.iter().any(|h| h.0 == f.sha256)).cloned());
        n.known.before = n.known.found.iter().filter(|o| !found.contains(o)).map(|o| o.sha256.clone()).collect();
        n.known.found = found;
        n.since.extend(done.iter().cloned());
        n.known.groups.extend(done);
        if error.is_none() {
            n.known.looked = crate::log::now();
        }
        self.keep(&n.known);
        n.error = error;
        n.busy = Busy::No;
        drop(n);
        self.tidy();
    }

    fn keep(&self, known: &Known) {
        let kept = serde_json::to_vec_pretty(known).map_err(|e| e.to_string()).and_then(|d| crate::write_whole(&self.dir.join("found.json"), &d).map_err(|e| e.to_string()));
        if let Err(e) = kept {
            eprintln!("pogue-manager: what is new couldn't be kept: {e}");
        }
    }

    /// Deletes files that nothing is out for any more, and notes which are here.
    fn tidy(&self) {
        let mut n = lock(&self.now);
        n.here.clear();
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            let sum = name.strip_suffix(".part").unwrap_or(&name);
            if !is_sum(sum) {
                continue;
            }
            let old = n.known.before.iter().any(|b| b == sum);
            if !old && !n.known.found.iter().any(|k| k.sha256 == sum) {
                let _ = std::fs::remove_file(f.path());
            } else if sum == name {
                let size = f.metadata().map(|m| m.len()).unwrap_or(0);
                n.here.push((name, size));
            }
        }
    }

    fn fetch(&self, f: &Found) -> Result<(), String> {
        let mut error = String::new();
        for url in &f.from {
            // a second time, from the beginning, if what was here already was no good
            for _ in 0..2 {
                match self.fetch_from(f, url) {
                    Ok(()) => return Ok(()),
                    Err((again, e)) => {
                        error = e;
                        if !again {
                            break;
                        }
                    }
                }
            }
            if self.net.stopped() {
                break;
            }
        }
        Err(error)
    }

    fn fetch_from(&self, f: &Found, url: &str) -> Result<(), (bool, String)> {
        let part = self.dir.join(format!("{}.part", f.sha256));
        let had = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        self.net.download(url, &part, LARGEST, &mut |have, size| {
            lock(&self.now).busy = Busy::Fetching { part: f.part.clone(), have, size };
            (self.wake)();
        }).map_err(|e| (false, e))?;
        match sha256(&part) {
            Ok((sum, _)) if sum == f.sha256 => std::fs::rename(&part, self.file(&f.sha256)).map_err(|e| (false, e.to_string())),
            Ok(_) => {
                let _ = std::fs::remove_file(&part);
                Err((had > 0, "what came isn't the file that was published".into()))
            }
            Err(e) => Err((false, e.to_string())),
        }
    }

    /// A file that has no list of its own may have changed since it was looked up: what is out now, if it is another one.
    fn changed_since(&self, f: &Found) -> Option<Found> {
        let (_, from) = SOURCES.iter().find(|(g, from)| *g == f.part && matches!(from, From::File { .. }))?;
        if self.net.stopped() {
            return None;
        }
        let new = self.look(&f.part, from, &self.net.signed(&self.dir).ok()?).ok()?.pop().filter(|n| n.sha256 != f.sha256)?;
        let mut n = lock(&self.now);
        n.known.found.retain(|o| o.part != f.part);
        n.known.found.push(new.clone());
        n.known.before.push(f.sha256.clone());
        self.keep(&n.known);
        Some(new)
    }

    fn fetch_all(&self, files: &[Found]) {
        let mut error = None;
        for f in files {
            let r = self.fetch(f).or_else(|e| self.changed_since(f).map_or(Err(e), |f| self.fetch(&f)));
            {
                let mut n = lock(&self.now);
                n.failed.retain(|s| *s != f.sha256);
                if let Err(e) = r {
                    eprintln!("pogue-manager: {}: {e}", f.part);
                    n.failed.push(f.sha256.clone());
                    error = error.or(Some((group(&f.part).to_string(), e)));
                }
            }
            self.tidy();
            if self.net.stopped() {
                error = None;
                break;
            }
        }
        let mut n = lock(&self.now);
        n.error = error;
        n.busy = Busy::No;
    }
}

/// The lines of a list of downloads that are for these computers. Of several lines for the same thing the last that can be used
/// counts, so all are kept.
pub(crate) fn list(of: &str, text: &str) -> Vec<Found> {
    let mut out = Vec::new();
    for l in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = l.split_whitespace().collect();
        let [name, version, sum, min, from @ ..] = f.as_slice() else { continue };
        let part = match (of, *name) {
            ("dosbox-x", "dosbox-x") => "dosbox-x".to_string(),
            ("electron", "electron/x64") => "electron".to_string(),
            ("dosbox-x" | "electron", _) => continue,
            // no part of a runner: one of the files for the stations
            ("ps3", "firmware") => continue,
            (_, n) if n.ends_with("/arm64") => continue,
            (_, n) => format!("{of}/{n}"),
        };
        let from: Vec<String> = from.iter().filter(|u| u.starts_with("https://")).map(|u| u.to_string()).collect();
        let sum = sum.to_lowercase();
        if is_sum(&sum) && !from.is_empty() && is_name(&part) && is_version(version) {
            out.push(Found { part, version: version.to_string(), sha256: sum, min: min.to_string(), from });
        }
    }
    out
}

/// What a station with these parts lacks: Pogue itself last.
fn lacks(found: &[Found], parts: &[Part], pogue: &str) -> Vec<Found> {
    let wine = parts.iter().find(|p| p.name == "wine-pogue").map(|p| p.version.as_str()).unwrap_or("");
    let can = |f: &Found| match group(&f.part) {
        // wine-pogue's own number: "17" of "12.0-pogue17"
        "dosbox-x" | "electron" => wine.rsplit_once("-pogue").is_some_and(|(_, n)| !newer(&f.min, n)),
        _ => !newer(&f.min, pogue),
    };
    let mut out: Vec<Found> = parts.iter().filter_map(|p| {
        let f = found.iter().rfind(|f| f.part == p.name && can(f))?;
        (f.sha256 != p.sha256 && (p.version.is_empty() || newer(&f.version, &p.version))).then(|| f.clone())
    }).collect();
    let mut seen = BTreeSet::new();
    out.retain(|f| seen.insert(f.sha256.clone()));
    out.sort_by_key(|f| SOURCES.iter().position(|(g, _)| *g != "pogue" && *g == group(&f.part)).unwrap_or(usize::MAX));
    if out.len() > MOST_ITEMS {
        // the rest comes with the next one
        out.drain(MOST_ITEMS - 1..out.len() - 1);
    }
    out
}

/// A version as the owner reads it: without the name some begin with.
pub fn plain_version(v: &str) -> &str {
    let b = v.as_bytes();
    (0..b.len()).find(|&i| b[i].is_ascii_digit() && (i == 0 || b[i - 1] == b'-')).map_or(v.trim_start_matches('v'), |i| &v[i..])
}

/// This app's name for an update, the same for the same files.
fn name(files: &[Found]) -> String {
    let mut h = Sha256::new();
    files.iter().for_each(|f| h.update(&f.sha256));
    hex(&h.finalize())[..16].into()
}

/// How a station is with its updates.
#[derive(Clone, Debug, PartialEq)]
pub enum How {
    /// Not reachable, or not known yet.
    Unknown,
    /// Its Pogue is too old to be updated from here.
    ByHand,
    UpToDate,
    /// There is something for it.
    New,
    /// It has its turn after others.
    Queued,
    /// So many hundredths are there.
    Receiving(u8),
    Checking,
    /// There, and not to be installed yet.
    Ready,
    /// Somebody plays, or it belongs to a visitor.
    Waiting,
    /// It begins in a moment.
    Soon,
    Installing,
    Failed(Option<Why>, Option<String>),
}

impl How {
    pub fn text(&self) -> String {
        match self {
            How::Unknown => String::new(),
            How::ByHand => t!("Update Pogue there by hand first").into(),
            How::UpToDate => t!("Up to date").into(),
            How::New => t!("Update available").into(),
            How::Queued => t!("Update: waiting for its turn").into(),
            How::Receiving(percent) => t!("Receiving the update: {percent} %", percent),
            How::Checking => t!("Checking the update").into(),
            How::Ready => t!("Update ready to install").into(),
            How::Waiting => t!("Updates when the visitor has finished").into(),
            How::Soon => t!("Update is about to be installed").into(),
            How::Installing => t!("Installing the update…").into(),
            How::Failed(..) => t!("The update failed").into(),
        }
    }

    /// Why it failed.
    pub fn why(&self) -> Option<String> {
        let How::Failed(why, part) = self else { return None };
        let text = match why {
            Some(Why::NoRoom) => t!("There isn't enough room on the station's disk."),
            Some(Why::Disk) => t!("The station couldn't write to its disk."),
            Some(Why::WrongFile) => t!("A file arrived damaged. Try again."),
            Some(Why::DidNotStart) => t!("The new version didn't start, so the old one is back."),
            Some(Why::NotInstalled) => t!("It couldn't be installed. The old version is still there."),
            Some(Why::Older) => t!("The station has a newer version, or had this one before."),
            Some(Why::Busy) => t!("Another desk is updating this station."),
            _ => t!("The station didn't take it. Update Pogue there by hand."),
        };
        Some(match part {
            Some(p) => format!("{}: {text}", title(group(p))),
            None => text.into(),
        })
    }

    /// It is under way, and can be stopped.
    pub fn going(&self) -> bool {
        matches!(self, How::Queued | How::Receiving(_) | How::Checking | How::Ready | How::Waiting | How::Soon)
    }
}

impl Updates {
    pub fn open(dir: &Path, instead: Option<String>, wake: impl Fn() + Send + Sync + 'static) -> Updates {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("pogue-manager: {}: {e}", dir.display());
        }
        let known: Known = std::fs::read(dir.join("found.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let u = Updates(Arc::new(Inner { dir: dir.into(), net: Net::new(instead), now: Mutex::new(Now { known, ..Now::default() }), wake: Box::new(wake) }));
        u.0.tidy();
        u
    }

    fn start(&self, busy: Busy, what: impl FnOnce(&Inner) + Send + 'static) {
        {
            let mut n = lock(&self.0.now);
            if n.busy != Busy::No {
                return;
            }
            (n.busy, n.error) = (busy, None);
        }
        self.0.net.stop(false);
        let me = self.0.clone();
        std::thread::spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| what(&me))).is_err() {
                lock(&me.now).busy = Busy::No;
            }
            (me.wake)();
        });
    }

    /// Looks when it is time to, for what these stations have: once at each start too, when it is to be every day. `now` when
    /// the owner asks.
    pub fn look(&self, stations: &[View], often: Often, now: bool) {
        let mut groups: BTreeSet<String> = stations.iter().filter_map(|v| v.parts.as_ref()).flatten().map(|p| group(&p.name).to_string()).collect();
        groups.retain(|g| SOURCES.iter().any(|(s, _)| s == g));
        {
            let mut n = lock(&self.0.now);
            let age = crate::log::now() - n.known.looked;
            let had = if often == Often::Day { &n.since } else { &n.known.groups };
            let time = often.is_time(age) || often != Often::Never && !groups.is_subset(had);
            let wait = n.tried.is_some_and(|t| t.elapsed() < AGAIN) && n.error.is_some();
            if n.busy != Busy::No || groups.is_empty() || !(now || time && !wait) {
                return;
            }
            n.tried = Some(Instant::now());
        }
        self.start(Busy::Looking, move |i| i.look_all(&groups));
    }

    pub(crate) fn inner(&self) -> Arc<Inner> {
        self.0.clone()
    }
    /// Something is known of what is out: it was looked, or came from a station.
    pub fn knows(&self) -> bool {
        let n = lock(&self.0.now);
        n.known.looked > 0 || !n.known.found.is_empty()
    }

    pub fn fetch(&self, files: Vec<Found>) {
        self.start(Busy::Fetching { part: String::new(), have: 0, size: 0 }, move |i| i.fetch_all(&files));
    }
    pub fn stop(&self) {
        self.0.net.stop(true);
    }
    pub fn busy(&self) -> Busy {
        lock(&self.0.now).busy.clone()
    }
    pub fn error(&self) -> Option<String> {
        let (g, e) = lock(&self.0.now).error.clone()?;
        Some(if g.is_empty() { e } else { format!("{}: {e}", title(&g)) })
    }
    /// When it was looked last; None: never.
    pub fn looked(&self) -> Option<i64> {
        Some(lock(&self.0.now).known.looked).filter(|t| *t > 0)
    }

    /// What a station lacks.
    pub fn lacks(&self, v: &View) -> Vec<Found> {
        let (Some(parts), Some(s)) = (&v.parts, &v.status) else { return vec![] };
        lacks(&lock(&self.0.now).known.found, parts, &s.version)
    }

    /// The same without what couldn't be fetched.
    fn to_send(&self, v: &View) -> Vec<Found> {
        let mut all = self.lacks(v);
        let n = lock(&self.0.now);
        all.retain(|f| !n.failed.contains(&f.sha256));
        all
    }

    /// How large a file is, once it is here.
    pub fn size(&self, f: &Found) -> Option<u64> {
        lock(&self.0.now).here.iter().find(|h| h.0 == f.sha256).map(|h| h.1)
    }

    /// The update for a station: its name and files. None when it needs none, or not all of them are here yet.
    pub fn package(&self, v: &View) -> Option<(String, Vec<Package>)> {
        let files = self.to_send(v);
        let all: Option<Vec<Package>> = files.iter().map(|f| {
            let size = self.size(f)?;
            Some(Package { item: Item { part: f.part.clone(), version: f.version.clone(), size, sha256: f.sha256.clone() }, file: self.0.file(&f.sha256) })
        }).collect();
        all.filter(|a| !a.is_empty()).map(|a| (name(&files), a))
    }

    /// A station says that what came was damaged, or a file isn't here: the files are looked at again, and those that are no good
    /// are deleted, to be fetched again.
    pub fn doubt(&self) {
        self.start(Busy::Looking, |i| {
            let here = lock(&i.now).here.clone();
            for (sum, _) in here {
                if sha256(&i.file(&sum)).is_ok_and(|s| s.0 != sum) {
                    let _ = std::fs::remove_file(i.file(&sum));
                }
            }
            i.tidy();
            lock(&i.now).busy = Busy::No;
        });
    }

    /// Notes what an update consists of: once some of its parts are in place, a station lacks something else than was sent.
    pub fn sent(&self, id: &str, files: &[Package]) {
        let mut n = lock(&self.0.now);
        if n.known.sent.iter().any(|s| s.0 == id) {
            return;
        }
        n.known.sent.push((id.into(), files.iter().map(|f| f.item.sha256.clone()).collect()));
        let more = n.known.sent.len().saturating_sub(REMEMBERED);
        n.known.sent.drain(..more);
        self.0.keep(&n.known);
    }

    pub fn how(&self, v: &View) -> How {
        let Some(s) = v.status.as_ref().filter(|_| v.link == Link::Connected) else { return How::Unknown };
        if !v.updates() {
            return How::ByHand;
        }
        let Some(u) = &s.update else { return How::ByHand };
        let percent = |have: u64, size: u64| (have.min(size) * 100 / size.max(1)) as u8;
        // what it was given may have been overtaken by something newer
        let lacks = self.lacks(v);
        let files = self.to_send(v);
        let id = name(&files);
        let sent = lock(&self.0.now).known.sent.iter().find(|s| s.0 == u.plan).map(|s| s.1.clone()).unwrap_or_default();
        let of_it = |f: &Found| u.plan == id || sent.contains(&f.sha256);
        let overtaken = !v.sending && !lacks.is_empty() && !(!files.is_empty() && files.iter().all(of_it));
        // what failed is still lacking, and there is nothing newer in its place
        let failed = lacks.iter().any(|f| of_it(f) && u.part.as_ref().is_none_or(|p| *p == f.part));
        match u.step {
            Step::Installing => return How::Installing,
            Step::Checking | Step::Ready | Step::Waiting if overtaken => return How::New,
            Step::Receiving if v.sending && u.have > 0 => return How::Receiving(percent(u.have, u.size)),
            Step::Checking => return How::Checking,
            Step::Ready => return How::Ready,
            Step::Waiting if s.state == State::Free => return How::Soon,
            Step::Waiting => return How::Waiting,
            _ if v.sending => return How::Queued,
            _ => {}
        }
        if lacks.is_empty() {
            // nothing is known before it was looked
            return if self.knows() { How::UpToDate } else { How::Unknown };
        }
        match (&v.refused, u.step) {
            (Some((_, Why::Gone | Why::Overtaken)), _) => How::New,
            (Some((r, why)), _) if *r == id => How::Failed(Some(*why), None),
            (_, Step::Failed) if failed => How::Failed(u.why, u.part.clone()),
            _ => How::New,
        }
    }

    /// Whether there is something to stop at a station.
    pub fn stoppable(&self, v: &View) -> bool {
        let step = v.status.as_ref().filter(|_| v.link == Link::Connected).and_then(|s| s.update.as_ref()).map(|u| u.step);
        self.how(v).going() || matches!(step, Some(Step::Receiving | Step::Checking | Step::Ready | Step::Waiting))
    }

    /// An update that was on its way when this app was closed, or the station went away.
    pub fn broken_off(&self, v: &View) -> Option<(String, Vec<Package>)> {
        let u = v.status.as_ref().filter(|_| v.link == Link::Connected && v.updates() && !v.sending && v.refused.is_none())?.update.as_ref()?;
        if u.step != Step::Receiving {
            return None;
        }
        self.package(v).filter(|p| p.0 == u.plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("pogue-manager-look-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn put(&self, path: &str, data: &[u8]) {
            let p = self.0.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, data).unwrap();
            // what stands for the internet has its signed list
            if path.contains("github") {
                crate::signed::sign_folder(&self.0);
            }
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sum(b: &[u8]) -> String {
        hex(&Sha256::digest(b))
    }
    fn part(name: &str, version: &str) -> Part {
        Part { name: name.into(), version: version.into(), sha256: String::new() }
    }
    fn wait(u: &Updates) {
        let end = Instant::now() + Duration::from_secs(20);
        while u.busy() != Busy::No {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_release_whose_file_has_another_name() {
        let (new, old) = ("wine-pogue-x86_64.tar.xz", "wine-pogue-runner-x86_64.tar.xz");
        let From::Release { repo, files } = &SOURCES.iter().find(|s| s.0 == "wine-pogue").unwrap().1 else { panic!() };
        // (the last: one without its checksum)
        for (n, there, taken) in [(1, &[new][..], Some(new)), (2, &[old], Some(old)), (3, &[new, old], Some(old)), (4, &[], None)] {
            let d = Dir::new(&format!("named-{n}"));
            let mut assets = vec![serde_json::json!({ "name": new, "browser_download_url": "https://a/x" })];
            for f in there {
                d.put(&format!("a/{f}.sha256"), format!("{}  {f}\n", sum(f.as_bytes())).as_bytes());
                for f in [f.to_string(), format!("{f}.sha256")] {
                    assets.push(serde_json::json!({ "name": f, "browser_download_url": format!("https://a/{f}") }));
                }
            }
            if !there.is_empty() {
                assets.remove(0);
            }
            d.put("api.github.com/repos/geoffwoollams/wine-pogue/releases/latest", serde_json::json!({ "tag_name": "12.0-pogue21", "assets": assets }).to_string().as_bytes());
            let r = release(&Net::new(Some(d.0.display().to_string())), repo, files);
            assert_eq!(r.ok(), taken.map(|f| ("12.0-pogue21".into(), sum(f.as_bytes()), format!("https://a/{f}"))));
        }
    }

    #[test]
    fn what_a_station_lacks() {
        let s = |c: char| c.to_string().repeat(64);
        let text = format!("# a comment\nruntime v0.2 {} 0 https://a/1\nruntime v0.3 {} 0.5 https://a/2\nruntime/arm64 v0.4 {} 0 https://a/3\nbad v1 xyz 0 https://a/4\nplain v1 {} 0 http://a/5\npatches {} {} 0 https://a/6 https://b/6",
            s('1'), s('2').to_uppercase().replace('2', "A"), s('3'), s('4'), "c".repeat(40), s('5'));
        let l = list("ps2", &text);
        assert_eq!(l.iter().map(|f| f.part.as_str()).collect::<Vec<_>>(), ["ps2/runtime", "ps2/runtime", "ps2/patches"]);
        let have = [part("pogue", "0.4"), part("ps2/runtime", "v0.1"), part("ps2/patches", &"d".repeat(40)), part("psp/runtime", "")];
        let versions = |f: Vec<Found>| f.iter().map(|f| f.version[..4].to_string()).collect::<Vec<_>>();
        // the line this Pogue can use, and never an older one
        assert_eq!(versions(lacks(&l, &have, "0.4")), ["v0.2", "cccc"]);
        assert_eq!(versions(lacks(&l, &have, "0.5")), ["v0.3", "cccc"]);
        assert_eq!(versions(lacks(&l, &[part("ps2/runtime", "v0.4")], "0.5")), Vec::<String>::new());
        let mut all = vec![Found { part: "pogue".into(), version: "0.5".into(), sha256: s('9'), min: String::new(), from: vec![] }];
        all.extend(l);
        assert_eq!(lacks(&all, &have, "0.4").last().unwrap().part, "pogue");
        // its maker's own, and what is for wine-pogue 17 and later
        assert_eq!(list("ps3", &format!("firmware 4.93 {} 0 https://a/1", s('1'))), []);
        let d = list("dosbox-x", &format!("dosbox-x dosbox-x-2026.12.01-pogue4 {} 17 https://a/1\nelectron/x64 45.8.2 {} 0 https://a/2", s('1'), s('2')));
        assert_eq!(d.len(), 1);
        assert_eq!(lacks(&d, &[part("dosbox-x", ""), part("wine-pogue", "12.0-pogue16")], "1").len(), 0);
        assert_eq!(lacks(&d, &[part("dosbox-x", ""), part("wine-pogue", "12.0-pogue17")], "1").len(), 1);
    }

    #[test]
    fn looked_up_and_fetched_once() {
        let (d, net) = (Dir::new("here"), Dir::new("net"));
        let program = b"a program".repeat(50_000);
        net.put("api.github.com/repos/geoffwoollams/pogue/releases/latest", br#"{"tag_name":"v9.1","assets":[
            {"name":"pogue-x86_64","browser_download_url":"https://github.com/p"},{"name":"pogue-x86_64.sha256","browser_download_url":"https://github.com/p.sha256"}]}"#);
        net.put("github.com/p", &program);
        net.put("github.com/p.sha256", format!("{}  pogue-x86_64\n", sum(&program)).as_bytes());
        net.put("raw.githubusercontent.com/geoffwoollams/pogue-data/main/knownapps.json", b"{}");
        let u = Updates::open(&d.0, Some(net.0.display().to_string()), || ());
        let groups: BTreeSet<String> = ["pogue", "knownapps", "psp"].map(String::from).into();
        u.start(Busy::Looking, move |i| i.look_all(&groups));
        wait(&u);
        assert_eq!((u.error(), u.looked().is_some()), (None, true));
        let found = lock(&u.0.now).known.found.clone();
        assert_eq!(found.iter().map(|f| f.version.clone()).collect::<Vec<_>>(), ["9.1".to_string(), sum(b"{}")[..12].into()]);
        u.fetch(found.clone());
        wait(&u);
        assert_eq!((u.error(), u.size(&found[0])), (None, Some(program.len() as u64)));
        // it is still known after a start, and a file that isn't what was published is never kept
        net.put("github.com/p", b"something else");
        let u = Updates::open(&d.0, Some(net.0.display().to_string()), || ());
        assert_eq!(u.size(&found[0]), Some(program.len() as u64));
        std::fs::write(u.0.file(&found[0].sha256), b"damaged here").unwrap();
        u.doubt();
        wait(&u);
        assert_eq!(u.size(&found[0]), None);
        u.fetch(found.clone());
        wait(&u);
        assert!(u.error().unwrap().contains("isn't the file that was published"));
        assert_eq!(u.size(&found[0]), None);
        assert!(!d.0.join(format!("{}.part", found[0].sha256)).exists());
    }

    #[test]
    fn a_download_goes_on() {
        let d = Dir::new("resume");
        let data: Vec<u8> = (0..300_000u32).map(|i| (i / 3) as u8).collect();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let (asked, body) = (Arc::new(Mutex::new(vec![])), data.clone());
        let a = asked.clone();
        std::thread::spawn(move || {
            for (n, mut s) in l.incoming().flatten().enumerate() {
                let head: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let at = head.iter().find_map(|h| h.strip_prefix("Range: bytes=")?.strip_suffix('-')?.parse::<usize>().ok()).unwrap_or(0);
                a.lock().unwrap().push(at);
                let left = &body[at..];
                let first = if at > 0 { format!("206 Partial\r\nContent-Range: bytes {at}-{}/{}", body.len() - 1, body.len()) } else { "200 OK".into() };
                let _ = write!(s, "HTTP/1.1 {first}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", left.len());
                // the first time the line breaks
                let _ = s.write_all(if n == 0 { &left[..100_000] } else { left });
            }
        });
        let f = Found { part: "pogue".into(), version: "2".into(), sha256: sum(&data), min: String::new(), from: vec!["https://github.com/p".into()] };
        let u = Updates::open(&d.0, Some(format!("http://{addr}")), || ());
        lock(&u.0.now).known.found = vec![f.clone()];
        u.fetch(vec![f.clone()]);
        wait(&u);
        assert!(u.error().is_some() && u.size(&f).is_none());
        u.fetch(vec![f.clone()]);
        wait(&u);
        assert_eq!((u.error(), u.size(&f)), (None, Some(300_000)));
        assert_eq!(*asked.lock().unwrap(), [0, 100_000]);
    }

    /// A server that answers each request with this; `n` counts them.
    fn server(answer: impl Fn(usize, &str, &mut std::net::TcpStream) -> std::io::Result<()> + Send + Sync + 'static) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = format!("http://{}", l.local_addr().unwrap());
        let answer = Arc::new(answer);
        std::thread::spawn(move || for (n, mut s) in l.incoming().flatten().enumerate() {
            let answer = answer.clone();
            std::thread::spawn(move || {
                let head: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let _ = answer(n, &head.join("\n"), &mut s);
            });
        });
        a
    }
    fn one(sum: String) -> Found {
        Found { part: "pogue".into(), version: "2".into(), sha256: sum, min: String::new(), from: vec!["https://github.com/p".into()] }
    }

    #[test]
    fn a_list_that_drips() {
        let d = Dir::new("drip");
        let a = server(|_, _, s| {
            write!(s, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")?;
            loop { s.write_all(b"#")?; std::thread::sleep(Duration::from_millis(500)) }
        });
        let u = Updates::open(&d.0, Some(a), || ());
        u.start(Busy::Looking, |i| i.look_all(&["psp".to_string()].into()));
        std::thread::sleep(Duration::from_secs(2));
        u.stop();
        let t = Instant::now();
        while u.busy() != Busy::No && t.elapsed() < Duration::from_secs(8) { std::thread::sleep(Duration::from_millis(50)); }
        assert_eq!(u.busy(), Busy::No);
    }

    #[test]
    fn wrong_ranges_endless_lists_and_redirects() {
        let d = Dir::new("ranges");
        let data = b"0123456789".repeat(1000);
        let f = one(sum(&data));
        for kind in 0..5 {
            let body = data.clone();
            let a = server(move |_, head, s| {
                let r = head.contains("Range:");
                match kind {
                    0 if r => write!(s, "HTTP/1.1 206 P\r\nContent-Range: bytes 0-9/10\r\nContent-Length: 10\r\n\r\n0123456789"),
                    1 if r => write!(s, "HTTP/1.1 416 No\r\nContent-Length: 0\r\n\r\n"),
                    2 if r => write!(s, "HTTP/1.1 206 P\r\nContent-Range: bytes 500-/x\r\nContent-Length: 18446744073709551615\r\n\r\n"),
                    3 => write!(s, "HTTP/1.1 302 F\r\nLocation: /github.com/p\r\nContent-Length: 0\r\n\r\n"),
                    _ => { write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?; s.write_all(&body) }
                }
            });
            let u = Updates::open(&d.0, Some(a), || ());
            lock(&u.0.now).known.found = vec![f.clone()];
            // longer than it should be, and wrong
            std::fs::write(d.0.join(format!("{}.part", f.sha256)), vec![1; if kind == 4 { 50_000 } else { 500 }]).unwrap();
            let t = Instant::now();
            u.fetch(vec![f.clone()]);
            wait(&u);
            assert_eq!(u.size(&f).is_some(), kind != 2 && kind != 3, "{kind}: {:?}", u.error());
            assert!(t.elapsed() < Duration::from_secs(10));
            let _ = std::fs::remove_file(u.0.file(&f.sha256));
        }
        let a = server(|_, _, s| { write!(s, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")?; loop { s.write_all(&[b'#'; 1 << 16])? } });
        let u = Updates::open(&d.0, Some(a), || ());
        u.start(Busy::Looking, |i| i.look_all(&["psp".to_string()].into()));
        wait(&u);
        assert!(u.error().unwrap().contains("too long"));
    }

    #[test]
    fn versions_as_they_are_read() {
        for (v, r) in [("0.5.0", "0.5.0"), ("v0.2.0", "0.2.0"), ("12.0-pogue17", "12.0-pogue17"), ("some-name-2026.12.01-pogue4", "2026.12.01-pogue4"), ("android13-pogue2", "android13-pogue2")] {
            assert_eq!(plain_version(v), r);
        }
    }

    /// The list of games is replaced between looking and fetching; and a file that can't be had doesn't hold up the others.
    #[test]
    fn changed_since_it_was_looked_up() {
        let (d, net) = (Dir::new("changed"), Dir::new("changed-net"));
        let list = "raw.githubusercontent.com/geoffwoollams/pogue-data/main/knownapps.json";
        net.put(list, b"[1]");
        let u = Updates::open(&d.0, Some(net.0.display().to_string()), || ());
        u.start(Busy::Looking, |i| i.look_all(&["knownapps".to_string()].into()));
        wait(&u);
        let old = lock(&u.0.now).known.found.clone();
        net.put(list, b"[1, 2]");
        let gone = Found { part: "psp/runtime".into(), version: "2".into(), sha256: sum(b"gone"), min: "0".into(), from: vec!["https://github.com/gone".into()] };
        lock(&u.0.now).known.found.push(gone.clone());
        u.fetch(vec![gone.clone(), old[0].clone()]);
        wait(&u);
        let now = lock(&u.0.now).known.found.clone();
        assert_eq!(now.iter().find(|f| f.part == "knownapps").and_then(|f| u.size(f)), Some(6));
        assert_eq!(u.error().unwrap(), "PSP: the file isn't there");
        assert_eq!(lock(&u.0.now).failed, [gone.sha256]);
    }
    #[test]
    fn the_second_place_has_the_list_of_games() {
        let (d, net) = (Dir::new("second"), Dir::new("second-net"));
        let first = "raw.githubusercontent.com/geoffwoollams/pogue-data/main";
        let second = net.0.join("raw.githubusercontent.com/geoffwoollams/pogue/main/backup");
        net.put(&format!("{first}/knownapps.json"), b"[1]");
        let u = Updates::open(&d.0, Some(net.0.display().to_string()), || ());
        u.start(Busy::Looking, |i| i.look_all(&["knownapps".to_string()].into()));
        wait(&u);
        let found = lock(&u.0.now).known.found.clone();
        assert_eq!(found[0].from.len(), 2);
        // the first place is gone, with its list
        std::fs::create_dir_all(&second).unwrap();
        std::fs::rename(net.0.join(first).join("signed.txt"), second.join("signed.txt")).unwrap();
        std::fs::remove_dir_all(net.0.join(first)).unwrap();
        std::fs::write(second.join("knownapps.json"), b"[1]").unwrap();
        std::fs::remove_file(u.0.file(&found[0].sha256)).unwrap();
        u.0.tidy();
        u.fetch(found.clone());
        wait(&u);
        assert_eq!((u.error(), u.size(&found[0])), (None, Some(3)));
        // neither place gives a list: what the kept one has stays, and it says that it couldn't look
        std::fs::remove_file(second.join("signed.txt")).unwrap();
        let looked = u.looked();
        lock(&u.0.now).known.looked = 1;
        u.start(Busy::Looking, |i| i.look_all(&["knownapps".to_string()].into()));
        wait(&u);
        assert!(looked.is_some() && u.error().is_some() && u.looked() == Some(1));
        assert_eq!(lock(&u.0.now).known.found, found);
        // and a release that the kept list doesn't name isn't "nothing new"
        let signed = u.0.net.signed(&d.0).ok().unwrap();
        assert!(matches!(named(("9".into(), "0".repeat(64), "https://x/y".into()), &signed, "pogue"), Err(Failed::Other(_))));
    }

    #[test]
    fn an_odd_line_is_left_out() {
        let s = |c: char| c.to_string().repeat(64);
        let l = list("ps2", &format!("runtime v0.3 {} 0 https://a/1\npatches 2026~12 {} 0 https://a/2\n../x 1 {} 0 https://a/3\na\u{202e}b 1 {} 0 https://a/4", s('1'), s('2'), s('3'), s('4')));
        assert_eq!(l.iter().map(|f| f.part.as_str()).collect::<Vec<_>>(), ["ps2/runtime", "ps2/../x"]);
    }
}
