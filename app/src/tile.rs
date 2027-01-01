//! A station as a large tile: its name, how it is, the time left and the game.
use crate::fonts::family;
use crate::updates::How;
use crate::{clock, kind, theme, Kind};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Ui};
use pogue_arcade_protocol::message::{NotReady, Preparing, State};
use pogue_arcade_protocol::owner::View;

pub const WIDTH: f32 = 218.0;
const HEIGHT: f32 = 188.0;
/// The line at the bottom that says how it is with updates.
const STRIP: f32 = 25.0;

pub struct Clicked {
    pub clicked: bool,
    /// On its box: chosen beside the others.
    pub toggled: bool,
}

pub fn color(k: Kind) -> Color32 {
    match k {
        Kind::Playing => theme::GREEN,
        Kind::Preparing => theme::mix(theme::GREEN, theme::BLUE, 0.6),
        Kind::NotReady => theme::RED,
        Kind::Soon => theme::AMBER,
        Kind::TimeUp => theme::RED,
        Kind::Free => theme::BLUE,
        Kind::Locked | Kind::Restarted => theme::PURPLE,
        Kind::Looking | Kind::Gone | Kind::Refused => theme::GREY,
    }
}

pub fn says(k: Kind) -> &'static str {
    match k {
        Kind::Looking => t!("Connecting…"),
        Kind::Gone => t!("Not reachable"),
        Kind::Refused => t!("Has to be added again"),
        Kind::Free => t!("Free"),
        Kind::Preparing => t!("Getting ready"),
        Kind::NotReady => t!("It couldn't be made ready"),
        Kind::Playing => t!("Playing"),
        Kind::Soon => t!("Time is running out"),
        Kind::TimeUp => t!("Time is up"),
        Kind::Locked => t!("Locked"),
        Kind::Restarted => t!("Locked: the computer was restarted"),
    }
}

/// The same with what changes: how far it is, or when it closes.
pub fn line_of(v: &View, k: Kind) -> String {
    let far = v.status.as_ref().and_then(|s| s.preparing.as_ref()).filter(|_| k == Kind::Preparing);
    match (far, crate::closes_in(v).filter(|_| k == Kind::TimeUp)) {
        (Some(Preparing { percent: Some(percent), secs_left: Some(s), .. }), _) if *s >= 10 => t!("Getting ready: {percent} %, {time} left", percent, time = clock(*s as u64)),
        (Some(Preparing { percent: Some(percent), .. }), _) => t!("Getting ready: {percent} %", percent),
        _ if k == Kind::Locked && crate::credit::using(v).is_some_and(|u| u.paused) => t!("Taking a break").into(),
        (_, Some(s)) => t!("Time is up. Closes in {time}", time = clock(s)),
        _ => says(k).into(),
    }
}

/// Why a session couldn't be made ready.
pub fn not_ready(why: NotReady) -> &'static str {
    match why {
        NotReady::NoDesk => t!("It needs something from this app, and couldn't reach it."),
        NotReady::NoRoom => t!("There isn't enough room on its disk."),
        NotReady::Elsewhere => t!("What they saved last is still at another station. It goes on by itself once that has arrived."),
        NotReady::Damaged => t!("What it was sent can't be used."),
        NotReady::Failed => t!("Something went wrong at the station."),
    }
}

/// The text cut to fit, on one line.
pub(crate) fn line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    crate::fonts::want(ui.ctx(), text);
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    ui.fonts(|f| f.layout_job(job))
}

/// The whole text where it can be: a little smaller when it is too long for one line, and then on two.
fn whole(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    for smaller in [0.0, 0.5, 1.0, 1.5] {
        let g = line(ui, text, FontId::new(font.size - smaller, font.family.clone()), color, width);
        if !g.elided {
            return g;
        }
    }
    let mut job = egui::text::LayoutJob::simple(text.into(), FontId::new(font.size - 1.0, font.family), color, width);
    job.wrap.max_rows = 2;
    ui.fonts(|f| f.layout_job(job))
}

/// The time for what blinks, a step at a time: the window isn't drawn anew for every picture of the screen for as long as
/// nobody looks at a station, which can be all night. Slower still while another window is used.
fn stepped(ui: &Ui) -> f32 {
    let every = if ui.input(|i| i.focused) { 0.125 } else { 0.25 };
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(every));
    ((ui.input(|i| i.time) / every).floor() * every) as f32
}

pub fn show(ui: &mut Ui, width: f32, v: &View, theirs: Option<&str>, how: &How, games: &str, chosen: bool, marked: bool) -> Clicked {
    let k = kind(v);
    let (rect, r) = ui.allocate_exact_size(egui::vec2(width, HEIGHT), Sense::click());
    let state = &line_of(v, k);
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, chosen, format!("{}: {state}", v.name)));
    let dot = Rect::from_center_size(rect.right_top() + egui::vec2(-22.0, 22.0), egui::vec2(22.0, 22.0));
    let b = ui.interact(dot.expand(8.0), r.id.with("box"), Sense::click());
    b.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, chosen, t!("Choose {name}", name = v.name)));
    let s = v.status.as_ref();
    let had = s.is_some_and(|s| s.session.is_some());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let base = color(k);
        let lift = if r.hovered() || b.hovered() { 0.1 } else { 0.0 };
        let round = CornerRadius::same(12);
        let edge = theme::card_edge(ui, if chosen { 0.0 } else { 1.0 });
        if let Some((shadow, _)) = edge {
            p.add(shadow.as_shape(rect, round));
        }
        if chosen {
            // as the selected game in Pogue
            let blue = theme::selected(ui);
            for (blur, spread, color) in [(34, 8, blue.gamma_multiply(0.60)), (14, 4, blue.gamma_multiply(0.62))] {
                p.add(egui::Shadow { offset: [0, 0], blur, spread, color }.as_shape(rect, round));
            }
        }
        // lighter at the top
        p.rect_filled(rect, round, theme::mix(theme::mix(base, Color32::BLACK, 0.26), Color32::WHITE, lift));
        let top = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 44.0));
        p.rect_filled(top, CornerRadius { nw: 12, ne: 12, sw: 0, se: 0 }, theme::mix(base, Color32::WHITE, 0.06 + lift));
        let white = Color32::WHITE;
        let soft = Color32::from_white_alpha(225);
        let x = rect.left() + 14.0;
        let inner = rect.width() - 28.0;
        let name = line(ui, &v.name, FontId::new(theme::SUBTITLE, family("strong")), white, inner - 30.0);
        p.galley(egui::pos2(x, top.center().y - name.size().y / 2.0), name, white);
        let mut y = rect.top() + 54.0;
        // the desk knows a customer by the name it has for them, whatever they call themselves
        let player = s.and_then(|s| s.player.as_ref()).map(|n| n.name.as_str()).filter(|n| had && !n.is_empty() && *n != v.name);
        if let Some(n) = theirs.or(player) {
            let n = line(ui, n, FontId::new(theme::BODY, family("strong")), white, inner);
            y = rect.top() + 49.0 + n.size().y;
            p.galley(egui::pos2(x, rect.top() + 49.0), n, white);
        }
        let said = whole(ui, state, FontId::new(14.0, family("medium")), soft, inner);
        let low = y + said.size().y;
        p.galley(egui::pos2(x, y), said, soft);

        // games, unless there is something to say about updates
        let quiet = matches!(how, How::UpToDate | How::Unknown | How::ByHand | How::New);
        let update = if quiet && !games.is_empty() { games.to_string() } else { how.text() };
        let new = matches!(how, How::New | How::Failed(..));
        let c = Color32::from_white_alpha(if new { 255 } else { 205 });
        let u = whole(ui, &update, FontId::proportional(theme::SMALL), c, inner);
        let strip = Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - STRIP.max(u.size().y + 8.0)), rect.max);
        if !update.is_empty() {
            let low = CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 };
            p.rect_filled(strip, low, Color32::from_black_alpha(if new { 110 } else { 55 }));
            if let How::Receiving(n) = how {
                let done = Rect::from_min_size(strip.min, egui::vec2(strip.width() * *n as f32 / 100.0, strip.height()));
                p.with_clip_rect(done).rect_filled(strip, low, theme::mix(base, Color32::BLACK, 0.12));
            }
            p.galley(egui::pos2(x, strip.center().y - u.size().y / 2.0), u, c);
        }

        let time = match k {
            Kind::Free | Kind::Looking | Kind::Refused => String::from("–"),
            Kind::Gone if !had => "–".into(),
            _ if crate::unlimited(v) => crate::left(v),
            Kind::Gone if s.is_some_and(|s| s.state == State::Playing) => format!("≈ {}", clock(v.left_secs)),
            _ => clock(v.left_secs),
        };
        let faint = matches!(k, Kind::Free | Kind::Looking | Kind::Refused | Kind::Gone);
        let c = if faint { Color32::from_white_alpha(170) } else { white };
        // a word can be longer than any time
        let mut t = line(ui, &time, FontId::new(36.0, family("title")), c, f32::INFINITY);
        if t.size().x > inner {
            t = line(ui, &time, FontId::new((35.0 * inner / t.size().x).max(16.0), family("title")), c, inner);
        }
        p.galley(egui::pos2(x, (rect.top() + 100.0).max(low + 23.0) - t.size().y / 2.0), t, c);
        if let Some(g) = s.and_then(|s| s.game.as_deref()).filter(|_| had && k != Kind::Gone) {
            let g = line(ui, g, FontId::proportional(theme::NOTE), soft, inner);
            p.galley(egui::pos2(x, strip.top() - 8.0 - g.size().y), g, soft);
        }
        if v.waiting {
            // an answer hasn't come yet
            let t = stepped(ui) * 4.0;
            for i in 0..3 {
                let a = 0.35 + 0.6 * (t - i as f32 * 0.8).sin().max(0.0);
                p.circle_filled(egui::pos2(rect.right() - 40.0 + 10.0 * i as f32, strip.top() - 14.0), 3.0, white.gamma_multiply(a));
            }
        }

        p.rect_filled(dot, CornerRadius::same(5), if chosen { white } else { Color32::from_black_alpha(70) });
        p.rect_stroke(dot, CornerRadius::same(5), Stroke::new(1.5_f32, Color32::from_white_alpha(if chosen { 255 } else { 150 })), StrokeKind::Inside);
        if chosen {
            let c = dot.center();
            p.line(vec![c + egui::vec2(-5.5, 0.5), c + egui::vec2(-1.5, 4.5), c + egui::vec2(5.5, -4.5)], Stroke::new(2.6_f32, theme::mix(base, Color32::BLACK, 0.3)));
        }
        if marked {
            // until somebody looks at it
            let t = stepped(ui);
            let a = 0.45 + 0.55 * (t * 4.0).sin().abs();
            p.rect_stroke(rect.expand(1.0), CornerRadius::same(13), Stroke::new(5.0_f32, Color32::from_rgb(255, 214, 64).gamma_multiply(a)), StrokeKind::Outside);
            let c = egui::pos2(rect.right() - 26.0, rect.top() + 100.0);
            p.circle_filled(c, 15.0, Color32::from_rgb(255, 214, 64));
            p.text(c, Align2::CENTER_CENTER, "!", FontId::new(22.0, family("title")), Color32::from_rgb(90, 20, 20));
        }
        if chosen {
            // a little of the window between the two: a tile can be blue itself
            p.rect_stroke(rect, round, Stroke::new(2.0_f32, ui.visuals().panel_fill), StrokeKind::Outside);
            p.rect_stroke(rect.expand(2.0), CornerRadius::same(14), Stroke::new(3.0_f32, theme::selected(ui)), StrokeKind::Outside);
        } else if r.has_focus() || b.has_focus() {
            p.rect_stroke(rect.expand(1.5), CornerRadius::same(13), Stroke::new(2.0_f32, theme::warn(ui)), StrokeKind::Outside);
        }
    }
    let why = match k {
        Kind::Refused => Some(t!("This computer answers, but it doesn't know this app any more: arcade mode was set up again there, or another computer has its address. Add it again with a new code.").to_string()),
        Kind::NotReady => s.and_then(|s| s.preparing.as_ref()).and_then(|p| p.failed).map(|w| not_ready(w).to_string()),
        Kind::Gone if had => Some(t!("The station goes on counting by itself, and locks when its time is up.").to_string()),
        _ => how.why(),
    };
    let r = if let Some(w) = why { r.on_hover_text(w) } else { r };
    Clicked { clicked: r.clicked(), toggled: b.clicked() }
}
