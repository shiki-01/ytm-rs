//! iOS における notch / Dynamic Island、status bar、home indicator を避けて
//! 空けておく領域。`egui-winit` は iOS で `UIWindow.safeAreaInsets` を自ら読み取り (参照:
//! `egui-winit` crate 内の `safe_area.rs`)、それを `egui` へ
//! `RawInput::safe_area_insets` として渡し、本モジュールはそれを報告します。desktop
//! platform では何も設定しないため、値は zero のままで何もずれません。
//!
//! `egui` は同じ insets を [`egui::Context::content_rect`] から差し引きます。本アプリは
//! [`egui::Context::viewport_rect`] (notch を含む window 全体) を「screen」として扱い、
//! その *contents* を自ら避けて配置します (top bar、player bar、sidebar
//! drawer がそれぞれ下に余白を追加します)。これにより、背景の描画と
//! touch の受け付けは全面にわたって行われます。代わりに `content_rect` を使うと、island 背後の帯が
//! 未描画かつすべての clip rect の外側になり、余白も二重に追加されていました。

/// `egui` が覆われていると報告する範囲のうち、本アプリが使うもの: 上下のみです。
/// 縦向きに持った iPhone では、左右には何もないためです。
#[derive(Clone, Copy, Debug, Default)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
}

/// 画面の safe area (この frame)。platform が報告しない箇所は zero です。
pub fn insets(ctx: &egui::Context) -> Insets {
    let m = ctx.input(|i| i.safe_area_insets()).0;
    let real = Insets { top: m.top, bottom: m.bottom };
    // `YTM_SIMULATE_IOS=1` (参照: `dev::simulate_ios`): desktop platform は safe area を一切報告しないため、
    // safe area に依存する layout (player bar / tab bar が home indicator を避けることや、
    // NP sheet が notch を避けること) は、これがないと local で確認できません —
    // iPhone 14 / 15 class のもっともらしい値であり、実機から読み取ったものではありません。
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
