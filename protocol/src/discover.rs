//! Finding stations: mDNS, with their name, address and port, and nothing else about the computer. What is found is only a hint of where to ask: who a station is, its
//! key says.
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Announced(mdns_sd::ServiceDaemon);

impl Drop for Announced {
    fn drop(&mut self) {
        end(&self.0);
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

/// `setup`: what a station says that waits to be added by a desk.
pub fn announce(name: &str, port: u16, setup: Option<String>) -> Result<Announced, String> {
    let d = mdns_sd::ServiceDaemon::new().map_err(text)?;
    let a = Announced(d);
    // a new host name each time: it says nothing of the computer
    let host = format!("arcade-{}.local.", crate::hex(&crate::random::<6>()));
    let info = mdns_sd::ServiceInfo::new(crate::SERVICE, &label(name), &host, "", port, setup.map(|t| std::collections::HashMap::from([("setup".to_string(), t)]))).map_err(text)?;
    a.0.register(info.enable_addr_auto()).map_err(text)?;
    Ok(a)
}

/// A station seen on the network.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub addrs: Vec<SocketAddr>,
    /// It waits to be added by the desk whose setup file it was given.
    pub setup: Option<String>,
}

/// The most kept: anyone can announce anything.
const MOST: usize = 256;
/// The most with one name: anyone can take the name of a station that is looked for.
const MOST_EACH: usize = 8;
/// A list that stays full for so long is begun again.
const CROWDED: Duration = Duration::from_secs(60);

type List = Vec<(String, Found)>;

pub struct Search {
    list: Arc<Mutex<List>>,
    wanted: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

/// Puts a station in the list. A full one loses any other for it, so that false ones can't keep a real one out, but none with a
/// name that is wanted. Of one name there are only so many, and a new one takes the place of any of them: false ones with the name
/// of a real one can't keep it out either.
fn keep(l: &mut List, wanted: &[String], full: String, f: Found) {
    if let Some(x) = l.iter_mut().find(|x| x.0 == full) {
        x.1 = f;
        return;
    }
    let any = |of: &[usize]| of[u32::from_le_bytes(crate::random::<4>()) as usize % of.len()];
    let same: Vec<usize> = (0..l.len()).filter(|i| l[*i].1.name == f.name).collect();
    if same.len() >= MOST_EACH {
        l[any(&same)] = (full, f);
        return;
    }
    if l.len() >= MOST {
        let mut others: Vec<usize> = (0..l.len()).filter(|i| !wanted.contains(&l[*i].1.name)).collect();
        if others.is_empty() {
            // all are wanted: one of a name that is there more than once
            others = (0..l.len()).filter(|i| l.iter().filter(|x| x.1.name == l[*i].1.name).count() > 1).collect();
        }
        if others.is_empty() {
            return;
        }
        l.swap_remove(any(&others));
    }
    l.push((full, f));
}

fn end(d: &mdns_sd::ServiceDaemon) {
    // it can be too busy to hear it
    for _ in 0..20 {
        if d.shutdown().is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Listens until the list was full for too long, or the search is over.
fn listen(list: &Mutex<List>, wanted: &Mutex<Vec<String>>, stop: &AtomicBool, changed: &dyn Fn()) -> Result<(), String> {
    let d = mdns_sd::ServiceDaemon::new().map_err(text)?;
    let rx = d.browse(crate::SERVICE).map_err(|e| { end(&d); text(e) })?;
    let mut crowded: Option<Instant> = None;
    while !stop.load(Ordering::SeqCst) && !rx.is_disconnected() {
        let e = rx.recv_timeout(Duration::from_millis(500));
        let mut l = crate::lock(list);
        let new = match e {
            Ok(mdns_sd::ServiceEvent::ServiceResolved(s)) => {
                let full = s.fullname.clone();
                let name = crate::clean_name(&full.strip_suffix(crate::SERVICE).unwrap_or(&full).trim_end_matches('.').replace('\\', ""));
                let mut addrs: Vec<SocketAddr> = s.addresses.iter().map(|a| match a {
                    mdns_sd::ScopedIp::V6(v) if v.addr().is_unicast_link_local() => SocketAddr::V6(std::net::SocketAddrV6::new(*v.addr(), s.port, 0, v.scope_id().index)),
                    a => SocketAddr::new(a.to_ip_addr(), s.port),
                }).collect();
                // IPv4 first, for people to read
                addrs.sort_by_key(|a| (matches!(a.ip(), IpAddr::V6(_)), *a));
                addrs.truncate(6);
                let setup = s.txt_properties.get_property_val_str("setup").filter(|t| t.len() == 16 && t.bytes().all(|b| b.is_ascii_hexdigit())).map(String::from);
                keep(&mut l, &crate::lock(wanted), full, Found { name, addrs, setup });
                true
            }
            Ok(mdns_sd::ServiceEvent::ServiceRemoved(_, full)) => {
                l.retain(|x| x.0 != full);
                true
            }
            _ => false,
        };
        let full = l.len() >= MOST;
        drop(l);
        if new {
            changed();
        }
        if !full {
            crowded = None;
        } else if crowded.get_or_insert_with(Instant::now).elapsed() > CROWDED {
            crate::lock(list).clear();
            break;
        }
    }
    end(&d);
    Ok(())
}

impl Search {
    pub fn start(changed: Arc<dyn Fn() + Send + Sync>) -> Search {
        let s = Search { list: Arc::default(), wanted: Arc::default(), stop: Arc::default() };
        let (list, wanted, stop) = (s.list.clone(), s.wanted.clone(), s.stop.clone());
        let run = std::thread::Builder::new().name("arcade-search".into()).spawn(move || {
            let mut said = false;
            while !stop.load(Ordering::SeqCst) {
                let began = Instant::now();
                let heard = listen(&list, &wanted, &stop, &*changed);
                if let Err(e) = &heard {
                    if !said {
                        crate::log(format_args!("stations can't be looked for: {e}"));
                        said = true;
                    }
                }
                // one that ends at once, as when more is announced than can be heard, isn't begun again at once
                if heard.is_err() || began.elapsed() < Duration::from_secs(3) {
                    std::thread::sleep(Duration::from_secs(3));
                }
            }
        });
        if let Err(e) = run {
            crate::log(format_args!("stations can't be looked for: {e}"));
        }
        s
    }

    /// The names of stations that are looked for: these aren't pushed out by others.
    pub fn want(&self, names: Vec<String>) {
        *crate::lock(&self.wanted) = names;
    }

    pub fn found(&self) -> Vec<Found> {
        let mut v: Vec<Found> = crate::lock(&self.list).iter().map(|x| x.1.clone()).collect();
        v.sort_by_key(|f| f.name.to_lowercase());
        v
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn false_ones_keep_nobody_out() {
        let (mut l, wanted) = (List::new(), vec!["PC 1".to_string()]);
        let add = |l: &mut List, name: &str| keep(l, &wanted, format!("{name}.x"), Found { name: name.into(), addrs: vec![], setup: None });
        let has = |l: &List, name: &str| l.iter().any(|x| x.1.name == name);
        (0..MOST).for_each(|i| add(&mut l, &format!("false {i}")));
        add(&mut l, "PC 2");
        assert!(has(&l, "PC 2"));
        add(&mut l, "PC 1");
        (0..5000).for_each(|i| add(&mut l, &format!("more {i}")));
        assert!(has(&l, "PC 1") && l.len() == MOST);
    }

    #[test]
    fn false_ones_with_its_name_keep_nobody_out() {
        let wanted: Vec<String> = (0..40).map(|i| format!("PC {i}")).collect();
        let add = |l: &mut List, name: &str, full: &str| keep(l, &wanted, full.into(), Found { name: name.into(), addrs: vec![], setup: None });
        let count = |l: &List, name: &str| l.iter().filter(|x| x.1.name == name).count();
        let mut l = List::new();
        // as many of every name that is wanted as there is room for
        for n in 0..50 {
            (0..39).for_each(|i| add(&mut l, &format!("PC {i}"), &format!("false {n} of {i}")));
        }
        assert!(l.len() == MOST && (0..39).all(|i| count(&l, &format!("PC {i}")) <= MOST_EACH));
        add(&mut l, "PC 39", "the real one");
        assert!(l.iter().any(|x| x.0 == "the real one") && l.len() == MOST);
        // and one whose name has all its places gets one of them
        add(&mut l, "PC 0", "the real PC 0");
        assert!(l.iter().any(|x| x.0 == "the real PC 0") && count(&l, "PC 0") <= MOST_EACH);
    }
}
