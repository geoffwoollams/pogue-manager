//! The typeface, Onest (SIL Open Font License, fonts/OFL.txt), built in, in a weight for each role.
//!
//! The app's text in scripts Onest hasn't is drawn with Noto Sans (also OFL, fonts/noto/OFL.txt), built in too, with the letters
//! of the translations only (scripts/fonts.py): regular for body text, bold for the other roles. What stations send can have
//! any character: the system's own fonts are there for it.
use crate::i18n::Language;
use eframe::egui::{self, FontFamily, RichText};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

const WEIGHTS: [(&str, &[u8]); 4] = [
    ("regular", include_bytes!("../fonts/Onest-Regular.ttf")),
    ("medium", include_bytes!("../fonts/Onest-Medium.ttf")),
    ("strong", include_bytes!("../fonts/Onest-SemiBold.ttf")),
    ("title", include_bytes!("../fonts/Onest-Bold.ttf")),
];

macro_rules! noto {
    ($code:literal, $kind:literal) => {
        ($code, include_bytes!(concat!("../fonts/noto/", $code, "-Regular.", $kind)), include_bytes!(concat!("../fonts/noto/", $code, "-Bold.", $kind)))
    };
}
/// For each language Onest hasn't the letters of: regular and bold.
const NOTO: [(&str, &[u8], &[u8]); 7] =
    [noto!("zh-CN", "otf"), noto!("zh-TW", "otf"), noto!("ja", "otf"), noto!("ko", "otf"), noto!("hi", "ttf"), noto!("th", "ttf"), noto!("ar", "ttf")];

/// A font file of the system that can draw the language, and the face in it.
fn system_font(l: &Language) -> Option<(String, u32)> {
    let lang = l.code.to_lowercase();
    let family = match l.code {
        "ja" => "Noto Sans CJK JP",
        "ko" => "Noto Sans CJK KR",
        "zh-TW" => "Noto Sans CJK TC",
        _ => "Noto Sans CJK SC",
    };
    let o = std::process::Command::new("fc-match").args(["-f", "%{lang}\t%{file}\t%{index}", &format!("{family}:style=Regular:lang={lang}")]).output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout).to_string();
    let f: Vec<&str> = t.split('\t').collect();
    // it always answers something, also when nothing on the computer has the characters
    (f.len() == 3 && f[0].to_lowercase().split('|').any(|x| x == lang)).then(|| (f[1].to_string(), f[2].parse().unwrap_or(0)))
}

/// A font's file, if it is one that can be drawn with: anything else would end the program.
fn load(file: &str, index: u32) -> Option<egui::FontData> {
    use ab_glyph::Font;
    let b = std::fs::read(file).ok()?;
    let good = ab_glyph::FontRef::try_from_slice_and_index(&b, index).is_ok_and(|f| f.units_per_em().is_some_and(|u| u > 0.0) && f.height_unscaled() > 0.0);
    let mut d = egui::FontData::from_owned(b);
    d.index = index;
    good.then_some(d)
}

/// Loads what the language shown needs.
pub fn setup(ctx: &egui::Context) {
    egui::epaint::text::shaping::set_right_to_left(crate::i18n::current().right_to_left());
    ctx.set_fonts(definitions(ctx));
    ctx.all_styles_mut(|s| {
        for (t, f) in [(egui::TextStyle::Button, "medium"), (egui::TextStyle::Heading, "title")] {
            if let Some(x) = s.text_styles.get_mut(&t) {
                x.family = FontFamily::Name(f.into());
            }
        }
    });
}

/// The system's font for a language, once it was asked for: the window doesn't wait for the answer, and has it from the
/// picture after it on.
fn cjk(ctx: &egui::Context, lang: &'static Language) -> Option<Arc<egui::FontData>> {
    let mut n = names();
    if let Some(known) = n.cjk.get(lang.code) {
        return known.clone();
    }
    // (asked once)
    n.cjk.insert(lang.code, None);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(d) = system_font(lang).and_then(|(file, index)| load(&file, index & 0xffff)) else { return };
        let mut n = names();
        n.cjk.insert(lang.code, Some(Arc::new(d)));
        n.new = true;
        drop(n);
        ctx.request_repaint();
    });
    None
}

fn definitions(ctx: &egui::Context) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let lang = crate::i18n::current();
    let mut extra = Vec::new();
    if let Some(d) = Some(lang).filter(|l| l.cjk).and_then(|l| cjk(ctx, l)) {
        fonts.font_data.insert("cjk".into(), d);
        extra.push("cjk".to_string());
    }
    for (i, (_, _, d)) in names().files.iter().enumerate() {
        fonts.font_data.insert(format!("names {i}"), d.clone());
        extra.push(format!("names {i}"));
    }
    // those of the language shown first: it says how a character of several of them looks
    let mut noto = NOTO.to_vec();
    noto.sort_by_key(|f| f.0 != lang.code);
    for (code, regular, bold) in &noto {
        fonts.font_data.insert(format!("{code}-regular"), Arc::new(egui::FontData::from_static(regular)));
        fonts.font_data.insert(format!("{code}-bold"), Arc::new(egui::FontData::from_static(bold)));
    }
    let after = |weight: &str| noto.iter().map(|f| format!("{}-{weight}", f.0)).chain(extra.clone()).collect::<Vec<_>>();
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (i, (name, data)) in WEIGHTS.into_iter().enumerate() {
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(data)));
        let chain = [name.to_string()].into_iter().chain(fallback.iter().cloned()).chain(after(if i == 0 { "regular" } else { "bold" })).collect();
        fonts.families.insert(if i == 0 { FontFamily::Proportional } else { FontFamily::Name(name.into()) }, chain);
    }
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.extend(after("regular"));
    }
    fonts
}

/// Fonts for what stations send, which can be in any script: names of players and games.
#[derive(Default)]
struct Names {
    /// Characters that were looked at.
    seen: HashSet<char>,
    /// Those that no font so far has.
    missing: Vec<char>,
    /// The one found last is the last. Each as it was read, which isn't done again for every change.
    files: Vec<(String, u32, Arc<egui::FontData>)>,
    /// Searches that may be made, and since when it is so many.
    looks: Option<(f64, Instant)>,
    /// Fonts are being looked for, on a thread of their own.
    looking: bool,
    /// Some were found that aren't drawn with yet.
    new: bool,
    /// The system's font for a language of many characters; None while it is asked for, and when there is none.
    cjk: std::collections::HashMap<&'static str, Option<Arc<egui::FontData>>>,
}
/// No more of the computer's fonts than this: the oldest goes. Nor more searches for one at once, and then one in so many seconds.
const MOST_FILES: usize = 8;
const MOST_LOOKS: f64 = 40.0;
const NEXT_LOOK: f64 = 10.0;

fn names() -> MutexGuard<'static, Names> {
    static NAMES: OnceLock<Mutex<Names>> = OnceLock::new();
    NAMES.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Sees that this text can be drawn, from the next frame on.
pub fn want(ctx: &egui::Context, text: &str) {
    // what the built-in fonts have for certain
    if text.chars().all(|c| c < '\u{250}') {
        return;
    }
    let mut n = names();
    if n.seen.len() > 20_000 {
        n.seen.clear();
    }
    for c in text.chars().filter(|c| *c >= '\u{250}' && !c.is_whitespace()) {
        if n.seen.insert(c) && !ctx.fonts(|f| f.has_glyph(&egui::FontId::default(), c)) {
            n.missing.push(c);
            ctx.request_repaint();
        }
    }
}

/// Draws with the fonts that were found, and has fonts looked for where some are missing: on a thread of their own, as asking
/// the system for one takes a while. All that one search finds come in one change. Called where nothing is being drawn.
pub fn find(ctx: &egui::Context) {
    let new = {
        let mut n = names();
        // (not while no search may be made: what is missing waits)
        let may = n.looks.is_none_or(|(left, since)| left + since.elapsed().as_secs_f64() / NEXT_LOOK >= 1.0);
        if !n.missing.is_empty() && !n.looking && may {
            n.looking = true;
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                look();
                let mut n = names();
                n.looking = false;
                if n.new {
                    ctx.request_repaint();
                }
            });
        }
        std::mem::take(&mut n.new)
    };
    if new {
        setup(ctx);
    }
}

fn look() {
    let (missing, mut looks) = {
        let mut n = names();
        let (left, since) = n.looks.unwrap_or((MOST_LOOKS, Instant::now()));
        (std::mem::take(&mut n.missing), (left + since.elapsed().as_secs_f64() / NEXT_LOOK).min(MOST_LOOKS))
    };
    // one of each block of characters: a font that has it has its neighbours
    let mut blocks = HashSet::new();
    let mut later = Vec::new();
    for c in missing.into_iter().filter(|c| blocks.insert(*c as u32 >> 8)) {
        if looks < 1.0 {
            later.push(c);
            continue;
        }
        looks -= 1.0;
        let Ok(o) = std::process::Command::new("fc-list").args([&format!(":charset={:x}:color=false:slant=0", c as u32), "--format", "%{file}\t%{index}\t%{weight}\t%{fullname}\t%{fontformat}\n"]).output() else { break };
        let out = String::from_utf8_lossy(&o.stdout).to_string();
        let all = out.lines().filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            // faces of a collection only, not the named cuts of a variable font
            let index = f.get(1)?.parse::<u32>().ok()? & 0xffff;
            if !matches!(*f.get(4)?, "TrueType" | "CFF") {
                return None;
            }
            let sans = f.get(3)?.contains("Sans") && !f[3].contains("Mono");
            Some((!sans, f.get(2)?.parse::<f32>().ok().map_or(999, |w| (w - 80.0).abs() as u32), f[0].to_string(), index))
        });
        let mut all: Vec<_> = all.collect();
        all.sort();
        if let Some((file, index, d)) = all.into_iter().take(5).find_map(|f| Some((f.2.clone(), f.3, load(&f.2, f.3)?))) {
            let mut n = names();
            if !n.files.iter().any(|x| x.0 == file && x.1 == index) {
                if n.files.len() >= MOST_FILES {
                    // what only that one had is looked for again when it is shown
                    n.files.remove(0);
                    n.seen.clear();
                }
                n.files.push((file, index, Arc::new(d)));
                n.new = true;
            }
        }
    }
    let mut n = names();
    n.looks = Some((looks, Instant::now()));
    n.missing.extend(later);
}

pub fn family(name: &'static str) -> FontFamily {
    FontFamily::Name(name.into())
}

pub trait Weight {
    fn bold(self) -> Self;
    fn title(self) -> Self;
}
impl Weight for RichText {
    fn bold(self) -> Self {
        self.strong().family(family("strong"))
    }
    fn title(self) -> Self {
        self.strong().family(family("title"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_translation_can_be_drawn() {
        use super::{egui, FontFamily, NOTO, WEIGHTS};
        use ab_glyph::Font;
        let own = |data: &'static [u8]| ab_glyph::FontRef::try_from_slice(data).unwrap();
        let shared = egui::FontDefinitions::default();
        let shared: Vec<_> = shared.families[&FontFamily::Proportional].iter().map(|n| ab_glyph::FontVec::try_from_vec(shared.font_data[n].font.to_vec()).unwrap()).collect();
        let mut lacking = Vec::new();
        for l in crate::i18n::LANGUAGES {
            for (role, onest) in WEIGHTS {
                let onest = own(onest);
                let noto = NOTO.iter().find(|f| f.0 == l.code).map(|f| own(if role == WEIGHTS[0].0 { f.1 } else { f.2 }));
                let has = |c: char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{2069}') || onest.glyph_id(c).0 != 0
                    || noto.as_ref().is_some_and(|f| f.glyph_id(c).0 != 0) || shared.iter().any(|f| f.glyph_id(c).0 != 0);
                let chars: std::collections::BTreeSet<char> = crate::i18n::texts(l).chain([l.name]).flat_map(str::chars).filter(|c| !has(*c)).collect();
                if !chars.is_empty() {
                    lacking.push(format!("{} {role}: {}", l.code, chars.iter().collect::<String>()));
                }
            }
        }
        assert!(lacking.is_empty(), "no built-in font has these (run scripts/fonts.py):\n{}", lacking.join("\n"));
    }

    #[test]
    fn only_fonts_that_can_be_drawn_with() {
        let f = std::env::temp_dir().join(format!("pogue-manager-font-{}", std::process::id()));
        let file = f.to_str().unwrap();
        let font = super::WEIGHTS[0].1;
        for (data, good) in [(font, true), (&font[..200], false), (b"\x01fcp a font of dots", false), (b"wOF2", false), (b"", false)] {
            std::fs::write(&f, data).unwrap();
            assert_eq!(super::load(file, 0).is_some(), good);
        }
        std::fs::write(&f, font).unwrap();
        assert!(super::load(file, 3).is_none() && super::load("/nonexistent", 0).is_none());
        let _ = std::fs::remove_file(f);
    }
}
