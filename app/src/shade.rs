//! Shading: buttons get a soft vertical gradient (lighter at the top, a little darker at the bottom) instead of a flat
//! fill. egui draws buttons flat, so once a frame is laid out the rounded
//! rectangles filled with a button colour are given a gradient texture, which the fill colour tints.
use crate::theme::mix;
use eframe::egui::{self, epaint, Color32, Rect, TextureHandle};
use std::sync::Arc;

/// The fills of buttons drawn with colours of their own this frame (the green and red ones), besides the style's.
const EXTRA: &str = "shade_button_fills";

/// A white-to-grey gradient, top to bottom, that a button's fill multiplies.
pub fn texture(ctx: &egui::Context) -> TextureHandle {
    let n = 32;
    let pixels = (0..n).map(|i| {
        let t = i as f32 / (n - 1) as f32;
        // flat over the top third, then easing down
        let t = ((t - 0.3) / 0.7).max(0.0);
        let g = (255.0 - 34.0 * t * t.sqrt()).round() as u8;
        Color32::from_gray(g)
    }).collect();
    let img = egui::ColorImage { size: [1, n], pixels };
    ctx.load_texture("button_shade", img, egui::TextureOptions::LINEAR)
}

/// Buttons drawn this frame in `fills` that aren't the style's own widget colours (the green and red ones) are shaded too.
pub fn also(ctx: &egui::Context, fills: &[Color32]) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<Color32>>(egui::Id::new(EXTRA)).extend_from_slice(fills));
}

/// Shade every button laid out this frame: called once everything is drawn.
pub fn buttons(ctx: &egui::Context, tex: &TextureHandle) {
    let style = ctx.style();
    let v = &style.visuals;
    let w = &v.widgets;
    let mut fills = vec![v.selection.bg_fill];
    for x in [&w.inactive, &w.hovered, &w.active, &w.open] {
        fills.push(x.weak_bg_fill);
        fills.push(x.bg_fill);
    }
    // the panels and windows are never mistaken for a button
    let never = [v.panel_fill, v.window_fill, v.extreme_bg_color, v.faint_bg_color, w.noninteractive.weak_bg_fill, w.noninteractive.bg_fill];
    fills.retain(|f| !never.contains(f));
    let own = ctx.data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<Vec<Color32>>(egui::Id::new(EXTRA))));
    fills.extend(&own);
    let brush = Arc::new(epaint::Brush { fill_texture_id: tex.id(), uv: Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)) });
    let dark = v.dark_mode;
    let layers: Vec<egui::LayerId> = ctx.memory(|m| m.layer_ids().collect());
    ctx.graphics_mut(|g| {
        for layer in layers {
            let Some(list) = g.get_mut(layer) else { continue };
            let n = list.all_entries().len();
            for i in 0..n {
                list.mutate_shape(egui::layers::ShapeIdx(i), |cs| {
                    let epaint::Shape::Rect(r) = &mut cs.shape else { return };
                    let (wd, h) = (r.rect.width(), r.rect.height());
                    // a button's size and rounding: not slider rails, scroll bars, text selections or panels
                    // (nor one with an outline, which can't be drawn with a texture)
                    if r.brush.is_some() || !r.stroke.is_empty() || r.blur_width > 0.0 || r.fill.a() != 255 || r.corner_radius == egui::CornerRadius::ZERO
                        || !(12.0..=60.0).contains(&h) || wd < 14.0 || !fills.contains(&r.fill) {
                        return;
                    }
                    // a touch lighter, so the gradient darkens toward the foot rather than the whole button;
                    // coloured ones carry white text and stay as they are
                    r.fill = mix(r.fill, Color32::WHITE, if dark || own.contains(&r.fill) { 0.07 } else { 0.35 });
                    r.brush = Some(brush.clone());
                });
            }
        }
    });
}
