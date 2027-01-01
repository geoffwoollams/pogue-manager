//! The windows for backups and for going back to one.
use super::pack::{self, Bad, Far, Key, Pack, Station};
use super::{far, make, restore, Why};
use crate::dialogs::{answers, megabytes, para, After, Dialog};
use crate::fonts::Weight;
use crate::theme::Roomy;
use crate::{credit, customers, log, station, theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::accounts::Purse;
use pogue_arcade_protocol::owner::Bring;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

const SHORTEST: usize = 8;
/// So many customers are listed at once.
const LISTED: usize = 50;

/// What came of something on a thread of its own; None while it goes on.
fn heard<T>(rx: &mut Option<Receiver<T>>) -> Option<Option<T>> {
    let r = match rx.as_ref()?.try_recv() {
        Ok(r) => Some(r),
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => None,
    };
    *rx = None;
    Some(r)
}

type Chosen = Receiver<Option<PathBuf>>;

#[derive(Default)]
pub struct Open {
    /// A folder is being chosen: which of the two, and whether they are to be made by themselves then.
    picking: Option<(usize, bool, Chosen)>,
    file: Option<Chosen>,
    first: String,
    second: String,
    setting: Option<Receiver<Result<Key, String>>>,
    said: Option<String>,
    /// What was here before is to be gone back to (true) or deleted.
    ask: Option<(String, bool)>,
}

fn dim(ui: &mut Ui, text: impl Into<String>) {
    para(ui, RichText::new(text).size(theme::NOTE).color(theme::dim(ui)));
}
fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).bold());
}

/// Whether both are on one disk, as far as that can be seen.
fn same_disk(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((a.metadata(), b.metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev())
}

/// When it was, from the name of a folder with what was here before.
fn moment(before: &str) -> String {
    let when = before.strip_prefix(super::BEFORE).unwrap_or(before);
    chrono::NaiveDateTime::parse_from_str(when, "%Y-%m-%d-%H%M%S").map_or_else(|_| when.into(), |t| t.format("%Y-%m-%d %H:%M").to_string())
}

impl App {
    fn save_backups(&mut self, ui: &Ui) {
        if let Err(error) = self.backups.save() {
            self.notice(&ui.ctx().clone(), true, t!("The settings couldn't be saved: {error}", error));
        }
    }

    pub(crate) fn backup_settings(&mut self, ui: &mut Ui, open: &mut Open) {
        let ctx = ui.ctx().clone();
        if let Some(Some(Some(f))) = heard(&mut open.file) {
            self.back_up(&ctx, Why::File, vec![], Some(f));
        }
        // (not while one is made, which goes to the folder there was)
        let picked = open.picking.as_ref().filter(|_| !self.backups.busy()).map(|p| p.2.try_recv()).filter(|r| *r != Err(TryRecvError::Empty));
        if let (Some(r), Some((n, auto, _))) = (picked, open.picking.as_ref().map(|p| (p.0, p.1, ()))) {
            open.picking = None;
            if let Ok(Some(f)) = r {
                let desk = self.desk();
                open.said = self.backups.set_folder(n, Some(f), &desk).err().map(|error| t!("It didn't work: {error}", error));
                if auto && open.said.is_none() {
                    self.backups.kept.auto = true;
                    self.save_backups(ui);
                }
            }
        }
        if let Some(r) = heard(&mut open.setting) {
            open.said = match r {
                Some(Ok(k)) => {
                    self.backups.kept.key = Some(k);
                    (open.first, open.second) = Default::default();
                    self.save_backups(ui);
                    Some(t!("The password is set.").into())
                }
                Some(Err(error)) => Some(t!("It didn't work: {error}", error)),
                None => None,
            };
        }
        if let Some((before, back)) = open.ask.clone() {
            self.about_before(ui, open, &before, back);
            return;
        }
        para(ui, t!("A backup has the customers with their saves and credit, the log, the stations, and all settings. Games, shaders and downloads aren't in it."));
        ui.add_space(4.0);
        self.backup_buttons(ui, open);
        self.backup_times(ui, open);
        self.backup_cleaning(ui);
        self.backup_password(ui, open);
        if let Some(s) = &open.said {
            ui.add_space(4.0);
            para(ui, s.as_str());
        }
        let befores = restore::befores(&self.dir);
        if !befores.is_empty() {
            heading(ui, t!("From before a restore"));
            dim(ui, t!("What was here each time a backup was restored. It takes up room until you delete it."));
            for b in befores {
                ui.horizontal(|ui| {
                    station::cell(ui, 160.0, RichText::new(moment(&b)));
                    for (text, back) in [(t!("Go back to it…"), true), (t!("Delete…"), false)] {
                        if ui.button(text).clicked() {
                            open.ask = Some((b.clone(), back));
                        }
                    }
                });
            }
        }
    }

    fn about_before(&mut self, ui: &mut Ui, open: &mut Open, before: &str, back: bool) {
        let (time, ctx) = (moment(before), ui.ctx().clone());
        para(ui, if back { t!("Go back to what was here before the restore of {time}? What is here now is kept in the same way. The app closes and opens again.", time) } else { t!("Delete what was here before the restore of {time}? This can't be undone.", time) });
        match answers(ui, if back { t!("Go back to it") } else { t!("Delete") }) {
            Some(true) if back => match restore::lay_back(&self.dir, before) {
                Ok(()) => self.start_again(&ctx),
                Err(error) => open.said = Some(t!("It didn't work: {error}", error)),
            },
            Some(true) => {
                let d = self.dir.join(before);
                self.deleting.push(crate::later(move || std::fs::remove_dir_all(d).map_err(|e| e.to_string())));
            }
            Some(false) => {}
            None => return,
        }
        open.ask = None;
    }

    fn backup_buttons(&mut self, ui: &mut Ui, open: &mut Open) {
        if self.backups.busy() {
            ui.label(t!("A backup is being made…"));
            self.backup_progress(ui);
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if self.backups.has_folder() && theme::colored(ui, true, theme::PLAY, RichText::new(t!("Back up now")).bold(), egui::vec2(130.0, theme::HIGH)).clicked() {
                self.back_up_now(&ui.ctx().clone());
            }
            if ui.add_enabled(open.file.is_none(), egui::Button::new(t!("Save a backup to a file…"))).clicked() {
                let ctx = ui.ctx().clone();
                open.file = Some(crate::later(move || {
                    let name = format!("pogue-manager-{}.zip", chrono::Local::now().format("%Y-%m-%d"));
                    let f = rfd::FileDialog::new().set_file_name(name).add_filter("ZIP", &["zip"]).save_file();
                    ctx.request_repaint();
                    f
                }));
            }
            if ui.button(t!("Restore…")).clicked() {
                self.next = Some(Dialog::Restore(Default::default()));
            }
        });
    }

    fn pick_folder(ui: &Ui, open: &mut Open, n: usize, auto: bool) {
        let ctx = ui.ctx().clone();
        open.picking = Some((n, auto, crate::later(move || {
            let f = rfd::FileDialog::new().pick_folder();
            ctx.request_repaint();
            f
        })));
    }

    fn backup_times(&mut self, ui: &mut Ui, open: &mut Open) {
        ui.add_space(8.0);
        let mut auto = self.backups.kept.auto;
        if theme::check(ui, &mut auto, t!("Back up automatically every day")).changed() {
            if auto && !self.backups.has_folder() {
                Self::pick_folder(ui, open, 0, true);
            } else {
                self.backups.kept.auto = auto;
                self.save_backups(ui);
            }
        }
        ui.horizontal(|ui| {
            ui.add_space(theme::HIGH);
            let l = ui.label(t!("At"));
            let (mut h, mut m) = (self.backups.kept.at / 60, self.backups.kept.at % 60);
            let two = |n: f64, _: std::ops::RangeInclusive<usize>| format!("{n:02}");
            let a = ui.add(egui::DragValue::new(&mut h).range(0..=23).speed(0.1).custom_formatter(two)).labelled_by(l.id);
            ui.label(":");
            let b = ui.add(egui::DragValue::new(&mut m).range(0..=59).speed(0.2).custom_formatter(two)).labelled_by(l.id);
            self.backups.kept.at = h * 60 + m;
            if [a, b].iter().any(|r| r.drag_stopped() || r.lost_focus()) {
                self.save_backups(ui);
            }
        });
        dim(ui, t!("Only while this app is open. One that was missed is made soon after the next start."));
        for n in 0..2 {
            let folder = self.backups.kept.folders[n].clone();
            if n == 1 && !self.backups.has_folder() {
                break;
            }
            ui.horizontal(|ui| {
                ui.label(if n == 0 { t!("Folder") } else { t!("Second folder") });
                let text = if folder.is_some() { t!("Another folder…") } else { t!("Choose a folder…") };
                if ui.add_enabled(open.picking.is_none() && !self.backups.busy(), egui::Button::new(text)).clicked() {
                    Self::pick_folder(ui, open, n, false);
                }
                if folder.is_some() && ui.add_enabled(!self.backups.busy(), egui::Button::new(t!("Stop using it"))).clicked() {
                    let desk = self.desk();
                    open.said = self.backups.set_folder(n, None, &desk).err().map(|error| t!("It didn't work: {error}", error));
                }
            });
            let Some(f) = folder else {
                if n == 1 {
                    dim(ui, t!("Another drive, or a folder on another computer: each backup goes to both."));
                }
                continue;
            };
            para(ui, RichText::new(f.display().to_string()).color(theme::dim(ui)));
            let last = &self.backups.kept.last[n];
            if let Some(error) = &self.backups.errors[n] {
                para(ui, RichText::new(t!("The last backup didn't work: {error}", error)).color(theme::red(ui)));
            } else if last.at > 0 {
                para(ui, t!("Last backup: {time}, {size}", time = log::time(last.at), size = megabytes(last.bytes)));
            }
            if same_disk(&f, &self.dir) {
                para(ui, RichText::new(t!("This is on the same disk as the app's data. If that disk breaks, the backups are gone too.")).color(theme::warn(ui)));
            }
        }
    }

    fn backup_cleaning(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        let k = &mut self.backups.kept;
        let mut changed = theme::check(ui, &mut k.clean, t!("Delete old backups automatically")).changed();
        let clean = k.clean;
        ui.add_enabled_ui(clean, |ui| {
            for (n, text, range) in [(&mut k.days, t!("Days to keep, with the last backup of each"), 1..=365), (&mut k.weeks, t!("Weeks to keep before that, with one backup each"), 0..=520)] {
                ui.horizontal(|ui| {
                    ui.add_space(theme::HIGH);
                    let l = ui.label(text);
                    let r = ui.add(egui::DragValue::new(n).range(range).speed(0.1)).labelled_by(l.id);
                    changed |= r.drag_stopped() || r.lost_focus();
                });
            }
        });
        dim(ui, t!("Only backups in the folders above are deleted, and never the newest. A backup you saved to a file stays."));
        changed |= theme::check(ui, &mut k.before_update, t!("Back up before this app is updated")).changed();
        changed |= theme::check(ui, &mut k.own, t!("Include your own files for consoles' games")).changed();
        if changed {
            self.save_backups(ui);
        }
    }

    fn backup_password(&mut self, ui: &mut Ui, open: &mut Open) {
        let has = self.backups.kept.key.is_some();
        heading(ui, t!("Password for backups"));
        dim(ui, if has {
            t!("New backups can only be opened with it. Nobody can help you if you forget it. Older backups keep the password they were made with.")
        } else {
            t!("Without one, whoever has a backup can read your customers' names and take over your stations.")
        });
        egui::Grid::new("backup password").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            for (label, text) in [(if has { t!("New password") } else { t!("Password") }, &mut open.first), (t!("Again"), &mut open.second)] {
                let l = ui.label(label);
                ui.add(egui::TextEdit::singleline(text).password(true).desired_width(220.0).char_limit(200).roomy()).labelled_by(l.id);
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(!open.first.is_empty() && open.setting.is_none(), egui::Button::new(if has { t!("Change the password") } else { t!("Set the password") })).clicked() {
                open.said = if open.first.chars().count() < SHORTEST {
                    Some(tn!(SHORTEST, "At least {n} character, please.", "At least {n} characters, please."))
                } else if open.first != open.second {
                    Some(t!("The two aren't the same.").into())
                } else {
                    let (text, ctx) = (open.first.clone(), ui.ctx().clone());
                    open.setting = Some(crate::later(move || {
                        let k = Key::new(&text);
                        ctx.request_repaint();
                        k
                    }));
                    None
                };
            }
            if has && ui.add_enabled(open.setting.is_none(), egui::Button::new(t!("Back up without a password"))).clicked() {
                self.backups.kept.key = None;
                self.save_backups(ui);
            }
        });
    }
}

// ----------------------------------------------------------------------------------------------------------------- restoring

#[derive(Default, Clone, Copy, PartialEq)]
enum What {
    #[default]
    All,
    Customer,
    Station,
}

/// A backup that was opened, and who is in it.
struct Inside {
    pack: Arc<Mutex<Pack>>,
    made: i64,
    customers: Vec<restore::Then>,
    stations: Vec<Station>,
}

/// The customer who is to come back, and what of them.
struct One {
    then: restore::Then,
    games: Vec<(restore::Game, bool)>,
    account: Option<Purse>,
    details: bool,
    credit: bool,
}

type Found = Vec<(String, PathBuf)>;

#[derive(Default)]
pub struct Restoring {
    /// Those in the folders, by when they were made.
    listing: Option<Receiver<Found>>,
    listed: Option<Found>,
    picking: Option<Chosen>,
    file: Option<PathBuf>,
    opening: Option<Receiver<Result<Inside, Bad>>>,
    asks_password: bool,
    password: String,
    inside: Option<Inside>,
    what: What,
    find: String,
    looking: Option<Receiver<Result<One, Bad>>>,
    one: Option<One>,
    station: String,
    said: Option<String>,
    far: Arc<Far>,
    laying: Option<Receiver<Result<usize, Bad>>>,
    bringing: Option<Receiver<Result<(String, bool), String>>>,
    /// It takes its place at the next start, which is now.
    done: bool,
    /// So many files of saves are missing in what was laid ready: whether it is wanted all the same.
    incomplete: Option<usize>,
}
impl Restoring {
    /// It can't be closed by a click beside it.
    pub fn busy(&self) -> bool {
        self.laying.is_some() || self.bringing.is_some()
    }
}

fn lock(p: &Mutex<Pack>) -> std::sync::MutexGuard<'_, Pack> {
    p.lock().unwrap_or_else(|e| e.into_inner())
}

impl App {
    /// Opens one: with the password that was typed, or the one this desk has now.
    fn open_backup(&self, ui: &Ui, r: &mut Restoring, file: PathBuf) {
        let (typed, kept, ctx, path) = (r.password.clone(), self.backups.kept.key.clone(), ui.ctx().clone(), file.clone());
        (r.file, r.said, r.asks_password) = (Some(file), None, false);
        r.opening = Some(crate::later(move || {
            let go = || {
                let about = pack::about(&path)?;
                let key = match &about.salt {
                    Some(s) if !typed.is_empty() => Some(Key::of(&typed, s).map_err(|e| Bad::Disk(std::io::Error::other(e)))?),
                    _ => kept,
                };
                let mut p = Pack::open(&path, key)?;
                let customers = restore::customers(&mut p)?;
                Ok(Inside { made: p.about.made, customers, stations: p.list.stations.clone(), pack: Arc::new(Mutex::new(p)) })
            };
            let out = go();
            ctx.request_repaint();
            out
        }));
    }

    pub(crate) fn restore_dialog(&mut self, ui: &mut Ui, r: &mut Restoring) -> After {
        let ctx = ui.ctx().clone();
        ui.label(RichText::new(t!("Restore a backup")).title().size(theme::HEADING));
        if r.done {
            para(ui, t!("The app closes now and opens again with what was in the backup."));
            return After::Stay;
        }
        if let Some(left_out) = r.incomplete {
            let n = left_out as u64;
            para(ui, RichText::new(tn!(n, "{n} file of customers' saves was damaged in the backup and is missing.", "{n} files of customers' saves were damaged in the backup and are missing.")).color(theme::warn(ui)));
            match answers(ui, t!("Restore everything")) {
                Some(true) => {
                    r.incomplete = None;
                    self.take_its_place(&ctx, r);
                }
                Some(false) => {
                    restore::forget(&self.dir);
                    return After::Close;
                }
                None => {}
            }
            return After::Stay;
        }
        match heard(&mut r.opening) {
            Some(Some(Ok(i))) => (r.inside, r.password) = (Some(i), String::new()),
            Some(Some(Err(Bad::Password))) => {
                // the first time it isn't known yet that it has one
                r.said = (!r.password.is_empty()).then(|| Bad::Password.text());
                (r.asks_password, r.password) = (true, String::new());
            }
            Some(Some(Err(e))) => r.said = Some(e.text()),
            Some(None) => r.said = Some(Bad::NotOne.text()),
            None => {}
        }
        match heard(&mut r.laying) {
            Some(Some(Ok(left_out))) => {
                if left_out > 0 {
                    r.incomplete = Some(left_out);
                } else {
                    self.take_its_place(&ctx, r);
                }
                return After::Stay;
            }
            Some(Some(Err(e))) => r.said = Some(if e.is_stopped() { t!("It was stopped. Nothing was changed.").into() } else { t!("It didn't work: {error}", error = e.text()) }),
            Some(None) => r.said = Some(t!("It was stopped. Nothing was changed.").into()),
            None => {}
        }
        let brought = heard(&mut r.bringing);
        if let Some(b) = brought {
            let name = r.one.as_ref().map(|o| o.then.name.clone()).unwrap_or_default();
            match b.unwrap_or_else(|| Err("?".into())) {
                Ok((_, free)) => {
                    self.notice(&ctx, false, t!("{name} was restored from the backup.", name));
                    if !free {
                        self.notice(&ctx, true, t!("Somebody else logs in now with the name that {name} had. Give {name} another one.", name));
                    }
                    r.one = None;
                }
                Err(error) => r.said = Some(t!("It didn't work: {error}", error)),
            }
        }
        if let Some(l) = heard(&mut r.looking) {
            match l {
                Some(Ok(o)) => r.one = Some(o),
                Some(Err(e)) => r.said = Some(e.text()),
                None => {}
            }
        }
        if let Some(Some(Some(f))) = heard(&mut r.picking) {
            r.password.clear();
            self.open_backup(ui, r, f);
        }
        if let Some(s) = &r.said {
            para(ui, RichText::new(s).color(theme::warn(ui)));
        }
        if r.inside.is_some() {
            return self.inside_backup(ui, r);
        }
        if r.opening.is_some() {
            crate::shade::turning(ui);
        } else if r.asks_password {
            let l = ui.label(t!("This backup has a password. Type it in."));
            let e = ui.add(egui::TextEdit::singleline(&mut r.password).password(true).desired_width(260.0).char_limit(200).roomy()).labelled_by(l.id);
            let enter = e.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if let (true, Some(f)) = ((ui.add_enabled(!r.password.is_empty(), egui::Button::new(t!("Open"))).clicked() || enter) && !r.password.is_empty(), r.file.clone()) {
                self.open_backup(ui, r, f);
            }
        } else {
            self.choose_backup(ui, r);
        }
        ui.add_space(8.0);
        if ui.button(t!("Close")).clicked() { After::Close } else { After::Stay }
    }

    fn take_its_place(&mut self, ctx: &egui::Context, r: &mut Restoring) {
        let own = r.inside.as_ref().is_some_and(|i| lock(&i.pack).list.own);
        match restore::agree(&self.dir, own) {
            Ok(()) => {
                r.done = true;
                self.start_again(ctx);
            }
            Err(error) => r.said = Some(t!("It didn't work: {error}", error)),
        }
    }

    fn choose_backup(&mut self, ui: &mut Ui, r: &mut Restoring) {
        if let Some(l) = heard(&mut r.listing) {
            r.listed = Some(l.unwrap_or_default());
        }
        if r.listed.is_none() && r.listing.is_none() {
            // a drive may take its time
            let (folders, desk, ctx) = (self.backups.kept.folders.clone(), self.desk(), ui.ctx().clone());
            r.listing = Some(crate::later(move || {
                let mut all: Vec<_> = folders.iter().flatten().flat_map(|f| make::there(&make::folder(f, &desk)).unwrap_or_default().into_iter().map(move |(t, p)| (t, f.clone(), p))).collect();
                all.sort_by(|a, b| b.0.cmp(&a.0));
                ctx.request_repaint();
                all.into_iter().map(|(t, f, p)| (format!("{}   {}", t.format("%Y-%m-%d %H:%M"), f.display()), p)).collect()
            }));
        }
        para(ui, t!("Choose a backup. You say next what of it you want back."));
        let mut chosen = None;
        match &r.listed {
            None => drop(crate::shade::turning(ui)),
            Some(l) if l.is_empty() => dim(ui, t!("There are no backups in the folders.")),
            Some(l) => {
                let height = (ui.ctx().screen_rect().height() - 320.0).max(120.0);
                egui::ScrollArea::vertical().id_salt("choose a backup").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                    for (text, f) in l {
                        if ui.button(text).clicked() {
                            chosen = Some(f.clone());
                        }
                    }
                });
            }
        }
        if let Some(f) = chosen {
            self.open_backup(ui, r, f);
        }
        ui.add_space(4.0);
        if ui.add_enabled(r.picking.is_none(), egui::Button::new(t!("From a file…"))).clicked() {
            let ctx = ui.ctx().clone();
            r.picking = Some(crate::later(move || {
                let f = rfd::FileDialog::new().add_filter("ZIP", &["zip"]).pick_file();
                ctx.request_repaint();
                f
            }));
        }
    }

    fn inside_backup(&mut self, ui: &mut Ui, r: &mut Restoring) -> After {
        let Some(made) = r.inside.as_ref().map(|i| i.made) else { return After::Stay };
        para(ui, RichText::new(t!("The backup of {time}", time = log::time(made))).bold());
        if r.laying.is_some() {
            far(ui, &r.far);
            return After::Stay;
        }
        if r.bringing.is_some() {
            crate::shade::turning(ui);
            return After::Stay;
        }
        ui.horizontal(|ui| {
            for (w, name) in [(What::All, t!("Everything")), (What::Customer, t!("One customer")), (What::Station, t!("A station's settings"))] {
                if ui.add(theme::choice(name, r.what == w)).clicked() {
                    (r.what, r.said) = (w, None);
                }
            }
        });
        ui.add_space(6.0);
        match r.what {
            What::All => return self.restore_all(ui, r),
            What::Customer if r.one.is_some() => self.restore_one(ui, r),
            What::Customer => self.choose_customer(ui, r),
            What::Station => self.restore_station(ui, r),
        }
        ui.add_space(8.0);
        if ui.button(t!("Close")).clicked() { After::Close } else { After::Stay }
    }

    fn restore_all(&mut self, ui: &mut Ui, r: &mut Restoring) -> After {
        para(ui, t!("Everything in this app becomes as it was then:"));
        for text in [
            t!("Credit, saves and the log go back to that day. What was played, paid or saved since is missing."),
            t!("Customers who were deleted since are back."),
            t!("The code for this app, the phones and the payment systems are those of that day."),
            t!("If another computer was the desk until now, close Pogue Manager there and don't use it again: both would give out the same credit."),
        ] {
            para(ui, format!("•  {text}"));
        }
        dim(ui, t!("End all sessions first. What is here now is kept, and you can go back to it under Backups. The app closes and opens again."));
        // what is half done would be lost
        let busy = self.backups.busy() || self.working.is_some() || self.saving.is_some();
        if busy {
            dim(ui, t!("Something else isn't finished yet."));
        }
        match answers(ui, t!("Restore everything")) {
            Some(true) if !busy => {
                let Some(pack) = r.inside.as_ref().map(|i| i.pack.clone()) else { return After::Stay };
                r.far = Arc::default();
                let (dir, f, ctx) = (self.dir.clone(), r.far.clone(), ui.ctx().clone());
                r.said = None;
                r.laying = Some(crate::later(move || {
                    let out = restore::lay_ready(&dir, &mut lock(&pack), &f);
                    ctx.request_repaint();
                    out
                }));
                After::Stay
            }
            Some(false) => After::Close,
            _ => After::Stay,
        }
    }

    fn choose_customer(&mut self, ui: &mut Ui, r: &mut Restoring) {
        let Some(i) = &r.inside else { return };
        ui.horizontal(|ui| {
            let l = ui.label(t!("Search"));
            ui.add(egui::TextEdit::singleline(&mut r.find).desired_width(240.0).char_limit(100).roomy()).labelled_by(l.id);
            if r.looking.is_some() {
                crate::shade::turning(ui);
            }
        });
        let find = r.find.to_lowercase();
        let some: Vec<&restore::Then> = i.customers.iter().filter(|c| { let n = c.name.to_lowercase(); find.split_whitespace().all(|w| n.contains(w)) }).take(LISTED + 1).collect();
        if some.is_empty() {
            dim(ui, t!("No customer has that name"));
        }
        let height = (ui.ctx().screen_rect().height() - 360.0).max(120.0);
        let mut chosen = None;
        egui::ScrollArea::vertical().id_salt("whom").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            for c in some.iter().take(LISTED) {
                ui.horizontal(|ui| {
                    if ui.add_enabled(r.looking.is_none(), egui::Button::new(&c.name)).clicked() {
                        chosen = Some((*c).clone());
                    }
                    ui.label(RichText::new(customers::date(c.last)).color(theme::dim(ui)));
                    if self.console.customers().now_called(&c.id).is_none() {
                        ui.label(RichText::new(t!("deleted since")).color(theme::warn(ui)));
                    }
                });
            }
            if some.len() > LISTED {
                ui.label("…");
            }
        });
        if let Some(c) = chosen {
            let (pack, ctx, is_here) = (i.pack.clone(), ui.ctx().clone(), self.console.customers().now_called(&c.id).is_some());
            r.said = None;
            r.looking = Some(crate::later(move || {
                let out = restore::theirs(&mut lock(&pack), &c.id).map(|(games, account)| One {
                    // of one who is here only the saves, unless more is asked for
                    then: c, games: games.into_iter().map(|g| (g, true)).collect(), account, details: !is_here, credit: !is_here,
                });
                ctx.request_repaint();
                out
            }));
        }
    }

    fn restore_one(&mut self, ui: &mut Ui, r: &mut Restoring) {
        let (Some(i), Some(o)) = (&r.inside, &mut r.one) else { return };
        let all = self.console.customers().clone();
        let (id, accounts) = (o.then.id.clone(), self.console.accounts().clone());
        // (they can have another one since they were taken back)
        let here = all.now_called(&id);
        let is_here = here.is_some();
        let now_id = here.clone().unwrap_or_default();
        let mut back = false;
        ui.horizontal(|ui| {
            back = ui.button(if crate::mirror::on() { "⏵" } else { "⏴" }).on_hover_text(t!("All customers")).clicked();
            ui.add(egui::Label::new(RichText::new(&o.then.name).title().size(theme::SUBTITLE)).truncate());
        });
        if back {
            r.one = None;
            return;
        }
        if !is_here {
            para(ui, t!("This customer was deleted since, and comes back as a new one."));
        }
        theme::check(ui, &mut o.details, t!("Name, notes, picture and settings, and what they log in with"));
        if let Some(a) = &o.account {
            let now = accounts.now();
            theme::check(ui, &mut o.credit, t!("Credit as it was then: {credit}", credit = credit::balance(a, now)));
            if let (true, Some(p)) = (is_here, accounts.get(&now_id)) {
                dim(ui, t!("It takes the place of what they have now: {credit}", credit = credit::balance(&p, now)));
            }
        }
        if !o.games.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new(t!("Saves")).bold());
            if is_here {
                dim(ui, t!("They count from now on. What is here stays as an earlier version."));
            }
            let height = (ui.ctx().screen_rect().height() - 480.0).max(90.0);
            egui::ScrollArea::vertical().id_salt("saves to restore").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                for (g, on) in &mut o.games {
                    theme::check(ui, on, format!("{}   {}", g.title, log::time((g.when / 1000) as i64)));
                }
            });
        }
        // what they do there would come on top
        let at = all.is_at(&now_id).map(|a| a.1).or_else(|| accounts.get(&now_id)?.open.first().map(|x| x.station.clone()));
        if let Some(station) = &at {
            let why = customers::why_not(&pogue_arcade_protocol::customers::NotGiven::IsAt(station.clone()), &o.then.name);
            para(ui, RichText::new(why).color(theme::warn(ui)));
        }
        let what = Bring { details: o.details, credit: o.credit && o.account.is_some(), games: o.games.iter().filter(|g| g.1).map(|g| g.0.game.clone()).collect() };
        // somebody new has to have a name
        let some = !is_here || what.details || what.credit || !what.games.is_empty();
        ui.add_space(8.0);
        if theme::colored(ui, some && at.is_none(), theme::PLAY, RichText::new(t!("Restore this customer")).bold(), egui::vec2(180.0, theme::HIGH)).clicked() {
            let (pack, copies, dir, ctx) = (i.pack.clone(), self.console.copies(), self.dir.clone(), ui.ctx().clone());
            r.said = None;
            r.bringing = Some(crate::later(move || {
                let out = restore::bring(&dir, &mut lock(&pack), &copies, &id, here.as_deref(), &what, &Far::default());
                ctx.request_repaint();
                out
            }));
        }
    }

    fn restore_station(&mut self, ui: &mut Ui, r: &mut Restoring) {
        let Some(i) = &r.inside else { return };
        para(ui, t!("A station gets the settings that it had then, as soon as it can be reached. Its games stay."));
        let mut any = false;
        for s in &i.stations {
            let Some(v) = self.stations.iter().find(|v| crate::hex(&v.key) == s.key) else { continue };
            any = true;
            if s.settings.is_some() {
                theme::radio(ui, &mut r.station, s.key.clone(), &v.name);
            } else {
                dim(ui, t!("{name}: its settings aren't in this backup, because it couldn't be reached.", name = v.name));
            }
        }
        if !any {
            dim(ui, t!("None of the stations here is in this backup."));
        }
        let chosen = i.stations.iter().find(|s| s.key == r.station).and_then(|s| Some((s, s.settings.as_ref()?)));
        ui.add_space(8.0);
        if theme::colored(ui, chosen.is_some(), theme::PLAY, RichText::new(t!("Give it these settings")).bold(), egui::vec2(180.0, theme::HIGH)).clicked() {
            let view = chosen.and_then(|(s, all)| Some((self.stations.iter().find(|v| crate::hex(&v.key) == s.key)?.clone(), all.clone())));
            if let Some((v, all)) = view {
                let same = |n: &str, x: &pogue_arcade_protocol::message::Value| v.settings.iter().flat_map(|s| s.iter()).any(|s| s.name == n && s.value == *x);
                let some = all.into_iter().filter(|(n, x)| station::setting(n).is_some() && !same(n, x)).collect::<std::collections::BTreeMap<_, _>>();
                if !some.is_empty() {
                    self.games.want(&v.key, &[], some, false);
                }
                self.notice(&ui.ctx().clone(), false, t!("{name} gets its settings of then.", name = v.name));
                r.station.clear();
            }
        }
    }
}
