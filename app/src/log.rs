//! The log of sessions: the station, when one began and ended, and the minutes given. Kept on this computer only.
use chrono::TimeZone;
use pogue_arcade_protocol::message::Status;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const MOST: usize = 50_000;
/// So many new ones of one station at once, and then one a minute.
const AT_ONCE: f64 = 30.0;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    /// The session's name, which says nothing of the visitor.
    pub id: String,
    pub station: String,
    /// The station's key: two may have the same name.
    pub key: String,
    /// In seconds since 1970.
    pub start: i64,
    pub given_secs: u64,
    /// When its visitor last played; none while it goes on.
    pub end: Option<i64>,
    /// Over, also when `end` isn't known because it and the next one ended while this app was closed.
    #[serde(default)]
    pub over: bool,
}

pub struct Log {
    pub entries: Vec<Entry>,
    new: HashMap<String, (f64, Instant)>,
    /// What each station said last, once it is all in the list.
    said: HashMap<String, Said>,
    /// Something isn't written yet.
    unsaved: bool,
    saver: Saver,
}

/// The station's name, its session with the time given, and the one before that.
type Said = (String, Option<(String, u64)>, Option<String>);

/// Writes on a thread of its own, so that nothing waits for the disk; what comes last counts.
struct Saver {
    to: Option<Sender<Vec<u8>>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Why it couldn't be read or written.
    error: Arc<Mutex<Option<String>>>,
}
impl Saver {
    /// `broken`: what is there is damaged. It is kept beside the new one.
    fn start(file: PathBuf, mut broken: bool, error: Option<String>) -> Saver {
        let error = Arc::new(Mutex::new(error));
        let (to, all) = channel::<Vec<u8>>();
        let e = error.clone();
        let save = move |data: &[u8]| -> std::io::Result<()> {
            if broken {
                std::fs::rename(&file, file.with_extension("damaged"))?;
                broken = false;
            }
            write(&file, data)
        };
        let run = move |mut save: Box<dyn FnMut(&[u8]) -> std::io::Result<()>>| {
            while let Ok(data) = all.recv() {
                let r = save(&all.try_iter().last().unwrap_or(data));
                *e.lock().unwrap_or_else(|e| e.into_inner()) = r.err().map(|e| e.to_string());
            }
        };
        let thread = std::thread::Builder::new().name("sessions".into()).spawn(move || run(Box::new(save))).ok();
        Saver { to: Some(to), thread, error }
    }
}
impl Drop for Saver {
    fn drop(&mut self) {
        self.to = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn write(file: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = file.with_extension("new");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    std::fs::rename(tmp, file)
}

impl Drop for Log {
    fn drop(&mut self) {
        if self.unsaved {
            self.save();
        }
    }
}

impl Log {
    pub fn open(file: PathBuf) -> Log {
        let (entries, error) = match std::fs::read(&file) {
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(e) => (e, None),
                Err(e) => (vec![], Some(e.to_string())),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (vec![], None),
            Err(e) => (vec![], Some(e.to_string())),
        };
        Log { entries, new: HashMap::new(), said: HashMap::new(), unsaved: false, saver: Saver::start(file, error.is_some(), error) }
    }

    fn save(&mut self) {
        self.unsaved = false;
        if let (Ok(d), Some(to)) = (serde_json::to_vec(&self.entries), &self.saver.to) {
            let _ = to.send(d);
        }
    }

    /// Why it couldn't be read or written.
    pub fn error(&self) -> Option<String> {
        self.saver.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether this station may have another new one now.
    fn may(&mut self, key: &str) -> bool {
        let (left, since) = self.new.entry(key.into()).or_insert((AT_ONCE, Instant::now()));
        *left = (*left + since.elapsed().as_secs_f64() / 60.0).min(AT_ONCE);
        *since = Instant::now();
        let may = *left >= 1.0;
        *left -= if may { 1.0 } else { 0.0 };
        may
    }

    /// Takes in what a station says of itself, at `now`.
    pub fn see(&mut self, key: &str, station: &str, s: &Status, now: i64) {
        let same = |a: &Said| a.0 == station && a.1.as_ref().map(|x| (x.0.as_str(), x.1)) == s.session.as_ref().map(|x| (x.id.as_str(), x.given_secs)) && a.2.as_deref() == s.previous.as_ref().map(|p| p.id.as_str());
        if self.said.get(key).is_some_and(same) {
            return;
        }
        let (mut changed, mut whole) = (false, true);
        if let Some(p) = &s.previous {
            if let Some(e) = self.entries.iter_mut().rev().find(|e| e.id == p.id && !e.over) {
                e.end = Some((now - p.ago_secs as i64).max(e.start));
                e.given_secs = p.given_secs;
                e.over = true;
                changed = true;
            }
        }
        let here = s.session.as_ref().map(|x| x.id.as_str()).unwrap_or("");
        for e in self.entries.iter_mut().filter(|e| !e.over && e.key == key && e.id != here) {
            e.over = true;
            changed = true;
        }
        if let Some(x) = &s.session {
            match self.entries.iter().rposition(|e| e.id == x.id) {
                Some(i) => {
                    let e = &mut self.entries[i];
                    if e.given_secs != x.given_secs || e.station != station {
                        // without a limit it grows all the time: once a minute is written, and at the end
                        self.unsaved = true;
                        changed |= !s.unlimited || e.given_secs / 60 != x.given_secs / 60 || e.station != station;
                        e.given_secs = x.given_secs;
                        e.station = station.into();
                    }
                }
                None if !self.may(key) => whole = false,
                None => {
                    self.entries.push(Entry { id: x.id.clone(), station: station.into(), key: key.into(), start: now - x.age_secs as i64, given_secs: x.given_secs, end: None, over: false });
                    if self.entries.len() > MOST {
                        // it may be one that goes on
                        self.entries.remove(0);
                        self.said.clear();
                    }
                    changed = true;
                }
            }
        }
        if whole {
            self.said.insert(key.into(), (station.into(), s.session.as_ref().map(|x| (x.id.clone(), x.given_secs)), s.previous.as_ref().map(|p| p.id.clone())));
        } else {
            self.said.remove(key);
        }
        if changed {
            self.save();
        }
    }

    /// Empties it, but for the sessions that go on.
    pub fn clear(&mut self) {
        self.entries.retain(|e| !e.over);
        self.said.clear();
        self.save();
    }

    pub fn csv(&self) -> String {
        let mut o = String::from("\u{feff}");
        let head = [t!("Station"), t!("Started"), t!("Minutes given"), t!("End")];
        o += &(head.map(field).join(",") + "\r\n");
        for e in &self.entries {
            o += &format!("{},{},{},{}\r\n", field(&e.station), time(e.start), minutes(e.given_secs), e.end.map(time).unwrap_or_default());
        }
        o
    }
}

/// A CSV field; one that a spreadsheet would take for a formula is made text.
pub fn field(s: &str) -> String {
    let mut s = if s.starts_with(['=', '+', '-', '@', '\t']) { format!("'{s}") } else { s.to_string() };
    // where a semicolon stands between the fields, what follows one would be another field
    for c in ['=', '+', '-', '@', '\t'] {
        s = s.replace(&format!(";{c}"), &format!(";'{c}"));
    }
    if s.contains([',', '"', '\n', '\r', ';']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

pub fn minutes(secs: u64) -> u64 {
    secs.saturating_add(30) / 60
}

pub fn time(t: i64) -> String {
    chrono::Local.timestamp_opt(t, 0).single().map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pogue_arcade_protocol::message::*;

    fn status(session: Option<(&str, u64, u64)>, previous: Option<(&str, u64, u64)>) -> Status {
        Status {
            update: None, shaders: None, reports: 0, contents: None, accounts: None, running: None, gives: None, player: None, events: None, files: None, near: None, preparing: None, close_after: None, closes_in: None, games_ready: None, saves: None,
            protocol: 1, name: "a".into(), version: "1".into(), state: State::Playing, left_secs: 1, unlimited: false, game: None,
            session: session.map(|(id, age_secs, given_secs)| SessionInfo { id: id.into(), age_secs, given_secs, idle_secs: 0, customer: None }),
            previous: previous.map(|(id, given_secs, ago_secs)| Ended { id: id.into(), given_secs, ago_secs }),
            now: Moment::default(),
        }
    }

    #[test]
    fn one_without_a_limit() {
        let f = std::env::temp_dir().join(format!("pogue-manager-log-unlimited-{}", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let mut l = Log::open(f.clone());
        for (given, written) in [(5, true), (59, false), (60, true), (119, false)] {
            l.see("k", "PC 1", &Status { unlimited: true, ..status(Some(("a", given, given)), None) }, 1000 + given as i64);
            assert_eq!((l.entries[0].given_secs, !l.unsaved), (given, written));
        }
        drop(l);
        assert_eq!(Log::open(f.clone()).entries[0].given_secs, 119);
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn sessions() {
        let f = std::env::temp_dir().join(format!("pogue-manager-log-{}", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let mut l = Log::open(f.clone());
        l.see("k", "PC 1", &status(Some(("a", 10, 900)), None), 1000);
        l.see("k", "PC 1", &status(Some(("a", 70, 1800)), None), 1060);
        // ended while the app was closed
        drop(l);
        let mut l = Log::open(f.clone());
        assert_eq!(l.entries, [Entry { id: "a".into(), station: "PC 1".into(), key: "k".into(), start: 990, given_secs: 1800, end: None, over: false }]);
        l.see("k", "=PC, 1", &status(Some(("b", 5, 60)), Some(("a", 2700, 300))), 5000);
        assert_eq!((l.entries[0].end, l.entries[0].given_secs), (Some(4700), 2700));
        // the same again changes nothing, and another time does
        let before = l.entries.clone();
        l.see("k", "=PC, 1", &status(Some(("b", 9, 60)), Some(("a", 2700, 304))), 5004);
        assert_eq!(l.entries, before);
        l.see("k", "=PC, 1", &status(Some(("b", 9, 90)), Some(("a", 2700, 304))), 5004);
        assert_eq!(l.entries[1].given_secs, 90);
        let csv = l.csv();
        assert!(csv.lines().count() == 3 && csv.contains(",45,") && csv.contains("\"'=PC, 1\""), "{csv}");
        l.clear();
        assert_eq!(l.entries.len(), 1);
        // b and another ended unseen
        l.see("k", "PC 1", &status(Some(("d", 0, 60)), Some(("c", 60, 5))), 9000);
        assert!(l.entries[0].over && l.entries[0].end.is_none() && !l.entries[1].over);
        // one that says it has another one all the time
        (0..100).for_each(|n| l.see("bad", "PC 2", &status(Some((&format!("n{n}"), 0, 60)), None), 9000));
        assert_eq!(l.entries.iter().filter(|e| e.key == "bad").count(), AT_ONCE as usize);
        drop(l);
        // a damaged one isn't written over
        std::fs::write(&f, b"[{").unwrap();
        let mut l = Log::open(f.clone());
        assert!(l.error().is_some());
        l.see("k", "PC 1", &status(Some(("c", 0, 60)), None), 1);
        drop(l);
        assert_eq!(field("a;=1+1;b"), "\"a;'=1+1;b\"");
        assert_eq!(std::fs::read(f.with_extension("damaged")).unwrap(), b"[{");
        let _ = std::fs::remove_file(f.with_extension("damaged"));
        let _ = std::fs::remove_file(f);
    }
}
