//! Backups of everything the app keeps, but for games, shaders and what can be downloaded again: by hand, and by themselves once a
//! day while the app is open.
pub mod dialog;
mod make;
mod pack;
pub mod restore;

use crate::dialogs::megabytes;
use crate::itself::Found;
use crate::{log, theme, App};
use chrono::{DateTime, Duration as Span, NaiveTime, TimeZone};
use eframe::egui::{self, RichText, Ui};
use make::Made;
use pack::{Bad, Far, Key, Station};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Where the files of one that is being made are held.
const TMP: &str = "backup-tmp";
/// Where one lies that takes its place at the next start, or a customer who is taken back.
const RESTORING: &str = "restoring";
const BRINGING: &str = "bringing-back";
/// And what was here before.
const BEFORE: &str = "before-restore-";

/// After the start, one that was missed waits for so long: the stations say their settings first.
const SETTLED: Duration = Duration::from_secs(60);
/// After it didn't work.
const AGAIN: Duration = Duration::from_secs(900);

/// Whether this file of the app's folder belongs in a backup. `own`: so do the owner's own files for consoles' games. What is new in the
/// folder does, unless it is named here.
pub fn is_ours(path: &str, own: bool) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    if path.contains('\0') || parts.iter().any(|p| matches!(*p, "" | "." | "..")) {
        return false;
    }
    let unfinished = |p: &str| [".part", ".new", ".damaged", ".broken"].iter().any(|e| p.ends_with(e));
    if parts.last().is_some_and(|p| unfinished(p)) {
        return false;
    }
    match parts[0] {
        // games, shaders, and what is downloaded
        "games" | "shaders" | "updates" | "pulled" | "installing" | "pogue" | "signed.txt" | "itself.json" => false,
        "files" => parts.len() == 2 && parts[1] == "files.json" || own && parts.len() > 2 && parts[1] == "own",
        // what is only there for a while, or made anew
        "lock" | "pogue-manager" | "bell.wav" | "bell-quiet.wav" | "taking-in" | TMP | RESTORING | BRINGING => false,
        // (what is just being fetched from a station)
        "customers" => parts.len() < 4 || !parts[2].starts_with("in-"),
        p => !p.starts_with(BEFORE),
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
struct Last {
    /// When it was begun, in seconds since 1970; 0: never.
    at: i64,
    bytes: u64,
    damaged: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
struct Kept {
    auto: bool,
    /// In minutes after midnight.
    at: u32,
    folders: [Option<PathBuf>; 2],
    /// The last one in each of them that worked.
    last: [Last; 2],
    own: bool,
    clean: bool,
    days: u32,
    weeks: u32,
    before_update: bool,
    /// Of the password.
    key: Option<Key>,
    /// The stations as they were last time, for those that can't be reached the next.
    stations: HashMap<String, Station>,
}
impl Default for Kept {
    fn default() -> Self {
        Kept { auto: false, at: 5 * 60, folders: [None, None], last: Default::default(), own: true, clean: true, days: 7, weeks: 4, before_update: true, key: None, stations: HashMap::new() }
    }
}

/// Whether it is time for one: the last was begun before the time of day that came last.
fn is_due<T: TimeZone>(last: i64, at: u32, now: &DateTime<T>) -> bool {
    let time = NaiveTime::from_hms_opt(at / 60 % 24, at % 60, 0).unwrap_or_default();
    let on = |day: chrono::NaiveDate| {
        let t = day.and_time(time);
        // in the hour that is left out in spring: an hour later
        let tz = now.timezone();
        tz.from_local_datetime(&t).earliest().or_else(|| tz.from_local_datetime(&(t + Span::hours(1))).earliest()).map(|t| t.timestamp())
    };
    let (today, now) = (now.date_naive(), now.timestamp());
    let came = [Some(today), today.pred_opt()].into_iter().flatten().filter_map(on).find(|t| *t <= now);
    // (or the clock was put back)
    came.is_some_and(|c| last < c) || last > now + 3600
}

#[derive(Clone, PartialEq)]
enum Why {
    Auto,
    Asked,
    Update,
    File,
}

struct Job {
    why: Why,
    began: i64,
    far: Arc<Far>,
    rx: Receiver<Vec<(usize, Result<Made, Bad>)>>,
}

pub struct Backups {
    dir: PathBuf,
    file: PathBuf,
    kept: Kept,
    job: Option<Job>,
    /// Why the last one in each folder didn't work.
    errors: [Option<String>; 2],
    tried: [Option<Instant>; 2],
    /// The line about that was closed.
    hidden: bool,
    opened: Instant,
    settled: Duration,
    /// This program, to start it again.
    program: Option<PathBuf>,
    /// The version that is fetched once there is a backup; why there is none.
    update: Option<Found>,
    no_backup: Option<String>,
}

fn text_of(e: &Bad, folder: &Path) -> String {
    match e {
        Bad::Disk(x) if x.kind() == std::io::ErrorKind::NotFound => t!("{folder} isn't there. Is the drive plugged in?", folder = folder.display()),
        e => e.text(),
    }
}

impl Backups {
    /// `test`: one that is due doesn't wait.
    pub fn open(dir: &Path, test: bool) -> Backups {
        for d in [TMP, BRINGING] {
            let _ = std::fs::remove_dir_all(dir.join(d));
        }
        let file = dir.join("backup.json");
        let kept = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                eprintln!("pogue-manager: {}: {e}", file.display());
                let _ = std::fs::rename(&file, file.with_extension("damaged"));
                Kept::default()
            }),
            Err(_) => Kept::default(),
        };
        Backups {
            dir: dir.into(), file, kept, job: None, errors: [None, None], tried: [None, None], hidden: false, opened: Instant::now(),
            settled: if test { Duration::ZERO } else { SETTLED }, program: std::env::current_exe().ok(), update: None, no_backup: None,
        }
    }

    fn save(&self) -> Result<(), String> {
        crate::web::write(&self.file, &serde_json::to_vec_pretty(&self.kept).map_err(|e| e.to_string())?)
    }
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn has_folder(&self) -> bool {
        self.kept.folders.iter().any(Option::is_some)
    }
    /// The newest, in whichever folder.
    fn last(&self) -> Option<&Last> {
        self.kept.last.iter().zip(&self.kept.folders).filter(|(l, f)| l.at > 0 && f.is_some()).map(|x| x.0).max_by_key(|l| l.at)
    }
    /// A line about them, for the settings and for phones.
    pub fn in_short(&self) -> String {
        if let Some(error) = self.error() {
            return t!("The last backup didn't work: {error}", error);
        }
        match self.last() {
            Some(l) => t!("Last backup: {time}, {size}", time = log::time(l.at), size = megabytes(l.bytes)),
            None if self.kept.auto => t!("No backup has been made yet.").into(),
            None => t!("Automatic backups are off.").into(),
        }
    }
    fn error(&self) -> Option<&str> {
        self.errors.iter().zip(&self.kept.folders).find_map(|(e, f)| e.as_deref().filter(|_| f.is_some()))
    }
    /// Whether the line about one that didn't work is to be seen.
    pub fn told(&self) -> bool {
        !self.hidden && self.error().is_some()
    }
    pub fn is_before_update(&self) -> bool {
        self.update.is_some()
    }
    pub fn failed_before_update(&self) -> Option<&str> {
        self.no_backup.as_deref()
    }

    /// From now on they go there.
    fn set_folder(&mut self, n: usize, to: Option<PathBuf>, desk: &str) -> Result<(), String> {
        if let Some(p) = &to {
            let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.into());
            if real(p).starts_with(real(&self.dir)) {
                return Err(t!("Choose a folder outside of this app's own.").into());
            }
            if self.kept.folders[1 - n].as_ref().is_some_and(|o| real(o) == real(p)) {
                return Err(t!("The other backups go there already.").into());
            }
            // made here and never later: when it is missing then, the drive is
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(make::folder(p, desk)).map_err(|e| e.to_string())?;
        }
        let before = self.kept.clone();
        self.kept.folders[n] = to;
        self.kept.last[n] = Last::default();
        self.kept.auto &= self.has_folder();
        if let Err(e) = self.save() {
            self.kept = before;
            return Err(e);
        }
        (self.errors[n], self.tried[n]) = (None, None);
        Ok(())
    }
}

impl App {
    fn desk(&self) -> String {
        crate::hex(&self.console.key())
    }

    /// Begins one, to the folders with these numbers, or to a file.
    fn back_up(&mut self, ctx: &egui::Context, why: Why, which: Vec<usize>, file: Option<PathBuf>) {
        if self.backups.job.is_some() || which.is_empty() && file.is_none() {
            return;
        }
        let stations = make::stations(&self.stations, &self.backups.kept.stations);
        self.backups.kept.stations = stations.iter().map(|s| (s.key.clone(), s.clone())).collect();
        let (b, desk, now) = (&mut self.backups, crate::hex(&self.console.key()), chrono::Local::now());
        for n in &which {
            b.tried[*n] = Some(Instant::now());
        }
        let (k, dir, copies, far) = (b.kept.clone(), b.dir.clone(), self.console.copies(), Arc::new(Far::default()));
        let (progress, wake, began) = (far.clone(), ctx.clone(), now.timestamp());
        let rx = crate::later(move || {
            let key = k.key.as_ref();
            let mut out = vec![];
            // each folder by itself: one that isn't there doesn't keep the other from its backup
            let mut ready = vec![];
            for n in which {
                let Some(f) = k.folders[n].as_ref().map(|f| make::folder(f, &desk)) else { continue };
                match make::prepare(&f, key, now.date_naive()) {
                    Ok(there) => ready.push((n, f, there)),
                    Err(e) => out.push((n, Err(e.into()))),
                }
            }
            let wanted = |sum: &str| file.is_some() || {
                let name = pack::stored(key, sum);
                ready.iter().any(|(_, _, there)| !there.contains(&name))
            };
            if !ready.is_empty() || file.is_some() {
                let settings = serde_json::to_vec_pretty(&k).unwrap_or_default();
                match make::snapshot(&dir, &copies, k.own, settings, &wanted) {
                    Ok(s) => {
                        for (n, f, there) in &ready {
                            let r = make::write(&s, &f.join(make::name(now.naive_local())), key, Some(there), began, k.own, stations.clone(), &far);
                            // only once there is a new one
                            if let (Ok(_), true) = (&r, k.clean) {
                                if let Err(e) = make::clean(f, k.days, k.weeks) {
                                    eprintln!("pogue-manager: old backups aren't cleared away: {}", text_of(&e, f));
                                }
                            }
                            out.push((*n, r));
                        }
                        if let Some(f) = &file {
                            out.push((0, make::write(&s, f, key, None, began, k.own, stations, &far)));
                        }
                    }
                    Err(e) => {
                        let text = e.to_string();
                        let all = ready.iter().map(|r| r.0).chain(file.iter().map(|_| 0));
                        out.extend(all.map(|n| (n, Err(Bad::Disk(std::io::Error::other(text.clone()))))));
                    }
                }
            }
            wake.request_repaint();
            out
        });
        b.job = Some(Job { why, began, far: progress, rx });
    }

    fn all_folders(&self) -> Vec<usize> {
        (0..2).filter(|n| self.backups.kept.folders[*n].is_some()).collect()
    }
    /// One to every folder, as somebody asked for it.
    pub(crate) fn back_up_now(&mut self, ctx: &egui::Context) {
        self.back_up(ctx, Why::Asked, self.all_folders(), None);
    }

    /// Updates this app, after a backup if there is a place for one.
    pub(crate) fn update_itself(&mut self, ctx: &egui::Context, f: Found) {
        if self.backups.no_backup.take().is_none() && self.backups.kept.before_update && self.backups.has_folder() {
            self.backups.update = Some(f);
            // (one that is being made already will do)
            self.back_up(ctx, Why::Update, self.all_folders(), None);
        } else {
            self.itself.fetch(f);
        }
    }

    pub(crate) fn go_on_with_backups(&mut self, ctx: &egui::Context) {
        let heard = self.backups.job.as_ref().map(|j| j.rx.try_recv()).filter(|r| !matches!(r, Err(TryRecvError::Empty)));
        if let Some(r) = heard {
            self.backup_done(ctx, r.unwrap_or_default());
        }
        let b = &self.backups;
        if !b.kept.auto || b.job.is_some() || b.opened.elapsed() < b.settled || restore::is_ready(&b.dir) {
            return;
        }
        let now = chrono::Local::now();
        let due = (0..2).filter(|n| b.kept.folders[*n].is_some() && is_due(b.kept.last[*n].at, b.kept.at, &now) && b.tried[*n].is_none_or(|t| t.elapsed() > AGAIN)).collect();
        self.back_up(ctx, Why::Auto, due, None);
    }

    fn backup_done(&mut self, ctx: &egui::Context, all: Vec<(usize, Result<Made, Bad>)>) {
        let Some(job) = self.backups.job.take() else { return };
        let (mut good, mut bad): (Option<Made>, Option<String>) = (None, None);
        // it ended without a word
        if all.is_empty() {
            bad = Some(t!("It was stopped.").into());
        }
        for (n, r) in all {
            let b = &mut self.backups;
            let folder = b.kept.folders[n].clone().filter(|_| job.why != Why::File);
            match r {
                Ok(m) => {
                    if folder.is_some() {
                        b.kept.last[n] = Last { at: job.began, bytes: m.bytes, damaged: m.damaged };
                        b.errors[n] = None;
                    }
                    good = Some(m);
                }
                Err(e) => {
                    let text = if e.is_stopped() { t!("It was stopped.").into() } else { text_of(&e, folder.as_deref().unwrap_or(Path::new(""))) };
                    eprintln!("pogue-manager: a backup: {text}");
                    if folder.is_some() && !e.is_stopped() {
                        b.hidden &= b.errors[n].as_ref() == Some(&text);
                        b.errors[n] = Some(text.clone());
                    }
                    bad = Some(text);
                }
            }
        }
        if let Err(error) = self.backups.save() {
            self.notice(ctx, true, t!("The settings couldn't be saved: {error}", error));
        }
        if let (Some(m), true) = (&good, job.why != Why::Auto) {
            self.notice(ctx, false, if job.why == Why::File { t!("Saved as {file}", file = m.file.display()) } else { t!("The backup is made: {size}", size = megabytes(m.bytes)) });
        }
        if let Some(n) = good.as_ref().map(|m| m.damaged as u64).filter(|n| *n > 0) {
            self.notice(ctx, true, tn!(n, "{n} file of customers' saves is damaged on this computer and isn't in the backup.", "{n} files of customers' saves are damaged on this computer and aren't in the backup."));
        }
        if let Some(f) = self.backups.update.take() {
            match &bad {
                // one of two is enough
                Some(e) if good.is_none() => self.backups.no_backup = Some(e.clone()),
                _ => self.itself.fetch(f),
            }
        } else if let (Some(error), true) = (bad, matches!(job.why, Why::File | Why::Asked)) {
            self.notice(ctx, true, t!("The backup didn't work: {error}", error));
        }
    }

    /// The line that says one didn't work, until one does.
    pub(crate) fn backup_line(&mut self, ui: &mut Ui) {
        let Some(error) = self.backups.error().filter(|_| !self.backups.hidden).map(String::from) else { return };
        ui.horizontal(|ui| {
            if ui.small_button("×").clicked() {
                self.backups.hidden = true;
            }
            if self.dialog.is_none() && ui.small_button(t!("Backups…")).clicked() {
                self.dialog = Some(crate::dialogs::Settings::backups());
            }
            ui.add(egui::Label::new(RichText::new(t!("The last backup didn't work: {error}", error)).color(theme::red(ui))).wrap());
        });
    }

    /// How far the one is that is being made.
    pub(crate) fn backup_progress(&mut self, ui: &mut Ui) {
        if let Some(j) = &self.backups.job {
            far(ui, &j.far);
        }
    }

    /// Closes this app, and has it started again.
    fn start_again(&mut self, ctx: &egui::Context) {
        if let Some(p) = self.backups.program.clone() {
            let _ = self.next().set(p);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    pub(crate) fn backup_for_phone(&self) -> serde_json::Value {
        serde_json::json!({ "text": if self.backups.busy() { t!("A backup is being made…").to_string() } else { self.backups.in_short() }, "can": self.backups.has_folder() && !self.backups.busy() })
    }
}

fn far(ui: &mut Ui, f: &Far) {
    let (have, all) = (f.have.load(Ordering::Relaxed), f.all.load(Ordering::Relaxed));
    ui.horizontal(|ui| {
        ui.add(theme::counted(if all > 0 { (have as f32 / all as f32).min(1.0) } else { 0.0 }).desired_width(260.0).text(megabytes(have)));
        if ui.add_enabled(!f.stop.load(Ordering::SeqCst), egui::Button::new(t!("Stop"))).clicked() {
            f.stop.store(true, Ordering::SeqCst);
        }
    });
    ui.ctx().request_repaint_after(Duration::from_millis(250));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_a_day_and_what_was_missed() {
        let tz = chrono::FixedOffset::east_opt(12 * 3600).unwrap();
        let t = |d, h, m| tz.with_ymd_and_hms(2027, 1, d, h, m, 0).unwrap();
        for (last, now, due) in [
            (t(5, 5, 0), t(5, 23, 0), false), (t(5, 5, 0), t(6, 4, 59), false), (t(5, 5, 0), t(6, 5, 0), true),
            // it was off at five
            (t(5, 5, 0), t(6, 9, 30), true), (t(6, 9, 30), t(6, 9, 31), false), (t(6, 9, 30), t(7, 5, 0), true), (t(1, 5, 0), t(9, 2, 0), true),
            // one made by hand just before
            (t(6, 4, 50), t(6, 5, 0), true),
            // the clock was put back
            (t(20, 5, 0), t(6, 9, 0), true),
        ] {
            assert_eq!(is_due(last.timestamp(), 300, &now), due, "{last} {now}");
        }
        assert!(is_due(0, 300, &t(5, 0, 0)));
    }

    #[test]
    fn what_belongs_in_it() {
        for p in ["owner.key", "code", "settings.json", "stations.json", "games.json", "sessions.json", "customers/ab/person.json", "customers/ab/cd/ef", "accounts/x.json", "accounts/gone.log", "stats/x.json", "log/00000001.log",
            "payments/payments.json", "web/authority.json", "reports/x", "files/files.json", "files/own/own.json", "something-new/later"] {
            assert!(is_ours(p, true), "{p}");
        }
        for p in ["games/a.pogue", "shaders/x", "updates/x", "files/abc", "pulled/came/x", "lock", "itself.json", "customers/ab/in-cd/ef", "settings.new", "before-restore-x/owner.key", "restoring/ready", "backup-tmp/x",
            "../x", "a/../x", "/etc/passwd", "", "a//b", "customers/./x"] {
            assert!(!is_ours(p, true), "{p}");
        }
        assert!(!is_ours("files/own/own.json", false) && is_ours("files/files.json", false));
    }
}
