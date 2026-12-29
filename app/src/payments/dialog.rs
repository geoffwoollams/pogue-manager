//! The part of "Credit and codes" for payment systems and websites.
use crate::theme::Roomy;
use super::*;
use crate::dialogs::{answers, para};
use crate::fonts::Weight;
use crate::{log, theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::events::FORMER;

#[derive(Default)]
pub struct Open {
    /// The system that is being added or changed.
    at: Option<Page>,
    said: Option<String>,
    /// The system whose key was made just now, by its name and id, and the key: seen here once.
    key: Option<(String, String, String)>,
    removing: bool,
    /// Where it can be reached, as it is being typed: the port, and the files of an own certificate.
    place: Option<(u16, String, String)>,
}
struct Page {
    s: System,
    /// The addresses as they are being typed.
    from: String,
}

/// The addresses in a text, or the first that isn't one.
pub(super) fn addresses(text: &str) -> Result<Vec<String>, String> {
    let all: Vec<String> = text.split([',', ';', ' ', '\n']).map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect();
    match all.iter().find(|a| network(a).is_none()) {
        Some(a) => Err(a.clone()),
        None => Ok(all),
    }
}

fn small(ui: &mut Ui, text: impl Into<String>) {
    let text = RichText::new(text).color(theme::dim(ui)).size(theme::NOTE);
    para(ui, text);
}
fn amount(ui: &mut Ui, label: &str, secs: &mut u64) {
    let l = ui.label(label);
    let mut hours = *secs / HOUR;
    if ui.add(egui::DragValue::new(&mut hours).range(1..=100_000)).labelled_by(l.id).changed() {
        *secs = hours * HOUR;
    }
    ui.end_row();
}
fn count(ui: &mut Ui, label: &str, n: &mut u32) {
    let l = ui.label(label);
    ui.add(egui::DragValue::new(n).range(1..=100_000)).labelled_by(l.id);
    ui.end_row();
}

impl App {
    pub(crate) fn payments_page(&mut self, ui: &mut Ui, open: &mut Open) {
        let p = self.payments.clone();
        if let Some((name, id, key)) = &open.key {
            ui.label(RichText::new(name).bold());
            para(ui, t!("This is its key. It is shown now and never again: copy it to the system, and nowhere else. Whoever has it can do what you allow this system."));
            let mut done = false;
            for (label, text) in [(t!("Name to log in with"), id), (t!("Key"), key)] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    if ui.button(t!("Copy")).clicked() {
                        ui.ctx().copy_text(text.clone());
                    }
                });
                // all of it can be read, as where it has to be typed in by hand
                para(ui, RichText::new(text).monospace().size(theme::SMALL));
                ui.add_space(4.0);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| done = ui.button(t!("I have copied it")).clicked());
            if done {
                open.key = None;
            }
            return;
        }
        if open.at.is_some() {
            return self.payment_system(ui, open);
        }
        let mut on = p.on();
        if theme::check(ui, &mut on, t!("Payment systems and websites can add credit")).changed() {
            open.said = p.turn(on).err().map(|error| t!("It couldn't be saved: {error}", error));
        }
        small(ui, t!("A till or a website, for example, that takes a payment and puts the time on the customer's account here. Each system gets a key of its own, and can do only what you allow it. None of them can take credit away, or see a PIN."));
        if let Some(error) = lock(&p.error).clone() {
            para(ui, RichText::new(t!("Payment systems can't reach this computer: {error}", error)).color(theme::red(ui)));
        }
        if let Some(s) = &open.said {
            para(ui, RichText::new(s).color(theme::red(ui)));
        }
        if !on {
            return;
        }
        ui.add_space(6.0);
        for s in p.systems() {
            ui.horizontal(|ui| {
                if ui.button(&s.name).clicked() {
                    (open.at, open.said) = (Some(Page { from: s.from.join(", "), s: s.clone() }), None);
                }
                ui.label(RichText::new(if s.used > 0 { t!("last used {time}", time = log::time(s.used)) } else { t!("Not used yet").into() }).color(theme::dim(ui)));
            });
        }
        ui.horizontal(|ui| {
            if ui.button(t!("Add a system…")).clicked() {
                (open.at, open.said) = (Some(Page { s: System::default(), from: String::new() }), None);
            }
        });
        ui.add_space(8.0);
        egui::CollapsingHeader::new(t!("Address and certificate")).show(ui, |ui| {
            let now = { let k = lock(&p.kept); (k.port, k.certificate.clone(), k.key.clone()) };
            let mut place = open.place.take().unwrap_or(now.clone());
            for a in self.web.addresses_at(p.port()) {
                ui.label(a);
            }
            small(ui, t!("Always encrypted. With its own certificate this computer can be reached from your network. For a website on the internet, give it a certificate for its name there, and let your router pass the port on. Systems that always come from the same address should be allowed from there only."));
            egui::Grid::new("place").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                let l = ui.label(t!("Port"));
                ui.add(egui::DragValue::new(&mut place.0).range(1024..=65535)).labelled_by(l.id);
                ui.end_row();
                for (label, text) in [(t!("Certificate (a .pem file)"), &mut place.1), (t!("Its key (a .pem file)"), &mut place.2)] {
                    let l = ui.label(label);
                    ui.add(egui::TextEdit::singleline(text).hint_text(t!("This computer's own")).desired_width(260.0).roomy()).labelled_by(l.id);
                    ui.end_row();
                }
            });
            ui.horizontal(|ui| {
                if now.1.is_empty() && ui.button(t!("Copy the certificate")).on_hover_text(t!("For the systems to know this computer by. It isn't secret.")).clicked() {
                    match self.web.authority() {
                        Ok(c) => ui.ctx().copy_text(c.pem()),
                        Err(error) => open.said = Some(t!("It didn't work: {error}", error)),
                    }
                }
                if ui.add_enabled(place != now, egui::Button::new(t!("Save"))).clicked() {
                    open.said = p.set(place.0, &place.1, &place.2).err().map(|error| t!("It couldn't be saved: {error}", error));
                }
            });
            open.place = (place != now).then_some(place);
        });
        egui::CollapsingHeader::new(t!("Requests")).show(ui, |ui| {
            let all = p.noted(100);
            if all.is_empty() {
                small(ui, t!("Nothing yet"));
            }
            for (when, from, system, what, said) in all {
                let what = what.replace(FORMER, t!("A former customer"));
                let text = format!("{}  {from}  {system}  {what}: {said}", log::time(when));
                ui.add(egui::Label::new(RichText::new(text).size(theme::SMALL).color(if said == "ok" { theme::dim(ui) } else { theme::warn(ui) })).truncate());
            }
        });
    }

    fn payment_system(&mut self, ui: &mut Ui, open: &mut Open) {
        let p = self.payments.clone();
        let Some(mut at) = open.at.take() else { return };
        let new = at.s.id.is_empty();
        let mut stay = !ui.button(t!("All systems")).clicked();
        ui.horizontal(|ui| {
            let l = ui.label(t!("Name"));
            ui.add_enabled(new, egui::TextEdit::singleline(&mut at.s.name).char_limit(40).desired_width(240.0).roomy()).labelled_by(l.id);
        });
        ui.add_space(4.0);
        ui.label(RichText::new(t!("It can")).bold());
        theme::check(ui, &mut at.s.add, t!("Add credit"));
        theme::check(ui, &mut at.s.passes, t!("Add passes"));
        theme::check(ui, &mut at.s.read, t!("See how much credit an account has"));
        theme::check(ui, &mut at.s.create, t!("Create accounts"));
        ui.add_space(6.0);
        ui.label(RichText::new(t!("At most")).bold());
        egui::Grid::new("most").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            amount(ui, t!("Hours of credit in one payment"), &mut at.s.most_once);
            amount(ui, t!("Hours of credit in a day"), &mut at.s.most_a_day);
            count(ui, t!("Payments in a day"), &mut at.s.most_payments);
            let l = ui.label(t!("Days of the longest pass"));
            let mut days = (at.s.longest_pass / (24 * HOUR)).max(1);
            if ui.add(egui::DragValue::new(&mut days).range(1..=3660)).labelled_by(l.id).changed() {
                at.s.longest_pass = days * 24 * HOUR;
            }
            ui.end_row();
            count(ui, t!("Passes in a day"), &mut at.s.most_passes);
            count(ui, t!("New accounts in a day"), &mut at.s.most_new);
            count(ui, t!("Requests in a minute"), &mut at.s.most_a_minute);
        });
        ui.add_space(6.0);
        let l = ui.label(RichText::new(t!("Only from these addresses")).bold());
        ui.add(egui::TextEdit::singleline(&mut at.from).hint_text("203.0.113.7, 198.51.100.0/24").desired_width(f32::INFINITY).roomy()).labelled_by(l.id);
        small(ui, t!("Leave it empty for any address."));
        if let Some(s) = &open.said {
            para(ui, RichText::new(s).color(theme::red(ui)));
        }
        ui.add_space(8.0);
        if open.removing {
            para(ui, t!("Take {name} out? Its key is of no use from then on. What it added stays.", name = at.s.name));
            match answers(ui, t!("Remove")) {
                Some(true) => {
                    open.removing = false;
                    match p.remove(&at.s.id) {
                        Ok(()) => stay = false,
                        Err(error) => open.said = Some(t!("It couldn't be saved: {error}", error)),
                    }
                }
                Some(false) => open.removing = false,
                None => {}
            }
        } else {
            ui.horizontal(|ui| {
                if ui.button(if new { t!("Add it and show its key") } else { t!("Save") }).clicked() {
                    match addresses(&at.from) {
                        Err(address) => open.said = Some(t!("{address} isn't an address.", address)),
                        Ok(from) => {
                            at.s.from = from;
                            let r = if new {
                                p.add(at.s.clone()).map(|key| {
                                    if let Some(s) = p.systems().pop() {
                                        open.key = Some((s.name, s.id, key));
                                    }
                                })
                            } else {
                                p.alter(&at.s)
                            };
                            match r {
                                Ok(()) => stay = false,
                                Err(e) => open.said = Some(e),
                            }
                        }
                    }
                }
                if !new && ui.button(t!("Take it out…")).clicked() {
                    open.removing = true;
                }
            });
        }
        if stay {
            open.at = Some(at);
        } else {
            (open.said, open.removing) = (None, false);
        }
    }
}
