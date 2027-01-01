//! The games of the Pogue on this computer: chosen here, and packed by that Pogue itself, one after the other, into this app's folder.
use crate::theme::Roomy;
use crate::dialogs::{megabytes, para, After};
use crate::fonts::Weight;
use crate::games::{Origin, SPARE};
use crate::updates::{hex, lock};
use crate::{theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::update::free;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The longest list that is read, and what is kept of what it says when something is wrong.
const LONGEST: u64 = 32 << 20;
const LONGEST_ERROR: usize = 300;
/// Pictures larger than this aren't looked at.
const LARGEST_PICTURE: u64 = 20 << 20;
const PICTURE: u32 = 64;

/// A game of the Pogue here.
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub kind: String,
    /// Bytes, about.
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    cover: Option<PathBuf>,
    /// With all that its installer did; None: that isn't a question for it.
    #[serde(default)]
    whole: Option<bool>,
    /// Why it can't be taken.
    #[serde(default)]
    why: Option<String>,
    /// Something else whenever the game changed.
    #[serde(default)]
    changed: serde_json::Value,
}
impl Item {
    pub(crate) fn origin(&self) -> Origin {
        Origin { id: self.id.clone(), size: self.size, changed: self.changed.clone() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    NoPogue,
    /// It doesn't know what it is asked for.
    TooOld,
    /// It is in arcade mode.
    Station,
    Other(String),
}
impl Trouble {
    pub fn text(&self) -> String {
        match self {
            Trouble::NoPogue => t!("There is no Pogue in this account on this computer.").into(),
            Trouble::TooOld => t!("The Pogue on this computer is too old for this. Update it first.").into(),
            Trouble::Station => t!("This computer is set up as a station, and its Pogue has to be in regular mode for this. Turn arcade mode off in Pogue's settings, or use another computer as the desk.").into(),
            Trouble::Other(error) => t!("Pogue couldn't do it: {error}", error),
        }
    }
}

/// Where an installed Pogue is. Never in the folder the app happens to be started in: without a home there is none.
fn installed() -> PathBuf {
    let set = |v: &str| std::env::var_os(v).map(PathBuf::from).filter(|p| p.is_absolute());
    set("XDG_DATA_HOME").unwrap_or_else(|| set("HOME").unwrap_or_else(|| "/".into()).join(".local/share")).join("pogue/bin/pogue")
}

/// Runs it, in English, with what it says a line at a time. `stop` ends it.
pub(crate) fn run(pogue: &Path, args: &[&std::ffi::OsStr], stop: &AtomicBool, line: &mut dyn FnMut(&str)) -> Result<(), Trouble> {
    let mut c = Command::new(pogue);
    c.args(args).env("LC_ALL", "C.UTF-8").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { Trouble::NoPogue } else { Trouble::Other(e.to_string()) })?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let (tx, rx) = channel::<String>();
    std::thread::spawn(move || {
        for l in BufReader::new(out.into_iter().next().expect("piped").take(LONGEST)).lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let said = std::thread::spawn(move || {
        let mut last = String::new();
        let mut r = BufReader::new(err.expect("piped"));
        let mut b = Vec::new();
        while r.by_ref().take(10_000).read_until(b'\n', &mut b).is_ok_and(|n| n > 0) {
            let l = String::from_utf8_lossy(&b).trim().to_string();
            // the first that calls itself an error, or else the last line
            if !l.is_empty() && !last.starts_with("error: ") && !last.starts_with("unknown option") {
                last = l;
            }
            b.clear();
        }
        last
    });
    let end = |mut child: Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(l) => line(&l),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
        if stop.load(Ordering::SeqCst) {
            end(child);
            return Err(Trouble::Other(String::new()));
        }
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if !stop.load(Ordering::SeqCst) => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                end(child);
                return Err(Trouble::Other(String::new()));
            }
        }
    };
    if status.success() {
        return Ok(());
    }
    let said = said.join().unwrap_or_default();
    if status.code() == Some(2) || said.starts_with("unknown option") {
        return Err(Trouble::TooOld);
    }
    let said = said.strip_prefix("error: ").unwrap_or(&said);
    Err(Trouble::Other(if said.is_empty() { status.to_string() } else { pogue_arcade_protocol::clean(said, LONGEST_ERROR) }))
}

pub(crate) fn list(pogue: &Path, stop: &AtomicBool) -> Result<Vec<Item>, Trouble> {
    crate::here::regular(pogue, stop)?;
    let mut all = String::new();
    run(pogue, &["--games-for-stations".as_ref()], stop, &mut |l| {
        all += l;
        all.push('\n');
    })?;
    // it may say something else first
    let from = all.find(['[']).unwrap_or(0);
    let mut l: Vec<Item> = serde_json::from_str::<Vec<serde_json::Value>>(&all[from..]).map_err(|e| {
        eprintln!("pogue-manager: the list of games: {e}");
        Trouble::TooOld
    })?.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
    for i in &mut l {
        i.title = pogue_arcade_protocol::clean(&i.title, 200);
        i.why = i.why.take().map(|w| pogue_arcade_protocol::clean(&w, LONGEST_ERROR));
    }
    // an id is never taken for an option
    l.retain(|i| !i.id.is_empty() && !i.id.starts_with('-') && i.id.len() < 300);
    l.sort_by_cached_key(|i| crate::natural(&i.title));
    Ok(l)
}

/// The owner's own files that the Pogue here has, with the console each is for.
pub fn console_files(pogue: &Path) -> Result<Vec<(String, PathBuf)>, Trouble> {
    #[derive(Deserialize)]
    struct Item {
        console: String,
        file: PathBuf,
    }
    let mut all = String::new();
    // it only looks, which takes a moment
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let late = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(60));
        late.store(true, Ordering::SeqCst);
    });
    crate::here::regular(pogue, &stop)?;
    run(pogue, &["--console-files".as_ref()], &stop, &mut |l| all += l)?;
    let from = all.find('[').unwrap_or(0);
    let l: Vec<Item> = serde_json::from_str(&all[from..]).map_err(|_| Trouble::TooOld)?;
    Ok(l.into_iter().filter(|i| crate::updates::consoles().any(|c| c == i.console) && i.file.is_absolute()).map(|i| (i.console, i.file)).collect())
}

/// The name of a game's file: like the game, and another one for each.
pub(crate) fn file_name(id: &str, title: &str) -> String {
    let title: String = title.chars().map(|c| if c.is_alphanumeric() || " -_.!'".contains(c) { c } else { ' ' }).collect();
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches(['.', ' ']).chars().take(50).collect();
    format!("{title} {}.pogue", &hex(&Sha256::digest(id))[..8]).trim().into()
}

#[derive(Default)]
struct Now {
    todo: VecDeque<Item>,
    /// How much of it is done, from 0 to 1.
    going: Option<(Item, f32)>,
    done: Vec<(Item, Result<PathBuf, Trouble>)>,
}

struct Inner {
    pogue: PathBuf,
    dir: PathBuf,
    now: Mutex<Now>,
    stop: AtomicBool,
}
impl Inner {
    fn work(&self, ctx: &egui::Context) {
        loop {
            let item = {
                let mut n = lock(&self.now);
                let Some(i) = n.todo.pop_front() else {
                    n.going = None;
                    break;
                };
                n.going = Some((i.clone(), 0.0));
                i
            };
            ctx.request_repaint();
            let r = self.pack(&item, ctx);
            let mut n = lock(&self.now);
            if self.stop.load(Ordering::SeqCst) {
                (n.todo, n.going) = (VecDeque::new(), None);
                break;
            }
            n.done.push((item, r));
            drop(n);
            ctx.request_repaint();
        }
        ctx.request_repaint();
    }

    fn pack(&self, i: &Item, ctx: &egui::Context) -> Result<PathBuf, Trouble> {
        let other = |e: std::io::Error| Trouble::Other(e.to_string());
        // what was broken off goes
        let making = self.dir.join("new");
        let _ = std::fs::remove_dir_all(&making);
        std::fs::create_dir_all(&making).map_err(other)?;
        if free(&self.dir) < i.size.saturating_add(SPARE) {
            return Err(Trouble::Other(t!("there isn't enough room on its disk").into()));
        }
        let (part, file) = (making.join("game.pogue"), self.dir.join(file_name(&i.id, &i.title)));
        let r = run(&self.pogue, &["--bundle".as_ref(), "--for-stations".as_ref(), part.as_os_str(), i.id.as_ref()], &self.stop, &mut |l| {
            if let Some(p) = l.strip_prefix("progress ").and_then(|p| p.trim().parse::<f32>().ok()) {
                if let Some(g) = &mut lock(&self.now).going {
                    g.1 = p.clamp(0.0, 1.0);
                }
                ctx.request_repaint();
            }
        }).and_then(|_| std::fs::rename(&part, &file).map_err(other));
        let _ = std::fs::remove_dir_all(&making);
        r.map(|_| file)
    }
}

type Listed = Receiver<Result<Vec<Item>, Trouble>>;

/// The Pogue on this computer.
pub struct Library {
    inner: Arc<Inner>,
    listing: Option<(Listed, Arc<AtomicBool>)>,
    items: Option<Result<Vec<Item>, Trouble>>,
    pictures: Pictures,
}

impl Library {
    /// `pogue`: another one than the installed one. `dir`: where its games go.
    pub fn new(pogue: Option<PathBuf>, dir: PathBuf) -> Library {
        let inner = Inner { pogue: pogue.unwrap_or_else(installed), dir, now: Mutex::default(), stop: AtomicBool::new(false) };
        Library { inner: Arc::new(inner), listing: None, items: None, pictures: Pictures::default() }
    }

    fn look(&mut self, ctx: &egui::Context) {
        if self.listing.is_none() {
            let (pogue, ctx, stop) = (self.inner.pogue.clone(), ctx.clone(), Arc::new(AtomicBool::new(false)));
            let s = stop.clone();
            self.listing = Some((crate::later(move || {
                let r = list(&pogue, &s);
                ctx.request_repaint();
                r
            }), stop));
        }
    }

    /// The next time that it is needed it is asked again.
    pub fn forget(&mut self) {
        self.items = None;
    }
    pub fn dir(&self) -> PathBuf {
        self.inner.dir.clone()
    }

    pub fn pogue(&self) -> PathBuf {
        self.inner.pogue.clone()
    }

    pub fn going(&self) -> bool {
        lock(&self.inner.now).going.is_some()
    }

    fn pack(&self, items: Vec<Item>, ctx: &egui::Context) {
        let mut n = lock(&self.inner.now);
        for i in items {
            if !n.todo.iter().chain(n.going.iter().map(|g| &g.0)).any(|t| t.id == i.id) {
                n.todo.push_back(i);
            }
        }
        if n.going.is_none() && !n.todo.is_empty() {
            self.inner.stop.store(false, Ordering::SeqCst);
            // it is going from now on
            n.going = n.todo.front().map(|i| (i.clone(), 0.0));
            let (inner, ctx) = (self.inner.clone(), ctx.clone());
            std::thread::spawn(move || inner.work(&ctx));
        }
    }

    fn stop(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        lock(&self.inner.now).todo.clear();
    }
}
impl Drop for Library {
    fn drop(&mut self) {
        self.stop();
        if let Some(l) = &self.listing {
            l.1.store(true, Ordering::SeqCst);
        }
    }
}

/// Small pictures of games, read on a thread of their own when they are first shown.
#[derive(Default)]
struct Pictures {
    all: HashMap<PathBuf, Option<egui::TextureHandle>>,
    ask: Option<Sender<PathBuf>>,
    came: Option<Receiver<(PathBuf, egui::ColorImage)>>,
}
impl Pictures {
    fn get(&mut self, ctx: &egui::Context, file: &Path) -> Option<&egui::TextureHandle> {
        while let Some((f, i)) = self.came.as_ref().and_then(|c| c.try_recv().ok()) {
            let t = ctx.load_texture(f.to_string_lossy(), i, egui::TextureOptions::LINEAR);
            self.all.insert(f, Some(t));
        }
        if !self.all.contains_key(file) {
            self.all.insert(file.into(), None);
            if self.ask.is_none() {
                let (ask, asked) = channel::<PathBuf>();
                let (tx, came) = channel();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    for f in asked {
                        if let Some(i) = picture(&f) {
                            let _ = tx.send((f, i));
                            ctx.request_repaint();
                        }
                    }
                });
                (self.ask, self.came) = (Some(ask), Some(came));
            }
            let _ = self.ask.as_ref().map(|a| a.send(file.into()));
        }
        self.all.get(file)?.as_ref()
    }
}

fn picture(f: &Path) -> Option<egui::ColorImage> {
    if f.metadata().ok()?.len() > LARGEST_PICTURE {
        return None;
    }
    let mut r = image::ImageReader::open(f).ok()?.with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(8000), Some(8000), Some(256 << 20));
    r.limits(limits);
    let i = r.decode().ok()?.thumbnail(PICTURE, PICTURE).into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i))
}

#[derive(Default)]
pub struct Open {
    ticked: HashSet<String>,
    find: String,
}

impl App {
    /// Hears what became of games that were packed.
    pub(crate) fn go_on_with_library(&mut self, ctx: &egui::Context) {
        if let Some(r) = self.library.listing.as_ref().map(|l| l.0.try_recv()).filter(|r| *r != Err(std::sync::mpsc::TryRecvError::Empty)) {
            self.library.listing = None;
            self.library.items = Some(r.unwrap_or(Err(Trouble::TooOld)));
        }
        let done = std::mem::take(&mut lock(&self.library.inner.now).done);
        for (i, r) in done {
            match r {
                Ok(file) => self.games.add_own(file, i.origin(), ctx),
                Err(e) => {
                    let error = if let Trouble::Other(e) = &e { e.clone() } else { e.text() };
                    self.notice(ctx, true, t!("{title} wasn't added: {error}", title = i.title, error));
                }
            }
        }
    }

    /// The games of which the Pogue here has something newer.
    fn changed_since(&self) -> Vec<Item> {
        let Some(Ok(items)) = &self.library.items else { return vec![] };
        items.iter().filter(|i| i.why.is_none() && self.games.origin(&i.id).is_some_and(|o| *o != i.origin())).cloned().collect()
    }

    /// How far it is, with a button to stop it.
    pub(crate) fn packing(&mut self, ui: &mut Ui) {
        let (going, left) = {
            let n = lock(&self.library.inner.now);
            (n.going.clone(), n.todo.len())
        };
        let Some((i, far)) = going else { return };
        ui.horizontal(|ui| {
            ui.add(theme::counted(far).desired_width(200.0).show_percentage());
            if ui.button(t!("Stop")).clicked() {
                self.library.stop();
            }
            ui.add(egui::Label::new(t!("{title} is being taken from Pogue", title = i.title)).truncate());
        });
        if left > 0 {
            ui.label(RichText::new(tn!(left, "{n} more game after it", "{n} more games after it")).color(theme::dim(ui)));
        }
    }

    pub(crate) fn library_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        let ctx = ui.ctx().clone();
        ui.label(RichText::new(t!("Games from Pogue on this computer")).title().size(theme::HEADING));
        para(ui, RichText::new(t!("A copy of each game is made for the stations. Your saves, names and play time stay out of it, except saves that a game keeps in its own folder, as many DOS and Windows 3.x games do.")).color(theme::dim(ui)));
        ui.add_space(6.0);
        if self.library.items.is_none() {
            self.library.look(&ctx);
        }
        let looking = self.library.listing.is_some();
        let mut out = After::Stay;
        let items = match self.library.items.clone() {
            Some(Ok(items)) => items,
            Some(Err(e)) => {
                if !matches!(e, Trouble::NoPogue | Trouble::TooOld | Trouble::Station) {
                    para(ui, RichText::new(e.text()).color(theme::warn(ui)));
                }
                vec![]
            }
            None => vec![],
        };
        // it was installed, removed or set up otherwise since
        let gone = matches!(self.library.items, Some(Err(Trouble::NoPogue)));
        if self.library.items.is_some() && self.here.state().is_some_and(|s| gone != matches!(s, Err(Trouble::NoPogue))) && self.here.settled() {
            self.here.look(&ctx);
            self.library.forget();
        }
        // the Pogue here, or what is wrong with it
        let old = self.library.items == Some(Err(Trouble::TooOld));
        if self.pogue_here(ui, old, true) {
            self.next = Some(crate::dialogs::Dialog::Pull(Default::default()));
            return After::Close;
        }
        if looking {
            ui.horizontal(|ui| {
                crate::shade::turning(ui);
                ui.label(t!("Asking Pogue for its games…"));
            });
        } else if items.is_empty() && self.library.items.as_ref().is_some_and(|i| i.is_ok()) {
            ui.label(t!("Pogue has no games here."));
        }
        open.ticked.retain(|t| items.iter().any(|i| i.id == *t));
        if !items.is_empty() {
            ui.horizontal(|ui| {
                let l = ui.label(t!("Search"));
                ui.add(egui::TextEdit::singleline(&mut open.find).desired_width(220.0).roomy()).labelled_by(l.id);
            });
            ui.add_space(4.0);
            let find = open.find.to_lowercase();
            let shown: Vec<&Item> = items.iter().filter(|i| i.title.to_lowercase().contains(find.trim())).collect();
            let height = (ctx.screen_rect().height() - 470.0).max(140.0);
            egui::ScrollArea::vertical().id_salt("library").max_height(height).auto_shrink([false, true]).show_rows(ui, 38.0, shown.len(), |ui, rows| {
                for i in &shown[rows] {
                    self.library_row(ui, &ctx, i, &mut open.ticked);
                }
            });
        }
        ui.add_space(6.0);
        self.packing(ui);
        let picked: Vec<Item> = items.iter().filter(|i| open.ticked.contains(&i.id)).cloned().collect();
        let size: u64 = picked.iter().map(|i| i.size).sum();
        let room = free(self.library.inner.dir.ancestors().find(|d| d.is_dir()).unwrap_or(Path::new("/"))).saturating_sub(SPARE);
        if !picked.is_empty() {
            let text = t!("They take up to {size} on this computer. {room} are free.", size = megabytes(size), room = megabytes(room));
            ui.label(RichText::new(text).color(if size > room { theme::warn(ui) } else { theme::dim(ui) }));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let label = tn!(picked.len(), "Add {n} game", "Add {n} games");
            if !items.is_empty() && theme::colored(ui, !picked.is_empty() && size <= room, theme::PLAY, RichText::new(label).bold(), egui::vec2(140.0, theme::HIGH)).clicked() {
                self.library.pack(picked, &ctx);
                open.ticked.clear();
            }
            let changed = self.changed_since();
            if !changed.is_empty() && !looking && ui.button(tn!(changed.len(), "Make {n} changed game again", "Make {n} changed games again")).clicked() {
                self.library.pack(changed, &ctx);
            }
            if ui.add_enabled(!looking && !self.library.going(), egui::Button::new(t!("Look again"))).clicked() {
                self.library.look(&ctx);
                self.here.look(&ctx);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t!("Back to the games")).clicked() {
                    self.next = Some(crate::dialogs::Dialog::Games(Default::default()));
                    // the next time it is asked again
                    self.library.items = None;
                    out = After::Close;
                }
            });
        });
        out
    }

    fn library_row(&mut self, ui: &mut Ui, ctx: &egui::Context, i: &Item, ticked: &mut HashSet<String>) {
        let have = self.games.origin(&i.id).cloned();
        let (said, warn) = match (&i.why, &have) {
            (Some(w), _) => (w.clone(), true),
            (None, Some(o)) if *o != i.origin() => (t!("Changed since you added it").into(), true),
            (None, Some(_)) => (t!("Added").into(), false),
            _ if i.whole == Some(false) => (t!("Shares its prefix: what its installer put elsewhere stays behind").into(), true),
            _ => (String::new(), false),
        };
        ui.horizontal(|ui| {
            ui.set_min_height(38.0);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(34.0, theme::HIGH), egui::Sense::hover());
            if let Some(t) = i.cover.as_ref().and_then(|c| self.library.pictures.get(ctx, c)) {
                let s = t.size_vec2();
                let s = s * (34.0 / s.x.max(s.y).max(1.0));
                egui::Image::new((t.id(), s)).corner_radius(4.0).paint_at(ui, egui::Rect::from_center_size(rect.center(), s));
            }
            ui.allocate_ui_with_layout(egui::vec2(250.0, theme::HIGH), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_width(250.0);
                ui.set_max_width(250.0);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let mut on = ticked.contains(&i.id);
                if ui.add_enabled_ui(i.why.is_none(), |ui| theme::check(ui, &mut on, &i.title)).inner.changed() {
                    if on { ticked.insert(i.id.clone()) } else { ticked.remove(&i.id) };
                }
            });
            crate::station::cell(ui, 95.0, RichText::new(crate::station::kind(&i.kind)).color(theme::dim(ui)));
            crate::station::cell(ui, 70.0, RichText::new(if i.size > 0 { megabytes(i.size) } else { String::new() }).color(theme::dim(ui)));
            ui.add(egui::Label::new(RichText::new(&said).size(theme::NOTE).color(if warn { theme::warn(ui) } else { theme::dim(ui) })).wrap());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_files() {
        for (title, start) in [("../../etc/passwd", "etc passwd "), ("...", ""), ("Tux: Racer / 2", "Tux Racer 2 "), ("美咲", "美咲 ")] {
            let n = file_name("win:x", title);
            assert!(n.starts_with(start) && n.ends_with(".pogue") && !n.contains('/') && !n.starts_with('.'), "{n}");
        }
        assert_ne!(file_name("win:x", "A"), file_name("win:y", "A"));
        assert!(file_name("x", &"界".repeat(300)).len() < 200);
    }
}
