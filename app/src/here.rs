//! The Pogue of this computer, where games are added and tried before they go to the stations: what it is, and installing it.
use crate::dialogs::para;
use crate::fonts::Weight;
use crate::library::{run, Trouble};
use crate::net::Net;
use crate::updates::{lock, Inner as Updates};
use crate::{theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::update::{newer, sha256};
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

const LARGEST: u64 = 1 << 30;
/// What the offline installer begins with.
const INSTALLER: &str = "\n# Pogue offline installer:";

/// What a Pogue says of itself.
#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct State {
    pub version: String,
    /// It is in arcade mode.
    pub station: bool,
    /// Each app that is added gets a prefix of its own.
    pub own_prefixes: bool,
}

pub fn state(pogue: &Path, stop: &AtomicBool) -> Result<State, Trouble> {
    let mut all = String::new();
    run(pogue, &["--desk-state".as_ref()], stop, &mut |l| all += l)?;
    serde_json::from_str(&all[all.find('{').unwrap_or(0)..]).map_err(|_| Trouble::TooOld)
}

/// Whether its games can be worked with. One that is too old to say so is asked for them all the same.
pub fn regular(pogue: &Path, stop: &AtomicBool) -> Result<(), Trouble> {
    match state(pogue, stop) {
        Ok(s) if s.station => Err(Trouble::Station),
        Err(Trouble::NoPogue) => Err(Trouble::NoPogue),
        _ => Ok(()),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    No,
    /// So much of it is here, and of how much.
    Fetching(u64, u64),
    Installing,
}

struct Now {
    step: Step,
    error: Option<String>,
    /// It has just been installed.
    installed: bool,
}

struct Inner {
    pogue: PathBuf,
    /// A folder of its own.
    dir: PathBuf,
    net: Net,
    stop: AtomicBool,
    now: Mutex<Now>,
    updates: Arc<Updates>,
}

enum From {
    /// Its release, or the copy that is here when there is no internet.
    Release,
    File(PathBuf),
}

pub struct Here {
    inner: Arc<Inner>,
    state: Option<Result<State, Trouble>>,
    asking: Option<Receiver<Result<State, Trouble>>>,
    picking: Option<Receiver<Option<PathBuf>>>,
    /// It was installed from here since the app was started.
    fresh: bool,
    /// Counts what changed: whoever waits for this Pogue tries again.
    pub rev: u32,
}

fn version(program: &Path, stop: &AtomicBool) -> Option<String> {
    let mut said = None;
    run(program, &["--version".as_ref()], stop, &mut |l| {
        if let Some(v) = l.trim().strip_prefix("pogue ") {
            said.get_or_insert(v.to_string());
        }
    }).ok()?;
    said.filter(|v| pogue_arcade_protocol::update::is_version(v))
}

impl Inner {
    fn step(&self, s: Step) {
        lock(&self.now).step = s;
    }

    /// The published program, compared with its checksum.
    fn release(&self, to: &Path) -> Result<(), String> {
        let kept = self.updates.has("pogue");
        let copy = |sha: &str| -> Result<(), String> {
            std::fs::copy(self.updates.dir.join(sha), to).map_err(|e| crate::pull::unsaved(&e))?;
            if sha256(to).is_ok_and(|s| s.0 == sha) { Ok(()) } else { Err(t!("the copy on this computer is damaged").into()) }
        };
        let out = crate::updates::release(&self.net, "pogue", &["pogue-x86_64"]).and_then(|r| crate::updates::named(r, &self.net.signed(&self.dir)?, "pogue"));
        match out {
            Ok((_, sum, _)) if kept.as_ref().is_some_and(|k| k.sha256 == sum) => copy(&sum),
            Ok((_, sum, url)) => {
                let part = self.dir.join(format!("{sum}.part"));
                self.net.download(&url, &part, LARGEST, &mut |have, size| self.step(Step::Fetching(have, size)))?;
                if sha256(&part).is_ok_and(|s| s.0 == sum) {
                    std::fs::rename(&part, to).map_err(|e| crate::pull::unsaved(&e))
                } else {
                    let _ = std::fs::remove_file(&part);
                    Err(t!("it isn't the file that was published").into())
                }
            }
            Err(_) if kept.is_some() => copy(&kept.map(|k| k.sha256).unwrap_or_default()),
            Err(e) => Err(e.text()),
        }
    }

    fn install(&self, from: From) -> Result<(), String> {
        let fresh = !self.pogue.is_file();
        let io = |e: std::io::Error| crate::pull::unsaved(&e);
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        let program = self.dir.join("pogue");
        let _ = std::fs::remove_file(&program);
        let said = |t: Trouble| if let Trouble::Other(e) = t { e } else { t.text() };
        let mut installer = None;
        match from {
            From::Release => self.release(&program)?,
            From::File(f) => {
                let mut head = Vec::new();
                std::fs::File::open(&f).map_err(io)?.take(4096).read_to_end(&mut head).map_err(io)?;
                if head.starts_with(b"#!") && String::from_utf8_lossy(&head).contains(INSTALLER) {
                    installer = Some(f);
                } else if head.starts_with(b"\x7fELF") && f.metadata().map_err(io)?.len() <= LARGEST {
                    std::fs::copy(&f, &program).map_err(io)?;
                } else {
                    return Err(t!("the file is neither Pogue nor its offline installer").into());
                }
            }
        }
        self.step(Step::Installing);
        match installer {
            // (it checks itself, and never puts an older one in place)
            Some(f) => run(Path::new("bash"), &[f.as_os_str(), "--no-start".as_ref()], &self.stop, &mut |_| {}).map_err(said)?,
            None => {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).map_err(io)?;
                let new = version(&program, &self.stop).ok_or_else(|| t!("the file is neither Pogue nor its offline installer").to_string())?;
                if !fresh && version(&self.pogue, &self.stop).is_some_and(|v| newer(&v, &new)) {
                    return Err(t!("the Pogue on this computer is newer").into());
                }
                run(&program, &["--install-self".as_ref()], &self.stop, &mut |_| {}).map_err(said)?;
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
        if !self.pogue.is_file() {
            return Err(t!("it couldn't be installed").into());
        }
        // each game can be packed by itself then. One that was here keeps its settings
        if fresh {
            if let Err(e) = run(&self.pogue, &["--own-prefixes".as_ref()], &self.stop, &mut |_| {}) {
                eprintln!("pogue-manager: each app its own prefix: {}", e.text());
            }
        }
        Ok(())
    }
}

impl Here {
    pub(crate) fn new(pogue: PathBuf, dir: PathBuf, instead: Option<String>, updates: Arc<Updates>) -> Here {
        let now = Mutex::new(Now { step: Step::No, error: None, installed: false });
        Here { inner: Arc::new(Inner { pogue, dir, net: Net::new(instead), stop: AtomicBool::new(false), now, updates }), state: None, asking: None, picking: None, fresh: false, rev: 0 }
    }

    /// Asks it how it is.
    pub fn look(&mut self, ctx: &egui::Context) {
        if self.asking.is_none() {
            let (i, ctx) = (self.inner.clone(), ctx.clone());
            self.asking = Some(crate::later(move || {
                let r = state(&i.pogue, &i.stop);
                ctx.request_repaint();
                r
            }));
        }
    }
    pub fn state(&self) -> Option<&Result<State, Trouble>> {
        self.state.as_ref()
    }
    /// It can be given games, and what they run on.
    pub fn takes(&self) -> bool {
        self.settled() && matches!(&self.state, Some(Ok(s)) if !s.station)
    }
    /// Nothing is asked or installed now.
    pub fn settled(&self) -> bool {
        self.asking.is_none() && !self.busy()
    }
    fn busy(&self) -> bool {
        lock(&self.inner.now).step != Step::No
    }

    fn install(&self, from: From, ctx: &egui::Context) {
        {
            let mut n = lock(&self.inner.now);
            if n.step != Step::No {
                return;
            }
            (n.step, n.error) = (Step::Fetching(0, 0), None);
        }
        self.inner.net.stop(false);
        self.inner.stop.store(false, Ordering::SeqCst);
        let (i, ctx) = (self.inner.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| i.install(from))).unwrap_or_else(|_| Err(t!("it couldn't be installed").into()));
            let mut n = lock(&i.now);
            n.installed |= r.is_ok();
            n.error = r.err().filter(|_| !i.stop.load(Ordering::SeqCst));
            n.step = Step::No;
            drop(n);
            ctx.request_repaint();
        });
    }

    fn start(&self) -> std::io::Result<()> {
        use std::os::unix::process::CommandExt;
        let mut c = Command::new(&self.inner.pogue);
        // it goes on without this app
        let mut child = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}
impl Drop for Here {
    fn drop(&mut self) {
        self.inner.net.stop(true);
        // (what is being put in place is let through)
        if lock(&self.inner.now).step != Step::Installing {
            self.inner.stop.store(true, Ordering::SeqCst);
        }
    }
}

impl App {
    /// Hears how the Pogue here is.
    pub(crate) fn go_on_with_pogue(&mut self, ctx: &egui::Context) {
        if let Some(r) = self.here.asking.as_ref().map(|a| a.try_recv()).filter(|r| *r != Err(TryRecvError::Empty)) {
            self.here.asking = None;
            let new = Some(r.unwrap_or(Err(Trouble::TooOld)));
            if new != self.here.state {
                self.here.state = new;
                self.here.rev += 1;
                self.library.forget();
            }
        }
        let done = {
            let n = lock(&self.here.inner.now);
            n.installed && n.step == Step::No
        };
        if done && self.here.asking.is_none() {
            lock(&self.here.inner.now).installed = false;
            self.here.look(ctx);
            self.here.fresh = true;
        }
    }

    /// The Pogue on this computer: that there is none, and how it gets here; that it can't be used; or a setting that would leave
    /// something behind. True: the owner wants to take it from a station. `old`: it doesn't know what it is asked for. `stations`: that can
    /// be asked for.
    pub(crate) fn pogue_here(&mut self, ui: &mut Ui, old: bool, stations: bool) -> bool {
        let ctx = ui.ctx().clone();
        if self.here.state.is_none() {
            self.here.look(&ctx);
        }
        if let Some(r) = self.here.picking.as_ref().map(|p| p.try_recv()).filter(|r| *r != Err(TryRecvError::Empty)) {
            self.here.picking = None;
            if let Ok(Some(f)) = r {
                self.here.install(From::File(f), &ctx);
            }
        }
        let (step, error) = {
            let n = lock(&self.here.inner.now);
            (n.step, n.error.clone())
        };
        let mut from_station = false;
        match self.here.state.clone() {
            None => {}
            Some(Err(e)) if e == Trouble::NoPogue || old => {
                let none = e == Trouble::NoPogue;
                para(ui, RichText::new(if none { e.text() } else { Trouble::TooOld.text() }).color(theme::warn(ui)));
                if none {
                    para(ui, t!("Install it to add and try games here before you send them to the stations. It isn't a station itself, and nothing in it is locked."));
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if step == Step::No {
                        let label = if none { t!("Install Pogue") } else { t!("Update Pogue") };
                        if theme::colored(ui, true, theme::PLAY, RichText::new(label).bold(), egui::vec2(140.0, theme::HIGH)).clicked() {
                            self.here.install(From::Release, &ctx);
                        }
                        if ui.add_enabled(self.here.picking.is_none(), egui::Button::new(t!("From a file…"))).on_hover_text(t!("A Pogue program, or its offline installer")).clicked() {
                            let ctx = ctx.clone();
                            self.here.picking = Some(crate::later(move || {
                                let r = rfd::FileDialog::new().pick_file();
                                ctx.request_repaint();
                                r
                            }));
                        }
                        from_station = stations && ui.button(t!("From a station…")).clicked();
                    } else if let Step::Fetching(have, size) = step {
                        ui.add(theme::counted(if size > 0 { have as f32 / size as f32 } else { 0.0 }).desired_width(200.0).text(crate::dialogs::megabytes(have)));
                        if ui.button(t!("Stop")).clicked() {
                            self.here.inner.stop.store(true, Ordering::SeqCst);
                            self.here.inner.net.stop(true);
                        }
                    } else {
                        crate::shade::turning(ui);
                        ui.label(t!("Pogue is being installed…"));
                    }
                });
                if let Some(error) = error {
                    para(ui, RichText::new(t!("It didn't work: {error}", error)).color(theme::warn(ui)));
                }
                ui.add_space(6.0);
            }
            Some(Err(_)) => {}
            Some(Ok(s)) if s.station => {
                para(ui, RichText::new(Trouble::Station.text()).color(theme::warn(ui)));
                ui.horizontal(|ui| {
                    if ui.button(t!("Look again")).clicked() {
                        self.here.look(&ctx);
                        self.library.forget();
                    }
                });
                ui.add_space(6.0);
            }
            Some(Ok(s)) => {
                if self.here.fresh {
                    para(ui, t!("Pogue is installed. Start it to add games and try them, then send them to the stations from here."));
                }
                if !s.own_prefixes {
                    para(ui, RichText::new(t!("In this Pogue, Windows games share one prefix, so a part of a game can stay behind when it is sent. Games you add from now on can each get their own.")).color(theme::warn(ui)));
                }
                ui.horizontal(|ui| {
                    if ui.button(t!("Start Pogue")).clicked() {
                        if let Err(error) = self.here.start() {
                            self.notice(&ctx, true, t!("It didn't work: {error}", error));
                        }
                    }
                    if !s.own_prefixes && ui.add_enabled(self.here.asking.is_none(), egui::Button::new(t!("Give each its own prefix"))).clicked() {
                        let (i, ctx) = (self.here.inner.clone(), ctx.clone());
                        self.here.asking = Some(crate::later(move || {
                            let r = run(&i.pogue, &["--own-prefixes".as_ref()], &i.stop, &mut |_| {}).and_then(|()| state(&i.pogue, &i.stop));
                            ctx.request_repaint();
                            r
                        }));
                    }
                });
                ui.add_space(6.0);
            }
        }
        from_station
    }
}
