//! The window that turns the page for phones on, and adds phones.
use crate::theme::{Listed, Roomy};
use super::{Phone, INVITED, PORT, SHORTEST};
use crate::dialogs::{para, After};
use crate::fonts::Weight;
use crate::{hex, log, theme, App};
use eframe::egui::{self, Color32, RichText, Ui};
use pogue_arcade_protocol::message::{Change, Value};
use pogue_arcade_protocol::owner::{Link, LINK};
use qrcodegen::{QrCode, QrCodeEcc};
use std::time::{Duration, Instant};

/// The links on the stations' screens are looked at again.
const LINKS: Duration = Duration::from_secs(10);

pub struct Open {
    port: Option<u16>,
    first: String,
    second: String,
    /// Which address, and the end of the link for a new phone.
    at: usize,
    link: Option<(String, Instant)>,
    /// The code leads to the certificate instead.
    trust: bool,
    said: Option<String>,
}
impl Default for Open {
    fn default() -> Open {
        Open { port: None, first: String::new(), second: String::new(), at: 0, link: None, trust: false, said: None }
    }
}

/// A square code that phones read.
fn code(ui: &mut Ui, text: &str) {
    let Ok(q) = QrCode::encode_text(text, QrCodeEcc::Medium) else { return };
    let n = q.size();
    // whole points, so that the squares are all alike
    let one = (230.0 / (n + 8) as f32).floor().max(2.0);
    let side = one * (n + 8) as f32;
    let (rect, r) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, text));
    let p = ui.painter();
    crate::mirror::unturned(p, rect, || {
        p.rect_filled(rect, 6.0, Color32::WHITE);
        for (x, y) in (0..n).flat_map(|y| (0..n).map(move |x| (x, y))).filter(|(x, y)| q.get_module(*x, *y)) {
            let at = rect.min + egui::vec2((x + 4) as f32, (y + 4) as f32) * one;
            p.rect_filled(egui::Rect::from_min_size(at, egui::vec2(one, one)), 0.0, Color32::BLACK);
        }
    });
}

impl App {
    /// Gives each station the link that its locked screen shows, and takes it back when the page is off.
    pub(crate) fn go_on_with_links(&mut self) {
        if self.links.is_some_and(|t| t.elapsed() < LINKS) {
            return;
        }
        self.links = Some(Instant::now());
        // it isn't known yet what this computer's addresses are
        if self.web.on() && !self.web.is_running() && self.web.error.lock().is_ok_and(|e| e.is_none()) {
            return;
        }
        for v in self.stations.iter().filter(|v| v.link == Link::Connected) {
            let Some(Value::Text(now)) = v.settings.iter().flat_map(|s| s.iter()).find(|s| s.name == LINK).map(|s| &s.value) else { continue };
            let key = hex(&v.key);
            let link = self.web.link(&key, v.addr);
            // two desks don't change it back and forth: another one's is replaced once
            let ours = now.is_empty() || self.web.is_link(&key, now);
            if *now == link || !ours && (link.is_empty() || !self.took_over.insert(v.key)) {
                continue;
            }
            self.console.change(&v.key, Change::Set { values: vec![(LINK.into(), Value::Text(link))] });
        }
    }

    pub(crate) fn phones_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        ui.label(RichText::new(t!("Phones")).title().size(theme::HEADING));
        let dim = |ui: &Ui| theme::dim(ui);
        let small = |ui: &mut Ui, t: &str| para(ui, RichText::new(t).size(theme::NOTE).color(dim(ui)));
        let height = (ui.ctx().screen_rect().height() - 150.0).max(260.0);
        let web = self.web.clone();
        let on = web.on();
        egui::ScrollArea::vertical().id_salt("phones").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            if !on {
                para(ui, t!("Phones and other computers on your network can then open a page that does what this app does. Each phone has to be added here, and needs a password. Visitors who come upon the page can't do anything with it."));
                ui.add_space(6.0);
            } else if let Some(error) = web.error.lock().ok().and_then(|e| e.clone()) {
                para(ui, RichText::new(t!("The page can't be opened: {error}", error)).color(theme::warn(ui)));
            } else {
                self.add_phone(ui, open);
            }

            if let Some(error) = web.unsaved() {
                para(ui, RichText::new(t!("It couldn't be saved: {error}", error)).color(theme::red(ui)));
            }
            let has = web.has_password();
            ui.add_space(8.0);
            if on {
                let phones = web.phones();
                ui.label(RichText::new(t!("Phones that were added")).bold());
                if phones.is_empty() {
                    ui.label(RichText::new(t!("None yet")).color(dim(ui)));
                }
                for p in &phones {
                    ui.horizontal(|ui| {
                        crate::station::cell(ui, 200.0, RichText::new(name(p)));
                        crate::station::cell(ui, 200.0, RichText::new(t!("last used {time}", time = log::time(p.used))).color(dim(ui)));
                        if ui.small_button(t!("Sign out")).clicked() {
                            let _ = web.sign_out(Some(p));
                        }
                    });
                }
                if phones.len() > 1 && ui.button(t!("Sign all of them out")).clicked() {
                    let _ = web.sign_out(None);
                }
                ui.add_space(8.0);
            }
            ui.label(RichText::new(t!("Password for phones")).bold());
            if has {
                small(ui, t!("Another one signs all phones out."));
            }
            egui::Grid::new("password").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                for (label, text) in [(if has { t!("New password") } else { t!("Password") }, &mut open.first), (t!("Again"), &mut open.second)] {
                    let l = ui.label(label);
                    ui.add(egui::TextEdit::singleline(text).password(true).desired_width(220.0).char_limit(100).roomy()).labelled_by(l.id);
                    ui.end_row();
                }
                if !on {
                    let l = ui.label(t!("Port"));
                    let mut port = open.port.unwrap_or_else(|| web.port());
                    ui.add(egui::DragValue::new(&mut port).range(1024..=65535).update_while_editing(true)).labelled_by(l.id);
                    open.port = Some(port);
                    ui.end_row();
                }
            });
            let typed = !open.first.is_empty() || !open.second.is_empty();
            let set = |open: &mut Open| {
                open.said = if open.first.chars().count() < SHORTEST {
                    Some(tn!(SHORTEST, "At least {n} character, please.", "At least {n} characters, please."))
                } else if open.first != open.second {
                    Some(t!("The two aren't the same.").into())
                } else {
                    web.set_password(&open.first).err().map(|error| t!("It didn't work: {error}", error))
                };
                if open.said.is_none() {
                    (open.first, open.second, open.link) = (String::new(), String::new(), None);
                }
                open.said.is_none()
            };
            ui.horizontal(|ui| {
                if on {
                    if ui.add_enabled(typed, egui::Button::new(t!("Change the password"))).clicked() && set(open) {
                        open.said = Some(t!("The password is set.").into());
                    }
                    if ui.button(t!("Turn the page off")).clicked() {
                        web.turn(false, web.port());
                        (open.link, self.links) = (None, None);
                    }
                } else if theme::colored(ui, has || typed, theme::PLAY, RichText::new(t!("Turn it on")).bold(), egui::vec2(140.0, theme::HIGH)).clicked() && (!typed && has || set(open)) {
                    web.turn(true, open.port.unwrap_or(PORT));
                }
            });
            if let Some(s) = &open.said {
                para(ui, s.as_str());
            }
        });
        ui.add_space(8.0);
        let mut out = After::Stay;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.button(t!("Close")).clicked() {
                out = After::Close;
            }
        });
        out
    }

    fn add_phone(&mut self, ui: &mut Ui, open: &mut Open) {
        let all = self.web.addresses();
        let Some(at) = all.get(open.at).or(all.first()).cloned() else {
            crate::shade::turning(ui);
            return;
        };
        ui.horizontal(|ui| {
            for (trust, name) in [(false, t!("Add a phone")), (true, t!("Without the warning"))] {
                if ui.add(theme::choice(name, open.trust == trust)).clicked() {
                    open.trust = trust;
                }
            }
        });
        if all.len() > 1 {
            ui.horizontal(|ui| {
                ui.label(t!("Address"));
                egui::ComboBox::from_id_salt("at").selected_text(&at).width(300.0).list(ui, |ui| {
                    for (n, a) in all.iter().enumerate() {
                        ui.selectable_value(&mut open.at, n, a);
                    }
                });
            });
        }
        if open.trust {
            para(ui, t!("The phone's browser warns because it doesn't know this page's certificate. Scan this code, go on in spite of the warning, and install the certificate that comes. Compare its SHA-256 fingerprint with the one below. From then on there is no warning, and if there is one again, somebody may be listening: don't type the password."));
            code(ui, &format!("{at}/pogue-manager.crt"));
            if let Some(f) = self.web.fingerprint() {
                ui.add(egui::Label::new(RichText::new(f).monospace().size(theme::SMALL)).wrap());
            }
            para(ui, RichText::new(t!("The certificate is good only for this computer's name and for addresses in local networks, for no page on the internet.")).size(theme::NOTE).color(theme::dim(ui)));
            return;
        }
        let left = open.link.as_ref().map(|l| INVITED.saturating_sub(l.1.elapsed())).filter(|d| !d.is_zero());
        match (&open.link, left) {
            (Some((link, _)), Some(left)) if self.web.is_invited(link) => {
                para(ui, t!("Scan this with the phone's camera, and type the password there. The code is good for one phone."));
                code(ui, &format!("{at}/#{link}"));
                ui.label(RichText::new(t!("Good for {time}", time = crate::clock(left.as_secs()))).color(theme::dim(ui)));
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            }
            (link, _) => {
                if link.is_some() {
                    ui.label(t!("It was used, or its time is over."));
                }
                if theme::colored(ui, true, theme::FOCUS, RichText::new(t!("Show a code for a phone")).bold(), egui::vec2(200.0, theme::HIGH)).clicked() {
                    open.link = Some((self.web.invite(), Instant::now()));
                }
            }
        }
        ui.label(RichText::new(&at).color(theme::dim(ui)));
    }
}

fn name(p: &Phone) -> &str {
    if p.name.is_empty() { t!("A phone") } else { &p.name }
}
