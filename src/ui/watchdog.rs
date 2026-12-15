//! Writes down when the UI stops drawing frames while the window is in front. A phone that
//! freezes on coming back from the background leaves no crash report to read, so the run
//! log (Documents/ytm-rs.log on iOS) is the only record of whether the process was alive,
//! whether frames had stopped, and when they came back.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Once, OnceLock};
use std::time::{Duration, Instant};

/// A gap this long between frames is written down once, when it's seen.
const QUIET: Duration = Duration::from_secs(5);

static START: OnceLock<Instant> = OnceLock::new();
static LAST_FRAME_MS: AtomicU64 = AtomicU64::new(0);
static FOCUSED: AtomicBool = AtomicBool::new(false);
static STALLED: AtomicBool = AtomicBool::new(false);

fn elapsed_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Called once per frame by the UI thread.
pub(super) fn beat(focused: bool) {
    static SPAWN: Once = Once::new();
    SPAWN.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("watchdog".into())
            .spawn(watch);
    });
    let now = elapsed_ms();
    let gap = now.saturating_sub(LAST_FRAME_MS.swap(now, Ordering::Relaxed));
    if FOCUSED.swap(focused, Ordering::Relaxed) != focused {
        log::info!("window focus: {focused}");
    }
    if STALLED.swap(false, Ordering::Relaxed) {
        log::warn!("frames back after {:.1}s", gap as f64 / 1000.0);
    }
}

fn watch() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let gap = Duration::from_millis(
            elapsed_ms().saturating_sub(LAST_FRAME_MS.load(Ordering::Relaxed)),
        );
        if gap >= QUIET && FOCUSED.load(Ordering::Relaxed) && !STALLED.swap(true, Ordering::Relaxed)
        {
            log::warn!(
                "no frame for {:.1}s while focused (process alive)",
                gap.as_secs_f64()
            );
        }
    }
}
