//! The iOS app's entry point into Rust: a minimal C ABI surface the Xcode host
//! (`ios/`) links against as a staticlib. This only proves the Rust ↔ Swift link
//! works end to end at launch (no crash, a callable symbol); it does not yet start
//! the `eframe`/`winit` UI from here. Wiring up the full UI, `AVAudioSession`,
//! `MPNowPlayingInfoCenter` and the sign-in `WKWebView` is follow-up work tracked in
//! docs/ios/ci-setup.md, once a Mac with Xcode can iterate on it.

/// A liveness check the Swift host calls once at launch, so a missing or
/// mis-linked library shows up immediately instead of silently doing nothing.
#[unsafe(no_mangle)]
pub extern "C" fn ytm_rs_ping() -> i32 {
    42
}
