//! Reports on games that crashed or didn't start at a station: to read here, and to send to Pogue's developer or not.
use crate::dialogs::{para, After};
use crate::fonts::Weight;
use crate::{log, theme, App};
use eframe::egui::{self, RichText, Ui};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

/// Where a report goes, as Pogue's own do. Never an address that a station names.
const DEVELOPER: &str = "geoffwoollams.com/pogue_crash_report.php";

/// The report that is on its way: its id, the game, and what came of it.
pub type Sending = (String, String, Receiver<Result<(), String>>);

/// What the window shows.
#[derive(Default)]
pub struct Open {
    id: Option<String>,
    lines: Vec<String>,
    /// Asked whether to delete all.
    sure: bool,
}

/// Sends a report as it is. `instead`: a folder or an address in place of the internet, as for updates.
fn send(instead: Option<&str>, report: &[u8]) -> Result<(), String> {
    let to = instead.map(|i| format!("{i}/{DEVELOPER}"));
    if let Some(file) = to.as_ref().filter(|p| p.starts_with('/')).map(std::path::Path::new) {
        std::fs::create_dir_all(file.parent().unwrap_or(file)).map_err(|e| e.to_string())?;
        return std::fs::write(file, report).map_err(|e| e.to_string());
    }
    // (an answer that leads elsewhere isn't followed)
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout(Duration::from_secs(120)).redirects(0)
        .user_agent("pogue-manager").https_only(to.is_none()).try_proxy_from_env(true).build();
    match agent.post(&to.unwrap_or_else(|| format!("https://{DEVELOPER}"))).set("Content-Type", "application/json").send_bytes(report) {
        Ok(r) if (200..300).contains(&r.status()) => Ok(()),
        Ok(r) => Err(format!("HTTP {}", r.status())),
        Err(ureq::Error::Status(n, _)) => Err(format!("HTTP {n}")), // not translated: a number
        Err(ureq::Error::Transport(t)) => {
            eprintln!("pogue-manager: {t}");
            Err(t.kind().to_string())
        }
    }
}

/// A report as text: what Pogue wrote about the crash, then all the rest that is sent. Whatever is in it is only shown.
fn lines(report: &[u8]) -> Vec<String> {
    let Ok(serde_json::Value::Object(mut all)) = serde_json::from_slice(report) else { return vec![] };
    if let Some(serde_json::Value::String(log)) = all.get_mut("log_gz") {
        *log = format!("({} bytes)", log.len()); // not translated: in the middle of data
    }
    let mut text = match all.remove("report") {
        Some(serde_json::Value::String(s)) => s + "\n\n",
        Some(other) => format!("{other:#}\n\n"),
        None => String::new(),
    };
    text += &format!("{:#}", serde_json::Value::Object(all));
    text.lines().map(|l| {
        let indent = l.chars().take_while(|c| matches!(c, ' ' | '\t')).count().min(40);
        " ".repeat(indent) + &pogue_arcade_protocol::clean(l, 1000)
    }).collect()
}

impl App {
    /// Shown while there are any.
    pub(crate) fn reports_button(&mut self, ui: &mut Ui) {
        let n = self.reports.len();
        if n > 0 && ui.button(tn!(n, "{n} crash report", "{n} crash reports")).on_hover_text(t!("Games that crashed or didn't start at a station")).clicked() {
            self.dialog = Some(crate::dialogs::Dialog::Reports(Open::default()));
        }
    }

    /// Hears what became of the report that is being sent.
    pub(crate) fn hear_sending(&mut self, ctx: &egui::Context) {
        let Some((id, title, rx)) = &self.sending else { return };
        let r = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(String::new()),
            Ok(r) => r,
        };
        let (id, title) = (id.clone(), title.clone());
        self.sending = None;
        match r {
            Ok(()) => {
                self.console.drop_report(&id);
                self.notice(ctx, false, t!("The report on {title} was sent, and deleted here.", title));
            }
            Err(error) => self.notice(ctx, true, t!("The report on {title} couldn't be sent: {error}", title, error)),
        }
    }

    pub(crate) fn reports_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        ui.label(RichText::new(t!("Crash reports")).title().size(21.0));
        para(ui, t!("From games that crashed or didn't start at a station. None goes to Pogue's developer unless you send it."));
        ui.add_space(4.0);
        let room = (ui.ctx().screen_rect().height() - 330.0).max(160.0);
        let w = [120.0, 130.0, 210.0, 130.0];
        let cells = |ui: &mut Ui, cells: [RichText; 4]| {
            for (c, w) in cells.into_iter().zip(w) {
                ui.allocate_ui_with_layout(egui::vec2(w, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(w);
                    ui.add(egui::Label::new(c).truncate().selectable(false));
                });
            }
        };
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            cells(ui, [t!("Station"), t!("When"), t!("Game"), t!("What happened")].map(|t| RichText::new(t).bold()));
        });
        // the newest first
        let list: Vec<_> = self.reports.iter().rev().cloned().collect();
        egui::ScrollArea::vertical().id_salt("list").max_height(room * 0.35).auto_shrink([false, true]).show_rows(ui, 30.0, list.len(), |ui, range| {
            for r in &list[range] {
                let chosen = open.id.as_ref() == Some(&r.report.id);
                let when = log::time((r.report.when.min(log::now() as u64)) as i64);
                let what = if r.report.crashed { t!("It crashed") } else { t!("It didn't start") };
                let fill = if chosen { ui.visuals().selection.bg_fill } else { egui::Color32::TRANSPARENT };
                let row = egui::Frame::NONE.fill(fill).corner_radius(6).inner_margin(egui::Margin::symmetric(6, 1)).show(ui, |ui| {
                    ui.horizontal(|ui| cells(ui, [r.station.clone(), when, r.report.title.clone(), what.into()].map(RichText::new)));
                });
                let b = ui.interact(row.response.rect, egui::Id::new(&r.report.id), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                b.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, chosen, format!("{}: {}", r.station, r.report.title)));
                if b.has_focus() {
                    ui.painter().rect_stroke(row.response.rect, 6, ui.visuals().widgets.hovered.fg_stroke, egui::StrokeKind::Inside);
                }
                if b.clicked() {
                    open.id = Some(r.report.id.clone());
                    open.lines = self.console.report(&r.report.id).map(|b| lines(&b)).unwrap_or_default();
                }
            }
        });
        let chosen = list.iter().find(|r| open.id.as_ref() == Some(&r.report.id));
        ui.add_space(6.0);
        if chosen.is_some() {
            para(ui, RichText::new(t!("This is what is sent, together with the whole log of the game's run:")).color(theme::dim(ui)));
            egui::Frame::NONE.fill(ui.visuals().extreme_bg_color).corner_radius(8).inner_margin(8).show(ui, |ui| {
                egui::ScrollArea::both().id_salt(&open.id).max_height(room * 0.65).auto_shrink([false, false]).show_rows(ui, 14.0, open.lines.len(), |ui, range| {
                    for l in &open.lines[range] {
                        ui.add(egui::Label::new(RichText::new(l).monospace().size(12.0)).extend());
                    }
                });
            });
        } else {
            ui.label(RichText::new(if list.is_empty() { t!("There are none left.") } else { t!("Choose one to read it.") }).color(theme::dim(ui)));
        }
        ui.add_space(8.0);
        let mut out = After::Stay;
        let going = self.sending.is_some();
        ui.horizontal_wrapped(|ui| {
            if let Some(r) = chosen {
                let mine = self.sending.as_ref().is_some_and(|s| s.0 == r.report.id);
                let text = if going { t!("Sending…") } else { t!("Send to Pogue's developer") };
                if theme::colored(ui, !going, theme::BLUE, RichText::new(text).bold(), egui::vec2(0.0, 34.0)).clicked() {
                    if let Some(data) = self.console.report(&r.report.id) {
                        let (instead, ctx) = (self.updates.instead(), ui.ctx().clone());
                        self.sending = Some((r.report.id.clone(), r.report.title.clone(), crate::later(move || {
                            let r = send(instead.as_deref(), &data);
                            ctx.request_repaint();
                            r
                        })));
                    }
                }
                if ui.add_enabled(!mine, egui::Button::new(t!("Delete"))).clicked() {
                    self.console.drop_report(&r.report.id);
                }
            }
            if open.sure {
                ui.label(t!("Delete all reports?"));
                if theme::colored(ui, !going, theme::RED, RichText::new(t!("Delete them")), egui::Vec2::ZERO).clicked() {
                    // those that were seen here, and none that has come since
                    for r in &list {
                        self.console.drop_report(&r.report.id);
                    }
                    open.sure = false;
                }
                if ui.button(t!("Cancel")).clicked() {
                    open.sure = false;
                }
            } else if ui.add_enabled(!list.is_empty() && !going, egui::Button::new(t!("Delete all…"))).clicked() {
                open.sure = true;
            }
            if ui.button(t!("Close")).clicked() {
                out = After::Close;
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shown() {
        let l = lines("{\"app\":\"a\",\"report\":\"one\\n  two\\u202e\\u0007\",\"log_gz\":\"QUJD\"}".as_bytes());
        assert_eq!(l[..3], ["one", "  two", ""]);
        assert!(l.iter().any(|l| l.contains("(4 bytes)")) && l.iter().any(|l| l.contains("\"app\": \"a\"")));
        assert!(lines(b"[]").is_empty() && lines(b"{\"report\":5}")[0] == "5");
    }

    /// Only to an address in place of the developer's: a real one is never used here.
    #[test]
    fn what_the_other_side_says() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut heard = Vec::new();
            for answer in ["200 OK", "302 Found\r\nLocation: /elsewhere", "500 No"] {
                let (mut s, _) = l.accept().unwrap();
                let mut b = Vec::new();
                while !b.ends_with(b"{\"a\":1}") {
                    let mut one = [0; 512];
                    let n = s.read(&mut one).unwrap();
                    b.extend(&one[..n]);
                }
                write!(s, "HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                heard.push(String::from_utf8(b).unwrap());
            }
            heard
        });
        let go = || send(Some(&at), b"{\"a\":1}");
        assert_eq!((go(), go(), go()), (Ok(()), Err("HTTP 302".into()), Err("HTTP 500".into())));
        for h in server.join().unwrap() {
            assert!(h.starts_with("POST /geoffwoollams.com/pogue_crash_report.php ") && h.contains("application/json"), "{h}");
        }
        assert!(go().is_err());
    }
}
