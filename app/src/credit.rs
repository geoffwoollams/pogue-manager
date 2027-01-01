//! Credit: what customers and codes have to play with, and the windows where it is given.
use crate::theme::Roomy;
use crate::dialogs::{answers, para, After, Dialog};
use crate::fonts::Weight;
use crate::{log, theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::accounts::{new_code, Change, Changed, Code, Gift, No, Purse, Settings, LONGEST_PIN, MOST_CREDIT_SECS, SHORTEST_PIN};
use pogue_arcade_protocol::message::Using;
use pogue_arcade_protocol::owner::View;
use serde_json::{json, Value};

const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;
/// In minutes.
const AMOUNTS: [u64; 8] = [15, 30, 60, 90, 120, 240, 480, 2400];

fn passes() -> [(u64, &'static str); 4] {
    [(HOUR, t!("1 hour")), (DAY, t!("1 day")), (7 * DAY, t!("1 week")), (30 * DAY, t!("30 days"))]
}

/// The session at a station that runs on an account or a code.
pub(crate) fn using(v: &View) -> Option<&Using> {
    v.status.as_ref()?.accounts.as_ref()?.using.as_ref()
}

/// "1 h 30 min", or in days when it is whole ones.
pub(crate) fn span(secs: u64) -> String {
    let m = secs.div_ceil(60);
    if secs >= DAY && secs % DAY == 0 {
        tn!(secs / DAY, "{n} day", "{n} days")
    } else if m >= 60 && m % 60 == 0 {
        t!("{h} h", h = m / 60)
    } else if m >= 60 {
        t!("{h} h {m} min", h = m / 60, m = m % 60)
    } else {
        t!("{m} min", m)
    }
}
pub(crate) fn gift(g: &Gift) -> String {
    match g {
        Gift::Credit { secs } => span(*secs),
        Gift::Pass { secs } => t!("Pass for {time}", time = span(*secs)),
        Gift::Unlimited => t!("Unlimited").into(),
    }
}
/// What can still be played with, on one line.
pub(crate) fn balance(p: &Purse, now: u64) -> String {
    if p.unlimited {
        return t!("Unlimited").into();
    }
    span(p.credit_ms(now) / 1000)
}

/// How a code is, on one line.
fn code_line(p: &Purse, now: u64) -> String {
    let c = p.code.clone().unwrap_or_default();
    match &c.gives {
        _ if c.expires > 0 && c.expires <= now => t!("Expired").into(),
        Some(g) => format!("{} · {}", gift(g), t!("Used so far: {n}", n = c.uses)),
        None if !p.has_some(now) => t!("Used up").into(),
        None => t!("Left: {time}", time = balance(p, now)),
    }
}

pub(crate) fn why_no(e: &No) -> String {
    match e {
        No::Unknown => t!("It isn't there any more."),
        No::BadLogin => t!("An email address or username has 3 to 100 characters and no spaces."),
        No::LoginTaken => t!("Somebody else has this email address or username."),
        No::BadPin => return t!("A PIN has {from} to {to} digits.", from = SHORTEST_PIN, to = LONGEST_PIN),
        No::BadCode => t!("A code has 4 to 40 letters and digits."),
        No::CodeTaken => t!("There is a code like this already."),
        No::BadAmount => t!("That amount can't be given or taken."),
        No::OtherPayment => t!("This payment was counted before, for something else."),
        No::File(error) => return t!("It couldn't be saved: {error}", error),
    }.into()
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Credit,
    Pass,
    Unlimited,
}
/// How much is to be given.
pub struct Amount {
    sort: Sort,
    mins: u64,
    pass: u64,
}
impl Default for Amount {
    fn default() -> Amount {
        Amount { sort: Sort::Credit, mins: 60, pass: DAY }
    }
}
impl Amount {
    fn gift(&self) -> Gift {
        match self.sort {
            Sort::Credit => Gift::Credit { secs: self.mins * 60 },
            Sort::Pass => Gift::Pass { secs: self.pass },
            Sort::Unlimited => Gift::Unlimited,
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        let choice = |ui: &mut Ui, on: bool, text: String| ui.add(theme::choice(text, on).min_size(egui::vec2(52.0, theme::HIGH))).clicked();
        ui.horizontal_wrapped(|ui| {
            for (s, text) in [(Sort::Credit, t!("Credit")), (Sort::Pass, t!("Pass")), (Sort::Unlimited, t!("Unlimited"))] {
                if choice(ui, self.sort == s, text.into()) {
                    self.sort = s;
                }
            }
        });
        match self.sort {
            Sort::Credit => {
                ui.horizontal_wrapped(|ui| {
                    for m in AMOUNTS {
                        if choice(ui, self.mins == m, span(m * 60)) {
                            self.mins = m;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let l = ui.label(t!("Minutes"));
                    ui.add(egui::DragValue::new(&mut self.mins).range(1..=MOST_CREDIT_SECS / 60).speed(0.4)).labelled_by(l.id);
                });
            }
            Sort::Pass => {
                ui.horizontal_wrapped(|ui| {
                    for (secs, text) in passes() {
                        if choice(ui, self.pass == secs, text.into()) {
                            self.pass = secs;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let l = ui.label(t!("Hours"));
                    let mut h = self.pass / HOUR;
                    if ui.add(egui::DragValue::new(&mut h).range(1..=MOST_CREDIT_SECS / HOUR).speed(0.2)).labelled_by(l.id).changed() {
                        self.pass = h * HOUR;
                    }
                });
                para(ui, RichText::new(t!("A pass starts when they first log in and then runs by the calendar, whether they play or not. Until it ends they can log in as often as they like. It is used before credit.")).color(theme::dim(ui)).size(theme::NOTE));
            }
            Sort::Unlimited => para(ui, RichText::new(t!("No time runs out until you take this away again.")).color(theme::dim(ui)).size(theme::NOTE)),
        }
    }
}

/// What is being changed on a customer's page.
#[derive(Default)]
pub struct Editing {
    login: Option<String>,
    pin: String,
    said: Option<String>,
    amount: Amount,
    taking: bool,
}

pub(crate) fn clock_is_behind() -> &'static str {
    t!("This computer's clock is behind. Put it right: passes and credit go by it.")
}

impl App {
    fn on_credit(&self, ui: &Ui, r: Result<(), No>) -> Option<String> {
        ui.ctx().request_repaint();
        r.err().map(|e| why_no(&e))
    }

    /// What there is on an account or a code, and what can be put on it.
    fn purse(&mut self, ui: &mut Ui, id: &str, p: &Purse, e: &mut Editing) {
        let now = self.console.accounts().now();
        ui.label(RichText::new(balance(p, now)).title().size(theme::BANNER));
        if let Some((when, ms)) = p.expires_next(now) {
            para(ui, RichText::new(t!("{time} of it expires on {date}", time = span(ms / 1000), date = crate::customers::date(when * 1000))).color(theme::dim(ui)));
        }
        let left = p.pass_left(now);
        if left > 0 {
            para(ui, t!("A pass runs until {time}", time = log::time((now + left) as i64)));
        }
        let mut take = None;
        for x in p.passes_waiting() {
            ui.horizontal(|ui| {
                ui.label(t!("Not begun yet: {pass}", pass = gift(&Gift::Pass { secs: x.secs })));
                if ui.small_button("×").on_hover_text(t!("Take it away")).clicked() {
                    take = Some(Gift::Pass { secs: x.secs });
                }
            });
        }
        for o in &p.open {
            ui.horizontal(|ui| {
                ui.label(if o.paused { t!("Taking a break at {station}", station = o.station) } else { t!("Logged in at {station}", station = o.station) });
            });
        }
        if !p.open.is_empty() && ui.button(t!("Log off")).on_hover_text(t!("Closes the games there. What wasn't used stays.")).clicked() {
            let not = self.console.log_off(id);
            if !not.is_empty() {
                self.next = Some(Dialog::Unreachable { id: id.into(), stations: not });
            }
        }
        ui.add_space(8.0);
        ui.separator();
        e.amount.show(ui);
        ui.add_space(4.0);
        let g = e.amount.gift();
        ui.horizontal_wrapped(|ui| {
            let may = !self.just_gave(ui.ctx());
            if theme::colored(ui, may, theme::PLAY, RichText::new(t!("Add {what}", what = gift(&g))).bold(), egui::vec2(140.0, theme::HIGH)).clicked() {
                self.gave = Some(std::time::Instant::now());
                let r = self.console.put_on(id, &g, "", None).map(|_| ());
                e.said = self.on_credit(ui, r);
            }
            let some = match g {
                Gift::Credit { .. } => p.credit_ms(now) > 0,
                Gift::Pass { secs } => p.passes.iter().any(|x| x.secs == secs && (x.ends == 0 || x.ends > now)),
                Gift::Unlimited => p.unlimited,
            };
            if !e.taking && ui.add_enabled(some, egui::Button::new(t!("Take away…")).min_size(egui::vec2(100.0, theme::HIGH))).clicked() {
                e.taking = true;
            }
        });
        if e.taking {
            para(ui, t!("Take this away: {what}?", what = gift(&g)));
            match answers(ui, t!("Take it away")) {
                Some(true) => (take, e.taking) = (Some(g), false),
                Some(false) => e.taking = false,
                None => {}
            }
        }
        if let Some(g) = take {
            let r = self.console.take_off(id, &g);
            e.said = self.on_credit(ui, r);
        }
        if let Some(s) = &e.said {
            para(ui, RichText::new(s).color(theme::red(ui)));
        }
        if !p.changes.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new(t!("History")).bold());
            for c in p.changes.iter().rev().take(100) {
                ui.horizontal(|ui| {
                    crate::station::cell(ui, 140.0, RichText::new(log::time(c.when as i64)).color(theme::dim(ui)));
                    ui.add(egui::Label::new(change(c)).truncate());
                });
            }
        }
    }

    pub(crate) fn their_credit(&mut self, ui: &mut Ui, id: &str, e: &mut Editing) {
        let a = self.console.accounts().clone();
        let p = a.get(id).unwrap_or_default();
        if !a.settings().on {
            para(ui, RichText::new(t!("Customers can't log in at the stations yet: allow it under “Credit and codes”.")).color(theme::warn(ui)));
            if ui.button(t!("Credit and codes…")).clicked() {
                self.next = Some(Dialog::Credit(Box::default()));
            }
            ui.add_space(6.0);
        }
        let login = e.login.get_or_insert_with(|| p.login.clone());
        egui::Grid::new("login").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            let l = ui.label(t!("Email address or username"));
            ui.add(egui::TextEdit::singleline(login).desired_width(280.0).char_limit(100).roomy()).labelled_by(l.id);
            ui.end_row();
            let l = ui.label("PIN"); // not translated: the same everywhere
            ui.add(egui::TextEdit::singleline(&mut e.pin).password(true).desired_width(140.0).char_limit(LONGEST_PIN).hint_text(if p.has_pin() { t!("Unchanged") } else { t!("4 digits or more") }).roomy()).labelled_by(l.id);
            ui.end_row();
        });
        let changed = login.trim() != p.login || !e.pin.is_empty();
        if ui.horizontal(|ui| theme::colored(ui, changed, theme::PLAY, RichText::new(t!("Save")).bold(), egui::vec2(100.0, theme::HIGH))).inner.clicked() {
            let r = a.set_login(id, Some(login.as_str()), (!e.pin.is_empty()).then_some(e.pin.as_str()));
            if r.is_ok() {
                (e.login, e.pin) = (None, String::new());
            }
            e.said = self.on_credit(ui, r);
        }
        let mut many = p.many;
        if theme::check(ui, &mut many, t!("Can be logged in at several stations at once")).on_hover_text(t!("At two stations their time is used twice as fast, and so on.")).changed() {
            let r = a.set_many(id, many);
            e.said = self.on_credit(ui, r);
        }
        let mut closed = p.closed_off;
        if theme::check(ui, &mut closed, t!("Can't log in for now")).changed() {
            let r = a.set_closed(id, closed);
            e.said = self.on_credit(ui, r);
        }
        ui.add_space(6.0);
        ui.separator();
        self.purse(ui, id, &p, e);
    }

    /// Time or credit was given a moment ago: the second click of a double click isn't to give it twice.
    pub(crate) fn just_gave(&self, ctx: &egui::Context) -> bool {
        let pause = self.gave.map(|t| std::time::Duration::from_secs(1).saturating_sub(t.elapsed())).filter(|d| !d.is_zero());
        if let Some(d) = pause {
            ctx.request_repaint_after(d);
        }
        pause.is_some()
    }

    /// For a station whose session runs on an account or a code: more time goes there.
    pub(crate) fn credit_side(&mut self, ui: &mut Ui, v: &View, secs: Option<u64>, label: &str) {
        let Some(u) = using(v) else { return };
        let wide = egui::vec2(ui.available_width(), 42.0);
        // as this desk knows it, whatever the station says
        let purse = self.console.accounts().at(&v.key, &u.session);
        let there = purse.is_some();
        let may = there && !self.just_gave(ui.ctx());
        if theme::colored(ui, may, theme::PLAY, RichText::new(label).bold().size(theme::SUBTITLE), wide).clicked() {
            self.gave = Some(std::time::Instant::now());
            let g = secs.map_or(Gift::Unlimited, |secs| Gift::Credit { secs });
            if let Err(e) = self.console.put_on(&purse.unwrap_or_default(), &g, "", None) {
                self.notice(&ui.ctx().clone(), true, why_no(&e));
            }
        }
        para(ui, RichText::new(if there { t!("They logged in: the time goes on their credit, and they have it at once.") } else { t!("They logged in with credit that another computer keeps: time can't be added from here.") }).color(theme::dim(ui)).size(theme::NOTE));
    }

    pub(crate) fn unreachable_dialog(&mut self, ui: &mut Ui, id: &str, stations: &[String]) -> After {
        ui.label(RichText::new(t!("Log them off all the same?")).title().size(theme::HEADING));
        para(ui, t!("These stations can't be reached: {names}", names = stations.join(", ")));
        para(ui, t!("Somebody may go on playing there until the credit they were given is used. What they use is taken off their credit as soon as the station can be reached again."));
        match answers(ui, t!("Log off")) {
            Some(true) => {
                let a = self.console.accounts();
                for o in a.get(id).map(|p| p.open).unwrap_or_default().iter().filter(|o| stations.contains(&o.station)) {
                    a.give_up(id, &o.session);
                }
                After::Close
            }
            Some(false) => After::Close,
            None => After::Stay,
        }
    }
}

// --------------------------------------------------------------------------------------------------------- credit and codes

#[derive(Clone, Copy, PartialEq, Default)]
enum Tab {
    #[default]
    Rules,
    Codes,
    Payments,
}

/// A code that is being made.
struct Making {
    text: String,
    many: bool,
    amount: Amount,
    /// In days; 0: never.
    days: u32,
    most: u32,
    needs: bool,
}
impl Default for Making {
    fn default() -> Making {
        Making { text: String::new(), many: false, amount: Amount::default(), days: 0, most: 0, needs: true }
    }
}

#[derive(Default)]
pub struct Open {
    tab: Tab,
    making: Making,
    said: Option<String>,
    /// The code that was made last.
    made: Option<String>,
    /// The one whose page is open.
    code: Option<(String, Editing)>,
    dropping: bool,
    payments: crate::payments::Open,
    /// The rules as they are while a number in them is dragged.
    rules: Option<Settings>,
}

/// A number that is one of some, or any other.
fn number(ui: &mut Ui, label: &str, n: &mut u32, zero: &str, choices: &[(u32, String)], most: u32) -> bool {
    let was = *n;
    ui.label(label);
    ui.horizontal_wrapped(|ui| {
        for (x, text) in std::iter::once((0, zero.to_string())).chain(choices.iter().cloned()) {
            if ui.add(theme::choice(text, *n == x)).clicked() {
                *n = x;
            }
        }
        ui.add(egui::DragValue::new(n).range(0..=most).speed(0.2));
    });
    *n != was
}

impl App {
    pub(crate) fn credit_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        ui.label(RichText::new(t!("Credit and codes")).title().size(theme::HEADING));
        ui.horizontal(|ui| {
            for (tab, name) in [(Tab::Rules, t!("Logging in")), (Tab::Codes, t!("Guest codes")), (Tab::Payments, t!("Payments and websites"))] {
                if ui.add(theme::choice(name, open.tab == tab)).clicked() {
                    (open.tab, open.code, open.said) = (tab, None, None);
                }
            }
        });
        ui.add_space(6.0);
        let height = (ui.ctx().screen_rect().height() - 230.0).max(160.0);
        egui::ScrollArea::vertical().id_salt("credit").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.set_max_width(ui.available_width() - 10.0);
            if self.console.accounts().is_behind() {
                para(ui, RichText::new(clock_is_behind()).color(theme::red(ui)));
            }
            for f in self.console.accounts().damaged() {
                para(ui, RichText::new(t!("An account can't be read, and nothing is changed in it: {file}", file = f.display())).color(theme::red(ui)));
            }
            match open.tab {
                Tab::Rules => self.credit_rules(ui, open),
                Tab::Codes => self.codes(ui, open),
                Tab::Payments => self.payments_page(ui, &mut open.payments),
            }
        });
        ui.add_space(8.0);
        if ui.button(t!("Close")).clicked() { After::Close } else { After::Stay }
    }

    fn credit_rules(&mut self, ui: &mut Ui, open: &mut Open) {
        let was = self.console.accounts().settings();
        let mut s: Settings = open.rules.clone().unwrap_or_else(|| was.clone());
        theme::check(ui, &mut s.on, t!("Customers can log in at the stations by themselves"));
        para(ui, RichText::new(t!("With the email address or username and the PIN that you set on their page under Customers, or with a guest code. They play on their credit and log off when they want: what is left stays on this computer, which has to be on for logging in.")).color(theme::dim(ui)).size(theme::NOTE));
        ui.add_enabled_ui(s.on, |ui| {
            theme::check(ui, &mut s.join, t!("Allow customers to create their own accounts"));
            ui.add_space(6.0);
            let mins = |all: &[u32]| all.iter().map(|m| (*m, span(u64::from(*m) * 60))).collect::<Vec<_>>();
            number(ui, t!("Minutes until log-off when nobody touches anything"), &mut s.idle_mins, t!("Never"), &mins(&[10, 15, 30]), 1440);
            para(ui, RichText::new(t!("Controllers count too. A minute before, the screen says so.")).color(theme::dim(ui)).size(theme::NOTE));
            ui.add_space(6.0);
            number(ui, t!("Minutes until log-off during a break"), &mut s.pause_mins, t!("Never"), &mins(&[30, 60, 120]), 1440);
            para(ui, RichText::new(t!("Whoever takes a break locks the station, and the games go on. It uses a tenth of the time.")).color(theme::dim(ui)).size(theme::NOTE));
            ui.add_space(6.0);
            number(ui, t!("Months until credit expires"), &mut s.months, t!("Never"), &[1, 12, 24, 36].map(|m: u32| (m, m.to_string())), 1200);
            para(ui, RichText::new(t!("Counts for credit that is given from now on.")).color(theme::dim(ui)).size(theme::NOTE));
        });
        // a number that is being dragged is saved when it is let go, not for every picture on the way
        if ui.ctx().dragged_id().is_some() {
            let kept = open.rules.is_some();
            open.rules = Some(s).filter(|s| kept || *s != was);
        } else {
            open.rules = None;
            if s != was {
                open.said = self.console.set_accounts(s).err().map(|error| t!("It couldn't be saved: {error}", error));
            }
        }
        if let Some(s) = &open.said {
            para(ui, RichText::new(s).color(theme::red(ui)));
        }
        let old: Vec<&str> = self.stations.iter().filter(|v| v.status.is_some() && !v.takes_accounts()).map(|v| v.name.as_str()).collect();
        if was.on && !old.is_empty() {
            ui.add_space(6.0);
            para(ui, RichText::new(t!("The Pogue at these stations is too old for this: {names}", names = old.join(", "))).color(theme::warn(ui)));
        }
    }

    fn codes(&mut self, ui: &mut Ui, open: &mut Open) {
        let a = self.console.accounts().clone();
        let now = a.now();
        if let Some((id, mut e)) = open.code.take() {
            let Some(p) = a.get(&id) else { return };
            let c = p.code.clone().unwrap_or_default();
            let mut stay = !ui.button(t!("All codes")).clicked();
            ui.horizontal(|ui| {
                ui.label(RichText::new(&c.text).title().size(24.0));
                if ui.button(t!("Copy")).clicked() {
                    ui.ctx().copy_text(c.text.clone());
                }
            });
            if c.expires > 0 {
                ui.label(t!("Good until {date}", date = log::time(c.expires as i64)));
            }
            match &c.gives {
                Some(g) => {
                    ui.label(t!("Everybody who uses it gets: {what}", what = gift(g)));
                    ui.label(if c.most_uses > 0 { t!("Used {n} times of {most}", n = c.uses, most = c.most_uses) } else { t!("Used so far: {n}", n = c.uses) });
                }
                None => self.purse(ui, &id, &p, &mut e),
            }
            ui.add_space(8.0);
            if open.dropping {
                para(ui, t!("Delete the code {code}? Nobody can use it any more, and what is left on it is gone.", code = c.text));
                match answers(ui, t!("Delete")) {
                    Some(true) => {
                        open.dropping = false;
                        stay = false;
                        if let Err(error) = self.console.drop_code(&id) {
                            open.said = Some(t!("It didn't work: {error}", error));
                        }
                    }
                    Some(false) => open.dropping = false,
                    None => {}
                }
            } else if ui.button(t!("Delete this code…")).clicked() {
                open.dropping = true;
            }
            if stay {
                open.code = Some((id, e));
            }
            return;
        }
        let m = &mut open.making;
        ui.label(RichText::new(t!("New guest code")).bold());
        ui.horizontal_wrapped(|ui| {
            for (many, text) in [(false, t!("For one place at a time")), (true, t!("For many people"))] {
                if ui.add(theme::choice(text, m.many == many)).clicked() {
                    m.many = many;
                }
            }
        });
        para(ui, RichText::new(if m.many { t!("Everybody who uses it gets the whole amount of their own, any number of them at once.") } else { t!("Whoever has it plays on it, at one station at a time, until it is used up.") }).color(theme::dim(ui)).size(theme::NOTE));
        m.amount.show(ui);
        ui.horizontal(|ui| {
            let l = ui.label(t!("Code"));
            ui.add(egui::TextEdit::singleline(&mut m.text).desired_width(200.0).char_limit(40).hint_text(if m.many { "FREE1HR" } else { t!("Made up for you") }).roomy()).labelled_by(l.id); // not translated: an example of a code
        });
        ui.horizontal(|ui| {
            let l = ui.label(t!("Good for days (0: for ever)"));
            ui.add(egui::DragValue::new(&mut m.days).range(0..=3650).speed(0.2)).labelled_by(l.id);
        });
        if m.many {
            ui.horizontal(|ui| {
                let l = ui.label(t!("Most uses (0: any number)"));
                ui.add(egui::DragValue::new(&mut m.most).range(0..=1_000_000).speed(0.5)).labelled_by(l.id);
            });
            theme::check(ui, &mut m.needs, t!("Only with an account, and once for each"));
            if !m.needs {
                para(ui, RichText::new(t!("Without an account, the same person can use it again and again.")).color(theme::warn(ui)).size(theme::NOTE));
            }
        }
        let ready = !m.many || !m.text.trim().is_empty();
        if ui.horizontal(|ui| theme::colored(ui, ready, theme::PLAY, RichText::new(t!("Make the code")).bold(), egui::vec2(140.0, theme::HIGH))).inner.clicked() {
            let text = if m.text.trim().is_empty() { new_code() } else { m.text.trim().to_string() };
            let g = m.amount.gift();
            let c = Code { text: text.clone(), gives: m.many.then_some(g), expires: if m.days > 0 { now + u64::from(m.days) * DAY } else { 0 }, most_uses: if m.many { m.most } else { 0 }, uses: 0, needs_account: m.many && m.needs };
            match a.make_code(c, if m.many { &[] } else { std::slice::from_ref(&g) }) {
                Ok(_) => {
                    (open.made, open.said) = (Some(text.to_uppercase()), None);
                    m.text.clear();
                }
                Err(e) => open.said = Some(why_no(&e)),
            }
        }
        if let Some(s) = &open.said {
            para(ui, RichText::new(s).color(theme::red(ui)));
        }
        if let Some(c) = &open.made {
            ui.horizontal(|ui| {
                ui.label(RichText::new(c).title().size(24.0));
                if ui.button(t!("Copy")).clicked() {
                    ui.ctx().copy_text(c.clone());
                }
            });
        }
        ui.add_space(8.0);
        let all = a.codes();
        if all.is_empty() {
            ui.label(RichText::new(t!("No codes yet")).color(theme::dim(ui)));
            return;
        }
        ui.label(RichText::new(t!("Codes")).bold());
        for p in all {
            let c = p.code.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(&c.text).min_size(egui::vec2(170.0, theme::HIGH))).clicked() {
                    open.code = Some((p.id.clone(), Editing::default()));
                    open.dropping = false;
                }
                ui.add(egui::Label::new(RichText::new(code_line(&p, now)).color(theme::dim(ui))).truncate());
            });
        }
    }
}

// ------------------------------------------------------------------------------------------------------- for phones

fn gift_of(b: &Value) -> Option<Gift> {
    let secs = || b["minutes"].as_u64().filter(|m| (1..=MOST_CREDIT_SECS / 60).contains(m)).map(|m| m * 60);
    Some(match b["sort"].as_str()? {
        "credit" => Gift::Credit { secs: secs()? },
        "pass" => Gift::Pass { secs: secs()? },
        "unlimited" => Gift::Unlimited,
        _ => return None,
    })
}
fn change(c: &Change) -> String {
    let text = match &c.what {
        Changed::Added(g) => t!("Added: {what}", what = gift(g)),
        Changed::Taken(g) => t!("Taken away: {what}", what = gift(g)),
        Changed::Used { station, ms } => t!("Used at {station}: {time}", station, time = span(ms / 1000)),
    };
    if c.by.is_empty() { text } else { format!("{text} ({})", c.by) }
}

impl App {
    pub(crate) fn credit_for_phone(&self, id: &str) -> Value {
        let a = self.console.accounts();
        let (p, now) = (a.get(id).unwrap_or_default(), a.now());
        let pass = p.pass_left(now);
        let mut lines = vec![];
        if pass > 0 {
            lines.push(t!("A pass runs until {time}", time = log::time((now + pass) as i64)));
        }
        lines.extend(p.passes_waiting().map(|x| t!("Not begun yet: {pass}", pass = gift(&Gift::Pass { secs: x.secs }))));
        lines.extend(p.open.iter().map(|o| if o.paused { t!("Taking a break at {station}", station = o.station) } else { t!("Logged in at {station}", station = o.station) }));
        json!({
            "balance": balance(&p, now), "login": p.login, "pin": p.has_pin(), "open": !p.open.is_empty(), "lines": lines,
            "amounts": AMOUNTS.map(|m| (m, span(m * 60))), "passes": passes().map(|(secs, text)| (secs / 60, text)),
            "changes": p.changes.iter().rev().take(20).map(|c| json!({ "when": log::time(c.when as i64), "text": change(c) })).collect::<Vec<_>>(),
        })
    }

    pub(crate) fn codes_for_phone(&self) -> Value {
        let a = self.console.accounts();
        let now = a.now();
        json!({
            "amounts": AMOUNTS.map(|m| (m, span(m * 60))), "passes": passes().map(|(secs, text)| (secs / 60, text)),
            "codes": a.codes().iter().filter_map(|p| Some(json!({ "id": p.id, "code": p.code.as_ref()?.text, "line": code_line(p, now) }))).collect::<Vec<_>>(),
        })
    }

    pub(crate) fn phone_credit(&mut self, b: &Value) -> Result<Value, String> {
        let odd = || t!("That can't be done.").to_string();
        let no = |e: No| why_no(&e);
        let (id, a) = (b["id"].as_str().unwrap_or_default(), self.console.accounts().clone());
        let is_code = a.get(id).is_some_and(|p| p.code.is_some());
        if b["what"] != "code" && !is_code && self.console.customers().get(id).is_none() {
            return Err(odd());
        }
        match b["what"].as_str().unwrap_or_default() {
            "add" => drop(self.console.put_on(id, &gift_of(b).ok_or_else(odd)?, "", None).map_err(no)?),
            "take" => self.console.take_off(id, &gift_of(b).ok_or_else(odd)?).map_err(no)?,
            "off" => {
                let not = self.console.log_off(id);
                if !not.is_empty() {
                    return Err(t!("These stations can't be reached: {names}", names = not.join(", ")));
                }
            }
            "login" if !is_code => a.set_login(id, b["login"].as_str(), b["pin"].as_str().filter(|p| !p.is_empty())).map_err(no)?,
            "code" => {
                let g = gift_of(b).ok_or_else(odd)?;
                let (many, text) = (b["many"] == true, b["code"].as_str().unwrap_or_default().trim());
                if many && text.is_empty() {
                    return Err(why_no(&No::BadCode));
                }
                let text = if text.is_empty() { new_code() } else { text.to_string() };
                let days = b["days"].as_u64().unwrap_or(0).min(3650);
                let c = Code { text: text.clone(), gives: many.then_some(g), expires: if days > 0 { a.now() + days * DAY } else { 0 }, most_uses: 0, uses: 0, needs_account: many && b["needs"] != false };
                a.make_code(c, if many { &[] } else { std::slice::from_ref(&g) }).map_err(no)?;
                return Ok(json!({ "code": text.to_uppercase() }));
            }
            "drop" if is_code => self.console.drop_code(id).map_err(|error| t!("It didn't work: {error}", error))?,
            _ => return Err(odd()),
        }
        Ok(json!({}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans() {
        assert_eq!(span(900), "15 min");
        assert_eq!(span(5400), "1 h 30 min");
        assert_eq!(span(7200), "2 h");
        assert_eq!(span(40 * HOUR), "40 h");
        assert_eq!(span(7 * DAY), "7 days");
        assert_eq!(gift(&Gift::Pass { secs: DAY }), "Pass for 1 day");
    }
}
