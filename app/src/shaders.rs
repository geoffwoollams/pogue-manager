//! Shaders that some stations' games made, for the others with the same graphics card and driver: which stations give theirs.
use crate::dialogs::{megabytes, para, After};
use crate::fonts::Weight;
use crate::{theme, App};
use eframe::egui::{self, RichText, Ui};
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::owner::{Stock, View};
use std::collections::HashMap;
use std::sync::Arc;

/// What each station is to have, as long as nothing changes.
#[derive(Default)]
pub struct Handed {
    changes: u64,
    of: HashMap<Public, Arc<Vec<Stock>>>,
}

/// Its Pogue knows of this.
fn shares(v: &View) -> bool {
    v.status.as_ref().and_then(|s| s.shaders.as_ref()).is_some_and(|s| s.version == pogue_arcade_protocol::SHADERS)
}

impl App {
    /// The shaders that fit a station.
    pub(crate) fn shaders_for(&mut self, key: &Public) -> Arc<Vec<Stock>> {
        let changes = self.console.shaders_changed();
        if self.handed.changes != changes {
            self.handed = Handed { changes, of: HashMap::new() };
        }
        self.handed.of.entry(*key).or_insert_with(|| Arc::new(self.console.shaders_for(key))).clone()
    }

    pub(crate) fn shaders_dialog(&mut self, ui: &mut Ui) -> After {
        ui.label(RichText::new(t!("Shared shaders")).title().size(theme::HEADING));
        para(ui, RichText::new(t!("The first time a game shows something new, the computer has to prepare it for its graphics card, and the game may stutter. Stations with the same card and driver can use what one of them has prepared.")).color(theme::dim(ui)));
        para(ui, RichText::new(t!("Tick the stations that others may take it from. One or two of each kind are enough. Choose ones you keep an eye on: somebody who tampers with a game there could reach the other stations this way.")).color(theme::dim(ui)));
        ui.add_space(6.0);
        let all = self.console.shaders();
        let height = (ui.ctx().screen_rect().height() - 420.0).max(120.0);
        let mut change = None;
        egui::ScrollArea::vertical().id_salt("shaders").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            for a in &all {
                let mut members: Vec<(&View, bool)> = self.stations.iter().filter_map(|v| Some((v, a.members.iter().find(|m| m.key == v.key)?.gives))).collect();
                if members.is_empty() {
                    continue;
                }
                members.sort_by_key(|m| self.stations.iter().position(|v| v.key == m.0.key));
                ui.label(RichText::new(if a.card.is_empty() { t!("Unknown graphics card") } else { a.card.as_str() }).bold());
                let driver = (!a.driver.is_empty()).then(|| t!("Driver {version}", version = a.driver));
                let there = if a.games == 0 { t!("Nothing yet").to_string() } else { tn!(a.games as u64, "For {n} game, {size}", "For {n} games, {size}", size = megabytes(a.size)) };
                for s in driver.into_iter().chain([there]) {
                    ui.label(RichText::new(s).size(theme::NOTE).color(theme::dim(ui)));
                }
                ui.horizontal_wrapped(|ui| {
                    for (v, gives) in members {
                        let mut on = gives;
                        if theme::check(ui, &mut on, &v.name).changed() {
                            change = Some((v.key, on));
                        }
                    }
                });
                ui.add_space(8.0);
            }
        });
        let old: Vec<&str> = self.stations.iter().filter(|v| v.status.is_some() && !shares(v)).map(|v| v.name.as_str()).collect();
        if all.is_empty() && old.is_empty() {
            ui.label(RichText::new(t!("No station has said yet which graphics card it has.")).color(theme::dim(ui)));
        }
        if !old.is_empty() {
            para(ui, RichText::new(t!("Update Pogue there first: {names}", names = old.join(", "))).color(theme::warn(ui)));
        }
        if let Some((key, on)) = change {
            self.console.take_shaders_from(&key, on);
        }
        para(ui, RichText::new(t!("After an update of the graphics driver, what was prepared before is thrown away by itself, and is shared again once one of the ticked stations has prepared it anew.")).size(theme::NOTE).color(theme::dim(ui)));
        para(ui, RichText::new(t!("When you untick a station, what the others took from it is thrown away there too.")).size(theme::NOTE).color(theme::dim(ui)));
        ui.add_space(8.0);
        if ui.button(t!("Close")).clicked() { After::Close } else { After::Stay }
    }
}
