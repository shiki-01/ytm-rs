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

fn ensure_started() {
    static SPAWN: Once = Once::new();
    SPAWN.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("watchdog".into())
            .spawn(watch);
    });
}

/// Called from `App::logic()` to track window focus and visibility changes.
pub(super) fn set_focused(focused: bool) {
    ensure_started();
    if focused {
        if !FOCUSED.load(Ordering::Acquire) {
            // Reset the timer before publishing focus so long background periods don't
            // immediately trip the stall check before the first foreground draw completes.
            LAST_FRAME_MS.store(elapsed_ms(), Ordering::Relaxed);
            STALLED.store(false, Ordering::Release);
            FOCUSED.store(true, Ordering::Release);
            log::info!("window focus: true");
        }
    } else if FOCUSED.swap(false, Ordering::AcqRel) {
        log::info!("window focus: false");
    }
}

/// Called once per drawn frame from `App::ui()`.
pub(super) fn beat() {
    ensure_started();
    let now = elapsed_ms();
    let gap = now.saturating_sub(LAST_FRAME_MS.swap(now, Ordering::Release));
    if STALLED.swap(false, Ordering::AcqRel) {
        log::warn!("frames back after {:.1}s", gap as f64 / 1000.0);
    }
}

fn watch() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if !FOCUSED.load(Ordering::Acquire) {
            continue;
        }
        let gap = Duration::from_millis(
            elapsed_ms().saturating_sub(LAST_FRAME_MS.load(Ordering::Acquire)),
        );
        if gap >= QUIET && !STALLED.swap(true, Ordering::AcqRel) {
            log::warn!(
                "no frame for {:.1}s while focused (process alive)",
                gap.as_secs_f64()
            );
        }
    }
}
