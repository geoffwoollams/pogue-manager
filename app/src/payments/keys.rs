//! The keys that requests are signed with, and the certificate that this side shows.
use crate::web::{Authority, Web};
use pogue_arcade_protocol::hex;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// A new key: what signs, and what recognises its signatures.
pub fn new() -> Result<(String, String), String> {
    let secret = pogue_arcade_protocol::random::<32>();
    let pair = Ed25519KeyPair::from_seed_unchecked(&secret).map_err(|e| e.to_string())?;
    Ok((hex(&secret), hex(pair.public_key().as_ref())))
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    (s.len() % 2 == 0 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| (0..s.len()).step_by(2).filter_map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect())
}

pub fn is_signed(key: &str, text: &[u8], signature: &str) -> bool {
    let (Some(key), Some(s)) = (unhex(key), unhex(signature)) else { return false };
    UnparsedPublicKey::new(&ED25519, key).verify(text, &s).is_ok()
}

/// What is shown to whoever connects.
pub enum Certificate {
    /// The one of this desk, as phones get it.
    Desk(Arc<Authority>),
    Own { files: [PathBuf; 2], now: Mutex<(Arc<CertifiedKey>, [Option<SystemTime>; 2])> },
}
impl std::fmt::Debug for Certificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Certificate")
    }
}

fn written(files: &[PathBuf; 2]) -> [Option<SystemTime>; 2] {
    [0, 1].map(|n| files[n].metadata().and_then(|m| m.modified()).ok())
}
fn read(files: &[PathBuf; 2]) -> Result<Arc<CertifiedKey>, String> {
    let of = |n: usize, e: &dyn std::fmt::Display| format!("{}: {e}", files[n].display());
    let chain = CertificateDer::pem_file_iter(&files[0]).and_then(|c| c.collect::<Result<Vec<_>, _>>()).map_err(|e| of(0, &e))?;
    if chain.is_empty() {
        return Err(of(0, &"there is no certificate in it"));
    }
    let key = PrivateKeyDer::from_pem_file(&files[1]).map_err(|e| of(1, &e))?;
    let key = CertifiedKey::new(chain, rustls::crypto::ring::sign::any_supported_type(&key).map_err(|e| of(1, &e))?);
    key.keys_match().map_err(|e| of(1, &e))?;
    Ok(Arc::new(key))
}

impl Certificate {
    pub fn own(certificate: &Path, key: &Path) -> Result<Certificate, String> {
        let files = [certificate.to_path_buf(), key.to_path_buf()];
        let at = written(&files);
        Ok(Certificate::Own { now: Mutex::new((read(&files)?, at)), files })
    }
    /// Takes over what is new; the one there is stays until the other is whole.
    pub fn again(&self, web: &Web) -> Result<(), String> {
        match self {
            Certificate::Desk(_) => web.certificate().map(drop),
            Certificate::Own { files, now } => {
                let at = written(files);
                if crate::lock(now).1 != at {
                    let new = read(files)?;
                    *crate::lock(now) = (new, at);
                }
                Ok(())
            }
        }
    }
}
impl ResolvesServerCert for Certificate {
    fn resolve(&self, h: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        match self {
            Certificate::Desk(a) => a.resolve(h),
            Certificate::Own { now, .. } => Some(crate::lock(now).0.clone()),
        }
    }
}
