//! As much of a web server as the page needs: https, requests one after another, and a limit to everything.
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LONGEST_HEAD: usize = 8 * 1024;
const LONGEST_BODY: usize = 64 * 1024;
/// From the end of one request to the end of the next, and for an answer.
const TIME: Duration = Duration::from_secs(30);

pub struct Request {
    pub method: String,
    pub path: String,
    pub host: String,
    pub(crate) headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Request {
    #[cfg(test)]
    pub fn of(method: &str, path: &str, headers: &[(&'static str, String)], body: &[u8]) -> Request {
        Request { method: method.into(), path: path.into(), host: "desk".into(), headers: headers.iter().map(|h| (h.0.to_ascii_lowercase(), h.1.clone())).collect(), body: body.to_vec() }
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0 == name).map(|h| h.1.as_str())
    }
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.headers.iter().filter(|h| h.0 == "cookie").flat_map(|h| h.1.split(';')).filter_map(|c| c.trim().split_once('=')).find(|c| c.0 == name).map(|c| c.1)
    }
}

pub struct Response {
    pub status: u16,
    pub kind: &'static str,
    pub cookie: Option<String>,
    /// Says what the body is, for a browser that may keep it: the same as long as the body is.
    pub tag: Option<String>,
    pub body: Vec<u8>,
}
impl Response {
    /// A file of the program itself. The browser keeps it, and asks each time whether it is still the same.
    pub fn file(kind: &'static str, body: &[u8], has: Option<&str>) -> Response {
        let tag: String = Sha256::digest(body)[..8].iter().map(|b| format!("{b:02x}")).collect();
        if has.is_some_and(|h| h.split(',').any(|h| h.trim().trim_start_matches("W/").trim_matches('"') == tag)) {
            return Response { status: 304, kind, cookie: None, tag: Some(tag), body: vec![] };
        }
        Response { status: 200, kind, cookie: None, tag: Some(tag), body: body.to_vec() }
    }
    pub fn json(v: &serde_json::Value) -> Response {
        Response { status: 200, kind: "application/json", cookie: None, tag: None, body: v.to_string().into_bytes() }
    }
    pub fn error(status: u16) -> Response {
        Response { status, kind: "text/plain", cookie: None, tag: None, body: status.to_string().into_bytes() }
    }
}

/// A connection on which nothing may last beyond a moment, however slowly it comes.
struct Until {
    s: TcpStream,
    end: Instant,
}
impl Until {
    fn left(&self) -> std::io::Result<Duration> {
        self.end.checked_duration_since(Instant::now()).filter(|d| *d > Duration::from_millis(1)).ok_or_else(|| std::io::ErrorKind::TimedOut.into())
    }
}
impl Read for Until {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.s.set_read_timeout(Some(self.left()?))?;
        self.s.read(b)
    }
}
impl Write for Until {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.s.set_write_timeout(Some(self.left()?))?;
        self.s.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.s.flush()
    }
}

/// The next request; None: the connection has ended, or what came isn't one. `rest`: what was read beyond it.
fn read(s: &mut impl Read, rest: &mut Vec<u8>) -> Option<Request> {
    let mut buf = [0u8; 4096];
    let end = loop {
        if let Some(n) = rest.windows(4).position(|w| w == b"\r\n\r\n") {
            break n;
        }
        if rest.len() > LONGEST_HEAD {
            return None;
        }
        let n = s.read(&mut buf).ok().filter(|n| *n > 0)?;
        rest.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8(rest[..end].to_vec()).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path, version) = (first.next()?, first.next()?, first.next()?);
    if !version.starts_with("HTTP/1.") || first.next().is_some() || !path.starts_with('/') {
        return None;
    }
    let headers: Vec<(String, String)> = lines.map(|l| l.split_once(':').filter(|h| !h.0.is_empty() && !h.0.contains([' ', '\t'])).map(|h| (h.0.to_ascii_lowercase(), h.1.trim().to_string()))).collect::<Option<_>>()?;
    let one = |name: &str| {
        let mut all = headers.iter().filter(|h| h.0 == name).map(|h| h.1.clone());
        let first = all.next();
        if all.next().is_some() { Err(()) } else { Ok(first) }
    };
    if one("transfer-encoding").ok()?.is_some() {
        return None;
    }
    let size: usize = one("content-length").ok()?.map_or(Some(0), |l| l.bytes().all(|b| b.is_ascii_digit()).then(|| l.parse().ok()).flatten())?;
    if size > LONGEST_BODY {
        return None;
    }
    let host = one("host").ok()??;
    let (method, path) = (method.to_string(), path.split(['?', '#']).next()?.to_string());
    rest.drain(..end + 4);
    while rest.len() < size {
        let n = s.read(&mut buf).ok().filter(|n| *n > 0)?;
        rest.extend_from_slice(&buf[..n]);
    }
    let body = rest.drain(..size).collect();
    Some(Request { method, path, host, headers, body })
}

fn send(s: &mut impl Write, r: &Response, stay: bool) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: {}\r\n", r.status, if r.status == 200 { "OK" } else { "No" }, r.kind, r.body.len(), if stay { "keep-alive" } else { "close" });
    head += &r.tag.as_ref().map_or("Cache-Control: no-store\r\n".into(), |t| format!("Cache-Control: no-cache\r\nETag: \"{t}\"\r\n"));
    head += "X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Resource-Policy: same-origin\r\n";
    head += "Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n";
    if let Some(c) = &r.cookie {
        head += &format!("Set-Cookie: {c}\r\n");
    }
    head += "\r\n";
    s.write_all(&[head.as_bytes(), &r.body].concat())?;
    s.flush()
}

/// Answers one connection until it ends. `sends_on`: whoever comes with http is told the way.
pub fn serve(s: TcpStream, tls: Arc<ServerConfig>, stop: &AtomicBool, sends_on: bool, answer: impl Fn(&Request) -> (Response, bool)) {
    // somebody who isn't signed in has this long in all
    let all = Instant::now() + TIME;
    let mut s = Until { s, end: all };
    let _ = s.s.set_nodelay(true);
    let mut first = [0u8; 1];
    if s.s.set_read_timeout(Some(Duration::from_secs(10))).is_err() || !s.s.peek(&mut first).is_ok_and(|n| n == 1) {
        return;
    }
    if first[0] != 0x16 {
        // http says nothing but where the page is
        if sends_on && read(&mut s, &mut vec![]).is_some() {
            if let Ok(a) = s.s.local_addr() {
                let a = SocketAddr::new(a.ip().to_canonical(), a.port());
                let _ = write!(s, "HTTP/1.1 302 Found\r\nLocation: https://{a}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        }
        return;
    }
    let Ok(c) = ServerConnection::new(tls) else { return };
    let mut s = StreamOwned::new(c, s);
    let mut rest = vec![];
    let mut known = false;
    loop {
        s.sock.end = if known { Instant::now() + TIME } else { all };
        let Some(r) = read(&mut s, &mut rest) else { break };
        // turned off since the last one
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let stay = !r.header("connection").is_some_and(|c| c.eq_ignore_ascii_case("close"));
        let a;
        (a, known) = answer(&r);
        s.sock.end = Instant::now() + TIME;
        if send(&mut s, &a, stay).is_err() || !stay {
            break;
        }
    }
    s.conn.send_close_notify();
    let _ = s.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests() {
        let get = |t: &str| read(&mut t.as_bytes(), &mut vec![]);
        let r = get("POST /a?b=c HTTP/1.1\r\nHost: x:1\r\nCookie: a=1; __Host-desk=2\r\nContent-Length: 3\r\n\r\nabcd").unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.host.as_str(), &r.body[..], r.cookie("__Host-desk")), ("POST", "/a", "x:1", &b"abc"[..], Some("2")));
        for bad in ["GET / HTTP/1.1\r\n\r\n", "GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n", "GET / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n", "GET http://a/ HTTP/1.1\r\nHost: a\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: a\r\nContent-Length: +1\r\n\r\na", "GET / HTTP/1.1\r\nHost: a\r\nContent-Length: 99999999\r\n\r\n", "GET / HTTP/1.1\r\nHost : a\r\n\r\n", "GET /", ""] {
            assert!(get(bad).is_none(), "{bad}");
        }
        assert!(get(&format!("GET / HTTP/1.1\r\nHost: a\r\nX: {}\r\n\r\n", "a".repeat(20_000))).is_none());
        // two in one go
        let mut all = "GET /1 HTTP/1.1\r\nHost: a\r\n\r\nGET /2 HTTP/1.1\r\nHost: a\r\n\r\n".as_bytes();
        let mut rest = vec![];
        assert_eq!((read(&mut all, &mut rest).unwrap().path, read(&mut all, &mut rest).unwrap().path), ("/1".into(), "/2".into()));
    }
}
