//! What can be done with the chosen stations.
use crate::dialogs::Dialog;
use crate::fonts::Weight;
use crate::{clock, kind, log, session, theme, tile, App, Kind};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::message::{Command, LONGEST_MESSAGE};
use pogue_arcade_protocol::owner::Link;

/// The most minutes a station takes: a week.
const MOST: u64 = pogue_arcade_protocol::message::MOST_SECS / 60;

fn explain(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(theme::dim(ui)).size(13.0)).wrap());
}

impl App {
    pub(crate) fn sidebar(&mut self, ctx: &egui::Context) {
        if self.stations.is_empty() {
            return;
        }
        let frame = egui::Frame::side_top_panel(&ctx.style()).fill(theme::mix(theme::bar(ctx), ctx.style().visuals.panel_fill, 0.45)).inner_margin(egui::Margin::symmetric(14, 12));
        egui::SidePanel::right("sidebar").frame(frame).resizable(false).exact_width(316.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(288.0);
                if self.chosen.is_empty() {
                    ui.add_space(30.0);
                    ui.label(RichText::new(t!("Choose a station")).title().size(21.0));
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
            ui.add(egui::Label::new(RichText::new(&v.name).title().size(22.0)).truncate());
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
                        ui.add(egui::Label::new(b).truncate());
                        ui.end_row();
                    };
                    if let Some(x) = &s.session {
                        if let Some(p) = &s.player {
                            fact(t!("Player"), if p.asks { t!("{name}, asked for a name now", name = p.name) } else { p.name.clone() });
                        }
                        fact(t!("Time left"), clock(v.left_secs));
                        fact(t!("Time given"), clock(x.given_secs));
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
                    ui.add(egui::Label::new(RichText::new(t!("Not ready to be played: {names}", names)).color(theme::warn(ui)).size(13.0)).wrap());
                }
                if let Some(why) = s.preparing.as_ref().and_then(|p| p.failed) {
                    ui.add(egui::Label::new(RichText::new(tile::not_ready(why)).color(theme::warn(ui)).size(13.0)).wrap());
                }
                if let Some(why) = self.updates.how(v).why() {
                    ui.add(egui::Label::new(RichText::new(why).color(theme::warn(ui)).size(13.0)).wrap());
                }
            }
        } else {
            ui.label(RichText::new(tn!(views.len(), "{n} station", "{n} stations")).title().size(22.0));
            if there.len() < views.len() {
                ui.colored_label(theme::warn(ui), tn!(views.len() - there.len(), "{n} of them isn't connected", "{n} of them aren't connected"));
            }
        }
        ui.add_space(8.0);
        let stuck: Vec<_> = there.iter().filter(|v| kind(v) == Kind::NotReady).cloned().collect();
        if !stuck.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if theme::colored(ui, true, theme::BLUE, RichText::new(t!("Try again")).bold(), egui::vec2(120.0, 34.0)).clicked() {
                    self.give(&ctx, &stuck, &Command::TryAgain);
                }
                if ui.add(egui::Button::new(t!("Start anyway")).min_size(egui::vec2(120.0, 34.0))).on_hover_text(t!("Begins without what is missing.")).clicked() {
                    self.give(&ctx, &stuck, &Command::StartAnyway);
                }
            });
            ui.add_space(8.0);
        }

        ui.label(RichText::new(t!("Minutes")).bold());
        ui.horizontal(|ui| {
            for m in [15, 30, 60] {
                if ui.add(egui::Button::selectable_min(self.settings.minutes == m, m)).clicked() {
                    self.settings.minutes = m;
                }
            }
            let d = egui::DragValue::new(&mut self.settings.minutes).range(1..=MOST).speed(0.4).update_while_editing(true);
            ui.add_sized([74.0, 32.0], d).on_hover_text(t!("Any number of minutes: click to type it"));
        });
        let n = self.settings.minutes.clamp(1, MOST);
        let secs = n * 60;
        let wide = egui::vec2(ui.available_width(), 42.0);
        ui.add_space(6.0);

        // a name typed for one station isn't meant for another
        // nor for the visitor after this one
        let this = if let [v] = &views[..] { Some(session(v).to_string()) } else { None };
        if self.named.0 != self.chosen || self.named.1 != this {
            (self.named, self.player) = ((self.chosen.clone(), this), Default::default());
        }
        if let ([v], false) = (&there[..], with_session || views.len() > 1) {
            self.name_field(ui, v);
        }
        let on = !there.is_empty();
        let pause = self.gave.map(|t| std::time::Duration::from_secs(1).saturating_sub(t.elapsed())).filter(|d| !d.is_zero());
        if let Some(d) = pause {
            ctx.request_repaint_after(d);
        }
        let may_give = on && pause.is_none() && !there.iter().any(|v| v.waiting);
        let label = if with_session { tn!(n, "Add {n} minute", "Add {n} minutes") } else { tn!(n, "Start with {n} minute", "Start with {n} minutes") };
        if theme::colored(ui, may_give, theme::GREEN, RichText::new(label).bold().size(17.0), wide).clicked() {
            if with_session {
                self.give(&ctx, &there, &Command::AddTime { secs });
            } else {
                self.begin(&ctx, &there, secs, false);
            }
        }
        explain(ui, if with_session { t!("The same visitor goes on: the game and everything saved are kept.") } else { t!("Unlocks the station for a new visitor.") });

        if with_session {
            ui.add_space(8.0);
            if theme::colored(ui, true, theme::RED, RichText::new(tn!(n, "New session: {n} minute…", "New session: {n} minutes…")).bold().size(17.0), wide).clicked() {
                self.dialog = Some(Dialog::New { views: there.clone(), minutes: n });
            }
            explain(ui, t!("For the next visitor: closes the games and destroys everything the last visitor saved."));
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
            if with_session && ui.button(tn!(n, "Set the time left to {n} minute", "Set the time left to {n} minutes")).clicked() {
                let v: Vec<_> = there.iter().filter(|v| !session(v).is_empty()).cloned().collect();
                self.give(&ctx, &v, &Command::SetTime { secs });
            }
        });
        ui.add_space(10.0);

        ui.label(RichText::new(t!("Message")).bold());
        ui.add(egui::TextEdit::multiline(&mut self.message).desired_rows(2).desired_width(f32::INFINITY).char_limit(LONGEST_MESSAGE).hint_text(t!("Shown on the station's screen")));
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
        egui::Button::new(RichText::new(m.to_string()).size(16.0)).selected(on).corner_radius(8.0).min_size(egui::vec2(52.0, 32.0))
    }
}
