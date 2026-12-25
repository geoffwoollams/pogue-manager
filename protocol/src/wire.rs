//! The encrypted connection. Every read has an end by which all of it must have come, so that a peer that sends a byte now
//! and then holds nothing open.
use crate::keys::{Keys, Public};
use serde::{de::DeserializeOwned, Serialize};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::io::{Error, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub const TALK: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
const PAIR: &str = "Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s";
const GREETING: &[u8; 13] = b"POGUE-ARCADE\x01";
const FOR_TALK: u8 = b'T';
const FOR_PAIR: u8 = b'P';
const FOR_SETUP: u8 = b'S';
/// The longest message either way: Noise's own limit, with room for its tag.
pub const LONGEST: usize = 65_000;
const TAG: usize = 16;
/// SPAKE2's message: which side it is from, and a point.
const PAKE: usize = 33;

type Result<T> = std::io::Result<T>;

fn bad(why: &'static str) -> Error {
    Error::new(ErrorKind::InvalidData, why)
}
fn noise(_: snow::Error) -> Error {
    bad("it doesn't decrypt")
}

fn read_by(s: &mut TcpStream, buf: &mut [u8], by: Instant) -> Result<()> {
    let mut done = 0;
    while done < buf.len() {
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        s.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
        match s.read(&mut buf[done..]) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => done += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn send(s: &mut TcpStream, b: &[u8]) -> Result<()> {
    let mut w = Vec::with_capacity(2 + b.len());
    w.extend_from_slice(&u16::try_from(b.len()).map_err(|_| bad("too long"))?.to_be_bytes());
    w.extend_from_slice(b);
    s.write_all(&w)
}

fn read(s: &mut TcpStream, most: usize, by: Instant) -> Result<Vec<u8>> {
    let mut n = [0u8; 2];
    read_by(s, &mut n, by)?;
    let n = u16::from_be_bytes(n) as usize;
    if n > most {
        return Err(bad("too long"));
    }
    let mut b = vec![0u8; n];
    read_by(s, &mut b, by)?;
    Ok(b)
}

fn prepare(s: &TcpStream, by: Instant) -> Result<()> {
    s.set_nodelay(true)?;
    s.set_write_timeout(Some(by.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))))
}

pub struct Channel {
    pub stream: TcpStream,
    noise: snow::TransportState,
    pub remote: Public,
    buf: Vec<u8>,
    /// So many messages have come.
    pub came: u64,
}

impl Channel {
    fn new(stream: TcpStream, hs: snow::HandshakeState) -> Result<Channel> {
        let remote = remote(&hs)?;
        Ok(Channel { stream, noise: hs.into_transport_mode().map_err(noise)?, remote, buf: vec![0; LONGEST + TAG], came: 0 })
    }

    pub fn send<T: Serialize>(&mut self, m: &T) -> Result<()> {
        self.send_bytes(&serde_json::to_vec(m)?)
    }

    pub fn send_bytes(&mut self, b: &[u8]) -> Result<()> {
        if b.len() > LONGEST {
            return Err(bad("too long"));
        }
        let n = self.noise.write_message(b, &mut self.buf).map_err(noise)?;
        send(&mut self.stream, &self.buf[..n])
    }

    pub fn read<T: DeserializeOwned>(&mut self, by: Instant) -> Result<T> {
        let b = self.read_bytes(by)?;
        serde_json::from_slice(&b).map_err(|_| bad("not a message"))
    }

    /// A message, decrypted, whatever is in it.
    pub fn read_bytes(&mut self, by: Instant) -> Result<Vec<u8>> {
        let b = read(&mut self.stream, LONGEST + TAG, by)?;
        let n = self.noise.read_message(&b, &mut self.buf).map_err(noise)?;
        self.came += 1;
        Ok(self.buf[..n].to_vec())
    }
}

fn remote(hs: &snow::HandshakeState) -> Result<Public> {
    hs.get_remote_static().and_then(|r| r.try_into().ok()).ok_or_else(|| bad("no key from the other side"))
}

fn write_step(hs: &mut snow::HandshakeState, s: &mut TcpStream, payload: &[u8]) -> Result<()> {
    let mut buf = [0u8; 1024];
    let n = hs.write_message(payload, &mut buf).map_err(noise)?;
    send(s, &buf[..n])
}
fn read_step(hs: &mut snow::HandshakeState, s: &mut TcpStream, by: Instant) -> Result<Vec<u8>> {
    let m = read(s, 1024, by)?;
    let mut buf = [0u8; 1024];
    let n = hs.read_message(&m, &mut buf).map_err(noise)?;
    Ok(buf[..n].to_vec())
}

fn builder<'a>(pattern: &str, keys: &'a Keys) -> Result<snow::Builder<'a>> {
    snow::Builder::new(pattern.parse().map_err(noise)?).prologue(GREETING).map_err(noise)?.local_private_key(&keys.private).map_err(noise)
}

/// The owner's app: talk to the station with this key.
pub fn talk(mut s: TcpStream, keys: &Keys, station: &Public, by: Instant) -> Result<Channel> {
    prepare(&s, by)?;
    s.write_all(GREETING)?;
    s.write_all(&[FOR_TALK])?;
    let mut hs = builder(TALK, keys)?.remote_public_key(station).map_err(noise)?.build_initiator().map_err(noise)?;
    write_step(&mut hs, &mut s, &[])?;
    read_step(&mut hs, &mut s, by)?;
    Channel::new(s, hs)
}

/// What a connection to a station wants.
pub enum Wants {
    Talk,
    Pair,
    Setup,
}

/// The station: what is this connection for? Nothing is sent back.
pub fn greeted(s: &mut TcpStream, by: Instant) -> Result<Wants> {
    prepare(s, by)?;
    let mut g = [0u8; GREETING.len() + 1];
    read_by(s, &mut g, by)?;
    match (g.strip_prefix(GREETING), g[GREETING.len()]) {
        (Some(_), FOR_TALK) => Ok(Wants::Talk),
        (Some(_), FOR_PAIR) => Ok(Wants::Pair),
        (Some(_), FOR_SETUP) => Ok(Wants::Setup),
        _ => Err(bad("not for this")),
    }
}

/// The station: a paired app's connection. One whose key `known` doesn't have gets no answer.
pub fn answer_talk(mut s: TcpStream, keys: &Keys, known: impl Fn(&Public) -> bool, by: Instant) -> Result<Channel> {
    let mut hs = builder(TALK, keys)?.build_responder().map_err(noise)?;
    read_step(&mut hs, &mut s, by)?;
    if !known(&remote(&hs)?) {
        return Err(bad("not paired"));
    }
    write_step(&mut hs, &mut s, &[])?;
    Channel::new(s, hs)
}

fn pake(code: &str, app: bool) -> (Spake2<Ed25519Group>, Vec<u8>) {
    let (pw, a, b) = (Password::new(code.as_bytes()), Identity::new(b"pogue-arcade app"), Identity::new(b"pogue-arcade station"));
    if app { Spake2::<Ed25519Group>::start_a(&pw, &a, &b) } else { Spake2::<Ed25519Group>::start_b(&pw, &a, &b) }
}
fn pake_key(p: Spake2<Ed25519Group>, theirs: &[u8]) -> Result<[u8; 32]> {
    p.finish(theirs).ok().and_then(|k| k.try_into().ok()).ok_or_else(|| bad("a pairing message that can't be used"))
}

/// How pairing failed, for the owner's app.
pub enum PairError {
    /// The station is there and isn't pairing, or not any more.
    Closed,
    /// The code is wrong (or another computer answers in the station's place).
    Code,
    Io(Error),
}

/// The owner's app: pair with the station that shows `code`. The channel's first message is still to be read: until then the
/// station may not have kept this app's key.
pub fn pair(mut s: TcpStream, keys: &Keys, code: &str, my_name: &str, by: Instant) -> std::result::Result<Channel, PairError> {
    let closed = |e: Error| if matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe) { PairError::Closed } else { PairError::Io(e) };
    prepare(&s, by).map_err(PairError::Io)?;
    s.write_all(GREETING).and_then(|_| s.write_all(&[FOR_PAIR])).map_err(closed)?;
    let (p, mine) = pake(code, true);
    send(&mut s, &mine).map_err(closed)?;
    let theirs = read(&mut s, PAKE, by).map_err(closed)?;
    let key = pake_key(p, &theirs).map_err(PairError::Io)?;
    let mut hs = builder(PAIR, keys).and_then(|b| b.psk(0, &key).map_err(noise)).and_then(|b| b.build_initiator().map_err(noise)).map_err(PairError::Io)?;
    write_step(&mut hs, &mut s, &[]).map_err(|_| PairError::Code)?;
    // a station that got a wrong code closes here
    read_step(&mut hs, &mut s, by).map_err(|e| if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock { PairError::Io(e) } else { PairError::Code })?;
    write_step(&mut hs, &mut s, crate::clean_name(my_name).as_bytes()).map_err(PairError::Io)?;
    Channel::new(s, hs).map_err(PairError::Io)
}

/// The station: an app that wants to pair, and the name it gives itself. `code` is asked for once the app's message has come,
/// and counts as a try.
pub fn answer_pair(mut s: TcpStream, keys: &Keys, code: impl FnOnce() -> Option<String>, by: Instant) -> Result<(Channel, String)> {
    let theirs = read(&mut s, PAKE, by)?;
    if theirs.len() != PAKE {
        return Err(bad("a pairing message that can't be used"));
    }
    let code = code().ok_or_else(|| bad("not pairing"))?;
    let (p, mine) = pake(&code, false);
    let key = pake_key(p, &theirs)?;
    send(&mut s, &mine)?;
    let mut hs = builder(PAIR, keys)?.psk(0, &key).map_err(noise)?.build_responder().map_err(noise)?;
    read_step(&mut hs, &mut s, by)?;
    write_step(&mut hs, &mut s, &[])?;
    let name = read_step(&mut hs, &mut s, by)?;
    Ok((Channel::new(s, hs)?, crate::clean_name(&String::from_utf8_lossy(&name))))
}

/// The owner's app: add a station that waits for it, with the key that both know from the setup file. `take` is given the
/// station's key and name, and says whether it is to be added now. As with `pair`, the first message is still to be read.
pub fn join(mut s: TcpStream, keys: &Keys, psk: &[u8; 32], my_name: &str, by: Instant, take: impl FnOnce(&Public, &str) -> bool) -> Result<Option<Channel>> {
    prepare(&s, by)?;
    s.write_all(GREETING)?;
    s.write_all(&[FOR_SETUP])?;
    let mut hs = builder(PAIR, keys)?.psk(0, psk).map_err(noise)?.build_initiator().map_err(noise)?;
    write_step(&mut hs, &mut s, &[])?;
    let name = read_step(&mut hs, &mut s, by)?;
    if !take(&remote(&hs)?, &crate::clean_name(&String::from_utf8_lossy(&name))) {
        return Ok(None);
    }
    write_step(&mut hs, &mut s, crate::clean_name(my_name).as_bytes())?;
    Channel::new(s, hs).map(Some)
}

/// The station: an app that wants to add it. Only the one whose key the setup file has can.
pub fn answer_join(mut s: TcpStream, keys: &Keys, psk: &[u8; 32], desk: &Public, my_name: &str, by: Instant) -> Result<(Channel, String)> {
    let mut hs = builder(PAIR, keys)?.psk(0, psk).map_err(noise)?.build_responder().map_err(noise)?;
    read_step(&mut hs, &mut s, by)?;
    write_step(&mut hs, &mut s, crate::clean_name(my_name).as_bytes())?;
    let name = read_step(&mut hs, &mut s, by)?;
    if remote(&hs)? != *desk {
        return Err(bad("another desk"));
    }
    Ok((Channel::new(s, hs)?, crate::clean_name(&String::from_utf8_lossy(&name))))
}
