//! In which order the stations are shown.
use crate::{kind, natural, unlimited, Kind};
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::owner::View;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::time::Duration;

/// So long after the pointer moved over them the stations stay where they are: nobody clicks one that has just taken another's place.
pub const STILL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum By {
    Name,
    /// The least first.
    Time,
    /// Those first that somebody should look at, and the free ones last.
    State,
    Player,
    Game,
}
impl By {
    pub const ALL: [By; 5] = [By::Name, By::Time, By::State, By::Player, By::Game];

    pub fn id(self) -> &'static str {
        match self {
            By::Name => "name",
            By::Time => "time",
            By::State => "state",
            By::Player => "player",
            By::Game => "game",
        }
    }
    pub fn text(self) -> &'static str {
        match self {
            By::Name => t!("Name"),
            By::Time => t!("Time left"),
            By::State => t!("State"),
            By::Player => t!("Player"),
            By::Game => t!("Game"),
        }
    }
}

/// As it is kept in the settings.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Order {
    by: String,
    pub back: bool,
}
impl Order {
    pub fn new(by: By, back: bool) -> Order {
        Order { by: by.id().into(), back }
    }
    pub fn by(&self) -> By {
        By::ALL.into_iter().find(|b| b.id() == self.by).unwrap_or(By::Name)
    }

    /// The places of `all`, one after the other. `person`: who is there, by the name the desk shows.
    /// Stations that have nothing of the kind come last either way, and those that are alike go by their names.
    pub fn of(&self, all: &[View], person: impl Fn(&View) -> Option<String>) -> Vec<usize> {
        let by = self.by();
        let mut keyed: Vec<_> = all.iter().enumerate().map(|(i, v)| (key(by, v, &person), (natural(&v.name), v.key), i)).collect();
        keyed.sort_by(|(a, x, _), (b, y, _)| match (a, b) {
            (Some(a), Some(b)) => if self.back { b.cmp(a) } else { a.cmp(b) },
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }.then_with(|| if self.back && by == By::Name { y.cmp(x) } else { x.cmp(y) }));
        keyed.into_iter().map(|k| k.2).collect()
    }
}

type Key = (u64, Vec<(u64, String)>);

fn key(by: By, v: &View, person: &impl Fn(&View) -> Option<String>) -> Option<Key> {
    let s = v.status.as_ref().filter(|s| s.session.is_some());
    let words = |t: &str| Some((0, natural(t))).filter(|_| !t.is_empty());
    match by {
        By::Name => None,
        By::Time => s.map(|_| (if unlimited(v) { u64::MAX } else { v.left_secs }, vec![])),
        By::State => Some((match kind(v) {
            Kind::NotReady => 0,
            Kind::Restarted => 1,
            Kind::TimeUp => 2,
            Kind::Soon => 3,
            Kind::Refused => 4,
            Kind::Gone => 5,
            Kind::Looking => 6,
            Kind::Locked => 7,
            Kind::Preparing => 8,
            Kind::Playing => 9,
            Kind::Free => 10,
        }, vec![])),
        By::Player => s.and_then(|_| person(v)).and_then(|p| words(&p)),
        By::Game => s.and_then(|s| s.game.as_deref()).and_then(words),
    }
}

/// What was shown goes on as it was, but for stations that came or went.
pub fn keep(before: &[Public], now: Vec<Public>) -> Vec<Public> {
    let mut out: Vec<Public> = before.iter().filter(|k| now.contains(k)).copied().collect();
    out.extend(now.into_iter().filter(|k| !before.contains(k)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pogue_arcade_protocol::owner::Link;
    use serde_json::json;

    fn view(n: u8, name: &str, state: &str, left: u64, game: &str) -> View {
        let session = (state != "free").then(|| json!({ "id": name, "given_secs": 1800, "age_secs": 60, "idle_secs": 0 }));
        let status = json!({
            "protocol": 1, "name": name, "version": "1", "state": state, "left_secs": left, "unlimited": left == u64::MAX, "session": session, "previous": null,
            "game": Some(game).filter(|g| !g.is_empty()), "now": { "start": "", "ms": 0 },
        });
        View {
            key: [n; 32], name: name.into(), addr: None, link: Link::Connected, status: Some(serde_json::from_value(status).unwrap()), left_secs: left, silent: None, waiting: false, parts: None, sending: false,
            refused: None, games: None, settings: None, sending_games: false, games_refused: None, sending_files: false, files_refused: None,
        }
    }

    #[test]
    fn stations_in_order() {
        let all = [
            view(1, "PC 10", "playing", 900, "Chips"),
            view(2, "PC 2", "free", 0, ""),
            view(3, "PC 3", "playing", u64::MAX, "bubbles"),
            view(4, "PC 4", "time_up", 0, ""),
            view(5, "PC 1", "free", 0, ""),
            view(6, "PC 6", "playing", 60, "Chips"),
        ];
        let person = |v: &View| (v.name != "PC 4").then(|| format!("Player {}", 100 - v.key[0]));
        let of = |by, back| Order::new(by, back).of(&all, person).into_iter().map(|i| all[i].name.trim_start_matches("PC ")).collect::<Vec<_>>().join(" ");
        assert_eq!(of(By::Name, false), "1 2 3 4 6 10");
        assert_eq!(of(By::Name, true), "10 6 4 3 2 1");
        assert_eq!(of(By::Time, false), "4 6 10 3 1 2");
        assert_eq!(of(By::Time, true), "3 10 6 4 1 2");
        assert_eq!(of(By::State, false), "4 6 3 10 1 2");
        assert_eq!(of(By::State, true), "1 2 3 10 6 4");
        assert_eq!(of(By::Player, false), "6 3 10 1 2 4");
        assert_eq!(of(By::Game, false), "3 6 10 1 2 4");
        assert_eq!(serde_json::from_str::<Order>(r#"{"by":"moon"}"#).unwrap().by(), By::Name);
        assert_eq!(keep(&[[1; 32], [2; 32], [3; 32]], vec![[4; 32], [3; 32], [1; 32]]), vec![[1; 32], [3; 32], [4; 32]]);
    }
}
