//! The windows in every language.
#[path = "../../protocol/tests/left/mod.rs"]
mod left;
use eframe::egui;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use pogue_manager::i18n::{tr, LANGUAGES};

#[test]
fn buttons_stand_beside_each_other() {
    for l in LANGUAGES {
        let d = left::temp("pogue-manager-lang-").join(format!("pogue-manager-lang-{}-{}", std::process::id(), l.code));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        std::fs::write(d.join("app/settings.json"), format!(r#"{{"language":"{}","sound":false}}"#, l.code)).unwrap();
        let (folder, from) = (d.join("app"), d.join("net").display().to_string());
        let mut app: Option<pogue_manager::App> = None;
        let mut h = Harness::builder().with_size(egui::vec2(1180.0, 760.0)).build(move |ctx| match &mut app {
            Some(a) => a.show(ctx),
            None => app = Some(pogue_manager::App::with(ctx, &folder, Some(from.clone()), Some(from.clone())).unwrap()),
        });
        h.run_steps(4);
        h.query_all_by_label(tr("Add a station")).last().unwrap().click();
        h.run_steps(4);
        let rects: Vec<_> = ["Add", "Cancel", "Set up many at once…"].map(|b| (b, h.query_all_by_label(tr(b)).last().unwrap_or_else(|| panic!("{}: {b}", l.code)).bounding_box().expect("a place"))).into();
        for (i, (a, x)) in rects.iter().enumerate() {
            for (b, y) in &rects[..i] {
                assert!((x.x1 <= y.x0 || y.x1 <= x.x0 || x.y1 <= y.y0 || y.y1 <= x.y0), "{}: {a:?} and {b:?}: {x:?} {y:?}", l.code);
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
