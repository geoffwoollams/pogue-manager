//! New versions of this app: looked up on GitHub, and put in its place once somebody here says yes.
use crate::net::{Failed, Net};
use crate::fonts::Weight;
use crate::updates::{lock, release};
use crate::{theme, App, NAME};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::update::{newer, sha256};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The version this is.
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Where people read about a new one.
const PAGE: &str = "https://github.com/geoffwoollams/pogue-manager/releases/latest";
/// Nothing larger is taken.
const LARGEST: u64 = 1 << 29;
/// After it didn't work.
const AGAIN: Duration = Duration::from_secs(1800);

/// How often new versions are looked for, of this app and for the stations.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Often {
    #[default]
    Day,
    Week,
    /// Only when somebody asks.
    Never,
}
impl Often {
    pub const ALL: [Often; 3] = [Often::Day, Often::Week, Often::Never];
    pub fn text(self) -> &'static str {
        match self {
            Often::Day => t!("Every day"),
            Often::Week => t!("Every week"),
            Often::Never => t!("Only when I ask"),
        }
    }
    /// Whether it is time again, so many seconds after the last time.
    pub fn is_time(self, age: i64) -> bool {
        match self {
            Often::Day => !(0..24 * 3600).contains(&age),
            Often::Week => !(0..7 * 24 * 3600).contains(&age),
            Often::Never => false,
        }
    }
}

/// A version that is out.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Found {
    pub version: String,
    sha256: String,
    from: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Known {
    looked: i64,
    found: Option<Found>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub enum Step {
    #[default]
    Idle,
    Looking,
    /// Bytes that are here, and of how many when that is known.
    Fetching(u64, u64),
    /// It is in place: the app has to start again.
    Ready,
}

#[derive(Default)]
struct Now {
    known: Known,
    step: Step,
    /// Why it couldn't be looked for.
    unknown: Option<String>,
    /// Why it couldn't be put in place.
    error: Option<String>,
    tried: Option<Instant>,
    /// It was looked for since the start.
    since: bool,
}

struct Inner {
    /// What is known, for the next start.
    file: PathBuf,
    /// The program that is replaced; None when this one can't be.
    program: Option<PathBuf>,
    net: Net,
    now: Mutex<Now>,
    wake: Box<dyn Fn() + Send + Sync>,
}

pub struct Itself {
    inner: Arc<Inner>,
    /// The version that isn't mentioned again before the next start.
    hidden: Option<String>,
    /// What is to be started once this one has ended.
    next: Arc<OnceLock<PathBuf>>,
}

/// This program's file, unless it is one that was just built.
pub fn program() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?;
    let built = |d: &Path| std::fs::read_to_string(d.join("app/Cargo.toml")).is_ok_and(|t| t.contains("name = \"pogue-manager\""));
    (!p.ancestors().any(built)).then_some(p)
}

/// Where the new one is put together: beside the program, to take its place in one go.
fn beside(program: &Path) -> PathBuf {
    program.with_file_name(".pogue-manager.new")
}

/// A new file there that only this user can touch, in the place of what an earlier try left. Whatever else lies there, a link
/// to another file for one, is neither followed nor written to.
fn begin(new: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if let Ok(m) = std::fs::symlink_metadata(new) {
        // this user's, by whose this program is while it runs or whose the folder is
        let whose = |p: &Path| p.metadata().ok().map(|m| m.uid());
        if m.is_file() && [whose(Path::new("/proc/self")), new.parent().and_then(whose)].contains(&Some(m.uid())) {
            std::fs::remove_file(new)?;
        }
    }
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o700).open(new)
}

/// Whether the program starts, and says that it is this version.
fn says(program: &Path, version: &str) -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(20);
    let mut child = loop {
        match Command::new(program).arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            // just written: something else that is being started may have it open for a moment
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            r => break r.map_err(|e| e.to_string())?,
        }
    };
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the new version doesn't start".into()); // not translated: a reason, as all of them
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let is = String::from_utf8_lossy(&out.stdout).trim() == format!("pogue-manager {version}");
    if is { Ok(()) } else { Err("the new version doesn't start".into()) } // not translated: a reason
}

impl Inner {
    /// What is out for this kind of computer, and named by the signed list.
    fn out(&self) -> Result<(String, String, String), Failed> {
        let r = release(&self.net, "pogue-manager", &[&format!("pogue-manager-{}", std::env::consts::ARCH)])?;
        let signed = self.net.signed(self.file.parent().unwrap_or(Path::new(".")))?;
        crate::updates::named(r, &signed, "pogue-manager")
    }

    fn look(&self) {
        let r = self.out();
        let mut n = lock(&self.now);
        n.step = Step::Idle;
        match r {
            Ok((version, sha256, from)) => n.known.found = Some(Found { version, sha256, from }),
            // none is out for this kind of computer
            Err(Failed::Nothing) => n.known.found = None,
            Err(Failed::Other(e)) => {
                eprintln!("pogue-manager: a new version of this app: {e}");
                n.unknown = Some(e);
                return;
            }
        }
        (n.known.looked, n.since) = (crate::log::now(), true);
        let kept = serde_json::to_vec_pretty(&n.known).map_err(|e| e.to_string()).and_then(|d| crate::write_whole(&self.file, &d).map_err(|e| e.to_string()));
        if let Err(e) = kept {
            eprintln!("pogue-manager: what is new couldn't be kept: {e}");
        }
    }

    /// What is known of the version somebody said yes to may be old: what is out now. None when that is another version, which
    /// has to be asked about.
    fn still(&self, f: Found) -> Option<Found> {
        match self.out() {
            Ok((version, sha256, from)) => {
                let now = Found { version, sha256, from };
                lock(&self.now).known.found = Some(now.clone());
                (now.version == f.version).then_some(now)
            }
            Err(_) => Some(f),
        }
    }

    fn put_in_place(&self, f: &Found, program: &Path) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;
        let no = |e: std::io::Error| e.to_string();
        let new = beside(program);
        let all = (|| {
            // nothing of an earlier try is built on
            let out = begin(&new).map_err(no)?;
            let made = out.try_clone().map_err(no)?;
            self.net.download_into(&f.from, out, &new, LARGEST, &mut |have, size| {
                lock(&self.now).step = Step::Fetching(have, size);
                (self.wake)();
            })?;
            if sha256(&new).map_err(no)?.0 != f.sha256 {
                return Err("what came isn't the file that was published".into()); // not translated: a reason
            }
            made.set_permissions(std::fs::Permissions::from_mode(0o755)).map_err(no)?;
            drop(made);
            says(&new, &f.version)?;
            if self.net.stopped() {
                return Err("stopped".into()); // not translated: isn't shown
            }
            std::fs::rename(&new, program).map_err(no)
        })();
        if all.is_err() {
            let _ = std::fs::remove_file(&new);
        }
        all
    }
}

impl Itself {
    pub fn open(file: PathBuf, instead: Option<String>, program: Option<PathBuf>, wake: impl Fn() + Send + Sync + 'static) -> Itself {
        // of one that was ended while it came
        if let Some(p) = &program {
            let _ = std::fs::remove_file(beside(p));
        }
        let known = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let inner = Inner { file, program, net: Net::for_program(instead), now: Mutex::new(Now { known, ..Now::default() }), wake: Box::new(wake) };
        Itself { inner: Arc::new(inner), hidden: None, next: Arc::default() }
    }

    fn start(&self, step: Step, what: impl FnOnce(&Inner) + Send + 'static) {
        {
            let mut n = lock(&self.inner.now);
            if n.step != Step::Idle {
                return;
            }
            (n.step, n.error, n.unknown) = (step, None, None);
        }
        self.inner.net.stop(false);
        let me = self.inner.clone();
        std::thread::spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| what(&me))).is_err() {
                lock(&me.now).step = Step::Idle;
            }
            (me.wake)();
        });
    }

    /// Looks when it is time to; `now` when somebody asks.
    pub fn look(&self, often: Often, now: bool) {
        {
            let mut n = lock(&self.inner.now);
            let time = often.is_time(crate::log::now() - n.known.looked) || often == Often::Day && !n.since;
            let wait = n.tried.is_some_and(|t| t.elapsed() < AGAIN);
            if n.step != Step::Idle || !(now || time && !wait) {
                return;
            }
            n.tried = Some(Instant::now());
        }
        self.start(Step::Looking, Inner::look);
    }

    /// A version that is newer than this one.
    pub fn new(&self) -> Option<Found> {
        lock(&self.inner.now).known.found.clone().filter(|f| newer(&f.version, VERSION))
    }
    /// The same, for as long as nobody has closed the line about it.
    fn told(&self) -> Option<Found> {
        self.new().filter(|f| self.hidden.as_ref() != Some(&f.version))
    }
    pub fn step(&self) -> Step {
        lock(&self.inner.now).step.clone()
    }
    pub fn error(&self) -> Option<String> {
        lock(&self.inner.now).error.clone()
    }
    pub fn unknown(&self) -> Option<String> {
        lock(&self.inner.now).unknown.clone()
    }
    /// When it was looked last; None: never.
    pub fn looked(&self) -> Option<i64> {
        Some(lock(&self.inner.now).known.looked).filter(|t| *t > 0)
    }

    /// Whether this app can be replaced: something can be written beside it.
    pub fn can(&self) -> bool {
        // it is being written already
        if matches!(self.step(), Step::Fetching(..) | Step::Ready) {
            return true;
        }
        let Some(new) = self.inner.program.as_deref().map(beside) else { return false };
        let can = begin(&new).is_ok();
        if can {
            let _ = std::fs::remove_file(new);
        }
        can
    }

    /// Fetches it, and puts it in the place of this one.
    pub(crate) fn fetch(&self, f: Found) {
        self.start(Step::Fetching(0, 0), move |i| {
            let Some(program) = &i.program else { return lock(&i.now).step = Step::Idle };
            let r = match i.still(f) {
                Some(f) => i.put_in_place(&f, program),
                None => return lock(&i.now).step = Step::Idle,
            };
            let mut n = lock(&i.now);
            n.step = if r.is_ok() { Step::Ready } else { Step::Idle };
            n.error = r.err().filter(|_| !i.net.stopped()).inspect(|e| eprintln!("pogue-manager: the new version: {e}"));
        });
    }

    pub fn next(&self) -> Arc<OnceLock<PathBuf>> {
        self.next.clone()
    }
}

impl App {
    /// Looks for a new version of this app when it is time to, and makes way for one that is in place.
    pub(crate) fn go_on_with_itself(&mut self, ctx: &egui::Context) {
        self.itself.look(self.settings.look, false);
        if self.itself.step() == Step::Ready {
            self.own.hear();
        }
        // what would be lost is finished first, and nobody is interrupted in another window
        let busy = self.backups.busy() || self.saving.is_some() || self.working.is_some() || !self.deleting.is_empty() || self.placing.is_some() || self.own.busy()
            || self.library.going() || self.games.adding() > 0 || self.updates.busy() != crate::updates::Busy::No
            || !matches!(self.dialog, None | Some(crate::dialogs::Dialog::Itself { .. }));
        if let (Step::Ready, false, Some(program)) = (self.itself.step(), busy, &self.itself.inner.program) {
            let _ = self.itself.next.set(program.clone());
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// The line that says a new version of this app is out.
    pub(crate) fn itself_line(&mut self, ui: &mut Ui, can_close: bool) {
        let found = if can_close { self.itself.told() } else { self.itself.new() };
        let Some(f) = found else { return };
        ui.horizontal(|ui| {
            if can_close && ui.small_button("×").clicked() {
                self.itself.hidden = Some(f.version.clone());
            }
            ui.label(RichText::new(t!("{app} {version} is available.", app = NAME, version = f.version)).bold());
            if theme::colored(ui, true, theme::FOCUS, RichText::new(t!("Update…")), egui::Vec2::ZERO).clicked() {
                let d = crate::dialogs::Dialog::Itself { can: self.itself.can() };
                // from the window with the updates, or from none
                if self.dialog.is_none() && can_close { self.dialog = Some(d) } else { self.next = Some(d) }
            }
        });
    }
    pub(crate) fn itself_told(&self) -> bool {
        self.itself.told().is_some()
    }

    /// The question; true once it is done with.
    pub(crate) fn itself_dialog(&mut self, ui: &mut Ui, can: bool) -> bool {
        ui.label(RichText::new(t!("Update {app}?", app = NAME)).title().size(theme::HEADING));
        let Some(f) = self.itself.new() else { return true };
        let para = |ui: &mut Ui, t: String| crate::dialogs::para(ui, t);
        para(ui, t!("Version {version} is out. This is {current}.", version = f.version, current = VERSION));
        let mut done = false;
        match self.itself.step() {
            Step::Fetching(have, size) => {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let part = if size > 0 { have as f32 / size as f32 } else { 0.0 };
                    ui.add(theme::counted(part).desired_width(260.0).text(crate::dialogs::megabytes(have)));
                    if ui.button(t!("Stop")).clicked() {
                        self.itself.inner.net.stop(true);
                        done = true;
                    }
                });
            }
            Step::Ready => para(ui, t!("The new version starts as soon as everything else is finished.").into()),
            _ if self.backups.is_before_update() => {
                para(ui, t!("A backup is made first. Then the new version is downloaded.").into());
                self.backup_progress(ui);
            }
            step => {
                para(ui, if can { t!("The new version is downloaded and checked. Then this app closes and opens again. The stations go on meanwhile.") } else { t!("This app can't replace its own file here. Download the new version from its page, and start that one from now on.") }.into());
                if let Some(error) = self.itself.error() {
                    ui.add(egui::Label::new(RichText::new(t!("It didn't work: {error}", error)).color(theme::warn(ui))).wrap());
                }
                let unsaved = self.backups.failed_before_update().map(Into::<String>::into);
                if let Some(error) = &unsaved {
                    ui.add(egui::Label::new(RichText::new(t!("The backup didn't work: {error}", error)).color(theme::warn(ui))).wrap());
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let size = egui::vec2(120.0, theme::HIGH);
                    let yes = if unsaved.is_some() { t!("Update without a backup") } else { t!("Yes, update") };
                    if can && theme::colored(ui, step == Step::Idle, theme::PLAY, RichText::new(yes).bold(), size).clicked() {
                        self.update_itself(ui.ctx(), f);
                    }
                    let no = ui.add(egui::Button::new(t!("Not now")).min_size(egui::vec2(100.0, theme::HIGH)));
                    if ui.memory(|m| m.focused()).is_none() {
                        no.request_focus();
                    }
                    done = no.clicked();
                    if ui.button(t!("What is new")).on_hover_text(PAGE).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(PAGE));
                    }
                });
            }
        }
        done
    }
    /// What `main` starts once the window is closed, if anything.
    pub fn next(&self) -> Arc<OnceLock<PathBuf>> {
        self.itself.next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_often() {
        const HOUR: i64 = 3600;
        for (often, age, time) in [(Often::Day, 23 * HOUR, false), (Often::Day, 24 * HOUR, true), (Often::Week, 167 * HOUR, false), (Often::Week, 168 * HOUR, true),
            // the clock was put back
            (Often::Day, -1, true), (Often::Week, -1, true), (Often::Never, i64::MAX, false), (Often::Never, -1, false)] {
            assert_eq!(often.is_time(age), time, "{often:?} {age}");
        }
    }

    #[test]
    fn only_what_is_published_and_starts() {
        let d = std::env::temp_dir().join(format!("pogue-manager-itself-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("net/github.com")).unwrap();
        let program = d.join("program");
        std::fs::write(&program, "old").unwrap();
        let me = Itself::open(d.join("itself.json"), Some(d.join("net").display().to_string()), Some(program.clone()), || ());
        assert!(me.can());
        let good = "#!/bin/sh\necho pogue-manager 99.1\n";
        for (what, text, sum_of, right) in [("another file", good, "x", false), ("another version", "#!/bin/sh\necho pogue-manager 98\n", "", false), ("no program", "x", "", false), ("the right one", good, "", true)] {
            std::fs::write(d.join("net/github.com/f"), text).unwrap();
            std::fs::write(d.join("sum"), if sum_of.is_empty() { text } else { sum_of }).unwrap();
            let f = Found { version: "99.1".into(), sha256: sha256(&d.join("sum")).unwrap().0, from: "https://github.com/f".into() };
            assert_eq!(me.inner.put_in_place(&f, &program).is_ok(), right, "{what}");
            assert_eq!(std::fs::read_to_string(&program).unwrap(), if right { good } else { "old" }, "{what}");
            assert!(!beside(&program).exists());
        }
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(program.metadata().unwrap().permissions().mode() & 0o777, 0o755);
        // a link that somebody laid where the new one is put together isn't written through
        std::fs::write(d.join("other"), "theirs").unwrap();
        std::os::unix::fs::symlink(d.join("other"), beside(&program)).unwrap();
        let f = Found { version: "99.1".into(), sha256: sha256(&program).unwrap().0, from: "https://github.com/f".into() };
        assert!(begin(&beside(&program)).is_err());
        assert_eq!(me.inner.put_in_place(&f, &program).ok(), None);
        assert_eq!((std::fs::read_to_string(d.join("other")).unwrap().as_str(), std::fs::read_to_string(&program).unwrap().as_str()), ("theirs", good));
        // and this app comes over a plain connection from this computer only
        for (from, may) in [("http://192.0.2.1:8000", false), ("http://localhost.example.org", false), ("http://127.0.0.1:1", true), ("http://[::1]:1/", true), ("http://localhost:1", true)] {
            let refused = matches!(Net::for_program(Some(from.into())).get("https://github.com/f", 0), Err(Failed::Other(e)) if e == "not an https address");
            assert_eq!(!refused, may, "{from}");
        }
        let _ = std::fs::remove_dir_all(d);
    }
}
