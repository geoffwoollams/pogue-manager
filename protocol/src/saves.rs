//! What a customer's saves are made of, on both sides: lists of files, and the files by their checksums.
//!
//! A save comes from a visitor's computer, so nothing in it is believed: every list is checked where it arrives, and every file
//! by its checksum before it counts as there.
use crate::message::Value;
use crate::{lock, store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Of one game, unless its owner allows more.
pub const MOST_BYTES: u64 = 1 << 30;
/// However much the owner allows.
pub const MOST_EVER: u64 = 64 << 30;
pub const MOST_FILES: usize = 5000;
/// Of one customer.
pub const MOST_GAMES: usize = 1000;
/// The longest name of a game, and path of a file, in bytes.
pub const LONGEST_GAME: usize = 200;
const LONGEST_PATH: usize = 1024;
const DEEPEST: usize = 32;
/// A list of files, or of games, in bytes.
pub(crate) const LARGEST_LIST: u64 = 8 << 20;
pub(crate) const LARGEST_SETTINGS: u64 = 1 << 20;
const MOST_SETTINGS: usize = 500;

/// Something by its checksum, in small hexadecimal digits.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Blob {
    pub sha256: String,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedFile {
    /// Within the save, with "/" between its parts.
    pub path: String,
    #[serde(flatten)]
    pub blob: Blob,
    /// When it was last changed, in milliseconds since 1970 by the station's clock: some games go by it.
    pub time: i64,
}

/// The saves of a game as they were at one time.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Save {
    pub game: String,
    pub title: String,
    pub made_with: String,
    pub files: Vec<SavedFile>,
}

/// Everything that a station is given of a customer.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub(crate) struct All {
    pub settings: BTreeMap<String, Value>,
    /// The lists of files, one for each game.
    pub games: Vec<Blob>,
    /// Of all files together.
    pub bytes: u64,
}

pub(crate) fn is_game(g: &str) -> bool {
    !g.is_empty() && g.len() <= LONGEST_GAME && !g.chars().any(char::is_control)
}

/// A path within a save that can't lead out of it.
pub fn is_path(p: &str) -> bool {
    let part = |c: &str| !c.is_empty() && c != "." && c != ".." && c.len() <= 255 && !c.contains('\\') && !c.chars().any(char::is_control);
    p.len() <= LONGEST_PATH && p.split('/').count() <= DEEPEST && p.split('/').all(part)
}

/// By its name something that could be run.
pub(crate) fn runs_by_name(p: &str) -> bool {
    const RUN: [&str; 38] = [
        "exe", "dll", "com", "scr", "pif", "cpl", "msi", "msp", "msix", "appx", "ocx", "sys", "drv", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "jse", "wsf", "wsh", "hta", "reg", "lnk", "url", "jar", "so",
        "dylib", "sh", "bash", "py", "pyc", "desktop", "appimage", "service", "ko", "elf",
    ];
    // Windows leaves out what stands at the end
    let name = p.rsplit('/').next().unwrap_or(p).trim_end_matches(['.', ' ']).to_ascii_lowercase();
    name.rsplit_once('.').is_some_and(|(_, e)| RUN.contains(&e.trim())) || name.contains(".so.") || name == "autorun.inf"
}

/// By its first bytes something that could be run.
pub(crate) fn runs(head: &[u8]) -> bool {
    head.starts_with(b"MZ") || head.starts_with(b"\x7fELF") || head.starts_with(b"#!") || head.starts_with(b"\xca\xfe\xba\xbe") || head.starts_with(b"\xcf\xfa\xed\xfe") || head.starts_with(b"L\0\0\0\x01\x14\x02\0")
}

impl Save {
    pub fn bytes(&self) -> u64 {
        self.files.iter().fold(0, |n, f| n.saturating_add(f.blob.size))
    }

    /// Whether everything in it is as it has to be.
    pub(crate) fn check(&self, most: u64) -> Result<(), String> {
        if !is_game(&self.game) || self.files.len() > MOST_FILES || self.bytes() > most.min(MOST_EVER) {
            return Err("too much, or no game".into());
        }
        let mut all = HashSet::new();
        let mut sizes = std::collections::HashMap::new();
        for f in &self.files {
            if !is_path(&f.path) || runs_by_name(&f.path) || !crate::files::is_sha(&f.blob.sha256) || !all.insert(f.path.as_str()) {
                return Err("a file that can't be in a save".into());
            }
            if *sizes.entry(&f.blob.sha256).or_insert(f.blob.size) != f.blob.size {
                return Err("a file of two sizes".into());
            }
        }
        // a file that is a folder too
        let above = |p: &str| p.match_indices('/').any(|(i, _)| all.contains(&p[..i]));
        if self.files.iter().any(|f| above(&f.path)) {
            return Err("a file inside a file".into());
        }
        Ok(())
    }

    pub(crate) fn read(b: &[u8], most: u64) -> Result<Save, String> {
        let s: Save = serde_json::from_slice(b).map_err(|e| e.to_string())?;
        s.check(most)?;
        Ok(Save { title: crate::clean(&s.title, 200), made_with: crate::clean(&s.made_with, 200), ..s })
    }
}

pub(crate) fn settings_fit(s: &BTreeMap<String, Value>) -> bool {
    s.len() <= MOST_SETTINGS && s.keys().all(|k| !k.is_empty() && k.len() <= 200 && !k.chars().any(char::is_control)) && serde_json::to_vec(s).is_ok_and(|b| b.len() as u64 <= LARGEST_SETTINGS)
}

pub(crate) fn blob_of(b: &[u8]) -> Blob {
    Blob { sha256: crate::hex(&Sha256::digest(b)), size: b.len() as u64 }
}

/// The checksum of what somebody chose.
pub(crate) fn sum_of(settings: &BTreeMap<String, Value>) -> String {
    blob_of(&serde_json::to_vec(settings).expect("plain fields")).sha256
}

/// Why something that came isn't kept.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Wrong {
    /// It isn't what its checksum says, or can be run.
    Damaged,
    Disk,
}

/// Files by their checksums, in a folder of their own.
pub(crate) struct Blobs {
    dir: PathBuf,
    /// Those that were looked at since the program began: a power cut may have left another without all of its content.
    sure: Arc<Mutex<HashSet<String>>>,
}

impl Blobs {
    pub fn open(dir: PathBuf) -> Result<Blobs, String> {
        store::folder(&dir)?;
        Ok(Blobs::at(dir))
    }
    /// The same without making the folder.
    pub fn at(dir: PathBuf) -> Blobs {
        Blobs { dir, sure: Arc::default() }
    }
    /// The same, with what is known of the folder's files already: they aren't read once more to see what they are.
    pub fn knowing(dir: PathBuf, sure: Arc<Mutex<HashSet<String>>>) -> Blobs {
        Blobs { dir, sure }
    }

    pub fn path(&self, sha: &str) -> PathBuf {
        self.dir.join(sha)
    }
    fn part(&self, sha: &str) -> PathBuf {
        self.dir.join(format!("{sha}.part"))
    }

    /// Whether it is here, whole.
    pub fn has(&self, b: &Blob) -> bool {
        if !crate::files::is_sha(&b.sha256) || !std::fs::symlink_metadata(self.path(&b.sha256)).is_ok_and(|m| m.is_file() && m.len() == b.size) {
            return false;
        }
        if lock(&self.sure).contains(&b.sha256) {
            return true;
        }
        match crate::update::sha256(&self.path(&b.sha256)) {
            Ok((sha, _)) if sha == b.sha256 => {
                lock(&self.sure).insert(sha);
                true
            }
            Ok(_) => {
                crate::log("a file of a save is damaged");
                let _ = std::fs::remove_file(self.path(&b.sha256));
                false
            }
            Err(_) => false,
        }
    }

    /// How much of one that isn't here whole has come.
    pub fn have(&self, b: &Blob) -> u64 {
        std::fs::metadata(self.part(&b.sha256)).map(|m| m.len()).ok().filter(|n| *n <= b.size).unwrap_or(0)
    }

    /// Adds what comes next of it: how much there is now. `data`: it is a file of a game, not a list.
    pub fn add(&self, b: &Blob, at: u64, bytes: &[u8], file: bool) -> Result<u64, Wrong> {
        let part = self.part(&b.sha256);
        let disk = |e: std::io::Error| {
            crate::log(format_args!("a save isn't kept: {e}"));
            Wrong::Disk
        };
        let mut have = self.have(b);
        if at != have || bytes.len() as u64 > b.size - have || (bytes.is_empty() && b.size > have) {
            return Ok(have);
        }
        let mut f = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&part).map_err(disk)?;
        // longer than it can be
        if f.metadata().map_err(disk)?.len() != have {
            f.set_len(have).map_err(disk)?;
        }
        f.write_all(bytes).map_err(disk)?;
        have += bytes.len() as u64;
        if have == b.size {
            drop(f);
            let mut head = [0; 8];
            let n = File::open(&part).and_then(|mut f| f.read(&mut head)).map_err(disk)?;
            let right = crate::update::sha256(&part).map_err(disk)?.0 == b.sha256;
            if !right || (file && runs(&head[..n])) {
                let _ = std::fs::remove_file(&part);
                return Err(Wrong::Damaged);
            }
            std::fs::rename(&part, self.path(&b.sha256)).map_err(disk)?;
            lock(&self.sure).insert(b.sha256.clone());
        }
        Ok(have)
    }

    /// Hands a file that is here whole over to another folder on the same disk: whether it is there now.
    pub fn give(&self, to: &Blobs, b: &Blob) -> bool {
        if to.has(b) {
            return true;
        }
        if !self.has(b) || std::fs::rename(self.path(&b.sha256), to.path(&b.sha256)).is_err() {
            return false;
        }
        lock(&self.sure).remove(&b.sha256);
        lock(&to.sure).insert(b.sha256.clone());
        true
    }

    /// Keeps a list.
    pub fn put(&self, bytes: &[u8]) -> Result<Blob, String> {
        let b = blob_of(bytes);
        if !self.has(&b) {
            store::write(&self.path(&b.sha256), bytes)?;
            lock(&self.sure).insert(b.sha256.clone());
        }
        Ok(b)
    }

    /// Keeps a file as it is now, and what it is; None when it can be run.
    pub fn take(&self, from: &mut File) -> std::io::Result<Option<Blob>> {
        let new = self.dir.join(format!("{}.new", crate::hex(&crate::random::<8>())));
        let mut go = || {
            let mut f = std::fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&new)?;
            from.seek(SeekFrom::Start(0))?;
            // where the disk can do it, a copy that takes no room and that nobody writes into meanwhile
            if rustix::fs::ioctl_ficlone(&f, &*from).is_err() {
                std::io::copy(from, &mut f)?;
            }
            let mut head = [0; 8];
            let n = f.read_at(&mut head, 0)?;
            if runs(&head[..n]) {
                std::fs::remove_file(&new)?;
                return Ok(None);
            }
            let (sha256, size) = crate::update::sha256(&new)?;
            let b = Blob { sha256, size };
            if self.has(&b) {
                std::fs::remove_file(&new)?;
            } else {
                std::fs::rename(&new, self.path(&b.sha256))?;
                lock(&self.sure).insert(b.sha256.clone());
            }
            Ok(Some(b))
        };
        go().inspect_err(|_| {
            let _ = std::fs::remove_file(&new);
        })
    }

    pub fn read(&self, sha: &str, at: u64, most: usize) -> Vec<u8> {
        let go = || -> std::io::Result<Vec<u8>> {
            let mut f = File::open(self.path(sha))?;
            f.seek(SeekFrom::Start(at))?;
            let mut b = Vec::new();
            f.take(most as u64).read_to_end(&mut b)?;
            Ok(b)
        };
        if crate::files::is_sha(sha) { go().unwrap_or_default() } else { vec![] }
    }

    /// A list, whole; None when it isn't here.
    pub fn list(&self, b: &Blob) -> Option<Vec<u8>> {
        (b.size <= LARGEST_LIST && self.has(b)).then(|| self.read(&b.sha256, 0, b.size as usize)).filter(|x| x.len() as u64 == b.size)
    }

    /// The files of a save that is here, by its list.
    pub fn save(&self, b: &Blob) -> Option<Save> {
        Save::read(&self.list(b)?, MOST_EVER).ok()
    }

    /// Writes to the disk itself what a list that is about to count speaks of, so that a power cut can't take it.
    pub fn settle(&self, all: impl Iterator<Item = String>) -> std::io::Result<()> {
        for sha in all {
            File::open(self.path(&sha))?.sync_all()?;
        }
        File::open(&self.dir)?.sync_all()
    }

    /// Deletes all others, and what is left of any that didn't come whole.
    pub fn keep_only(&self, these: &HashSet<String>) {
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if !these.contains(&name) {
                lock(&self.sure).remove(&name);
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
}

/// The room that a folder's files take.
pub(crate) fn room(dir: &Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| match f.file_type() {
        Ok(t) if t.is_dir() => room(&f.path()),
        _ => f.metadata().map(|m| m.len()).unwrap_or(0),
    }).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        for good in ["a", "a/b.sav", "Saved Games/ü/1.dat", "a..b", "...", ".hidden/x", "soul.so1"] {
            assert!(is_path(good) && !runs_by_name(good), "{good}");
        }
        for bad in ["", "/", "/a", "a/", "a//b", ".", "..", "a/../b", "../a", "a\\..\\b", "C:\\x", "a\nb", "a\0b", &"a/".repeat(40), &"a".repeat(300)] {
            assert!(!is_path(bad), "{bad:?}");
        }
        for run in ["a.exe", "x/A.DLL", "a.exe.", "a.exe ", "libx.so.1", "libx.so", "go.sh", "Autorun.inf", "a.sav.Lnk"] {
            assert!(runs_by_name(run), "{run}");
        }
    }

    #[test]
    fn lists() {
        let file = |p: &str, size| SavedFile { path: p.into(), blob: Blob { sha256: "a".repeat(64), size }, time: 0 };
        let save = |files| Save { game: "g".into(), title: "G".into(), made_with: String::new(), files };
        assert!(save(vec![file("a", 5), file("b/c", 5)]).check(10).is_ok());
        assert!(save(vec![file("a", 5), file("b", 6)]).check(10).is_err());
        assert!(save(vec![file("a", u64::MAX), file("b", 2)]).check(u64::MAX).is_err());
        assert!(save(vec![file("a", 1), file("a", 1)]).check(10).is_err());
        assert!(save(vec![file("a/b", 1), file("a", 1)]).check(10).is_err());
        // all of these have the same checksum
        assert!(save(vec![file("a", 1), file("b", 2)]).check(10).is_err());
        assert!(save((0..=MOST_FILES).map(|n| file(&n.to_string(), 0)).collect()).check(10).is_err());
        assert!(Save { game: "a\nb".into(), ..save(vec![]) }.check(10).is_err());
    }
}
