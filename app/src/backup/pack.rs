//! A backup's file: a ZIP with `about.json`, the list of what is in it, and the files. With a password the list and the files are
//! encrypted, each by itself.
//!
//! What never changes under its name, saves above all, is named by its checksum. The automatic backups of a folder have those files
//! in common, beside them in `kept`, so that what stays the same is stored once.
use flate2::{read::DeflateDecoder, write::DeflateEncoder, Compression};
use pogue_arcade_protocol::hex;
use ring::{aead, hmac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Another number when older versions of this app can't read it any more.
const FORMAT: u32 = 1;
const ABOUT: &str = "about.json";
const LIST: &str = "list";
/// The names of the files in `kept` that it needs, a line each. Clearing away needs them without the password.
const NEEDS: &str = "needs";
/// Where the files are that several backups have in common.
pub const KEPT: &str = "kept";
const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
const MOST_LIST: u64 = 512 << 20;
/// Of one that is read whole.
const MOST_READ: u64 = 256 << 20;
/// Left free on the disk that is written to.
const SPARE: u64 = 512 << 20;

// ------------------------------------------------------------------------------------------------------------- the password

/// What a password comes to. It is kept instead of it.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Key {
    key: String,
    pub salt: String,
}
impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key")
    }
}
impl Key {
    /// Takes a moment, on purpose.
    pub fn of(password: &str, salt: &str) -> Result<Key, String> {
        let raw = crate::payments::keys::unhex(salt).filter(|s| s.len() == 16).ok_or("no salt")?;
        let mut key = [0; 32];
        let p = argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| e.to_string())?;
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, p).hash_password_into(password.as_bytes(), &raw, &mut key).map_err(|e| e.to_string())?;
        Ok(Key { key: hex(&key), salt: salt.into() })
    }
    pub fn new(password: &str) -> Result<Key, String> {
        Key::of(password, &hex(&pogue_arcade_protocol::random::<16>()))
    }
    fn mac(&self, what: &[u8], of: &[u8]) -> [u8; 32] {
        let k = hmac::Key::new(hmac::HMAC_SHA256, self.key.as_bytes());
        let tag = hmac::sign(&k, &[what, of].concat());
        tag.as_ref().try_into().expect("32 bytes")
    }
    fn for_file(&self, salt: &[u8; 32]) -> aead::LessSafeKey {
        aead::LessSafeKey::new(aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &self.mac(b"file", salt)).expect("a key of 32 bytes"))
    }
}

/// What a file is called in `kept`: with a password, nothing that says what it is.
pub fn stored(key: Option<&Key>, sha256: &str) -> String {
    key.map_or_else(|| sha256.into(), |k| hex(&k.mac(b"name", sha256.as_bytes())))
}

fn nonce(n: u64, last: bool) -> aead::Nonce {
    let mut b = [0; 12];
    b[..8].copy_from_slice(&n.to_le_bytes());
    b[11] = u8::from(last);
    aead::Nonce::assume_unique_for_key(b)
}

/// Encrypts in pieces, each with its number, and the last one marked: none can be left out, changed or cut off unnoticed.
struct Seal<W: Write> {
    to: W,
    key: aead::LessSafeKey,
    n: u64,
    piece: Vec<u8>,
}
impl<W: Write> Seal<W> {
    fn new(mut to: W, key: &Key) -> io::Result<Seal<W>> {
        // a key of its own for each file, so that the numbers can begin anew
        let salt = pogue_arcade_protocol::random::<32>();
        to.write_all(&salt)?;
        Ok(Seal { to, key: key.for_file(&salt), n: 0, piece: Vec::with_capacity(CHUNK + TAG) })
    }
    fn piece(&mut self, last: bool) -> io::Result<()> {
        self.key.seal_in_place_append_tag(nonce(self.n, last), aead::Aad::empty(), &mut self.piece).map_err(|_| io::Error::other("it can't be encrypted"))?; // not translated: a reason
        self.to.write_all(&self.piece)?;
        self.piece.clear();
        self.n += 1;
        Ok(())
    }
    fn finish(mut self) -> io::Result<W> {
        self.piece(true)?;
        Ok(self.to)
    }
}
impl<W: Write> Write for Seal<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        // a full one waits for more, as the last is another
        if self.piece.len() == CHUNK {
            self.piece(false)?;
        }
        let n = b.len().min(CHUNK - self.piece.len());
        self.piece.extend_from_slice(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Unseal<R: Read> {
    from: R,
    key: aead::LessSafeKey,
    n: u64,
    /// What was read, and not opened yet: it takes one byte more to know that a piece isn't the last.
    ahead: Vec<u8>,
    piece: Vec<u8>,
    at: usize,
    done: bool,
}
impl<R: Read> Unseal<R> {
    fn new(mut from: R, key: &Key) -> io::Result<Unseal<R>> {
        let mut salt = [0; 32];
        from.read_exact(&mut salt)?;
        Ok(Unseal { from, key: key.for_file(&salt), n: 0, ahead: vec![], piece: vec![], at: 0, done: false })
    }
}
impl<R: Read> Read for Unseal<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        while self.at == self.piece.len() {
            if self.done {
                return Ok(0);
            }
            let more = (CHUNK + TAG + 1 - self.ahead.len()) as u64;
            (&mut self.from).take(more).read_to_end(&mut self.ahead)?;
            let last = self.ahead.len() <= CHUNK + TAG;
            let rest = if last { vec![] } else { self.ahead.split_off(CHUNK + TAG) };
            self.piece = std::mem::replace(&mut self.ahead, rest);
            let n = self.key.open_in_place(nonce(self.n, last), aead::Aad::empty(), &mut self.piece).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?.len();
            self.piece.truncate(n);
            (self.at, self.n, self.done) = (0, self.n + 1, last);
        }
        let n = b.len().min(self.piece.len() - self.at);
        b[..n].copy_from_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

// ----------------------------------------------------------------------------------------------------------------- copying

/// How far something is, in bytes, and whether it is to stop.
#[derive(Default)]
pub struct Far {
    pub have: AtomicU64,
    pub all: AtomicU64,
    pub stop: AtomicBool,
}

/// The message of an error that means: somebody stopped it. Isn't shown.
pub const STOPPED: &str = "stopped";

fn copy(from: &mut dyn Read, to: &mut dyn Write, far: &Far, room: Option<&Path>) -> io::Result<(String, u64)> {
    let (mut sum, mut size, mut buf) = (Sha256::new(), 0u64, vec![0; 128 * 1024]);
    loop {
        if far.stop.load(Ordering::SeqCst) {
            return Err(io::Error::other(STOPPED));
        }
        if let Some(d) = room.filter(|_| size % (16 << 20) == 0) {
            has_room(d)?;
        }
        // whole buffers, so that the room is looked at every so often
        let mut n = 0;
        while n < buf.len() {
            match from.read(&mut buf[n..]) {
                Ok(0) => break,
                Ok(x) => n += x,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        if n == 0 {
            return Ok((hex(&sum.finalize()), size));
        }
        sum.update(&buf[..n]);
        to.write_all(&buf[..n])?;
        size += n as u64;
        far.have.fetch_add(n as u64, Ordering::Relaxed);
    }
}

/// The disk isn't filled to its end: it may be the one that the saves are on.
fn has_room(dir: &Path) -> io::Result<()> {
    if pogue_arcade_protocol::update::free(dir) < SPARE { Err(io::ErrorKind::StorageFull.into()) } else { Ok(()) }
}

/// A new file that only its owner can read.
pub fn create(p: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(p)
}

fn packed(from: &mut dyn Read, to: &mut dyn Write, key: Option<&Key>, far: &Far, room: &Path) -> io::Result<(String, u64)> {
    match key {
        Some(k) => {
            let mut z = DeflateEncoder::new(Seal::new(to, k)?, Compression::fast());
            let r = copy(from, &mut z, far, Some(room))?;
            z.finish()?.finish()?;
            Ok(r)
        }
        None => {
            let mut z = DeflateEncoder::new(to, Compression::fast());
            let r = copy(from, &mut z, far, Some(room))?;
            z.finish()?;
            Ok(r)
        }
    }
}

/// Puts a file into `kept`, unless it isn't what its name says: whether it is there.
pub fn keep(from: &Path, sha256: &str, dir: &Path, key: Option<&Key>, far: &Far) -> io::Result<bool> {
    let to = dir.join(stored(key, sha256));
    let part = to.with_extension("part");
    let go = || {
        let mut f = BufWriter::new(create(&part)?);
        let (sum, _) = packed(&mut File::open(from)?, &mut f, key, far, dir)?;
        f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        if sum != sha256 {
            std::fs::remove_file(&part)?;
            return Ok(false);
        }
        std::fs::rename(&part, &to)?;
        Ok(true)
    };
    go().inspect_err(|_| drop(std::fs::remove_file(&part)))
}

/// Whether a file in `kept` is still what it was: every byte of it is read.
pub fn is_sound(file: &Path, key: Option<&Key>) -> bool {
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else { return false };
    let Ok(f) = File::open(file) else { return false };
    let far = Far::default();
    unpack(BufReader::new(f), key, &mut io::sink(), &far, u64::MAX).is_ok_and(|(sum, _)| stored(key, &sum) == name)
}

fn unpack(from: impl Read, key: Option<&Key>, to: &mut dyn Write, far: &Far, most: u64) -> io::Result<(String, u64)> {
    match key {
        Some(k) => copy(&mut DeflateDecoder::new(Unseal::new(from, k)?).take(most), to, far, None),
        None => copy(&mut DeflateDecoder::new(from).take(most), to, far, None),
    }
}

// ------------------------------------------------------------------------------------------------------------------ the list

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct About {
    pogue_manager_backup: u32,
    /// In seconds since 1970.
    pub made: i64,
    /// The version of this app.
    pub app: String,
    /// What the password's key is made with; None: there is no password.
    pub salt: Option<String>,
    /// Some of its files are in `kept`.
    pub apart: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    /// Below the app's folder, with "/" between its parts.
    pub path: String,
    pub size: u64,
    pub sha256: String,
    /// What it is called in the ZIP; None: it is in `kept`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

/// A station as it was: its settings are on it, and only a copy of them is here.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Station {
    /// In hex.
    pub key: String,
    pub name: String,
    /// None: it couldn't be reached.
    pub settings: Option<Vec<(String, pogue_arcade_protocol::message::Value)>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct List {
    pub files: Vec<Entry>,
    /// The owner's own files for consoles' games are among them.
    pub own: bool,
    pub stations: Vec<Station>,
}

// -------------------------------------------------------------------------------------------------------------------- making

/// A backup that is being written. Its file has another name until it is finished.
pub struct Making<'a> {
    /// None once it is finished.
    zip: Option<zip::ZipWriter<BufWriter<File>>>,
    to: PathBuf,
    part: PathBuf,
    key: Option<&'a Key>,
    /// In `kept`, if it has one, and what is there already as it was.
    kept: Option<(PathBuf, &'a std::collections::HashSet<String>)>,
    list: List,
    /// So many were begun, also those that were left out after all.
    begun: usize,
    needs: Vec<String>,
    /// What this one put into `kept`, or found there.
    stored: std::collections::HashSet<String>,
    /// What is in the ZIP by its checksum.
    there: std::collections::HashMap<String, String>,
    far: &'a Far,
    done: bool,
}
impl Drop for Making<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.part);
        }
    }
}
impl<'a> Making<'a> {
    pub fn new(to: &Path, key: Option<&'a Key>, apart: Option<&'a std::collections::HashSet<String>>, made: i64, list: List, far: &'a Far) -> io::Result<Making<'a>> {
        let part = PathBuf::from(format!("{}.part", to.display()));
        let zip = zip::ZipWriter::new(BufWriter::new(create(&part)?));
        let kept = apart.map(|there| (to.with_file_name(KEPT), there));
        let mut m = Making { zip: Some(zip), to: to.into(), part, key, kept, list, begun: 0, needs: vec![], stored: Default::default(), there: Default::default(), far, done: false };
        let about = About { pogue_manager_backup: FORMAT, made, app: env!("CARGO_PKG_VERSION").into(), salt: key.map(|k| k.salt.clone()), apart: apart.is_some() };
        m.plainly(ABOUT, &serde_json::to_vec_pretty(&about)?)?;
        Ok(m)
    }
    fn zip(&mut self) -> io::Result<&mut zip::ZipWriter<BufWriter<File>>> {
        self.zip.as_mut().ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }
    fn begin(&mut self, name: &str, sealed: bool) -> io::Result<()> {
        // what is encrypted was made smaller before
        let how = if sealed { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
        self.zip()?.start_file(name, zip::write::SimpleFileOptions::default().large_file(true).unix_permissions(0o600).compression_method(how)).map_err(io::Error::other)
    }
    fn plainly(&mut self, name: &str, b: &[u8]) -> io::Result<()> {
        self.begin(name, false)?;
        self.zip()?.write_all(b)
    }
    fn put(&mut self, name: &str, from: &mut dyn Read) -> io::Result<(String, u64)> {
        self.begin(name, self.key.is_some())?;
        let dir = self.to.parent().unwrap_or(Path::new("/")).to_path_buf();
        let (key, far) = (self.key, self.far);
        match key {
            Some(k) => packed(from, self.zip()?, Some(k), far, &dir),
            None => copy(from, self.zip()?, far, Some(&dir)),
        }
    }

    pub fn add(&mut self, path: &str, from: &mut dyn Read) -> io::Result<()> {
        // without a password it can be looked into with any program
        let name = if self.key.is_some() { format!("files/{}", self.begun) } else { format!("files/{path}") };
        self.begun += 1;
        let (sha256, size) = self.put(&name, from)?;
        self.there.entry(sha256.clone()).or_insert(name.clone());
        self.list.files.push(Entry { path: path.into(), size, sha256, name: Some(name) });
        Ok(())
    }
    /// One that is called by its checksum: false when it isn't what that says, and is left out.
    pub fn add_by_sum(&mut self, path: &str, sha256: &str, from: &Path, size: u64) -> io::Result<bool> {
        let entry = |name| Entry { path: path.into(), size, sha256: sha256.into(), name };
        if let Some((d, there)) = &self.kept {
            let name = stored(self.key, sha256);
            if there.contains(&name) || self.stored.contains(&name) {
                self.far.have.fetch_add(size, Ordering::Relaxed);
            } else if !keep(from, sha256, d, self.key, self.far)? {
                return Ok(false);
            }
            self.stored.insert(name.clone());
            self.needs.push(name);
            self.list.files.push(entry(None));
            return Ok(true);
        }
        if let Some(name) = self.there.get(sha256).cloned() {
            self.list.files.push(entry(Some(name)));
            return Ok(true);
        }
        let n = self.list.files.len();
        self.add(path, &mut File::open(from)?)?;
        let right = self.list.files[n].sha256 == sha256;
        if !right {
            self.list.files.pop();
        }
        Ok(right)
    }

    /// Finishes it, and reads all of it again before it gets its name: how large it is, with what it has in `kept`.
    pub fn finish(mut self) -> Result<u64, Bad> {
        let list = serde_json::to_vec(&self.list).map_err(io::Error::other)?;
        self.put(LIST, &mut &list[..])?;
        if let Some((d, _)) = &self.kept {
            File::open(d)?.sync_all()?;
            self.needs.sort_unstable();
            self.needs.dedup();
            let text = self.needs.join("\n");
            self.plainly(NEEDS, text.as_bytes())?;
        }
        let zip = self.zip.take().ok_or(io::Error::from(io::ErrorKind::BrokenPipe))?;
        zip.finish().map_err(io::Error::other)?.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        let mut all = std::fs::metadata(&self.part)?.len();
        let mut p = Pack::with(&self.part, self.key.cloned(), self.kept.as_ref().map(|k| k.0.clone()))?;
        let before = self.far.have.load(Ordering::Relaxed);
        for e in p.list.files.clone().iter().filter(|e| e.name.is_some()) {
            p.copy(e, &mut io::sink(), self.far)?;
        }
        self.far.have.store(before, Ordering::Relaxed);
        for n in &self.needs {
            all += std::fs::metadata(self.kept.as_ref().expect("it has one").0.join(n))?.len();
        }
        std::fs::rename(&self.part, &self.to)?;
        self.done = true;
        let _ = self.to.parent().and_then(|d| File::open(d).ok()).map(|d| d.sync_all());
        Ok(all)
    }
}

// ------------------------------------------------------------------------------------------------------------------- reading

#[derive(Debug)]
pub enum Bad {
    /// It is no backup of this app.
    NotOne,
    /// Made by a newer version of it.
    Newer,
    Password,
    /// Something in it isn't what it was.
    Damaged(String),
    /// What it needs of `kept` isn't beside it.
    Parts,
    Disk(io::Error),
}
impl From<io::Error> for Bad {
    fn from(e: io::Error) -> Bad {
        Bad::Disk(e)
    }
}
impl Bad {
    pub fn text(&self) -> String {
        match self {
            Bad::NotOne => t!("This isn't a backup of Pogue Manager.").into(),
            Bad::Newer => t!("This backup was made by a newer version of this app. Update the app first.").into(),
            Bad::Password => t!("That isn't the password of this backup.").into(),
            Bad::Damaged(what) => t!("This backup is damaged: {what}", what),
            Bad::Parts => t!("Parts of this backup are missing. An automatic backup needs the folder “kept” that was beside it.").into(),
            Bad::Disk(e) if e.kind() == io::ErrorKind::StorageFull => t!("There isn't enough room on the disk.").into(),
            Bad::Disk(e) => e.to_string(),
        }
    }
    pub fn is_stopped(&self) -> bool {
        matches!(self, Bad::Disk(e) if e.to_string() == STOPPED)
    }
}

/// A backup that is open.
pub struct Pack {
    zip: zip::ZipArchive<BufReader<File>>,
    pub about: About,
    key: Option<Key>,
    kept: Option<PathBuf>,
    pub list: List,
}

fn unzip(file: &Path) -> Result<zip::ZipArchive<BufReader<File>>, Bad> {
    zip::ZipArchive::new(BufReader::new(File::open(file)?)).map_err(|e| match e {
        zip::result::ZipError::Io(e) if e.raw_os_error().is_some() => Bad::Disk(e),
        _ => Bad::NotOne,
    })
}
/// What a backup says of itself.
pub fn about(file: &Path) -> Result<About, Bad> {
    read_about(&mut unzip(file)?)
}
/// Which files in `kept` it needs.
pub fn needs(file: &Path) -> Result<Vec<String>, Bad> {
    let mut zip = unzip(file)?;
    if !read_about(&mut zip)?.apart {
        return Ok(vec![]);
    }
    let f = zip.by_name(NEEDS).map_err(|_| Bad::Damaged(NEEDS.into()))?;
    let mut out = vec![];
    for l in io::BufRead::lines(BufReader::new(f.take(MOST_LIST))) {
        let l = l.map_err(|_| Bad::Damaged(NEEDS.into()))?;
        if !is_sum(&l) {
            // (it needs none, and that is one empty line)
            if l.is_empty() && out.is_empty() { continue }
            return Err(Bad::Damaged(NEEDS.into()));
        }
        out.push(l);
    }
    Ok(out)
}
fn read_about(zip: &mut zip::ZipArchive<BufReader<File>>) -> Result<About, Bad> {
    let mut b = Vec::new();
    zip.by_name(ABOUT).map_err(|_| Bad::NotOne)?.take(1 << 16).read_to_end(&mut b).map_err(|_| Bad::NotOne)?;
    let version = serde_json::from_slice::<serde_json::Value>(&b).ok().and_then(|v| v["pogue_manager_backup"].as_u64()).ok_or(Bad::NotOne)?;
    if version > u64::from(FORMAT) {
        return Err(Bad::Newer);
    }
    serde_json::from_slice(&b).map_err(|_| Bad::NotOne)
}

impl Pack {
    /// `key`: of the password, if it has one; None for one that has one is [`Bad::Password`].
    pub fn open(file: &Path, key: Option<Key>) -> Result<Pack, Bad> {
        Pack::with(file, key, Some(file.with_file_name(KEPT)))
    }
    fn with(file: &Path, key: Option<Key>, kept: Option<PathBuf>) -> Result<Pack, Bad> {
        let mut zip = unzip(file)?;
        let about = read_about(&mut zip)?;
        let key = match &about.salt {
            Some(s) => Some(key.filter(|k| k.salt == *s).ok_or(Bad::Password)?),
            None => None,
        };
        let mut b = Vec::new();
        {
            let f = zip.by_name(LIST).map_err(|_| Bad::Damaged(LIST.into()))?;
            match &key {
                // the first thing that is opened with it
                Some(_) => drop(unpack(f, key.as_ref(), &mut b, &Far::default(), MOST_LIST).map_err(|_| Bad::Password)?),
                None => drop(f.take(MOST_LIST).read_to_end(&mut b).map_err(|_| Bad::Damaged(LIST.into()))?),
            }
        }
        let list: List = serde_json::from_slice(&b).map_err(|_| Bad::Damaged(LIST.into()))?;
        // it says where files go
        if list.files.iter().any(|e| !super::is_ours(&e.path, true) || !is_sum(&e.sha256)) {
            return Err(Bad::NotOne);
        }
        let p = Pack { zip, kept: kept.filter(|_| about.apart), about, key, list };
        if let Some(d) = &p.kept {
            // (one that is missing alone doesn't take the others with it)
            if !d.is_dir() && p.list.files.iter().any(|e| e.name.is_none()) {
                return Err(Bad::Parts);
            }
        }
        Ok(p)
    }

    /// Writes one of its files there. What isn't what it was when the backup was made is an error, at the end.
    pub fn copy(&mut self, e: &Entry, to: &mut dyn Write, far: &Far) -> Result<(), Bad> {
        let most = e.size.saturating_add(1);
        let (key, damaged) = (self.key.as_ref(), || Bad::Damaged(e.path.clone()));
        let r = match (&e.name, &self.kept) {
            (Some(n), _) => {
                let f = self.zip.by_name(n).map_err(|_| damaged())?;
                match key {
                    Some(_) => unpack(f, key, to, far, most),
                    None => copy(&mut f.take(most), to, far, None),
                }
            }
            (None, Some(d)) => match File::open(d.join(stored(key, &e.sha256))) {
                Ok(f) => unpack(BufReader::new(f), key, to, far, most),
                // that one is missing; or the whole drive is, which is another matter
                Err(x) if x.kind() == io::ErrorKind::NotFound && d.is_dir() => return Err(Bad::Parts),
                Err(x) => return Err(Bad::Disk(x)),
            },
            (None, None) => return Err(damaged()),
        };
        match r {
            Ok((sum, size)) if sum == e.sha256 && size == e.size => Ok(()),
            Err(x) if x.to_string() == STOPPED || x.kind() == io::ErrorKind::StorageFull || x.raw_os_error().is_some() => Err(Bad::Disk(x)),
            _ => Err(damaged()),
        }
    }

    /// A small one, whole; None when it isn't in it.
    pub fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>, Bad> {
        let Some(e) = self.list.files.iter().find(|e| e.path == path).cloned() else { return Ok(None) };
        if e.size > MOST_READ {
            return Err(Bad::Damaged(e.path));
        }
        let mut b = Vec::new();
        self.copy(&e, &mut b, &Far::default())?;
        Ok(Some(b))
    }

    /// Writes those of its files below `root` that `which` gives a place there. One file of a save that is damaged doesn't keep all
    /// the others back: how many were left out.
    pub fn take_out(&mut self, root: &Path, far: &Far, which: impl Fn(&str) -> Option<String>) -> Result<usize, Bad> {
        let mut left_out = 0;
        let some: Vec<(Entry, String)> = self.list.files.iter().filter_map(|e| Some((e.clone(), which(&e.path)?))).collect();
        let bytes: u64 = some.iter().fold(0, |n, e| n.saturating_add(e.0.size));
        far.all.store(bytes, Ordering::Relaxed);
        far.have.store(0, Ordering::Relaxed);
        if pogue_arcade_protocol::update::free(root) < bytes.saturating_add(SPARE) {
            return Err(Bad::Disk(io::ErrorKind::StorageFull.into()));
        }
        for (e, place) in some {
            let to = root.join(place);
            if let Some(d) = to.parent() {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d)?;
            }
            let mut f = create(&to)?;
            match self.copy(&e, &mut f, far) {
                Err(Bad::Damaged(_) | Bad::Parts) if e.name.is_none() => {
                    eprintln!("pogue-manager: {} is damaged in the backup", e.path);
                    std::fs::remove_file(&to)?;
                    left_out += 1;
                }
                r => {
                    r?;
                    f.sync_all()?;
                }
            }
        }
        Ok(left_out)
    }
}

/// A checksum, as the files that never change are called.
pub fn is_sum(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key {
        Key { key: "k".into(), salt: "00".repeat(16) }
    }

    #[test]
    fn nothing_sealed_is_changed_or_cut_off() {
        let k = key();
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK] {
            let text: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let mut s = Seal::new(Vec::new(), &k).unwrap();
            s.write_all(&text).unwrap();
            let b = s.finish().unwrap();
            let open = |b: &[u8], k: &Key| {
                let mut out = Vec::new();
                Unseal::new(b, k).and_then(|mut u| u.read_to_end(&mut out)).map(|_| out)
            };
            assert_eq!(open(&b, &k).unwrap(), text);
            assert!(open(&b, &Key { key: "l".into(), ..k.clone() }).is_err());
            assert!(open(&b[..b.len() - 1], &k).is_err() && open(&b[..32], &k).is_err());
            if size > CHUNK {
                // whole pieces are missing, or stand in another order
                let one = CHUNK + TAG;
                assert!(open(&b[..32 + one], &k).is_err());
                assert!(open(&[&b[..32], &b[32 + one..]].concat(), &k).is_err());
            }
            let mut c = b.clone();
            *c.last_mut().unwrap() ^= 1;
            assert!(open(&c, &k).is_err());
        }
    }
}
