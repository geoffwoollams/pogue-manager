//! Going back to a backup. What is to take the place of everything is laid beside it first, and changes places with it at the
//! next start, before anything is read: after a power cut that goes on where it was.
use super::make::Passing;
use super::pack::{Bad, Far, Pack};
use super::{is_ours, BEFORE, BRINGING, RESTORING};
use pogue_arcade_protocol::owner::{Bring, Copies};
use std::collections::HashSet;
use std::path::Path;

/// Everything lies there, and the folder's name is in it where what is here now goes.
const READY: &str = "ready";
/// What was here is out of the way.
const MOVED: &str = "moved";
const DATA: &str = "data";

fn text(e: std::io::Error) -> String {
    e.to_string()
}

/// Lays everything ready. It takes its place at the next start. How many files of saves are damaged, and left out.
pub fn lay_ready(dir: &Path, p: &mut Pack, far: &Far) -> Result<usize, Bad> {
    let all = dir.join(RESTORING);
    let _ = std::fs::remove_dir_all(&all);
    std::fs::create_dir_all(all.join(DATA))?;
    let r = p.take_out(&all.join(DATA), far, |f| Some(f.into())).and_then(|left_out| {
        // without it, it would be another desk
        let has = |f: &str| all.join(DATA).join(f).is_file();
        if has("owner.key") { Ok(left_out) } else { Err(Bad::Damaged("owner.key".into())) }
    });
    if r.is_err() {
        forget(dir);
    }
    r
}
/// What was laid there is to take its place.
pub fn agree(dir: &Path, own: bool) -> std::io::Result<()> {
    mark(dir, own, "")
}
/// It isn't to.
pub fn forget(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir.join(RESTORING));
}
/// `from`: the folder it comes from, when it isn't the one in RESTORING.
fn mark(dir: &Path, own: bool, from: &str) -> std::io::Result<()> {
    let mut now = chrono::Local::now();
    let name = |t: &chrono::DateTime<chrono::Local>| format!("{BEFORE}{}", t.format("%Y-%m-%d-%H%M%S"));
    while dir.join(name(&now)).exists() {
        now += chrono::Duration::seconds(1);
    }
    let before = name(&now);
    crate::write_whole(&dir.join(RESTORING).join(READY), format!("{before}\n{}\n{from}", if own { "own" } else { "" }).as_bytes())
}

/// What was here before a backup was gone back to is to take its place. There is only one of it, so it stays where it is until then.
pub fn lay_back(dir: &Path, before: &str) -> std::io::Result<()> {
    forget(dir);
    std::fs::create_dir_all(dir.join(RESTORING))?;
    std::fs::metadata(dir.join(before).join("owner.key"))?;
    mark(dir, dir.join(before).join("files/own").exists(), before)
}
/// Nobody is to go back after all, or the app couldn't be started again.
pub fn is_ready(dir: &Path) -> bool {
    dir.join(RESTORING).join(READY).exists()
}

/// What was here before, each time a backup was gone back to: the folders' names, the newest first.
pub fn befores(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|f| f.file_name().into_string().ok()).filter(|n| n.starts_with(BEFORE)).collect();
    all.sort_by(|a, b| b.cmp(a));
    all
}

/// The parts of the app's folder that change places, each in one go.
fn parts(root: &Path, own: bool) -> Result<Vec<String>, String> {
    let names = |d: &Path| -> Result<Vec<String>, String> {
        match std::fs::read_dir(d) {
            Ok(r) => Ok(r.flatten().filter_map(|f| f.file_name().into_string().ok()).collect()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(format!("{}: {e}", d.display())),
        }
    };
    let whole = |p: &str| is_ours(p, own) && !root.join(p).is_dir() || root.join(p).is_dir() && is_ours(&format!("{p}/x"), own);
    let mut out: Vec<String> = names(root)?.into_iter().filter(|n| n != "files" && whole(n)).collect();
    out.extend(names(&root.join("files"))?.into_iter().map(|n| format!("files/{n}")).filter(|n| whole(n)));
    Ok(out)
}
fn move_all(from: &Path, to: &Path, own: bool) -> Result<(), String> {
    for p in parts(from, own)? {
        let to = to.join(&p);
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d).map_err(text)?;
        }
        std::fs::rename(from.join(&p), &to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    let _ = std::fs::File::open(to).map(|d| d.sync_all());
    let _ = std::fs::File::open(from).map(|d| d.sync_all());
    Ok(())
}

/// At the start, before anything is read: what was laid ready takes its place.
pub fn finish(dir: &Path) -> Result<(), String> {
    let all = dir.join(RESTORING);
    if !all.exists() {
        return Ok(());
    }
    let _alone = pogue_arcade_protocol::owner::alone(dir)?;
    let (ready, moved) = (all.join(READY), all.join(MOVED));
    let Some(said) = [&moved, &ready].into_iter().find_map(|f| std::fs::read_to_string(f).ok()) else {
        // it was never whole
        let _ = std::fs::remove_dir_all(&all);
        return Ok(());
    };
    let mut lines = said.split('\n');
    let (name, own, from) = (lines.next().unwrap_or(""), lines.next().unwrap_or(""), lines.next().unwrap_or(""));
    let is_before = |n: &str| n.starts_with(BEFORE) && !n.contains('/');
    if !is_before(name) || !from.is_empty() && !is_before(from) || from == name {
        return Err(format!("{}: damaged", ready.display())); // not translated: a reason
    }
    let (before, own) = (dir.join(name), own == "own");
    if !moved.exists() {
        private_folder(&before)?;
        move_all(dir, &before, own)?;
        std::fs::rename(&ready, &moved).map_err(text)?;
        let _ = std::fs::File::open(&all).map(|d| d.sync_all());
    }
    let data = if from.is_empty() { all.join(DATA) } else { dir.join(from) };
    move_all(&data, dir, own)?;
    // where the backups of this computer go stays as it is here
    if let Ok(b) = std::fs::read(before.join("backup.json")) {
        crate::web::write(&dir.join("backup.json"), &b)?;
    }
    // (nothing of it is left there but what no backup has)
    if data.exists() {
        std::fs::remove_dir_all(&data).map_err(text)?;
    }
    std::fs::remove_dir_all(&all).map_err(text)
}
fn private_folder(d: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d).map_err(text)
}

// ------------------------------------------------------------------------------------------------------------ one customer

/// A customer as a backup has them.
#[derive(Clone, Debug)]
pub struct Then {
    pub id: String,
    pub name: String,
    /// When they were here last, in milliseconds since 1970.
    pub last: u64,
}

/// Those in a backup, by their names.
pub fn customers(p: &mut Pack) -> Result<Vec<Then>, Bad> {
    let ids: Vec<String> = p.list.files.iter().filter_map(|e| Some(e.path.strip_prefix("customers/")?.strip_suffix("/person.json")?.to_string())).collect();
    let mut out = vec![];
    for id in ids {
        let b = p.read(&format!("customers/{id}/person.json"))?.unwrap_or_default();
        // one that can't be read can't be taken back either
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b) else { continue };
        let name = pogue_arcade_protocol::clean(v["customer"]["name"].as_str().unwrap_or_default(), 100);
        out.push(Then { id, name, last: v["customer"]["last"].as_u64().unwrap_or(0) });
    }
    out.sort_by_cached_key(|c| (c.name.to_lowercase(), std::cmp::Reverse(c.last)));
    Ok(out)
}

/// A game that a customer had saves of: what it is called for the program and for people, and when the one that counted came.
#[derive(Clone, Debug)]
pub struct Game {
    pub game: String,
    pub title: String,
    pub when: u64,
}

/// What a backup has of a customer: the games, and their account.
pub fn theirs(p: &mut Pack, id: &str) -> Result<(Vec<Game>, Option<pogue_arcade_protocol::accounts::Purse>), Bad> {
    #[derive(serde::Deserialize)]
    struct Saves {
        games: Vec<pogue_arcade_protocol::customers::GameSaves>,
    }
    let saves = p.read(&format!("customers/{id}/saves.json"))?.map(|b| serde_json::from_slice::<Saves>(&b).map_err(|_| Bad::Damaged("saves.json".into()))).transpose()?;
    let mut games: Vec<Game> = saves.into_iter().flat_map(|s| s.games).filter_map(|g| {
        let when = g.current()?.when;
        let title = pogue_arcade_protocol::clean(if g.title.is_empty() { &g.game } else { &g.title }, 200);
        Some(Game { title, when, game: g.game })
    }).collect();
    games.sort_by_cached_key(|g| g.title.to_lowercase());
    let account = p.read(&format!("accounts/{id}.json"))?.and_then(|b| serde_json::from_slice(&b).ok());
    Ok((games, account))
}

/// Takes one back, or what there was of one who is here with this id: their id now, and whether what they log in with is theirs again.
pub fn bring(dir: &Path, p: &mut Pack, copies: &Copies, id: &str, here: Option<&str>, what: &Bring, far: &Far) -> Result<(String, bool), String> {
    let root = Passing(dir.join(BRINGING));
    let _ = std::fs::remove_dir_all(&root.0);
    std::fs::create_dir(&root.0).map_err(text)?;
    let under = format!("customers/{id}/");
    let folders: HashSet<String> = what.games.iter().map(|g| pogue_arcade_protocol::customers::folder(g)).collect();
    p.take_out(&root.0, far, |f| {
        let rest = f.strip_prefix(&under)?;
        rest.split_once('/').is_none_or(|(d, _)| folders.contains(d)).then(|| rest.to_string())
    }).map_err(|e| e.text())?;
    let account = p.read(&format!("accounts/{id}.json")).map_err(|e| e.text())?;
    copies.bring_back(here, &root.0, account.as_deref(), what)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(d: &Path) -> Vec<String> {
        let mut out = vec![];
        let mut todo = vec![std::path::PathBuf::new()];
        while let Some(p) = todo.pop() {
            for e in std::fs::read_dir(d.join(&p)).unwrap().flatten() {
                let p = p.join(e.file_name());
                if e.path().is_dir() { todo.push(p) } else { out.push(format!("{}={}", p.display(), std::fs::read_to_string(e.path()).unwrap())) }
            }
        }
        out.sort();
        out
    }

    /// Cut off after any step, it comes to the same.
    #[test]
    fn a_power_cut_while_it_changes_places() {
        let root = std::env::temp_dir().join(format!("pogue-manager-places-{}", std::process::id()));
        let lay = |own: &str| {
            let _ = std::fs::remove_dir_all(&root);
            for (f, t) in [("owner.key", "new"), ("log/1", "new"), ("only-new", "new"), ("backup.json", "here"), ("games/a.pogue", "game"), ("files/files.json", "new"), ("files/own/o", "new"), ("files/x", "shared"),
                ("restoring/data/owner.key", "old"), ("restoring/data/log/0", "old"), ("restoring/data/backup.json", "there"), ("restoring/data/files/files.json", "old"), ("restoring/data/files/own/p", "old")] {
                if own.is_empty() && f.starts_with("restoring/data/files/own") {
                    continue;
                }
                let f = root.join(f);
                std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                std::fs::write(f, t).unwrap();
            }
            std::fs::write(root.join("restoring/ready"), format!("before-restore-x\n{own}")).unwrap();
        };
        for own in ["own", ""] {
            let mine = if own.is_empty() { "files/own/o=new" } else { "files/own/p=old" };
            let want = |d: &Path| {
                let a = all(d);
                let here: Vec<&str> = a.iter().map(String::as_str).filter(|f| !f.starts_with("before-") && !f.starts_with("lock")).collect();
                assert_eq!(here, ["backup.json=here", "files/files.json=old", mine, "files/x=shared", "games/a.pogue=game", "log/0=old", "owner.key=old"]);
                assert!(["backup.json=here", "log/1=new", "only-new=new", "owner.key=new", "files/files.json=new"].iter().all(|f| a.contains(&format!("before-restore-x/{f}"))));
            };
            lay(own);
            finish(&root).unwrap();
            want(&root);
            finish(&root).unwrap();
            // some had moved already
            lay(own);
            std::fs::create_dir_all(root.join("before-restore-x")).unwrap();
            std::fs::rename(root.join("log"), root.join("before-restore-x/log")).unwrap();
            finish(&root).unwrap();
            want(&root);
            // and some of the others had come
            lay(own);
            move_all(&root, &root.join("before-restore-x"), own == "own").unwrap();
            std::fs::rename(root.join("restoring/ready"), root.join("restoring/moved")).unwrap();
            std::fs::rename(root.join("restoring/data/log"), root.join("log")).unwrap();
            finish(&root).unwrap();
            want(&root);
        }
        // what was here before is there only once: whenever the power goes, none of it is lost
        let lay_before = || {
            lay("own");
            std::fs::rename(root.join("restoring/data"), root.join("before-restore-a")).unwrap();
            std::fs::remove_dir_all(root.join("restoring")).unwrap();
        };
        lay_before();
        std::fs::create_dir_all(root.join("restoring")).unwrap();
        finish(&root).unwrap();
        assert!(root.join("before-restore-a/owner.key").exists() && std::fs::read_to_string(root.join("owner.key")).unwrap() == "new");
        lay_before();
        lay_back(&root, "before-restore-a").unwrap();
        assert!(root.join("before-restore-a/owner.key").exists());
        finish(&root).unwrap();
        assert!(!root.join("before-restore-a").exists() && !root.join("restoring").exists());
        assert!(all(&root).contains(&"log/0=old".into()) && befores(&root).len() == 1 && root.join(&befores(&root)[0]).join("log/1").exists());
        // one that was never whole changes nothing
        lay("own");
        std::fs::remove_file(root.join("restoring/ready")).unwrap();
        finish(&root).unwrap();
        assert!(!root.join("restoring").exists() && root.join("only-new").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
