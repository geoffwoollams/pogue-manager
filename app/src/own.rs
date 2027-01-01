//! The owner's own files that consoles' games need: kept here, and handed to the stations with the others. What a file is, the
//! station's own check says.
use crate::theme::Listed;
use crate::dialogs::{megabytes, para, After};
use crate::fonts::Weight;
use crate::library::{self, Trouble};
use crate::station::cell;
use crate::updates::hex;
use crate::{theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{FileKind, SharedFile};
use pogue_arcade_protocol::owner::{Link, Stock, View};
use pogue_arcade_protocol::update::{free, sha256};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

const LARGEST: u64 = 1 << 30;
const MOST: usize = 100;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Own {
    pub sha256: String,
    pub size: u64,
    pub console: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Kept {
    files: Vec<Own>,
    /// The keys of the stations that get them; None: all.
    to: Option<BTreeSet<String>>,
}

type Taken = Result<Vec<Own>, Trouble>;

pub struct OwnFiles {
    dir: PathBuf,
    kept: Kept,
    taking: Option<Receiver<Option<Taken>>>,
    /// The console that the next file is for.
    console: String,
    said: Option<String>,
}

/// A name that a station takes: plain letters, and no path.
pub(crate) fn plain(name: &str) -> String {
    let n: String = name.chars().map(|c| if (' '..='~').contains(&c) && !"/\\".contains(c) { c } else { '_' }).take(100).collect();
    if n.trim_matches(['.', ' ']).is_empty() { "file".into() } else { n }
}

/// Copies a file into the folder, under its SHA-256.
fn take(dir: &Path, console: &str, file: &Path) -> Result<Own, String> {
    let m = file.metadata().map_err(|e| e.to_string())?;
    if !m.is_file() || m.len() == 0 || m.len() > LARGEST {
        return Err(t!("it isn't such a file").into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if free(dir) < m.len() + crate::games::SPARE {
        return Err(t!("there isn't enough room on its disk").into());
    }
    let part = dir.join("new");
    let copy = || -> std::io::Result<Own> {
        let _ = std::fs::remove_file(&part);
        let mut to = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
        std::io::copy(&mut std::io::Read::take(std::fs::File::open(file)?, LARGEST), &mut to)?;
        to.sync_all()?;
        let (sha256, size) = sha256(&part)?;
        std::fs::rename(&part, dir.join(&sha256))?;
        Ok(Own { sha256, size, console: console.into(), name: plain(&file.file_name().unwrap_or_default().to_string_lossy()) })
    };
    copy().map_err(|e| {
        let _ = std::fs::remove_file(&part);
        e.to_string()
    })
}

impl OwnFiles {
    pub fn open(dir: PathBuf) -> OwnFiles {
        let kept = std::fs::read(dir.join("own.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        OwnFiles { dir, kept, taking: None, console: "ps2".into(), said: None }
    }
    /// Files are being copied, or chosen.
    pub fn busy(&self) -> bool {
        self.taking.is_some()
    }

    fn save(&self) {
        let (file, new) = (self.dir.join("own.json"), self.dir.join("own.new"));
        let r = std::fs::create_dir_all(&self.dir).and_then(|_| serde_json::to_vec(&self.kept).map_err(std::io::Error::from)).and_then(|b| std::fs::write(&new, b)).and_then(|_| std::fs::rename(&new, &file));
        if let Err(e) = r {
            eprintln!("pogue-manager: {}: {e}", file.display());
        }
    }

    fn is_for(&self, key: &Public) -> bool {
        self.kept.to.as_ref().is_none_or(|t| t.contains(&hex(key)))
    }

    /// Those that this station gets.
    pub fn stock(&self, key: &Public) -> Vec<Stock> {
        self.kept.files.iter().filter(|_| self.is_for(key)).map(|f| Stock {
            file: SharedFile { sha256: f.sha256.clone(), size: f.size, name: format!("{}/{}", f.console, f.name), version: String::new(), kind: FileKind::Own },
            path: self.dir.join(&f.sha256),
        }).collect()
    }

    pub(crate) fn add(&mut self, new: Vec<Own>) {
        if new.is_empty() {
            return;
        }
        for f in new {
            self.kept.files.retain(|o| o.sha256 != f.sha256);
            self.kept.files.push(f);
        }
        // the oldest make room, and their copies go with them
        let more = self.kept.files.len().saturating_sub(MOST);
        for f in self.kept.files.drain(..more) {
            let _ = std::fs::remove_file(self.dir.join(&f.sha256));
        }
        self.save();
    }

    /// What became of the files that were being copied.
    pub fn hear(&mut self) {
        let Some(r) = self.taking.as_ref().map(|t| t.try_recv()).filter(|r| !matches!(r, Err(TryRecvError::Empty))) else { return };
        self.taking = None;
        self.said = None;
        match r {
            Ok(Some(Ok(new))) if new.is_empty() => self.said = Some(t!("Pogue on this computer has none.").into()),
            Ok(Some(Ok(new))) => self.add(new),
            Ok(Some(Err(e))) => self.said = Some(e.text()),
            _ => {}
        }
    }
}

/// How a station is with these files, and whether that is all right.
fn state(v: &View, files: &[Own]) -> (String, bool) {
    let Some(f) = v.status.as_ref().and_then(|s| s.files.as_ref()).filter(|_| v.takes_files()) else { return (t!("Update Pogue there first").into(), false) };
    let wrong: Vec<&str> = files.iter().filter(|o| f.failed.iter().any(|x| x.title == format!("{}/{}", o.console, o.name))).map(|o| o.name.as_str()).collect();
    if !wrong.is_empty() {
        return (t!("It doesn't recognise {file}", file = wrong.join(", ")), false);
    }
    if f.own.is_empty() {
        return (t!("Nothing yet").into(), true);
    }
    (f.own.iter().map(|o| format!("{} {}", crate::station::kind(&o.console), o.title)).collect::<Vec<_>>().join(", "), true)
}

impl App {
    pub(crate) fn own_dialog(&mut self, ui: &mut Ui) -> After {
        let ctx = ui.ctx().clone();
        self.own.hear();
        ui.label(RichText::new(t!("Console files")).title().size(theme::HEADING));
        para(ui, RichText::new(t!("Some consoles' games need files of the console itself, such as its BIOS. Add your own here, and the stations get them. Each station checks them before it uses them.")).color(theme::dim(ui)));
        ui.add_space(6.0);
        let mut gone = None;
        if self.own.kept.files.is_empty() {
            ui.label(RichText::new(t!("Nothing yet")).color(theme::dim(ui)));
        }
        egui::ScrollArea::vertical().id_salt("own").max_height(150.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().interact_size.y = theme::ROW;
            for (n, f) in self.own.kept.files.iter().enumerate() {
                ui.horizontal(|ui| {
                    cell(ui, 160.0, RichText::new(crate::station::kind(&f.console)));
                    cell(ui, 280.0, RichText::new(&f.name));
                    cell(ui, 80.0, RichText::new(megabytes(f.size)).color(theme::dim(ui)));
                    if ui.small_button("×").on_hover_text(t!("Take it off this list. Stations that have it keep it.")).clicked() {
                        gone = Some(n);
                    }
                });
            }
        });
        if let Some(n) = gone {
            let f = self.own.kept.files.remove(n);
            let _ = std::fs::remove_file(self.own.dir.join(&f.sha256));
            self.own.save();
        }
        ui.add_space(4.0);
        let idle = self.own.taking.is_none();
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("console").width(150.0).selected_text(crate::station::kind(&self.own.console)).list(ui, |ui| {
                for c in crate::updates::consoles() {
                    ui.selectable_value(&mut self.own.console, c.into(), crate::station::kind(c));
                }
            });
            if ui.add_enabled(idle, egui::Button::new(t!("Choose a file…"))).clicked() {
                let (dir, console, ctx) = (self.own.dir.clone(), self.own.console.clone(), ctx.clone());
                self.own.taking = Some(crate::later(move || {
                    let r = rfd::FileDialog::new().pick_files().map(|all| all.iter().map(|f| take(&dir, &console, f).map_err(Trouble::Other)).collect());
                    ctx.request_repaint();
                    r
                }));
            }
            if ui.add_enabled(idle, egui::Button::new(t!("Take them from Pogue on this computer"))).clicked() {
                let (dir, pogue, ctx) = (self.own.dir.clone(), self.library.pogue(), ctx.clone());
                self.own.taking = Some(crate::later(move || {
                    let r = library::console_files(&pogue).and_then(|all| all.iter().map(|(c, f)| take(&dir, c, f).map_err(Trouble::Other)).collect());
                    ctx.request_repaint();
                    Some(r)
                }));
            }
            if !idle {
                crate::shade::turning(ui);
            }
        });
        if let Some(said) = &self.own.said {
            para(ui, RichText::new(said).color(theme::warn(ui)));
        }
        ui.add_space(8.0);
        let mut to = self.own.kept.to.clone();
        ui.horizontal(|ui| {
            if ui.radio(to.is_none(), t!("For all stations")).clicked() {
                to = None;
            }
            if ui.radio(to.is_some(), t!("Only for those I tick")).clicked() && to.is_none() {
                to = Some(self.stations.iter().map(|v| hex(&v.key)).collect());
            }
        });
        let height = (ctx.screen_rect().height() - 560.0).max(100.0);
        egui::ScrollArea::vertical().id_salt("own stations").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().interact_size.y = theme::ROW;
            for v in &self.stations {
                ui.horizontal(|ui| {
                    match &mut to {
                        Some(to) => {
                            let k = hex(&v.key);
                            let mut on = to.contains(&k);
                            ui.allocate_ui_with_layout(egui::vec2(190.0, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.set_min_width(190.0);
                                if theme::check(ui, &mut on, &v.name).changed() {
                                    if on { to.insert(k) } else { to.remove(&k) };
                                }
                            });
                        }
                        None => cell(ui, 190.0, RichText::new(&v.name)),
                    }
                    let (text, good) = if v.link == Link::Connected { state(v, &self.own.kept.files) } else { (crate::tile::says(crate::kind(v)).into(), true) };
                    cell(ui, 330.0, RichText::new(&text).color(if good { theme::dim(ui) } else { theme::warn(ui) }));
                });
            }
        });
        if to != self.own.kept.to {
            self.own.kept.to = to;
            self.own.save();
        }
        ui.add_space(8.0);
        if ui.button(t!("Close")).clicked() { After::Close } else { After::Stay }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_copies() {
        assert_eq!([plain("a/b\\c"), plain(".."), plain("é.bin"), plain("one.bin")], ["a_b_c", "file", "_.bin", "one.bin"]);
        let d = std::env::temp_dir().join(format!("pogue-manager-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("made up.bin"), "for tests").unwrap();
        let mut o = OwnFiles::open(d.join("own"));
        let f = take(&o.dir, "ps2", &d.join("made up.bin")).unwrap();
        assert!(take(&o.dir, "ps2", &d).is_err() && take(&o.dir, "ps2", &d.join("none")).is_err());
        o.add(vec![f.clone(), f]);
        let mut o = OwnFiles::open(d.join("own"));
        let s = o.stock(&[1; 32]);
        assert_eq!((s.len(), s[0].file.name.as_str(), std::fs::read(&s[0].path).unwrap().as_slice()), (1, "ps2/made up.bin", &b"for tests"[..]));
        // more than it keeps: the newest stay, and nothing is left of the others
        let first = s[0].path.clone();
        let many: Vec<Own> = (0..MOST).map(|n| Own { sha256: format!("{n:064}"), size: 1, console: "ps2".into(), name: format!("{n}.bin") }).collect();
        many.iter().for_each(|f| std::fs::write(o.dir.join(&f.sha256), "x").unwrap());
        o.add(many);
        assert!(o.kept.files.len() == MOST && o.kept.files[MOST - 1].name == format!("{}.bin", MOST - 1) && !first.exists() && o.dir.join(format!("{:064}", 0)).exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
