//! How pogue-manager (the owner's app) and the Pogues in arcade mode (the stations) find, trust and talk to each other.
//!
//! A station starts [`station::Arcade`], which listens, keeps the time and tells the program what to do through the
//! [`station::Station`] trait. The owner's side is [`owner::Console`].
//!
//! On the wire: TCP, and a greeting that says which of two conversations follows.
//! - Pairing: SPAKE2 with the code shown at the station, whose key then opens a Noise XXpsk0 handshake. A wrong code
//!   can't get past its first message, and a right one gives each side the other's public key.
//! - Talking: Noise IK with those keys. A key the station doesn't know gets no answer at all.
//!
//! The station only ever answers: one answer to each request.
#![forbid(unsafe_code)]

pub mod accounts;
pub mod clock;
pub mod code;
pub mod contents;
mod cupboard;
pub mod customers;
mod carry;
mod discover;
pub mod events;
pub mod files;
mod keeper;
pub mod journal;
pub mod keys;
pub mod message;
mod near;
mod counter;
mod logins;
pub mod owner;
pub mod reports;
pub mod saves;
pub mod pull;
mod sender;
pub mod setup;
pub mod shaders;
pub mod station;
pub mod stats;
mod store;
pub mod update;
#[doc(hidden)]
pub mod wire;

/// The TCP port a station listens on.
pub const PORT: u16 = 47640;
/// What stations announce themselves as over mDNS, with their name, address and port.
pub const SERVICE: &str = "_pogue-arcade._tcp.local.";
/// What is said once encrypted. Raised when either side has to know that the other is newer.
pub const PROTOCOL: u32 = 1;
/// How updates are given to a station. One that says nothing of it, or another number, takes none from here.
pub const UPDATES: u32 = 1;
/// The same for games and settings.
pub const CONTENTS: u32 = 1;
/// The same for the files that games run on.
pub const FILES: u32 = 1;
/// The same for customers and their saves.
pub const SAVES: u32 = 1;
/// The same for accounts and codes that visitors log in with.
pub const ACCOUNTS: u32 = 1;
/// The same for what a station has and its desk fetches.
pub const GIVES: u32 = 1;
/// The same for shaders that stations share.
pub const SHADERS: u32 = 1;

/// Text from the other side made safe to show: no control or direction characters, at most `max` characters.
pub fn clean(s: &str, max: usize) -> String {
    let hidden = |c: &char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let t: String = s.chars().map(|c| if c == '\n' { ' ' } else { c }).filter(|c| !hidden(c)).take(max).collect();
    t.trim().to_string()
}

/// A computer's or station's name made safe to show.
pub fn clean_name(s: &str) -> String {
    clean(s, 48)
}

/// The digits of a code for pairing.
pub const CODE_DIGITS: usize = 8;

/// For the program's log. One that can't be written is no reason to stop: `eprintln!` would panic.
pub(crate) fn log(s: impl std::fmt::Display) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "arcade: {s}");
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the system's random numbers");
    b
}

pub(crate) fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(b))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A lock whose holder panicked is still used: a station goes on counting whatever happened in another thread.
pub(crate) fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
