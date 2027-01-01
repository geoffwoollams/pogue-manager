//! What a computer's graphics driver, and the programs above it, made of a game's shaders: collected at some stations, kept at the desk,
//! and lent to the stations that they fit. A game that has none makes its own, so nothing here is ever worth waiting for, and whatever
//! isn't right is thrown away.
//!
//! All that belongs to one game and one kind of computer is one file, a [`Pack`]. What it fits is a checksum that the station makes of its
//! graphics cards, their drivers, the game and what the game runs on: the desk only compares it.
use crate::store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::File;
use std::io::{BufWriter, Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

mod desk;
mod station;
pub use desk::{Alike, Member};
pub(crate) use desk::{tame, Shelves};
pub use station::{Cards, Fitting, Kind, Shades, Shading};
pub(crate) use station::Lender;

const MAGIC: &[u8; 8] = b"SHADERS1";
/// The largest pack: a station reads all of one before its game starts.
pub const LARGEST_PACK: u64 = 256 << 20;
const MOST_FILES: usize = 100_000;
const MOST_LIST: u64 = 32 << 20;

/// What a pack fits, in small hexadecimal digits. Each part is told apart from the next.
pub fn fits(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_be_bytes());
        h.update(p);
    }
    crate::hex(&h.finalize())
}

fn hexes(s: &str, len: std::ops::RangeInclusive<usize>) -> bool {
    len.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn plain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b" ._-+()[],&'!#".contains(&b)
}

/// A place in a pack: what the drivers and the programs above them write, by the names they give it, and nothing else.
/// - `mesa/ab/…`: the cache of Mesa's drivers, one file for each shader.
/// - `nvidia/…/…/….bin` and `.toc`: that of NVIDIA's driver.
/// - `dxvk/….dxvk.lut` and `.bin`, `vkd3d/vkd3d-proton.….cache` and `.cache.write`: what draws Direct3D.
/// - `own/…`: what a console's program keeps, by its place in the folder of its data. The station knows which of those it takes.
pub fn is_place(p: &str) -> bool {
    let all: Vec<&str> = p.split('/').collect();
    match all[..] {
        ["mesa", two, rest] => hexes(two, 2..=2) && hexes(rest, 30..=80),
        ["nvidia", a, b, file] => hexes(a, 16..=64) && hexes(b, 8..=64) && file.split_once('.').is_some_and(|(n, e)| hexes(n, 8..=64) && matches!(e, "bin" | "toc")),
        ["dxvk", file] => file.split_once('.').is_some_and(|(n, e)| hexes(n, 16..=16) && matches!(e, "dxvk.lut" | "dxvk.bin")),
        ["vkd3d", file] => {
            let of = file.strip_prefix("vkd3d-proton.").and_then(|f| f.strip_suffix(".write").unwrap_or(f).strip_suffix("cache"));
            of.is_some_and(|n| n.is_empty() || n.len() <= 100 && n.ends_with('.') && n.bytes().all(plain))
        }
        ["own", ref rest @ ..] => {
            let right = |c: &&str| !c.is_empty() && !c.starts_with('.') && c.bytes().all(plain);
            (1..=12).contains(&rest.len()) && p.len() <= 300 && rest.iter().all(|c| right(&c))
        }
        _ => false,
    }
}

/// Whether a file begins as one in this place does.
fn begins_right(place: &str, head: &[u8]) -> bool {
    match place.split('/').next() {
        Some("nvidia") => head.starts_with(b"CDVN"),
        Some("dxvk") if place.ends_with(".lut") => head.starts_with(b"DXVK"),
        Some("vkd3d") => head.starts_with(b"VKS") || head.starts_with(b"VKL"),
        _ => !head.is_empty(),
    }
}

/// Files that are only good together: they have one name up to its first dot.
fn group(place: &str) -> &str {
    if place.starts_with("vkd3d/") {
        return place;
    }
    let name = place.rfind('/').map_or(0, |i| i + 1);
    place[name..].find('.').map_or(place, |i| &place[..name + i])
}

#[derive(Serialize, Deserialize)]
struct Head {
    fits: String,
    files: Vec<(String, u64)>,
}

/// A file with all that was made of one game's shaders for one kind of computer.
pub struct Pack {
    file: File,
    pub fits: String,
    /// The places, with where each begins in the file and how large it is.
    list: BTreeMap<String, (u64, u64)>,
}

fn wrong(why: &str) -> Error {
    Error::new(ErrorKind::InvalidData, why)
}

impl Pack {
    /// Opens one, and looks at how it is made. What is in it isn't compared with anything: that is `open_as`.
    pub fn open(path: &Path) -> Result<Pack> {
        let mut file = std::fs::OpenOptions::new().read(true).custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32).open(path)?;
        let m = file.metadata()?;
        if !m.is_file() || m.len() > LARGEST_PACK {
            return Err(wrong("not such a file"));
        }
        let mut head = [0; 12];
        file.read_exact(&mut head).map_err(|_| wrong("it is cut off"))?;
        let long = u32::from_be_bytes(head[8..].try_into().expect("four bytes")) as u64;
        if head[..8] != *MAGIC || long > MOST_LIST || 12 + long > m.len() {
            return Err(wrong("it doesn't begin as one"));
        }
        let mut b = vec![0; long as usize];
        file.read_exact(&mut b)?;
        let h: Head = serde_json::from_slice(&b).map_err(|_| wrong("its list can't be read"))?;
        if !crate::files::is_sha(&h.fits) || h.files.len() > MOST_FILES {
            return Err(wrong("its list isn't right"));
        }
        let (mut at, mut list) = (12 + long, BTreeMap::new());
        for (place, size) in h.files {
            if !is_place(&place) || size == 0 || size > m.len() || list.insert(place, (at, size)).is_some() {
                return Err(wrong("something in it has no business there"));
            }
            at += size;
        }
        if at != m.len() {
            return Err(wrong("it isn't as long as its list says"));
        }
        let me = Pack { file, fits: h.fits, list };
        for (place, (at, size)) in &me.list {
            let mut b = [0; 8];
            let b = &mut b[..8.min(*size as usize)];
            me.file.read_exact_at(b, *at)?;
            if !begins_right(place, b) {
                return Err(wrong("something in it isn't what it is called"));
            }
        }
        Ok(me)
    }

    /// The same for one with this checksum. The file that was read is the one that stays open, whatever becomes of its name.
    pub fn open_as(path: &Path, sha256: &str) -> Result<Pack> {
        let me = Pack::open(path)?;
        let (mut h, mut at, mut b) = (Sha256::new(), 0, vec![0; 1 << 17]);
        loop {
            match me.file.read_at(&mut b, at)? {
                0 => break,
                n => {
                    h.update(&b[..n]);
                    at += n as u64;
                }
            }
        }
        if crate::hex(&h.finalize()) == sha256 { Ok(me) } else { Err(wrong("it is damaged")) }
    }

    pub fn places(&self) -> impl Iterator<Item = &str> {
        self.list.keys().map(|k| k.as_str())
    }
    /// The bytes of all that is in it.
    pub fn size(&self) -> u64 {
        self.list.values().map(|x| x.1).sum()
    }

    /// Writes what is in it where `to` says; None: that one is left out. A file that is there already stays,
    /// unless it is smaller. How many were written. Each is whole or not there, also when this is cut short.
    pub fn unpack(&self, to: &dyn Fn(&str) -> Option<PathBuf>) -> Result<usize> {
        let mut n = 0;
        let mut groups: BTreeMap<&str, Vec<(PathBuf, u64, u64)>> = BTreeMap::new();
        for (place, (at, size)) in &self.list {
            if let Some(to) = to(place) {
                groups.entry(group(place)).or_default().push((to, *at, *size));
            }
        }
        for files in groups.into_values() {
            let there: Vec<u64> = files.iter().filter_map(|f| f.0.symlink_metadata().ok()).map(|m| if m.is_file() { m.len() } else { 0 }).collect();
            if !there.is_empty() && there.iter().sum::<u64>() >= files.iter().map(|f| f.2).sum() {
                continue;
            }
            let new: Vec<PathBuf> = files.iter().map(|f| f.0.with_file_name(format!(".new-{}", crate::hex(&crate::random::<8>())))).collect();
            let put = || -> Result<()> {
                for ((to, at, size), new) in files.iter().zip(&new) {
                    if let Some(d) = to.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    self.copy(*at, *size, &mut std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(new)?)?;
                }
                files.iter().zip(&new).try_for_each(|(f, new)| std::fs::rename(new, &f.0))
            };
            put().inspect_err(|_| new.iter().for_each(|f| { let _ = std::fs::remove_file(f); }))?;
            n += files.len();
        }
        Ok(n)
    }

    fn copy(&self, mut at: u64, mut left: u64, to: &mut dyn Write) -> Result<()> {
        let mut b = vec![0; left.min(1 << 17) as usize];
        while left > 0 {
            let n = left.min(b.len() as u64) as usize;
            self.file.read_exact_at(&mut b[..n], at)?;
            to.write_all(&b[..n])?;
            (at, left) = (at + n as u64, left - n as u64);
        }
        Ok(())
    }
}

/// Writes, and counts its checksum meanwhile.
struct Counting<W>(W, Sha256, u64);
impl<W: Write> Write for Counting<W> {
    fn write(&mut self, b: &[u8]) -> Result<usize> {
        let n = self.0.write(b)?;
        self.1.update(&b[..n]);
        self.2 += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> Result<()> {
        self.0.flush()
    }
}

#[derive(Clone, Copy)]
enum From<'a> {
    Pack(&'a Pack, u64),
    File(&'a Path),
}

type Groups<'a> = BTreeMap<&'a str, Vec<(&'a str, From<'a>, u64)>>;

/// Of what is in both the larger one. `since`: with which of them each was first there, the number of this one being `n`; `room`: it
/// adds no more bytes than this to what there is.
fn larger<'a>(all: &mut Groups<'a>, since: &mut BTreeMap<&'a str, usize>, new: Groups<'a>, n: usize, mut room: Option<u64>) {
    let much = |g: &[(&str, From, u64)]| g.iter().map(|f| f.2).sum::<u64>();
    for (g, files) in new {
        let old = all.get(g).map(|old| much(old));
        // each of Mesa's says itself what it was made of, and never changes
        if old.is_some_and(|old| g.starts_with("mesa/") || much(&files) <= old) {
            continue;
        }
        let more = much(&files) - old.unwrap_or(0);
        if let Some(r) = &mut room {
            if more > *r {
                continue;
            }
            *r -= more;
        }
        since.entry(g).or_insert(n);
        all.insert(g, files);
    }
}

/// A file that is one, and no link to one.
fn open_file(path: &Path) -> Result<File> {
    let f = std::fs::OpenOptions::new().read(true).custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32).open(path)?;
    if f.metadata()?.is_file() { Ok(f) } else { Err(wrong("not such a file")) }
}

/// A pack that was written, and what it has more than the first one it was made of.
#[derive(Debug, Clone, PartialEq)]
pub struct Written {
    pub sha256: String,
    pub size: u64,
    /// Bytes.
    pub more: u64,
}

/// Writes one of all that is in `packs` and in `files`, which are places and where they are. Of what is there twice the larger one is
/// taken: such files only ever grow. What is too much is left out, what came last first. None: there is nothing.
pub fn write(to: &Path, fits: &str, packs: &[&Pack], files: &[(String, PathBuf)]) -> Result<Option<Written>> {
    write_most(to, fits, packs, files, None)
}

/// The same, where the last of `packs` adds no more than `most` bytes to what the others have.
pub(crate) fn write_most(to: &Path, fits: &str, packs: &[&Pack], files: &[(String, PathBuf)], most: Option<u64>) -> Result<Option<Written>> {
    let mut all: Groups = BTreeMap::new();
    let mut since = BTreeMap::new();
    let mut first = 0;
    for (i, p) in packs.iter().enumerate() {
        let mut new: Groups = BTreeMap::new();
        p.list.iter().for_each(|(place, (at, size))| new.entry(group(place)).or_default().push((place.as_str(), From::Pack(p, *at), *size)));
        larger(&mut all, &mut since, new, i, most.filter(|_| i + 1 == packs.len()));
        if i == 0 {
            first = p.size();
        }
    }
    let mut new: Groups = BTreeMap::new();
    for (place, path) in files.iter().filter(|f| is_place(&f.0)) {
        let Ok(mut f) = open_file(path) else { continue };
        let Some(m) = f.metadata().ok().filter(|m| m.len() > 0) else { continue };
        let mut b = Vec::new();
        (&mut f).take(8).read_to_end(&mut b)?;
        if begins_right(place, &b) {
            new.entry(group(place)).or_default().push((place.as_str(), From::File(path), m.len()));
        }
    }
    larger(&mut all, &mut since, new, packs.len(), None);
    // what was there first stays when it is too much: nothing that comes later takes its place
    let mut all: Vec<_> = all.into_iter().map(|(g, files)| (since.get(g).copied().unwrap_or(0), g, files)).collect();
    all.sort_by_key(|x| (x.0, x.1));
    let (mut much, mut list) = (0, vec![]);
    for (place, from, size) in all.into_iter().map(|x| x.2).filter(|g| {
        let n: u64 = g.iter().map(|f| f.2 + f.0.len() as u64 + 32).sum();
        let takes = much + n < LARGEST_PACK - 1024;
        much += if takes { n } else { 0 };
        takes
    }).flatten().take(MOST_FILES) {
        list.push((place, from, size));
    }
    if list.is_empty() {
        return Ok(None);
    }
    list.sort_by_key(|x| x.0);
    let head = Head { fits: fits.into(), files: list.iter().map(|(p, _, s)| (p.to_string(), *s)).collect() };
    let head = serde_json::to_vec(&head)?;
    let _ = std::fs::remove_file(to);
    let written = || -> Result<Written> {
        let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(to)?;
        let mut w = Counting(BufWriter::with_capacity(1 << 17, f), Sha256::new(), 0);
        w.write_all(MAGIC)?;
        w.write_all(&(head.len() as u32).to_be_bytes())?;
        w.write_all(&head)?;
        for (_, from, size) in &list {
            match from {
                From::Pack(p, at) => p.copy(*at, *size, &mut w)?,
                // one that became shorter meanwhile: nothing of this is taken
                From::File(p) => if std::io::copy(&mut open_file(p)?.take(*size), &mut w)? != *size {
                    return Err(ErrorKind::UnexpectedEof.into());
                },
            }
        }
        w.flush()?;
        w.0.get_ref().sync_all()?;
        let much: u64 = list.iter().map(|x| x.2).sum();
        Ok(Written { sha256: crate::hex(&w.1.finalize()), size: w.2, more: much.saturating_sub(first) })
    };
    written().map(Some).inspect_err(|_| {
        let _ = std::fs::remove_file(to);
    })
}

/// Packs in a folder, each by what it fits and its checksum, so that both can be seen without opening it.
pub(crate) struct Folder(PathBuf);

impl Folder {
    pub fn open(dir: PathBuf) -> std::result::Result<Folder, String> {
        store::folder(&dir)?;
        Ok(Folder(dir))
    }
    pub fn new_file(&self) -> PathBuf {
        self.0.join(format!("new-{}", crate::hex(&crate::random::<8>())))
    }
    pub fn path(&self, fits: &str, sha256: &str) -> PathBuf {
        self.0.join(format!("{fits}.{sha256}"))
    }
    /// What there is, with its size.
    pub fn all(&self) -> BTreeMap<String, (String, u64)> {
        let one = |f: std::fs::DirEntry| {
            let (n, m) = (f.file_name(), f.metadata().ok().filter(|m| m.is_file())?);
            let (fits, sha) = n.to_str()?.split_once('.')?;
            (crate::files::is_sha(fits) && crate::files::is_sha(sha)).then(|| (fits.to_string(), (sha.to_string(), m.len())))
        };
        std::fs::read_dir(&self.0).into_iter().flatten().flatten().filter_map(one).collect()
    }
    pub fn get(&self, fits: &str) -> Option<(String, u64)> {
        let one = |f: std::fs::DirEntry| {
            let n = f.file_name();
            let sha = n.to_str()?.strip_prefix(fits)?.strip_prefix('.').filter(|s| crate::files::is_sha(s))?;
            Some((sha.to_string(), f.metadata().ok().filter(|m| m.is_file())?.len()))
        };
        std::fs::read_dir(&self.0).into_iter().flatten().flatten().filter_map(one).last().filter(|_| crate::files::is_sha(fits))
    }
    /// Takes a finished file in, in place of what there was.
    pub fn put(&self, new: &Path, fits: &str, sha256: &str) -> Result<()> {
        std::fs::rename(new, self.path(fits, sha256))?;
        self.remove(fits, Some(sha256));
        Ok(())
    }
    pub fn remove(&self, fits: &str, but: Option<&str>) {
        for f in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            if f.file_name().to_str().and_then(|n| n.split_once('.')).is_some_and(|(f, sha)| f == fits && Some(sha) != but) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
    /// Removes what isn't wanted, and what was left half done.
    pub fn only(&self, wanted: &dyn Fn(&str) -> bool) {
        for f in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let old = || f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 24 * 3600));
            let name = f.file_name().to_string_lossy().into_owned();
            let gone = match name.split_once('.') {
                Some((fits, _)) => crate::files::is_sha(fits) && !wanted(fits),
                None => (name.starts_with("new-") || name.starts_with("part-")) && old(),
            };
            if gone {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
}

/// A place for the parts of a file that comes, which goes on where it stopped.
pub(crate) fn append(part: &Path, at: u64, b: &[u8]) -> Result<()> {
    let mut f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(part)?;
    f.set_len(at)?;
    f.seek(SeekFrom::End(0))?;
    f.write_all(b)
}

/// The small things that are kept beside the packs.
struct Noted<T> {
    file: PathBuf,
    is: Mutex<T>,
    changes: std::sync::atomic::AtomicU64,
    /// The number of the change that is in the file.
    saved: Mutex<u64>,
}
impl<T: Serialize + serde::de::DeserializeOwned + Default + Clone + PartialEq> Noted<T> {
    fn open(file: PathBuf) -> Noted<T> {
        let is = store::read_large(&file).unwrap_or_else(|e| {
            crate::log(e);
            None
        });
        Noted { file, is: Mutex::new(is.unwrap_or_default()), changes: Default::default(), saved: Mutex::default() }
    }
    fn change<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut is = crate::lock(&self.is);
        let before = is.clone();
        let r = f(&mut is);
        if *is == before {
            return r;
        }
        let n = self.changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let new = serde_json::to_vec(&*is).map_err(|e| e.to_string());
        drop(is);
        // whoever only reads doesn't wait for the disk. Of two that write, the later one's is what stays in the file
        let mut saved = crate::lock(&self.saved);
        if *saved < n {
            match new.and_then(|b| store::write(&self.file, &b)) {
                Ok(()) => *saved = n,
                Err(e) => crate::log(e),
            }
        }
        r
    }
}

type Names = BTreeSet<String>;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pogue-shaders-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    pub fn files(d: &Path, all: &[(&str, &[u8])]) -> Vec<(String, PathBuf)> {
        all.iter().map(|(place, b)| {
            let f = d.join(crate::hex(&crate::random::<8>()));
            std::fs::write(&f, b).unwrap();
            (place.to_string(), f)
        }).collect()
    }
    pub fn mesa(n: u8) -> String {
        format!("mesa/{n:02x}/{}", "a".repeat(38))
    }

    #[test]
    fn places() {
        for p in [mesa(1).as_str(), "nvidia/0ce6f6b7af2931dc61b40b11eb345732/3822705cf2431a8c/3822705cf2431a8c.toc", "dxvk/5303e3cb4d885d4b.dxvk.lut", "vkd3d/vkd3d-proton.cache", "vkd3d/vkd3d-proton.A game.exe.cache.write", "own/core/Cache/GALE01.uidcache", "own/a b/ppu-1/raw/1.fp"] {
            assert!(is_place(p), "{p}");
        }
        for p in ["", "/etc/passwd", "own", "own/", "own/../x", "own/a//b", "own/.bashrc", "own/a/./b", "own/a\\b", "own/é", "mesa/zz/aa", "mesa/index", "dxvk/x.exe", "vkd3d/other", "vkd3d/vkd3d-proton.xcache", "vkd3d/vkd3d-proton.x.exe", "nvidia/a/b/c.bin", "else/x", "own/a\n"] {
            assert!(!is_place(p), "{p:?}");
        }
        assert_ne!(fits(&["ab", "c"]), fits(&["a", "bc"]));
    }

    #[test]
    fn packed_merged_and_unpacked() {
        let d = dir("pack");
        let f = fits(&["x"]);
        let lut = |n: &str| format!("dxvk/{n}.dxvk.lut");
        let bin = |n: &str| format!("dxvk/{n}.dxvk.bin");
        let n = "0123456789abcdef";
        let one = files(&d, &[(&mesa(1), b"first"), (&lut(n), b"DXVK1"), (&bin(n), b"old"), ("own/a.idx", b"index")]);
        let a = write(&d.join("a"), &f, &[], &one).unwrap().unwrap();
        // (one that is damaged where it can be seen, and one that has no business there, aren't taken)
        let two = files(&d, &[(&mesa(1), b"longer than the first"), (&mesa(2), b"second"), (&lut(n), b"DXVK12"), (&bin(n), b"newer"), ("vkd3d/vkd3d-proton.cache", b"junk"), ("own/../b", b"x"), ("own/a.idx", b"ind")]);
        let pa = Pack::open_as(&d.join("a"), &a.sha256).unwrap();
        let b = write(&d.join("b"), &f, &[&pa], &two).unwrap().unwrap();
        assert_eq!(b.more, 6 + 1 + 2);
        let pb = Pack::open_as(&d.join("b"), &b.sha256).unwrap();
        let to = d.join("out");
        std::fs::create_dir_all(to.join("own")).unwrap();
        std::fs::write(to.join("own/a.idx"), "a longer one").unwrap();
        assert_eq!(pb.unpack(&|p| Some(to.join(p))).unwrap(), 4);
        let read = |p: &str| std::fs::read_to_string(to.join(p)).unwrap();
        assert_eq!([read(&mesa(1)), read(&mesa(2)), read(&lut(n)), read(&bin(n)), read("own/a.idx")], ["first", "second", "DXVK12", "newer", "a longer one"]);
        assert!(!to.join("vkd3d").exists());
        // when one can't be written, neither is what belongs to it, and nothing half done stays
        let to = d.join("shut");
        std::fs::create_dir_all(to.join(bin(n))).unwrap();
        assert!(pb.unpack(&|p| p.starts_with("dxvk/").then(|| to.join(p))).is_err());
        assert_eq!(std::fs::read_dir(to.join("dxvk")).unwrap().count(), 1);
        // the same again is the same file
        assert_eq!(write(&d.join("c"), &f, &[&pb], &two).unwrap().unwrap(), Written { more: 0, ..b });
        assert_eq!(write(&d.join("c"), &f, &[], &[]).unwrap(), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// What the last one adds is no more than it may, and what was there first stays.
    #[test]
    fn no_more_than_its_share() {
        let d = dir("share");
        let f = fits(&["x"]);
        let lut = "dxvk/0123456789abcdef.dxvk.lut";
        let a = write(&d.join("a"), &f, &[], &files(&d, &[(&mesa(9), b"first"), (lut, b"DXVK1")])).unwrap().unwrap();
        let b = write(&d.join("b"), &f, &[], &files(&d, &[(&mesa(1), b"second"), (&mesa(2), b"a third that is too much"), (lut, b"DXVK123")])).unwrap().unwrap();
        let (pa, pb) = (Pack::open_as(&d.join("a"), &a.sha256).unwrap(), Pack::open_as(&d.join("b"), &b.sha256).unwrap());
        let w = write_most(&d.join("c"), &f, &[&pa, &pb], &[], Some(8)).unwrap().unwrap();
        assert_eq!(w.more, 6 + 2);
        let pc = Pack::open_as(&d.join("c"), &w.sha256).unwrap();
        assert_eq!(pc.places().collect::<Vec<_>>(), [lut, mesa(1).as_str(), mesa(9).as_str()]);
        assert_eq!(write_most(&d.join("c"), &f, &[&pa, &pb], &[], Some(0)).unwrap().unwrap().more, 0);
        // a link to a file is no file of a game's
        std::os::unix::fs::symlink(d.join("a"), d.join("link")).unwrap();
        assert_eq!(write(&d.join("c"), &f, &[], &[(mesa(3), d.join("link"))]).unwrap(), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn no_damage_gets_through() {
        let d = dir("damage");
        let f = fits(&["x"]);
        let a = write(&d.join("a"), &f, &[], &files(&d, &[(&mesa(1), b"first"), (&mesa(2), b"second")])).unwrap().unwrap();
        let good = std::fs::read(d.join("a")).unwrap();
        for i in 0..good.len() {
            let mut b = good.clone();
            b[i] ^= 1;
            std::fs::write(d.join("b"), &b).unwrap();
            assert!(Pack::open_as(&d.join("b"), &a.sha256).is_err(), "{i}");
            std::fs::write(d.join("b"), &good[..i]).unwrap();
            assert!(Pack::open(&d.join("b")).is_err(), "{i}");
        }
        std::os::unix::fs::symlink(d.join("a"), d.join("link")).unwrap();
        assert!(Pack::open(&d.join("link")).is_err());
        // lists that name what they may not, with the right lengths
        for list in [r#"[["own/../../x",5]]"#, r#"[["mesa/01/x",5]]"#, r#"[["own/a",5],["own/a",0]]"#, r#"[["own/a",18446744073709551615],["own/b",6]]"#, r#"[["dxvk/0123456789abcdef.dxvk.lut",5]]"#] {
            let h = format!(r#"{{"fits":"{f}","files":{list}}}"#);
            let mut b = MAGIC.to_vec();
            b.extend((h.len() as u32).to_be_bytes());
            b.extend(h.as_bytes());
            b.extend(b"12345");
            std::fs::write(d.join("b"), b).unwrap();
            assert!(Pack::open(&d.join("b")).is_err(), "{list}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
