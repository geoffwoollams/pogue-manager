//! What the page for phones shows and does: the same as the windows at the desk.
use crate::dialogs::megabytes;
use crate::updates::{self, Busy, How};
use crate::{hex, kind, log, session, station, tile, App, Kind};
use eframe::egui;
use pogue_arcade_protocol::accounts::Gift;
use pogue_arcade_protocol::customers::NotGiven;
use pogue_arcade_protocol::journal::Journal;
use pogue_arcade_protocol::keys::Public;
use pogue_arcade_protocol::message::{Change, Command, Secret, Takes, Value as Setting, LONGEST_MESSAGE, MOST_SECS, UNLIMITED};
use pogue_arcade_protocol::owner::{Link, PairFailed, View};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The lines of the log that are given at once.
const LINES: usize = 100;

type Answer = Result<Value, String>;

/// The texts of the page itself.
pub fn words() -> Value {
    let all: &[(&str, &str)] = &[
        ("stations", t!("Stations")), ("games", t!("Games")), ("updates", t!("Updates")), ("log", t!("Log")), ("more", t!("More")),
        ("password", t!("Password")), ("open", t!("Open")), ("phone_name", t!("A name for this phone")), ("add", t!("Add")), ("cancel", t!("Cancel")), ("close", t!("Close")),
        ("join", t!("Type the password for phones, and this phone is added.")), ("asleep", t!("This phone wasn't used for a while. Type the password for phones to go on.")),
        ("out", t!("This phone isn't added. In the app at the desk, open Settings, then Phones, and scan the code there.")),
        ("gone", t!("The desk can't be reached. Is this phone on its network?")), ("no_stations", t!("No stations yet")), ("several", t!("Choose several")), ("all", t!("Choose all")), ("sort", t!("Sort by")),
        ("order_name", t!("Name")), ("order_time", t!("Time left")), ("order_state", t!("State")), ("order_player", t!("Player")), ("order_game", t!("Game")),
        ("time_up", t!("Choose those whose time is up")), ("minutes", t!("Minutes")), ("unlimited", t!("Unlimited")), ("start_unlimited", t!("Start without a time limit")), ("go_on_unlimited", t!("Go on without a time limit")), ("start", t!("Start")), ("add_time", t!("Add time")), ("set_time", t!("Set the time left")),
        ("new", t!("New session…")), ("new_sure", t!("Begin a new session?")), ("new_yes", t!("Destroy and begin")), ("end", t!("End session…")), ("end_sure", t!("End the session?")),
        ("end_yes", t!("Destroy and end")), ("destroys", t!("The games there are closed and everything their last visitors saved is destroyed. This can't be undone.")),
        ("lock", t!("Lock")), ("try_again", t!("Try again")), ("start_anyway", t!("Start anyway")), ("get_ready", t!("Get games ready")), ("unlock", t!("Unlock")), ("message", t!("Message")), ("message_hint", t!("Shown on the station's screen")), ("send_message", t!("Send the message")),
        ("player", t!("Player")), ("name", t!("Name")), ("name_optional", t!("Name (optional)")), ("rename", t!("Rename")), ("rename_player", t!("Rename the player…")), ("fixed", t!("The visitor can't change it")),
        ("time_left", t!("Time left")), ("game", t!("Game")), ("address", t!("Address")), ("code", t!("Code")), ("games_settings", t!("Games and settings…")), ("settings", t!("Settings")),
        ("remove_game", t!("Remove…")), ("remove_it", t!("Remove it")), ("when_free", t!("It is removed once nobody plays there.")), ("sees", t!("Visitors see the games that are ticked.")),
        ("like", t!("Set it up like…")), ("owner_code", t!("The owner's code")), ("new_code", t!("New code")), ("again", t!("Again")), ("set_code", t!("Set the code")), ("not_same", t!("The two aren't the same.")),
        ("too_short", t!("At least four characters, please.")), ("take_off", t!("Take this station off the list…")), ("take_off_yes", t!("Take it off")),
        ("take_off_text", t!("To give it time from here again, you have to add it with a new code. A session that is running there goes on until its time is up.")),
        ("add_station", t!("Add a station")), ("add_text", t!("At the station, open arcade mode in Pogue's settings and let it show a code. Choose the station here and type the code in.")), ("found", t!("Found on the network")),
        ("waiting", t!("Waiting for your answer")), ("dont_add", t!("Don't add it")), ("setups", t!("Setup files")), ("end_it", t!("End it")),
        ("send_games", t!("Send games…")), ("send", t!("Send")), ("now", t!("Send them now")), ("at", t!("Send them at")), ("stop_sending", t!("Stop sending")),
        ("no_games", t!("No games here yet")), ("look", t!("Look now")), ("download", t!("Download")), ("stop", t!("Stop")), ("update_all", t!("Update all")), ("update", t!("Update")), ("stop_updates", t!("Stop the updates")),
        ("install", t!("Install as soon as a station is free")), ("files", t!("Files for the stations")), ("keep", t!("Keep them up to date and give them to every station")),
        ("search", t!("Search")), ("older", t!("Older")), ("nothing", t!("Nothing like that is in the log")), ("reports", t!("Crash reports")), ("no_reports", t!("There are none left.")),
        ("report_send", t!("Send to Pogue's developer")), ("report_text", t!("This is what is sent, together with the whole log of the game's run:")), ("delete", t!("Delete")),
        ("customers", t!("Customers")), ("customer", t!("Customer")), ("new_visitor", t!("New visitor")), ("no_customer", t!("No customer has that name")), ("choose_one", t!("Choose a customer, or leave the name empty.")),
        ("keep_customer", t!("Keep as a customer…")), ("keep_text", t!("What this visitor saved, and what they chose in Pogue, is kept on this computer. It is there again the next time you give them time, at any station.")),
        ("keep_it", t!("Keep")), ("somebody_new", t!("Somebody new")), ("from_list", t!("From the list")), ("their_page", t!("Their page…")), ("all_the_same", t!("Do it all the same")),
        ("kept_text", t!("The games there are closed. What a customer saved is kept on this computer.")), ("end_theirs", t!("End it")), ("new_theirs", t!("Begin it")),
        ("credit", t!("Credit")), ("log_off", t!("Log off")), ("log_off_text", t!("Closes the games there. What wasn't used stays.")), ("pass", t!("Pass")), ("add_credit", t!("Add")), ("take_credit", t!("Take away…")), ("take_sure", t!("Take it away")),
        ("login", t!("Email address or username")), ("save", t!("Save")), ("codes", t!("Guest codes")), ("no_codes", t!("No codes yet")), ("new_guest_code", t!("New guest code")), ("made_up", t!("Made up for you")), ("make_code", t!("Make the code")),
        ("one_place", t!("For one place at a time")), ("many_people", t!("For many people")), ("days", t!("Good for days (0: for ever)")), ("needs_account", t!("Only with an account, and once for each")), ("happened", t!("History")),
        ("delete_code", t!("Delete this code…")), ("delete_code_text", t!("Nobody can use it any more, and what is left on it is gone.")),
        ("close_game", t!("Force close the game…")), ("close_game_sure", t!("Force close the game?")), ("close_game_yes", t!("Force close")), ("all_games", t!("All of them")),
        ("close_game_text", t!("What wasn't saved in it is lost. The session, its time and what was saved stay, and the station goes back to its games.")),
        ("backups", t!("Backups")), ("back_up", t!("Back up now")), ("sign_out", t!("Sign this phone out")), ("trust", t!("The certificate of this page")),
    ];
    all.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>().into()
}

fn color(k: Kind) -> &'static str {
    match k {
        Kind::Playing => "green",
        Kind::Preparing => "teal",
        Kind::NotReady => "red stuck",
        Kind::Soon => "amber",
        Kind::TimeUp => "red",
        Kind::Free => "blue",
        Kind::Locked | Kind::Restarted => "purple",
        Kind::Looking | Kind::Gone | Kind::Refused => "grey",
    }
}

fn text<'a>(b: &'a Value, name: &str) -> &'a str {
    b[name].as_str().unwrap_or_default()
}
fn on(b: &Value, name: &str) -> bool {
    b[name].as_bool().unwrap_or_default()
}
fn odd() -> String {
    // the page and the app are of different versions, or somebody tries something
    t!("That can't be done.").into()
}

/// Lines of the log, for a phone that is signed in.
pub(super) fn log(log: &Journal, station: Option<Public>, b: &Value) -> Value {
    let find: String = text(b, "find").chars().take(100).collect();
    // how far the log has come, on which day and in which language: a phone that has that already isn't told it all again
    let rev = format!("{}.{}.{}", crate::happened::changes(log), chrono::Local::now().format("%Y%m%d"), crate::i18n::current().code);
    if b["rev"].as_str() == Some(&rev) {
        return json!({ "same": true });
    }
    let (lines, more) = crate::happened::lines(log, station, &find, b["skip"].as_u64().unwrap_or(0) as usize, LINES);
    json!({ "lines": lines, "more": more, "rev": rev })
}

/// How long the time that is left may be off on a phone that isn't told it again, in seconds.
const OFF: u64 = 2;

/// What a phone sees of the stations, or only that it is what the phone has: `b` says what that is.
fn look_again(mut v: Value, b: &Value) -> Value {
    // the time that is left runs on by itself: when it ends is what stays the same
    let now = log::now().max(0) as u64;
    let mut ends = vec![];
    for s in v["stations"].as_array_mut().into_iter().flatten().filter(|s| s["counts"] == true && s["unlimited"] != true) {
        ends.push((now + s["left"].as_u64().unwrap_or(0), s["left"].take()));
    }
    let rev: String = Sha256::digest(v.to_string())[..8].iter().map(|b| format!("{b:02x}")).collect();
    let had: Option<Vec<u64>> = b["ends"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect());
    if b["rev"].as_str() == Some(&rev) && had.is_some_and(|h| h.len() == ends.len() && h.iter().zip(&ends).all(|(a, b)| a.abs_diff(b.0) <= OFF)) {
        return json!({ "same": true });
    }
    let mut left = ends.iter_mut().map(|e| e.1.take());
    for s in v["stations"].as_array_mut().into_iter().flatten().filter(|s| s["counts"] == true && s["unlimited"] != true) {
        s["left"] = left.next().unwrap_or_default();
    }
    v["ends"] = ends.iter().map(|e| e.0).collect();
    v["rev"] = rev.into();
    v
}

impl App {
    pub(super) fn phone_log(&self, b: &Value) -> (Arc<Journal>, Option<Public>) {
        (self.console.log().clone(), self.stations.iter().find(|v| hex(&v.key) == text(b, "id")).map(|v| v.key))
    }

    /// One thing that a phone, `who`, asks for or does. It is signed in.
    pub(super) fn from_phone(&mut self, ctx: &egui::Context, who: &str, what: &str, b: &Value) -> Answer {
        match what {
            "look" => Ok(look_again(self.phone_look(), b)),
            "give" => self.phone_give(ctx, b),
            "close_game" => {
                let (views, others) = self.phone_same(b)?;
                let ([v], true) = (&views[..], others.is_empty()) else { return Err(odd()) };
                let game = text(b, "game");
                let there = v.status.as_ref().and_then(|s| s.running.as_ref()).ok_or_else(odd)?;
                if there.is_empty() || !game.is_empty() && !there.iter().any(|r| r.id == game) {
                    return Err(t!("That game doesn't run there any more.").into());
                }
                self.console.give(&v.key, Some(session(v)), Command::CloseGame { game: game.into(), by: who.into() });
                self.done()
            }
            "customers" => {
                let find: String = text(b, "find").chars().take(100).collect();
                let some = crate::customers::matching(self.console.customers(), &find, 51);
                Ok(json!({ "more": some.len() > 50, "customers": some.iter().take(50).map(|c| json!({ "id": c.id, "name": c.name, "last": crate::customers::date(c.last) })).collect::<Vec<_>>() }))
            }
            "customer" => {
                let all = self.console.customers();
                let c = all.get(text(b, "id")).ok_or_else(odd)?;
                let stats = self.console.customer_stats().remove(&c.id).unwrap_or_default();
                let room = all.saves(&c.id).iter().map(|g| g.room).sum();
                Ok(json!({ "name": c.name, "figures": crate::customers::figures_for_phone(&stats, &c, room), "at": all.is_at(&c.id).map(|a| t!("Is at {station} now", station = a.1)), "credit": self.credit_for_phone(&c.id) }))
            }
            "credit" => self.phone_credit(b),
            "codes" => Ok(self.codes_for_phone()),
            // somebody is about to be asked for their name: it isn't closed meanwhile
            "hold" => {
                let views = self.phone_same(b)?.0;
                self.give(ctx, &views, &Command::KeepOpen { secs: 300 });
                self.done()
            }
            "keep" => {
                let (views, others) = self.phone_same(b)?;
                let (true, [v]) = (others.is_empty(), &views[..]) else { return Err(odd()) };
                if session(v).is_empty() || crate::customers::at(v).is_some() || !crate::customers::takes(v) {
                    return Err(odd());
                }
                let id = Some(text(b, "customer").to_string()).filter(|i| !i.is_empty());
                let name = pogue_arcade_protocol::clean(text(b, "name"), 100);
                if id.is_none() && name.trim().is_empty() {
                    return Err(odd());
                }
                let r = self.keep_visitor(v, id, name.trim(), on(b, "all_the_same"));
                self.phone_may(r.map(|_| ()))
            }
            "message" => {
                let m: String = text(b, "text").trim().chars().take(LONGEST_MESSAGE).collect();
                // only to the visitors it was written for
                let to: Vec<View> = self.phone_same(b)?.0.into_iter().filter(|v| v.link == Link::Connected).collect();
                if m.is_empty() || to.is_empty() {
                    return Err(odd());
                }
                self.give(ctx, &to, &Command::Message { text: m });
                self.done()
            }
            "found" => Ok(self.console.found().iter().filter_map(|f| {
                let a = f.addrs.first()?;
                let a = if a.port() == pogue_arcade_protocol::PORT && a.is_ipv4() { a.ip().to_string() } else { a.to_string() };
                Some(json!({ "name": f.name, "address": a }))
            }).collect()),
            "pair" => {
                self.phone_pairs.retain(|p| p.1.elapsed() < std::time::Duration::from_secs(120));
                if self.phone_pairs.len() >= 5 {
                    return Err(odd());
                }
                let rx = self.console.pair_later(text(b, "address").chars().take(200).collect(), text(b, "code").chars().take(12).collect());
                self.phone_pair_id += 1;
                self.phone_pairs.push((self.phone_pair_id, std::time::Instant::now(), rx));
                Ok(json!({ "id": self.phone_pair_id }))
            }
            "paired" => {
                let n = self.phone_pairs.iter().position(|p| Some(p.0) == b["id"].as_u64()).ok_or_else(odd)?;
                match self.phone_pairs[n].2.try_recv() {
                    Err(std::sync::mpsc::TryRecvError::Empty) => Ok(json!({ "wait": true })),
                    r => {
                        self.phone_pairs.remove(n);
                        match r {
                            Ok(Ok(name)) => Ok(json!({ "name": name })),
                            Ok(Err(e)) => Err(pair_failed(e)),
                            Err(_) => Err(odd()),
                        }
                    }
                }
            }
            "answer" => {
                let a = self.asking.iter().find(|a| hex(&a.key) == text(b, "id")).map(|a| a.key).ok_or_else(odd)?;
                self.console.answer(&a, on(b, "yes")).map_err(|error| t!("It didn't work: {error}", error))?;
                self.done()
            }
            "remove" => {
                let v = self.phone_view(b)?;
                self.console.remove(&v.key).map_err(|error| t!("The list of stations couldn't be saved: {error}", error))?;
                self.done()
            }
            "end_setup" => {
                self.console.end_setup(text(b, "id")).map_err(|error| t!("It didn't work: {error}", error))?;
                self.done()
            }
            "station" => {
                let v = self.phone_view(b)?;
                Ok(self.phone_station(&v))
            }
            "set" => self.phone_set(ctx, b),
            "like" => {
                let v = self.phone_view(b)?;
                let other = self.stations.iter().find(|o| hex(&o.key) == text(b, "other") && o.key != v.key && o.games.is_some() && o.settings.is_some()).cloned().ok_or_else(odd)?;
                self.set_up_like(&v.key, &other);
                self.done()
            }
            "games" => Ok(json!({
                "games": self.games.have().iter().map(|h| json!({
                    "id": h.sha256, "title": h.title(), "kind": h.games.first().map_or("", |g| station::kind(&g.kind)), "size": megabytes(h.size),
                })).collect::<Vec<_>>(),
                "stations": self.stations.iter().map(|v| json!({
                    "id": hex(&v.key), "name": v.name, "line": self.games_at(v), "failed": self.games.failed.get(&v.key),
                    "going": v.sending_games || self.games.wanted(&v.key).is_some_and(|w| !w.games.is_empty()),
                })).collect::<Vec<_>>(),
            })),
            "send_games" => {
                let views: Vec<View> = self.phone_views(b)?.into_iter().filter(|v| v.takes_games() || v.link != Link::Connected).collect();
                let ids: Vec<&str> = b["games"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let games: Vec<String> = self.games.have().iter().map(|h| h.sha256.clone()).filter(|s| ids.contains(&s.as_str())).collect();
                let after = match &b["at"] {
                    Value::Null => None,
                    h => Some(h.as_u64().filter(|h| *h < 24).and_then(|h| crate::games::next(h as u32)).ok_or_else(odd)?),
                };
                if games.is_empty() || views.is_empty() {
                    return Err(odd());
                }
                for v in &views {
                    self.games.want(&v.key, &games, BTreeMap::new(), false);
                    self.games.wait_until(&v.key, after);
                }
                self.done()
            }
            "stop_games" => {
                for v in self.phone_views(b)? {
                    self.games.forget_games(&v.key);
                    self.console.stop_games(&v.key);
                }
                self.done()
            }
            "updates" => Ok(self.phone_updates()),
            "update" => {
                match text(b, "what") {
                    "look" => self.updates.look(&self.stations, self.settings.look, true),
                    "stop" => self.updates.stop(),
                    "fetch" => {
                        let missing = self.phone_missing();
                        self.updates.fetch(missing);
                    }
                    "send" => {
                        let views = if b["to"].is_null() { self.stations.clone() } else { self.phone_views(b)? };
                        let ready: Vec<View> = self.can_update(&views).into_iter().filter(|v| self.updates.package(v).is_some()).collect();
                        self.send_updates(&ready);
                    }
                    "stop_sending" => {
                        for v in self.stations.iter().filter(|v| self.updates.stoppable(v)) {
                            self.console.stop_update(&v.key);
                        }
                    }
                    "install" => {
                        self.settings.install = on(b, "on");
                        self.save_settings(ctx);
                        self.change_updates();
                    }
                    _ => return Err(odd()),
                }
                self.done()
            }
            "files" => {
                match text(b, "what") {
                    "" => return Ok(self.files_for_phone()),
                    "look" => self.shared.look_now(&self.stations),
                    "on" => self.files_on(on(b, "on")),
                    "stop" => self.shared.pause(),
                    _ => return Err(odd()),
                }
                self.done()
            }
            "backup" => {
                if on(b, "now") {
                    if !self.backups.has_folder() {
                        return Err(odd());
                    }
                    self.back_up_now(ctx);
                }
                Ok(self.backup_for_phone())
            }
            "reports" => Ok(self.reports.iter().rev().map(|r| json!({
                "id": r.report.id, "station": r.station, "title": r.report.title, "when": log::time(r.report.when.min(log::now() as u64) as i64),
                "what": if r.report.crashed { t!("It crashed") } else { t!("It didn't start") }, "going": self.sending.as_ref().is_some_and(|s| s.0 == r.report.id),
            })).collect()),
            "report" => {
                let r = self.reports.iter().find(|r| r.report.id == text(b, "id")).cloned().ok_or_else(odd)?;
                match text(b, "what") {
                    "" => return Ok(json!({ "text": self.console.report(&r.report.id).map(|d| crate::reports::lines(&d).join("\n")).unwrap_or_default() })),
                    "send" => self.send_report(ctx, &r),
                    "delete" if self.sending.as_ref().is_none_or(|s| s.0 != r.report.id) => self.console.drop_report(&r.report.id),
                    _ => return Err(odd()),
                }
                self.done()
            }
            _ => Err(odd()),
        }
    }

    /// What became of an order for a customer; one that has to be asked about first is.
    fn phone_may(&mut self, r: Result<(), (NotGiven, String)>) -> Answer {
        match r {
            Ok(()) => self.done(),
            Err((e, name)) => {
                let text = crate::customers::why_not(&e, &name);
                if let NotGiven::MayBeAt(_) = e { Ok(json!({ "sure": text })) } else { Err(text) }
            }
        }
    }

    fn done(&mut self) -> Answer {
        Ok(json!({}))
    }

    fn phone_view(&self, b: &Value) -> Result<View, String> {
        self.stations.iter().find(|v| hex(&v.key) == text(b, "id")).cloned().ok_or_else(odd)
    }
    /// Those in `to`, each with the session that the phone saw there.
    fn phone_views(&self, b: &Value) -> Result<Vec<View>, String> {
        let to = b["to"].as_array().ok_or_else(odd)?;
        let views: Vec<View> = self.stations.iter().filter(|v| to.iter().any(|t| text(t, "id") == hex(&v.key))).cloned().collect();
        if views.is_empty() { Err(odd()) } else { Ok(views) }
    }

    /// The same, apart by whether they still have the session that the phone saw.
    fn phone_same(&self, b: &Value) -> Result<(Vec<View>, Vec<View>), String> {
        let to = b["to"].as_array().cloned().unwrap_or_default();
        Ok(self.phone_views(b)?.into_iter().partition(|v| to.iter().any(|t| text(t, "id") == hex(&v.key) && text(t, "session") == session(v))))
    }

    fn phone_give(&mut self, ctx: &egui::Context, b: &Value) -> Answer {
        let (views, others) = self.phone_same(b)?;
        // pressed twice, or here and at the desk at once
        let lately = |v: &View| v.waiting || self.phone_gave.get(&v.key).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1));
        if matches!(text(b, "what"), "start" | "new" | "add") {
            if let Some(v) = views.iter().find(|v| lately(v)) {
                return Err(t!("{name}: nothing was done, because time was given there a moment ago.", name = v.name));
            }
            self.phone_gave.extend(views.iter().map(|v| (v.key, std::time::Instant::now())));
        }
        let secs = b["minutes"].as_u64().filter(|m| (1..=MOST_SECS / 60).contains(m)).map(|m| m * 60);
        let secs = if on(b, "unlimited") { Some(UNLIMITED) } else { secs };
        let name = pogue_arcade_protocol::clean(text(b, "name"), 15);
        let fixed = on(b, "fixed");
        let only = |k: &[Kind]| views.iter().filter(|v| k.contains(&kind(v))).cloned().collect::<Vec<_>>();
        if let (false, true) = (text(b, "customer").is_empty(), matches!(text(b, "what"), "start" | "new")) {
            let (true, [v]) = (others.is_empty(), &views[..]) else { return Err(odd()) };
            if !crate::customers::takes(v) || text(b, "what") == "start" && !session(v).is_empty() {
                return Err(odd());
            }
            let id = text(b, "customer");
            let r = self.console.give_to(&v.key, session(v), secs.ok_or_else(odd)?, id, false, on(b, "all_the_same"));
            if r.is_err() {
                self.phone_gave.remove(&v.key);
            }
            let name = self.name_of(id).unwrap_or_default();
            return self.phone_may(r.map_err(|e| (e, name)));
        }
        let has = |yes: bool| views.iter().filter(|v| session(v).is_empty() != yes).cloned().collect::<Vec<_>>();
        let (views, what) = match text(b, "what") {
            w @ ("start" | "new") => {
                let secs = secs.ok_or_else(odd)?;
                let views = if w == "new" { views } else { has(false) };
                match &views[..] {
                    [v] if crate::has_names(v) && !name.trim().is_empty() => (views.clone(), Command::NewSessionFor { secs, name: name.trim().into(), fixed }),
                    _ if w == "new" => (views, Command::NewSession { secs }),
                    _ => (views, Command::AddTime { secs }),
                }
            }
            "add" => {
                let secs = secs.ok_or_else(odd)?;
                let (paid, timed): (Vec<View>, Vec<View>) = has(true).into_iter().partition(|v| crate::credit::using(v).is_some());
                if !paid.is_empty() {
                    // one of them, or it wouldn't be plain whose credit it is
                    let (true, Some(u)) = (paid.len() == 1 && timed.is_empty(), crate::credit::using(&paid[0])) else { return Err(t!("They play on their own credit: add time to one station at a time.").into()) };
                    let g = if secs == UNLIMITED { Gift::Unlimited } else { Gift::Credit { secs } };
                    let purse = self.console.accounts().at(&paid[0].key, &u.session).unwrap_or_default();
                    self.console.put_on(&purse, &g, "", None).map_err(|e| crate::credit::why_no(&e))?;
                    return self.done();
                }
                (timed, Command::AddTime { secs })
            }
            "off" => (has(true).into_iter().filter(|v| crate::credit::using(v).is_some()).collect(), Command::LogOff),
            "time" => (has(true), Command::SetTime { secs: secs.ok_or_else(odd)? }),
            "end" => (has(true), Command::EndSession),
            "again" => (only(&[Kind::NotReady]), Command::TryAgain),
            "anyway" => (only(&[Kind::NotReady]), Command::StartAnyway),
            "ready" => (views.iter().filter(|v| v.status.as_ref().is_some_and(|s| s.games_ready.is_some())).cloned().collect(), Command::GetGamesReady),
            "lock" => (only(&[Kind::Playing, Kind::Soon]), Command::Lock),
            "unlock" => (only(&[Kind::Locked, Kind::Restarted]).into_iter().filter(|v| v.left_secs > 0).collect(), Command::Unlock),
            "rename" if !name.trim().is_empty() => (has(true).into_iter().filter(crate::has_names).collect(), Command::Rename { name: name.trim().into(), fixed }),
            _ => return Err(odd()),
        };
        self.give(ctx, &views, &what);
        match others.first() {
            // somebody else was quicker, here or at the desk
            Some(v) => Err(t!("{name}: nothing was done, because another session has begun or ended there meanwhile.", name = v.name)),
            None if views.is_empty() => Err(odd()),
            None => self.done(),
        }
    }

    fn phone_look(&self) -> Value {
        let stations: Vec<Value> = self.stations.iter().map(|v| {
            let (k, s, how) = (kind(v), v.status.as_ref(), self.updates.how(v));
            let had = s.is_some_and(|s| s.session.is_some());
            let quiet = matches!(how, How::UpToDate | How::Unknown | How::ByHand | How::New);
            let about = self.about(v);
            json!({
                "id": hex(&v.key), "name": v.name, "color": color(k), "says": tile::line_of(v, k), "stuck": k == Kind::NotReady, "readies": s.is_some_and(|s| s.games_ready.is_some()), "connected": v.link == Link::Connected && s.is_some(),
                "session": session(v), "left": v.left_secs, "unlimited": crate::unlimited(v), "counts": matches!(k, Kind::Playing | Kind::Soon) || k == Kind::Gone && s.is_some_and(|s| s.state == pogue_arcade_protocol::message::State::Playing),
                "takes": crate::customers::takes(v), "customer": crate::customers::at(v).map(|c| json!({ "id": c, "name": self.name_of(c).unwrap_or_default() })),
                "credit": crate::credit::using(v).is_some(), "clock": had, "running": s.and_then(|s| s.running.as_ref()), "names": crate::has_names(v), "fixed": s.and_then(|s| s.player.as_ref()).is_some_and(|p| p.fixed),
                "player": s.and_then(|s| s.player.as_ref()).filter(|_| had).map_or("", |p| p.name.as_str()),
                "game": s.and_then(|s| s.game.as_deref()).filter(|_| had).unwrap_or(""),
                "line": if quiet && !about.is_empty() { about } else { how.text() }, "why": s.and_then(|s| s.preparing.as_ref()).and_then(|p| p.failed).map(|w| tile::not_ready(w).to_string()).or_else(|| how.why()), "marked": self.marked.contains(&v.key), "waiting": v.waiting,
                "address": v.addr.map(|a| a.ip().to_canonical().to_string()), "update": matches!(how, How::New | How::Failed(..)) && self.updates.package(v).is_some(), "games": v.takes_games() && v.link == Link::Connected,
                "can_lock": matches!(k, Kind::Playing | Kind::Soon), "can_unlock": matches!(k, Kind::Locked | Kind::Restarted) && v.left_secs > 0,
            })
        }).collect();
        let count = |k: &[Kind]| self.stations.iter().filter(|v| k.contains(&kind(v))).count();
        json!({
            "stations": stations,
            "orders": crate::order::By::ALL.iter().map(|by| (by.id(), self.ordered(&crate::order::Order::new(*by, false)))).collect::<std::collections::BTreeMap<_, _>>(),
            "head": if self.stations.is_empty() { String::new() } else { t!("{playing} playing, {free} free", playing = count(&[Kind::Preparing, Kind::NotReady, Kind::Playing, Kind::Soon]), free = count(&[Kind::Free])) },
            "notices": self.notices.iter().map(|n| json!({ "text": n.text, "bad": n.bad })).collect::<Vec<_>>(),
            "latest": crate::happened::lines(self.console.log(), None, "", 0, 6).0,
            "asking": self.asking.iter().map(|a| json!({ "id": hex(&a.key), "name": a.name, "address": a.addr.ip().to_canonical().to_string() })).collect::<Vec<_>>(),
            "setups": self.console.setups().iter().filter(|s| !s.ended).map(|s| json!({ "id": s.id, "text": t!("until {time}", time = log::time(s.until as i64)) })).collect::<Vec<_>>(),
            "reports": self.reports.len(),
            "minutes": self.settings.minutes,
        })
    }

    fn phone_station(&self, v: &View) -> Value {
        let mut groups = vec![];
        for (heading, names) in station::groups() {
            let some: Vec<Value> = names.iter().filter_map(|n| v.settings.iter().flat_map(|s| s.iter()).find(|s| s.name == *n)).filter_map(|s| {
                let takes = match &s.takes {
                    Takes::OnOff => json!({ "type": "on" }),
                    Takes::Number { from, to } => json!({ "type": "number", "from": from, "to": to }),
                    Takes::OneOf(all) => json!({ "type": "one", "of": all.iter().map(|a| (a.clone(), station::choice(&s.name, a))).collect::<Vec<_>>() }),
                    Takes::Text { longest } => json!({ "type": "text", "longest": longest.min(&10_000), "hint": station::own_text(&s.name) }),
                };
                Some(json!({ "name": s.name, "label": station::setting(&s.name)?, "value": s.value, "takes": takes }))
            }).collect();
            if !some.is_empty() {
                groups.push(json!({ "heading": heading, "settings": some }));
            }
        }
        let mut games: Vec<_> = v.games.iter().flat_map(|g| g.iter()).collect();
        games.sort_by_cached_key(|g| g.title.to_lowercase());
        json!({
            "games": games.iter().map(|g| json!({ "id": g.id, "title": g.title, "kind": station::kind(&g.kind), "shown": g.shown, "sent": g.sent })).collect::<Vec<_>>(),
            "ready": v.games.is_some() && v.settings.is_some(), "settings": groups, "line": self.setting_up(v).unwrap_or_else(|| self.games.says(v)),
            "code": v.status.as_ref().and_then(|s| s.contents.as_ref()).and_then(|c| c.code),
            "others": self.stations.iter().filter(|o| o.key != v.key && o.games.is_some() && o.settings.is_some()).map(|o| json!({ "id": hex(&o.key), "name": o.name })).collect::<Vec<_>>(),
        })
    }

    fn phone_set(&mut self, ctx: &egui::Context, b: &Value) -> Answer {
        let v = self.phone_view(b)?;
        let game = || v.games.iter().flat_map(|g| g.iter()).find(|g| g.id == text(b, "game")).cloned().ok_or_else(odd);
        let what = match text(b, "what") {
            "show" => Change::Show { games: vec![game()?.id], shown: on(b, "on") },
            "remove" => Change::Remove { games: vec![Some(game()?).filter(|g| g.sent).ok_or_else(odd)?.id] },
            "name" => {
                let name = pogue_arcade_protocol::clean_name(text(b, "value"));
                if name.is_empty() {
                    return Err(odd());
                }
                Change::Name { name }
            }
            "setting" => {
                let s = v.settings.iter().flat_map(|s| s.iter()).find(|s| s.name == text(b, "name") && station::setting(&s.name).is_some()).ok_or_else(odd)?;
                let value: Setting = serde_json::from_value(b["value"].clone()).map_err(|_| odd())?;
                Change::Set { values: vec![(s.name.clone(), value)] }
            }
            "code" => {
                let code = text(b, "value");
                if code.chars().count() < 4 {
                    return Err(t!("At least four characters, please.").into());
                }
                Change::Code { code: Secret(code.chars().take(100).collect()) }
            }
            _ => return Err(odd()),
        };
        if self.change(ctx, &v, what) { self.done() } else { Err(t!("Not reachable, so nothing was done there: {names}", names = v.name)) }
    }

    fn phone_missing(&self) -> Vec<updates::Found> {
        let mut files: Vec<updates::Found> = Vec::new();
        for f in self.stations.iter().flat_map(|v| self.updates.lacks(v)) {
            if self.updates.size(&f).is_none() && !files.contains(&f) {
                files.push(f);
            }
        }
        files
    }

    fn phone_updates(&self) -> Value {
        let busy = self.updates.busy();
        let missing = self.phone_missing();
        let mut new: Vec<&str> = missing.iter().map(|f| updates::title(updates::group(&f.part))).collect();
        new.dedup();
        json!({
            "looked": self.updates.looked().map(|t| t!("Last looked: {time}", time = log::time(t))), "looking": busy == Busy::Looking,
            "coming": if let Busy::Fetching { part, have, size } = &busy { Some(json!({ "title": updates::title(updates::group(part)), "have": megabytes(*have), "percent": (have * 100).checked_div(*size) })) } else { None },
            "missing": new, "error": self.updates.error().map(|error| t!("It didn't work: {error}", error)), "install": self.settings.install,
            "ready": self.can_update(&self.stations).iter().any(|v| self.updates.package(v).is_some()), "stoppable": self.stations.iter().any(|v| self.updates.stoppable(v)),
            "stations": self.stations.iter().map(|v| {
                let how = self.updates.how(v);
                json!({ "name": v.name, "version": v.status.as_ref().map(|s| format!("Pogue {}", s.version)), "line": if how == How::Unknown { tile::says(kind(v)).to_string() } else { how.text() }, "why": how.why() }) // not translated: a name and a number
            }).collect::<Vec<_>>(),
        })
    }
}

/// Why a station wasn't added.
pub(crate) fn pair_failed(e: PairFailed) -> String {
    match e {
        PairFailed::NotThere => t!("Nothing answers at this address. Is the station on, with arcade mode turned on?").into(),
        PairFailed::NotPairing => t!("The station doesn't take this code any more. Let it show a new one.").into(),
        PairFailed::WrongCode => t!("That isn't the code this station shows. Check that it is the right station: after three wrong codes it needs a new one.").into(),
        PairFailed::Other(error) => t!("It didn't work: {error}", error),
    }
}
