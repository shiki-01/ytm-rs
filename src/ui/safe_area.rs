//! Room to leave clear of the notch/Dynamic Island, the status bar and the home
//! indicator on iOS. `egui-winit` reads `UIWindow.safeAreaInsets` itself on iOS (see
//! `safe_area.rs` in the `egui-winit` crate) and hands it to `egui` as
//! `RawInput::safe_area_insets`, which is what this reports. Nothing sets it on the
//! desktop platforms, where it stays zero and nothing shifts.
//!
//! `egui` subtracts the same insets from [`egui::Context::content_rect`]. The app takes
//! [`egui::Context::viewport_rect`] — the whole window, notch included — as "the screen"
//! and keeps its *contents* clear itself (the top bar, the player bar and the sidebar
//! drawer each add the room below), so that it still paints its background and takes
//! touches over the full surface. Using `content_rect` for that instead left the strip
//! behind the island unpainted and outside every clip rect, and added the room twice.

/// What `egui` reports as covered, as the app uses it: only the top and the bottom, since
/// an iPhone held upright has nothing at its sides.
#[derive(Clone, Copy, Debug, Default)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
}

/// The screen's safe area, this frame. Zero wherever the platform reports none.
pub fn insets(ctx: &egui::Context) -> Insets {
    let m = ctx.input(|i| i.safe_area_insets()).0;
    let real = Insets { top: m.top, bottom: m.bottom };
    // `YTM_SIMULATE_IOS=1` (see `dev::simulate_ios`): no desktop platform ever reports a
    // safe area, so insets-dependent layout (the player bar/tab bar clearing the home
    // indicator, the NP sheet clearing the notch) can't be checked locally without this —
    // plausible iPhone 14/15-class values, not read from any real device here.
    if real.top == 0.0 && real.bottom == 0.0 && super::dev::simulate_ios() {
        if super::shell::landscape(ctx) {
            Insets { top: 0.0, bottom: 21.0 }
        } else {
            Insets { top: 47.0, bottom: 34.0 }
        }
    } else {
        real
    }
}
