//! A finger landing near the screen's left edge and swiping right goes back
//! (`App::nav_back`), as iOS's own edge-swipe does — freed up now that a narrow window's
//! navigation is the bottom tab bar (`shell::bottom_tab_bar`) rather than a drawer that
//! used to open from this same edge. Only touches count, the same as the player bar's
//! up/down swipe in `bar_swipe`.

use egui::{Event, Pos2, Rect, TouchPhase};

use super::App;

/// How far a finger goes sideways for a swipe, points.
const DISTANCE: f32 = 40.0;
/// How much more sideways than up or down it goes, so a vertical drag isn't one.
const STEEP: f32 = 1.5;
/// How long a swipe takes at most, seconds: a finger resting and moving later isn't one.
const LONGEST: f64 = 1.0;
/// How close to the screen's left edge a finger has to land for it to count. A blind grab
/// at an edge with nothing drawn on it lands loosely, so this is Apple's minimum tap
/// target rather than the thin strip iOS's own edge recognizer uses.
const EDGE_ZONE: f32 = 44.0;

/// A finger over the zone, between frames.
#[derive(Clone, Copy, Default)]
struct Swipe {
    /// Where and when it touched down in the zone.
    start: Option<(Pos2, f64)>,
    /// Something in the zone took the drag (a horizontal shelf's own, right at the edge).
    taken: bool,
}

impl Swipe {
    /// This frame's touches over `zone`, at `now`, with `dragging` whether something is
    /// being dragged. `true` is a swipe to the right (the only direction this is for).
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

/// A swipe right from `screen`'s left edge, this frame: `App::nav_back()` (closing
/// Now Playing, Settings, full screen, or leaving a pushed page — whichever applies, the
/// same order the header's own back button already follows).
pub(super) fn back(app: &mut App, ctx: &egui::Context, screen: Rect) {
    let id = egui::Id::unique("edge-swipe-back");
    let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
    if !events.iter().any(|e| matches!(e, Event::Touch { .. })) && ctx.data(|d| d.get_temp::<Swipe>(id)).is_none_or(|s| s.start.is_none()) {
        // No finger in play: nothing to do (and nothing for a mouse, ever).
        return;
    }
    let mut swipe: Swipe = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let zone = Rect::from_min_max(screen.min, egui::pos2(screen.left() + EDGE_ZONE, screen.bottom()));
    // Never yields to some other drag (a horizontal shelf's cards reach almost to this
    // edge, and egui counts a drag-only widget as dragged from the press itself, which
    // would otherwise take every swipe that landed on one) — the same reason the
    // drawer's own edge-open zone never yielded either.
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
        // The next one is a swipe again.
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
