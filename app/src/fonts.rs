//! The typeface, Inter (SIL Open Font License, fonts/OFL.txt), built in, in a weight for each role. Chinese, Japanese and
//! Korean are drawn with the system's own font for them.
use crate::i18n::Language;
use eframe::egui::{self, FontFamily, RichText};
use std::sync::Arc;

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
    let readable = !lang.cjk || extra.is_some();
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
