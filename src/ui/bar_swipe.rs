//! A finger swiping up the player bar opens Now playing, and swiping down it (or Now
//! playing itself) closes it, as on phones. Only touches count: a mouse or trackpad never
//! sends them, so dragging with one does what it always did. A swipe that something there
//! took for itself (the seek line, the volume, the lyrics) is that thing's, not a swipe.

use egui::{Event, Pos2, Rect, TouchPhase};

use super::{Action, App};

/// How far a finger goes up or down for a swipe, points.
const DISTANCE: f32 = 40.0;
/// How much more up or down than sideways it goes, so a sideways drag isn't one.
const STEEP: f32 = 1.5;
/// How long a swipe takes at most, seconds: a finger resting on the bar and moving
/// later isn't one.
const LONGEST: f64 = 1.0;

/// A finger on the bar, between frames.
#[derive(Clone, Copy, Default)]
struct Swipe {
    /// Where and when it touched down on the bar.
    start: Option<(Pos2, f64)>,
    /// Something on the bar took the drag (the seek line, the volume).
    taken: bool,
}

impl Swipe {
    /// This frame's touches over `bar`, at `now`, with `dragging` whether something is
    /// being dragged: `Some(true)` for a swipe up, `Some(false)` for one down.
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
        // Something takes a drag on the frame the finger lands (the lyrics' scroll does),
        // and a quick flick has let go by the next.
        if self.start.is_some() && dragging {
            self.taken = true;
        }
        swiped
    }
}

/// Swipes over `area` this frame: one up opens Now playing, one down closes it. `key`
/// keeps each area's finger apart. A drag something there took for itself isn't a swipe,
/// except one taken by `under`, what only swallows input beneath (Now playing's sheet).
pub(super) fn swipe(app: &mut App, ctx: &egui::Context, area: Rect, key: &str, under: Option<egui::Id>) {
    let id = egui::Id::unique(("swipe", key));
    let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
    let dragging = ctx.dragged_id().is_some_and(|d| Some(d) != under);
    if !events.iter().any(|e| matches!(e, Event::Touch { .. })) && ctx.data(|d| d.get_temp::<Swipe>(id)).is_none_or(|s| s.start.is_none()) {
        // No finger on the area: nothing to do (and nothing for a mouse, ever).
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

/// 横 swipe で曲移動を確定する移動量。単位は point。
const TRACK_DISTANCE: f32 = 72.0;
/// 横か縦かの軸を確定するまでの移動量。これ未満ではどちらの drag でもない。
const TRACK_LOCK: f32 = 12.0;
/// 横方向が縦方向の何倍で横 drag とするか。縦が優勢な drag は従来の
/// 上下 swipe (`swipe`) のものであり、こちらでは扱わない。
const TRACK_STEEP: f32 = 1.5;
/// 滑り出しと滑り込みの時間。単位は秒。
const TRACK_OUT_SECS: f64 = 0.12;
const TRACK_IN_SECS: f64 = 0.18;

/// ミニプレイヤーでの横 drag の追従状態。Now Playing / 歌詞ドロワーと同じ
/// DragFollow の方式: 原点と目標を持ち、追従量は frame ごとに更新され、
/// 解放時は結果に応じて破棄 (確定) か減衰 (元の位置へ戻る) する。
#[derive(Clone, Copy, Default)]
struct TrackDrag {
    /// bar に touch down した位置。
    start: Option<Pos2>,
    /// 軸の確定: `Some(true)` = 横 drag、`Some(false)` = 縦方向に譲った。
    locked: Option<bool>,
    /// bar 上の何かが drag を取り込んだ (seek line、knob)。
    taken: bool,
    /// 現在の追従量 (px、符号付き)。
    follow: f32,
    /// 解放後の減衰速度 (px/秒)。解放時点の `follow` から決まる。
    decay: f32,
}

/// 曲が切り替わる際の slide: 滑り出しの途中で曲を切り替え、新しい内容が
/// 反対側から滑り込む。
#[derive(Clone, Copy)]
struct TrackAnim {
    /// 内容が滑り出る方向 (-1.0 = 左へ = 次の曲、1.0 = 右へ = 前の曲)。
    dir: f32,
    /// 開始時刻。
    t0: f64,
    /// 滑り出しの開始位置 (解放時点の追従量)。
    from: f32,
    /// 曲の切り替え済みかどうか。
    fired: bool,
}

fn track_anim_offset(a: &TrackAnim, now: f64, width: f32) -> f32 {
    let t = now - a.t0;
    if t < TRACK_OUT_SECS {
        let k = (t / TRACK_OUT_SECS) as f32;
        a.from + (a.dir * width - a.from) * k * k
    } else {
        let k = (((t - TRACK_OUT_SECS) / TRACK_IN_SECS) as f32).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - k).powi(3);
        -a.dir * width * (1.0 - e)
    }
}

/// 横 swipe による曲移動。ミニプレイヤー (狭い bar) と Now Playing の
/// ジャケットで共用し、状態は `key` ごとに分ける。戻り値は、この frame で
/// 内容 (ジャケットと曲名) に適用する横方向の追従量。縦方向が優勢な
/// drag には一切関与しない。しきい値を超えて離すと曲が切り替わり、内容は
/// 移動方向へ滑り出て新しい内容が反対側から入る。未満なら元の位置へ戻る。
/// `under` は、下にある入力を飲み込むだけの受け皿 (Now Playing の sheet)
/// の id で、それに drag を取られても「取られた」扱いにしない。
///
/// swipe 以外の経路 (ボタン、曲の終了による自動送り、gapless 等) で
/// 曲が切り替わった場合も、`logic` の `watch_track_slide` が実際の変化を
/// 観測して記録した `App::track_slide` のヒントがあれば、その方向への
/// slide-in を行う。
pub(super) fn track_swipe(app: &mut App, ctx: &egui::Context, area: Rect, key: &str, under: Option<egui::Id>) -> f32 {
    let drag_id = egui::Id::unique(("track-swipe", key));
    let anim_id = egui::Id::unique(("track-swipe-anim", key));
    let last_id = egui::Id::unique(("track-swipe-last", key));
    let (events, now, dt) = ctx.input(|i| (i.events.clone(), i.time, i.unstable_dt.min(0.1)));
    let mut drag: TrackDrag = ctx.data(|d| d.get_temp(drag_id)).unwrap_or_default();
    let mut anim: Option<TrackAnim> = ctx.data(|d| d.get_temp(anim_id));
    // 曲の切り替えの観測: 前回見た track と違っていれば、ヒントの方向へ
    // slide-in を始める。自分の swipe の anim が進行中の場合は、その anim が
    // 途中で起こす切り替えなので、新しい anim は始めずヒントだけ捨てる。
    let cur = app.current().map(|t| t.id.clone());
    let last: Option<String> = ctx.data(|d| d.get_temp(last_id));
    if cur != last {
        if anim.is_none() && last.is_some() {
            if let Some((id, dir)) = app.track_slide.take()
                && Some(&id) == cur.as_ref()
            {
                // 滑り込みだけの anim: 開始時刻を滑り出し分だけ遡らせ、
                // `fired` を立てて曲の切り替えは起こさない。
                anim = Some(TrackAnim { dir, t0: now - TRACK_OUT_SECS, from: -dir * area.width(), fired: true });
            }
        } else {
            // 初回観測、対象外の変化、自分の anim による切り替え: ヒントは捨てる。
            if app.track_slide.as_ref().is_some_and(|(id, _)| Some(id) != cur.as_ref()) || anim.is_some() {
                app.track_slide = None;
            }
        }
        ctx.data_mut(|d| match &cur {
            Some(id) => {
                d.insert_temp(last_id, id.clone());
            }
            None => d.remove::<String>(last_id),
        });
    }
    let taken_now = ctx.dragged_id().is_some_and(|d| Some(d) != under);
    if drag.start.is_some() && taken_now {
        drag.taken = true;
    }
    for e in &events {
        let Event::Touch { phase, pos, .. } = e else { continue };
        match phase {
            TouchPhase::Start => {
                if area.contains(*pos) {
                    // slide の最中に触れたら、その位置から drag を引き継ぐ。
                    if let Some(a) = anim.take() {
                        drag.follow = track_anim_offset(&a, now, area.width());
                    } else if drag.start.is_none() {
                        drag.follow = 0.0;
                    }
                    drag.start = Some(*pos);
                    drag.locked = None;
                    drag.taken = taken_now;
                    drag.decay = 0.0;
                }
            }
            TouchPhase::Move => {
                if let Some(from) = drag.start
                    && !drag.taken
                {
                    let d = *pos - from;
                    if drag.locked.is_none() && d.length() > TRACK_LOCK {
                        drag.locked = Some(d.x.abs() >= TRACK_STEEP * d.y.abs());
                    }
                    if drag.locked == Some(true) {
                        drag.follow = d.x.clamp(-area.width(), area.width());
                    }
                }
            }
            TouchPhase::End => {
                if drag.start.take().is_some() {
                    if drag.locked == Some(true) && !drag.taken && drag.follow.abs() >= TRACK_DISTANCE {
                        anim = Some(TrackAnim { dir: drag.follow.signum(), t0: now, from: drag.follow, fired: false });
                    } else if drag.follow != 0.0 {
                        // 元の位置へ戻る: 追従量を 0.22 秒で減衰させる。
                        drag.decay = drag.follow.abs() / 0.22;
                    }
                    drag.locked = None;
                }
            }
            TouchPhase::Cancel => {
                if drag.start.take().is_some() {
                    if drag.follow != 0.0 {
                        drag.decay = drag.follow.abs() / 0.22;
                    }
                    drag.locked = None;
                }
            }
        }
    }
    // 追従量の更新: drag 中は指に即時に追いつき (Move で更新済み)、解放後は
    // 減衰速度で 0 へ戻る。
    if drag.start.is_none() && anim.is_none() && drag.follow != 0.0 {
        let step = drag.decay * dt;
        drag.follow = if drag.follow.abs() <= step { 0.0 } else { drag.follow - drag.follow.signum() * step };
        if drag.follow != 0.0 {
            ctx.request_repaint();
        }
    }
    // 滑り出しの終わりで曲を切り替える (1回だけ)。
    if let Some(a) = &mut anim
        && !a.fired
        && now - a.t0 >= TRACK_OUT_SECS
    {
        a.fired = true;
        if a.dir < 0.0 {
            app.next();
        } else {
            app.prev();
        }
    }
    let mut finish = false;
    let offset = match &anim {
        Some(a) => {
            if now - a.t0 >= TRACK_OUT_SECS + TRACK_IN_SECS {
                finish = true;
                0.0
            } else {
                ctx.request_repaint();
                track_anim_offset(a, now, area.width())
            }
        }
        None => drag.follow,
    };
    if finish {
        anim = None;
        drag.follow = 0.0;
    }
    ctx.data_mut(|d| {
        d.insert_temp(drag_id, drag);
        match anim {
            Some(a) => {
                d.insert_temp(anim_id, a);
            }
            None => d.remove::<TrackAnim>(anim_id),
        }
    });
    offset
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{TouchDeviceId, TouchId, pos2};

    const BAR: Rect = Rect { min: pos2(0.0, 500.0), max: pos2(800.0, 580.0) };

    fn touch(phase: TouchPhase, x: f32, y: f32) -> Event {
        Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos: pos2(x, y), force: None }
    }

    /// A finger from (x, y) by (dx, dy) over `secs`, nothing else dragged.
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
        // Ending off the bar is fine: a swipe up leaves it.
        assert_eq!(swipe(&mut s, (300.0, 560.0), (0.0, -150.0), 0.2), Some(true));
    }

    #[test]
    fn a_drag_on_the_seek_line_or_volume_is_theirs() {
        let mut s = Swipe::default();
        s.feed(&[touch(TouchPhase::Start, 300.0, 505.0)], BAR, 0.0, false);
        s.feed(&[touch(TouchPhase::Move, 300.0, 470.0)], BAR, 0.1, true);
        assert_eq!(s.feed(&[touch(TouchPhase::End, 300.0, 420.0)], BAR, 0.2, false), None);
        // The next one is a swipe again.
        assert_eq!(swipe(&mut s, (300.0, 540.0), (0.0, -80.0), 0.2), Some(true));
    }

    #[test]
    fn a_flick_something_took_as_the_finger_landed_is_theirs() {
        let mut s = Swipe::default();
        // The lyrics' scroll takes the drag on the frame the finger lands; it's let go
        // by the next, when the finger already has.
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
