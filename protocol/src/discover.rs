//! Finding stations: mDNS, with their name and nothing else. What is found is only a hint of where to ask: who a station is, its
//! key says.
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Announced(mdns_sd::ServiceDaemon);

impl Drop for Announced {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// A name as mDNS takes it: at most 63 bytes, and never empty.
fn label(name: &str) -> String {
    let mut n = String::new();
    for c in name.chars().map(|c| if c == '.' { ' ' } else { c }) {
        if n.len() + c.len_utf8() > 56 {
            break;
        }
        n.push(c);
    }
    if n.trim().is_empty() { "Pogue".into() } else { n.trim().into() }
}

pub fn announce(name: &str, port: u16) -> Result<Announced, String> {
    let d = mdns_sd::ServiceDaemon::new().map_err(text)?;
    let a = Announced(d);
    // a new host name each time: it says nothing of the computer
    let host = format!("arcade-{}.local.", crate::hex(&crate::random::<6>()));
    let info = mdns_sd::ServiceInfo::new(crate::SERVICE, &label(name), &host, "", port, None::<std::collections::HashMap<String, String>>).map_err(text)?;
    a.0.register(info.enable_addr_auto()).map_err(text)?;
    Ok(a)
}

/// A station seen on the network.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub addrs: Vec<SocketAddr>,
}

/// The most kept: anyone can announce anything.
const MOST: usize = 256;

pub struct Search {
    daemon: Option<mdns_sd::ServiceDaemon>,
    list: Arc<Mutex<Vec<(String, Found)>>>,
}

impl Search {
    pub fn start(changed: Arc<dyn Fn() + Send + Sync>) -> Search {
        let list = Arc::new(Mutex::new(Vec::<(String, Found)>::new()));
        let go = || -> Result<mdns_sd::ServiceDaemon, String> {
            let d = mdns_sd::ServiceDaemon::new().map_err(text)?;
            let rx = d.browse(crate::SERVICE).map_err(text)?;
            let list = list.clone();
            std::thread::Builder::new().name("arcade-search".into()).spawn(move || {
                // ends with the daemon
                while let Ok(e) = rx.recv() {
                    let mut l = crate::lock(&list);
                    match e {
                        mdns_sd::ServiceEvent::ServiceResolved(s) => {
                            let full = s.fullname.clone();
                            let name = crate::clean_name(&full.strip_suffix(crate::SERVICE).unwrap_or(&full).trim_end_matches('.').replace('\\', ""));
                            let mut addrs: Vec<SocketAddr> = s.addresses.iter().map(|a| match a {
                                mdns_sd::ScopedIp::V6(v) if v.addr().is_unicast_link_local() => SocketAddr::V6(std::net::SocketAddrV6::new(*v.addr(), s.port, 0, v.scope_id().index)),
                                a => SocketAddr::new(a.to_ip_addr(), s.port),
                            }).collect();
                            // IPv4 first, for people to read
                            addrs.sort_by_key(|a| (matches!(a.ip(), IpAddr::V6(_)), *a));
                            addrs.truncate(6);
                            let f = Found { name, addrs };
                            match l.iter().position(|x| x.0 == full) {
                                Some(i) => l[i].1 = f,
                                None if l.len() < MOST => l.push((full, f)),
                                None => {}
                            }
                        }
                        mdns_sd::ServiceEvent::ServiceRemoved(_, full) => l.retain(|x| x.0 != full),
                        _ => continue,
                    }
                    drop(l);
                    changed();
                }
            }).map_err(text)?;
            Ok(d)
        };
        let daemon = go().map_err(|e| eprintln!("arcade: stations can't be looked for: {e}")).ok();
        Search { daemon, list }
    }

    pub fn found(&self) -> Vec<Found> {
        let mut v: Vec<Found> = crate::lock(&self.list).iter().map(|x| x.1.clone()).collect();
        v.sort_by_key(|f| f.name.to_lowercase());
        v
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        if let Some(d) = &self.daemon {
            let _ = d.shutdown();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
