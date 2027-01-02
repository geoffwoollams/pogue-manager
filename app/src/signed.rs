//! The signed list: what Pogue, this app and everything that games run on should be, by SHA-256. It is the one Pogue goes by,
//! signed with the same keys, and it counts for the signature on it alone, never for where it came from.
//!
//! It is a text: a first line that says what it is, a line for each signature, an empty line, and a JSON body. A signature is
//! Ed25519 over CONTEXT and the body's bytes. The body has a number that only grows, the files with their names and versions,
//! and the lists of downloads whole.
//!
//! It is published in two places. The second is asked when the first can't be reached, answers with an error, or sends what
//! isn't a signed list, and everything it sends is checked as what the first sends is. Where neither gives one, the one kept
//! here counts for the files; a look for something newer then says that it couldn't look.
use crate::net::{Failed, Net};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// The public halves of the keys that sign it: the one in use, and the next one, so that a key can be replaced.
const PUBLIC_KEYS: [&str; 2] = ["1f70c508d0e87ffb744df37ac8182f16de3388d2a42ab447326e86aeeb5f70cd", "83b247bf334045e64d8156fb48e6a9b3a5422c9d952c3d7d0b44224804f5a69b"];

const HEAD: &str = "pogue-signed-list 1";
const CONTEXT: &[u8] = b"pogue signed list 1\n";
const FORMAT: u32 = 1;
const FIRST: &str = "https://raw.githubusercontent.com/geoffwoollams/pogue-data/main/";
/// The second place, with the list and the files that go with it.
const SECOND: &str = "https://raw.githubusercontent.com/geoffwoollams/pogue/main/backup/";
const LIST: &str = "signed.txt";
/// What the second place has of the first's files.
const COPIED: [&str; 6] = [KNOWN, "downloads.txt", "downloads_runners.txt", "downloads_patches.txt", "downloads_waydroid.txt", "patches/xbox360.tar.gz"];

/// Where else a file of the first place is, if the second has it.
pub(crate) fn second_of(url: &str) -> Option<String> {
    url.strip_prefix(FIRST).filter(|f| COPIED.contains(f)).map(|f| format!("{SECOND}{f}"))
}
/// What the list of the known games is called in it.
pub(crate) const KNOWN: &str = "knownapps.json";

#[derive(Deserialize, Default)]
#[serde(default)]
struct File {
    name: String,
    sha256: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct List {
    format: u32,
    number: u64,
    files: Vec<File>,
    lists: BTreeMap<String, String>,
    /// Why neither place gave a list, where this is only the one that was kept.
    #[serde(skip)]
    pub unasked: Option<String>,
}

impl List {
    /// Whether a released file of this name has this checksum.
    pub fn names(&self, name: &str, sha256: &str) -> bool {
        !sha256.is_empty() && self.files.iter().any(|f| f.name == name && f.sha256 == sha256)
    }
    /// A list of downloads, by its file's name. One that isn't in it is as good as not out.
    pub fn list(&self, file: &str) -> Result<&str, Failed> {
        self.lists.get(file).map(|l| l.as_str()).ok_or_else(|| {
            eprintln!("pogue-manager: the signed list has no {file}");
            Failed::Nothing
        })
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (s.len() % 2 == 0 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| (0..s.len()).step_by(2).filter_map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect())
}

/// For testing (debug builds): a key that everybody has.
#[cfg(debug_assertions)]
fn test_key() -> ring::signature::Ed25519KeyPair {
    ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).expect("a key")
}

fn keys() -> Vec<Vec<u8>> {
    #[allow(unused_mut)]
    let mut all: Vec<Vec<u8>> = PUBLIC_KEYS.into_iter().filter_map(unhex).collect();
    #[cfg(debug_assertions)]
    all.push(ring::signature::KeyPair::public_key(&test_key()).as_ref().to_vec());
    all
}

/// The list in this text, if one of the keys signed it.
fn read(text: &[u8]) -> Result<List, String> {
    let bad = |why: &str| format!("the signed list {why}"); // not translated: for the log and the reason
    let split = text.windows(2).take(8 << 10).position(|w| w == b"\n\n").ok_or_else(|| bad("has no head"))?; // not translated: for the log and the reason
    let (head, body) = (std::str::from_utf8(&text[..split]).map_err(|_| bad("can't be read"))?, &text[split + 2..]); // not translated: for the log and the reason
    let mut lines = head.lines();
    if lines.next() != Some(HEAD) {
        return Err(bad("is of another kind")); // not translated: for the log and the reason
    }
    let (signed, keys) = ([CONTEXT, body].concat(), keys());
    let mut signatures = lines.filter_map(|l| l.strip_prefix("signature ")).filter_map(unhex).take(8);
    if !signatures.any(|s| keys.iter().any(|k| ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, k).verify(&signed, &s).is_ok())) {
        return Err(bad("isn't signed by a key this app knows")); // not translated: for the log and the reason
    }
    // (nothing of it is looked at before that)
    let l: List = serde_json::from_slice(body).map_err(|e| bad(&format!("can't be read: {e}")))?;
    if l.format != FORMAT || l.number == 0 {
        return Err(bad("is of a kind this app doesn't know")); // not translated: for the log and the reason
    }
    Ok(l)
}

impl Net {
    /// The signed list as it is out now. Nothing older than the one kept in `dir` is taken: that one counts then. It counts
    /// as well when neither place gives one, and says so in `unasked`; without one that is an error.
    pub fn signed(&self, dir: &Path) -> Result<List, Failed> {
        let kept = dir.join(LIST);
        let old = || std::fs::read(&kept).ok().and_then(|b| read(&b).ok());
        let mut why = None;
        for place in [FIRST, SECOND] {
            let url = format!("{place}{LIST}");
            let came = self.read(&url).map_err(|e| match e {
                Failed::Nothing => "there is no signed list".to_string(), // not translated: for the log and the reason
                Failed::Other(e) => e,
            });
            match came.and_then(|text| Ok((read(&text)?, text))) {
                Ok((new, text)) => {
                    match old() {
                        Some(old) if old.number > new.number => return Ok(old),
                        Some(old) if old.number == new.number => {}
                        _ => {
                            if let Err(e) = crate::write_whole(&kept, &text) {
                                eprintln!("pogue-manager: {}: {e}", kept.display());
                            }
                        }
                    }
                    return Ok(new);
                }
                Err(e) => {
                    eprintln!("pogue-manager: {url}: {e}");
                    why.get_or_insert(e);
                }
            }
            if self.stopped() {
                break;
            }
        }
        let why = why.unwrap_or_default();
        match old() {
            Some(mut old) => {
                old.unasked = Some(why);
                Ok(old)
            }
            None => Err(Failed::Other(why)),
        }
    }
}

/// For testing (debug builds): writes the signed list of a folder that stands for the internet, from what lies in it. The
/// lists are the files of each project's main branch, and the files those that a latest release has a ".sha256" for.
#[cfg(debug_assertions)]
pub fn sign_folder(net: &Path) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NUMBER: AtomicU64 = AtomicU64::new(1);
    let (mut lists, mut files) = (BTreeMap::new(), Vec::new());
    let projects = |under: &str| std::fs::read_dir(net.join(under)).into_iter().flatten().flatten().map(|d| (d.file_name().to_string_lossy().to_string(), d.path()));
    for (_, project) in projects("raw.githubusercontent.com/geoffwoollams") {
        for f in std::fs::read_dir(project.join("main")).into_iter().flatten().flatten().filter(|f| f.file_name() != "signed.txt") {
            if let Ok(text) = std::fs::read_to_string(f.path()) {
                lists.insert(f.file_name().to_string_lossy().to_string(), text);
            }
        }
    }
    for (name, project) in projects("api.github.com/repos/geoffwoollams") {
        let Some(release) = std::fs::read(project.join("releases/latest")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { continue };
        for a in release["assets"].as_array().into_iter().flatten() {
            let at = a["browser_download_url"].as_str().filter(|_| a["name"].as_str().is_some_and(|n| n.ends_with(".sha256"))).and_then(|u| u.strip_prefix("https://"));
            if let Some(sum) = at.and_then(|p| std::fs::read_to_string(net.join(p)).ok()).and_then(|s| Some(s.split_whitespace().next()?.to_lowercase())) {
                files.push(serde_json::json!({ "name": name, "sha256": sum }));
            }
        }
    }
    let body = serde_json::json!({ "format": FORMAT, "number": NUMBER.fetch_add(1, Ordering::SeqCst), "files": files, "lists": lists }).to_string();
    let signature = crate::updates::hex(test_key().sign(&[CONTEXT, body.as_bytes()].concat()).as_ref());
    let to = net.join("raw.githubusercontent.com/geoffwoollams/pogue-data/main");
    std::fs::create_dir_all(&to).expect("the folder");
    crate::write_whole(&to.join("signed.txt"), format!("{HEAD}\nsignature {signature}\n\n{body}").as_bytes()).expect("the signed list");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_signed_and_nothing_older() {
        let d = std::env::temp_dir().join(format!("pogue-manager-signed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (net, kept) = (d.join("net"), d.join("kept"));
        let at = net.join("raw.githubusercontent.com/geoffwoollams/pogue-data/main");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        let n = Net::new(Some(net.display().to_string()));
        assert!(n.signed(&kept).is_err(), "none is out");
        std::fs::write(at.join("downloads.txt"), "one").unwrap();
        sign_folder(&net);
        let first = std::fs::read(at.join("signed.txt")).unwrap();
        assert_eq!(n.signed(&kept).ok().unwrap().list("downloads.txt").ok(), Some("one"));
        assert!(n.signed(&kept).ok().unwrap().list("other.txt").is_err());
        std::fs::write(at.join("downloads.txt"), "two").unwrap();
        sign_folder(&net);
        assert_eq!(n.signed(&kept).ok().unwrap().list("downloads.txt").ok(), Some("two"));
        // an older one, though signed, and one that was changed
        std::fs::write(at.join("signed.txt"), &first).unwrap();
        assert_eq!(n.signed(&kept).ok().unwrap().list("downloads.txt").ok(), Some("two"));
        std::fs::write(at.join("signed.txt"), String::from_utf8(first).unwrap().replace("one", "six")).unwrap();
        // (neither place gives one now: the kept one counts, and says so)
        let l = n.signed(&kept).ok().unwrap();
        assert!(l.unasked.is_some() && l.list("downloads.txt").ok() == Some("two"));
        // a key of somebody else
        let other = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
        let body = r#"{"format":1,"number":99,"files":[],"lists":{}}"#;
        let signature = crate::updates::hex(other.sign(&[CONTEXT, body.as_bytes()].concat()).as_ref());
        std::fs::write(at.join("signed.txt"), format!("{HEAD}\nsignature {signature}\n\n{body}")).unwrap();
        assert!(n.signed(&kept).ok().unwrap().unasked.is_some());
        std::fs::remove_file(kept.join("signed.txt")).unwrap();
        assert!(n.signed(&kept).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_second_place_is_asked_when_the_first_gives_nothing() {
        let d = std::env::temp_dir().join(format!("pogue-manager-second-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (net, kept) = (d.join("net"), d.join("kept"));
        let first = net.join("raw.githubusercontent.com/geoffwoollams/pogue-data/main");
        let second = net.join("raw.githubusercontent.com/geoffwoollams/pogue/main/backup");
        for f in [&first, &second, &kept] {
            std::fs::create_dir_all(f).unwrap();
        }
        let n = Net::new(Some(net.display().to_string()));
        let list = |said: &str| {
            std::fs::write(first.join("downloads.txt"), said).unwrap();
            sign_folder(&net);
            std::fs::read(first.join("signed.txt")).unwrap()
        };
        let (older, newer, newest) = (list("older"), list("newer"), list("newest"));
        let put = |at: &Path, text: Option<&[u8]>| match text {
            Some(t) => std::fs::write(at.join("signed.txt"), t).unwrap(),
            None => drop(std::fs::remove_file(at.join("signed.txt"))),
        };
        let got = || n.signed(&kept).ok().map(|l| (l.list("downloads.txt").ok().unwrap().to_string(), l.unasked.is_none()));
        let is = |said: &str, asked: bool| Some((said.to_string(), asked));
        // none anywhere, and none kept
        put(&first, None);
        assert_eq!(got(), None);
        // gone from the first, then rubbish and one that isn't signed there
        put(&second, Some(&older));
        assert_eq!(got(), is("older", true));
        for bad in [&b"<html>"[..], b"pogue-signed-list 1\n\n{}"] {
            put(&first, Some(bad));
            assert_eq!(got(), is("older", true));
        }
        // the first answers, and is the one that counts
        put(&first, Some(&newer));
        put(&second, Some(&newest));
        assert_eq!(got(), is("newer", true));
        // the second has an older one than the one here
        put(&first, None);
        put(&second, Some(&older));
        assert_eq!(got(), is("newer", true));
        // neither, with one kept
        put(&second, None);
        assert_eq!(got(), is("newer", false));
        // no network at all
        let off = Net::new(Some("http://127.0.0.1:1".into()));
        assert!(off.signed(&kept).ok().unwrap().unasked.is_some());
        std::fs::remove_file(kept.join("signed.txt")).unwrap();
        assert!(off.signed(&kept).is_err());
        assert_eq!(second_of(&format!("{FIRST}knownapps.json")), Some(format!("{SECOND}knownapps.json")));
        assert_eq!(second_of(&format!("{FIRST}art/x.png")), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
