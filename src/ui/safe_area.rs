//! Room to leave clear of the notch/Dynamic Island, the status bar and the home
//! indicator on iOS. `winit`'s iOS backend never queries `UIView.safeAreaInsets` (see
//! `safe_area` in `vendor/winit/src/platform_impl/ios/app_state.rs`, which only checks
//! whether the OS *has* that API, not what it returns), and neither `eframe` nor `egui`
//! surface it either. Reading the real value would need the `UIView` behind the window,
//! which isn't exposed up here, so this is a fixed-size stand-in sized to a typical
//! modern iPhone, applied on iOS only. Desktop platforms have no safe area, so every
//! field is zero there and nothing on them shifts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

/// iPhones with a notch or Dynamic Island: a status bar plus the cutout, and the home
/// indicator's bar at the bottom. Left and right stay zero: they only grow from zero in
/// landscape on a notched phone, which this fixed guess doesn't try to tell apart from
/// portrait.
#[cfg(target_os = "ios")]
pub fn insets() -> Insets {
    Insets { top: 54.0, bottom: 20.0, left: 0.0, right: 0.0 }
}

#[cfg(not(target_os = "ios"))]
pub fn insets() -> Insets {
    Insets::default()
}
