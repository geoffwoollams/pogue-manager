//! Making a backup: what belongs in it as it is at one moment, writing it, and clearing old ones away.
use super::pack::{self, Bad, Far, Key, List, Making, Station, KEPT};
use super::{is_ours, TMP};
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use pogue_arcade_protocol::owner::Copies;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// What the automatic ones are called, with when they were made.
const NAME: &str = "pogue-manager-auto-";
const WHEN: &str = "%Y-%m-%d-%H%M%S";
/// Each file in `kept` is read again once in so many days, to see whether the disk still has it as it was.
const ROUND: u32 = 30;
/// Small ones are read while everything stands still, and larger ones are only looked up.
const SMALL: u64 = 16 << 20;

enum From {
    Bytes(Vec<u8>),
    File(PathBuf),
    /// By its checksum.
    Sum(String, PathBuf, u64),
}

/// A folder that goes with everything in it.
pub struct Passing(pub PathBuf);
impl Drop for Passing {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What the app keeps, as it was at one moment.
pub struct Snapshot {
    files: Vec<(String, From)>,
    bytes: u64,
    _tmp: Passing,
}

fn walk(dir: &Path, under: &str, f: &mut dyn FnMut(String, PathBuf, std::fs::Metadata)) -> io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let Ok(name) = e.file_name().into_string() else { continue };
        let path = if under.is_empty() { name } else { format!("{under}/{name}") };
        let m = match std::fs::metadata(e.path()) {
            Ok(m) => m,
            // it went meanwhile
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if m.is_dir() {
            if path == "files" || is_ours(&format!("{path}/x"), true) {
                match walk(&e.path(), &path, f) {
                    // it went meanwhile
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    r => r?,
                }
            }
        } else if m.is_file() {
            f(path, e.path(), m);
        }
    }
    Ok(())
}

/// `own`: with the owner's own files for consoles' games. `backup`: the settings of the backups, as they go into it. `wanted`: whether
/// a file with this checksum has to be at hand, or is there already wherever the backup goes.
pub fn snapshot(dir: &Path, copies: &Copies, own: bool, backup: Vec<u8>, wanted: &dyn Fn(&str) -> bool) -> io::Result<Snapshot> {
    let tmp = Passing(dir.join(TMP));
    let _ = std::fs::remove_dir_all(&tmp.0);
    std::fs::create_dir(&tmp.0)?;
    let changes = |p: &str| ["customers/", "accounts/", "stats/"].iter().any(|d| p.starts_with(d));
    let mut files: Vec<(String, From)> = vec![("backup.json".into(), From::Bytes(backup))];
    let mut bytes = 0;
    // takes one to where it stays until it is copied, however soon the app is done with it
    let mut take = |path: String, sum: &str, file: &Path, size: u64| -> io::Result<(String, From)> {
        let to = tmp.0.join(sum);
        if wanted(sum) && !to.exists() {
            // (a disk that can't have one file in two places copies it)
            if let Err(e) = std::fs::hard_link(file, &to) {
                if e.kind() == io::ErrorKind::NotFound {
                    return Err(e);
                }
                std::fs::copy(file, &to)?;
            }
        }
        bytes += size;
        Ok((path, From::Sum(sum.into(), to, size)))
    };
    let sum_of = |p: &str| p.rsplit('/').next().filter(|n| pack::is_sum(n) && (p.starts_with("customers/") || p.starts_with("files/own/"))).map(String::from);
    // read once before, so that it is quick when everything waits
    for d in ["customers", "accounts", "stats"] {
        let _ = walk(&dir.join(d), d, &mut |p, f, _| if sum_of(&p).is_none() { let _ = std::fs::read(f); });
    }
    // who has how much, and who they are, at the same moment
    let (mut read, mut trouble) = (Vec::new(), None);
    copies.still(|| -> io::Result<()> {
        for d in ["customers", "accounts", "stats"] {
            walk(&dir.join(d), d, &mut |p, f, m| {
                if !is_ours(&p, own) || sum_of(&p).is_some() {
                    return;
                }
                if m.len() > SMALL {
                    return read.push((p, From::File(f)));
                }
                match std::fs::read(&f) {
                    Ok(b) => read.push((p, From::Bytes(b))),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => trouble = Some(e),
                }
            })?;
        }
        Ok(())
    })?;
    if let Some(e) = trouble {
        return Err(e);
    }
    // then the saves, one customer after the other: their list and its files belong together
    let ids: Vec<String> = read.iter().filter_map(|(p, _)| Some(p.strip_prefix("customers/")?.strip_suffix("/person.json")?.to_string())).collect();
    let mut gone = HashSet::new();
    for id in ids {
        let at = format!("customers/{id}");
        let theirs = copies.with_customer(&id, |d| -> io::Result<_> {
            let (mut sums, mut trouble) = (vec![], None);
            walk(d, &at, &mut |p, f, m| if let Some(s) = sum_of(&p) {
                match take(p, &s, &f, m.len()) {
                    Ok(x) => sums.push(x),
                    Err(e) => trouble = Some(e),
                }
            })?;
            let list = match std::fs::read(d.join("saves.json")) {
                Ok(l) => Some(l),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            trouble.map_or_else(|| Ok((list, sums)), Err)
        });
        match theirs {
            Some(r) => {
                let (list, sums) = r?;
                let name = format!("{at}/saves.json");
                read.retain(|x| x.0 != name);
                read.extend(list.map(|l| (name, From::Bytes(l))));
                files.extend(sums);
            }
            // one whom the app itself can't read: as they are, for somebody who can
            None if dir.join(&at).join("person.json").exists() => {
                eprintln!("pogue-manager: customer {id} can't be read, and is in the backup as they are");
                let mut trouble = None;
                walk(&dir.join(&at), &at, &mut |p, f, m| if let Some(s) = sum_of(&p) {
                    match take(p, &s, &f, m.len()) {
                        Ok(x) => files.push(x),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => trouble = Some(e),
                    }
                })?;
                if let Some(e) = trouble {
                    return Err(e);
                }
            }
            None => drop(gone.insert(id)),
        }
    }
    // deleted meanwhile: nothing of them goes into it
    read.retain(|(p, _)| !p.split(['/', '.']).any(|x| gone.contains(x)));
    files.append(&mut read);
    // and the rest, each written whole by whoever writes it, or only added to
    let mut trouble = None;
    walk(dir, "", &mut |p, f, m| {
        if p == "backup.json" || changes(&p) || !is_ours(&p, own) {
            return;
        }
        match sum_of(&p) {
            Some(s) => match take(p, &s, &f, m.len()) {
                Ok(x) => files.push(x),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => trouble = Some(e),
            },
            None => files.push((p, From::File(f))),
        }
    })?;
    if let Some(e) = trouble {
        return Err(e);
    }
    bytes += files.iter().map(|f| match &f.1 {
        From::Bytes(b) => b.len() as u64,
        From::File(f) => f.metadata().map_or(0, |m| m.len()),
        From::Sum(..) => 0,
    }).sum::<u64>();
    Ok(Snapshot { files, bytes, _tmp: tmp })
}

/// What a backup came to.
#[derive(Clone, Debug, Default)]
pub struct Made {
    pub file: PathBuf,
    pub bytes: u64,
    /// So many files of saves were damaged here already, and aren't in it.
    pub damaged: usize,
}

pub fn write(s: &Snapshot, to: &Path, key: Option<&Key>, apart: Option<&HashSet<String>>, made: i64, own: bool, stations: Vec<Station>, far: &Far) -> Result<Made, Bad> {
    far.have.store(0, Ordering::Relaxed);
    far.all.store(s.bytes, Ordering::Relaxed);
    let mut m = Making::new(to, key, apart, made, List { own, stations, ..List::default() }, far)?;
    let mut damaged = 0;
    for (path, from) in &s.files {
        match from {
            From::Bytes(b) => m.add(path, &mut &b[..])?,
            From::File(f) => match std::fs::File::open(f) {
                Ok(mut f) => m.add(path, &mut f)?,
                // the oldest part of the log went, for one
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            },
            From::Sum(sum, f, size) => {
                if !m.add_by_sum(path, sum, f, *size)? {
                    eprintln!("pogue-manager: {path} is damaged, and isn't in the backup");
                    damaged += 1;
                }
            }
        }
    }
    Ok(Made { file: to.into(), bytes: m.finish()?, damaged })
}

// --------------------------------------------------------------------------------------------------- the automatic ones' folder

/// This desk's own folder below the one that was chosen: two desks can have the same.
pub fn folder(chosen: &Path, desk: &str) -> PathBuf {
    chosen.join(format!("pogue-manager-{}", desk.get(..8).unwrap_or(desk)))
}
pub fn name(at: NaiveDateTime) -> String {
    format!("{NAME}{}.zip", at.format(WHEN))
}
fn when(name: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(name.strip_prefix(NAME)?.strip_suffix(".zip")?, WHEN).ok()
}

/// The automatic ones that are there, the newest first.
pub fn there(folder: &Path) -> io::Result<Vec<(NaiveDateTime, PathBuf)>> {
    // (a list that breaks off isn't one)
    let files = std::fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
    let mut all: Vec<_> = files.iter().filter_map(|f| Some((when(f.file_name().to_str()?)?, f.path()))).collect();
    all.sort_by(|a, b| b.cmp(a));
    Ok(all)
}

/// Makes the folder ready: nothing of an earlier try is left. What `kept` has; what is found damaged isn't named, and is stored again.
pub fn prepare(folder: &Path, key: Option<&Key>, today: NaiveDate) -> io::Result<HashSet<String>> {
    // it was made when it was chosen: when it isn't there, a drive isn't plugged in, and its place is no place for a backup
    std::fs::metadata(folder)?;
    let kept = folder.join(KEPT);
    match std::fs::create_dir(&kept) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let mut out = HashSet::new();
    for d in [folder, &kept] {
        for f in std::fs::read_dir(d)?.flatten() {
            let Ok(name) = f.file_name().into_string() else { continue };
            if name.strip_suffix(".part").is_some_and(|n| pack::is_sum(n) || when(n).is_some()) {
                let _ = std::fs::remove_file(f.path());
            } else if d == kept && pack::is_sum(&name) {
                let turn = u32::from_str_radix(&name[..4], 16).unwrap_or(0) % ROUND == today.num_days_from_ce().unsigned_abs() % ROUND;
                // (one from before another password has a name that isn't asked for)
                if f.metadata().is_ok_and(|m| m.len() > 0) && (!turn || pack::is_sound(&f.path(), key)) {
                    out.insert(name);
                }
            }
        }
    }
    Ok(out)
}

/// Which of these stay, the newest first: the last one of each of the last `days` days that have one, and of each of `weeks` weeks
/// before. The newest always does.
fn stay(all: &[NaiveDateTime], days: u32, weeks: u32) -> Vec<bool> {
    let (mut by_day, mut by_week) = (HashSet::new(), HashSet::new());
    all.iter().enumerate().map(|(i, t)| {
        let (day, week) = (t.date(), t.iso_week());
        if by_day.contains(&day) {
            return false;
        }
        if i == 0 || by_day.len() < days as usize {
            return by_day.insert(day);
        }
        !by_week.contains(&week) && by_week.len() < weeks as usize && by_week.insert(week)
    }).collect()
}

/// Deletes the old ones, and what only they needed.
pub fn clean(folder: &Path, days: u32, weeks: u32) -> Result<(), Bad> {
    let all = there(folder)?;
    let stays = stay(&all.iter().map(|a| a.0).collect::<Vec<_>>(), days, weeks);
    for ((_, f), _) in all.iter().zip(&stays).filter(|x| !x.1) {
        std::fs::remove_file(f)?;
    }
    let mut needed = HashSet::new();
    for f in std::fs::read_dir(folder)? {
        let f = f?;
        let name = f.file_name().to_string_lossy().to_lowercase();
        if !name.ends_with(".zip") {
            continue;
        }
        match pack::needs(&f.path()) {
            Ok(n) => needed.extend(n),
            // somebody's other file. One of ours can have another name by now, and needs its files all the same
            Err(Bad::NotOne) if when(&name).is_none() => {}
            // one that can't be read: nothing is known of what it needs, and everything stays
            Err(e) => return Err(e),
        }
    }
    for f in std::fs::read_dir(folder.join(KEPT))?.flatten() {
        if f.file_name().to_str().is_some_and(|n| pack::is_sum(n) && !needed.contains(n)) {
            std::fs::remove_file(f.path())?;
        }
    }
    Ok(())
}

/// The stations' settings, as far as they have said them.
pub fn stations(all: &[pogue_arcade_protocol::owner::View], before: &HashMap<String, Station>) -> Vec<Station> {
    all.iter().map(|v| {
        let key = crate::hex(&v.key);
        let settings = v.settings.as_ref().map(|s| s.iter().map(|s| (s.name.clone(), s.value.clone())).collect());
        let settings = settings.or_else(|| before.get(&key)?.settings.clone());
        Station { key, name: v.name.clone(), settings }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn days(all: &[(u32, u32)]) -> Vec<NaiveDateTime> {
        all.iter().map(|(d, h)| NaiveDate::from_ymd_opt(2027, 1, 1).unwrap().checked_add_days(chrono::Days::new(u64::from(*d))).unwrap().and_hms_opt(*h, 0, 0).unwrap()).collect()
    }

    #[test]
    fn what_stays() {
        // one a day for 60 days: cleared away after each, as it is done
        let mut all: Vec<NaiveDateTime> = vec![];
        for d in 0..60 {
            all.insert(0, days(&[(d, 5)])[0]);
            let s = stay(&all, 7, 4);
            all = all.iter().zip(s).filter(|x| x.1).map(|x| *x.0).collect();
        }
        assert_eq!(all.len(), 11);
        assert_eq!(all[..7], days(&[(59, 5), (58, 5), (57, 5), (56, 5), (55, 5), (54, 5), (53, 5)]));
        // and from there on the last one of each week, of which the newest isn't over yet
        assert_eq!(all[7..], days(&[(52, 5), (51, 5), (44, 5), (37, 5)]));
        // of one day the last; days without one don't count
        assert_eq!(stay(&days(&[(30, 9), (30, 5), (3, 5), (1, 5)]), 2, 0), [true, false, true, false]);
        assert_eq!(stay(&days(&[(30, 9), (29, 5)]), 0, 0), [true, false]);
    }

    #[test]
    fn names() {
        let t = days(&[(3, 5)])[0];
        assert_eq!(when(&name(t)), Some(t));
        for n in ["pogue-manager-auto-2027-01-04.zip", "pogue-manager-2027-01-04-050000.zip", "x.zip", "pogue-manager-auto-2027-01-04-050000.zip.part"] {
            assert_eq!(when(n), None, "{n}");
        }
    }
}
