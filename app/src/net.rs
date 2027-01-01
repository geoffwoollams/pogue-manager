//! Fetching files and lists from the internet, or from a folder or address in its place.
use pogue_arcade_protocol::update::free;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const LONGEST_LIST: u64 = 8 << 20;
/// What is left free on the disk.
const SPARE: u64 = 256 << 20;
/// For one list.
const LIST_TIME: Duration = Duration::from_secs(60);

pub enum Failed {
    /// There is no such file.
    Nothing,
    /// Why, without the address, as the owner may read it.
    Other(String),
}
impl Failed {
    pub fn text(self) -> String {
        match self {
            Failed::Nothing => t!("the file isn't there").into(),
            Failed::Other(e) => e,
        }
    }
}

/// What comes from an address, from byte `at` on if the server does that, and the size of the whole when it says so.
pub struct Coming {
    pub body: Box<dyn Read>,
    pub at: u64,
    pub size: Option<u64>,
}

pub struct Net {
    /// Instead of the internet: a folder, or an address, with "github.com/…" in it.
    instead: Option<String>,
    /// A program comes from here: never over a plain connection, but from this computer itself.
    program: bool,
    stop: AtomicBool,
}

/// Whether a plain address is of this computer itself: nobody else can answer there.
fn is_here(address: &str) -> bool {
    let host = address.strip_prefix("http://").unwrap_or(address).split('/').next().unwrap_or("");
    let name = host.rsplit_once(':').filter(|h| h.1.bytes().all(|b| b.is_ascii_digit())).map_or(host, |h| h.0);
    matches!(name, "localhost" | "127.0.0.1" | "[::1]")
}

impl Net {
    pub fn new(instead: Option<String>) -> Net {
        Net { instead: instead.map(|i| i.trim_end_matches('/').to_string()), program: false, stop: AtomicBool::new(false) }
    }
    /// For this app itself, which is started as it comes.
    pub fn for_program(instead: Option<String>) -> Net {
        Net { program: true, ..Net::new(instead) }
    }
    /// Whatever is under way ends soon.
    pub fn stop(&self, stop: bool) {
        self.stop.store(stop, Ordering::SeqCst);
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn get(&self, url: &str, at: u64) -> Result<Coming, Failed> {
        let other = |e: &dyn std::fmt::Display| {
            eprintln!("pogue-manager: {url}: {e}");
            Failed::Other(e.to_string())
        };
        // only a file whose checksum is known comes over a plain connection
        let path = url.strip_prefix("https://").or(url.strip_prefix("http://")).ok_or_else(|| other(&"not an https address"))?; // not translated: for the log and the reason
        let instead = self.instead.as_deref().map(|i| format!("{i}/{path}"));
        if self.program && self.instead.as_deref().is_some_and(|i| !i.starts_with('/') && !i.starts_with("https://") && !is_here(i)) {
            return Err(other(&"not an https address")); // not translated: for the log and the reason
        }
        if let Some(p) = instead.as_ref().filter(|p| p.starts_with('/')) {
            let mut f = std::fs::File::open(p).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { Failed::Nothing } else { other(&e) })?;
            let size = f.metadata().map_err(|e| other(&e))?.len();
            let at = if at < size { at } else { 0 };
            f.seek(SeekFrom::Start(at)).map_err(|e| other(&e))?;
            return Ok(Coming { body: Box::new(f), at, size: Some(size) });
        }
        let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout_read(Duration::from_secs(60))
            .user_agent("pogue-manager").https_only(instead.is_none() && url.starts_with("https://")).try_proxy_from_env(true).build();
        let mut q = agent.get(instead.as_deref().unwrap_or(url));
        if path.starts_with("api.github.com/") {
            q = q.set("Accept", "application/vnd.github+json");
        }
        if at > 0 {
            q = q.set("Range", &format!("bytes={at}-"));
        }
        match q.call() {
            Ok(r) => {
                let length = r.header("Content-Length").and_then(|l| l.parse::<u64>().ok());
                let from = r.header("Content-Range").and_then(|c| c.strip_prefix("bytes ")?.split('-').next()?.parse::<u64>().ok());
                if r.status() == 206 && from != Some(at) {
                    // another part than was asked for: all of it, then
                    return if at > 0 { self.get(url, 0) } else { Err(other(&"another part of the file came")) };
                }
                let at = if r.status() == 206 { at } else { 0 };
                Ok(Coming { at, size: length.map(|l| l.saturating_add(at)), body: Box::new(r.into_reader()) })
            }
            Err(ureq::Error::Status(404, _)) => Err(Failed::Nothing),
            // more was asked for than there is
            Err(ureq::Error::Status(416, _)) if at > 0 => self.get(url, 0),
            Err(ureq::Error::Status(n, _)) => Err(other(&format!("HTTP {n}"))),
            Err(ureq::Error::Transport(t)) => {
                eprintln!("pogue-manager: {t}");
                Err(Failed::Other(t.kind().to_string()))
            }
        }
    }

    pub fn read(&self, url: &str) -> Result<Vec<u8>, Failed> {
        let mut b = Vec::new();
        let mut body = self.get(url, 0)?.body;
        let (end, mut buf) = (Instant::now() + LIST_TIME, [0; 1 << 14]);
        let other = |e: &dyn std::fmt::Display| Failed::Other(e.to_string());
        loop {
            match body.read(&mut buf) {
                Ok(0) => return Ok(b),
                Ok(k) => b.extend(&buf[..k]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(other(&e)),
            }
            if b.len() as u64 > LONGEST_LIST {
                return Err(other(&"too long"));
            }
            if Instant::now() > end || self.stopped() {
                return Err(other(&"it took too long"));
            }
        }
    }

    /// Fetches a file of at most this size, from where `part` ends if some of it is there. `progress` hears how much has come, and
    /// of how much, 0 when that isn't known. What came isn't compared with anything yet.
    pub fn download(&self, url: &str, part: &Path, most: u64, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
        let was = part.exists();
        let out = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(part).map_err(|e| e.to_string())?;
        let r = self.download_into(url, out, part, most, progress);
        // nothing is left of one that never began
        if r.is_err() && !was && part.metadata().is_ok_and(|m| m.len() == 0) {
            let _ = std::fs::remove_file(part);
        }
        r
    }

    /// The same into a file that is open: `part` is where it lies.
    pub fn download_into(&self, url: &str, mut out: std::fs::File, part: &Path, most: u64, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
        let dir = part.parent().unwrap_or(part);
        let no = |e: &dyn std::fmt::Display| e.to_string();
        let had = out.metadata().map(|m| m.len()).unwrap_or(0);
        let mut c = self.get(url, had).map_err(Failed::text)?;
        let size = c.size.unwrap_or(0);
        if size > most {
            let _ = std::fs::remove_file(part);
            return Err(no(&"it is too large"));
        }
        if free(dir) < (size - c.at.min(size)).saturating_add(SPARE) {
            return Err(no(&"there isn't enough room on the disk"));
        }
        // what is too much isn't kept
        let too_much = |e: &'static str| {
            let _ = std::fs::remove_file(part);
            no(&e)
        };
        out.set_len(c.at).and_then(|_| out.seek(SeekFrom::End(0))).map_err(|e| no(&e))?;
        let (mut have, mut buf, mut told) = (c.at, vec![0; 1 << 16], None::<Instant>);
        let mut looked = have;
        loop {
            if self.stopped() {
                return Err(no(&"stopped"));
            }
            if told.is_none_or(|t| t.elapsed() > Duration::from_millis(200)) {
                told = Some(Instant::now());
                progress(have, size);
            }
            let k = match c.body.read(&mut buf) {
                Ok(0) => break,
                Ok(k) => k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(no(&e)),
            };
            have += k as u64;
            if have > most {
                return Err(too_much("it is too large"));
            }
            if have - looked > 8 << 20 {
                looked = have;
                if free(dir) < SPARE {
                    return Err(too_much("there isn't enough room on the disk"));
                }
            }
            out.write_all(&buf[..k]).map_err(|e| no(&e))?;
        }
        out.sync_all().map_err(|e| no(&e))?;
        if have < size {
            return Err(no(&"the connection ended before all of it came"));
        }
        Ok(())
    }
}
