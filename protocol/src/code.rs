//! A code that opens something (the settings of a station, the owner's app): kept as an Argon2id hash, with a longer wait after
//! each wrong try, which starting the program or the computer again doesn't shorten.
use crate::clock::Clock;
use crate::store;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Wrong tries before there is a wait.
const FREE_TRIES: u32 = 3;
const FIRST_WAIT_MS: u64 = 5_000;
const LONGEST_WAIT_MS: u64 = 300_000;

#[derive(Serialize, Deserialize, Default, Clone)]
struct Kept {
    hash: String,
    wrong: u32,
    boot: String,
    at: u64,
}

#[derive(Debug, PartialEq)]
pub enum Wrong {
    /// It isn't the code.
    Code,
    /// Not looked at: too many wrong tries. The seconds to wait.
    Wait(u64),
    /// The file couldn't be read or written.
    File(String),
}

pub struct Code {
    file: PathBuf,
    clock: Arc<dyn Clock>,
    one: Mutex<()>,
}

impl Code {
    pub fn new(file: PathBuf, clock: Arc<dyn Clock>) -> Code {
        Code { file, clock, one: Mutex::new(()) }
    }

    /// Whether there is a code. A file that can't be read counts as one: damaging it opens nothing.
    pub fn is_set(&self) -> bool {
        !matches!(store::read(&self.file), Ok(None))
    }

    pub fn set(&self, code: &str) -> Result<(), String> {
        let _one = crate::lock(&self.one);
        let salt = SaltString::encode_b64(&crate::random::<16>()).map_err(|e| e.to_string())?;
        let hash = argon2::Argon2::default().hash_password(code.as_bytes(), &salt).map_err(|e| e.to_string())?.to_string();
        if let Some(d) = self.file.parent() {
            store::folder(d)?;
        }
        store::write_json(&self.file, &Kept { hash, ..Default::default() })
    }

    pub fn remove(&self) -> Result<(), String> {
        let _one = crate::lock(&self.one);
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", self.file.display())),
            _ => Ok(()),
        }
    }

    fn left(&self, k: &mut Kept) -> u64 {
        if k.wrong < FREE_TRIES {
            return 0;
        }
        let (now, boot) = (self.clock.now(), self.clock.boot());
        if k.boot != boot {
            // the clock began again, and so does the wait
            (k.boot, k.at) = (boot, now);
            let _ = store::write_json(&self.file, k);
        }
        let wait = (FIRST_WAIT_MS << (k.wrong - FREE_TRIES).min(10)).min(LONGEST_WAIT_MS);
        (k.at + wait).saturating_sub(now).div_ceil(1000)
    }

    /// The seconds until a code may be tried; 0 for now.
    pub fn wait(&self) -> u64 {
        let _one = crate::lock(&self.one);
        store::read_json::<Kept>(&self.file).ok().flatten().map(|mut k| self.left(&mut k)).unwrap_or(0)
    }

    /// Whether it is the code, for a caller that counts the tries itself. Takes a moment too.
    pub fn is(&self, code: &str) -> Result<bool, String> {
        let k = {
            let _one = crate::lock(&self.one);
            store::read_json::<Kept>(&self.file)?
        };
        let Some(k) = k else { return Ok(false) };
        let hash = PasswordHash::new(&k.hash).map_err(|e| e.to_string())?;
        Ok(argon2::Argon2::default().verify_password(code.as_bytes(), &hash).is_ok())
    }

    /// Takes a moment: hashing is slow on purpose.
    pub fn check(&self, code: &str) -> Result<(), Wrong> {
        let _one = crate::lock(&self.one);
        let mut k = store::read_json::<Kept>(&self.file).map_err(Wrong::File)?.ok_or(Wrong::Code)?;
        let left = self.left(&mut k);
        if left > 0 {
            return Err(Wrong::Wait(left));
        }
        // counted before it is looked at: ending the program meanwhile doesn't save a try
        let before = k.clone();
        k.wrong = k.wrong.saturating_add(1);
        (k.boot, k.at) = (self.clock.boot(), self.clock.now());
        store::write_json(&self.file, &k).map_err(Wrong::File)?;
        let hash = PasswordHash::new(&k.hash).map_err(|e| Wrong::File(e.to_string()))?;
        if argon2::Argon2::default().verify_password(code.as_bytes(), &hash).is_err() {
            return Err(Wrong::Code);
        }
        store::write_json(&self.file, &Kept { wrong: 0, ..before }).map_err(Wrong::File)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    #[test]
    fn slowed_down() {
        let dir = std::env::temp_dir().join(format!("pogue-arcade-code-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let clock = Arc::new(ManualClock::new(50_000));
        let c = Code::new(dir.join("code"), clock.clone());
        assert!(!c.is_set());
        assert_eq!(c.check(""), Err(Wrong::Code));
        c.set("4711").unwrap();
        assert!(c.is_set() && c.check("4711").is_ok());
        assert!(!std::fs::read_to_string(dir.join("code")).unwrap().contains("4711"));
        for _ in 0..3 {
            assert_eq!(c.check("1"), Err(Wrong::Code));
        }
        // not even the right one now
        assert_eq!(c.check("4711"), Err(Wrong::Wait(5)));
        assert_eq!((c.is("4711"), c.is("1")), (Ok(true), Ok(false)));
        clock.forward(4);
        // nor after starting the computer again, which begins the wait again
        clock.restart("two");
        assert_eq!(Code::new(dir.join("code"), clock.clone()).check("4711"), Err(Wrong::Wait(5)));
        clock.forward(5);
        assert_eq!(c.check("1"), Err(Wrong::Code));
        assert_eq!(c.wait(), 10);
        clock.forward(10);
        assert_eq!(c.check("4711"), Ok(()));
        assert_eq!(c.wait(), 0);
        std::fs::write(dir.join("code"), b"").unwrap();
        assert!(c.is_set() && c.check("4711").is_err());
        c.remove().unwrap();
        assert!(!c.is_set());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
