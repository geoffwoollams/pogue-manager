//! This computer's own key pair (Curve25519), made once.
use std::path::Path;

pub type Public = [u8; 32];

#[derive(Clone)]
pub struct Keys {
    pub(crate) private: [u8; 32],
    pub public: Public,
}

impl Keys {
    pub fn make() -> Result<Keys, String> {
        let kp = snow::Builder::new(crate::wire::TALK.parse().map_err(|e| format!("{e:?}"))?).generate_keypair().map_err(|e| e.to_string())?;
        let size = |_| "a key of the wrong size".to_string();
        Ok(Keys { private: kp.private.try_into().map_err(size)?, public: kp.public.try_into().map_err(size)? })
    }

    /// The pair in `file`, made the first time. A file that is there but damaged is an error: a new pair in its place would
    /// undo every pairing without a word.
    pub fn load(file: &Path) -> Result<Keys, String> {
        if let Some(b) = crate::store::read(file)? {
            let (Some(a), Some(p), 64) = (b.first_chunk::<32>(), b.last_chunk::<32>(), b.len()) else {
                return Err(format!("{}: damaged", file.display()));
            };
            return Ok(Keys { private: *a, public: *p });
        }
        let k = Keys::make()?;
        crate::store::write(file, &[k.private, k.public].concat())?;
        Ok(k)
    }
}

pub(crate) fn from_hex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut k = [0u8; 32];
    for (i, b) in k.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(k)
}

/// Keys as files keep them: in hex.
pub(crate) mod as_hex {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(k: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::hex(k))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        super::from_hex(&String::deserialize(d)?).ok_or_else(|| serde::de::Error::custom("not a key"))
    }
}
