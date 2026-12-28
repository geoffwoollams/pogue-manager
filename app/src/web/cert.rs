//! The certificate of the page for phones, and the small authority that signs it: good for this desk's names and for addresses of
//! local networks only, so that a phone that trusts it trusts it for nothing on the internet.
use rcgen::{BasicConstraints, CertificateParams, CidrSubnet, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints, SanType};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use time::{Duration, OffsetDateTime};

/// The networks that aren't the internet, with the length of what is the same in all of their addresses.
const LOCAL: [(&str, u8); 8] = [("10.0.0.0", 8), ("172.16.0.0", 12), ("192.168.0.0", 16), ("169.254.0.0", 16), ("100.64.0.0", 10), ("127.0.0.0", 8), ("fc00::", 7), ("fe80::", 10)];

pub fn is_local(a: IpAddr) -> bool {
    LOCAL.iter().any(|(net, n)| match (a, net.parse()) {
        (IpAddr::V4(a), Ok(IpAddr::V4(b))) => (a.to_bits() ^ b.to_bits()) >> (32 - n) == 0,
        (IpAddr::V6(a), Ok(IpAddr::V6(b))) => (a.to_bits() ^ b.to_bits()) >> (128 - n) == 0,
        _ => false,
    })
}

/// How long the authority is good, in days.
const DAYS: i64 = 3650;

#[derive(Serialize, Deserialize)]
struct Kept {
    /// The names of this computer when it was made.
    names: Vec<String>,
    made: i64,
    key: String,
    cert: Vec<u8>,
}

pub struct Authority {
    kept: Kept,
    now: Mutex<Option<Arc<CertifiedKey>>>,
}

impl std::fmt::Debug for Authority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Authority")
    }
}

fn params(names: &[String], made: i64) -> Result<CertificateParams, rcgen::Error> {
    let from = OffsetDateTime::from_unix_timestamp(made).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let mut p = CertificateParams::new(vec![])?;
    p.distinguished_name.push(DnType::CommonName, format!("{} {}", crate::NAME, names.first().map_or("", String::as_str)));
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    (p.not_before, p.not_after) = (from - Duration::days(1), from + Duration::days(DAYS));
    let mut only: Vec<GeneralSubtree> = names.iter().map(|n| GeneralSubtree::DnsName(n.clone())).collect();
    only.extend(LOCAL.iter().filter_map(|(a, n)| Some(GeneralSubtree::IpAddress(CidrSubnet::from_addr_prefix(a.parse().ok()?, *n)))));
    p.name_constraints = Some(NameConstraints { permitted_subtrees: only, excluded_subtrees: vec![] });
    Ok(p)
}

impl Authority {
    /// The one that was made here, or a new one.
    pub fn open(dir: &Path, host: &str) -> Result<Authority, String> {
        Authority::open_at(dir, host, crate::log::now())
    }
    pub(super) fn open_at(dir: &Path, host: &str, made: i64) -> Result<Authority, String> {
        let file = dir.join("authority.json");
        if let Some(kept) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Kept>(&b).ok()).filter(|k| (-1..DAYS - 100).contains(&((made - k.made) / 86400))) {
            // one that was made while the clock was wrong is of no use later
            return Ok(Authority { kept, now: Mutex::default() });
        }
        let host: String = host.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(60).collect();
        let names = if host.is_empty() { vec!["pogue-manager.local".into()] } else { vec![format!("{host}.local"), host] };
        let make = || -> Result<Kept, rcgen::Error> {
            let key = KeyPair::generate()?;
            let cert = params(&names, made)?.self_signed(&key)?;
            Ok(Kept { made, key: key.serialize_pem(), cert: cert.der().to_vec(), names: names.clone() })
        };
        let kept = make().map_err(|e| e.to_string())?;
        super::write(&file, &serde_json::to_vec(&kept).map_err(|e| e.to_string())?)?;
        Ok(Authority { kept, now: Mutex::default() })
    }

    pub fn names(&self) -> &[String] {
        &self.kept.names
    }
    pub fn der(&self) -> &[u8] {
        &self.kept.cert
    }
    /// The same as text, for programs that are to trust it.
    pub fn pem(&self) -> String {
        const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
        for line in self.kept.cert.chunks(48) {
            for c in line.chunks(3) {
                let n = c.iter().fold(0, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - c.len()));
                out.extend((0..4).map(|i| if i > c.len() { '=' } else { LETTERS[(n >> (18 - 6 * i) & 63) as usize] as char }));
            }
            out.push('\n');
        }
        out + "-----END CERTIFICATE-----\n"
    }
    /// As phones show it, to be compared.
    pub fn fingerprint(&self) -> String {
        Sha256::digest(&self.kept.cert).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
    }

    /// A new certificate for these addresses.
    pub fn sign(&self, addrs: &[IpAddr]) -> Result<(), String> {
        let make = || -> Result<(Vec<CertificateDer<'static>>, Vec<u8>), rcgen::Error> {
            let issuer = Issuer::new(params(&self.kept.names, self.kept.made)?, KeyPair::from_pem(&self.kept.key)?);
            let mut p = CertificateParams::new(self.kept.names.clone())?;
            // with any other in it, it would be good for none
            p.subject_alt_names.extend(addrs.iter().filter(|a| is_local(**a)).map(|a| SanType::IpAddress(*a)));
            p.distinguished_name.push(DnType::CommonName, crate::NAME);
            p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            p.use_authority_key_identifier_extension = true;
            let now = OffsetDateTime::from_unix_timestamp(crate::log::now()).unwrap_or(OffsetDateTime::UNIX_EPOCH);
            (p.not_before, p.not_after) = (now - Duration::days(1), now + Duration::days(90));
            let key = KeyPair::generate()?;
            let cert = p.signed_by(&key, &issuer)?;
            Ok((vec![cert.der().clone(), CertificateDer::from(self.kept.cert.clone())], key.serialize_der()))
        };
        let (chain, key) = make().map_err(|e| e.to_string())?;
        let key = rustls::crypto::ring::sign::any_ecdsa_type(&PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key))).map_err(|e| e.to_string())?;
        *crate::lock(&self.now) = Some(Arc::new(CertifiedKey::new(chain, key)));
        Ok(())
    }
}

impl ResolvesServerCert for Authority {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        crate::lock(&self.now).clone()
    }
}
