//! New stations that add themselves: a file from the desk, given to each new computer, says which desk it is to belong to.
//!
//! The file holds the desk's public key and a secret. The key is what the station goes by: whoever has the file can't pose as
//! the desk. The secret only shows the desk that a computer was given the file.
use crate::keys::{as_hex, Public};
use crate::{station, store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

const LARGEST: u64 = 4096;

/// What the file says.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Given {
    pogue_arcade_setup: u32,
    #[serde(with = "as_hex")]
    pub desk: Public,
    pub name: String,
    #[serde(with = "as_hex")]
    pub secret: [u8; 32],
}

/// The desk a new station waits for.
#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub desk: String,
    /// [`check`] of the desk's key, to compare with what the desk shows.
    pub check: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NoSetup {
    /// It can't be read, or isn't a setup file.
    NotAFile,
    /// It is from another desk than the one that was named.
    OtherDesk,
    /// The station belongs to a desk already; `same`: to this one.
    HasOwner { same: bool },
    /// Why, in English.
    Disk(String),
}

fn hash(of: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    of.iter().for_each(|b| h.update(b));
    h.finalize().into()
}

/// A desk's key as people compare it: 16 letters and digits, "7K2M-9QXB-…", without those that look alike.
pub fn check(desk: &Public) -> String {
    let h = hash(&[b"pogue-arcade desk", desk]);
    let n = h[..10].iter().fold(0u128, |n, b| n << 8 | *b as u128);
    let digits: Vec<char> = (0..16).rev().map(|i| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ"[(n >> (5 * i) & 31) as usize] as char).collect();
    digits.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

/// As typed: small letters, no lines, and letters that look like digits are all right.
fn same_check(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.to_uppercase().chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| match c {
        'O' => '0',
        'I' | 'L' => '1',
        c => c,
    }).collect::<String>();
    plain(a) == plain(b)
}

/// What a waiting station announces: the desk that made the file knows it, and nobody else learns anything.
pub(crate) fn tag(secret: &[u8; 32]) -> String {
    crate::hex(&hash(&[b"pogue-arcade setup", secret])[..8])
}
pub(crate) fn psk(secret: &[u8; 32], desk: &Public) -> [u8; 32] {
    hash(&[b"pogue-arcade setup key", secret, desk])
}

impl Given {
    pub fn new(desk: Public, name: &str, secret: [u8; 32]) -> Given {
        Given { pogue_arcade_setup: 1, desk, name: crate::clean_name(name), secret }
    }
    pub fn shown(&self) -> Setup {
        Setup { desk: self.name.clone(), check: check(&self.desk) }
    }
    pub fn json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("plain fields")
    }
    fn parse(b: &[u8]) -> Option<Given> {
        let g: Given = serde_json::from_slice(b).ok()?;
        (g.pogue_arcade_setup == 1).then(|| Given { name: crate::clean_name(&g.name), ..g })
    }
}

pub(crate) const FILE: &str = "setup.json";

/// The one this station has, if it can be understood.
pub(crate) fn kept(dir: &Path) -> Option<Given> {
    store::read(&dir.join(FILE)).ok().flatten().and_then(|b| Given::parse(&b))
}

/// Takes a setup file for the station whose folder ([`crate::station::Options::dir`]) this is: from its next start on it waits
/// for that desk. No program may be using the folder, unless the station has that desk or that file already. `desk`: the desk's [`check`], when only that one will do.
pub fn take(dir: &Path, file: &Path, desk: Option<&str>) -> Result<Setup, NoSetup> {
    use std::io::Read;
    let mut b = Vec::new();
    let read = std::fs::metadata(file).ok().filter(|m| m.is_file()).and_then(|_| std::fs::File::open(file).ok()).map(|f| f.take(LARGEST + 1).read_to_end(&mut b));
    let given = match read {
        Some(Ok(n)) if n as u64 <= LARGEST => Given::parse(&b).ok_or(NoSetup::NotAFile)?,
        _ => return Err(NoSetup::NotAFile),
    };
    if desk.is_some_and(|d| !same_check(d, &check(&given.desk))) {
        return Err(NoSetup::OtherDesk);
    }
    let has_owner = || -> Result<(), NoSetup> {
        let owners = store::read_json::<Vec<station::Owner>>(&dir.join("owners.json")).map_err(NoSetup::Disk)?.unwrap_or_default();
        if owners.is_empty() { Ok(()) } else { Err(NoSetup::HasOwner { same: owners.iter().any(|o| o.key == given.desk) }) }
    };
    // where nothing changes, a program may be using it
    has_owner()?;
    if kept(dir).is_some_and(|k| k.json() == given.json()) {
        return Ok(given.shown());
    }
    store::folder(dir).map_err(NoSetup::Disk)?;
    let _alone = station::alone(dir, station::PATIENCE).map_err(NoSetup::Disk)?;
    has_owner()?;
    store::write(&dir.join(FILE), &given.json()).map_err(NoSetup::Disk)?;
    Ok(given.shown())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_as_people_type_it() {
        let c = check(&[7; 32]);
        assert_eq!((c.len(), c.matches('-').count()), (19, 3));
        assert_ne!(c, check(&[8; 32]));
        assert!(same_check(&c, &c.to_lowercase().replace('-', " ")) && same_check("0O1l", "00-1I") && !same_check(&c, "") && !same_check(&c, &c[1..]));
    }
}
