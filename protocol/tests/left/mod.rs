use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;

/// The folder for temporary files. What test programs that were killed left there under this prefix, which their process id
/// follows, is removed first.
pub fn temp(prefix: &str) -> PathBuf {
    static ONCE: Once = Once::new();
    let all = std::env::temp_dir();
    ONCE.call_once(|| clear(&all, prefix, Duration::from_secs(3600)));
    all
}

/// One that is new may be of a program whose process id isn't seen from here, as in a container.
fn clear(all: &Path, prefix: &str, old: Duration) {
    for f in std::fs::read_dir(all).into_iter().flatten().flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        let Some(pid) = name.strip_prefix(prefix).and_then(|r| r.split('-').next()?.parse::<u32>().ok()) else { continue };
        let is_old = f.metadata().is_ok_and(|m| m.is_dir() && m.modified().is_ok_and(|t| t.elapsed().is_ok_and(|e| e >= old)));
        if is_old && !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_dir_all(f.path());
        }
    }
}

#[test]
fn what_killed_tests_left() {
    let d = temp("pogue-arcade-left-").join(format!("pogue-arcade-left-{}-{}", std::process::id(), env!("CARGO_CRATE_NAME")));
    // no process has such a number
    let (dead, alive, other) = (d.join("a-4294967295-0"), d.join(format!("a-{}-0", std::process::id())), d.join("b-4294967295-0"));
    let odd = d.join("a-b-4294967295");
    for f in [&dead, &alive, &other, &odd] {
        std::fs::create_dir_all(f.join("in")).unwrap();
    }
    clear(&d, "a-", Duration::from_secs(3600));
    assert!(dead.exists());
    clear(&d, "a-", Duration::ZERO);
    assert!(!dead.exists() && alive.exists() && other.exists() && odd.exists());
    std::fs::remove_dir_all(&d).unwrap();
}
