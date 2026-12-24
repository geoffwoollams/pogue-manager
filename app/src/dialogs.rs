//! The windows over the stations: adding one, the questions before something is destroyed, the sessions, the settings, and the
//! code that opens the app.
use crate::fonts::Weight;
use crate::{fonts, i18n, log, theme, App};
use eframe::egui::{self, Align2, Key, RichText, Ui};
use pogue_arcade_protocol::code::Wrong;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::Command;
use pogue_arcade_protocol::owner::{PairFailed, View};
use std::sync::mpsc::{Receiver, TryRecvError};

pub enum Dialog {
    Pair { address: String, code: String, going: Option<Receiver<Result<String, PairFailed>>>, said: Option<String> },
    /// `views` as they were when it was asked: the answer is meant for those sessions.
    New { views: Vec<View>, minutes: u64 },
    End { views: Vec<View> },
    Remove { key: Public, name: String },
    Log { sure: bool },
    Settings { first: String, second: String, said: Option<String> },
}

impl Dialog {
    pub fn pair() -> Dialog {
        Dialog::Pair { address: String::new(), code: String::new(), going: None, said: None }
    }
    pub fn settings() -> Dialog {
        Dialog::Settings { first: String::new(), second: String::new(), said: None }
    }
}

/// The app is closed with a code.
#[derive(Default)]
pub struct Opening {
    code: String,
    going: Option<Receiver<Result<(), Wrong>>>,
    wrong: bool,
}

enum After {
    Stay,
    Close,
}

fn para(ui: &mut Ui, text: impl Into<egui::WidgetText>) {
    ui.add(egui::Label::new(text).wrap());
}

fn names(views: &[View]) -> String {
    views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// The two answers to a question before something is destroyed. The harmless one has the keyboard.
fn answers(ui: &mut Ui, yes: &str) -> Option<bool> {
    let mut out = None;
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if theme::colored(ui, true, theme::RED, RichText::new(yes).bold(), egui::vec2(120.0, 34.0)).clicked() {
            out = Some(true);
        }
        let no = ui.add(egui::Button::new(t!("Cancel")).min_size(egui::vec2(100.0, 34.0)));
        if ui.memory(|m| m.focused()).is_none() {
            no.request_focus();
        }
        if no.clicked() {
            out = Some(false);
        }
    });
    out
}

impl App {
    pub(crate) fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else { return };
        let width = match &d {
            Dialog::Log { .. } => 640.0,
            Dialog::Settings { .. } | Dialog::Pair { .. } => 480.0,
            _ => 440.0,
        };
        let m = egui::Modal::new(egui::Id::new("dialog")).frame(egui::Frame::popup(&ctx.style()).inner_margin(egui::Margin::same(20))).show(ctx, |ui| {
            ui.set_width(width);
            match &mut d {
                Dialog::Pair { address, code, going, said } => self.pair_dialog(ui, address, code, going, said),
                Dialog::New { views, minutes } => {
                    ui.label(RichText::new(t!("Begin a new session?")).title().size(21.0));
                    para(ui, RichText::new(names(views)).bold());
                    para(ui, tn!(views.len(), "The games there are closed and everything its last visitor saved is destroyed. This can't be undone.",
                                 "The games there are closed and everything their last visitors saved is destroyed. This can't be undone."));
                    para(ui, tn!(*minutes, "The next visitor starts afresh with {n} minute.", "The next visitor starts afresh with {n} minutes."));
                    match answers(ui, t!("Destroy and begin")) {
                        Some(true) => {
                            self.give(ctx, views, &Command::NewSession { secs: *minutes * 60 });
                            After::Close
                        }
                        Some(false) => After::Close,
                        None => After::Stay,
                    }
                }
                Dialog::End { views } => {
                    ui.label(RichText::new(t!("End the session?")).title().size(21.0));
                    para(ui, RichText::new(names(views)).bold());
                    para(ui, tn!(views.len(), "The games there are closed and everything its last visitor saved is destroyed. This can't be undone.",
                                 "The games there are closed and everything their last visitors saved is destroyed. This can't be undone."));
                    match answers(ui, t!("Destroy and end")) {
                        Some(true) => {
                            self.give(ctx, views, &Command::EndSession);
                            After::Close
                        }
                        Some(false) => After::Close,
                        None => After::Stay,
                    }
                }
                Dialog::Remove { key, name } => {
                    ui.label(RichText::new(t!("Take {name} off the list?", name)).title().size(21.0));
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
                Dialog::Log { sure } => self.log_dialog(ui, sure),
                Dialog::Settings { first, second, said } => self.settings_dialog(ui, first, second, said),
            }
        });
        // while a station is being added its answer is waited for
        let busy = matches!(&d, Dialog::Pair { going: Some(_), .. });
        if matches!(m.inner, After::Stay) && (busy || !m.should_close()) {
            self.dialog = Some(d);
        }
    }

    fn pair_dialog(&mut self, ui: &mut Ui, address: &mut String, code: &mut String, going: &mut Option<Receiver<Result<String, PairFailed>>>, said: &mut Option<String>) -> After {
        ui.label(RichText::new(t!("Add a station")).title().size(21.0));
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
                    *said = Some(match e {
                        PairFailed::NotThere => t!("Nothing answers at this address. Is the station on, with arcade mode turned on?").into(),
                        PairFailed::NotPairing => t!("The station doesn't take this code any more. Let it show a new one.").into(),
                        PairFailed::WrongCode => t!("That isn't the code this station shows. Check that it is the right station: after three wrong codes it needs a new one.").into(),
                        PairFailed::Other(error) => t!("It didn't work: {error}", error),
                    });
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
                    ui.spinner();
                    ui.label(t!("Looking for stations on the network…"));
                });
            } else {
                ui.label(RichText::new(t!("Found on the network")).bold());
                egui::ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                    for f in found {
                        let Some(a) = f.addrs.first() else { continue };
                        let a = if a.port() == pogue_arcade_protocol::PORT && a.is_ipv4() { a.ip().to_string() } else { a.to_string() };
                        let text = format!("{}   {a}", f.name);
                        if ui.add(egui::Button::new(text).selected(*address == a).corner_radius(8.0).min_size(egui::vec2(ui.available_width(), 32.0))).clicked() {
                            *address = a;
                            ui.memory_mut(|m| m.request_focus(egui::Id::new("pair code")));
                        }
                    }
                });
            }
            ui.add_space(6.0);
            egui::Grid::new("pair").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                let l = ui.label(t!("Address"));
                ui.add(egui::TextEdit::singleline(address).desired_width(280.0).char_limit(200)).labelled_by(l.id);
                ui.end_row();
                let l = ui.label(t!("Code"));
                ui.add(egui::TextEdit::singleline(code).id(egui::Id::new("pair code")).desired_width(150.0).char_limit(12).font(egui::TextStyle::Heading)).labelled_by(l.id);
                ui.end_row();
            });
        });
        if let Some(s) = said {
            ui.colored_label(theme::red(ui), s.as_str());
        }
        ui.add_space(8.0);
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            let ready = !busy && !address.trim().is_empty() && code.chars().filter(|c| c.is_ascii_digit()).count() == pogue_arcade_protocol::CODE_DIGITS;
            let go = theme::colored(ui, ready, theme::GREEN, RichText::new(t!("Add")).bold(), egui::vec2(120.0, 34.0)).clicked();
            if ready && (go || ui.input(|i| i.key_pressed(Key::Enter))) {
                *said = None;
                *going = Some(self.console.pair_later(address.clone(), code.clone()));
            }
            if ui.add_enabled(!busy, egui::Button::new(t!("Cancel")).min_size(egui::vec2(100.0, 34.0))).clicked() {
                out = After::Close;
            }
            if busy {
                ui.spinner();
            }
        });
        out
    }

    fn log_dialog(&mut self, ui: &mut Ui, sure: &mut bool) -> After {
        ui.label(RichText::new(t!("Sessions")).title().size(21.0));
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
                            ui.add(egui::Label::new(c).truncate());
                        });
                    }
                });
            };
            row(ui, [t!("Station"), t!("Start"), t!("Minutes given"), t!("End")].map(|t| RichText::new(t).bold()));
            egui::ScrollArea::vertical().max_height((ui.ctx().screen_rect().height() - 300.0).max(120.0)).auto_shrink([false, true]).show_rows(ui, 20.0, n, |ui, range| {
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
                    let r = rfd::FileDialog::new().set_file_name("sessions.csv").add_filter("CSV", &["csv"]).save_file().map(|p| std::fs::write(&p, csv).map(|_| p).map_err(|e| e.to_string()));
                    ctx.request_repaint();
                    r
                }));
            }
            if *sure {
                ui.label(t!("Empty the list?"));
                if theme::colored(ui, true, theme::RED, RichText::new(t!("Empty it")), egui::Vec2::ZERO).clicked() {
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

    fn settings_dialog(&mut self, ui: &mut Ui, first: &mut String, second: &mut String, said: &mut Option<String>) -> After {
        ui.label(RichText::new(t!("Settings")).title().size(21.0));
        ui.add_space(4.0);
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.label(t!("Language"));
            let mut new = self.settings.language.clone();
            let system = t!("The system's");
            let shown = new.as_ref().and_then(|c| i18n::LANGUAGES.iter().find(|l| l.code == c)).map(|l| l.name).unwrap_or(system);
            egui::ComboBox::from_id_salt("language").selected_text(shown).width(220.0).height(420.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut new, None, system);
                for l in i18n::LANGUAGES {
                    // a name that can't be drawn in its own characters is given in English
                    let name = if l.cjk && i18n::current().code != l.code { l.english } else { l.name };
                    ui.selectable_value(&mut new, Some(l.code.to_string()), name);
                }
            });
            if new != self.settings.language {
                self.settings.language = new;
                i18n::set(self.settings.language.as_deref());
                self.no_font = !fonts::setup(&ctx);
                self.save_settings(&ctx);
            }
        });
        if self.no_font {
            ui.colored_label(theme::warn(ui), t!("This computer has no font for {language}. Install Noto Sans CJK and choose it again.", language = i18n::current().english));
        }
        if theme::check(ui, &mut self.settings.sound, t!("A sound when a station's time is up")).changed() {
            self.save_settings(&ctx);
            if self.settings.sound {
                crate::sound::play(&self.dir);
            }
        }
        ui.add_space(8.0);
        ui.label(RichText::new(t!("A code to open this app")).bold());
        let set = self.code.is_set();
        para(ui, RichText::new(if set { t!("It is asked for each time the app starts, and after you lock it.") } else { t!("Without one, anyone at this computer can give time.") }).color(theme::dim(ui)));
        egui::Grid::new("code").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            for (label, text) in [(if set { t!("New code") } else { t!("Code") }, &mut *first), (t!("Again"), &mut *second)] {
                let l = ui.label(label);
                ui.add(egui::TextEdit::singleline(text).password(true).desired_width(200.0).char_limit(100)).labelled_by(l.id);
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(!first.is_empty(), egui::Button::new(if set { t!("Change the code") } else { t!("Set the code") })).clicked() {
                *said = Some(if first.chars().count() < 4 {
                    t!("At least four characters, please.").into()
                } else if first != second {
                    t!("The two aren't the same.").into()
                } else {
                    match self.code.set(first) {
                        Ok(()) => {
                            first.clear();
                            second.clear();
                            t!("The code is set.").into()
                        }
                        Err(error) => t!("It didn't work: {error}", error),
                    }
                });
            }
            if set && ui.button(t!("Open without a code")).clicked() {
                *said = self.code.remove().err().map(|error| t!("It didn't work: {error}", error));
            }
        });
        if let Some(s) = said {
            ui.label(s.as_str());
        }
        ui.add_space(8.0);
        ui.separator();
        // the notices the licence asks for
        ui.label(RichText::new(concat!("pogue-arcade ", env!("CARGO_PKG_VERSION"))).color(theme::dim(ui))); // not translated: a name
        para(ui, RichText::new(t!("Free software under the GNU GPL, version 3 or later, without any warranty.")).size(12.5).color(theme::dim(ui)));
        para(ui, RichText::new("Based on pogue-arcade by Geoff Woollams, https://github.com/geoffwoollams/pogue-arcade").size(12.5).color(theme::dim(ui))); // not translated: the notice as it is
        ui.add_space(6.0);
        if ui.button(t!("Close")).clicked() { After::Close } else { After::Stay }
    }

    pub(crate) fn show_closed(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| theme::backdrop(ui, ui.max_rect()));
        let mut open = false;
        let Some(o) = &mut self.closed else { return };
        if let Some(rx) = &o.going {
            match rx.try_recv() {
                Ok(Ok(())) => open = true,
                Ok(Err(e)) => {
                    if let Wrong::File(e) = &e {
                        eprintln!("pogue-arcade: the code: {e}");
                    }
                    o.wrong = true;
                    o.going = None;
                }
                Err(TryRecvError::Disconnected) => o.going = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        egui::Window::new("closed").title_bar(false).frame(egui::Frame::window(&ctx.style()).inner_margin(egui::Margin::same(20))).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(80.0, 80.0)));
                ui.label(RichText::new("Pogue Arcade").title().size(23.0)); // not translated: its name
                ui.add_space(6.0);
                let wait = self.code.wait();
                let l = ui.label(t!("Type the code to open it"));
                let ready = o.going.is_none() && wait == 0;
                let e = ui.add_enabled(ready, egui::TextEdit::singleline(&mut o.code).password(true).desired_width(200.0).char_limit(100)).labelled_by(l.id);
                let enter = e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ready && !enter && ui.memory(|m| m.focused()).is_none() {
                    e.request_focus();
                }
                ui.add_space(4.0);
                let go = theme::colored(ui, ready && !o.code.is_empty(), theme::GREEN, RichText::new(t!("Open")).bold(), egui::vec2(200.0, 36.0)).clicked();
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
