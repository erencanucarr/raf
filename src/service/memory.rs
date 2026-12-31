use std::cell::RefCell;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::glib;

use crate::diagnostics::log;
use crate::folder::folders::FolderCache;

const SETTLE: Duration = Duration::from_millis(1500);
/// Pressure warnings repeat while the system stays short, and each release walks every
/// cache, so one release per this long is enough.
pub const PRESSURE_EVERY: Duration = Duration::from_secs(10);

thread_local! {
    static PENDING: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

#[cfg(target_env = "gnu")]
unsafe extern "C" {
    fn malloc_trim(pad: usize) -> i32;
}

fn release() {
    #[cfg(target_env = "gnu")]
    unsafe {
        malloc_trim(0);
    }
}

pub fn release_soon() {
    let source = glib::timeout_add_local_once(SETTLE, || {
        PENDING.with_borrow_mut(Option::take);
        release();
    });
    if let Some(earlier) = PENDING.with_borrow_mut(|pending| pending.replace(source)) {
        earlier.remove();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Pressure(gio::MemoryMonitorWarningLevel),
    Idle,
    Request,
}

impl Reason {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pressure(gio::MemoryMonitorWarningLevel::Low) => "pressure-low",
            Self::Pressure(gio::MemoryMonitorWarningLevel::Medium) => "pressure-medium",
            Self::Pressure(_) => "pressure-critical",
            Self::Idle => "idle",
            Self::Request => "request",
        }
    }
}

/// Lets go of what Raf only keeps to be fast: every cached folder no tab shows, and the
/// small pictures not on screen. The spare window holds its own folder, so it stays and
/// the next window still opens at once.
pub fn release_memory(reason: Reason, folders: &FolderCache) {
    let before = resident_kb();
    let folders_dropped = folders.release_unused();
    let thumbnails_dropped = crate::ui::thumbnails::release_unseen();
    if let Some(pending) = PENDING.with_borrow_mut(Option::take) {
        pending.remove();
    }
    release();
    let after = resident_kb();
    let shown = |kb: Option<u64>| kb.map_or_else(|| "unknown".to_string(), |kb| kb.to_string());
    log::info(
        "memory",
        "released memory",
        &[
            ("reason", &reason.name()),
            ("folders_dropped", &folders_dropped),
            ("thumbnails_dropped", &thumbnails_dropped),
            ("rss_before_kb", &shown(before)),
            ("rss_after_kb", &shown(after)),
        ],
    );
}

fn resident_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    resident_in(&status)
}

fn resident_in(status: &str) -> Option<u64> {
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    line.trim().trim_end_matches("kB").trim().parse().ok()
}

/// Lets one event through per `every`.
pub struct RateLimit {
    every: Duration,
    last: Option<Instant>,
}

impl RateLimit {
    pub fn new(every: Duration) -> Self {
        Self { every, last: None }
    }

    pub fn allows(&mut self, now: Instant) -> bool {
        let allowed = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= self.every);
        if allowed {
            self.last = Some(now);
        }
        allowed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timer {
    Arm(Duration),
    Disarm,
}

/// When to let go of memory after the last window closed. It only decides; the service
/// owns the timer and does what each step returns.
#[derive(Debug, Default)]
pub struct IdleClock {
    delay: Option<Duration>,
    /// Since when no window is open; None while one is, or once the release has run.
    closed_at: Option<Instant>,
}

impl IdleClock {
    pub fn new(delay: Option<Duration>) -> Self {
        Self {
            delay,
            closed_at: None,
        }
    }

    pub fn window_opened(&mut self) -> Timer {
        self.closed_at = None;
        Timer::Disarm
    }

    pub fn last_window_closed(&mut self, now: Instant) -> Timer {
        self.closed_at = Some(now);
        self.timer(now)
    }

    /// A changed delay counts from when the last window closed, not from the change.
    pub fn set_delay(&mut self, delay: Option<Duration>, now: Instant) -> Timer {
        self.delay = delay;
        self.timer(now)
    }

    /// The timer went off: true when memory should be released now. Every step replaces
    /// the timer, so one that goes off is the current one, and its time has come.
    pub fn fired(&mut self) -> bool {
        self.delay.is_some() && self.closed_at.take().is_some()
    }

    fn timer(&self, now: Instant) -> Timer {
        match (self.closed_at, self.delay) {
            (Some(closed_at), Some(delay)) => {
                Timer::Arm(delay.saturating_sub(now.saturating_duration_since(closed_at)))
            }
            _ => Timer::Disarm,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn the_resident_size_is_read_from_the_status_file() {
        let status = "Name:\traf\nVmPeak:\t  900 kB\nVmRSS:\t   61234 kB\nThreads:\t9\n";
        assert_eq!(resident_in(status), Some(61234));
        assert_eq!(resident_in("Name:\traf\n"), None);
        assert!(resident_kb().is_some_and(|kb| kb > 0));
    }

    #[test]
    fn reasons_are_named_for_the_log() {
        let names: Vec<&str> = [
            Reason::Pressure(gio::MemoryMonitorWarningLevel::Low),
            Reason::Pressure(gio::MemoryMonitorWarningLevel::Medium),
            Reason::Pressure(gio::MemoryMonitorWarningLevel::Critical),
            Reason::Idle,
            Reason::Request,
        ]
        .into_iter()
        .map(Reason::name)
        .collect();
        assert_eq!(
            names,
            [
                "pressure-low",
                "pressure-medium",
                "pressure-critical",
                "idle",
                "request"
            ]
        );
    }

    #[test]
    fn repeated_warnings_release_once_per_period() {
        let start = Instant::now();
        let mut limit = RateLimit::new(PRESSURE_EVERY);
        assert!(limit.allows(start));
        assert!(!limit.allows(start + Duration::from_secs(1)));
        assert!(!limit.allows(start + Duration::from_millis(9_999)));
        assert!(limit.allows(start + PRESSURE_EVERY));
        assert!(!limit.allows(start + Duration::from_secs(15)));
        assert!(limit.allows(start + Duration::from_secs(25)));
    }

    #[test]
    fn the_last_window_closing_arms_and_a_new_one_disarms() {
        let start = Instant::now();
        let mut clock = IdleClock::new(Some(30 * MINUTE));
        assert_eq!(clock.window_opened(), Timer::Disarm);
        assert_eq!(clock.last_window_closed(start), Timer::Arm(30 * MINUTE));
        assert_eq!(clock.window_opened(), Timer::Disarm);
        assert!(!clock.fired(), "a window is open");

        assert_eq!(
            clock.last_window_closed(start + MINUTE),
            Timer::Arm(30 * MINUTE)
        );
        assert!(clock.fired());
        assert!(!clock.fired(), "released once per close");
        assert_eq!(
            clock.set_delay(Some(MINUTE), start + 40 * MINUTE),
            Timer::Disarm
        );
    }

    #[test]
    fn zero_minutes_never_releases() {
        let start = Instant::now();
        let mut clock = IdleClock::new(None);
        assert_eq!(clock.last_window_closed(start), Timer::Disarm);
        assert!(!clock.fired());
    }

    #[test]
    fn a_changed_delay_counts_from_the_close() {
        let start = Instant::now();
        let mut clock = IdleClock::new(Some(30 * MINUTE));
        clock.last_window_closed(start);
        assert_eq!(
            clock.set_delay(Some(10 * MINUTE), start + 4 * MINUTE),
            Timer::Arm(6 * MINUTE)
        );
        assert_eq!(
            clock.set_delay(Some(MINUTE), start + 4 * MINUTE),
            Timer::Arm(Duration::ZERO)
        );
        assert_eq!(clock.set_delay(None, start + 4 * MINUTE), Timer::Disarm);
        assert!(!clock.fired());
        assert_eq!(
            clock.set_delay(Some(5 * MINUTE), start + 5 * MINUTE),
            Timer::Arm(Duration::ZERO)
        );
        assert!(clock.fired());
        assert_eq!(
            clock.set_delay(Some(MINUTE), start + 6 * MINUTE),
            Timer::Disarm
        );
    }

    #[test]
    fn a_change_with_a_window_open_waits_for_the_close() {
        let start = Instant::now();
        let mut clock = IdleClock::new(None);
        clock.window_opened();
        assert_eq!(clock.set_delay(Some(MINUTE), start), Timer::Disarm);
        assert_eq!(clock.last_window_closed(start), Timer::Arm(MINUTE));
    }
}
