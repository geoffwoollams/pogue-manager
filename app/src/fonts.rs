//! The typeface, Inter (SIL Open Font License, fonts/OFL.txt), built in, in a weight for each role. Chinese, Japanese and
//! Korean are drawn with the system's own font for them.
use crate::i18n::Language;
use eframe::egui::{self, FontFamily, RichText};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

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

/// Loads what the language shown needs. False when the computer has no font for it: it is shown in English then.
pub fn setup(ctx: &egui::Context) -> bool {
    let mut fonts = egui::FontDefinitions::default();
    let lang = crate::i18n::current();
    let mut extra = None;
    if lang.cjk {
        extra = system_font(lang).and_then(|(file, index)| {
            let mut d = egui::FontData::from_owned(std::fs::read(file).ok()?);
            d.index = index & 0xffff;
            fonts.font_data.insert("cjk".into(), Arc::new(d));
            Some("cjk".to_string())
        });
    }
    let mut extra: Vec<String> = extra.into_iter().collect();
    let readable = !lang.cjk || !extra.is_empty();
    for (i, (file, index)) in names().files.iter().enumerate() {
        if let Ok(b) = std::fs::read(file) {
            let mut d = egui::FontData::from_owned(b);
            d.index = *index;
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
    files: Vec<(String, u32)>,
    looked: usize,
}
/// No more of the computer's fonts than this, nor more searches for one.
const MOST_FILES: usize = 6;
const MOST_LOOKS: usize = 40;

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
    for c in text.chars().filter(|c| *c >= '\u{250}' && !c.is_whitespace()) {
        if n.seen.len() < 20_000 && n.seen.insert(c) && !ctx.fonts(|f| f.has_glyph(&egui::FontId::default(), c)) {
            n.missing.push(c);
            ctx.request_repaint();
        }
    }
}

/// Finds fonts for what is missing. Called where nothing is being drawn.
pub fn find(ctx: &egui::Context) {
    let (missing, mut looked) = {
        let mut n = names();
        (std::mem::take(&mut n.missing), n.looked)
    };
    let mut new = false;
    // one of each block of characters: a font that has it has its neighbours
    let mut blocks = HashSet::new();
    for c in missing.into_iter().filter(|c| blocks.insert(*c as u32 >> 8)) {
        if looked >= MOST_LOOKS || names().files.len() >= MOST_FILES {
            break;
        }
        looked += 1;
        let Ok(o) = std::process::Command::new("fc-list").args([&format!(":charset={:x}:color=false:slant=0", c as u32), "--format", "%{file}\t%{index}\t%{weight}\t%{fullname}\n"]).output() else { break };
        let out = String::from_utf8_lossy(&o.stdout).to_string();
        let all = out.lines().filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            // faces of a collection only, not the named cuts of a variable font
            let index = f.get(1)?.parse::<u32>().ok()? & 0xffff;
            let sans = f.get(3)?.contains("Sans") && !f[3].contains("Mono");
            Some((!sans, f.get(2)?.parse::<f32>().ok().map_or(999, |w| (w - 80.0).abs() as u32), f[0].to_string(), index))
        });
        if let Some((_, _, file, index)) = all.min() {
            let mut n = names();
            if !n.files.contains(&(file.clone(), index)) {
                n.files.push((file, index));
                new = true;
            }
        }
    }
    names().looked = looked;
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
