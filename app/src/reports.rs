//! Reports on games that crashed or didn't start at a station: to read here, and to send to Pogue's developer or not.
use crate::dialogs::{para, After};
use crate::fonts::Weight;
use crate::{log, theme, App};
use eframe::egui::{self, RichText, Ui};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

/// Where a report goes, as Pogue's own do. Never an address that a station names.
const DEVELOPER: &str = "geoffwoollams.com/pogue_crash_report.php";

#[derive(Clone)]
pub enum To {
    Developer,
    /// A folder or an address in place of the internet.
    Instead(String),
    /// Updates come from a place made for a test, so nothing goes out either.
    Nowhere,
}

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

/// Sends a report as it is. `instead`: a folder or an address in place of the internet, for tests.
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

const MOST_LINES: usize = 20_000;
const WIDTH: usize = 160;
/// A text in a report that is longer than this and has no spaces is data, such as the log.
const DATA: usize = 4000;

/// Lines of text for the window, no longer than it can show, and with nothing in them that could hide something.
#[derive(Default)]
struct Page {
    lines: Vec<String>,
    line: String,
    width: usize,
}
impl Page {
    fn put(&mut self, c: char) {
        if c == '\n' || self.width >= WIDTH {
            self.lines.push(std::mem::take(&mut self.line));
            self.width = 0;
        }
        match c {
            '\n' => return,
            '\t' => self.line.push_str("    "),
            c if pogue_arcade_protocol::clean(&format!("a{c}b"), 9).chars().count() < 3 => self.line += &format!("\\u{{{:x}}}", c as u32),
            c => self.line.push(c),
        }
        self.width += 1;
    }
    fn full(&self) -> bool {
        self.lines.len() >= MOST_LINES
    }
}

/// A report as text: first what Pogue wrote about the crash, for reading, and then everything as it is sent, in its own order.
/// What is left out is marked. Whatever is in a report, this takes neither long nor much room.
pub(crate) fn lines(report: &[u8]) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Text {
        report: String,
    }
    let Ok(all) = std::str::from_utf8(report) else { return vec![] };
    let mut p = Page::default();
    if let Ok(t) = serde_json::from_slice::<Text>(report) {
        for c in t.report.chars().chain("\n\n".chars()) {
            if p.lines.len() >= MOST_LINES / 2 {
                "…\n\n".chars().for_each(|c| p.put(c));
                break;
            }
            p.put(c);
        }
    }
    let indent = |p: &mut Page, depth: usize| {
        p.put('\n');
        (0..depth.min(8) * 2).for_each(|_| p.put(' '));
    };
    let (mut depth, mut rest) = (0usize, all);
    while let Some(c) = rest.chars().next() {
        if p.full() {
            p.put('\n');
            format!("… ({} bytes)", rest.len()).chars().for_each(|c| p.put(c)); // not translated: in the middle of data
            break;
        }
        if c == '"' {
            // to its end
            let mut escaped = false;
            let end = rest[1..].find(|c| {
                let end = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                end
            }).map_or(rest.len(), |e| e + 2);
            let text = &rest[..end];
            rest = &rest[end..];
            if text.len() > DATA && text.is_ascii() && !text.contains([' ', '\\']) {
                text.chars().take(80).for_each(|c| p.put(c));
                format!("… ({} bytes)\"", text.len()).chars().for_each(|c| p.put(c)); // not translated: in the middle of data
                continue;
            }
            let mut chars = text.chars();
            while let Some(c) = chars.next().filter(|_| !p.full()) {
                p.put(c);
                if c == '\\' {
                    let next = chars.next().unwrap_or(' ');
                    p.put(next);
                    if next == 'n' {
                        p.put('\n');
                    }
                }
            }
            // the page ended within it: what is left out is counted from there
            let left = chars.as_str().len();
            rest = &all[all.len() - rest.len() - left..];
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            '{' | '[' => {
                p.put(c);
                depth += 1;
                if !rest.trim_start().starts_with(['}', ']']) {
                    indent(&mut p, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                if !p.line.trim_end().ends_with(['{', '[']) {
                    indent(&mut p, depth);
                }
                p.put(c);
            }
            ',' => {
                p.put(c);
                indent(&mut p, depth);
            }
            ':' => ": ".chars().for_each(|c| p.put(c)),
            c if c.is_ascii_whitespace() => {}
            c => p.put(c),
        }
    }
    p.lines.push(p.line);
    p.lines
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

    /// One after another.
    pub(crate) fn send_report(&mut self, ctx: &egui::Context, r: &pogue_arcade_protocol::owner::Received) {
        let Some(data) = self.console.report(&r.report.id).filter(|_| self.sending.is_none()) else { return };
        let (instead, ctx) = (self.reports_to.clone(), ctx.clone());
        self.sending = Some((r.report.id.clone(), r.report.title.clone(), crate::later(move || {
            let r = match &instead {
                To::Developer => send(None, &data),
                To::Instead(i) => send(Some(i), &data),
                To::Nowhere => Err("this is a test".into()),
            };
            ctx.request_repaint();
            r
        })));
    }

    pub(crate) fn reports_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        ui.label(RichText::new(t!("Crash reports")).title().size(theme::HEADING));
        para(ui, t!("From games that crashed or didn't start at a station. None goes to Pogue's developer unless you send it."));
        ui.add_space(4.0);
        let room = (ui.ctx().screen_rect().height() - 370.0).max(160.0);
        let w = [120.0, 130.0, 185.0, 155.0];
        let cells = |ui: &mut Ui, cells: [RichText; 4]| {
            for (c, w) in cells.into_iter().zip(w) {
                ui.allocate_ui_with_layout(egui::vec2(w, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(w);
                    let c = theme::fit(ui, c, w);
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
            ui.spacing_mut().interact_size.y = theme::ROW;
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
                        ui.add(egui::Label::new(RichText::new(l).monospace().size(theme::SMALL)).extend());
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
                if theme::colored(ui, !going && !open.lines.is_empty(), theme::FOCUS, RichText::new(text).bold(), egui::vec2(0.0, theme::HIGH)).clicked() {
                    self.send_report(&ui.ctx().clone(), r);
                }
                if ui.add_enabled(!mine, egui::Button::new(t!("Delete"))).clicked() {
                    self.console.drop_report(&r.report.id);
                }
            }
            if open.sure {
                ui.label(t!("Delete all reports?"));
                if theme::colored(ui, !going, theme::STOP, RichText::new(t!("Delete them")), egui::Vec2::ZERO).clicked() {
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

    /// The page without its spaces and line ends.
    fn all(report: &str) -> String {
        lines(report.as_bytes()).concat().replace(' ', "")
    }

    #[test]
    fn everything_that_is_sent_can_be_read() {
        let l = lines("{\"app\":\"a\",\"x\":[],\"report\":\"one\\n  two\\u202e\u{202e}\"}".as_bytes());
        assert_eq!(l[..4], ["one", "  two\\u{202e}\\u{202e}", "", "{"]);
        assert!(l.contains(&"  \"x\": [],".to_string()), "{l:?}");
        // the same name twice, a number that is too large, and lines without an end
        assert!(all(r#"{"report":"SECRET","report":"innocent"}"#).contains("SECRET"));
        assert!(all(r#"{"a":1e999}"#).contains("1e999"));
        assert!(all(&format!("{{\"a\":\"{}SECRET\"}}", "x ".repeat(5000))).contains("SECRET"));
        let deep = format!("{{\"a\":{}\"SECRET\"{}}}", "[".repeat(1000), "]".repeat(1000));
        assert!(all(&deep).contains("SECRET"));
        // data is left out, and its size is said
        let log = format!("{{\"log_gz\":\"{}\",\"after\":1}}", "QUJD".repeat(50_000));
        assert!(all(&log).contains("…(200002bytes)") && all(&log).contains("after") && lines(log.as_bytes()).len() < 9);
        assert!(lines(b"\xff").is_empty());
    }

    #[test]
    fn none_takes_long() {
        let began = std::time::Instant::now();
        for bad in [format!("{{\"a\":{}{}0{}}}", "[".repeat(120), "0,".repeat(2_000_000), "]".repeat(120)), "[".repeat(4_000_000), format!("{{\"report\":\"{}\"}}", "\\n".repeat(2_000_000)), "\"\\".repeat(2_000_000)] {
            let l = lines(bad.as_bytes());
            assert!(l.len() < MOST_LINES + 10 && l.iter().any(|l| l.contains("bytes)")) && l.iter().all(|l| l.len() < 2000));
        }
        assert!(began.elapsed() < Duration::from_secs(20), "{:?}", began.elapsed());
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
