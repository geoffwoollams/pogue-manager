//! The customers: who they are, what they played, and what is kept of their saves.
use crate::theme::Roomy;
use crate::dialogs::{megabytes, para, After, Dialog};
use crate::fonts::{family, Weight};
use crate::log::field;
use crate::{happened, log, session, theme, tile, App};
use chrono::{Datelike, Local, NaiveDate, Offset};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Key, Rect, RichText, Sense, TextureHandle, Ui};
use pogue_arcade_protocol::customers::{Customer, Customers, GameSaves, NotGiven, LONGEST_NOTE};
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{Command, Value, LONGEST_PLAYER};
use pogue_arcade_protocol::owner::{Link, View};
use pogue_arcade_protocol::saves::{is_path, MOST_EVER, MOST_FILES, MOST_GAMES};
use pogue_arcade_protocol::station::Saved;
use pogue_arcade_protocol::stats::Totals;
use pogue_arcade_protocol::SAVES;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LINE: f32 = 28.0;
/// So many are offered while a name is typed.
const OFFERED: usize = 5;
/// The width and height of a picture that is kept.
const PICTURE: u32 = 192;
const WEEKS: usize = 12;
/// Left free on the disk while a copy is unpacked.
const SPARE: u64 = 2 << 30;
const MOST_LIST: u64 = 64 << 20;

/// Whether customers can be put at this station.
pub(crate) fn takes(v: &View) -> bool {
    v.link == Link::Connected && v.status.as_ref().and_then(|s| s.saves.as_ref()).is_some_and(|s| s.version == SAVES)
}

/// The customer who is there now.
pub(crate) fn at(v: &View) -> Option<&str> {
    v.status.as_ref()?.session.as_ref()?.customer.as_deref()
}

/// Whether something of the customer who is there isn't here yet.
fn fetching(v: &View) -> bool {
    at(v).is_some_and(|c| v.status.as_ref().and_then(|s| s.saves.as_ref()).is_some_and(|s| s.waiting.iter().any(|w| w == c)))
}

/// The time here, as far as the days go by it.
pub(crate) fn offset() -> i32 {
    Local::now().offset().fix().local_minus_utc()
}
fn today() -> u32 {
    (log::now() + i64::from(offset())).div_euclid(86_400).max(0) as u32
}
fn date_of(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(1970, 1, 1).and_then(|d| d.checked_add_days(chrono::Days::new(u64::from(day)))).unwrap_or_default()
}
/// The Monday of its week.
fn monday(day: u32) -> u32 {
    day.saturating_sub((day + 3) % 7)
}
pub(crate) fn date(ms: u64) -> String {
    if ms == 0 { "–".into() } else { log::time((ms / 1000) as i64).chars().take(10).collect() }
}
fn moment(ms: u64) -> String {
    if ms == 0 { "–".into() } else { log::time((ms / 1000) as i64) }
}
fn long(ms: u64) -> String {
    let m = ms / 60_000 + u64::from(ms % 60_000 >= 30_000);
    if m >= 60 { t!("{h} h {m} min", h = m / 60, m = m % 60) } else { t!("{m} min", m) }
}
fn size(b: u64) -> String {
    if b == 0 { "–".into() } else { megabytes(b) }
}
fn since(t: &Totals, day: u32) -> u64 {
    t.days.range(day..).map(|d| d.1).sum()
}

// ------------------------------------------------------------------------------------------------------------- choosing one

/// A customer that is being chosen: what was typed, and who was taken.
#[derive(Default)]
pub struct Pick {
    find: String,
    id: Option<String>,
    /// Those that were found for what was typed, and the state of the list that is from.
    found: Option<(String, u64, Vec<Customer>)>,
}
impl Pick {
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
    /// Something was typed, and nobody was taken.
    fn open(&self) -> bool {
        self.id.is_none() && !self.find.trim().is_empty()
    }
}

/// Those whose names have all of these words, the ones that begin with it first.
pub(crate) fn matching(all: &Customers, find: &str, most: usize) -> Vec<Customer> {
    let find = find.to_lowercase();
    let words: Vec<&str> = find.split_whitespace().collect();
    let mut out: Vec<(bool, String, Customer)> = Vec::new();
    all.read(|c, _, _| {
        let name = c.name.to_lowercase();
        let tag = c.gamertag.to_lowercase();
        if words.iter().all(|w| name.contains(w) || tag.contains(w)) {
            out.push((!name.starts_with(find.trim()), name, c.clone()));
        }
    });
    out.sort_by(|a, b| (a.0, &a.1, std::cmp::Reverse(a.2.last)).cmp(&(b.0, &b.1, std::cmp::Reverse(b.2.last))));
    out.into_iter().take(most).map(|x| x.2).collect()
}

/// `add`: somebody new can be made of the name.
fn pick(ui: &mut Ui, all: &Customers, p: &mut Pick, add: bool) {
    if let Some(c) = p.id.as_ref().and_then(|id| all.get(id)) {
        ui.horizontal(|ui| {
            ui.label(t!("Customer"));
            if ui.small_button("×").on_hover_text(t!("Somebody else")).clicked() {
                *p = Pick::default();
            }
            ui.add(egui::Label::new(RichText::new(&c.name).bold()).truncate());
        });
        return;
    }
    p.id = None;
    ui.horizontal(|ui| {
        let l = ui.label(t!("Customer"));
        let w = (ui.available_width() - 4.0).clamp(80.0, 220.0);
        ui.add(egui::TextEdit::singleline(&mut p.find).desired_width(w).char_limit(100).hint_text(t!("New visitor")).roomy()).labelled_by(l.id);
    });
    if !p.open() {
        return;
    }
    // looked for when the name or the list changes, not for every picture
    if p.found.as_ref().is_none_or(|f| f.0 != p.find || f.1 != all.rev()) {
        p.found = Some((p.find.clone(), all.rev(), matching(all, &p.find, OFFERED)));
    }
    let found = p.found.as_ref().map(|f| f.2.clone()).unwrap_or_default();
    for c in &found {
        let text = format!("{}   {}", c.name, date(c.last));
        if ui.add(egui::Button::new(text).truncate().min_size(egui::vec2(ui.available_width(), theme::HIGH))).clicked() {
            p.id = Some(c.id.clone());
        }
    }
    if found.is_empty() {
        ui.label(RichText::new(t!("No customer has that name")).color(theme::dim(ui)));
    }
    if add && ui.button(t!("Add {name} as a customer", name = p.find.trim())).clicked() {
        match all.add(p.find.trim()) {
            Ok(id) => p.id = Some(id),
            Err(e) => eprintln!("pogue-manager: a customer couldn't be added: {e}"),
        }
    }
}

/// The visitor of a session is made a customer.
pub struct Keeping {
    view: View,
    name: String,
    pick: Pick,
    /// One that is in the list already.
    known: bool,
    /// How many have the name that was typed, and the state of the list that is from.
    same: Option<(String, u64, usize)>,
    told: Option<Instant>,
    said: Option<String>,
    /// They may be at a station that can't be reached.
    anyway: bool,
}
impl Keeping {
    pub fn of(v: &View) -> Keeping {
        let name = v.status.as_ref().and_then(|s| s.player.as_ref()).map(|p| p.name.clone()).filter(|n| *n != v.name).unwrap_or_default();
        Keeping { view: v.clone(), name, pick: Pick::default(), known: false, same: None, told: None, said: None, anyway: false }
    }
}

/// Somebody who may still be at another station.
pub struct Anyway {
    view: View,
    secs: u64,
    id: String,
    at: String,
}

pub(crate) fn why_not(e: &NotGiven, name: &str) -> String {
    match e {
        NotGiven::NotThere => t!("That station can't be reached, or its Pogue is too old for customers."),
        NotGiven::IsAt(station) => return t!("{name} is playing at {station}. End that session first.", name, station),
        NotGiven::MayBeAt(station) => return t!("{station} can't be reached, and {name} may still be playing there, or what they saved last is still there.", name, station),
        NotGiven::Unknown => t!("That customer isn't in the list any more."),
        NotGiven::Failed(error) => return t!("It didn't work: {error}", error),
    }.into()
}

impl App {
    pub(crate) fn name_of(&self, id: &str) -> Option<String> {
        self.console.customers().get(id).map(|c| c.name)
    }

    /// Who the next session at this station is for.
    pub(crate) fn who_field(&mut self, ui: &mut Ui, v: &View) {
        if takes(v) {
            pick(ui, self.console.customers(), &mut self.customer, true);
        }
        if self.customer.id.is_none() && !self.customer.open() {
            self.name_field(ui, v);
        }
    }
    /// A name was typed and nobody chosen: nobody is to become a visitor by mistake.
    pub(crate) fn undecided(&self) -> bool {
        self.customer.open()
    }

    /// Begins a session for a customer, in place of the one there is.
    pub(crate) fn give_customer(&mut self, ctx: &egui::Context, v: &View, secs: u64, id: &str, anyway: bool) {
        self.gave = Some(Instant::now());
        self.marked.remove(&v.key);
        let name = self.name_of(id).unwrap_or_default();
        match self.console.give_to(&v.key, session(v), secs, id, false, anyway) {
            Ok(()) => {}
            Err(NotGiven::MayBeAt(at)) if !anyway => self.next = Some(Dialog::Anyway(Box::new(Anyway { view: v.clone(), secs, id: id.into(), at }))),
            Err(e) => self.notice(ctx, true, why_not(&e, &name)),
        }
    }

    pub(crate) fn anyway_dialog(&mut self, ui: &mut Ui, a: &Anyway) -> After {
        let name = self.name_of(&a.id).unwrap_or_default();
        ui.label(RichText::new(t!("Do it all the same?")).title().size(theme::HEADING));
        para(ui, why_not(&NotGiven::MayBeAt(a.at.clone()), &name));
        para(ui, t!("If they play here now, they begin with what is on this computer. Nothing is lost: what comes from there later is kept beside it, and you choose which counts."));
        match crate::dialogs::answers(ui, t!("Do it all the same")) {
            Some(true) => {
                self.give_customer(&ui.ctx().clone(), &a.view, a.secs, &a.id, true);
                After::Close
            }
            Some(false) => After::Close,
            None => After::Stay,
        }
    }

    pub(crate) fn keep_dialog(&mut self, ui: &mut Ui, k: &mut Keeping) -> After {
        let ctx = ui.ctx().clone();
        // it isn't closed while somebody is asked for their name
        if k.told.is_none_or(|t| t.elapsed() > Duration::from_secs(20)) {
            self.console.give(&k.view.key, Some(session(&k.view)), Command::KeepOpen { secs: 60 });
            k.told = Some(Instant::now());
        }
        ctx.request_repaint_after(Duration::from_secs(5));
        ui.label(RichText::new(t!("Keep as a customer")).title().size(theme::HEADING));
        para(ui, RichText::new(&k.view.name).bold());
        para(ui, t!("What this visitor saved, and what they chose in Pogue, is kept on this computer. It is there again the next time you give them time, at any station."));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (known, text) in [(false, t!("Somebody new")), (true, t!("From the list"))] {
                if ui.add(theme::choice(text, k.known == known)).clicked() {
                    (k.known, k.said, k.anyway) = (known, None, false);
                }
            }
        });
        if k.known {
            pick(ui, self.console.customers(), &mut k.pick, false);
        } else {
            ui.horizontal(|ui| {
                let l = ui.label(t!("Name"));
                ui.add(egui::TextEdit::singleline(&mut k.name).desired_width(240.0).char_limit(100).roomy()).labelled_by(l.id);
            });
            let all = self.console.customers();
            if k.same.as_ref().is_none_or(|s| s.0 != k.name || s.1 != all.rev()) {
                let same = matching(all, &k.name, 50).iter().filter(|c| !k.name.trim().is_empty() && c.name.to_lowercase() == k.name.trim().to_lowercase()).count();
                k.same = Some((k.name.clone(), all.rev(), same));
            }
            if k.same.as_ref().is_some_and(|s| s.2 > 0) {
                para(ui, RichText::new(t!("There is a customer with this name already. If it is the same person, choose them from the list.")).color(theme::warn(ui)));
            }
        }
        if let Some(s) = &k.said {
            para(ui, RichText::new(s).color(theme::red(ui)));
        }
        ui.add_space(10.0);
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            let ready = if k.known { k.pick.id.is_some() } else { !k.name.trim().is_empty() };
            let text = if k.anyway { t!("Do it all the same") } else { t!("Keep") };
            if theme::colored(ui, ready, theme::PLAY, RichText::new(text).bold(), egui::vec2(120.0, theme::HIGH)).clicked() {
                match self.keep_visitor(&k.view, if k.known { k.pick.id.clone() } else { None }, k.name.trim(), k.anyway) {
                    Ok(name) => {
                        self.notice(&ctx, false, t!("{name} is a customer now, and what they saved is being fetched.", name));
                        out = After::Close;
                    }
                    Err((e, name)) => {
                        k.anyway = matches!(e, NotGiven::MayBeAt(_));
                        k.said = Some(why_not(&e, &name));
                    }
                }
            }
            if ui.add(egui::Button::new(t!("Cancel")).min_size(egui::vec2(100.0, theme::HIGH))).clicked() {
                out = After::Close;
            }
        });
        out
    }

    /// `id`: of somebody in the list; None makes a new one of the name. The name they have there.
    pub(crate) fn keep_visitor(&mut self, v: &View, id: Option<String>, name: &str, anyway: bool) -> Result<String, (NotGiven, String)> {
        let all = self.console.customers().clone();
        let new = id.is_none();
        let id = match id {
            Some(id) => id,
            None => all.add(name).map_err(|e| (NotGiven::Failed(e), name.to_string()))?,
        };
        let name = self.name_of(&id).unwrap_or_default();
        if new {
            // they go on under the name they had
            if let Some(p) = v.status.as_ref().and_then(|s| s.player.as_ref()).filter(|p| p.name != v.name && p.name != name) {
                let _ = all.change(&id, |c| c.gamertag = p.name.clone());
            }
        }
        self.console.keep_as(&v.key, session(v), &id, anyway).map_err(|e| {
            if new {
                self.console.drop_customer_later(&id, |_| {});
            }
            (e, name.clone())
        })?;
        Ok(name)
    }

    /// What there is to say of the customer at a station, for its tile.
    pub(crate) fn says_of_customer(&self, v: &View) -> String {
        match at(v) {
            Some(_) if fetching(v) => t!("Fetching what they saved…").into(),
            Some(_) if v.status.as_ref().is_some_and(|s| s.state == pogue_arcade_protocol::message::State::TimeUp) => t!("What they saved is kept").into(),
            _ => String::new(),
        }
    }

    /// Whether some saves were changed in two places.
    pub(crate) fn has_to_choose(&mut self) -> bool {
        let all = self.console.customers();
        let rev = all.rev();
        if self.twice.0 != rev {
            let mut some = false;
            all.read(|_, _, g| some |= g.iter().any(|g| !g.asks.is_empty()));
            self.twice = (rev, some);
        }
        self.twice.1
    }
}

// ---------------------------------------------------------------------------------------------------------------- the list

#[derive(Clone, Copy, PartialEq, Debug)]
enum By {
    Name,
    Last,
    Played,
    Visits,
    Game,
    Room,
}

struct Row {
    id: String,
    name: String,
    last: u64,
    ms: u64,
    visits: u32,
    game: String,
    room: u64,
    asks: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Overview,
    Credit,
    Saves,
    Notes,
    Log,
    Details,
}

/// What is asked before it is done.
#[derive(Clone, PartialEq)]
enum Ask {
    Nothing,
    Stats,
    Customer,
    Game(String),
}

struct Page {
    id: String,
    tab: Tab,
    all_games: bool,
    ask: Ask,
    edit: Customer,
    notes: String,
    /// When something was last typed there that isn't saved yet.
    typed: Option<Instant>,
    /// They couldn't be saved, and that was said.
    unsaved: bool,
    /// In MB.
    most: u64,
    picture: Option<TextureHandle>,
    seen: Option<u32>,
    log: happened::Open,
    log_rev: u64,
    credit: crate::credit::Editing,
}

/// What the list was made of: the customers, the counting, what was searched for, and the order.
type Made = (u64, u64, String, By, bool);

pub struct Open {
    find: String,
    name: String,
    by: By,
    down: bool,
    rows: Vec<Row>,
    /// Of everybody.
    room: u64,
    count: usize,
    made: Option<(Made, Instant)>,
    stats: HashMap<String, Totals>,
    page: Option<Page>,
}
impl Default for Open {
    fn default() -> Self {
        Open { find: String::new(), name: String::new(), by: By::Last, down: true, rows: vec![], room: 0, count: 0, made: None, stats: HashMap::new(), page: None }
    }
}
impl Open {
    pub fn at(id: &str) -> Open {
        Open { page: Some(Page::of(id)), ..Open::default() }
    }
}
impl Page {
    fn of(id: &str) -> Page {
        Page { id: id.into(), tab: Tab::Overview, all_games: false, ask: Ask::Nothing, edit: Customer::default(), notes: String::new(), typed: None, unsaved: false, most: 0, picture: None, seen: None, log: Default::default(), log_rev: 0, credit: Default::default() }
    }
}

fn favourite(t: &Totals) -> String {
    t.games.iter().filter(|g| g.1.ms > 0).max_by_key(|g| g.1.ms).map(|g| g.0.clone()).unwrap_or_default()
}
fn room(g: &[GameSaves]) -> u64 {
    g.iter().map(|g| g.room).sum()
}

fn csv(all: &Customers, stats: &HashMap<String, Totals>) -> String {
    let mut o = String::from("\u{feff}");
    let head = [t!("Name"), t!("Gamertag"), t!("Customer since"), t!("First visit"), t!("Last visit"), t!("Visits"), t!("Minutes played"), t!("Minutes given"), t!("Minutes used"), t!("Crashes"), t!("Favourite game"), t!("Room of the saves in MB")];
    o += &(head.map(field).join(",") + "\r\n");
    let mut lines = Vec::new();
    all.read(|c, _, g| {
        let t = stats.get(&c.id).cloned().unwrap_or_default();
        let min = |ms: u64| (ms / 60_000).to_string();
        let day = |ms: u64| if ms == 0 { String::new() } else { date(ms) };
        lines.push((c.name.to_lowercase(), [field(&c.name), field(&c.gamertag), day(c.since), day(t.first), day(t.last.max(c.last)), t.visits.to_string(), min(t.ms), min(t.given_ms), min(t.used_ms), t.crashes.to_string(), field(&favourite(&t)), (room(g) / 1_000_000).to_string()].join(",")));
    });
    lines.sort();
    lines.into_iter().for_each(|l| o += &(l.1 + "\r\n"));
    o
}

impl App {
    fn make_list(&mut self, open: &mut Open) {
        let all = self.console.customers().clone();
        let now: Made = (all.rev(), self.console.stats().rev(), open.find.clone(), open.by, open.down);
        if let Some((m, when)) = &open.made {
            let same = *m == now;
            // while they play their time grows
            if same && when.elapsed() < Duration::from_secs(10) || !same && (&m.2, m.3, m.4) == (&now.2, now.3, now.4) && when.elapsed() < Duration::from_millis(500) {
                return;
            }
        }
        if open.made.as_ref().is_none_or(|(m, when)| (m.0, m.1) != (now.0, now.1) || when.elapsed() >= Duration::from_secs(10)) {
            open.stats = self.console.customer_stats();
        }
        let words: Vec<String> = open.find.to_lowercase().split_whitespace().map(String::from).collect();
        (open.rows, open.room, open.count) = (vec![], 0, 0);
        all.read(|c, _, g| {
            open.count += 1;
            open.room += room(g);
            let login = self.console.accounts().login_of(&c.id);
            let text = format!("{}\n{}\n{}\n{login}", c.name, c.gamertag, c.note).to_lowercase();
            if !words.iter().all(|w| text.contains(w.as_str())) {
                return;
            }
            let t = open.stats.get(&c.id);
            open.rows.push(Row { id: c.id.clone(), name: c.name.clone(), last: c.last.max(t.map_or(0, |t| t.last)), ms: t.map_or(0, |t| t.ms), visits: t.map_or(0, |t| t.visits), game: t.map(favourite).unwrap_or_default(), room: room(g), asks: g.iter().any(|g| !g.asks.is_empty()) });
        });
        let by = open.by;
        open.rows.sort_by_cached_key(|r| {
            let n = match by {
                By::Last => r.last,
                By::Played => r.ms,
                By::Visits => r.visits.into(),
                By::Room => r.room,
                By::Name | By::Game => 0,
            };
            (if by == By::Game { r.game.to_lowercase() } else { String::new() }, n, crate::natural(&r.name), r.id.clone())
        });
        if open.down {
            open.rows.reverse();
        }
        open.made = Some((now, Instant::now()));
    }

    pub(crate) fn customers_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        self.make_list(open);
        if let Some(mut p) = open.page.take() {
            let (out, stay) = self.customer_page(ui, &mut p, &open.stats);
            let is_here = self.console.customers().get(&p.id).is_some();
            if is_here && (!stay || p.tab != Tab::Notes || matches!(out, After::Close)) && !self.may_leave(ui.ctx(), &mut p) {
                open.page = Some(p);
                return After::Stay;
            }
            open.page = stay.then_some(p);
            return out;
        }
        ui.label(RichText::new(t!("Customers")).title().size(theme::HEADING));
        para(ui, RichText::new(t!("Their saves and settings are kept on this computer only, and follow them to any station.")).color(theme::dim(ui)));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let l = ui.label(t!("Search"));
            ui.add(egui::TextEdit::singleline(&mut open.find).desired_width(200.0).char_limit(100).roomy()).labelled_by(l.id);
            ui.add_space(12.0);
            let l = ui.label(t!("Name"));
            let e = ui.add(egui::TextEdit::singleline(&mut open.name).desired_width(200.0).char_limit(100).roomy()).labelled_by(l.id);
            let enter = e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let ready = !open.name.trim().is_empty();
            if (ui.add_enabled(ready, egui::Button::new(t!("Add a customer"))).clicked() || enter) && ready {
                match self.console.customers().add(open.name.trim()) {
                    Ok(id) => {
                        open.name.clear();
                        open.page = Some(Page { tab: Tab::Details, ..Page::of(&id) });
                    }
                    Err(error) => self.notice(&ui.ctx().clone(), true, t!("It didn't work: {error}", error)),
                }
            }
        });
        ui.add_space(4.0);
        let gap = 12.0;
        let width = ui.available_width() - 16.0;
        let part = (width - gap * 5.0) / 100.0;
        let mut columns = [(By::Name, t!("Name"), 28.0), (By::Last, t!("Last visit"), 14.0), (By::Played, t!("Time played"), 14.0), (By::Visits, t!("Visits"), 9.0), (By::Game, t!("Favourite game"), 23.0), (By::Room, t!("Saves"), 12.0)].map(|(by, name, w)| (by, name, w * part));
        // a long heading takes its room from the names'
        let mut more = 0.0;
        for (by, name, w) in &mut columns {
            if !matches!(by, By::Name | By::Game) {
                let need = theme::width(ui, RichText::new(format!("{name} ⏷")).bold()) + 1.0;
                more += (need - *w).max(0.0);
                *w = w.max(need);
            }
        }
        let games = theme::width(ui, RichText::new(format!("{} ⏷", columns[4].1)).bold()) + 1.0;
        let less = (more * 0.45).min(columns[4].2 - games);
        columns[4].2 -= less;
        columns[0].2 -= more - less;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (by, name, w) in columns {
                let on = open.by == by;
                let text = if on { format!("{name} {}", if open.down { "⏷" } else { "⏶" }) } else { name.to_string() };
                ui.allocate_ui_with_layout(egui::vec2(w, LINE), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(w);
                    (ui.spacing_mut().button_padding, ui.spacing_mut().interact_size.y) = (egui::Vec2::ZERO, LINE);
                    let text = theme::fit(ui, RichText::new(text).bold(), w);
                    if ui.add(egui::Button::new(text).frame(false).truncate()).clicked() {
                        // names from A, everything else from the most
                        open.down = if on { !open.down } else { !matches!(by, By::Name | By::Game) };
                        open.by = by;
                    }
                });
            }
        });
        // as high with one as with all of them, so that nothing moves while somebody types
        let height = (ui.ctx().screen_rect().height() - 300.0).max(140.0).min((open.count as f32 * LINE).max(140.0));
        let below = ui.cursor().top() + height;
        if open.rows.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.label(if open.count == 0 { t!("No customers yet. Add one here, or choose “Keep as a customer…” while a visitor plays.") } else { t!("No customer has that name") }));
            ui.add_space(30.0);
        }
        let mut chosen = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().id_salt("customers").max_height(height).auto_shrink([false, true]).show_rows(ui, LINE, open.rows.len(), |ui, range| {
                for r in &open.rows[range] {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, LINE), Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &r.name));
                    if resp.hovered() || resp.has_focus() {
                        ui.painter().rect_filled(rect.expand2(egui::vec2(6.0, 0.0)), CornerRadius::same(6), ui.visuals().widgets.hovered.weak_bg_fill);
                    }
                    let mut x = rect.left();
                    let text = [r.name.clone(), date(r.last), long(r.ms), r.visits.to_string(), r.game.clone(), size(r.room)];
                    for (i, (t, c)) in text.iter().zip(columns).enumerate() {
                        let color = if r.asks && i == 5 { theme::warn(ui) } else if i == 0 { ui.visuals().text_color() } else { theme::dim(ui) };
                        let t = if r.asks && i == 5 { format!("⚠ {t}") } else { t.clone() };
                        let g = tile::line(ui, &t, FontId::proportional(14.0), color, c.2);
                        ui.painter().galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, color);
                        x += c.2 + gap;
                    }
                    if resp.clicked() {
                        chosen = Some(r.id.clone());
                    }
                }
            });
        });
        if let Some(id) = chosen {
            open.page = Some(Page::of(&id));
        }
        ui.add_space((below - ui.cursor().top()).max(0.0) + 8.0);
        ui.label(RichText::new(tn!(open.count, "{n} customer, whose saves take {size}. The disk has {free} left.", "{n} customers, whose saves take {size}. The disk has {free} left.", size = megabytes(open.room), free = megabytes(self.console.customers().free()))).color(theme::dim(ui)));
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            if ui.add_enabled(open.count > 0 && self.saving.is_none(), egui::Button::new(t!("Save as CSV…"))).on_hover_text(t!("What every customer's visits come to.")).clicked() {
                let (text, ctx) = (csv(self.console.customers(), &open.stats), ui.ctx().clone());
                self.saving = Some(crate::later(move || {
                    let r = rfd::FileDialog::new().set_file_name("customers.csv").add_filter("CSV", &["csv"]).save_file();
                    let r = r.map(|p| crate::write_private(&p, text.as_bytes()).map(|_| p).map_err(|e| e.to_string()));
                    ctx.request_repaint();
                    r
                }));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t!("Close")).clicked() {
                    out = After::Close;
                }
            });
        });
        out
    }

    // --------------------------------------------------------------------------------------------------- one of them

    /// What follows, and whether the page stays.
    fn customer_page(&mut self, ui: &mut Ui, p: &mut Page, stats: &HashMap<String, Totals>) -> (After, bool) {
        let all = self.console.customers().clone();
        let Some(c) = all.get(&p.id) else { return (After::Stay, false) };
        if p.seen.is_none() {
            (p.edit, p.most, p.notes) = (c.clone(), c.most.div_ceil(1 << 20), c.note.clone());
        }
        if p.seen != Some(self.worked) {
            p.seen = Some(self.worked);
            p.picture = all.at_folder(&p.id).and_then(|d| picture(ui.ctx(), &d.join("picture")));
        }
        let mut stay = true;
        ui.horizontal(|ui| {
            if ui.button(if crate::mirror::on() { "⏵" } else { "⏴" }).on_hover_text(t!("All customers")).clicked() {
                stay = false;
            }
            if let Some(t) = &p.picture {
                ui.add(egui::Image::new(t).fit_to_exact_size(egui::vec2(48.0, 48.0)).corner_radius(8.0));
            }
            ui.add(egui::Label::new(RichText::new(&c.name).title().size(theme::HEADING)).truncate());
        });
        if let Some((_, station)) = all.is_at(&p.id) {
            ui.label(RichText::new(t!("Is at {station} now", station)).color(theme::dim(ui)));
        }
        let games = all.saves(&p.id);
        let twice = games.iter().any(|g| !g.asks.is_empty());
        ui.horizontal(|ui| {
            for (tab, name) in [(Tab::Overview, t!("Overview")), (Tab::Credit, t!("Credit")), (Tab::Saves, t!("Saves")), (Tab::Notes, t!("Notes")), (Tab::Log, t!("Log")), (Tab::Details, t!("Details"))] {
                let name = if tab == Tab::Saves && twice { format!("⚠ {name}") } else { name.into() };
                if ui.add(theme::choice(name, p.tab == tab)).clicked() {
                    (p.tab, p.ask) = (tab, Ask::Nothing);
                }
            }
        });
        ui.add_space(6.0);
        let height = (ui.ctx().screen_rect().height() - 280.0).max(160.0);
        if p.tab == Tab::Log {
            if p.log.theirs.is_none() || p.log_rev != all.rev() {
                p.log.of(happened::Theirs::new(&all.visits(&p.id)));
                p.log_rev = all.rev();
            }
            return (self.happened_list(ui, &mut p.log, 412.0), stay);
        }
        egui::ScrollArea::vertical().id_salt("their page").max_height(height).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width() - 8.0);
            match p.tab {
                Tab::Overview => {
                    let none = Totals::default();
                    figures(ui, stats.get(&p.id).unwrap_or(&none), Some((&c, room(&games))), &mut p.all_games);
                    ui.add_space(8.0);
                    if p.ask == Ask::Stats {
                        para(ui, t!("Forget what was counted of {name}? Their saves and the log stay.", name = c.name));
                        match crate::dialogs::answers(ui, t!("Clear it")) {
                            Some(true) => {
                                if let Err(error) = self.console.stats().clear(&all, &p.id) {
                                    self.notice(&ui.ctx().clone(), true, t!("It didn't work: {error}", error));
                                }
                                p.ask = Ask::Nothing;
                            }
                            Some(false) => p.ask = Ask::Nothing,
                            None => {}
                        }
                    } else if ui.button(t!("Clear their stats…")).clicked() {
                        p.ask = Ask::Stats;
                    }
                }
                Tab::Credit => self.their_credit(ui, &p.id, &mut p.credit),
                Tab::Saves => self.their_saves(ui, p, &c, &games),
                Tab::Notes => self.their_notes(ui, p, height),
                Tab::Details => stay &= self.their_details(ui, p, &c),
                Tab::Log => {}
            }
        });
        ui.add_space(8.0);
        let mut out = After::Stay;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.button(t!("Close")).clicked() {
                out = After::Close;
            }
        });
        (out, stay)
    }

    fn their_saves(&mut self, ui: &mut Ui, p: &mut Page, c: &Customer, games: &[GameSaves]) {
        let all = self.console.customers().clone();
        let ctx = ui.ctx().clone();
        let failed = |app: &mut App, r: Result<(), String>| {
            if let Err(error) = r {
                app.notice(&ctx, true, t!("It didn't work: {error}", error));
            }
        };
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(self.saving.is_none() && games.iter().any(|g| g.now.is_some()), egui::Button::new(t!("Save a copy to a file…"))).clicked() {
                let (all, id, ctx) = (all.clone(), p.id.clone(), ctx.clone());
                let name: String = c.name.chars().map(|x| if x == '/' || x.is_control() { '_' } else { x }).collect();
                self.saving = Some(crate::later(move || {
                    let r = rfd::FileDialog::new().set_file_name(format!("{}.zip", name.trim_start_matches('.'))).add_filter("ZIP", &["zip"]).save_file();
                    let r = r.map(|f| copy_out(&all, &id, &f).map(|_| f));
                    ctx.request_repaint();
                    r
                }));
            }
            if ui.add_enabled(self.working.is_none(), egui::Button::new(t!("Take in from a file…"))).on_hover_text(t!("A copy that was saved here or in another Pogue Manager. What is here stays as an earlier version.")).clicked() {
                let (all, id, ctx, name, dir) = (all.clone(), p.id.clone(), ctx.clone(), c.name.clone(), self.dir.clone());
                let free = all.free();
                self.working = Some(crate::later(move || {
                    let r = rfd::FileDialog::new().add_filter("ZIP", &["zip"]).pick_file();
                    let r = r.map(|f| copy_in(&all, &id, &f, &dir, free).map(|n| tn!(n, "The saves of {n} game were taken in for {name}.", "The saves of {n} games were taken in for {name}.", name)));
                    ctx.request_repaint();
                    r
                }));
            }
            if self.working.is_some() || self.saving.is_some() {
                crate::shade::turning(ui);
            }
        });
        ui.horizontal(|ui| {
            let l = ui.label(t!("Room for the saves of each game, in MB"));
            let r = ui.add(egui::DragValue::new(&mut p.most).range(1..=MOST_EVER >> 20).speed(8.0)).labelled_by(l.id);
            if r.lost_focus() || r.drag_stopped() {
                let most = p.most << 20;
                failed(self, all.change(&p.id, |c| c.most = most));
            }
        });
        ui.add_space(6.0);
        if games.is_empty() {
            ui.label(t!("Nothing is kept of them yet."));
        }
        let mut sorted: Vec<&GameSaves> = games.iter().collect();
        sorted.sort_by_cached_key(|g| (g.asks.is_empty(), g.title.to_lowercase(), g.game.clone()));
        for g in sorted {
            let title = if g.title.is_empty() { &g.game } else { &g.title };
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(title).bold()).truncate());
                ui.label(RichText::new(megabytes(g.room)).color(theme::dim(ui)));
            });
            if !g.asks.is_empty() {
                para(ui, RichText::new(t!("This was saved in two places that didn't know of each other. Choose the one to go on with; the others stay here as earlier ones.")).color(theme::warn(ui)));
            }
            for v in g.versions.iter().rev() {
                let now = g.now == Some(v.n);
                ui.horizontal(|ui| {
                    crate::station::cell(ui, 140.0, RichText::new(moment(v.when)));
                    let from = if v.station.is_empty() { t!("From a file") } else { &v.station };
                    crate::station::cell(ui, 150.0, RichText::new(from).color(theme::dim(ui)));
                    crate::station::cell(ui, 80.0, RichText::new(megabytes(v.bytes)).color(theme::dim(ui)));
                    if now && g.asks.is_empty() {
                        ui.label(RichText::new(t!("Counts now")).color(theme::dim(ui)));
                    } else {
                        let text = if g.asks.is_empty() { t!("Go back to this one") } else { t!("Go on with this one") };
                        if (g.asks.is_empty() || now || g.asks.contains(&v.n)) && ui.button(text).clicked() {
                            failed(self, all.choose(&p.id, &g.game, v.n));
                        }
                    }
                });
            }
            if p.ask == Ask::Game(g.game.clone()) {
                para(ui, t!("Delete everything {name} saved in {game}, the earlier ones too? This can't be undone.", name = c.name, game = title));
                match crate::dialogs::answers(ui, t!("Delete")) {
                    Some(true) => {
                        // somebody may just be saving a copy of it
                        let (all, id, game) = (all.clone(), p.id.clone(), g.game.clone());
                        let ctx = ctx.clone();
                        self.deleting.push(crate::later(move || {
                            let r = all.drop_game(&id, &game);
                            ctx.request_repaint();
                            r
                        }));
                        p.ask = Ask::Nothing;
                    }
                    Some(false) => p.ask = Ask::Nothing,
                    None => {}
                }
            } else if ui.button(t!("Delete…")).clicked() {
                p.ask = Ask::Game(g.game.clone());
            }
        }
    }

    /// With all that is known of them, on a thread of its own.
    pub(crate) fn delete_customer(&mut self, id: &str, ctx: &egui::Context) {
        let ((tx, rx), ctx) = (std::sync::mpsc::channel(), ctx.clone());
        self.deleting.push(rx);
        // first where they are found by what they log in with: that isn't known any more afterwards
        let (payments, logins) = (self.payments.clone(), self.console.accounts().logins_of(id));
        if let Err(e) = payments.forget(&logins) {
            let _ = tx.send(Err(e));
            return;
        }
        self.console.drop_customer_later(id, move |r| {
            // and what was asked for meanwhile
            let _ = tx.send(r.and_then(|()| payments.forget(&logins)));
            ctx.request_repaint();
        });
    }

    /// False once they are deleted.
    /// Saved a moment after the last letter, and when somebody goes elsewhere.
    fn their_notes(&mut self, ui: &mut Ui, p: &mut Page, height: f32) {
        let l = ui.label(RichText::new(t!("Anything worth knowing about them. Only seen here, and saved as you type.")).color(theme::dim(ui)));
        let size = egui::vec2(ui.available_width(), (height - 40.0).max(100.0));
        let r = ui.add_sized(size, egui::TextEdit::multiline(&mut p.notes).char_limit(LONGEST_NOTE).roomy()).labelled_by(l.id);
        if r.changed() {
            p.typed = Some(Instant::now());
        }
        if let Some(t) = p.typed {
            let wait = Duration::from_secs(1).saturating_sub(t.elapsed());
            if r.lost_focus() || wait.is_zero() {
                self.save_notes(ui.ctx(), p);
            } else {
                ui.ctx().request_repaint_after(wait);
            }
        }
    }
    fn save_notes(&mut self, ctx: &egui::Context, p: &mut Page) {
        if p.typed.take().is_none() {
            return;
        }
        let text = p.notes.clone();
        if let Err(error) = self.console.customers().change(&p.id, |c| c.note = text) {
            // tried again
            p.typed = Some(Instant::now());
            if !std::mem::replace(&mut p.unsaved, true) {
                self.notice(ctx, true, t!("It couldn't be saved: {error}", error));
            }
        } else {
            p.unsaved = false;
        }
    }
    /// Saves the notes. When that doesn't work somebody stays with what they wrote, unless they know and go all the same.
    fn may_leave(&mut self, ctx: &egui::Context, p: &mut Page) -> bool {
        let known = p.unsaved;
        self.save_notes(ctx, p);
        if p.typed.is_none() || known {
            (p.typed, p.unsaved) = (None, false);
            return true;
        }
        p.tab = Tab::Notes;
        false
    }
    /// The app ends, and somebody may be in the middle of a word.
    pub(crate) fn keep_typed(&mut self) {
        let Some(crate::dialogs::Dialog::Customers(open)) = &mut self.dialog else { return };
        if let Some(p) = open.page.as_mut().filter(|p| p.typed.is_some()) {
            let text = p.notes.clone();
            if let Err(e) = self.console.customers().change(&p.id, |c| c.note = text) {
                eprintln!("pogue-manager: notes weren't saved: {e}");
            }
        }
    }
    /// The window with the customers is being closed: whether it may be.
    pub(crate) fn leave_customers(&mut self, ctx: &egui::Context, open: &mut Open) -> bool {
        let Some(mut p) = open.page.take() else { return true };
        let left = self.console.customers().get(&p.id).is_none() || self.may_leave(ctx, &mut p);
        open.page = Some(p);
        left
    }

    fn their_details(&mut self, ui: &mut Ui, p: &mut Page, c: &Customer) -> bool {
        let all = self.console.customers().clone();
        let ctx = ui.ctx().clone();
        egui::Grid::new("details").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            let l = ui.label(t!("Name"));
            ui.add(egui::TextEdit::singleline(&mut p.edit.name).desired_width(280.0).char_limit(100).roomy()).labelled_by(l.id);
            ui.end_row();
            let l = ui.label(t!("Gamertag"));
            ui.add(egui::TextEdit::singleline(&mut p.edit.gamertag).desired_width(280.0).char_limit(LONGEST_PLAYER.min(15)).hint_text(t!("Their name")).roomy()).labelled_by(l.id);
            ui.end_row();
        });
        ui.horizontal(|ui| {
            let changed = (&p.edit.name, &p.edit.gamertag) != (&c.name, &c.gamertag) && !p.edit.name.trim().is_empty();
            if theme::colored(ui, changed, theme::PLAY, RichText::new(t!("Save")).bold(), egui::vec2(100.0, theme::HIGH)).clicked() {
                let e = p.edit.clone();
                if let Err(error) = all.change(&p.id, |c| (c.name, c.gamertag) = (e.name, e.gamertag)) {
                    self.notice(&ctx, true, t!("It couldn't be saved: {error}", error));
                }
                p.edit = all.get(&p.id).unwrap_or_default();
            }
            if let Some(d) = all.at_folder(&p.id) {
                if ui.add_enabled(self.working.is_none(), egui::Button::new(t!("Choose a picture…"))).clicked() {
                    let ctx = ctx.clone();
                    let d = d.clone();
                    self.working = Some(crate::later(move || {
                        let f = rfd::FileDialog::new().add_filter(t!("Pictures"), &["png", "jpg", "jpeg", "webp"]).pick_file();
                        let r = f.map(|f| keep_picture(&f, &d).map(|_| String::new()));
                        ctx.request_repaint();
                        r
                    }));
                }
                if p.picture.is_some() && ui.button(t!("No picture")).clicked() {
                    let _ = std::fs::remove_file(d.join("picture"));
                    p.picture = None;
                }
            }
        });
        ui.add_space(10.0);
        let chose: Vec<String> = c.settings.iter().filter_map(|(k, v)| {
            let v = match v {
                Value::On(b) => if *b { t!("On") } else { t!("Off") }.to_string(),
                Value::Text(s) => crate::station::choice(k, s),
                Value::Number(n) => n.to_string(),
            };
            Some(format!("{}: {v}", crate::station::setting(k)?))
        }).collect();
        ui.label(RichText::new(t!("What they chose in Pogue")).bold());
        if c.settings.is_empty() {
            ui.label(RichText::new(t!("Nothing yet")).color(theme::dim(ui)));
        } else {
            for s in &chose {
                ui.add(egui::Label::new(s).truncate());
            }
            if chose.len() < c.settings.len() {
                ui.label(RichText::new(t!("Controllers, sound and more")).color(theme::dim(ui)));
            }
        }
        ui.add_space(14.0);
        if p.ask == Ask::Customer {
            para(ui, RichText::new(t!("Delete {name}?", name = c.name)).bold());
            para(ui, t!("Their saves, settings and stats are deleted here and at the stations, and their name is taken out of the log. This can't be undone. If they are playing, they go on as a visitor."));
            match crate::dialogs::answers(ui, t!("Delete")) {
                Some(true) => {
                    self.delete_customer(&p.id, &ctx);
                    return false;
                }
                Some(false) => p.ask = Ask::Nothing,
                None => {}
            }
        } else if ui.button(t!("Delete this customer…")).clicked() {
            p.ask = Ask::Customer;
        }
        true
    }

    /// What was played at a station.
    pub(crate) fn played_dialog(&mut self, ui: &mut Ui, key: &Public, all_games: &mut bool) -> After {
        let Some(v) = self.stations.iter().find(|v| v.key == *key) else { return After::Close };
        ui.add(egui::Label::new(RichText::new(&v.name).title().size(theme::HEADING)).truncate());
        let t = self.console.station_stats(key);
        let height = (ui.ctx().screen_rect().height() - 220.0).max(160.0);
        egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| figures(ui, &t, None, all_games));
        ui.ctx().request_repaint_after(Duration::from_secs(5));
        ui.add_space(8.0);
        if ui.button(t!("Close")).clicked() { After::Close } else { After::Stay }
    }
}

// ------------------------------------------------------------------------------------------------------------- the figures

fn figures(ui: &mut Ui, t: &Totals, who: Option<(&Customer, u64)>, all_games: &mut bool) {
    let day = today();
    let month = day - date_of(day).day0();
    let facts: Vec<(&str, String)> = [
        Some((t!("Time played"), long(t.ms))),
        Some((t!("This month"), long(since(t, month)))),
        Some((t!("This week"), long(since(t, monday(day))))),
        Some((t!("Visits"), if t.visits > 0 { t!("{n}, {time} each on average", n = t.visits, time = long(t.used_ms / u64::from(t.visits))) } else { "0".into() })),
        Some((t!("Time given"), long(t.given_ms))),
        Some((t!("Time used"), long(t.used_ms))),
        Some((t!("First visit"), date(t.first))),
        Some((t!("Last visit"), date(t.last.max(who.map_or(0, |w| w.0.last))))),
        Some((t!("Crashes"), t.crashes.to_string())),
        who.map(|w| (t!("Room of the saves"), size(w.1))),
        who.and_then(|_| {
            let mut with: Vec<_> = t.with.iter().collect();
            with.sort_by(|a, b| (b.1, a.0).cmp(&(a.1, b.0)));
            let names = with.iter().take(3).map(|w| w.0.as_str()).collect::<Vec<_>>().join(", ");
            (!names.is_empty()).then_some((t!("Plays most with"), names))
        }),
    ].into_iter().flatten().collect();
    let usual = std::mem::replace(&mut ui.spacing_mut().interact_size.y, 18.0);
    egui::Grid::new("figures").num_columns(4).min_col_width(100.0).min_row_height(0.0).spacing([16.0, 8.0]).show(ui, |ui| {
        for two in facts.chunks(2) {
            for (name, value) in two {
                ui.label(RichText::new(*name).color(theme::dim(ui)));
                let value = RichText::new(value).bold();
                let long = theme::width(ui, value.clone()) > 200.0;
                ui.vertical(|ui| {
                    ui.set_max_width(200.0);
                    ui.add(egui::Label::new(value).wrap_mode(if long { egui::TextWrapMode::Wrap } else { egui::TextWrapMode::Extend }));
                });
            }
            ui.end_row();
        }
    });
    ui.spacing_mut().interact_size.y = usual;
    ui.add_space(10.0);
    ui.label(RichText::new(t!("Played in the last twelve weeks")).bold());
    weeks(ui, t, day);
    ui.add_space(10.0);
    ui.label(RichText::new(t!("Top games")).bold());
    let top = t.top();
    if top.is_empty() {
        ui.label(RichText::new(t!("Nothing yet")).color(theme::dim(ui)));
        return;
    }
    let shown = if *all_games { top.len() } else { OFFERED };
    let width = ui.available_width();
    for (title, g) in top.iter().take(shown) {
        ui.horizontal(|ui| {
            crate::station::cell(ui, width * 0.38, RichText::new(*title));
            crate::station::cell(ui, width * 0.16, RichText::new(long(g.ms)));
            crate::station::cell(ui, width * 0.2, RichText::new(tn!(g.starts, "{n} start", "{n} starts")).color(theme::dim(ui)));
            crate::station::cell(ui, width * 0.18, RichText::new(date(g.last)).color(theme::dim(ui)));
        });
    }
    if top.len() > OFFERED && ui.button(if *all_games { t!("Only the top games").to_string() } else { t!("All {n} games", n = top.len()) }).clicked() {
        *all_games = !*all_games;
    }
}

/// What was played in each of the last weeks, this one the last: its Monday, and how long.
fn by_week(t: &Totals, day: u32) -> Vec<(u32, u64)> {
    let first = monday(day).saturating_sub(7 * (WEEKS as u32 - 1));
    (0..WEEKS as u32).map(|w| first + 7 * w).map(|m| (m, t.days.range(m..m + 7).map(|d| d.1).sum())).collect()
}

fn weeks(ui: &mut Ui, t: &Totals, day: u32) {
    let all = by_week(t, day);
    let most = all.iter().map(|w| w.1).max().unwrap_or(0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(620.0), 124.0), Sense::hover());
    let plot = Rect::from_min_max(rect.min + egui::vec2(0.0, 18.0), rect.max - egui::vec2(0.0, 20.0));
    let dim = theme::dim(ui);
    let bar = if ui.visuals().dark_mode { theme::mix(theme::BLUE, Color32::WHITE, 0.28) } else { theme::BLUE };
    let step = plot.width() / WEEKS as f32;
    let tallest = all.iter().rposition(|w| w.1 == most && most > 0);
    for (i, (monday, ms)) in all.iter().enumerate() {
        let column = Rect::from_min_size(egui::pos2(plot.left() + step * i as f32, rect.top()), egui::vec2(step, rect.height()));
        let begins = date_of(*monday).format("%Y-%m-%d").to_string();
        let text = t!("Week of {date}: {time}", date = begins, time = long(*ms));
        let r = ui.interact(column, ui.id().with(("week", i)), Sense::hover());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &text));
        let p = ui.painter();
        if *ms > 0 {
            let high = (plot.height() * (*ms as f32 / most as f32)).max(3.0);
            let b = Rect::from_min_max(egui::pos2(column.center().x - (step * 0.3).min(12.0), plot.bottom() - high), egui::pos2(column.center().x + (step * 0.3).min(12.0), plot.bottom()));
            p.rect_filled(b, CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, if r.hovered() { theme::mix(bar, ui.visuals().text_color(), 0.25) } else { bar });
            if tallest == Some(i) || i == WEEKS - 1 {
                p.text(egui::pos2(column.center().x, b.top() - 3.0), Align2::CENTER_BOTTOM, crate::clock(ms / 1000).rsplit_once(':').map_or(String::new(), |c| if c.0.contains(':') { c.0.into() } else { format!("0:{:0>2}", c.0) }), FontId::new(12.0, family("medium")), ui.visuals().text_color());
            }
        }
        if i % 3 == 0 || i == WEEKS - 1 {
            p.text(egui::pos2(column.center().x, plot.bottom() + 4.0), Align2::CENTER_TOP, &begins[5..], FontId::proportional(12.0), dim);
        }
        r.on_hover_text(text);
    }
    ui.painter().hline(plot.x_range(), plot.bottom(), egui::Stroke::new(1.0_f32, dim.gamma_multiply(0.5)));
}

// ------------------------------------------------------------------------------------------------------------- pictures

fn picture(ctx: &egui::Context, file: &Path) -> Option<TextureHandle> {
    let i = image::load_from_memory_with_format(&std::fs::read(file).ok()?, image::ImageFormat::Png).ok()?.into_rgba8();
    if i.width() > PICTURE || i.height() > PICTURE {
        return None;
    }
    Some(ctx.load_texture("customer", egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i), egui::TextureOptions::LINEAR))
}

/// Keeps the middle of a picture, small.
fn keep_picture(from: &Path, folder: &Path) -> Result<(), String> {
    let mut r = image::ImageReader::open(from).and_then(|r| r.with_guessed_format()).map_err(|e| e.to_string())?;
    let mut l = image::Limits::default();
    (l.max_image_width, l.max_image_height, l.max_alloc) = (Some(20_000), Some(20_000), Some(1 << 30));
    r.limits(l);
    let i = r.decode().map_err(|e| e.to_string())?.resize_to_fill(PICTURE, PICTURE, image::imageops::FilterType::Triangle);
    let mut b = Vec::new();
    // nothing of where it was made goes along
    image::DynamicImage::ImageRgba8(i.into_rgba8()).write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    let new = folder.join("picture.new");
    own_file(&new).and_then(|mut f| f.write_all(&b)).and_then(|_| std::fs::rename(&new, folder.join("picture"))).map_err(|e| e.to_string())
}

/// A new file that nobody else on this computer can read.
fn own_file(p: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(p)
}

// ------------------------------------------------------------------------------------------------- copies of their saves

#[derive(Serialize, Deserialize)]
struct Copy {
    pogue_saves: u32,
    games: Vec<OneGame>,
}
#[derive(Serialize, Deserialize)]
struct OneGame {
    game: String,
    title: String,
    #[serde(default)]
    made_with: String,
    /// Where its files are in the archive.
    folder: String,
    /// When each was last changed, in milliseconds since 1970.
    files: Vec<(String, i64)>,
}
const COPY: &str = "saves.json";

/// Writes what counts now of every game to a file.
fn copy_out(all: &Customers, id: &str, to: &Path) -> Result<(), String> {
    let part = PathBuf::from(format!("{}.part", to.display()));
    let r = (|| {
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(own_file(&part).map_err(|e| e.to_string())?));
        let o = || zip::write::SimpleFileOptions::default().large_file(true);
        let mut copy = Copy { pogue_saves: 1, games: vec![] };
        all.each_save(id, |s, path| {
            let folder = (copy.games.len() + 1).to_string();
            for f in &s.files {
                zip.start_file(format!("{folder}/{}", f.path), o()).map_err(|e| e.to_string())?;
                let mut from = std::fs::File::open(path(f)).map_err(|e| e.to_string())?;
                if std::io::copy(&mut from, &mut zip).map_err(|e| e.to_string())? != f.blob.size {
                    return Err(format!("{}: ?", f.path));
                }
            }
            copy.games.push(OneGame { game: s.game.clone(), title: s.title.clone(), made_with: s.made_with.clone(), folder, files: s.files.iter().map(|f| (f.path.clone(), f.time)).collect() });
            Ok(())
        })?;
        zip.start_file(COPY, o()).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut zip, &copy).map_err(|e| e.to_string())?;
        let f = zip.finish().map_err(|e| e.to_string())?.into_inner().map_err(|e| e.to_string())?;
        f.sync_all().and_then(|_| std::fs::rename(&part, to)).map_err(|e| e.to_string())
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// A folder that goes with everything in it.
struct Passing(PathBuf);
impl Drop for Passing {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The place for a file of a save, below `root`, whose folders are made. None for a name that could lead elsewhere.
fn place(root: &Path, name: &str) -> Option<PathBuf> {
    if !is_path(name) {
        return None;
    }
    let to = root.join(name);
    std::fs::create_dir_all(to.parent()?).ok()?;
    Some(to)
}

/// Takes in such a copy: of how many games. Everything is unpacked first, into an empty folder of its own.
fn copy_in(all: &Customers, id: &str, from: &Path, dir: &Path, free: u64) -> Result<usize, String> {
    let wrong = || t!("this isn't a copy of a customer's saves").to_string();
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(from).map_err(|e| e.to_string())?)).map_err(|_| wrong())?;
    let mut list = Vec::new();
    zip.by_name(COPY).map_err(|_| wrong())?.take(MOST_LIST).read_to_end(&mut list).map_err(|_| wrong())?;
    let copy: Copy = serde_json::from_slice(&list).map_err(|_| wrong())?;
    if copy.pogue_saves != 1 || copy.games.len() > MOST_GAMES || copy.games.iter().any(|g| g.files.len() > MOST_FILES) {
        return Err(wrong());
    }
    let most = all.get(id).ok_or("?")?.most;
    let passing = Passing(dir.join("taking-in"));
    let _ = std::fs::remove_dir_all(&passing.0);
    let mut room = free.saturating_sub(SPARE);
    for (n, g) in copy.games.iter().enumerate() {
        let root = passing.0.join(n.to_string());
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let mut left = most;
        for (name, time) in &g.files {
            let to = place(&root, name).ok_or_else(wrong)?;
            let f = zip.by_name(&format!("{}/{name}", g.folder)).map_err(|_| wrong())?;
            use std::os::unix::fs::OpenOptionsExt;
            // each only once
            let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&to).map_err(|_| wrong())?;
            let n = std::io::copy(&mut f.take(left.min(room) + 1), &mut out).map_err(|e| e.to_string())?;
            if n > left {
                return Err(t!("the saves of {game} are larger than this customer has room for", game = g.title));
            }
            if n > room {
                return Err(t!("there isn't enough room on this computer's disk").into());
            }
            (left, room) = (left - n, room - n);
            let _ = out.set_modified(std::time::UNIX_EPOCH + Duration::from_millis((*time).clamp(0, 1 << 43) as u64));
        }
    }
    for (n, g) in copy.games.iter().enumerate() {
        all.take_in(id, &Saved { game: g.game.clone(), title: g.title.clone(), made_with: g.made_with.clone() }, &passing.0.join(n.to_string()))?;
    }
    Ok(copy.games.len())
}

/// What a customer's figures are for a phone.
pub(crate) fn figures_for_phone(t: &Totals, c: &Customer, room: u64) -> Vec<(String, String)> {
    let day = today();
    let mut out: Vec<(String, String)> = vec![
        (t!("Last visit").into(), date(t.last.max(c.last))),
        (t!("Visits").into(), t.visits.to_string()),
        (t!("Time played").into(), long(t.ms)),
        (t!("This week").into(), long(since(t, monday(day)))),
        (t!("Room of the saves").into(), size(room)),
    ];
    for (title, g) in t.top().into_iter().take(3) {
        out.push((title.clone(), long(g.ms)));
    }
    out
}

pub(crate) type Working = std::sync::mpsc::Receiver<Option<Result<String, String>>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> Passing {
        let d = Passing(std::env::temp_dir().join(format!("pogue-manager-customers-{}-{name}", std::process::id())));
        let _ = std::fs::remove_dir_all(&d.0);
        std::fs::create_dir_all(&d.0).unwrap();
        d
    }
    fn one(d: &Path, game: &str, files: &[(&str, &str)]) -> (Saved, PathBuf) {
        let root = d.join(format!("made {game}"));
        for (f, text) in files {
            let to = root.join(f);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(&to, text).unwrap();
            std::fs::File::options().write(true).open(&to).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000)).unwrap();
        }
        (Saved { game: game.into(), title: format!("The {game}"), made_with: "x 1".into() }, root)
    }

    #[test]
    fn a_copy_and_back() {
        let d = folder("copy");
        let all = Customers::open(d.0.join("customers")).unwrap();
        let (a, b) = (all.add("Ana").unwrap(), all.add("Ben").unwrap());
        for (game, files) in [("dos:1", &[("a/b/SAVE 1.DAT", "one"), ("ā.sav", "two")][..]), ("ps2:2", &[("card.mcr", "three")])] {
            let (s, root) = one(&d.0, game, files);
            assert_eq!(all.take_in(&a, &s, &root).unwrap(), Vec::<String>::new());
        }
        let file = d.0.join("Ana.zip");
        copy_out(&all, &a, &file).unwrap();
        assert_eq!(copy_in(&all, &b, &file, &d.0, u64::MAX).unwrap(), 2);
        // what is the same is no new version
        assert_eq!(copy_in(&all, &a, &file, &d.0, u64::MAX).unwrap(), 2);
        let of = |id: &str| all.saves(id).iter().map(|g| (g.game.clone(), g.title.clone(), g.versions.len(), g.current().unwrap().save.sha256.clone(), g.asks.len())).collect::<Vec<_>>();
        assert_eq!(of(&a), of(&b));
        assert!(of(&a).len() == 2 && of(&a)[0].2 == 1 && !d.0.join("taking-in").exists());
        // no room, and more than they may have
        assert!(copy_in(&all, &b, &file, &d.0, SPARE + 2).is_err());
        let (s, root) = one(&d.0, "big", &[("x", &"y".repeat(3 << 20))]);
        all.take_in(&a, &s, &root).unwrap();
        copy_out(&all, &a, &file).unwrap();
        all.change(&b, |c| c.most = 2 << 20).unwrap();
        assert!(copy_in(&all, &b, &file, &d.0, u64::MAX).unwrap_err().contains("The big"));
        assert_eq!(all.saves(&b).len(), 2);
    }

    #[test]
    fn what_isnt_a_copy() {
        let d = folder("hostile");
        let all = Customers::open(d.0.join("customers")).unwrap();
        let id = all.add("Ana").unwrap();
        let file = d.0.join("x.zip");
        let made = |names: &[&str], inside: &[&str]| {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
            for n in inside {
                z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(b"MZ").unwrap();
            }
            z.start_file(COPY, zip::write::SimpleFileOptions::default()).unwrap();
            let files: Vec<_> = names.iter().map(|n| (n.to_string(), -5i64)).collect();
            z.write_all(&serde_json::to_vec(&Copy { pogue_saves: 1, games: vec![OneGame { game: "g".into(), title: "G".into(), made_with: String::new(), folder: "1".into(), files }] }).unwrap()).unwrap();
            z.finish().unwrap();
            copy_in(&all, &id, &file, &d.0, u64::MAX)
        };
        for bad in ["../x", "/tmp/x", "a/../../x", "", "a//b", "."] {
            assert!(made(&[bad], &[&format!("1/{bad}")]).is_err(), "{bad}");
        }
        assert!(made(&["a", "a"], &["1/a"]).is_err());
        assert!(made(&["a", "a/b"], &["1/a", "1/a/b"]).is_err());
        assert!(made(&["missing"], &[]).is_err());
        assert!(all.saves(&id).is_empty());
        std::fs::write(&file, "nothing").unwrap();
        assert!(copy_in(&all, &id, &file, &d.0, u64::MAX).is_err());
        assert!(!d.0.join("x").exists() && !d.0.join("taking-in").exists());
    }

    #[test]
    fn weeks_and_days() {
        // 1970-01-01 was a Thursday
        assert_eq!((monday(4), monday(10), monday(11)), (4, 4, 11));
        // a clock that stands at 1970
        assert_eq!((monday(0), monday(3), monday(5)), (0, 0, 4));
        let day = 20_000;
        let mut t = Totals::default();
        t.days = [(day, 5), (monday(day), 7), (monday(day) - 1, 11), (monday(day) - 77, 13), (monday(day) - 78, 17)].into();
        let w = by_week(&t, day);
        assert_eq!((w.len(), w[11].1, w[10].1, w[0].1), (12, 12, 11, 13));
        assert_eq!(since(&t, monday(day)), 12);
        assert_eq!(date_of(day).to_string(), "2024-10-04");
        assert_eq!((long(29_000), long(3_600_000 + 90_000)), ("0 min".into(), "1 h 2 min".into()));
    }

    #[test]
    fn five_hundred() {
        let d = folder("many");
        let all = Customers::open(d.0.join("customers")).unwrap();
        for n in 0..500 {
            let id = all.add(&format!("{} {n}", ["Alex", "Kim", "Sam"][n % 3])).unwrap();
            if n == 7 {
                all.change(&id, |c| c.gamertag = "ZapZap".into()).unwrap();
            }
        }
        let t = Instant::now();
        assert_eq!(matching(&all, "zap", 5).iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Kim 7"]);
        assert_eq!(matching(&all, "alex", 5).len(), 5);
        assert!(t.elapsed() < Duration::from_millis(100), "{:?}", t.elapsed());
        assert_eq!(csv(&all, &HashMap::new()).lines().count(), 501);
    }
}
