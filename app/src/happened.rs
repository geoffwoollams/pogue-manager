//! Everything that happened at the stations, the newest first: who started what, who invited whom, and what was done from here.
use crate::theme::{Listed, Roomy};
use crate::dialogs::{para, After, Dialog};
use crate::fonts::Weight;
use crate::log::field;
use crate::{clock, theme, App};
use chrono::{Local, NaiveDate, TimeZone};
use eframe::egui::{self, Color32, RichText, Ui};
use pogue_arcade_protocol::events::{Closed, What, FORMER};
use pogue_arcade_protocol::journal::{Entry, Journal};
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::owner::View;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The height of a line.
const LINE: f32 = 24.0;
/// So many lines are looked through for the station where a player was.
const BEFORE: usize = 3000;
/// The longest list of players or games to choose from: the search finds the others.
const MOST_NAMES: usize = 300;
/// The lines under the stations.
const LATEST: usize = 4;
/// While the log is full, or lines came elsewhere than at its end, an open list is made from the whole of it this often.
const WHOLE: Duration = Duration::from_secs(10);
/// So many lines are looked through at a time for a phone: the log is free for what happens in between.
const AT_A_TIME: usize = 10_000;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Group {
    Play,
    Together,
    Time,
    Stations,
    Desk,
    Customers,
}
impl Group {
    const ALL: [Group; 6] = [Group::Play, Group::Together, Group::Time, Group::Stations, Group::Desk, Group::Customers];
    fn name(self) -> &'static str {
        match self {
            Group::Play => t!("Games played"),
            Group::Together => t!("Playing together"),
            Group::Time => t!("Sessions and time"),
            Group::Stations => t!("The computers"),
            Group::Desk => t!("Done from the desk"),
            Group::Customers => t!("Customers and their saves"),
        }
    }
}

/// Its group, its icon and its colour.
fn look(w: &What) -> (Group, &'static str, Color32) {
    use What::*;
    let (g, i, c) = match w {
        Launched { .. } => (Group::Play, "▶", theme::GREEN),
        Ended { .. } => (Group::Play, "⏹", theme::GREY),
        Crashed { .. } | NotStarted { .. } => (Group::Play, "⚠", theme::RED),
        Invited { .. } => (Group::Together, "✉", theme::BLUE),
        Accepted { .. } | GameSent { .. } => (Group::Together, "✔", theme::GREEN),
        Declined { .. } | GameNotSent { .. } | Removed { .. } => (Group::Together, "✖", theme::RED),
        Expired { .. } | Withdrawn { .. } => (Group::Together, "✉", theme::GREY),
        LobbyOpened { .. } | Joined { .. } => (Group::Together, "👥", theme::BLUE),
        LobbyClosed { .. } | Left { .. } => (Group::Together, "👥", theme::GREY),
        SendingGame { .. } => (Group::Together, "⬆", theme::BLUE),
        Renamed { .. } => (Group::Together, "👤", theme::PURPLE),
        SessionBegan { .. } => (Group::Time, "⏱", theme::GREEN),
        TimeAdded { .. } | TimeSet { .. } | Unlimited => (Group::Time, "⏱", theme::BLUE),
        SessionReady => (Group::Time, "▶", theme::GREEN),
        SessionNotReady { .. } => (Group::Time, "⚠", theme::RED),
        ClosedByItself => (Group::Time, "⏹", theme::RED),
        GamesReady { failed, .. } => (Group::Stations, "✔", if failed.is_empty() { theme::GREEN } else { theme::AMBER }),
        TimeUp => (Group::Time, "⏱", theme::RED),
        SessionEnded => (Group::Time, "⏹", theme::GREY),
        Locked => (Group::Time, "🔒", theme::PURPLE),
        Unlocked => (Group::Time, "🔓", theme::PURPLE),
        Paused => (Group::Stations, "⏸", theme::GREY),
        Resumed => (Group::Stations, "▶", theme::GREY),
        Started | CameBack => (Group::Stations, "🖥", theme::GREEN),
        Stopped => (Group::Stations, "🖥", theme::GREY),
        WentAway => (Group::Stations, "🖥", theme::RED),
        WrongCode => (Group::Stations, "🔑", theme::RED),
        OwnerIn | OwnerOut => (Group::Stations, "🔑", theme::AMBER),
        Lost { .. } | Other { .. } => (Group::Stations, "?", theme::GREY),
        StationAdded => (Group::Desk, "➕", theme::GREEN),
        StationRemoved => (Group::Desk, "➖", theme::GREY),
        GameInstalled { .. } => (Group::Desk, "⬇", theme::GREEN),
        GameRemoved { .. } => (Group::Desk, "🗑", theme::GREY),
        GameClosed { how, .. } => (Group::Desk, "⏹", if *how == Closed::Not { theme::RED } else { theme::AMBER }),
        MessageSent => (Group::Desk, "💬", theme::BLUE),
        SettingsChanged { .. } | CodeChanged | NameChanged { .. } => (Group::Desk, "⚙", theme::BLUE),
        Updated => (Group::Desk, "⬇", theme::BLUE),
        CustomerCame | KeptAsCustomer => (Group::Customers, "👤", theme::GREEN),
        SavesSent { .. } => (Group::Customers, "⬆", theme::BLUE),
        SavesKept { .. } => (Group::Customers, "⬇", theme::GREEN),
        SavesTwice { .. } => (Group::Customers, "⚠", theme::AMBER),
        SavesNotKept { .. } => (Group::Customers, "⚠", theme::RED),
        LoggedIn => (Group::Time, "🔓", theme::GREEN),
        LoggedOff { .. } => (Group::Time, "⏹", theme::GREY),
        OnBreak => (Group::Time, "⏸", theme::PURPLE),
        BackFromBreak => (Group::Time, "▶", theme::PURPLE),
        CreditAdded { .. } | PassAdded { .. } | UnlimitedAdded { .. } => (Group::Customers, "➕", theme::GREEN),
        CreditTaken { .. } => (Group::Customers, "➖", theme::GREY),
        TooManyTries => (Group::Customers, "🔑", theme::RED),
        AccountMade { .. } => (Group::Customers, "👤", theme::BLUE),
        CutOff => (Group::Stations, "🖥", theme::RED),
    };
    (g, i, c)
}

/// The game it is about, and the other players.
fn about(w: &What) -> (&str, &[String]) {
    use What::*;
    let one = std::slice::from_ref::<String>;
    match w {
        Launched { game, with, .. } => (game, with),
        Ended { game, .. } | Crashed { game, .. } | NotStarted { game, .. } | LobbyOpened { game } | LobbyClosed { game } | GameInstalled { game } | GameRemoved { game } | GameClosed { game, .. }
        | SavesKept { game, .. } | SavesTwice { game } | SavesNotKept { game, .. } => (game, &[]),
        Invited { to, game } | Withdrawn { to, game } => (game, to),
        Accepted { from, game } | Declined { from, game } | Expired { from, game } => (game, one(from)),
        Joined { host, game } | Left { host, game } => (game, one(host)),
        Removed { who, game } => (game, one(who)),
        SendingGame { to, game } | GameSent { to, game } | GameNotSent { to, game } => (game, one(to)),
        Renamed { from, .. } => ("", one(from)),
        CreditAdded { who, .. } | CreditTaken { who, .. } | PassAdded { who, .. } | UnlimitedAdded { who, .. } | AccountMade { who, .. } => ("", one(who)),
        _ => ("", &[]),
    }
}

/// Whose account it was.
fn named(who: &str) -> &str {
    if who == FORMER { t!("A former customer") } else { who }
}

/// "Alex (PC 4)"; the station alone when there is no name, or it is the station's.
fn who(player: &str, station: &str) -> String {
    let player = if player == FORMER { t!("A former customer") } else { player };
    if player.is_empty() || player == station { station.into() } else { format!("{player} ({station})") }
}

/// The player at the other end, with the station where somebody of that name was last seen before this one.
fn other(name: &str, all: &[Arc<Entry>], e: &Entry) -> String {
    let end = all.partition_point(|x| x.when <= e.when);
    let seen = all[..end].iter().rev().take(BEFORE).find(|x| x.player == name && x.key != e.key);
    who(name, seen.map_or(name, |x| &x.station))
}

/// What happened, as a sentence.
fn sentence(e: &Entry, all: &[Arc<Entry>]) -> String {
    use What::*;
    let player = who(&e.player, &e.station);
    // a customer goes by their own name
    let theirs = if e.player.is_empty() { &e.station } else { &e.player };
    let theirs = if theirs == FORMER { t!("A former customer") } else { theirs };
    let size = |kb: u64| crate::dialogs::megabytes(kb.saturating_mul(1000));
    // the station first, where it is about the station
    let at = if e.player.is_empty() || e.player == e.station { e.station.clone() } else { format!("{} ({})", e.station, if e.player == FORMER { t!("A former customer") } else { &e.player }) };
    let station = &e.station;
    let (game, names) = about(&e.what);
    let others = names.iter().map(|n| other(n, all, e)).collect::<Vec<_>>().join(", ");
    let minutes = |s: u64| crate::log::minutes(s);
    match &e.what {
        Launched { .. } if names.is_empty() => t!("{player} started {game}", player, game),
        Launched { .. } => t!("{player} started {game} with {others}", player, game, others),
        Ended { secs, .. } => t!("{player} stopped playing {game} after {time}", player, game, time = clock(*secs)),
        Crashed { .. } => t!("{game} crashed for {player}", player, game),
        NotStarted { .. } => t!("{game} didn't start for {player}", player, game),
        Invited { .. } => t!("{player} invited {others} to play {game}", player, others, game),
        Accepted { .. } => t!("{player} accepted the invitation from {others} to play {game}", player, others, game),
        Declined { .. } => t!("{player} declined the invitation from {others} to play {game}", player, others, game),
        Expired { .. } => t!("{player} didn't answer the invitation from {others} to play {game}", player, others, game),
        Withdrawn { .. } => t!("{player} took back the invitation to play {game} from {others}", player, others, game),
        LobbyOpened { .. } => t!("{player} opened a lobby for {game}", player, game),
        LobbyClosed { .. } => t!("{player} closed the lobby for {game}", player, game),
        Joined { .. } => t!("{player} joined {others} to play {game}", player, others, game),
        Left { .. } => t!("{player} left the {game} lobby of {others}", player, others, game),
        Removed { .. } => t!("{player} removed {others} from the lobby for {game}", player, others, game),
        SendingGame { .. } => t!("{player} is sending {game} to {others}", player, others, game),
        GameSent { .. } => t!("{player} sent {game} to {others}", player, others, game),
        GameNotSent { .. } => t!("{player} couldn't send {game} to {others}", player, others, game),
        Renamed { from, to, by_desk } => {
            let from = who(from, station);
            if *by_desk { t!("{from} was given the name {to} from the desk", from, to) } else { t!("{from} took the name {to}", from, to) }
        }
        Paused => t!("The games at {station} were paused", station = at),
        Resumed => t!("The games at {station} go on", station = at),
        Started => t!("Pogue started at {station}", station),
        Stopped => t!("Pogue was closed at {station}", station),
        WrongCode => t!("A wrong code was typed at {station}", station = at),
        OwnerIn => t!("The owner's menu was opened at {station}", station = at),
        OwnerOut => t!("The owner's menu was closed at {station}", station = at),
        SessionBegan { secs: 0 } => t!("A session without a time limit began at {station}", station),
        Unlimited => t!("The time at {station} isn't limited any more", station = at),
        SessionBegan { secs } => tn!(minutes(*secs), "A session of {n} minute began at {station}", "A session of {n} minutes began at {station}", station),
        TimeAdded { secs } => tn!(minutes(*secs), "{station} got {n} more minute", "{station} got {n} more minutes", station = at),
        TimeSet { secs } => tn!(minutes(*secs), "The time left at {station} was set to {n} minute", "The time left at {station} was set to {n} minutes", station = at),
        TimeUp => t!("The time at {station} is up", station = at),
        Locked => t!("{station} was locked", station = at),
        Unlocked => t!("{station} was unlocked", station = at),
        SessionReady => t!("{station} is ready, and the time runs", station = at),
        SessionNotReady { why } => t!("{station} couldn't be made ready: {why}", station = at, why = crate::tile::not_ready(*why)),
        ClosedByItself => t!("The session at {station} was closed by itself, because its time had been over for a while", station = at),
        GamesReady { count, failed } if failed.is_empty() => tn!(*count, "{n} game was made ready at {station}", "{n} games were made ready at {station}", station),
        GamesReady { count, failed } => tn!(*count, "{n} game was made ready at {station}, but not {names}", "{n} games were made ready at {station}, but not {names}", station, names = failed.join(", ")),
        SessionEnded => t!("The session at {station} ended", station = at),
        GameInstalled { .. } => t!("{game} was installed at {station}", game, station),
        GameRemoved { .. } => t!("{game} was removed from {station}", game, station),
        GameClosed { how, by, .. } => {
            let text = match how {
                Closed::Itself => t!("{game} was closed at {station} from the desk", game, station = at),
                Closed::Force => t!("{game} was closed by force at {station} from the desk", game, station = at),
                Closed::Not => t!("{game} couldn't be closed at {station}: start that computer again", game, station = at),
            };
            // (which phone it was)
            if by.is_empty() { text } else { format!("{text} ({by})") }
        }
        StationAdded => t!("{station} was added to the stations", station),
        StationRemoved => t!("{station} was taken off the list of stations", station),
        WentAway => t!("{station} couldn't be reached any more", station),
        CameBack => t!("{station} could be reached again", station),
        MessageSent => t!("A message was sent to {station}", station),
        SettingsChanged { settings } => {
            let names = settings.iter().map(|s| crate::station::setting(s).unwrap_or(s)).collect::<Vec<_>>().join(", ");
            t!("Settings of {station} were changed: {names}", station, names)
        }
        CodeChanged => t!("The owner's code of {station} was changed", station),
        NameChanged { to } => t!("{station} was given the name {to}", station, to),
        Updated => t!("{station} was updated", station),
        CustomerCame => t!("{name} plays at {station} as a customer", name = theirs, station),
        KeptAsCustomer => t!("The visitor at {station} is kept as a customer: {name}", name = theirs, station),
        SavesSent { kb } => t!("The saves of {name} were sent to {station} ({size})", name = theirs, station, size = size(*kb)),
        SavesKept { kb, .. } => t!("The saves of {name} for {game} came from {station} ({size})", name = theirs, game, station, size = size(*kb)),
        SavesTwice { .. } => t!("There are two different saves of {name} for {game}: choose which one counts", name = theirs, game),
        SavesNotKept { why, .. } => {
            let why = if why.contains("no room") { t!("there isn't enough room on this computer's disk") } else if why.contains("to choose from") { t!("choose first which of the others to go on with") } else { t!("something went wrong") };
            t!("The saves of {name} for {game} at {station} couldn't be kept: {why}", name = theirs, game, station, why)
        }
        LoggedIn => t!("Somebody logged in at {station}", station = at),
        LoggedOff { idle: true } => t!("{station} was logged off by itself, because nobody was there", station = at),
        LoggedOff { idle: false } => t!("Somebody logged off at {station}", station = at),
        OnBreak => t!("The visitor at {station} takes a break", station = at),
        BackFromBreak => t!("The visitor at {station} is back from the break", station = at),
        CreditAdded { who, secs, by, .. } if by.is_empty() => t!("{name} got credit: {time}", name = named(who), time = crate::credit::span(*secs)),
        CreditAdded { who, secs, by, .. } => t!("{name} got credit from {system}: {time}", name = named(who), system = by, time = crate::credit::span(*secs)),
        CreditTaken { who, secs: 0, .. } => t!("{name} doesn't play without a limit any more", name = named(who)),
        CreditTaken { who, secs, .. } => t!("Credit was taken from {name}: {time}", name = named(who), time = crate::credit::span(*secs)),
        PassAdded { who, secs, by, .. } if by.is_empty() => t!("{name} got a pass for {time}", name = named(who), time = crate::credit::span(*secs)),
        PassAdded { who, secs, by, .. } => t!("{name} got a pass from {system} for {time}", name = named(who), system = by, time = crate::credit::span(*secs)),
        UnlimitedAdded { who, .. } => t!("{name} plays without a limit", name = named(who)),
        TooManyTries => t!("Somebody tried to log in at {station} too often with a wrong PIN or code", station = at),
        AccountMade { who, by, .. } if by.is_empty() => t!("{name} made an account at {station}", name = named(who), station),
        AccountMade { who, by, .. } => t!("{system} made an account for {name}", system = by, name = named(who)),
        CutOff => t!("{station} stopped in the middle of a session", station = at),
        Lost { count } => tn!(*count, "{n} thing that happened at {station} is missing here", "{n} things that happened at {station} are missing here", station),
        Other { name } => t!("Something happened at {station} that this app doesn't know yet: {name}", station, name),
    }
}

fn moment(ms: u64, day: &str) -> String {
    let Some(t) = Local.timestamp_millis_opt(ms as i64).single() else { return String::new() };
    let t = t.format("%Y-%m-%d %H:%M:%S").to_string();
    t.strip_prefix(day).map(|t| t.trim_start().to_string()).unwrap_or(t)
}
fn today() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

/// The beginning of that day, or of the one after it. None: not a day.
fn begins(day: &str, after: bool) -> Option<u64> {
    let d = NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d").ok()?;
    let d = if after { d.succ_opt()? } else { d };
    // where the clocks change at midnight the day begins an hour later
    let t = (0..3).find_map(|h| Local.from_local_datetime(&d.and_hms_opt(h, 0, 0)?).earliest())?;
    Some(t.timestamp_millis().max(0) as u64)
}

#[derive(Clone, PartialEq, Default)]
struct Filter {
    station: Option<Public>,
    player: String,
    game: String,
    group: Option<Group>,
    find: String,
    from: String,
    to: String,
}
impl Filter {
    fn is_empty(&self) -> bool {
        *self == Filter::default()
    }

    /// Those that pass, in the same order.
    fn pick(&self, all: &[Arc<Entry>]) -> Vec<Arc<Entry>> {
        if self.is_empty() {
            return all.to_vec();
        }
        let from = begins(&self.from, false).map_or(0, |t| all.partition_point(|e| e.when < t));
        let to = begins(&self.to, true).map_or(all.len(), |t| all.partition_point(|e| e.when < t));
        let mut pass = self.passes();
        all[from.min(to)..to].iter().filter(|e| pass(e)).cloned().collect()
    }

    /// Whether one passes, asked of one after the other.
    fn passes(&self) -> impl FnMut(&Entry) -> bool + '_ {
        let (from, to) = (begins(&self.from, false).unwrap_or(0), begins(&self.to, true).unwrap_or(u64::MAX));
        let words: Vec<String> = self.find.to_lowercase().split_whitespace().map(String::from).collect();
        // what a kind says without its names: the same for all of that kind
        let mut said: HashMap<String, String> = HashMap::new();
        move |e: &Entry| {
            if e.when < from || e.when >= to {
                return false;
            }
            let (game, others) = about(&e.what);
            let is_new = |w: &What| if let What::Renamed { to, .. } = w { *to == self.player } else { false };
            if self.station.is_some_and(|k| k != e.key)
                || self.group.is_some_and(|g| g != look(&e.what).0)
                || !self.game.is_empty() && self.game != game
                || !self.player.is_empty() && self.player != e.player && !others.contains(&self.player) && !is_new(&e.what) {
                return false;
            }
            if words.is_empty() {
                return true;
            }
            let text = match &e.what {
                // these have words of their own
                What::Renamed { .. } | What::SettingsChanged { .. } | What::NameChanged { .. } | What::Other { .. } | What::SessionBegan { .. } | What::TimeAdded { .. }
                | What::TimeSet { .. } | What::Ended { .. } | What::Lost { .. } => sentence(e, &[]).to_lowercase(),
                w => {
                    let kind = format!("{:?}{}", std::mem::discriminant(w), others.is_empty());
                    let kind = said.entry(kind).or_insert_with(|| {
                        let (key, player, station) = (e.key, String::new(), String::new());
                        let mut w = serde_json::to_value(w).unwrap_or_default();
                        if let Some(g) = w.get_mut("game") {
                            *g = "".into();
                        }
                        let what = serde_json::from_value(w).unwrap_or(What::Paused);
                        sentence(&Entry { when: e.when, key, station, session: String::new(), player, what }, &[]).to_lowercase()
                    });
                    format!("{kind}\n{}\n{}\n{}\n{}", e.station, e.player, game, others.join("\n")).to_lowercase()
                }
            };
            words.iter().all(|w| text.contains(w.as_str()))
        }
    }
}

/// The sessions of a customer, each with its station.
#[derive(Default, PartialEq)]
pub struct Theirs(HashMap<String, Public>);
impl Theirs {
    pub fn new(visits: &[pogue_arcade_protocol::customers::Visit]) -> Theirs {
        Theirs(visits.iter().map(|v| (v.session.clone(), v.key)).collect())
    }

    /// What they did in them, and what others did meanwhile with somebody of their name.
    fn of(&self, all: &[Arc<Entry>]) -> Vec<Arc<Entry>> {
        let own = |e: &Entry| !e.session.is_empty() && self.0.get(&e.session) == Some(&e.key);
        // under each name, from when to when in each session
        let mut names: HashMap<&str, HashMap<&str, (u64, u64)>> = HashMap::new();
        for e in all.iter().filter(|e| own(e) && !e.player.is_empty() && e.player != e.station) {
            let t = names.entry(&e.player).or_default().entry(&e.session).or_insert((e.when, e.when));
            *t = (t.0.min(e.when), t.1.max(e.when));
        }
        let with = |e: &Entry| about(&e.what).1.iter().filter_map(|n| names.get(n.as_str())).any(|s| s.values().any(|t| (t.0.saturating_sub(60_000)..=t.1 + 60_000).contains(&e.when)));
        all.iter().filter(|e| own(e) || with(e)).cloned().collect()
    }
}

#[derive(Default)]
pub struct Open {
    /// The list of sessions instead.
    sessions: bool,
    filter: Filter,
    /// What the list below was made from.
    made: Option<(u64, Filter, &'static str, Instant)>,
    /// Only what one customer did, and what others did with them.
    pub(crate) theirs: Option<Theirs>,
    list: Vec<Arc<Entry>>,
    stations: Vec<(Public, String)>,
    players: Vec<String>,
    games: Vec<String>,
    pub sure: bool,
    /// How many lines the log had when the list was made, and the last of them.
    seen: Option<(usize, Arc<Entry>)>,
    /// When the list was last made from the whole log.
    whole: Option<Instant>,
}
impl Open {
    pub(crate) fn of(&mut self, theirs: Theirs) {
        (self.theirs, self.made) = (Some(theirs), None);
    }

    pub fn at(v: &View) -> Open {
        Open { filter: Filter { station: Some(v.key), ..Filter::default() }, ..Open::default() }
    }

    /// What came at the log's end since the list was made, with how many lines there are now and the last of them. None when
    /// that can't be told: the log was emptied, or the list is old enough to be made anew, now that lines may have come
    /// elsewhere than at the end or the oldest may have gone.
    fn since(&self, log: &Journal) -> Option<(Vec<Arc<Entry>>, usize, Arc<Entry>)> {
        let (n, last) = self.seen.as_ref()?;
        let lately = self.whole.is_some_and(|t| t.elapsed() < WHOLE);
        log.read(|all| {
            let at = all.iter().rposition(|e| Arc::ptr_eq(e, last))?;
            let only_added = all.len() < pogue_arcade_protocol::journal::MOST && at + 1 == *n;
            (only_added || lately).then(|| (all[at + 1..].to_vec(), all.len(), all.last().cloned().unwrap_or_else(|| last.clone())))
        })
    }

    /// A few new lines: they go to the end of the list and into the names to choose from, and the log isn't gone through again.
    fn add(&mut self, new: &[Arc<Entry>]) {
        self.list.extend(self.filter.pick(new));
        let by_name = |v: &mut Vec<String>| v.sort_by_cached_key(|s| s.to_lowercase());
        for e in new {
            match self.stations.iter_mut().find(|s| s.0 == e.key) {
                Some(s) if s.1 == e.station => {}
                Some(s) => s.1 = e.station.clone(),
                None => self.stations.push((e.key, e.station.clone())),
            }
            if !e.player.is_empty() && e.player != FORMER && self.players.len() < 2 * MOST_NAMES && !self.players.contains(&e.player) {
                self.players.push(e.player.clone());
                by_name(&mut self.players);
            }
            let game = about(&e.what).0;
            if !game.is_empty() && self.games.len() < 2 * MOST_NAMES && !self.games.iter().any(|g| g == game) {
                self.games.push(game.into());
                by_name(&mut self.games);
            }
        }
        self.stations.sort_by_cached_key(|s| (crate::natural(&s.1), s.0));
    }

    fn make(&mut self, log: &Journal) {
        let (rev, lang) = (log.rev(), crate::i18n::current().code);
        let mut same = false;
        if let Some((r, f, l, when)) = &self.made {
            same = *f == self.filter && *l == lang;
            if same && (*r == rev || when.elapsed() < Duration::from_millis(400)) {
                return;
            }
        }
        if let Some((new, n, last)) = Some(()).filter(|_| same && self.theirs.is_none()).and_then(|_| self.since(log)) {
            self.add(&new);
            self.seen = Some((n, last));
            self.made = Some((rev, self.filter.clone(), lang, Instant::now()));
            return;
        }
        // taken out first, so that nothing waits for the search
        let all = log.read(|all| all.to_vec());
        (self.seen, self.whole) = (all.last().map(|l| (all.len(), l.clone())), Some(Instant::now()));
        let all = self.theirs.as_ref().map(|t| t.of(&all)).unwrap_or(all);
        self.list = self.filter.pick(&all);
        if self.made.as_ref().is_none_or(|m| m.0 != rev) {
            let (mut stations, mut players, mut games) = (HashMap::new(), HashSet::new(), HashSet::new());
            for e in all.iter().rev() {
                stations.entry(e.key).or_insert(&e.station);
                if players.len() < MOST_NAMES && !e.player.is_empty() {
                    players.insert(&e.player);
                }
                let game = about(&e.what).0;
                if games.len() < MOST_NAMES && !game.is_empty() {
                    games.insert(game);
                }
            }
            self.stations = stations.into_iter().map(|(k, n)| (k, n.clone())).collect();
            self.stations.sort_by_cached_key(|s| (crate::natural(&s.1), s.0));
            let sorted = |set: Vec<String>| {
                let mut v = set;
                v.sort_by_cached_key(|s| s.to_lowercase());
                v
            };
            players.remove(&FORMER.to_string());
            self.players = sorted(players.into_iter().cloned().collect());
            self.games = sorted(games.into_iter().map(String::from).collect());
        }
        self.made = Some((rev, self.filter.clone(), lang, Instant::now()));
    }
}

/// One of them, on one line. The whole of it is said when it is pointed at.
fn row(ui: &mut Ui, e: &Entry, all: &Journal, day: &str, width: f32) {
    row_of(ui, e, says(e, all), day, width);
}

/// What it says, with the stations of the others it names.
fn says(e: &Entry, all: &Journal) -> String {
    if about(&e.what).1.is_empty() { sentence(e, &[]) } else { all.read(|all| sentence(e, all)) }
}

fn row_of(ui: &mut Ui, e: &Entry, text: String, day: &str, width: f32) {
    let (_, icon, color) = look(&e.what);
    crate::fonts::want(ui.ctx(), &text);
    ui.spacing_mut().interact_size.y = LINE;
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(width, LINE), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(width);
            ui.add(egui::Label::new(RichText::new(moment(e.when, day)).size(theme::NOTE).color(theme::dim(ui))).truncate());
        });
        ui.allocate_ui_with_layout(egui::vec2(20.0, LINE), egui::Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
            let c = theme::mix(color, ui.visuals().text_color(), 0.35);
            ui.add(egui::Label::new(RichText::new(icon).size(14.0).color(c)).selectable(false));
        });
        ui.add(egui::Label::new(text).truncate());
    });
}

fn choose(ui: &mut Ui, id: &str, any: &str, names: &[String], now: &mut String) {
    let shown = if now.is_empty() { any } else { now.as_str() }.to_string();
    egui::ComboBox::from_id_salt(id).selected_text(shown).width(170.0).height(360.0).truncate().list(ui, |ui| {
        ui.selectable_value(now, String::new(), any);
        for n in names {
            ui.selectable_value(now, n.clone(), n);
        }
    });
}

fn csv(list: &[Arc<Entry>], all: &[Arc<Entry>]) -> String {
    let mut o = String::from("\u{feff}");
    o += &([t!("Time"), t!("Station"), t!("Player"), t!("What happened"), t!("Game")].map(field).join(",") + "\r\n");
    for e in list {
        let player = if e.player == FORMER { t!("A former customer") } else { &e.player };
        o += &[moment(e.when, "-"), field(&e.station), field(player), field(&sentence(e, all)), field(about(&e.what).0)].join(",");
        o += "\r\n";
    }
    o
}

/// Some of the lines as a phone shows them, the newest first, and whether there are more.
pub(crate) fn lines(log: &Journal, station: Option<Public>, find: &str, skip: usize, most: usize) -> (Vec<serde_json::Value>, bool) {
    let filter = Filter { station, find: find.into(), ..Filter::default() };
    // from the newest back, and no further than what is asked for: the log isn't copied, and the usual look at the last
    // ones reads no others
    let want = skip.saturating_add(most).saturating_add(1);
    let mut pass = filter.passes();
    let (mut found, mut at): (Vec<Arc<Entry>>, Option<Arc<Entry>>) = (vec![], None);
    loop {
        let done = log.read(|all| {
            // where it had come to: lines may have come or gone meanwhile
            let end = match &at {
                None => all.len(),
                Some(a) => {
                    let first = all.partition_point(|e| e.when < a.when);
                    match all[first..].iter().take_while(|e| e.when == a.when).position(|e| Arc::ptr_eq(e, a)) {
                        Some(i) => first + i,
                        None => return true,
                    }
                }
            };
            let start = end.saturating_sub(AT_A_TIME);
            for e in all[start..end].iter().rev() {
                if pass(e) {
                    found.push(e.clone());
                    if found.len() >= want {
                        return true;
                    }
                }
            }
            at = all.get(start).cloned();
            start == 0
        });
        if done {
            break;
        }
    }
    let more = found.len() >= want;
    let day = today();
    let out = log.read(|all| found.iter().skip(skip).take(most).map(|e| serde_json::json!({ "when": moment(e.when, &day), "icon": look(&e.what).1, "text": sentence(e, all) })).collect());
    (out, more)
}

/// A number that goes up whenever the log changes: as long as it is the same, the lines are too.
pub(crate) fn changes(log: &Journal) -> u64 {
    log.rev()
}

impl App {
    pub(crate) fn happened_dialog(&mut self, ui: &mut Ui, open: &mut Open) -> After {
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("Log")).title().size(theme::HEADING));
            ui.add_space(10.0);
            for (sessions, name) in [(false, t!("Everything")), (true, t!("Sessions"))] {
                if ui.add(theme::choice(name, open.sessions == sessions)).clicked() {
                    (open.sessions, open.sure) = (sessions, false);
                }
            }
        });
        if open.sessions {
            return self.log_dialog(ui, &mut open.sure);
        }
        para(ui, RichText::new(t!("Kept on this computer only.")).color(theme::dim(ui)));
        self.happened_list(ui, open, 380.0)
    }

    /// The list with what it can be narrowed by; `rest`: what else there is on the screen, in height.
    pub(crate) fn happened_list(&mut self, ui: &mut Ui, open: &mut Open, rest: f32) -> After {
        let log = self.console.log().clone();
        open.make(&log);
        ui.add_space(4.0);
        let f = &mut open.filter;
        ui.horizontal_wrapped(|ui| {
            let any = t!("All stations");
            let shown = f.station.map_or(any, |k| open.stations.iter().find(|s| s.0 == k).map_or("–", |s| s.1.as_str()));
            egui::ComboBox::from_id_salt("station").selected_text(shown).width(170.0).height(360.0).truncate().list(ui, |ui| {
                ui.selectable_value(&mut f.station, None, any);
                for (k, n) in &open.stations {
                    ui.selectable_value(&mut f.station, Some(*k), n);
                }
            });
            choose(ui, "player", t!("All players"), &open.players, &mut f.player);
            choose(ui, "game", t!("All games"), &open.games, &mut f.game);
            egui::ComboBox::from_id_salt("kind").selected_text(f.group.map_or(t!("Everything"), Group::name)).width(170.0).truncate().list(ui, |ui| {
                ui.selectable_value(&mut f.group, None, t!("Everything"));
                for g in Group::ALL {
                    ui.selectable_value(&mut f.group, Some(g), g.name());
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            let l = ui.label(t!("Search"));
            ui.add(egui::TextEdit::singleline(&mut f.find).desired_width(210.0).char_limit(100).roomy()).labelled_by(l.id);
            for (label, day) in [(t!("From"), &mut f.from), (t!("To"), &mut f.to)] {
                let l = ui.label(label);
                let wrong = !day.trim().is_empty() && begins(day, false).is_none();
                let e = egui::TextEdit::singleline(day).desired_width(90.0).char_limit(10).hint_text("2026-12-31"); // not translated: a number
                let e = if wrong { e.text_color(theme::red(ui)) } else { e };
                ui.add(e.roomy()).labelled_by(l.id);
            }
            if ui.button(t!("Today")).clicked() {
                (f.from, f.to) = (today(), String::new());
            }
            if ui.add_enabled(!f.is_empty(), egui::Button::new(t!("Show all"))).clicked() {
                *f = Filter::default();
            }
        });
        open.make(&log);
        ui.add_space(4.0);
        let n = open.list.len();
        let height = (ui.ctx().screen_rect().height() - rest).max(140.0);
        if n == 0 {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                if log.is_ready() {
                    ui.label(if open.filter.is_empty() { t!("Nothing has happened yet") } else { t!("Nothing like that is in the log") })
                } else {
                    crate::shade::turning(ui)
                }
            });
            ui.add_space(30.0);
        } else {
            let day = today();
            egui::ScrollArea::vertical().id_salt("happened").max_height(height).min_scrolled_height(height).auto_shrink([false, false]).show_rows(ui, LINE, n, |ui, range| {
                for i in range {
                    // the newest first
                    row(ui, &open.list[n - 1 - i], &log, &day, 150.0);
                }
            });
        }
        ui.add_space(8.0);
        if open.theirs.is_none() && theme::check(ui, &mut self.settings.latest, t!("Show the latest under the stations")).changed() {
            self.save_settings(&ui.ctx().clone());
        }
        let mut out = After::Stay;
        ui.horizontal(|ui| {
            if ui.add_enabled(n > 0 && self.saving.is_none(), egui::Button::new(t!("Save as CSV…"))).on_hover_text(t!("Saves what is shown here.")).clicked() {
                let (list, ctx) = (open.list.clone(), ui.ctx().clone());
                self.saving = Some(crate::later(move || {
                    let r = rfd::FileDialog::new().set_file_name("log.csv").add_filter("CSV", &["csv"]).save_file();
                    let r = r.map(|p| crate::write_private(&p, log.read(|all| csv(&list, all)).as_bytes()).map(|_| p).map_err(|e| e.to_string()));
                    ctx.request_repaint();
                    r
                }));
            }
            if open.theirs.is_some() {
            } else if open.sure {
                ui.label(t!("Empty the whole log?"));
                if theme::colored(ui, true, theme::STOP, RichText::new(t!("Empty it")), egui::Vec2::ZERO).clicked() {
                    if let Err(error) = self.console.log().clear() {
                        self.notice(&ui.ctx().clone(), true, t!("It didn't work: {error}", error));
                    }
                    open.sure = false;
                }
                if ui.button(t!("Cancel")).clicked() {
                    open.sure = false;
                }
            } else if ui.add_enabled(!open.list.is_empty() || !open.filter.is_empty(), egui::Button::new(t!("Empty the log…"))).clicked() {
                open.sure = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(t!("Close")).clicked() {
                    out = After::Close;
                }
            });
        });
        out
    }

    /// The last things that happened, under the stations.
    pub(crate) fn latest(&mut self, ctx: &egui::Context) {
        if !self.settings.latest || self.stations.is_empty() {
            return;
        }
        let log = self.console.log().clone();
        // what they say is worked out when the log changes, not for every picture
        let (rev, day) = (log.rev(), today());
        let from = (rev, crate::i18n::current().code, day.clone());
        if self.last.0.as_ref() != Some(&from) {
            let last = log.read(|all| all[all.len().saturating_sub(LATEST)..].iter().map(|e| (e.clone(), sentence(e, all))).collect());
            self.last = (Some(from), last);
        }
        if self.last.1.is_empty() {
            return;
        }
        let frame = egui::Frame::side_top_panel(&ctx.style()).fill(theme::colours(ctx.style().visuals.dark_mode).bar).inner_margin(egui::Margin::symmetric(12, 6));
        let r = egui::TopBottomPanel::bottom("latest").frame(frame).exact_height(LINE * LATEST as f32 + 12.0).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let width = if self.last.1.iter().all(|e| moment(e.0.when, &day).len() < 10) { 66.0 } else { 150.0 };
            for (e, text) in self.last.1.iter().rev() {
                row_of(ui, e, text.clone(), &day, width);
            }
        });
        let r = r.response.interact(egui::Sense::click()).on_hover_text(t!("Opens the log"));
        if r.clicked() {
            self.dialog = Some(Dialog::Happened(Box::default()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(when: u64, key: u8, station: &str, player: &str, what: What) -> Arc<Entry> {
        Arc::new(Entry { when, key: [key; 32], station: station.into(), session: String::new(), player: player.into(), what })
    }

    #[test]
    fn numbers_are_found() {
        let all = [900, 3600].map(|secs| Arc::new(Entry { when: 1, key: [1; 32], station: "PC 1".into(), session: String::new(), player: String::new(), what: What::TimeAdded { secs } }));
        for (find, n) in [("15", 0), ("60", 1)] {
            assert_eq!(Filter { find: find.into(), ..Filter::default() }.pick(&all), [all[n].clone()]);
        }
    }

    #[test]
    fn what_it_says_and_what_is_found() {
        let game = || "Quake, \"1\"".to_string();
        let all = [
            entry(1_000, 1, "PC 1", "PC 1", What::Launched { game: game(), kind: "dos".into(), with: vec![] }),
            entry(2_000, 2, "PC 2", "Zoe", What::LobbyOpened { game: game() }),
            entry(3_000, 1, "PC 1", "Alex", What::Invited { to: vec!["Zoe".into(), "=Ben".into()], game: game() }),
            entry(4_000, 1, "PC 1", "Alex", What::Renamed { from: "Alex".into(), to: "Sam".into(), by_desk: true }),
            entry(5_000, 1, "PC 1", "Sam", What::TimeAdded { secs: 60 }),
            entry(6_000, 3, "PC 3", "", What::Lost { count: 7 }),
        ];
        let says: Vec<String> = all.iter().map(|e| sentence(e, &all)).collect();
        assert_eq!(says, [
            "PC 1 started Quake, \"1\"",
            "Zoe (PC 2) opened a lobby for Quake, \"1\"",
            "Alex (PC 1) invited Zoe (PC 2), =Ben to play Quake, \"1\"",
            "Alex (PC 1) was given the name Sam from the desk",
            "PC 1 (Sam) got 1 more minute",
            "7 things that happened at PC 3 are missing here",
        ]);
        let found = |f: Filter| f.pick(&all).iter().map(|e| e.when / 1000).collect::<Vec<_>>();
        let any = Filter::default;
        assert_eq!(found(any()).len(), 6);
        assert_eq!(found(Filter { station: Some([2; 32]), ..any() }), [2]);
        assert_eq!(found(Filter { player: "Zoe".into(), ..any() }), [2, 3]);
        assert_eq!(found(Filter { player: "Sam".into(), ..any() }), [4, 5]);
        assert_eq!(found(Filter { game: game(), group: Some(Group::Together), ..any() }), [2, 3]);
        assert_eq!(found(Filter { find: "INVITED  ben".into(), ..any() }), [3]);
        assert_eq!(found(Filter { find: "sam".into(), ..any() }), [4, 5]);
        assert_eq!(found(Filter { find: "invited started".into(), ..any() }), [0; 0]);
        // a day that isn't one is no limit
        assert_eq!(found(Filter { from: "2026-02-31".into(), ..any() }).len(), 6);
        assert_eq!(found(Filter { from: "2001-01-01".into(), ..any() }).len(), 0);
        assert_eq!(found(Filter { to: "2001-01-01".into(), ..any() }).len(), 6);
        assert!(begins("2026-12-25", true).unwrap() - begins("2026-12-25", false).unwrap() == 24 * 3600 * 1000);
        let c = csv(&all, &all);
        assert!(c.lines().count() == 7 && c.contains(",\"Quake, \"\"1\"\"\"\r\n"), "{c}");
        // a name at the beginning isn't a formula
        assert!(csv(&[entry(1, 1, "=1+1", "@x", What::Started)], &[]).contains(",'=1+1,'@x,"));
    }

    #[test]
    fn of_one_customer() {
        let at = |when, key, station: &str, session: &str, player: &str, what| Arc::new(Entry { session: session.into(), ..(*entry(when, key, station, player, what)).clone() });
        let to = |name: &str| What::Invited { to: vec![name.into()], game: "Tux".into() };
        let all = [
            // somebody else of that name, before
            at(1_000, 2, "PC 2", "z", "Zoe", to("Kiri")),
            at(1_000_000, 1, "PC 1", "a", "", What::SessionBegan { secs: 60 }),
            at(1_001_000, 1, "PC 1", "a", "Kiri", What::LobbyOpened { game: "Tux".into() }),
            at(1_002_000, 2, "PC 2", "b", "Zoe", to("Kiri")),
            at(1_003_000, 2, "PC 2", "b", "Zoe", to("Sam")),
            // the same number of a session at another station
            at(1_004_000, 2, "PC 2", "a", "Zoe", What::Paused),
            at(1_010_000, 1, "PC 1", "a", "Kiri", What::SessionEnded),
            at(9_000_000, 2, "PC 2", "b", "Zoe", to("Kiri")),
            at(9_000_000, 1, "PC 1", "", "PC 1", What::Stopped),
        ];
        let t = Theirs([("a".to_string(), [1; 32])].into());
        assert_eq!(t.of(&all).iter().map(|e| e.when / 1000).collect::<Vec<_>>(), [1000, 1001, 1002, 1010]);
        assert_eq!(sentence(&entry(1, 1, "PC 1", FORMER, What::KeptAsCustomer), &[]), "The visitor at PC 1 is kept as a customer: A former customer");
        assert_eq!(sentence(&entry(1, 1, "", "", What::CreditAdded { who: FORMER.into(), secs: 3600, by: "Shop".into(), of: String::new() }), &[]), "A former customer got credit from Shop: 1 h");
    }

    /// Also with a full log it goes on smoothly.
    #[test]
    fn a_long_one() {
        let all: Vec<_> = (0..200_000u64).map(|n| entry(n * 1000, (n % 50) as u8, &format!("PC {}", n % 50), &format!("Player {}", n % 997), What::Launched { game: format!("Game {}", n % 300), kind: "dos".into(), with: vec![] })).collect();
        let t = Instant::now();
        assert_eq!(Filter { find: "player 996 started".into(), ..Filter::default() }.pick(&all).len(), 200);
        eprintln!("200,000 lines searched in {:?}", t.elapsed());
        assert!(t.elapsed() < Duration::from_secs(4));
    }
}
