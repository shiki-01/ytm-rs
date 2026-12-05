//! player bar を指で上に swipe すると Now playing が開き、下に swipe すると (Now
//! playing 自体も) 閉じる。スマートフォンと同じ動作である。対象は touch のみで、mouse や trackpad は
//! これらを送らないため、それらで drag しても従来どおりの動作になる。そこにある何かが自分のものとして
//! 取り込んだ swipe (seek line、volume、lyrics) は、その何かのものであり、swipe ではない。

use egui::{Event, Pos2, Rect, TouchPhase};

use super::{Action, App};

/// swipe とみなすために指が上下に移動する距離。単位は point。
const DISTANCE: f32 = 40.0;
/// 横方向より上下方向にどれだけ多く移動するか。これにより横方向の drag を swipe とみなさない。
const STEEP: f32 = 1.5;
/// swipe にかかる時間の上限。単位は秒。bar に指を置いたまま後で動かした場合は
/// swipe ではない。
const LONGEST: f64 = 1.0;

/// bar 上の指。frame 間で保持する。
#[derive(Clone, Copy, Default)]
struct Swipe {
    /// bar に touch down した位置と時刻。
    start: Option<(Pos2, f64)>,
    /// bar 上の何かが drag を取り込んだ (seek line、volume)。
    taken: bool,
}

impl Swipe {
    /// この frame の `bar` 上の touch。`now` は現在時刻、`dragging` は何かが drag 中かを示す。
    /// 戻り値は、上への swipe なら `Some(true)`、下への swipe なら `Some(false)`。
    fn feed(&mut self, events: &[Event], bar: Rect, now: f64, dragging: bool) -> Option<bool> {
        if self.start.is_some() && dragging {
            self.taken = true;
        }
        let mut swiped = None;
        for e in events {
            let Event::Touch { phase, pos, .. } = e else { continue };
            match phase {
                TouchPhase::Start => *self = Self { start: bar.contains(*pos).then_some((*pos, now)), taken: false },
                TouchPhase::Move => {}
                TouchPhase::End => {
                    if let Some((from, at)) = self.start.take()
                        && !self.taken
                        && now - at <= LONGEST
                    {
                        let d = *pos - from;
                        if d.y.abs() >= DISTANCE && d.y.abs() >= STEEP * d.x.abs() {
                            swiped = Some(d.y < 0.0);
                        }
                    }
                }
                TouchPhase::Cancel => self.start = None,
            }
        }
        // 指が着いた frame で何かが drag を取り込むことがあり (lyrics の scroll がそうする)、
        // 素早い flick では次の frame までに離れている。
        if self.start.is_some() && dragging {
            self.taken = true;
        }
        swiped
    }
}

/// この frame の `area` 上の swipe。上への swipe で Now playing が開き、下への swipe で閉じる。`key` は
/// area ごとに指を区別するために使う。そこにある何かが自分のものとして取り込んだ drag は swipe ではない。
/// ただし `under` に取り込まれた場合は除く。これは下にある入力を飲み込むだけのもの (Now playing の sheet) である。
pub(super) fn swipe(app: &mut App, ctx: &egui::Context, area: Rect, key: &str, under: Option<egui::Id>) {
    let id = egui::Id::unique(("swipe", key));
    let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
    let dragging = ctx.dragged_id().is_some_and(|d| Some(d) != under);
    if !events.iter().any(|e| matches!(e, Event::Touch { .. })) && ctx.data(|d| d.get_temp::<Swipe>(id)).is_none_or(|s| s.start.is_none()) {
        // area 上に指がない。何もしない (mouse に対しても常に何もしない)。
        return;
    }
    let mut swipe: Swipe = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let swiped = swipe.feed(&events, area, now, dragging);
    ctx.data_mut(|d| d.insert_temp(id, swipe));
    match swiped {
        Some(true) if !app.np_open && app.current().is_some() => app.actions.push(Action::OpenNowPlaying(true)),
        Some(false) if app.np_open => app.actions.push(Action::OpenNowPlaying(false)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{TouchDeviceId, TouchId, pos2};

    const BAR: Rect = Rect { min: pos2(0.0, 500.0), max: pos2(800.0, 580.0) };

    fn touch(phase: TouchPhase, x: f32, y: f32) -> Event {
        Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos: pos2(x, y), force: None }
    }

    /// (x, y) から (dx, dy) だけ移動した指。`secs` は所要時間。他に何も drag されていない。
    fn swipe(s: &mut Swipe, (x, y): (f32, f32), (dx, dy): (f32, f32), secs: f64) -> Option<bool> {
        let mut out = s.feed(&[touch(TouchPhase::Start, x, y)], BAR, 0.0, false);
        out = out.or(s.feed(&[touch(TouchPhase::Move, x + dx / 2.0, y + dy / 2.0)], BAR, secs / 2.0, false));
        out.or(s.feed(&[touch(TouchPhase::End, x + dx, y + dy)], BAR, secs, false))
    }

    #[test]
    fn up_opens_and_down_closes() {
        let mut s = Swipe::default();
        assert_eq!(swipe(&mut s, (300.0, 540.0), (5.0, -80.0), 0.2), Some(true));
        assert_eq!(swipe(&mut s, (300.0, 520.0), (-5.0, 60.0), 0.2), Some(false));
    }

    #[test]
    fn a_tap_a_sideways_drag_or_a_slow_one_is_not_a_swipe() {
        let mut s = Swipe::default();
        assert_eq!(swipe(&mut s, (300.0, 540.0), (2.0, -3.0), 0.1), None);
        assert_eq!(swipe(&mut s, (300.0, 540.0), (120.0, -50.0), 0.2), None);
        assert_eq!(swipe(&mut s, (300.0, 540.0), (0.0, -30.0), 0.2), None);
        assert_eq!(swipe(&mut s, (300.0, 540.0), (0.0, -100.0), 1.5), None);
    }

    #[test]
    fn only_from_the_bar() {
        let mut s = Swipe::default();
        assert_eq!(swipe(&mut s, (300.0, 300.0), (0.0, -100.0), 0.2), None);
        // bar の外で終わってもよい。上への swipe では bar を離れるためである。
        assert_eq!(swipe(&mut s, (300.0, 560.0), (0.0, -150.0), 0.2), Some(true));
    }

    #[test]
    fn a_drag_on_the_seek_line_or_volume_is_theirs() {
        let mut s = Swipe::default();
        s.feed(&[touch(TouchPhase::Start, 300.0, 505.0)], BAR, 0.0, false);
        s.feed(&[touch(TouchPhase::Move, 300.0, 470.0)], BAR, 0.1, true);
        assert_eq!(s.feed(&[touch(TouchPhase::End, 300.0, 420.0)], BAR, 0.2, false), None);
        // 次は再び swipe になる。
        assert_eq!(swipe(&mut s, (300.0, 540.0), (0.0, -80.0), 0.2), Some(true));
    }

    #[test]
    fn a_flick_something_took_as_the_finger_landed_is_theirs() {
        let mut s = Swipe::default();
        // lyrics の scroll は、指が着いた frame で drag を取り込む。指が既に離れた
        // 次の frame までには、scroll も離れている。
        s.feed(&[touch(TouchPhase::Start, 300.0, 520.0)], BAR, 0.0, true);
        assert_eq!(s.feed(&[touch(TouchPhase::End, 300.0, 600.0)], BAR, 0.05, false), None);
        assert_eq!(swipe(&mut s, (300.0, 520.0), (0.0, 80.0), 0.2), Some(false));
    }

    #[test]
    fn a_mouse_sends_no_touches_so_never_swipes() {
        let mut s = Swipe::default();
        let mouse = [Event::PointerMoved(pos2(300.0, 540.0)), Event::PointerMoved(pos2(300.0, 400.0))];
        assert_eq!(s.feed(&mouse, BAR, 0.1, false), None);
        assert!(s.start.is_none());
    }

    #[test]
    fn a_cancelled_touch_is_not_a_swipe() {
        let mut s = Swipe::default();
        s.feed(&[touch(TouchPhase::Start, 300.0, 540.0)], BAR, 0.0, false);
        s.feed(&[touch(TouchPhase::Cancel, 300.0, 460.0)], BAR, 0.1, false);
        assert_eq!(s.feed(&[touch(TouchPhase::End, 300.0, 440.0)], BAR, 0.2, false), None);
    }
}
