//! Games and settings for the stations, and setting up many new ones at once.
use crate::theme::{Listed, Roomy};
use crate::dialogs::{megabytes, para, After, Dialog};
use crate::fonts::Weight;
use crate::games::{why, New};
use crate::{i18n, log, theme, updates, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{Change, Game, Secret, Setting, Takes, Value};
use pogue_arcade_protocol::owner::{Link, View};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

/// The games to send, and where to.
#[derive(Default)]
pub struct Sending {
    /// Empty: to all.
    to: Vec<Public>,
    ticked: HashSet<String>,
    /// Not now but at this hour.
    at: Option<u32>,
    picking: Option<Receiver<Option<Vec<PathBuf>>>>,
}
impl Sending {
    pub fn to(views: Vec<View>) -> Sending {
        Sending { to: views.iter().map(|v| v.key).collect(), ..Sending::default() }
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Page {
    #[default]
    Games,
    Settings,
    Code,
}

/// One station's games and settings.
pub struct Open {
    key: Public,
    page: Page,
    /// What was changed here and isn't sent yet.
    edits: BTreeMap<String, Value>,
    name: Option<String>,
    /// The game that is asked about.
    remove: Option<String>,
    first: String,
    second: String,
    said: Option<String>,
}
impl Open {
    pub fn of(v: &View) -> Open {
        Open { key: v.key, page: Page::Games, edits: BTreeMap::new(), name: None, remove: None, first: String::new(), second: String::new(), said: None }
    }
}

pub struct Many {
    days: u64,
    limited: bool,
    most: u32,
    ask: bool,
    /// The last file that was saved.
    saved: Option<PathBuf>,
}
impl Default for Many {
    fn default() -> Many {
        Many { days: 7, limited: false, most: 10, ask: false, saved: None }
    }
}

/// Where a setup file is to go, and what it is to be good for.
pub struct Placing {
    file: Receiver<Option<PathBuf>>,
    days: u64,
    most: Option<u32>,
    ask: bool,
}

/// What people call a setting; None for one this app doesn't know.
pub fn setting(name: &str) -> Option<&'static str> {
    Some(match name {
        "language" => t!("Language"),
        "theme" => t!("Appearance"),
        "live_tiles" => t!("Live tiles"),
        "reduce_motion" => t!("Reduce motion"),
        "fullscreen_games" => t!("Start games fullscreen while Pogue is fullscreen"),
        "gamertag" => t!("Gamertag"),
        "allow.multiplayer" => t!("Play multiplayer games"),
        "allow.parties" => t!("Join parties"),
        "allow.chat" => t!("Chat with other players"),
        "allow.video" => t!("Video chat"),
        "allow.ugc" => t!("See content other players made"),
        "allow.purchases" => t!("Buy content"),
        "allow.friends" => t!("Add friends"),
        "allow.profiles" => t!("See other players' profiles"),
        "allow.sharing" => t!("Share and broadcast"),
        "tile_web" => t!("Fetch tile updates from the web"),
        "tray_icon" => t!("Show an icon beside the clock"),
        "ge_proton_by_default" => t!("Default win32 games to use GE-Proton runner"),
        "games_net" => t!("Network for games"),
        "playstation_saves_power" => t!("Consoles' games use the graphics card that saves power"),
        "playstation_circle" => t!("PlayStation 3: circle confirms, and cross goes back"),
        "spread_instances" => t!("Spread several players over all screens"),
        "heavy_instances" => t!("Several players in Xbox 360 and PlayStation 3 games too"),
        n if n.starts_with(RESOLUTION) => return CONSOLES.iter().find(|c| **c == &n[RESOLUTION.len()..]).map(|c| crate::updates::title(c)),
        "ask_name" => t!("Ask each visitor for a name"),
        "play_together" => t!("Visitors can see, invite and join each other"),
        "session.close_after" => t!("Minutes until a session is closed whose time is over (0: never)"),
        "say_keep" => t!("Tell visitors that the desk can keep their saves"),
        "own_downloads" => t!("Download a missing file itself when this desk doesn't answer"),
        "lock.title" => t!("Heading"),
        "lock.free" => t!("When nobody plays"),
        "lock.time_up" => t!("When the time is over"),
        "lock.locked" => t!("When it was locked from the desk"),
        "lock.restarted" => t!("After a restart"),
        "lock.keep" => t!("About keeping saves"),
        _ => return None,
    })
}

/// A choice for `games_net` that an older Pogue doesn't know.
pub(crate) const REMOTE: &str = "remote";
/// Before the name of a console: how large the pictures of its games are.
const RESOLUTION: &str = "resolution.";
/// Those whose pictures have a size to choose.
const CONSOLES: &[&str] = &["xbox360", "xbox", "psx", "ps2", "ps3", "gamecube", "psp", "dreamcast", "nds"];

/// The settings that belong together, with their heading.
pub(crate) fn groups() -> [(&'static str, &'static [&'static str]); 6] {
    [
        ("", &["language", "theme", "live_tiles", "tile_web", "reduce_motion", "fullscreen_games", "tray_icon", "gamertag", "own_downloads"]),
        (t!("Players"), &["ask_name", "play_together", "session.close_after", "say_keep"]),
        (t!("Resolution of the consoles' games"), &["resolution.xbox360", "resolution.xbox", "resolution.psx", "resolution.ps2", "resolution.ps3", "resolution.gamecube", "resolution.psp", "resolution.dreamcast", "resolution.nds"]),
        (t!("How games run"), &["games_net", "ge_proton_by_default", "playstation_saves_power", "playstation_circle", "spread_instances", "heavy_instances"]),
        (t!("What games made for the Xbox network may do"), &["allow.multiplayer", "allow.parties", "allow.chat", "allow.video", "allow.ugc", "allow.purchases", "allow.friends", "allow.profiles", "allow.sharing"]),
        (t!("Texts on the locked screen"), &["lock.title", "lock.free", "lock.time_up", "lock.locked", "lock.restarted", "lock.keep"]),
    ]
}

/// What Pogue shows itself when a text is left empty.
pub(crate) fn own_text(name: &str) -> &'static str {
    match name {
        "lock.title" => t!("This computer is locked"),
        "lock.free" => t!("Ask at the desk to play."),
        "lock.time_up" => t!("Your time is over. You can get more at the desk."),
        "lock.locked" => t!("It was locked from the desk."),
        "lock.restarted" => t!("This computer was started again. Ask at the desk to go on."),
        "lock.keep" => t!("Want to keep your saves? Ask at the desk."),
        _ => "",
    }
}

/// One of the values a setting can have, as people read it.
pub(crate) fn choice(name: &str, value: &str) -> String {
    match (name, value) {
        ("language", "") => t!("The system's").into(),
        ("language", c) => i18n::LANGUAGES.iter().find(|l| l.code.eq_ignore_ascii_case(c)).map(|l| l.name).unwrap_or(c).into(),
        ("theme", "system") => t!("Follow the desktop").into(),
        ("theme", "light") => t!("Light").into(),
        ("theme", "dark") => t!("Dark").into(),
        ("games_net", "internet") => t!("Internet").into(),
        ("games_net", REMOTE) => t!("Internet only, no local").into(),
        ("games_net", "lan") => t!("Local network only").into(),
        ("games_net", "none") => t!("No network").into(),
        (n, "auto") if n.starts_with(RESOLUTION) => t!("Automatic").into(),
        (n, "1") if n.starts_with(RESOLUTION) => t!("Console's own (fastest)").into(),
        (n, v) if n.starts_with(RESOLUTION) => format!("{v}x"),
        (_, v) => v.into(),
    }
}

/// What a game is played on.
pub(crate) fn kind(k: &str) -> &str {
    match k {
        "windows" | "store" => "Windows", // not translated: a name
        "win3x" => "Windows 3.x", // not translated: a name
        "dos" => "DOS", // not translated: a name
        crate::pull::WHOLE => t!("whole Windows installation"),
        "xbox360" | "xbox" | "psx" | "ps2" | "ps3" | "gamecube" | "psp" | "dreamcast" | "nds" | "cartridge" | "adventure" | "flash" | "linux" => updates::title(k),
        _ => t!("Game"),
    }
}

pub(crate) fn cell(ui: &mut Ui, w: f32, text: RichText) {
    ui.allocate_ui_with_layout(egui::vec2(w, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(w);
        let text = theme::fit(ui, text, w);
        ui.add(egui::Label::new(text).truncate());
    });
}

/// The name of a field, as wide as the others.
fn before(ui: &mut Ui, label: &str) -> egui::Response {
    ui.allocate_ui_with_layout(egui::vec2(210.0, theme::HIGH), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(210.0);
        ui.set_max_width(210.0);
        ui.add(egui::Label::new(label).wrap())
    }).inner
}

fn small(ui: &mut Ui, text: impl Into<String>) {
    let c = theme::dim(ui);
    para(ui, RichText::new(text).size(theme::NOTE).color(c));
}

/// How far a station is with bringing its games up to date; "" when there is nothing to say.
pub(crate) fn getting_ready(v: &View) -> String {
    let Some(g) = v.status.as_ref().filter(|_| v.link == Link::Connected).and_then(|s| s.games_ready.as_ref()) else { return String::new() };
    match () {
        _ if g.done < g.of && g.waits => t!("Games are made ready once it is free").into(),
        _ if g.done < g.of => t!("Getting the games ready: {done} of {all}", done = g.done, all = g.of),
        _ if !g.failed.is_empty() => tn!(g.failed.len(), "{n} game couldn't be made ready", "{n} games couldn't be made ready"),
        _ => String::new(),
    }
}

/// A setting that several stations can have alike: the gamertag is each one's own.
pub(crate) fn for_all(name: &str) -> bool {
    name != "gamertag" && setting(name).is_some()
}

impl App {
    // ------------------------------------------------------------------------------------------------- the games at the desk

    pub(crate) fn games_dialog(&mut self, ui: &mut Ui, open: &mut Sending) -> After {
        let ctx = ui.ctx().clone();
        ui.label(RichText::new(t!("Games")).title().size(theme::HEADING));
        para(ui, t!("Take games from Pogue on this computer, or add .pogue files: in Pogue on any computer, open a game's menu and choose \"Export as a .pogue bundle…\". Those files stay where they are."));
        ui.add_space(6.0);
        if let Some(r) = open.picking.as_ref().map(|rx| rx.try_recv()).filter(|r| *r != Err(TryRecvError::Empty)) {
            open.picking = None;
            if let Ok(Some(files)) = r {
                self.games.add(files, &ctx);
            }
        }
        self.have_list(ui, &mut open.ticked, true);
        self.packing(ui);
        let mut leave = false;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(open.picking.is_none(), egui::Button::new(t!("Add games…"))).clicked() {
                let ctx = ctx.clone();
                open.picking = Some(crate::later(move || {
                    let r = rfd::FileDialog::new().add_filter("Pogue", &["pogue"]).pick_files();
                    ctx.request_repaint();
                    r
                }));
            }
            if ui.button(t!("Add from Pogue on this computer…")).clicked() {
                self.next = Some(Dialog::Library(Default::default()));
                leave = true;
            }
            if ui.button(t!("Take from a station…")).on_hover_text(t!("Games, and everything they run on")).clicked() {
                self.next = Some(Dialog::Pull(Default::default()));
                leave = true;
            }
            if self.games.adding() > 0 {
                crate::shade::turning(ui);
                ui.label(tn!(self.games.adding(), "Reading {n} file…", "Reading {n} files…"));
            }
        });
        let views: Vec<View> = self.stations.iter().filter(|v| open.to.is_empty() || open.to.contains(&v.key)).cloned().collect();
        let mut out = if leave { After::Close } else { After::Stay };
        if !views.is_empty() {
            ui.add_space(8.0);
            let connected = views.iter().filter(|v| v.link == Link::Connected).count();
            let troubled = |v: &View| self.games.failed.contains_key(&v.key);
            let going = |v: &View| v.sending_games || self.games.wanted(&v.key).is_some_and(|w| !w.games.is_empty());
            let (n, not) = (views.iter().filter(|v| going(v)).count(), views.iter().filter(|v| troubled(v)).count());
            ui.horizontal(|ui| {
                ui.label(RichText::new(t!("Stations")).bold());
                let mut say = vec![t!("{n} of {all} connected", n = connected, all = views.len())];
                if n > 0 {
                    say.push(tn!(n, "{n} is still to get games", "{n} are still to get games"));
                }
                ui.label(RichText::new(say.join(", ")).color(theme::dim(ui)));
                if not > 0 {
                    ui.label(RichText::new(tn!(not, "{n} had a problem", "{n} had problems")).color(theme::warn(ui)));
                }
            });
            // those that need a look first, then those that are under way
            let mut views: Vec<&View> = views.iter().collect();
            views.sort_by_key(|v| if troubled(v) { 0 } else if going(v) { 1 } else { 2 });
            egui::ScrollArea::vertical().id_salt("to").max_height(150.0).auto_shrink([false, true]).show(ui, |ui| {
                for v in views {
                    ui.horizontal(|ui| {
                        cell(ui, 190.0, RichText::new(&v.name));
                        cell(ui, 400.0, RichText::new(self.games_at(v)));
                    });
                    if let Some(f) = self.games.failed.get(&v.key) {
                        para(ui, RichText::new(f).size(theme::NOTE).color(theme::warn(ui)));
                    }
                }
            });
            small(ui, t!("Nobody who plays is interrupted: a station with a visitor receives the files slowly and installs them once the session has ended."));
        }
        ui.add_space(8.0);
        if !views.is_empty() && !open.ticked.is_empty() {
            ui.horizontal(|ui| {
                if ui.radio(open.at.is_none(), t!("Send them now")).clicked() {
                    open.at = None;
                }
                if ui.radio(open.at.is_some(), t!("Send them at")).clicked() {
                    open.at = open.at.or(Some(3));
                }
                if let Some(at) = &mut open.at {
                    egui::ComboBox::from_id_salt("hour").width(80.0).selected_text(format!("{at:02}:00")).list(ui, |ui| {
                        for h in 0..24 {
                            ui.selectable_value(at, h, format!("{h:02}:00"));
                        }
                    });
                    ui.label(RichText::new(t!("This app has to be open then.")).color(theme::dim(ui)));
                }
            });
        }
        ui.horizontal(|ui| {
            let to: Vec<Public> = views.iter().filter(|v| v.takes_games() || v.link != Link::Connected).map(|v| v.key).collect();
            let label = tn!(to.len(), "Send to {n} station", "Send to {n} stations");
            if theme::colored(ui, !open.ticked.is_empty() && !to.is_empty(), theme::PLAY, RichText::new(label).bold(), egui::vec2(180.0, theme::HIGH)).clicked() {
                // in the order they are shown
                let games: Vec<String> = self.games.have().iter().map(|h| h.sha256.clone()).filter(|s| open.ticked.contains(s)).collect();
                for k in &to {
                    self.games.want(k, &games, BTreeMap::new(), false);
                    self.games.wait_until(k, open.at.and_then(crate::games::next));
                }
                open.ticked.clear();
            }
            let going: Vec<Public> = views.iter().filter(|v| v.sending_games || self.games.wanted(&v.key).is_some_and(|w| !w.games.is_empty())).map(|v| v.key).collect();
            if !going.is_empty() && ui.button(t!("Stop sending")).on_hover_text(t!("Games that are installed already stay.")).clicked() {
                for k in going {
                    self.games.forget_games(&k);
                    self.console.stop_games(&k);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t!("Close")).clicked() {
                    out = After::Close;
                }
            });
        });
        out
    }

    /// The bundles on this computer, to be ticked.
    fn have_list(&mut self, ui: &mut Ui, ticked: &mut HashSet<String>, off: bool) {
        let have = self.games.have().to_vec();
        ticked.retain(|t| have.iter().any(|h| h.sha256 == *t));
        if have.is_empty() {
            ui.label(RichText::new(t!("No games here yet")).color(theme::dim(ui)));
            return;
        }
        let mut gone = None;
        let height = if off { (ui.ctx().screen_rect().height() - 600.0).max(120.0) } else { 210.0 };
        egui::ScrollArea::vertical().id_salt("have").max_height(height).min_scrolled_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().interact_size.y = theme::ROW;
            for h in &have {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(310.0, 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_width(310.0);
                        ui.set_max_width(310.0);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        let mut on = ticked.contains(&h.sha256);
                        if theme::check(ui, &mut on, &h.title()).changed() {
                            if on { ticked.insert(h.sha256.clone()) } else { ticked.remove(&h.sha256) };
                        }
                    });
                    cell(ui, 140.0, RichText::new(h.games.first().map_or("", |g| kind(&g.kind))).color(theme::dim(ui)));
                    cell(ui, 80.0, RichText::new(megabytes(h.size)).color(theme::dim(ui)));
                    if off && ui.small_button("×").on_hover_text(if h.origin.is_some() { t!("Take it off this list and delete this copy. The game in Pogue stays.") } else { t!("Take it off this list. The file stays.") }).clicked() {
                        gone = Some(h.sha256.clone());
                    }
                });
            }
        });
        if let Some(g) = gone {
            self.games.drop_have(&g);
        }
    }

    /// How it is with games there, in a few words.
    pub(crate) fn games_at(&self, v: &View) -> String {
        let wants = self.games.wanted(&v.key).is_some_and(|w| !w.games.is_empty());
        let says = self.games.says(v);
        if v.link != Link::Connected {
            let k = crate::tile::says(crate::kind(v));
            if wants { t!("{state}: the games are sent when it is back", state = k) } else { k.into() }
        } else if !v.takes_games() {
            t!("Its Pogue is too old for this. Update it first.").into()
        } else if !says.is_empty() {
            says
        } else if wants {
            t!("Waiting for its turn").into()
        } else {
            v.games.as_ref().map(|g| tn!(g.len(), "{n} game", "{n} games")).unwrap_or_default()
        }
    }

    // --------------------------------------------------------------------------------------------------------- one station

    pub(crate) fn station_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        let Some(v) = self.stations.iter().find(|v| v.key == open.key).cloned() else { return After::Close };
        ui.add(egui::Label::new(RichText::new(&v.name).title().size(theme::HEADING)).truncate());
        let mut out = After::Stay;
        if v.link != Link::Connected || !v.takes_games() {
            para(ui, self.games_at(&v));
            ui.add_space(8.0);
            return if ui.button(t!("Close")).clicked() { After::Close } else { After::Stay };
        }
        ui.horizontal(|ui| {
            for (p, name) in [(Page::Games, t!("Games")), (Page::Settings, t!("Settings")), (Page::Code, t!("The owner's code"))] {
                if ui.add(theme::choice(name, open.page == p)).clicked() {
                    (open.page, open.said, open.remove) = (p, None, None);
                }
            }
        });
        let others: Vec<View> = self.stations.iter().filter(|o| o.key != v.key && o.games.is_some() && o.settings.is_some()).cloned().collect();
        if !others.is_empty() {
            ui.menu_button(t!("Set it up like…"), |ui| {
                theme::menu(ui);
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for o in &others {
                        if ui.button(&o.name).clicked() {
                            let not = self.set_up_like(&v.key, o);
                            let mut said = t!("It gets the settings, games and files that {name} has.", name = o.name);
                            if not > 0 {
                                said = format!("{said} {}", tn!(not, "{n} game of that station isn't on this computer, so it isn't sent.", "{n} games of that station aren't on this computer, so they aren't sent."));
                            }
                            open.said = Some(said);
                            ui.close_menu();
                        }
                    }
                });
            });
        }
        if let Some(s) = self.setting_up(&v) {
            ui.label(RichText::new(s).bold());
        }
        ui.add_space(4.0);
        match open.page {
            Page::Games => self.station_games(ui, &v, open),
            Page::Settings => self.station_settings(ui, &v, open),
            Page::Code => self.station_code(ui, &v, open),
        }
        if let Some(s) = &open.said {
            para(ui, s.as_str());
        }
        ui.add_space(6.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.button(t!("Close")).clicked() {
                out = After::Close;
            }
        });
        if self.next.is_some() { After::Close } else { out }
    }

    fn station_games(&mut self, ui: &mut Ui, v: &View, open: &mut Open) {
        let ctx = ui.ctx().clone();
        para(ui, t!("Visitors see the games that are ticked. Games that were sent from a desk can be removed from here; the others at the station itself."));
        let at = self.games.says(v);
        if !at.is_empty() {
            ui.label(RichText::new(at).bold());
        }
        for f in v.status.iter().filter_map(|s| s.contents.as_ref()).flat_map(|c| &c.failed) {
            para(ui, RichText::new(format!("{}: {}", f.title, why(f.why))).size(theme::NOTE).color(theme::warn(ui)));
        }
        ui.add_space(4.0);
        let height = (ctx.screen_rect().height() - 400.0).max(160.0);
        let Some(games) = v.games.clone() else {
            crate::shade::turning(ui);
            return;
        };
        if games.is_empty() {
            ui.label(t!("There are no games at this station yet."));
        }
        let mut sorted: Vec<&Game> = games.iter().collect();
        sorted.sort_by_cached_key(|g| g.title.to_lowercase());
        egui::ScrollArea::vertical().id_salt("games").max_height(height).auto_shrink([false, true]).show_rows(ui, 28.0, sorted.len(), |ui, rows| {
            ui.spacing_mut().interact_size.y = theme::ROW;
            for g in &sorted[rows] {
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    ui.allocate_ui_with_layout(egui::vec2(300.0, 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_width(300.0);
                        ui.set_max_width(300.0);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        let mut on = g.shown;
                        if theme::check(ui, &mut on, &g.title).changed() {
                            self.change(&ctx, v, Change::Show { games: vec![g.id.clone()], shown: on });
                        }
                    });
                    cell(ui, 130.0, RichText::new(kind(&g.kind)).color(theme::dim(ui)));
                    cell(ui, 70.0, RichText::new(if g.size > 0 { megabytes(g.size) } else { String::new() }).color(theme::dim(ui)));
                    if g.sent && ui.small_button(t!("Remove…")).clicked() {
                        open.remove = Some(g.id.clone());
                    }
                });
            }
        });
        if let Some(g) = open.remove.as_ref().and_then(|id| sorted.iter().find(|g| g.id == *id)) {
            ui.add_space(6.0);
            para(ui, RichText::new(t!("Remove {title} from this station?", title = g.title)).bold());
            small(ui, t!("It is removed once nobody plays there."));
            ui.horizontal(|ui| {
                if theme::colored(ui, true, theme::STOP, RichText::new(t!("Remove it")), egui::Vec2::ZERO).clicked() {
                    self.change(&ctx, v, Change::Remove { games: vec![g.id.clone()] });
                    open.remove = None;
                }
                if ui.button(t!("Cancel")).clicked() {
                    open.remove = None;
                }
            });
        }
        ui.add_space(6.0);
        if ui.button(t!("Send games…")).clicked() {
            self.next = Some(Dialog::Games(Sending::to(vec![v.clone()])));
        }
    }

    /// False, and said, when it isn't connected.
    pub(crate) fn change(&mut self, ctx: &egui::Context, v: &View, what: Change) -> bool {
        let ok = self.console.change(&v.key, what);
        if !ok {
            self.notice(ctx, true, t!("Not reachable, so nothing was done there: {names}", names = v.name));
        }
        ok
    }

    fn station_settings(&mut self, ui: &mut Ui, v: &View, open: &mut Open) {
        let ctx = ui.ctx().clone();
        let Some(all) = v.settings.clone() else {
            crate::shade::turning(ui);
            return;
        };
        let height = (ctx.screen_rect().height() - 420.0).max(200.0);
        let mut name = open.name.clone().unwrap_or_else(|| v.name.clone());
        egui::ScrollArea::vertical().id_salt("settings").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal(|ui| {
                let l = before(ui, t!("Name"));
                if ui.add(egui::TextEdit::singleline(&mut name).desired_width(240.0).char_limit(40).roomy()).labelled_by(l.id).changed() {
                    open.name = Some(name.clone());
                }
            });
            for (heading, names) in groups() {
                let some: Vec<&Setting> = names.iter().filter_map(|n| all.iter().find(|s| s.name == *n)).collect();
                if !heading.is_empty() && !some.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new(heading).bold());
                    if some[0].name.starts_with("lock.") {
                        small(ui, t!("Leave one empty for Pogue's own text."));
                    }
                }
                for s in some {
                    self.one_setting(ui, s, &mut open.edits);
                }
            }
        });
        open.edits.retain(|n, x| all.iter().any(|s| s.name == *n && s.value != *x));
        let renamed = open.name.clone().filter(|n| *n != v.name && !pogue_arcade_protocol::clean_name(n).is_empty());
        ui.add_space(8.0);
        // the gamertag is each station's own
        let everything = || -> BTreeMap<String, Value> {
            all.iter().filter(|s| for_all(&s.name)).map(|s| (s.name.clone(), open.edits.get(&s.name).unwrap_or(&s.value).clone())).collect()
        };
        ui.horizontal_wrapped(|ui| {
            if theme::colored(ui, !open.edits.is_empty() || renamed.is_some(), theme::PLAY, RichText::new(t!("Save")).bold(), egui::vec2(120.0, theme::HIGH)).clicked() {
                if let Some(name) = renamed.filter(|n| self.change(&ctx, v, Change::Name { name: n.clone() })) {
                    open.name = Some(name);
                }
                let values: Vec<_> = open.edits.clone().into_iter().collect();
                if !values.is_empty() {
                    self.change(&ctx, v, Change::Set { values });
                }
            }
            let others: Vec<Public> = self.stations.iter().filter(|o| o.key != v.key).map(|o| o.key).collect();
            if !others.is_empty() && ui.button(t!("Set all stations like this")).on_hover_text(t!("All of these settings but the name and the gamertag. A station that is off gets them when it is back.")).clicked() {
                let values = everything();
                for k in others.iter().chain([&v.key]) {
                    self.games.want(k, &[], values.clone(), false);
                }
                open.said = Some(t!("All stations get these settings.").into());
            }
            if ui.button(t!("Use for new stations")).on_hover_text(t!("Stations that are added with a setup file get these settings.")).clicked() {
                let new = New { settings: everything(), from: v.name.clone(), ..self.games.new_ones().clone() };
                self.games.set_new(new);
                open.said = Some(t!("New stations get these settings.").into());
            }
        });
    }

    fn one_setting(&self, ui: &mut Ui, s: &Setting, edits: &mut BTreeMap<String, Value>) {
        let Some(label) = setting(&s.name) else { return };
        let mut now = edits.get(&s.name).unwrap_or(&s.value).clone();
        match (&s.takes, &mut now) {
            (Takes::OnOff, Value::On(on)) => {
                theme::check(ui, on, label);
            }
            (Takes::OneOf(all), Value::Text(t)) => {
                ui.horizontal(|ui| {
                    let l = before(ui, label);
                    egui::ComboBox::from_id_salt(&s.name).selected_text(choice(&s.name, t)).width(220.0).height(360.0).list(ui, |ui| {
                        for a in all {
                            ui.selectable_value(t, a.clone(), choice(&s.name, a));
                        }
                    }).response.labelled_by(l.id);
                });
            }
            (Takes::Text { longest }, Value::Text(t)) => {
                ui.horizontal(|ui| {
                    let l = before(ui, label);
                    let width = if *longest > 60 { 360.0 } else { 200.0 };
                    // Pogue's own text can need two lines
                    let rows = if theme::width(ui, own_text(&s.name)) > width - 10.0 { 2 } else { 1 };
                    let e = if *longest > 60 { egui::TextEdit::multiline(t).desired_rows(rows).return_key(None) } else { egui::TextEdit::singleline(t) };
                    if ui.add(e.desired_width(width).char_limit(*longest as usize).hint_text(own_text(&s.name)).roomy()).labelled_by(l.id).changed() {
                        t.retain(|c| c != '\n');
                    }
                });
            }
            (Takes::Number { from, to }, Value::Number(n)) => {
                ui.horizontal(|ui| {
                    let l = before(ui, label);
                    ui.add(egui::DragValue::new(n).range(*from..=*to)).labelled_by(l.id);
                });
            }
            // from a station that knows more than this app
            _ => return,
        }
        edits.insert(s.name.clone(), now);
    }

    fn station_code(&mut self, ui: &mut Ui, v: &View, open: &mut Open) {
        let has = v.status.as_ref().and_then(|s| s.contents.as_ref()).and_then(|c| c.code);
        para(ui, t!("The code opens the owner's menu at a station. Send it only to computers that you have seen are yours: anyone with the setup file may already have added another one."));
        match has {
            Some(true) => ui.label(t!("This station has one.")),
            Some(false) => ui.label(t!("This station has none, so its owner's menu stays closed.")),
            None => ui.label(""),
        };
        egui::Grid::new("owner's code").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            for (label, text) in [(t!("New code"), &mut open.first), (t!("Again"), &mut open.second)] {
                let l = ui.label(label);
                ui.add(egui::TextEdit::singleline(text).password(true).desired_width(200.0).char_limit(100).roomy()).labelled_by(l.id);
                ui.end_row();
            }
        });
        let there: Vec<View> = self.stations.iter().filter(|o| o.link == Link::Connected && o.takes_games()).cloned().collect();
        let ctx = ui.ctx().clone();
        let mut to = vec![];
        ui.horizontal_wrapped(|ui| {
            let ready = !open.first.is_empty();
            if theme::colored(ui, ready, theme::PLAY, RichText::new(t!("Set the code")).bold(), egui::vec2(140.0, theme::HIGH)).clicked() {
                to = vec![v.clone()];
            }
            if there.len() > 1 && ui.add_enabled(ready, egui::Button::new(tn!(there.len(), "Set it at the {n} station that is connected", "Set it at all {n} stations that are connected"))).clicked() {
                to = there;
            }
        });
        if to.is_empty() {
            return;
        }
        if open.first.chars().count() < 4 {
            open.said = Some(t!("At least four characters, please.").into());
        } else if open.first != open.second {
            open.said = Some(t!("The two aren't the same.").into());
        } else {
            for v in to {
                self.change(&ctx, &v, Change::Code { code: Secret(open.first.clone()) });
            }
            (open.first, open.second, open.said) = (String::new(), String::new(), None);
        }
    }

    // ------------------------------------------------------------------------------------------------------- many at once

    /// Shown while new stations wait for an answer.
    pub(crate) fn asking_button(&mut self, ui: &mut Ui) {
        let n = self.asking.len();
        if n > 0 && theme::colored(ui, true, theme::FOCUS, RichText::new(tn!(n, "{n} new station waits", "{n} new stations wait")), egui::Vec2::ZERO).clicked() {
            self.dialog = Some(Dialog::Many(Many::default()));
        }
    }

    pub(crate) fn many_dialog(&mut self, ui: &mut Ui, open: &mut Many) -> After {
        let height = (ui.ctx().screen_rect().height() - 130.0).max(260.0);
        egui::ScrollArea::vertical().id_salt("many").max_height(height).min_scrolled_height(height).auto_shrink([false, true]).show(ui, |ui| self.many(ui, open)).inner
    }

    fn many(&mut self, ui: &mut Ui, open: &mut Many) -> After {
        ui.label(RichText::new(t!("Set up many at once")).title().size(theme::HEADING));
        para(ui, t!("Save a setup file and give it to each new computer, by a script for example. The computers then add themselves here, without a code, and get everything they need from this one."));
        if !self.asking.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new(t!("Waiting for your answer")).bold());
            for a in self.asking.clone() {
                ui.horizontal(|ui| {
                    cell(ui, 200.0, RichText::new(&a.name));
                    cell(ui, 180.0, RichText::new(a.addr.ip().to_canonical().to_string()).color(theme::dim(ui)));
                    let yes = theme::colored(ui, true, theme::PLAY, RichText::new(t!("Add")), egui::Vec2::ZERO).clicked();
                    if yes || ui.button(t!("Don't add it")).clicked() {
                        if let Err(error) = self.console.answer(&a.key, yes) {
                            self.notice(ui.ctx(), true, t!("It didn't work: {error}", error));
                        }
                    }
                });
            }
        }

        ui.add_space(10.0);
        ui.label(RichText::new(t!("What new stations get")).bold());
        let new = self.games.new_ones().clone();
        if new.settings.is_empty() {
            para(ui, t!("Settings: Pogue's own. To choose others, set up one station, open its settings here and click \"Use for new stations\"."));
        } else {
            ui.horizontal(|ui| {
                ui.label(t!("Settings: as at {name}", name = new.from));
                if ui.small_button("×").on_hover_text(t!("Pogue's own settings instead")).clicked() {
                    self.games.set_new(New { settings: BTreeMap::new(), from: String::new(), ..new.clone() });
                }
            });
        }
        ui.label(t!("Games:"));
        let before: HashSet<String> = new.games.iter().cloned().collect();
        let mut ticked = before.clone();
        self.have_list(ui, &mut ticked, false);
        if ticked != before {
            let games = self.games.have().iter().map(|h| h.sha256.clone()).filter(|s| ticked.contains(s)).collect();
            let new = New { games, ..self.games.new_ones().clone() };
            self.games.set_new(new);
        }
        if ui.button(t!("Add games…")).clicked() {
            self.next = Some(Dialog::Games(Sending::default()));
        }
        small(ui, t!("They also get the updates that were downloaded here."));

        ui.add_space(10.0);
        ui.label(RichText::new(t!("A new setup file")).bold());
        ui.horizontal(|ui| {
            ui.label(t!("Good for"));
            let days = |n: u64| tn!(n, "{n} day", "{n} days");
            egui::ComboBox::from_id_salt("days").selected_text(days(open.days)).width(110.0).list(ui, |ui| {
                for d in [1, 7, 30] {
                    ui.selectable_value(&mut open.days, d, days(d));
                }
            });
        });
        ui.horizontal(|ui| {
            theme::check(ui, &mut open.limited, t!("Only for this many stations:"));
            ui.add_enabled(open.limited, egui::DragValue::new(&mut open.most).range(1..=10_000).update_while_editing(true));
        });
        theme::check(ui, &mut open.ask, t!("Ask me before each station is added"));
        small(ui, t!("Whoever has this file can add a computer here, and that computer gets games and settings from this one. Keep it where visitors can't read it."));
        if theme::colored(ui, self.placing.is_none(), theme::PLAY, RichText::new(t!("Save the setup file…")).bold(), egui::vec2(180.0, theme::HIGH)).clicked() {
            let ctx = ui.ctx().clone();
            let file = crate::later(move || {
                let r = rfd::FileDialog::new().set_file_name("pogue-setup.json").add_filter("JSON", &["json"]).save_file();
                ctx.request_repaint();
                r
            });
            self.placing = Some(Placing { file, days: open.days, most: open.limited.then_some(open.most), ask: open.ask });
        }
        if let Some(f) = self.saved_setup.take() {
            open.saved = Some(f);
        }
        if let Some(f) = &open.saved {
            ui.add_space(4.0);
            para(ui, t!("Saved as {file}", file = f.display()));
            para(ui, t!("On each new computer, put Pogue and this file there and run this once, in the account that visitors use. The name is yours to choose; without it the computer's own is taken."));
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            let command = format!("pogue --arcade-setup {} --desk {} --name \"PC 1\"", quoted(&name), self.console.check()); // not translated: a command
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(&command).monospace().size(theme::SMALL)).wrap());
            });
            if ui.button(t!("Copy")).clicked() {
                ui.ctx().copy_text(command);
            }
        }

        let files = self.console.setups();
        if !files.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new(t!("Setup files")).bold());
            for f in files.iter().rev() {
                ui.horizontal(|ui| {
                    cell(ui, 150.0, RichText::new(log::time(f.made as i64)));
                    let used = match f.most {
                        Some(most) => tn!(most, "{used} of {n} station", "{used} of {n} stations", used = f.used),
                        None => tn!(f.used, "{n} station", "{n} stations"),
                    };
                    cell(ui, 140.0, RichText::new(used).color(theme::dim(ui)));
                    cell(ui, 190.0, RichText::new(if f.ended { t!("Ended").to_string() } else { t!("until {time}", time = log::time(f.until as i64)) }).color(theme::dim(ui)));
                    if ui.small_button(if f.ended { t!("Take it off") } else { t!("End it") }).on_hover_text(t!("Nothing is added with it any more. The stations that were stay.")).clicked() {
                        if let Err(error) = self.console.end_setup(&f.id) {
                            self.notice(ui.ctx(), true, t!("It didn't work: {error}", error));
                        }
                    }
                });
            }
        }
        ui.add_space(6.0);
        let mut out = After::Stay;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.button(t!("Close")).clicked() {
                out = After::Close;
            }
        });
        if self.next.is_some() { After::Close } else { out }
    }

    /// Makes the setup file once its place is chosen.
    pub(crate) fn save_setup(&mut self, ctx: &egui::Context) {
        let Some(r) = self.placing.as_ref().map(|p| p.file.try_recv()).filter(|r| *r != Err(TryRecvError::Empty)) else { return };
        let Some(p) = self.placing.take() else { return };
        let Ok(Some(file)) = r else { return };
        let until = log::now() as u64 + p.days * 24 * 3600;
        let made = self.console.new_setup(until, p.most, p.ask).and_then(|(id, data)| {
            write_secret(&file, &data).map_err(|e| {
                // nobody has it
                let _ = self.console.end_setup(&id);
                e.to_string()
            })
        });
        match made {
            Ok(()) => self.saved_setup = Some(file),
            Err(error) => self.notice(ctx, true, t!("It couldn't be saved: {error}", error)),
        }
    }
}

/// For a command line.
fn quoted(s: &str) -> String {
    if s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) { s.into() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

/// Only this account can read it, from its first byte on.
fn write_secret(file: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(file)?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.write_all(data)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_setup_file_is_its_owners_only() {
        use std::os::unix::fs::PermissionsExt;
        let f = std::env::temp_dir().join(format!("pogue-manager-setup-{}", std::process::id()));
        std::fs::write(&f, "a longer text that was there").unwrap();
        super::write_secret(&f, b"{}").unwrap();
        assert_eq!((std::fs::read(&f).unwrap(), f.metadata().unwrap().permissions().mode() & 0o777), (b"{}".to_vec(), 0o600));
        let _ = std::fs::remove_file(&f);
        assert_eq!((super::quoted("a-1.json"), super::quoted("it's; x")), ("a-1.json".into(), "'it'\\''s; x'".into()));
    }

    use super::*;
    use pogue_arcade_protocol::contents::{Contents, Got, Holding};
    use pogue_arcade_protocol::station::{Arcade, Options, Station};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Pogue(Mutex<Vec<(String, Value)>>);
    impl Contents for Pogue {
        fn games(&self) -> Vec<Game> {
            vec![]
        }
        fn settings(&self) -> Vec<Setting> {
            vec![Setting { name: "live_tiles".into(), value: Value::On(true), takes: Takes::OnOff }]
        }
        fn install(&self, _: &std::path::Path, _: &dyn Fn() -> bool) -> Got {
            Got::Later
        }
        fn show(&self, _: &str, _: bool) -> Result<(), String> {
            Ok(())
        }
        fn remove(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn set(&self, name: &str, value: &Value) -> Result<(), String> {
            self.0.lock().unwrap().push((name.into(), value.clone()));
            Ok(())
        }
    }
    struct Screen;
    impl Station for Screen {
        fn begin(&self, _: &str, _: bool) {}
        fn end(&self, _: &str) {}
        fn lock(&self, _: pogue_arcade_protocol::message::State) {}
        fn unlock(&self) {}
        fn warn(&self, _: u64) {}
        fn message(&self, _: &str) {}
        fn game(&self) -> Option<String> {
            None
        }
    }

    /// From the setup file to a station that has its settings, with nothing more to do.
    #[test]
    fn a_new_station_adds_itself() {
        let d = std::env::temp_dir().join(format!("pogue-manager-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        std::fs::write(d.join("app/settings.json"), r#"{"language":"en","sound":false}"#).unwrap();
        let ctx = egui::Context::default();
        let net = d.join("net").display().to_string();
        let mut app = App::with(&ctx, &d.join("app"), Some(net.clone()), Some(net)).unwrap();
        let _ = ctx.run(Default::default(), |_| {});
        let settings: BTreeMap<String, Value> = [("live_tiles".to_string(), Value::On(false))].into();
        app.games.set_new(New { settings: settings.clone(), ..New::default() });
        let file = d.join("pogue-setup.json");
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Some(file.clone())).unwrap();
        app.placing = Some(Placing { file: rx, days: 7, most: Some(1), ask: false });
        app.save_setup(&ctx);
        assert!(app.saved_setup == Some(file.clone()) && app.console.setups()[0].most == Some(1));

        pogue_arcade_protocol::setup::take(&d.join("pc"), &file, Some(&app.console.check())).unwrap();
        let p = Arc::new(Pogue::default());
        let o = Options { port: 0, announce: false, contents: Some(Holding { dir: d.join("pc/games"), with: p.clone() }), ..Options::new(d.join("pc"), "PC 1", "1") };
        let s = Arcade::start(o, Arc::new(Screen)).unwrap();
        assert!(app.console.join_at(&format!("127.0.0.1:{}", s.port())));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while p.0.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < end, "never set");
            let _ = ctx.run(Default::default(), |ctx| app.show(ctx));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(*p.0.lock().unwrap(), settings.into_iter().collect::<Vec<_>>());
        assert_eq!(app.stations[0].name, "PC 1");
        drop((s, app));
        let _ = std::fs::remove_dir_all(&d);
    }
}
