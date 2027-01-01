//! The windows over the stations: adding one, the questions before something is destroyed, the sessions, the settings, and the
//! code that opens the app.
use crate::theme::{Listed, Roomy};
use crate::fonts::Weight;
use crate::updates::{self, Busy, How};
use crate::{fonts, i18n, log, theme, App};
use eframe::egui::{self, Align2, Key, RichText, Ui};
use pogue_arcade_protocol::code::Wrong;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{Command, UNLIMITED};
use pogue_arcade_protocol::owner::{PairFailed, View};
use std::sync::mpsc::{Receiver, TryRecvError};

/// The longest name a player can be given here, in characters: as long as Pogue keeps it.
const LONGEST_NAME: usize = 15;

pub enum Dialog {
    Pair { address: String, code: String, going: Option<Receiver<Result<String, PairFailed>>>, said: Option<String> },
    /// `views` as they were when it was asked: the answer is meant for those sessions.
    New { views: Vec<View>, secs: u64 },
    End { views: Vec<View> },
    /// A game that hangs is closed: which one, by its id; empty for all.
    CloseGame { view: Box<View>, game: String },
    Remove { key: Public, name: String },
    Happened(Box<crate::happened::Open>),
    /// Another name for the player of the session there is.
    Rename { view: Box<View>, name: String, fixed: bool },
    Customers(Box<crate::customers::Open>),
    /// The visitor of a session is made a customer.
    Keep(Box<crate::customers::Keeping>),
    Anyway(Box<crate::customers::Anyway>),
    /// What customers and codes play on, and the rules for it.
    Credit(Box<crate::credit::Open>),
    /// Somebody is to be logged off at stations that can't be reached.
    Unreachable { id: String, stations: Vec<String> },
    /// What was played at a station.
    Played { key: Public, all: bool },
    Updates,
    /// Whether this app is to be replaced by a new version, and whether it can.
    Itself { can: bool },
    Files,
    Library(crate::library::Open),
    /// What a station has is fetched to this computer.
    Pull(Box<crate::pull::Open>),
    Own,
    /// Which stations give the others the shaders their games made.
    Shaders,
    Reports(crate::reports::Open),
    Games(crate::station::Sending),
    Station(crate::station::Open),
    Many(crate::station::Many),
    /// `going`: the new code is being set.
    Settings(Box<Settings>),
    /// A backup is gone back to, or something of it is taken back.
    Restore(Box<crate::backup::dialog::Restoring>),
}

impl Dialog {
    pub fn pair() -> Dialog {
        Dialog::Pair { address: String::new(), code: String::new(), going: None, said: None }
    }
    pub fn settings() -> Dialog {
        Dialog::Settings(Default::default())
    }
}

/// How long the time to wait after wrong codes is counted down here before it is looked up again.
const WAIT_SEEN: std::time::Duration = std::time::Duration::from_secs(5);

/// The app is closed with a code.
#[derive(Default)]
pub struct Opening {
    code: String,
    going: Option<Receiver<Result<(), Wrong>>>,
    wrong: bool,
    /// How many seconds more no code is taken, and when that was looked up.
    wait: Option<(std::time::Instant, u64)>,
}

pub(crate) enum After {
    Stay,
    Close,
}

/// The games that run at a station, as far as it says.
fn running(v: &View) -> &[pogue_arcade_protocol::message::Running] {
    v.status.as_ref().and_then(|s| s.running.as_deref()).unwrap_or_default()
}

pub(crate) fn para(ui: &mut Ui, text: impl Into<egui::WidgetText>) {
    ui.add(egui::Label::new(text).wrap());
}

/// "12.3 MB"
pub(crate) fn megabytes(b: u64) -> String {
    if b >= 1_000_000_000 {
        return format!("{:.1} GB", b as f64 / 1e9); // not translated: a number and its unit
    }
    format!("{:.1} MB", (b as f64 / 1e6).max(0.1)) // not translated: a number and its unit
}

fn names(views: &[View]) -> String {
    views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// Says what a session's end does: whether anything is destroyed that nobody can have back.
fn what_goes(ui: &mut Ui, views: &[View]) -> bool {
    let (theirs, visitors): (Vec<View>, Vec<View>) = views.iter().cloned().partition(|v| crate::customers::at(v).is_some());
    if !visitors.is_empty() {
        if !theirs.is_empty() {
            para(ui, RichText::new(names(&visitors)).bold());
        }
        para(ui, tn!(visitors.len(), "The games there are closed and everything its last visitor saved is destroyed. This can't be undone.",
                     "The games there are closed and everything their last visitors saved is destroyed. This can't be undone."));
    }
    if !theirs.is_empty() {
        if !visitors.is_empty() {
            para(ui, RichText::new(names(&theirs)).bold());
        }
        para(ui, t!("The games there are closed. What a customer saved is kept on this computer."));
    }
    !visitors.is_empty()
}

/// For a visitor alone: another way out.
fn keep_button(ui: &mut Ui, views: &[View]) -> Option<Dialog> {
    let [v] = views else { return None };
    if crate::customers::at(v).is_some() || !crate::customers::takes(v) {
        return None;
    }
    ui.button(t!("Keep as a customer…")).clicked().then(|| Dialog::Keep(Box::new(crate::customers::Keeping::of(v))))
}

/// The two answers to a question before something is destroyed. The harmless one has the keyboard.
pub(crate) fn answers(ui: &mut Ui, yes: &str) -> Option<bool> {
    let mut out = None;
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if theme::colored(ui, true, theme::STOP, RichText::new(yes).bold(), egui::vec2(120.0, theme::HIGH)).clicked() {
            out = Some(true);
        }
        let no = ui.add(egui::Button::new(t!("Cancel")).min_size(egui::vec2(100.0, theme::HIGH)));
        if ui.memory(|m| m.focused()).is_none() {
            no.request_focus();
        }
        if no.clicked() {
            out = Some(false);
        }
    });
    out
}

/// The settings as they are open.
#[derive(Default)]
pub struct Settings {
    section: usize,
    first: String,
    second: String,
    said: Option<String>,
    going: Option<Receiver<Result<(), String>>>,
    phones: crate::web::Open,
    backups: crate::backup::dialog::Open,
}
impl Settings {
    pub fn backups() -> Dialog {
        Dialog::Settings(Box::new(Settings { section: BACKUPS, ..Default::default() }))
    }
}
/// Which of the sections they are.
const BACKUPS: usize = 4;

fn about(ui: &mut Ui) {
        // the notices the licence asks for
        ui.label(RichText::new(format!("{} {}", crate::NAME, env!("CARGO_PKG_VERSION"))).bold()); // not translated: a name
        para(ui, RichText::new(t!("Free software under the GNU GPL, version 3 or later, without any warranty.")).size(theme::NOTE).color(theme::dim(ui)));
        para(ui, RichText::new("Based on pogue-manager by Geoff Woollams, https://github.com/geoffwoollams/pogue-manager").size(theme::NOTE).color(theme::dim(ui))); // not translated: the notice as it is
}

impl App {
    pub(crate) fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else { return };
        let width = match &d {
            Dialog::Happened(_) | Dialog::Customers(_) => (ctx.screen_rect().width() - 80.0).clamp(500.0, 900.0),
            Dialog::Library(_) => 760.0,
            Dialog::Updates | Dialog::Reports(_) | Dialog::Games(_) | Dialog::Station(_) | Dialog::Many(_) | Dialog::Own | Dialog::Shaders | Dialog::Pull(_) | Dialog::Restore(_) => 640.0,
            Dialog::Settings(_) => 860.0,
            Dialog::Pair { .. } => 480.0,
            Dialog::Credit(_) | Dialog::Files => 560.0,
            Dialog::Played { .. } => 640.0,
            _ => 440.0,
        };
        let m = theme::modal(ctx, "dialog", width, |ui| {
            match &mut d {
                Dialog::Pair { address, code, going, said } => self.pair_dialog(ui, address, code, going, said),
                Dialog::New { views, secs } => {
                    ui.label(RichText::new(t!("Begin a new session?")).title().size(theme::HEADING));
                    para(ui, RichText::new(names(views)).bold());
                    let destroys = what_goes(ui, views);
                    para(ui, if *secs == UNLIMITED { t!("The next visitor starts afresh, without a time limit.").into() } else { tn!(*secs / 60, "The next visitor starts afresh with {n} minute.", "The next visitor starts afresh with {n} minutes.") });
                    if let [v] = &views[..] {
                        self.who_field(ui, v);
                    }
                    let keep = keep_button(ui, views);
                    if keep.is_some() {
                        self.next = keep;
                        return After::Close;
                    }
                    match answers(ui, if destroys { t!("Destroy and begin") } else { t!("Begin it") }) {
                        Some(true) if self.undecided() => After::Stay,
                        Some(true) => {
                            self.begin(ctx, views, *secs, true);
                            self.no_limit = false;
                            After::Close
                        }
                        Some(false) => After::Close,
                        None => After::Stay,
                    }
                }
                Dialog::End { views } => {
                    ui.label(RichText::new(t!("End the session?")).title().size(theme::HEADING));
                    para(ui, RichText::new(names(views)).bold());
                    let destroys = what_goes(ui, views);
                    let keep = keep_button(ui, views);
                    if keep.is_some() {
                        self.next = keep;
                        return After::Close;
                    }
                    match answers(ui, if destroys { t!("Destroy and end") } else { t!("End it") }) {
                        Some(true) => {
                            self.give(ctx, views, &Command::EndSession);
                            After::Close
                        }
                        Some(false) => After::Close,
                        None => After::Stay,
                    }
                }
                Dialog::CloseGame { view, game } => {
                    ui.label(RichText::new(t!("Force close the game?")).title().size(theme::HEADING));
                    para(ui, RichText::new(&view.name).bold());
                    let all = running(view);
                    if let [one] = all {
                        para(ui, &one.title);
                    } else {
                        for r in all {
                            theme::radio(ui, game, r.id.clone(), &r.title);
                        }
                        theme::radio(ui, game, String::new(), t!("All of them"));
                    }
                    para(ui, t!("What wasn't saved in it is lost. The session, its time and what was saved stay, and the station goes back to its games."));
                    match answers(ui, t!("Force close")) {
                        Some(true) => {
                            // (the session it was asked for)
                            self.console.give(&view.key, Some(crate::session(view)), Command::CloseGame { game: game.clone(), by: String::new() });
                            After::Close
                        }
                        Some(false) => After::Close,
                        None => After::Stay,
                    }
                }
                Dialog::Remove { key, name } => {
                    ui.label(RichText::new(t!("Take {name} off the list?", name)).title().size(theme::HEADING));
                    para(ui, t!("To give it time from here again, you have to add it with a new code. A session that is running there goes on until its time is up."));
                    match answers(ui, t!("Take it off")) {
                        Some(true) => {
                            if let Err(error) = self.console.remove(key) {
                                self.notice(ctx, true, t!("The list of stations couldn't be saved: {error}", error));
                            }
                            After::Close
                        }
                        Some(false) => After::Close,
                        None => After::Stay,
                    }
                }
                Dialog::Customers(open) => self.customers_dialog(ui, open),
                Dialog::Keep(k) => self.keep_dialog(ui, k),
                Dialog::Anyway(a) => self.anyway_dialog(ui, a),
                Dialog::Credit(open) => self.credit_dialog(ui, open),
                Dialog::Unreachable { id, stations } => self.unreachable_dialog(ui, id, stations),
                Dialog::Played { key, all } => self.played_dialog(ui, key, all),
                Dialog::Updates => self.updates_dialog(ui),
                Dialog::Itself { can } => if self.itself_dialog(ui, *can) { After::Close } else { After::Stay },
                Dialog::Files => self.files_dialog(ui),
                Dialog::Own => self.own_dialog(ui),
                Dialog::Shaders => self.shaders_dialog(ui),
                Dialog::Library(open) => self.library_dialog(ui, open),
                Dialog::Pull(open) => self.pull_dialog(ui, open),
                Dialog::Reports(open) => self.reports_dialog(ui, open),
                Dialog::Games(open) => self.games_dialog(ui, open),
                Dialog::Station(open) => self.station_dialog(ui, open),
                Dialog::Many(open) => self.many_dialog(ui, open),
                Dialog::Happened(open) => self.happened_dialog(ui, open),
                Dialog::Rename { view, name, fixed } => self.rename_dialog(ui, view, name, fixed),
                Dialog::Restore(open) => self.restore_dialog(ui, open),
                Dialog::Settings(open) => self.settings_dialog(ui, open),
            }
        });
        // while a station is being added its answer is waited for
        let busy = matches!(&d, Dialog::Pair { going: Some(_), .. }) || matches!(&d, Dialog::Restore(r) if r.busy());
        if matches!(m.inner, After::Stay) && (busy || !m.should_close()) {
            self.dialog = Some(d);
        } else if matches!(d, Dialog::New { .. }) {
            (self.player, self.customer) = Default::default();
        } else if let Dialog::Customers(open) = &mut d {
            if !self.leave_customers(ctx, open) {
                self.dialog = Some(d);
            }
        }
        if let Some(next) = self.next.take() {
            if let Some(Dialog::Customers(mut open)) = self.dialog.replace(next) {
                self.leave_customers(ctx, &mut open);
            }
        }
    }

    fn pair_dialog(&mut self, ui: &mut Ui, address: &mut String, code: &mut String, going: &mut Option<Receiver<Result<String, PairFailed>>>, said: &mut Option<String>) -> After {
        ui.label(RichText::new(t!("Add a station")).title().size(theme::HEADING));
        para(ui, t!("At the station, open arcade mode in Pogue's settings and let it show a code. Choose the station here and type the code in."));
        ui.add_space(6.0);
        let mut done = false;
        if let Some(rx) = going {
            match rx.try_recv() {
                Ok(Ok(name)) => {
                    self.notice(ui.ctx(), false, t!("{name} was added.", name));
                    done = true;
                }
                Ok(Err(e)) => {
                    *said = Some(crate::web::pair_failed(e));
                    code.clear();
                    *going = None;
                }
                Err(TryRecvError::Disconnected) => *going = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if done {
            return After::Close;
        }
        let busy = going.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            let found = self.console.found();
            if found.is_empty() {
                ui.horizontal(|ui| {
                    crate::shade::turning(ui);
                    ui.label(t!("Looking for stations on the network…"));
                });
            } else {
                ui.label(RichText::new(t!("Found on the network")).bold());
                egui::ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                    for f in found {
                        let Some(a) = f.addrs.first() else { continue };
                        let a = if a.port() == pogue_arcade_protocol::PORT && a.is_ipv4() { a.ip().to_string() } else { a.to_string() };
                        let text = format!("{}   {a}", f.name);
                        if ui.add(theme::choice(text, *address == a).min_size(egui::vec2(ui.available_width(), theme::HIGH))).clicked() {
                            *address = a;
                            ui.memory_mut(|m| m.request_focus(egui::Id::new("pair code")));
                        }
                    }
                });
            }
            ui.add_space(6.0);
            egui::Grid::new("pair").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                let l = ui.label(t!("Address"));
                ui.add(egui::TextEdit::singleline(address).desired_width(280.0).char_limit(200).roomy()).labelled_by(l.id);
                ui.end_row();
                let l = ui.label(t!("Code"));
                ui.add(egui::TextEdit::singleline(code).id(egui::Id::new("pair code")).desired_width(150.0).char_limit(12).font(egui::TextStyle::Heading).roomy()).labelled_by(l.id);
                ui.end_row();
            });
        });
        if let Some(s) = said {
            ui.colored_label(theme::red(ui), s.as_str());
        }
        ui.add_space(4.0);
        // a line of its own: in some languages it is too long to stand beside the others
        let many = ui.add_enabled(!busy, egui::Button::new(t!("Set up many at once…"))).clicked();
        ui.add_space(8.0);
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            let ready = !busy && !address.trim().is_empty() && code.chars().filter(|c| c.is_ascii_digit()).count() == pogue_arcade_protocol::CODE_DIGITS;
            let go = theme::colored(ui, ready, theme::PLAY, RichText::new(t!("Add")).bold(), egui::vec2(120.0, theme::HIGH)).clicked();
            if ready && (go || ui.input(|i| i.key_pressed(Key::Enter))) {
                *said = None;
                *going = Some(self.console.pair_later(address.clone(), code.clone()));
            }
            if ui.add_enabled(!busy, egui::Button::new(t!("Cancel")).min_size(egui::vec2(100.0, theme::HIGH))).clicked() {
                out = After::Close;
            }
            if busy {
                crate::shade::turning(ui);
            }
        });
        if many {
            self.next = Some(Dialog::Many(Default::default()));
            return After::Close;
        }
        out
    }

    fn updates_dialog(&mut self, ui: &mut Ui) -> After {
        ui.label(RichText::new(t!("Updates")).title().size(theme::HEADING));
        para(ui, RichText::new(t!("Each file is downloaded once, to this computer, and the stations get it from here.")).color(theme::dim(ui)));
        ui.add_space(4.0);
        let busy = self.updates.busy();
        ui.horizontal(|ui| {
            if busy == Busy::Looking || self.itself.step() == crate::itself::Step::Looking {
                crate::shade::turning(ui);
                ui.label(t!("Looking for updates…"));
            } else if let Some(t) = self.updates.looked().max(self.itself.looked()) {
                ui.label(t!("Last looked: {time}", time = log::time(t)));
            }
            if ui.add_enabled(busy == Busy::No, egui::Button::new(t!("Look now"))).clicked() {
                self.updates.look(&self.stations, self.settings.look, true);
                self.itself.look(self.settings.look, true);
            }
        });
        self.itself_line(ui, false);
        if self.next.is_some() {
            return After::Close;
        }
        if let Some(error) = self.updates.error().or_else(|| self.itself.unknown()) {
            ui.add(egui::Label::new(RichText::new(t!("It didn't work: {error}", error)).color(theme::warn(ui))).wrap());
        }

        // what the stations lack between them, one line for each kind of game
        let mut files: Vec<updates::Found> = Vec::new();
        for f in self.stations.iter().flat_map(|v| self.updates.lacks(v)) {
            if !files.contains(&f) {
                files.push(f);
            }
        }
        let missing: Vec<_> = files.iter().filter(|f| self.updates.size(f).is_none()).cloned().collect();
        let mut groups: Vec<&str> = Vec::new();
        for f in &files {
            let g = updates::group(&f.part);
            if !groups.contains(&g) {
                groups.push(g);
            }
        }
        let width = ui.available_width();
        let cell = |ui: &mut Ui, w: f32, text: RichText| {
            ui.allocate_ui_with_layout(egui::vec2(w, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_width(w);
                let text = theme::fit(ui, text, w);
                ui.add(egui::Label::new(text).truncate());
            });
        };
        let height = (ui.ctx().screen_rect().height() - 400.0).max(120.0);
        ui.add_space(6.0);
        if groups.is_empty() {
            if self.updates.looked().is_some() && self.stations.iter().any(|v| v.parts.is_some()) {
                ui.label(t!("The stations have everything that is new."));
            }
        } else {
            ui.label(RichText::new(t!("New")).bold());
            egui::ScrollArea::vertical().id_salt("new").max_height(height * 0.4).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().interact_size.y = theme::ROW;
                for g in groups {
                    let of: Vec<_> = files.iter().filter(|f| updates::group(&f.part) == g).collect();
                    // a version that is only a checksum says nothing
                    let version = of.iter().map(|f| f.version.as_str()).find(|v| v.contains(['.', '-'])).map_or("", updates::plain_version);
                    let size: Option<u64> = of.iter().map(|f| self.updates.size(f)).sum();
                    ui.horizontal(|ui| {
                        cell(ui, 230.0, RichText::new(updates::title(g)));
                        cell(ui, 160.0, RichText::new(version).color(theme::dim(ui)));
                        cell(ui, width - 430.0, RichText::new(size.map(megabytes).unwrap_or_else(|| t!("Not downloaded yet").into())).color(theme::dim(ui)));
                    });
                }
            });
        }
        if let Busy::Fetching { part, have, size } = &busy {
            ui.horizontal(|ui| {
                let done = if *size > 0 { *have as f32 / *size as f32 } else { 0.0 };
                ui.add(theme::counted(done).desired_width(300.0).text(megabytes(*have)));
                ui.label(updates::title(updates::group(part)));
                if ui.button(t!("Stop")).clicked() {
                    self.updates.stop();
                }
            });
        } else if !missing.is_empty() && ui.horizontal(|ui| theme::colored(ui, busy == Busy::No, theme::PLAY, RichText::new(t!("Download")).bold(), egui::vec2(120.0, theme::HIGH))).inner.clicked() {
            self.updates.fetch(missing.clone());
        }

        let hows: Vec<(View, How)> = self.stations.iter().map(|v| (v.clone(), self.updates.how(v))).collect();
        if !hows.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new(t!("Stations")).bold());
            egui::ScrollArea::vertical().id_salt("stations").max_height(height * 0.6).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().interact_size.y = theme::ROW;
                for (v, how) in &hows {
                    ui.horizontal(|ui| {
                        cell(ui, 190.0, RichText::new(&v.name));
                        // not translated: a name and a number
                        cell(ui, 110.0, RichText::new(v.status.as_ref().map(|s| format!("Pogue {}", s.version)).unwrap_or_default()).color(theme::dim(ui)));
                        cell(ui, width - 320.0, RichText::new(if *how == How::Unknown { crate::tile::says(crate::kind(v)).to_string() } else { how.text() }));
                    });
                    if let Some(why) = how.why() {
                        para(ui, RichText::new(why).color(theme::warn(ui)).size(theme::NOTE));
                    }
                }
            });
        }
        ui.add_space(8.0);
        if theme::check(ui, &mut self.settings.install, t!("Install as soon as a station is free")).changed() {
            self.save_settings(ui.ctx());
            self.change_updates();
        }
        para(ui, RichText::new(t!("Nobody who plays is interrupted: a station with a visitor receives the files slowly and installs them once the session has ended.")).size(theme::NOTE).color(theme::dim(ui)));
        ui.add_space(8.0);
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            let ready: Vec<View> = self.can_update(&self.stations).into_iter().filter(|v| self.updates.package(v).is_some()).collect();
            if theme::colored(ui, !ready.is_empty(), theme::PLAY, RichText::new(t!("Update all")).bold(), egui::vec2(140.0, theme::HIGH)).clicked() {
                self.send_updates(&ready);
            }
            let going: Vec<Public> = hows.iter().filter(|h| self.updates.stoppable(&h.0)).map(|h| h.0.key).collect();
            if !going.is_empty() && ui.button(t!("Stop the updates")).on_hover_text(t!("What is being installed already is finished.")).clicked() {
                for k in going {
                    self.console.stop_update(&k);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t!("Close")).clicked() {
                    out = After::Close;
                }
                let text = RichText::new(t!("Files for the stations"));
                let r = if self.files_unasked() { theme::colored(ui, true, theme::FOCUS, text, egui::Vec2::ZERO) } else { ui.button(text) };
                if r.on_hover_text(t!("What games run on besides Pogue itself")).clicked() {
                    self.next = Some(Dialog::Files);
                    out = After::Close;
                }
            });
        });
        out
    }

    /// The name of a new session's player, for a station that knows names.
    pub(crate) fn name_field(&mut self, ui: &mut Ui, v: &View) {
        if !crate::has_names(v) {
            return;
        }
        ui.horizontal(|ui| {
            let l = ui.label(t!("Name (optional)"));
            let w = (ui.available_width() - 4.0).clamp(80.0, 180.0);
            let hint = theme::fit(ui, RichText::new(t!("will be asked at the station")), w - 8.0);
            ui.add(egui::TextEdit::singleline(&mut self.player.0).desired_width(w).char_limit(LONGEST_NAME).hint_text(hint).roomy()).labelled_by(l.id);
        });
        if !self.player.0.trim().is_empty() {
            theme::check(ui, &mut self.player.1, t!("The visitor can't change it"));
        }
    }

    fn rename_dialog(&mut self, ui: &mut Ui, view: &View, name: &mut String, fixed: &mut bool) -> After {
        ui.label(RichText::new(t!("Rename the player")).title().size(theme::HEADING));
        para(ui, RichText::new(&view.name).bold());
        para(ui, t!("Others see this name when they play together, and it is in the log. Games that are open get it when they are started again."));
        let l = ui.label(t!("Name"));
        let e = ui.add(egui::TextEdit::singleline(name).desired_width(240.0).char_limit(LONGEST_NAME).roomy()).labelled_by(l.id);
        if ui.memory(|m| m.focused()).is_none() {
            e.request_focus();
        }
        theme::check(ui, fixed, t!("The visitor can't change it again"));
        ui.add_space(10.0);
        let enter = e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            let ready = !name.trim().is_empty();
            if (theme::colored(ui, ready, theme::PLAY, RichText::new(t!("Rename")).bold(), egui::vec2(120.0, theme::HIGH)).clicked() || enter) && ready {
                self.give(&ui.ctx().clone(), std::slice::from_ref(view), &Command::Rename { name: name.trim().into(), fixed: *fixed });
                out = After::Close;
            }
            if ui.add(egui::Button::new(t!("Cancel")).min_size(egui::vec2(100.0, theme::HIGH))).clicked() {
                out = After::Close;
            }
        });
        out
    }

    pub(crate) fn log_dialog(&mut self, ui: &mut Ui, sure: &mut bool) -> After {
        para(ui, RichText::new(t!("Kept on this computer only.")).color(theme::dim(ui)));
        ui.add_space(4.0);
        let n = self.log.entries.len();
        if n == 0 {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.label(t!("No sessions yet")));
            ui.add_space(30.0);
        } else {
            let w = [170.0, 140.0, 150.0, 140.0];
            let row = |ui: &mut Ui, cells: [RichText; 4]| {
                ui.horizontal(|ui| {
                    for (c, w) in cells.into_iter().zip(w) {
                        ui.allocate_ui_with_layout(egui::vec2(w, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(w);
                            let c = theme::fit(ui, c, w);
                            ui.add(egui::Label::new(c).truncate());
                        });
                    }
                });
            };
            row(ui, [t!("Station"), t!("Started"), t!("Minutes given"), t!("End")].map(|t| RichText::new(t).bold()));
            egui::ScrollArea::vertical().max_height((ui.ctx().screen_rect().height() - 350.0).max(120.0)).auto_shrink([false, true]).show_rows(ui, 20.0, n, |ui, range| {
                ui.spacing_mut().interact_size.y = 20.0;
                for i in range {
                    // the newest first
                    let e = &self.log.entries[n - 1 - i];
                    let end = match e.end {
                        Some(t) => log::time(t),
                        None if e.over => t!("not known").into(),
                        None => t!("goes on").into(),
                    };
                    row(ui, [e.station.clone(), log::time(e.start), log::minutes(e.given_secs).to_string(), end].map(RichText::new));
                }
            });
        }
        ui.add_space(10.0);
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            if ui.add_enabled(n > 0, egui::Button::new(t!("Save as CSV…"))).clicked() {
                let (csv, ctx) = (self.log.csv(), ui.ctx().clone());
                self.saving = Some(crate::later(move || {
                    let r = rfd::FileDialog::new().set_file_name("sessions.csv").add_filter("CSV", &["csv"]).save_file().map(|p| crate::write_private(&p, csv.as_bytes()).map(|_| p).map_err(|e| e.to_string()));
                    ctx.request_repaint();
                    r
                }));
            }
            if *sure {
                ui.label(t!("Empty the list?"));
                if theme::colored(ui, true, theme::STOP, RichText::new(t!("Empty it")), egui::Vec2::ZERO).clicked() {
                    self.log.clear();
                    *sure = false;
                }
                if ui.button(t!("Cancel")).clicked() {
                    *sure = false;
                }
            } else if ui.add_enabled(self.log.entries.iter().any(|e| e.over), egui::Button::new(t!("Empty the list…"))).clicked() {
                *sure = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t!("Close")).clicked() {
                    out = After::Close;
                }
            });
        });
        out
    }

    /// The sections on the left, the one that is chosen on the right: as in Pogue.
    fn settings_dialog(&mut self, ui: &mut Ui, open: &mut Settings) -> After {
        let names = [("⚙", t!("General")), ("⟳", t!("Updates")), ("🔒", t!("Security")), ("📱", t!("Phones")), ("💾", t!("Backups")), ("ℹ", t!("About"))];
        let close = ui.horizontal(|ui| {
            ui.label(RichText::new(t!("Settings")).title().size(theme::HEADING));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.button(RichText::new("×").size(theme::HEADING)).on_hover_text(t!("Close")).clicked()).inner
        }).inner;
        let (back, on) = ui.input_mut(|i| (i.consume_key(egui::Modifiers::COMMAND, egui::Key::PageUp), i.consume_key(egui::Modifiers::COMMAND, egui::Key::PageDown)));
        if back || on {
            open.section = (open.section + if on { 1 } else { names.len() - 1 }) % names.len();
        }
        let height = (theme::room(ui.ctx()).y - 2.0 * theme::HIGH - 3.0 * ui.spacing().item_spacing.y - 4.0).clamp(160.0, 560.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
        // as wide as the longest of their names
        let font = egui::FontId::new(theme::LARGE, egui::TextStyle::Button.resolve(ui.style()).family);
        let wide = |ui: &Ui, text: &str| ui.painter().layout_no_wrap(text.into(), font.clone(), egui::Color32::WHITE).size().x.ceil();
        let icons = names.iter().map(|n| wide(ui, n.0)).fold(0.0, f32::max);
        let pad = 14.0;
        let list = (icons + 10.0 + names.iter().map(|n| wide(ui, n.1)).fold(0.0, f32::max) + 2.0 * pad + 1.0).clamp(170.0, 270.0);
        ui.painter().vline(rect.min.x + list + 12.0, rect.y_range(), ui.visuals().widgets.noninteractive.bg_stroke);
        let mut left = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(rect.min, egui::vec2(list, height))).layout(egui::Layout::top_down(egui::Align::Min)));
        left.spacing_mut().item_spacing.y = 4.0;
        for (n, (icon, name)) in names.into_iter().enumerate() {
            let chosen = n == open.section;
            let r = left.scope(|ui| {
                if !chosen {
                    ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                }
                ui.add(theme::choice("", chosen).min_size(egui::vec2(list, (height / names.len() as f32 - 4.0).min(42.0))))
            }).inner;
            r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, chosen, name));
            let color = if chosen { left.visuals().selection.stroke.color } else { left.style().interact(&r).text_color() };
            let (x, y) = (r.rect.left() + pad, r.rect.center().y);
            // (their pictures aren't all as wide: each is in the middle of a column, and the names begin at one line)
            left.painter().text(egui::pos2(x + icons / 2.0, y), egui::Align2::CENTER_CENTER, icon, font.clone(), color);
            let mut text = egui::text::LayoutJob::simple_singleline(name.into(), font.clone(), color);
            text.wrap = egui::text::TextWrapping::truncate_at_width(r.rect.right() - x - icons - 10.0 - pad);
            let text = left.fonts(|f| f.layout_job(text));
            left.painter().galley(egui::pos2(x + icons + 10.0, y - text.size().y / 2.0), text, color);
            if r.clicked() {
                open.section = n;
            }
        }
        let mut right = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(egui::pos2(rect.min.x + list + 32.0, rect.min.y), rect.max)).layout(egui::Layout::top_down(egui::Align::Min)));
        egui::ScrollArea::vertical().id_salt(("settings", open.section)).drag_to_scroll(false).max_height(height).auto_shrink([false, false]).show(&mut right, |ui| {
            ui.set_max_width(ui.available_width() - 8.0);
            match open.section {
                0 => self.general_settings(ui),
                1 => self.update_settings(ui),
                2 => self.code_settings(ui, open),
                3 => self.phone_settings(ui, &mut open.phones),
                BACKUPS => self.backup_settings(ui, &mut open.backups),
                _ => about(ui),
            }
        });
        ui.add_space(4.0);
        if ui.button(t!("Close")).clicked() || close { After::Close } else { After::Stay }
    }

    fn general_settings(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.label(t!("Language"));
            let mut new = self.settings.language.clone();
            let system = t!("The system's");
            let shown = new.as_ref().and_then(|c| i18n::LANGUAGES.iter().find(|l| l.code == c)).map(|l| l.name).unwrap_or(system);
            egui::ComboBox::from_id_salt("language").selected_text(shown).width(220.0).height(420.0).list(ui, |ui| {
                ui.selectable_value(&mut new, None, system);
                for l in i18n::LANGUAGES {
                    ui.selectable_value(&mut new, Some(l.code.to_string()), l.name);
                }
            });
            if new != self.settings.language {
                self.settings.language = new;
                i18n::set(self.settings.language.as_deref());
                fonts::setup(&ctx);
                self.save_settings(&ctx);
            }
        });
        if theme::check(ui, &mut self.settings.sound, t!("A sound when a station's time is up")).changed() {
            self.save_settings(&ctx);
            if self.settings.sound {
                crate::sound::play(&self.dir);
            }
        }
        if self.stations.iter().any(crate::games::closes_itself) {
            ui.add_space(8.0);
            ui.label(RichText::new(t!("When the time is over")).bold());
            let l = ui.add(egui::Label::new(t!("Minutes until a session is closed whose time is over (0: never)")).wrap());
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.settings.close_after).range(0..=240).update_while_editing(true)).labelled_by(l.id);
                if ui.button(t!("Set it at all stations")).clicked() {
                    let n = self.settings.close_after;
                    self.games.set_all(&self.stations, crate::games::CLOSE_AFTER, pogue_arcade_protocol::message::Value::Number(n as i64));
                    self.save_settings(&ctx);
                }
            });
            para(ui, RichText::new(t!("Until then more time goes on where it was. After that the games are closed and everything the visitor saved is destroyed. A single station can have another number, in its settings.")).color(theme::dim(ui)));
        }
    }

    fn update_settings(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            let l = ui.label(t!("Look for updates"));
            let before = self.settings.look;
            egui::ComboBox::from_id_salt("look").selected_text(before.text()).width(220.0).list(ui, |ui| {
                for o in crate::itself::Often::ALL {
                    ui.selectable_value(&mut self.settings.look, o, o.text());
                }
            }).response.labelled_by(l.id);
            if self.settings.look != before {
                self.save_settings(&ctx);
            }
        });
        para(ui, RichText::new(t!("For this app and for the stations. This app is only updated after you say yes.")).size(theme::NOTE).color(theme::dim(ui)));
    }

    fn code_settings(&mut self, ui: &mut Ui, open: &mut Settings) {
        let ctx = ui.ctx().clone();
        let Settings { first, second, said, going, .. } = open;
        ui.label(RichText::new(t!("A code to open this app")).bold());
        if let Some(r) = going.as_ref().map(|g| g.try_recv()).filter(|r| *r != Err(TryRecvError::Empty)) {
            *going = None;
            self.has_code = (std::time::Instant::now(), self.code.is_set());
            *said = Some(match r {
                Ok(Ok(())) => {
                    first.clear();
                    second.clear();
                    t!("The code is set.").into()
                }
                Ok(Err(error)) => t!("It didn't work: {error}", error),
                Err(_) => return,
            });
        }
        let set = self.has_code.1;
        para(ui, RichText::new(if set { t!("It is asked for each time the app starts, and after you lock it.") } else { t!("Without one, anyone at this computer can give time.") }).color(theme::dim(ui)));
        egui::Grid::new("code").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            for (label, text) in [(if set { t!("New code") } else { t!("Code for this app") }, &mut *first), (t!("Again"), &mut *second)] {
                let l = ui.label(label);
                ui.add(egui::TextEdit::singleline(text).password(true).desired_width(200.0).char_limit(100).roomy()).labelled_by(l.id);
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(!first.is_empty() && going.is_none(), egui::Button::new(if set { t!("Change the code") } else { t!("Set the code") })).clicked() {
                *said = if first.chars().count() < 4 {
                    Some(t!("At least four characters, please.").into())
                } else if first != second {
                    Some(t!("The two aren't the same.").into())
                } else {
                    // making it hard to guess takes a moment: the window goes on meanwhile
                    let (code, text, ctx) = (self.code.clone(), first.clone(), ctx.clone());
                    *going = Some(crate::later(move || {
                        let r = code.set(&text);
                        ctx.request_repaint();
                        r
                    }));
                    None
                };
            }
            if set && ui.add_enabled(going.is_none(), egui::Button::new(t!("Open without a code"))).clicked() {
                *said = self.code.remove().err().map(|error| t!("It didn't work: {error}", error));
                self.has_code = (std::time::Instant::now(), self.code.is_set());
            }
        });
        if let Some(s) = said {
            ui.label(s.as_str());
        }
    }

    pub(crate) fn show_closed(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |_| {});
        let mut open = false;
        let Some(o) = &mut self.closed else { return };
        if let Some(rx) = &o.going {
            match rx.try_recv() {
                Ok(Ok(())) => open = true,
                Ok(Err(e)) => {
                    if let Wrong::File(e) = &e {
                        eprintln!("pogue-manager: the code: {e}");
                    }
                    o.wrong = true;
                    (o.going, o.wait) = (None, None);
                }
                Err(TryRecvError::Disconnected) => (o.going, o.wait) = (None, None),
                Err(TryRecvError::Empty) => {}
            }
        }
        // looked up in its file after each try and now and then, not for every picture; never while a try is looked at, which
        // would wait for that
        if o.going.is_none() && o.wait.is_none_or(|w| w.0.elapsed() > WAIT_SEEN) {
            o.wait = Some((std::time::Instant::now(), self.code.wait()));
        }
        let wait = o.wait.map_or(0, |(at, secs)| secs.saturating_sub(at.elapsed().as_secs()));
        if wait > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        egui::Window::new("closed").title_bar(false).frame(egui::Frame::window(&ctx.style()).inner_margin(theme::DIALOG_PAD)).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(80.0, 80.0)));
                ui.label(RichText::new(crate::NAME).title().size(theme::HEADING));
                ui.add_space(6.0);
                let l = ui.label(t!("Type the code to open it"));
                let ready = o.going.is_none() && wait == 0;
                let e = ui.add_enabled(ready, egui::TextEdit::singleline(&mut o.code).password(true).desired_width(200.0).char_limit(100).roomy()).labelled_by(l.id);
                let enter = e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ready && !enter && ui.memory(|m| m.focused()).is_none() {
                    e.request_focus();
                }
                ui.add_space(4.0);
                let go = theme::colored(ui, ready && !o.code.is_empty(), theme::PLAY, RichText::new(t!("Open")).bold(), egui::vec2(200.0, theme::HIGH)).clicked();
                if ready && !o.code.is_empty() && (go || enter) {
                    let (code, text, ctx) = (self.code.clone(), std::mem::take(&mut o.code), ctx.clone());
                    o.going = Some(crate::later(move || {
                        let r = code.check(&text);
                        ctx.request_repaint();
                        r
                    }));
                }
                if wait > 0 {
                    ui.colored_label(theme::warn(ui), tn!(wait, "Too many wrong codes: wait {n} second.", "Too many wrong codes: wait {n} seconds."));
                } else if o.wrong && o.going.is_none() {
                    ui.colored_label(theme::red(ui), t!("That isn't the code."));
                }
                ui.add_space(8.0);
            });
        });
        if open {
            self.closed = None;
        }
    }
}
