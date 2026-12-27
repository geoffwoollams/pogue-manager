//! Colours and shapes, as Pogue's, in the light and the dark theme.
use eframe::egui::{self, Color32, CornerRadius, Ui};

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// The app's own colour, behind everything.
pub const SHADE: Color32 = Color32::from_rgb(64, 138, 140);
pub const GREEN: Color32 = Color32::from_rgb(34, 134, 68);
pub const RED: Color32 = Color32::from_rgb(172, 44, 48);
pub const AMBER: Color32 = Color32::from_rgb(176, 112, 0);
pub const BLUE: Color32 = Color32::from_rgb(44, 98, 158);
pub const PURPLE: Color32 = Color32::from_rgb(98, 78, 156);
pub const GREY: Color32 = Color32::from_rgb(92, 100, 108);

pub fn dim(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_gray(168) } else { Color32::from_gray(84) }
}
pub fn red(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::LIGHT_RED } else { Color32::from_rgb(180, 30, 30) }
}
pub fn warn(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(230, 190, 80) } else { Color32::from_rgb(150, 100, 0) }
}

pub fn setup(ctx: &egui::Context) {
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(13.0, 7.0);
        s.spacing.interact_size.y = 28.0;
        for (_, f) in s.text_styles.iter_mut() {
            f.size *= 1.08;
        }
        let w = &mut s.visuals.widgets;
        for v in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            v.corner_radius = CornerRadius::same(8);
        }
        w.inactive.fg_stroke.color = if s.visuals.dark_mode { Color32::from_gray(228) } else { Color32::from_gray(35) };
        for v in [&mut w.hovered, &mut w.active, &mut w.open] {
            v.bg_stroke = egui::Stroke::NONE;
        }
        w.noninteractive.fg_stroke.color = if s.visuals.dark_mode { Color32::from_gray(218) } else { Color32::from_gray(30) };
        s.spacing.scroll = egui::style::ScrollStyle { bar_width: 10.0, handle_min_length: 32.0, ..egui::style::ScrollStyle::solid() };
        s.visuals.menu_corner_radius = CornerRadius::same(10);
        s.visuals.window_corner_radius = CornerRadius::same(12);
    });
}

/// The app's colour from the top, fading into the theme's background.
pub fn backdrop(ui: &Ui, rect: egui::Rect) {
    let v = ui.visuals();
    let top = mix(v.panel_fill, SHADE, if v.dark_mode { 0.62 } else { 0.42 });
    let foot = if v.dark_mode { Color32::from_gray(17) } else { Color32::from_gray(238) };
    let mut m = egui::Mesh::default();
    for (y, c) in [(rect.top(), top), (rect.top() + rect.height() * 0.6, mix(top, foot, 0.6)), (rect.bottom(), foot)] {
        m.colored_vertex(egui::pos2(rect.left(), y), c);
        m.colored_vertex(egui::pos2(rect.right(), y), c);
    }
    for i in [0u32, 2] {
        m.add_triangle(i, i + 1, i + 2);
        m.add_triangle(i + 1, i + 3, i + 2);
    }
    ui.painter().add(m);
}

pub fn bar(ctx: &egui::Context) -> Color32 {
    let v = &ctx.style().visuals;
    mix(v.panel_fill, SHADE, if v.dark_mode { 0.4 } else { 0.32 })
}

/// How wide it is on one line.
pub fn width(ui: &Ui, text: impl Into<egui::WidgetText>) -> f32 {
    text.into().into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x
}

/// A little smaller when it is wider than its place, so that less of it is cut off.
pub fn fit(ui: &Ui, text: egui::RichText, width: f32) -> egui::RichText {
    let g = egui::WidgetText::from(text.clone()).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
    let size = g.job.sections.first().map_or(14.0, |s| s.format.font_id.size);
    if g.size().x <= width { text } else { text.size((size * width / g.size().x * 2.0).floor().max(size * 1.6) / 2.0) }
}

/// A checkbox whose box is a rounded square: the buttons' rounding would make it a circle.
pub fn check(ui: &mut Ui, value: &mut bool, text: &str) -> egui::Response {
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        for v in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open, &mut w.noninteractive] {
            v.corner_radius = CornerRadius::same(3);
        }
        ui.checkbox(value, text)
    }).inner
}

/// A button in a colour of its own, with white text.
pub fn colored(ui: &mut Ui, enabled: bool, fill: Color32, text: egui::RichText, size: egui::Vec2) -> egui::Response {
    crate::shade::also(ui.ctx(), &[fill]);
    ui.add_enabled(enabled, egui::Button::new(text.color(Color32::WHITE)).fill(fill).min_size(size))
}
