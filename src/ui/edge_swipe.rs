//! 画面の左端近くに指が触れて右へ swipe すると、戻る動作になる
//! (`App::nav_back`)。これは iOS 自身の edge-swipe と同じである — 狭い window の
//! navigation が bottom tab bar (`shell::bottom_tab_bar`) になったことで空いたもので、
//! 以前この同じ端から開いていた drawer ではない。対象は touch のみで、player bar の
//! `bar_swipe` における上下 swipe と同じである。

use egui::{Event, Pos2, Rect, TouchPhase};

use super::App;

/// swipe と判定するために指が横方向へ移動する距離、points 単位。
const DISTANCE: f32 = 40.0;
/// 縦方向より横方向へどれだけ大きく移動するか。縦方向の drag を swipe としないため。
const STEEP: f32 = 1.5;
/// swipe にかかる時間の上限、秒単位: 指を置いてから後で動かした場合は swipe としない。
const LONGEST: f64 = 1.0;
/// 指が画面の左端からどれだけ近くに触れた場合に対象とするか。何も描画されていない
/// 端への手探りの grab は大まかになるため、iOS 自身の edge recognizer が使う細い帯ではなく、
/// Apple の最小 tap target を使う。
const EDGE_ZONE: f32 = 44.0;

/// zone 上の指の状態、frame 間で保持する。
#[derive(Clone, Copy, Default)]
struct Swipe {
    /// zone 内で touch down した位置と時刻。
    start: Option<(Pos2, f64)>,
    /// zone 内の何かが drag を取得したかどうか (横方向 shelf 自身のもの、端のすぐそば)。
    taken: bool,
}

impl Swipe {
    /// この frame の `zone` 上の touches を、`now` 時点で処理する。`dragging` は何かが
    /// drag 中かどうかを示す。`true` は右方向への swipe を表す (対象はこの方向のみ)。
    fn feed(&mut self, events: &[Event], zone: Rect, now: f64, dragging: bool) -> bool {
        if self.start.is_some() && dragging {
            self.taken = true;
        }
        let mut swiped = false;
        for e in events {
            let Event::Touch { phase, pos, .. } = e else { continue };
            match phase {
                TouchPhase::Start => *self = Self { start: zone.contains(*pos).then_some((*pos, now)), taken: false },
                TouchPhase::Move => {}
                TouchPhase::End => {
                    if let Some((from, at)) = self.start.take()
                        && !self.taken
                        && now - at <= LONGEST
                    {
                        let d = *pos - from;
                        swiped = d.x >= DISTANCE && d.x.abs() >= STEEP * d.y.abs();
                    }
                }
                TouchPhase::Cancel => self.start = None,
            }
        }
        if self.start.is_some() && dragging {
            self.taken = true;
        }
        swiped
    }
}

/// この frame における、`screen` の左端からの右方向 swipe: `App::nav_back()` (閉じる対象は
/// Now Playing、Settings、full screen、または push された page からの離脱 — 該当するものとし、
/// header 自身の back button が既に従っている順序と同じである)。
pub(super) fn back(app: &mut App, ctx: &egui::Context, screen: Rect) {
    let id = egui::Id::unique("edge-swipe-back");
    let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
    if !events.iter().any(|e| matches!(e, Event::Touch { .. })) && ctx.data(|d| d.get_temp::<Swipe>(id)).is_none_or(|s| s.start.is_none()) {
        // 操作中の指がない: 何もしない (mouse に対しても常に何もしない)。
        return;
    }
    let mut swipe: Swipe = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let zone = Rect::from_min_max(screen.min, egui::pos2(screen.left() + EDGE_ZONE, screen.bottom()));
    // 他の drag に決して譲らない (横方向 shelf の cards はこの端の近くまで届き、
    // egui は drag 専用 widget を press 自体から dragged と数えるため、そのままでは
    // その上に着地したすべての swipe を奪ってしまう) — drawer 自身の
    // edge-open zone が譲らなかったのと同じ理由である。
    let swiped = swipe.feed(&events, zone, now, false);
    ctx.data_mut(|d| d.insert_temp(id, swipe));
    if swiped {
        app.nav_back(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{TouchDeviceId, TouchId, pos2};

    const ZONE: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(32.0, 800.0) };

    fn touch(phase: TouchPhase, x: f32, y: f32) -> Event {
        Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos: pos2(x, y), force: None }
    }

    fn swipe(s: &mut Swipe, zone: Rect, (x, y): (f32, f32), (dx, dy): (f32, f32), secs: f64) -> bool {
        let mut out = s.feed(&[touch(TouchPhase::Start, x, y)], zone, 0.0, false);
        out |= s.feed(&[touch(TouchPhase::Move, x + dx / 2.0, y + dy / 2.0)], zone, secs / 2.0, false);
        out | s.feed(&[touch(TouchPhase::End, x + dx, y + dy)], zone, secs, false)
    }

    #[test]
    fn a_swipe_right_from_the_edge_counts() {
        let mut s = Swipe::default();
        assert!(swipe(&mut s, ZONE, (10.0, 300.0), (80.0, 5.0), 0.2));
    }

    #[test]
    fn a_swipe_left_does_not() {
        let mut s = Swipe::default();
        assert!(!swipe(&mut s, ZONE, (20.0, 300.0), (-60.0, -5.0), 0.2));
    }

    #[test]
    fn a_tap_a_vertical_drag_or_a_slow_one_is_not_a_swipe() {
        let mut s = Swipe::default();
        assert!(!swipe(&mut s, ZONE, (10.0, 300.0), (3.0, 2.0), 0.1));
        assert!(!swipe(&mut s, ZONE, (10.0, 300.0), (50.0, 120.0), 0.2));
        assert!(!swipe(&mut s, ZONE, (10.0, 300.0), (0.0, 0.0), 0.2));
        assert!(!swipe(&mut s, ZONE, (10.0, 300.0), (100.0, 0.0), 1.5));
    }

    #[test]
    fn a_drag_something_else_took_is_not_a_swipe() {
        let mut s = Swipe::default();
        s.feed(&[touch(TouchPhase::Start, 10.0, 300.0)], ZONE, 0.0, false);
        s.feed(&[touch(TouchPhase::Move, 10.0, 260.0)], ZONE, 0.1, true);
        assert!(!s.feed(&[touch(TouchPhase::End, 10.0, 220.0)], ZONE, 0.2, false));
        // 次のものは再び swipe になる。
        assert!(swipe(&mut s, ZONE, (10.0, 300.0), (80.0, 0.0), 0.2));
    }

    #[test]
    fn a_mouse_sends_no_touches_so_never_swipes() {
        let mut s = Swipe::default();
        let mouse = [Event::PointerMoved(pos2(10.0, 300.0)), Event::PointerMoved(pos2(90.0, 300.0))];
        assert!(!s.feed(&mouse, ZONE, 0.1, false));
        assert!(s.start.is_none());
    }
}
