//! Reports on games that crashed or didn't start. A station keeps them until a desk has fetched them, and the desk until somebody
//! there sends them on or deletes them.
//!
//! Each is a file: a line of JSON about it, and then the report as it came.
use crate::keys::{as_hex, Public};
use crate::store;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The largest report.
pub const LARGEST: usize = 4 << 20;
/// A station keeps this many: the oldest go first.
pub const MOST: usize = 20;
/// The first line of a file is no longer than this.
const LONGEST_HEAD: u64 = 4096;
/// Left free on a station's disk.
const SPARE: u64 = 64 << 20;

/// What a report is about.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Report {
    pub id: String,
    /// The game's name.
    pub title: String,
    /// In seconds since 1970, by the station's clock.
    pub when: u64,
    /// False: the game didn't start.
    pub crashed: bool,
    pub size: u64,
}

/// The first line of a file.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Head {
    pub title: String,
    pub when: u64,
    pub crashed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<From>,
}

/// The station it came from, at the desk.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct From {
    #[serde(with = "as_hex")]
    pub key: Public,
    pub name: String,
}

/// Keeps a report for the desk: `dir` is [`crate::station::Options::dir`], and `json` what the developer would get, a JSON object.
/// It works from any process, whether the station is listening or not. It writes to the disk.
pub fn keep(dir: &Path, title: &str, crashed: bool, json: &[u8]) -> Result<(), String> {
    if !is_object(json) {
        return Err("a report is a JSON object of at most 4 MB".into());
    }
    let shelf = Shelf::new(dir);
    store::folder(&shelf.0)?;
    let when = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if crate::update::free(&shelf.0) < SPARE {
        return Err("the disk is full".into());
    }
    // by its time first, so that they sort by it; after the last one too when the clock was set back
    let newest = shelf.names().last().and_then(|n| n.get(..12)?.parse().ok()).unwrap_or(0);
    let id = format!("{:012}-{}", when.max(newest).min(999_999_999_999), crate::hex(&crate::random::<8>()));
    shelf.put(&id, &Head { title: crate::clean(title, 120), when, crashed, from: None }, json)?;
    // of the same second, this one may not be the last by its name
    let others: Vec<String> = shelf.names().into_iter().filter(|n| *n != id).collect();
    for old in &others[..others.len().saturating_sub(MOST - 1)] {
        shelf.drop(old);
    }
    Ok(())
}

pub(crate) fn is_object(json: &[u8]) -> bool {
    json.len() <= LARGEST && std::str::from_utf8(json).is_ok_and(|s| s.trim_start().starts_with('{') && serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok())
}

/// Whether it can be a file's name, wherever it is from.
pub(crate) fn is_id(s: &str) -> bool {
    (1..=80).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
}

/// The folder they are in.
pub(crate) struct Shelf(PathBuf);

impl Shelf {
    pub fn new(dir: &Path) -> Shelf {
        Shelf(dir.join("reports"))
    }
    fn file(&self, id: &str) -> PathBuf {
        self.0.join(format!("{id}.report"))
    }

    /// The oldest first. What a program that ended while it wrote has left behind is deleted.
    pub fn names(&self) -> Vec<String> {
        let mut all = Vec::new();
        for f in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            if let Some(id) = name.strip_suffix(".report").filter(|i| is_id(i)) {
                all.push(id.to_string());
            } else if name.ends_with(".new") && f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(600))) {
                let _ = std::fs::remove_file(f.path());
            }
        }
        all.sort();
        all
    }

    pub fn put(&self, id: &str, head: &Head, json: &[u8]) -> Result<(), String> {
        let mut b = serde_json::to_vec(head).map_err(|e| e.to_string())?;
        b.push(b'\n');
        b.extend(json);
        store::write(&self.file(id), &b)
    }

    /// The file behind its first line, and that line.
    fn open(&self, id: &str) -> std::io::Result<(Head, BufReader<std::fs::File>, u64)> {
        let bad = || std::io::Error::from(std::io::ErrorKind::InvalidData);
        if !is_id(id) {
            return Err(bad());
        }
        let mut f = BufReader::new(std::fs::File::open(self.file(id))?);
        let mut line = Vec::new();
        (&mut f).take(LONGEST_HEAD).read_until(b'\n', &mut line)?;
        let head = serde_json::from_slice(&line).map_err(|_| bad())?;
        Ok((head, f, line.len() as u64))
    }

    pub fn list(&self) -> Vec<(Report, Head)> {
        self.names().into_iter().filter_map(|id| {
            let read = self.open(&id).and_then(|(h, f, n)| Ok((h, f.get_ref().metadata()?.len().saturating_sub(n))));
            match read {
                Ok((h, size)) => Some((Report { id, title: h.title.clone(), when: h.when, crashed: h.crashed, size }, h)),
                Err(e) => {
                    // one that can't be understood never will be
                    if e.kind() == std::io::ErrorKind::InvalidData {
                        self.drop(&id);
                    }
                    None
                }
            }
        }).collect()
    }

    /// At most `most` bytes of the report from `at` on; none at its end, or when it isn't there.
    pub fn piece(&self, id: &str, at: u64, most: usize) -> Vec<u8> {
        let read = || -> std::io::Result<Vec<u8>> {
            let (_, mut f, n) = self.open(id)?;
            f.seek(SeekFrom::Start(n.saturating_add(at)))?;
            let mut b = Vec::new();
            f.take(most as u64).read_to_end(&mut b)?;
            Ok(b)
        };
        read().unwrap_or_default()
    }

    pub fn drop(&self, id: &str) {
        if is_id(id) {
            let _ = std::fs::remove_file(self.file(id));
        }
    }
}
