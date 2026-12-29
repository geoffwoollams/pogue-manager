//! Colours, sizes and shapes, as Pogue's, in the light and the dark theme.
use eframe::egui::{self, vec2, Color32, CornerRadius, Margin, Stroke, Ui, WidgetText};

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

const fn rgb(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// The colours of a theme.
pub struct Palette {
    pub text: Color32,
    /// Names, titles and what is emphasised.
    pub strong: Color32,
    /// Hints, paths and statuses: quieter, and still easy to read.
    pub dim: Color32,
    pub window: Color32,
    /// Inside a text field.
    pub field: Color32,
    /// Under a scroll bar's handle, and what a progress bar hasn't filled yet.
    pub groove: Color32,
    /// What stands out a little from the window.
    pub card: Color32,
    /// The top bar.
    pub bar: Color32,
    /// The frame and the glow of a station that is chosen.
    pub selected: Color32,
    pub line: Color32,
    pub button: Color32,
    pub hover: Color32,
    /// What is chosen, and the text on it.
    pub chosen: Color32,
    pub on_chosen: Color32,
    /// Ticks, progress, and the edge of a text field in use.
    pub accent: Color32,
    /// Edges of tick boxes, scroll bars and sliders.
    pub edge: Color32,
    pub link: Color32,
    pub red: Color32,
    pub warn: Color32,
    /// How letters' edges are drawn (epaint's text gamma): dark letters on light need less than light ones on dark.
    pub letters: f32,
}

pub const LIGHT: Palette = Palette {
    text: rgb(0x34425a), strong: rgb(0x1f2c42), dim: rgb(0x52617a), window: rgb(0xf4f7fb), field: rgb(0xffffff), groove: rgb(0xdfe6f0), card: rgb(0xfbfcfe),
    bar: rgb(0xe5ebf4), selected: rgb(0x1f63e0),
    line: rgb(0xd3dce8), button: rgb(0xe4ebf4), hover: rgb(0xd5e0ee), chosen: rgb(0xcddffb), on_chosen: rgb(0x1d4fa8),
    accent: rgb(0x2f6fde), edge: rgb(0x75889f), link: rgb(0x1d4fa8), red: rgb(0xb0262b), warn: rgb(0x835400), letters: 0.95,
};
pub const DARK: Palette = Palette {
    text: rgb(0xcfd9e8), strong: rgb(0xf0f5fc), dim: rgb(0x9fafc5), window: rgb(0x18202d), field: rgb(0x101722), groove: rgb(0x101722), card: rgb(0x131a26),
    bar: rgb(0x1f2a3a), selected: rgb(0x5b9cff),
    line: rgb(0x2f3c50), button: rgb(0x27344a), hover: rgb(0x34445e), chosen: rgb(0x264d8f), on_chosen: rgb(0xffffff),
    accent: rgb(0x3f80ee), edge: rgb(0x64789a), link: rgb(0x8fbcff), red: rgb(0xff9595), warn: rgb(0xe8c060), letters: 0.7,
};

pub fn colours(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}
fn of(ui: &Ui) -> &'static Palette {
    colours(ui.visuals().dark_mode)
}

// The sizes of text: `BODY` is what everything is written in unless it says otherwise.
pub const SMALL: f32 = 12.5;
pub const NOTE: f32 = 13.5;
pub const BODY: f32 = 15.0;
pub const LARGE: f32 = 16.0;
pub const SUBTITLE: f32 = 17.5;
pub const TITLE: f32 = 19.5;
pub const HEADING: f32 = 23.0;
pub const BANNER: f32 = 26.0;

/// How high buttons and text fields are.
pub const HIGH: f32 = 38.0;
/// A line of a list.
pub const ROW: f32 = 28.0;
/// The one button a window is about: Start.
pub const MAIN_HIGH: f32 = 46.0;
pub const ROUND: u8 = 10;
pub const BUTTON_PAD: egui::Vec2 = vec2(15.0, 9.0);
const FIELD_PAD: Margin = Margin::symmetric(12, 9);
/// Inside a window, around everything in it, and what is left free around it on a small screen.
pub const DIALOG_PAD: Margin = Margin::symmetric(28, 24);
const DIALOG_EDGE: f32 = 10.0;
/// Inside a menu, a list or a tooltip, around everything in it.
const MENU_PAD: i8 = 10;
/// Tick boxes and radio buttons.
const TICK: f32 = 20.0;
/// The top bar: around its controls, and between them.
pub const BAR_PAD: Margin = Margin::symmetric(12, 7);
pub const BAR_GAP: f32 = 6.0;

pub fn red(ui: &Ui) -> Color32 {
    of(ui).red
}
pub fn warn(ui: &Ui) -> Color32 {
    of(ui).warn
}
pub fn dim(ui: &Ui) -> Color32 {
    of(ui).dim
}
pub fn selected(ui: &Ui) -> Color32 {
    of(ui).selected
}
/// The edge of a tile on the light window: its shadow, and the line around it. `rest`: 1 for one that isn't chosen, 0 for
/// one that is.
pub fn card_edge(ui: &Ui, rest: f32) -> Option<(egui::Shadow, Stroke)> {
    const SLATE: Color32 = Color32::from_rgb(0x2a, 0x3c, 0x5e);
    (!ui.visuals().dark_mode && rest > 0.0).then(|| (
        egui::Shadow { offset: [0, 2], blur: 10, spread: 0, color: SLATE.gamma_multiply(0.30 * rest) },
        Stroke::new(1.0_f32, SLATE.gamma_multiply(0.18 * rest)),
    ))
}

/// The buttons that start, show and stop something, with white text.
pub const PLAY: Color32 = rgb(0x28824a);
pub const FOCUS: Color32 = rgb(0x2a5c9a);
pub const STOP: Color32 = rgb(0x9a3434);

// How a station is, on its tile and in the log.
pub const GREEN: Color32 = Color32::from_rgb(34, 134, 68);
pub const RED: Color32 = Color32::from_rgb(172, 44, 48);
pub const AMBER: Color32 = Color32::from_rgb(176, 112, 0);
pub const BLUE: Color32 = Color32::from_rgb(44, 98, 158);
pub const PURPLE: Color32 = Color32::from_rgb(98, 78, 156);
pub const GREY: Color32 = Color32::from_rgb(92, 100, 108);

/// Every window starts with this: the styles of both themes. Which one it is, the desktop says.
pub fn setup(ctx: &egui::Context) {
    ctx.all_styles_mut(style);
}

/// Before each frame: letters are drawn for the theme the frame will have, also when the desktop changes it.
pub fn letters(ctx: &egui::Context, raw: &egui::RawInput) {
    let theme = ctx.options(|o| match o.theme_preference {
        egui::ThemePreference::Dark => egui::Theme::Dark,
        egui::ThemePreference::Light => egui::Theme::Light,
        egui::ThemePreference::System => raw.system_theme.unwrap_or(o.fallback_theme),
    });
    egui::epaint::image::set_text_gamma(colours(theme == egui::Theme::Dark).letters);
}

fn style(s: &mut egui::Style) {
    let p = colours(s.visuals.dark_mode);
    for (style, size) in [(egui::TextStyle::Small, SMALL), (egui::TextStyle::Body, BODY), (egui::TextStyle::Button, BODY),
                          (egui::TextStyle::Heading, HEADING), (egui::TextStyle::Monospace, NOTE)] {
        if let Some(f) = s.text_styles.get_mut(&style) {
            f.size = size;
        }
    }
    let gap = &mut s.spacing;
    gap.item_spacing = vec2(9.0, 9.0);
    gap.button_padding = BUTTON_PAD;
    gap.interact_size.y = HIGH;
    gap.menu_margin = Margin::same(MENU_PAD);
    gap.window_margin = Margin::symmetric(24, 18);
    gap.icon_width = TICK;
    gap.icon_width_inner = 10.0;
    gap.icon_spacing = 9.0;
    gap.indent = 26.0;
    gap.combo_width = 140.0;
    gap.combo_height = 320.0;
    gap.slider_rail_height = 6.0;
    // scroll bars always shown where there is more to scroll to (egui's float in only under a mouse pointer, so never with a
    // touch screen or a controller), wide enough to drag with a finger
    gap.scroll = egui::style::ScrollStyle { bar_width: 9.0, bar_inner_margin: 6.0, handle_min_length: 32.0, ..egui::style::ScrollStyle::solid() };
    let v = &mut s.visuals;
    let dark = v.dark_mode;
    v.window_fill = p.window;
    v.panel_fill = p.window;
    v.extreme_bg_color = p.groove;
    v.faint_bg_color = p.card;
    v.code_bg_color = p.button;
    v.hyperlink_color = p.link;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.red;
    v.window_stroke = Stroke::new(1.0_f32, p.line);
    v.window_corner_radius = CornerRadius::same(16);
    v.menu_corner_radius = CornerRadius::same(12);
    v.window_shadow = egui::epaint::Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(if dark { 130 } else { 50 }) };
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 5], blur: 18, spread: 0, color: Color32::from_black_alpha(if dark { 120 } else { 45 }) };
    v.selection.bg_fill = p.chosen;
    v.selection.stroke = Stroke::new(1.5_f32, p.on_chosen);
    v.text_cursor.stroke = Stroke::new(2.0_f32, p.link);
    v.slider_trailing_fill = true;
    let w = &mut v.widgets;
    w.noninteractive.weak_bg_fill = p.window;
    w.noninteractive.bg_fill = p.window;
    w.noninteractive.fg_stroke.color = p.text;
    w.noninteractive.bg_stroke.color = p.line;
    for (x, fill, text) in [(&mut w.inactive, p.button, p.text), (&mut w.hovered, p.hover, p.strong), (&mut w.active, p.hover, p.strong), (&mut w.open, p.hover, p.strong)] {
        x.corner_radius = CornerRadius::same(ROUND);
        x.weak_bg_fill = fill;
        // (scroll bars and sliders)
        x.bg_fill = p.edge;
        x.bg_stroke = Stroke::NONE;
        x.fg_stroke.color = text;
        x.expansion = 0.0;
    }
}

/// What is at the head of every menu that opens: egui gives menus nearly no room.
pub fn menu(ui: &mut Ui) {
    // (a long one has to go on a small screen too)
    let low = ui.ctx().screen_rect().height() < 720.0;
    let s = ui.spacing_mut();
    s.button_padding = vec2(13.0, if low { 5.0 } else { 7.0 });
    s.interact_size.y = if low { 29.0 } else { 34.0 };
    s.item_spacing.y = if low { 1.0 } else { 3.0 };
}

/// `list` in place of egui's `show_ui`: the choices of a drop-down list with a menu's room.
pub trait Listed {
    fn list<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<Option<R>>;
}
impl Listed for egui::ComboBox {
    fn list<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<Option<R>> {
        ui.scope(|ui| {
            // (in a menu, where buttons have no ground of their own, it has one all the same)
            let ground = ui.ctx().style().visuals.widgets.inactive.weak_bg_fill;
            ui.visuals_mut().widgets.inactive.weak_bg_fill = ground;
            self.show_ui(ui, |ui| {
                menu(ui);
                add(ui)
            })
        }).inner
    }
}

/// A button that is one of several to choose from, or is on.
pub fn choice<'a>(text: impl Into<WidgetText>, on: bool) -> egui::Button<'a> {
    let b = egui::Button::new(text).selected(on);
    if on { b.corner_radius(ROUND).stroke(Stroke::NONE) } else { b }
}

/// How much room there is in a window for what is in it.
pub fn room(ctx: &egui::Context) -> egui::Vec2 {
    ctx.screen_rect().size() - DIALOG_PAD.sum() - egui::Vec2::splat(2.0 * DIALOG_EDGE)
}

/// Between the lines of a window.
fn lines(ctx: &egui::Context) -> f32 {
    if ctx.screen_rect().height() < 700.0 { 9.0 } else { 11.0 }
}

/// A window in front of everything, as wide as `width` where the screen has the room; it scrolls when it is too high for it.
pub fn modal<R>(ctx: &egui::Context, id: impl std::hash::Hash, width: f32, add: impl FnOnce(&mut Ui) -> R) -> egui::ModalResponse<R> {
    let room = room(ctx);
    let frame = egui::Frame::window(&ctx.style()).inner_margin(DIALOG_PAD);
    egui::Modal::new(egui::Id::new(id)).frame(frame).show(ctx, |ui| {
        ui.set_width(width.min(room.x));
        egui::ScrollArea::vertical().id_salt("whole").drag_to_scroll(false).max_height(room.y).min_scrolled_height(room.y)
            .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = lines(ui.ctx());
            add(ui)
        }).inner
    })
}

/// A bar that fills as something is done, with words in it.
pub fn counted(far: f32) -> egui::ProgressBar {
    egui::ProgressBar::new(far).desired_height(24.0)
}

/// `.roomy()`, the last of a text field: as high as the buttons, with room around its text and an edge to be seen by.
pub trait Roomy<'t> {
    fn roomy(self) -> Field<'t>;
}
pub struct Field<'t>(egui::TextEdit<'t>);

impl<'t> Roomy<'t> for egui::TextEdit<'t> {
    fn roomy(self) -> Field<'t> {
        Field(self.margin(FIELD_PAD).min_size(vec2(0.0, HIGH)).vertical_align(egui::Align::Center))
    }
}
impl egui::Widget for Field<'_> {
    fn ui(self, ui: &mut Ui) -> egui::Response {
        let p = of(ui);
        ui.scope(|ui| {
            let v = ui.visuals_mut();
            v.extreme_bg_color = p.field;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, mix(p.line, p.edge, 0.35));
            v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.edge);
            // (its edge while it is typed in)
            v.selection.stroke.color = p.accent;
            ui.add(self.0)
        }).inner
    }
}

/// A tick box.
pub fn check(ui: &mut Ui, on: &mut bool, text: impl Into<WidgetText>) -> egui::Response {
    ticked(ui, on, text.into(), false)
}

/// A radio button that sets `value` to `this`, in place of egui's `radio_value`.
pub fn radio<V: PartialEq>(ui: &mut Ui, value: &mut V, this: V, text: impl Into<WidgetText>) -> egui::Response {
    let mut on = *value == this;
    let r = ticked(ui, &mut on, text.into(), true);
    if r.changed() {
        *value = this;
    }
    r
}

/// A tick box or a radio button (`round`): filled in the accent colour when it is on, with an edge when it isn't.
fn ticked(ui: &mut Ui, on: &mut bool, text: WidgetText, round: bool) -> egui::Response {
    let gap = ui.spacing().icon_spacing;
    let galley = text.into_galley(ui, None, ui.available_width() - TICK - gap - 8.0, egui::TextStyle::Button);
    let high = (ui.spacing().interact_size.y - 10.0).max(TICK);
    // (and some room behind the words: the next one's box mustn't look like theirs)
    let words = if galley.text().is_empty() { 0.0 } else { gap + galley.size().x + 8.0 };
    let (rect, mut r) = ui.allocate_exact_size(vec2(TICK + words, galley.size().y.max(high)), egui::Sense::click());
    if r.clicked() && !(round && *on) {
        *on = !*on;
        r.mark_changed();
    }
    let kind = if round { egui::WidgetType::RadioButton } else { egui::WidgetType::Checkbox };
    r.widget_info(|| egui::WidgetInfo::selected(kind, ui.is_enabled(), *on, galley.text()));
    if ui.is_rect_visible(rect) {
        let at = egui::pos2(rect.left() + TICK + gap, rect.center().y - galley.size().y / 2.0);
        // (beside the first line of several)
        let line = galley.rows.first().map_or(TICK, |row| row.rect.height());
        let c = egui::pos2(rect.left() + TICK / 2.0, if galley.rows.len() > 1 { at.y + line / 2.0 } else { rect.center().y });
        tick_box(ui, c, *on, r.hovered() || r.has_focus(), round);
        let color = ui.style().interact(&r).text_color();
        ui.painter().galley(at, galley, color);
    }
    r
}

/// The box itself, around `c`.
fn tick_box(ui: &Ui, c: egui::Pos2, on: bool, pointed: bool, round: bool) {
    let p = of(ui);
    let fill = match (on, pointed) {
        (true, true) => mix(p.accent, p.strong, 0.18),
        (true, false) => p.accent,
        (false, _) => p.field,
    };
    let edge = if on { Stroke::NONE } else { Stroke::new(1.5_f32, if pointed { p.accent } else { p.edge }) };
    let square = egui::Rect::from_center_size(c, egui::Vec2::splat(TICK));
    ui.painter().rect(square, if round { TICK / 2.0 } else { 5.0 }, fill, edge, egui::StrokeKind::Inside);
    if on && round {
        ui.painter().circle_filled(c, 4.0, Color32::WHITE);
    } else if on {
        let tick = [(-4.6, 0.3), (-1.4, 3.5), (4.8, -3.4)].map(|(x, y)| c + vec2(x, y));
        ui.painter().add(egui::Shape::line(tick.to_vec(), Stroke::new(2.2_f32, Color32::WHITE)));
    }
}

/// The line and the band along the edge of a panel of this colour.
pub fn deep(ctx: &egui::Context, fill: Color32) -> Color32 {
    mix(fill, Color32::BLACK, if ctx.style().visuals.dark_mode { 0.45 } else { 0.25 })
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

/// A button in a colour of its own, with white text.
pub fn colored(ui: &mut Ui, enabled: bool, fill: Color32, text: egui::RichText, size: egui::Vec2) -> egui::Response {
    ui.add_enabled(enabled, egui::Button::new(text.color(Color32::WHITE)).fill(fill).min_size(size))
}
