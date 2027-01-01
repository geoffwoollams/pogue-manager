//! What can be done with the chosen stations.
use crate::theme::Roomy;
use crate::dialogs::Dialog;
use crate::fonts::Weight;
use crate::{clock, kind, log, session, theme, tile, App, Kind};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::message::{Command, LONGEST_MESSAGE, UNLIMITED};
use pogue_arcade_protocol::owner::Link;

/// The most minutes a station takes: a week.
const MOST: u64 = pogue_arcade_protocol::message::MOST_SECS / 60;

fn explain(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(theme::dim(ui)).size(theme::NOTE)).wrap());
}

impl App {
    pub(crate) fn sidebar(&mut self, ctx: &egui::Context) {
        if self.stations.is_empty() {
            return;
        }
        let frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin { left: 16, right: 10, top: 12, bottom: 4 });
        egui::SidePanel::right("sidebar").frame(frame).show_separator_line(false).resizable(false).exact_width(344.0).show(ctx, |ui| {
            ui.painter().add(crate::shade::side_edge(ui.clip_rect(), 12.0, theme::deep(ctx, ui.visuals().panel_fill)));
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(318.0));
                if self.chosen.is_empty() {
                    ui.add_space(30.0);
                    ui.label(RichText::new(t!("Choose a station")).title().size(theme::HEADING));
                    explain(ui, t!("Click a station to give it time. Tick the boxes to choose several at once."));
                } else {
                    self.actions(ui);
                }
            });
        });
    }

    fn actions(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let views = self.chosen();
        let there: Vec<_> = views.iter().filter(|v| v.link == Link::Connected && v.status.is_some()).cloned().collect();
        let has = |k: &[Kind]| there.iter().any(|v| k.contains(&kind(v)));
        let with_session = there.iter().any(|v| !session(v).is_empty());

        if let [v] = &views[..] {
            let k = kind(v);
            ui.add(egui::Label::new(RichText::new(&v.name).title().size(theme::HEADING)).truncate());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(11.0, 11.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 5.5, theme::mix(tile::color(k), egui::Color32::WHITE, 0.2));
                ui.add(egui::Label::new(tile::line_of(v, k)).wrap());
            });
            if let Some(s) = v.status.as_ref() {
                let usual = ui.spacing().interact_size.y;
                ui.spacing_mut().interact_size.y = 18.0;
                egui::Grid::new("facts").num_columns(2).min_row_height(0.0).spacing([14.0, 4.0]).show(ui, |ui| {
                    let mut fact = |a: &str, b: String| {
                        ui.label(RichText::new(a).color(theme::dim(ui)));
                        ui.add(egui::Label::new(b).wrap());
                        ui.end_row();
                    };
                    if let Some(x) = &s.session {
                        if let Some(name) = x.customer.as_ref().and_then(|c| self.name_of(c)) {
                            fact(t!("Customer"), name);
                        }
                        if let Some(p) = &s.player {
                            fact(t!("Player"), if p.asks { t!("{name}, asked for a name now", name = p.name) } else { p.name.clone() });
                        }
                        fact(t!("Time left"), crate::left(v));
                        if crate::credit::using(v).is_none() {
                            fact(t!("Time given"), clock(x.given_secs));
                        }
                        fact(t!("Began"), log::time(log::now() - x.age_secs as i64 - v.silent.map(|d| d.as_secs() as i64).unwrap_or(0)));
                        if let Some(g) = &s.game {
                            fact(t!("Game"), g.clone());
                        }
                    }
                    let how = self.updates.how(v).text();
                    if !how.is_empty() {
                        fact(t!("Updates"), how);
                    }
                    let games = self.games.says(v);
                    if !games.is_empty() {
                        fact(t!("Games"), games);
                    }
                    let ready = crate::station::getting_ready(v);
                    if !ready.is_empty() {
                        fact(t!("Games"), ready);
                    }
                    if let Some(a) = v.addr {
                        fact(t!("Address"), a.ip().to_canonical().to_string());
                    }
                });
                ui.spacing_mut().interact_size.y = usual;
                if let Some(names) = s.games_ready.as_ref().map(|g| g.failed.join(", ")).filter(|n| !n.is_empty()) {
                    ui.add(egui::Label::new(RichText::new(t!("Not ready to be played: {names}", names)).color(theme::warn(ui)).size(theme::NOTE)).wrap());
                }
                if let Some(why) = s.preparing.as_ref().and_then(|p| p.failed) {
                    ui.add(egui::Label::new(RichText::new(tile::not_ready(why)).color(theme::warn(ui)).size(theme::NOTE)).wrap());
                }
                if let Some(why) = self.updates.how(v).why() {
                    ui.add(egui::Label::new(RichText::new(why).color(theme::warn(ui)).size(theme::NOTE)).wrap());
                }
            }
        } else {
            ui.label(RichText::new(tn!(views.len(), "{n} station", "{n} stations")).title().size(theme::HEADING));
            if there.len() < views.len() {
                ui.colored_label(theme::warn(ui), tn!(views.len() - there.len(), "{n} of them isn't connected", "{n} of them aren't connected"));
            }
        }
        ui.add_space(8.0);
        let stuck: Vec<_> = there.iter().filter(|v| kind(v) == Kind::NotReady).cloned().collect();
        if !stuck.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if theme::colored(ui, true, theme::FOCUS, RichText::new(t!("Try again")).bold(), egui::vec2(120.0, theme::HIGH)).clicked() {
                    self.give(&ctx, &stuck, &Command::TryAgain);
                }
                if ui.add(egui::Button::new(t!("Start anyway")).min_size(egui::vec2(120.0, theme::HIGH))).on_hover_text(t!("Begins without what is missing.")).clicked() {
                    self.give(&ctx, &stuck, &Command::StartAnyway);
                }
            });
            ui.add_space(8.0);
        }

        // a name typed for one station isn't meant for another
        // nor for the visitor after this one; and no time limit isn't either
        let this = if let [v] = &views[..] { Some(session(v).to_string()) } else { None };
        if self.named.0 != self.chosen || self.named.1 != this {
            (self.named, self.player, self.customer, self.no_limit) = ((self.chosen.clone(), this), Default::default(), Default::default(), false);
        }
        ui.label(RichText::new(t!("Minutes")).bold());
        // kept for the next start: once it is let go or typed, not for every picture of a drag
        let mut chose = false;
        ui.horizontal_wrapped(|ui| {
            for m in [15, 30, 60] {
                if ui.add(egui::Button::selectable_min(!self.no_limit && self.settings.minutes == m, m)).clicked() {
                    chose |= self.settings.minutes != m;
                    (self.settings.minutes, self.no_limit) = (m, false);
                }
            }
            let d = egui::DragValue::new(&mut self.settings.minutes).range(1..=MOST).speed(0.4).update_while_editing(true);
            let r = ui.add_sized([74.0, theme::HIGH], d).on_hover_text(t!("Any number of minutes: click to type it"));
            self.no_limit &= !r.changed();
            chose |= r.drag_stopped() || r.lost_focus();
            let b = theme::choice(t!("Unlimited"), self.no_limit).min_size(egui::vec2(52.0, theme::HIGH));
            if ui.add(b).on_hover_text(t!("No time runs out: it goes on until you lock the station, end the session or set a time.")).clicked() {
                self.no_limit = !self.no_limit;
            }
        });
        if chose {
            self.save_settings(&ctx);
        }
        let n = self.settings.minutes.clamp(1, MOST);
        let secs = if self.no_limit { UNLIMITED } else { n * 60 };
        // time can't be added where there is no limit: there it sets one
        let sets = with_session && !self.no_limit && there.iter().filter(|v| crate::credit::using(v).is_none()).filter(|v| !session(v).is_empty()).all(crate::unlimited);
        let wide = egui::vec2(ui.available_width(), theme::MAIN_HIGH);
        ui.add_space(6.0);
        // time isn't given past an account
        let (paid, timed): (Vec<_>, Vec<_>) = there.iter().cloned().partition(|v| crate::credit::using(v).is_some());
        let any_session = with_session;
        let with_session = timed.iter().any(|v| !session(v).is_empty());
        if let ([v], false) = (&there[..], any_session || views.len() > 1) {
            self.who_field(ui, v);
        }
        let on = !there.is_empty();
        let may_give = !timed.is_empty() && !self.undecided() && !self.just_gave(&ctx) && !there.iter().any(|v| v.waiting);
        let label = if self.no_limit {
            if with_session { t!("Go on without a time limit").into() } else { t!("Start without a time limit").into() }
        } else if sets {
            tn!(n, "Set the time left to {n} minute", "Set the time left to {n} minutes")
        } else if with_session { tn!(n, "Add {n} minute", "Add {n} minutes") } else { tn!(n, "Start with {n} minute", "Start with {n} minutes") };
        if let ([v], true) = (&paid[..], timed.is_empty()) {
            let label = if self.no_limit { t!("Go on without a time limit").into() } else { tn!(n, "Add {n} minute", "Add {n} minutes") };
            self.credit_side(ui, v, (!self.no_limit).then_some(secs), &label);
        } else if theme::colored(ui, may_give, theme::PLAY, RichText::new(label).bold().size(theme::SUBTITLE), wide).clicked() {
            if with_session {
                self.give(&ctx, &timed, &if sets { Command::SetTime { secs } } else { Command::AddTime { secs } });
                self.no_limit = false;
            } else {
                self.begin(&ctx, &timed, secs, false);
            }
        }
        let theirs = self.customer.id().filter(|_| !with_session).and_then(|id| self.name_of(id));
        let theirs = theirs.map(|name| t!("What {name} saved is brought there first; then the time begins.", name));
        if !timed.is_empty() && !paid.is_empty() {
            explain(ui, &tn!(paid.len(), "{n} of them runs on credit: add time there to one station at a time.", "{n} of them run on credit: add time there to one station at a time."));
        }
        if !timed.is_empty() {
            explain(ui, if let Some(text) = &theirs { text } else if self.undecided() { t!("Choose a customer, or leave the name empty.") } else if with_session { t!("The same visitor goes on: the game and everything saved are kept.") } else { t!("Unlocks the station for a new visitor.") });
        }
        let with_session = any_session;

        if with_session {
            ui.add_space(8.0);
            if theme::colored(ui, true, theme::STOP, RichText::new(if self.no_limit { t!("New session without a time limit…").into() } else { tn!(n, "New session: {n} minute…", "New session: {n} minutes…") }).bold().size(theme::SUBTITLE), wide).clicked() {
                self.dialog = Some(Dialog::New { views: there.clone(), secs });
            }
            let kept = there.iter().filter(|v| !session(v).is_empty()).all(|v| crate::customers::at(v).is_some());
            explain(ui, if kept { t!("For the next visitor: closes the games. What a customer saved is kept on this computer.") } else { t!("For the next visitor: closes the games and destroys everything the last visitor saved.") });
        }
        if let ([v], true) = (&there[..], with_session) {
            if crate::customers::takes(v) && crate::customers::at(v).is_none() && ui.add(egui::Button::new(t!("Keep as a customer…")).min_size(egui::vec2(wide.x, theme::HIGH))).on_hover_text(t!("What this visitor saved is kept on this computer, for their next visit.")).clicked() {
                self.dialog = Some(Dialog::Keep(Box::new(crate::customers::Keeping::of(v))));
            }
        }
        ui.add_space(10.0);

        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(has(&[Kind::Playing, Kind::Soon]), egui::Button::new(t!("Lock"))).on_hover_text(t!("The time stops, and is kept until you unlock it.")).clicked() {
                let v: Vec<_> = there.iter().filter(|v| matches!(kind(v), Kind::Playing | Kind::Soon)).cloned().collect();
                self.give(&ctx, &v, &Command::Lock);
            }
            let can: Vec<_> = there.iter().filter(|v| matches!(kind(v), Kind::Locked | Kind::Restarted) && v.left_secs > 0).cloned().collect();
            if ui.add_enabled(!can.is_empty(), egui::Button::new(t!("Unlock"))).on_hover_text(t!("Goes on with the time that is left.")).clicked() {
                self.give(&ctx, &can, &Command::Unlock);
            }
            if ui.add_enabled(with_session, egui::Button::new(t!("End session…"))).on_hover_text(t!("Closes the games, destroys what the visitor saved, and leaves the station locked and free.")).clicked() {
                let v = there.iter().filter(|v| !session(v).is_empty()).cloned().collect();
                self.dialog = Some(Dialog::End { views: v });
            }
            if let ([v], true) = (&views[..], with_session) {
                if crate::has_names(v) && ui.button(t!("Rename the player…")).clicked() {
                    let p = v.status.as_ref().and_then(|s| s.player.clone()).unwrap_or_default();
                    self.dialog = Some(Dialog::Rename { view: Box::new(v.clone()), name: p.name.chars().take(15).collect(), fixed: p.fixed });
                }
            }
            if let ([v], Some(s)) = (&there[..], there.first().and_then(|v| v.status.as_ref())) {
                let some = s.running.as_ref().map_or(s.game.is_some(), |r| !r.is_empty());
                let closing = s.running.iter().flatten().all(|r| r.closing) && s.running.is_some();
                if some {
                    let b = ui.add_enabled(s.running.is_some() && !closing, egui::Button::new(if closing { t!("Closing the game…") } else { t!("Force close the game…") }));
                    if b.on_hover_text(t!("For a game that hangs. The session and its time go on.")).on_disabled_hover_text(if closing { t!("This takes a few seconds.") } else { t!("The Pogue there is too old for this. Update it.") }).clicked() {
                        let game = s.running.iter().flatten().next().filter(|_| s.running.as_ref().is_some_and(|r| r.len() == 1)).map(|r| r.id.clone()).unwrap_or_default();
                        self.dialog = Some(Dialog::CloseGame { view: Box::new(v.clone()), game });
                    }
                }
            }
            if !paid.is_empty() && ui.button(t!("Log off")).on_hover_text(t!("Closes the games there. What wasn't used stays.")).clicked() {
                self.give(&ctx, &paid, &Command::LogOff);
            }
            if timed.iter().any(|v| !session(v).is_empty()) && !sets && !self.no_limit && ui.button(tn!(n, "Set the time left to {n} minute", "Set the time left to {n} minutes")).clicked() {
                let v: Vec<_> = timed.iter().filter(|v| !session(v).is_empty()).cloned().collect();
                self.give(&ctx, &v, &Command::SetTime { secs });
            }
        });
        ui.add_space(10.0);

        ui.label(RichText::new(t!("Message")).bold());
        ui.add(egui::TextEdit::multiline(&mut self.message).desired_rows(2).desired_width(f32::INFINITY).char_limit(LONGEST_MESSAGE).hint_text(t!("Shown on the station's screen")).roomy());
        if ui.add_enabled(on && !self.message.trim().is_empty(), egui::Button::new(t!("Send the message"))).clicked() {
            let text = std::mem::take(&mut self.message);
            self.give(&ctx, &there, &Command::Message { text });
        }
        ui.add_space(14.0);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if let [v] = &views[..] {
                if ui.button(t!("Games and settings…")).clicked() {
                    self.dialog = Some(Dialog::Station(crate::station::Open::of(v)));
                }
                if let Some(id) = crate::customers::at(v).filter(|id| self.name_of(id).is_some()) {
                    if ui.button(t!("Their page…")).clicked() {
                        self.dialog = Some(Dialog::Customers(Box::new(crate::customers::Open::at(id))));
                    }
                }
                if ui.button(t!("Played here…")).clicked() {
                    self.dialog = Some(Dialog::Played { key: v.key, all: false });
                }
                if ui.button(t!("Log…")).clicked() {
                    self.dialog = Some(Dialog::Happened(Box::new(crate::happened::Open::at(v))));
                }
            }
            let can: Vec<_> = there.iter().filter(|v| v.status.as_ref().is_some_and(|s| s.games_ready.is_some())).cloned().collect();
            if !can.is_empty() && ui.button(t!("Get games ready")).on_hover_text(t!("Brings up to date what games run in, so that no visitor has to wait for it. Stations do it by themselves after an update.")).clicked() {
                for v in &can {
                    self.console.give(&v.key, None, Command::GetGamesReady);
                }
            }
            if ui.button(t!("Send games…")).clicked() {
                self.dialog = Some(Dialog::Games(crate::station::Sending::to(views.clone())));
            }
        });
        let new = self.can_update(&there);
        if !new.is_empty() {
            ui.add_space(14.0);
            ui.separator();
            // what isn't downloaded yet is asked about first
            if ui.button(t!("Update")).on_hover_text(t!("Installs what is new, without interrupting anybody who plays.")).clicked() {
                if new.iter().all(|v| self.updates.package(v).is_some()) {
                    self.send_updates(&new);
                } else {
                    self.dialog = Some(Dialog::Updates);
                }
            }
        }
        if let [v] = &views[..] {
            ui.add_space(14.0);
            ui.separator();
            if ui.button(t!("Take this station off the list…")).clicked() {
                self.dialog = Some(Dialog::Remove { key: v.key, name: v.name.clone() });
            }
        }
    }
}

trait SelectableMin {
    fn selectable_min(on: bool, m: u64) -> egui::Button<'static>;
}
impl SelectableMin for egui::Button<'_> {
    fn selectable_min(on: bool, m: u64) -> egui::Button<'static> {
        theme::choice(RichText::new(m.to_string()).size(theme::LARGE), on).min_size(egui::vec2(52.0, theme::HIGH))
    }
}
