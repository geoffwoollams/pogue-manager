//! The clock time is counted by: the time since the computer started, sleep included. Setting the date doesn't move it.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub trait Clock: Send + Sync + 'static {
    /// Milliseconds since the computer started.
    fn now(&self) -> u64;
    /// Which start of the computer that was.
    fn boot(&self) -> String;
}

pub struct SystemClock {
    boot: String,
}

impl Default for SystemClock {
    fn default() -> Self {
        // unreadable: counts as another start, after which a station is locked
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::hex(&crate::random::<16>()));
        SystemClock { boot }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> u64 {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
    }
    fn boot(&self) -> String {
        self.boot.clone()
    }
}

/// A clock moved by hand, for tests.
pub struct ManualClock {
    now: AtomicU64,
    boot: Mutex<String>,
}

impl ManualClock {
    pub fn new(now: u64) -> Self {
        ManualClock { now: AtomicU64::new(now), boot: Mutex::new("boot-1".into()) }
    }
    pub fn forward(&self, secs: u64) {
        self.now.fetch_add(secs * 1000, Ordering::SeqCst);
    }
    /// The computer was started again: another boot, its clock near zero.
    pub fn restart(&self, boot: &str) {
        *crate::lock(&self.boot) = boot.into();
        self.now.store(5000, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
    fn boot(&self) -> String {
        crate::lock(&self.boot).clone()
    }
}
