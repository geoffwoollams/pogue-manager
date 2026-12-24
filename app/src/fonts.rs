//! The typeface, Inter (SIL Open Font License, fonts/OFL.txt), built in, in a weight for each role. Chinese, Japanese and
//! Korean are drawn with the system's own font for them.
use crate::i18n::Language;
use eframe::egui::{self, FontFamily, RichText};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

const WEIGHTS: [(&str, &[u8]); 4] = [
    ("medium", include_bytes!("../fonts/Inter_18pt-Medium.ttf")),
    ("semibold", include_bytes!("../fonts/Inter_18pt-SemiBold.ttf")),
    ("bold", include_bytes!("../fonts/Inter_18pt-Bold.ttf")),
    ("title", include_bytes!("../fonts/Inter_24pt-Bold.ttf")),
];

/// A font file that can draw the language, and the face in it.
fn system_font(l: &Language) -> Option<(String, u32)> {
    let lang = l.code.to_lowercase();
    let family = match l.code {
        "ja" => "Noto Sans CJK JP",
        "ko" => "Noto Sans CJK KR",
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

/// Loads what the language shown needs. False when the computer has no font for it: it is shown in English then.
pub fn setup(ctx: &egui::Context) -> bool {
    let mut fonts = egui::FontDefinitions::default();
    let lang = crate::i18n::current();
    let mut extra = None;
    if lang.cjk {
        extra = system_font(lang).and_then(|(file, index)| {
            let d = load(&file, index & 0xffff)?;
            fonts.font_data.insert("cjk".into(), Arc::new(d));
            Some("cjk".to_string())
        });
    }
    let mut extra: Vec<String> = extra.into_iter().collect();
    let readable = !lang.cjk || !extra.is_empty();
    for (i, (file, index)) in names().files.iter().enumerate() {
        if let Some(d) = load(file, *index) {
            fonts.font_data.insert(format!("names {i}"), Arc::new(d));
            extra.push(format!("names {i}"));
        }
    }
    crate::i18n::show_english(!readable);
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (i, (name, data)) in WEIGHTS.into_iter().enumerate() {
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(data)));
        let chain = [name.to_string()].into_iter().chain(fallback.iter().cloned()).chain(extra.clone()).collect();
        fonts.families.insert(if i == 0 { FontFamily::Proportional } else { FontFamily::Name(name.into()) }, chain);
    }
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        for (t, f) in [(egui::TextStyle::Button, "semibold"), (egui::TextStyle::Heading, "title")] {
            if let Some(x) = s.text_styles.get_mut(&t) {
                x.family = FontFamily::Name(f.into());
            }
        }
    });
    readable
}

/// Fonts for what stations send, which can be in any script: names of players and games.
#[derive(Default)]
struct Names {
    /// Characters that were looked at.
    seen: HashSet<char>,
    /// Those that no font so far has.
    missing: Vec<char>,
    /// The one found last is the last.
    files: Vec<(String, u32)>,
    /// Searches that may be made, and since when it is so many.
    looks: Option<(f64, Instant)>,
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

/// Finds fonts for what is missing. Called where nothing is being drawn.
pub fn find(ctx: &egui::Context) {
    let (missing, mut looks) = {
        let mut n = names();
        if n.missing.is_empty() {
            return;
        }
        let (left, since) = n.looks.unwrap_or((MOST_LOOKS, Instant::now()));
        (std::mem::take(&mut n.missing), (left + since.elapsed().as_secs_f64() / NEXT_LOOK).min(MOST_LOOKS))
    };
    let mut new = false;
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
        if let Some((_, _, file, index)) = all.into_iter().take(5).find(|f| load(&f.2, f.3).is_some()) {
            let mut n = names();
            if !n.files.contains(&(file.clone(), index)) {
                if n.files.len() >= MOST_FILES {
                    // what only that one had is looked for again when it is shown
                    n.files.remove(0);
                    n.seen.clear();
                }
                n.files.push((file, index));
                new = true;
            }
        }
    }
    {
        let mut n = names();
        n.looks = Some((looks, Instant::now()));
        n.missing.extend(later);
    }
    if new {
        setup(ctx);
    }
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
        self.strong().family(family("bold"))
    }
    fn title(self) -> Self {
        self.strong().family(family("title"))
    }
}

#[cfg(test)]
mod tests {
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
