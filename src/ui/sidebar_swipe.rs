//! On a narrow window, the sidebar is a drawer rather than a fixed column (see
//! `shell::sidebar_narrow`). A finger landing near the left edge and swiping right opens
//! it, as on phones; one swiping left anywhere over the open drawer closes it again. Only
//! touches count, the same as the player bar's up/down swipe in `bar_swipe`.

use egui::{Event, Pos2, Rect, TouchPhase};

use super::App;

/// How far a finger goes sideways for a swipe, points.
const DISTANCE: f32 = 40.0;
/// How much more sideways than up or down it goes, so a vertical drag isn't one.
const STEEP: f32 = 1.5;
/// How long a swipe takes at most, seconds: a finger resting and moving later isn't one.
const LONGEST: f64 = 1.0;
/// How close to the screen's left edge a finger has to land to open the drawer from shut.
/// A blind grab at an edge with nothing drawn on it lands loosely, so this is Apple's
/// minimum tap target rather than the thin strip iOS's own edge recognizers use.
const EDGE_ZONE: f32 = 44.0;

/// A finger over a zone, between frames.
#[derive(Clone, Copy, Default)]
struct Swipe {
    /// Where and when it touched down in the zone.
    start: Option<(Pos2, f64)>,
    /// Something in the zone took the drag (the playlist list's scroll).
    taken: bool,
}

impl Swipe {
    /// This frame's touches over `zone`, at `now`, with `dragging` whether something is
    /// being dragged. `Some(true)` is a swipe to the right, `Some(false)` one to the left.
    fn feed(&mut self, events: &[Event], zone: Rect, now: f64, dragging: bool) -> Option<bool> {
        if self.start.is_some() && dragging {
            self.taken = true;
        }
        let mut swiped = None;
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
                        if d.x.abs() >= DISTANCE && d.x.abs() >= STEEP * d.y.abs() {
                            swiped = Some(d.x > 0.0);
                        }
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

/// Swipes over `zone` this frame, `key` keeping it apart from other such zones. With
/// `yields`, something else in the zone taking the drag gives up the swipe; without it the
/// zone keeps the swipe and whatever is under it may scroll as well.
fn feed_zone(ctx: &egui::Context, zone: Rect, key: &str, yields: bool) -> Option<bool> {
    let id = egui::Id::unique(("sidebar-swipe", key));
    let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
    let dragging = yields && ctx.dragged_id().is_some();
    if !events.iter().any(|e| matches!(e, Event::Touch { .. })) && ctx.data(|d| d.get_temp::<Swipe>(id)).is_none_or(|s| s.start.is_none()) {
        // No finger in play: nothing to do (and nothing for a mouse, ever).
        return None;
    }
    let mut swipe: Swipe = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let swiped = swipe.feed(&events, zone, now, dragging);
    ctx.data_mut(|d| d.insert_temp(id, swipe));
    swiped
}

/// Opens or closes `app.sidebar_drawer_open`: a swipe right from `screen`'s left edge
/// opens it while it's shut, one left over `drawn` (the drawer as it's laid out) closes
/// it while it's open.
pub(super) fn swipe(app: &mut App, ctx: &egui::Context, screen: Rect, drawn: Rect) {
    if !app.sidebar_drawer_open {
        let edge = Rect::from_min_max(screen.min, egui::pos2(screen.left() + EDGE_ZONE, screen.bottom()));
        // The edge keeps its swipe: the cards of a horizontal shelf (`widgets::shelf_drag`)
        // reach almost to it and egui counts a drag-only widget as dragged from the press
        // itself, which would otherwise take every swipe that landed on one.
        if feed_zone(ctx, edge, "edge", false) == Some(true) {
            app.sidebar_drawer_open = true;
        }
    } else if feed_zone(ctx, drawn, "drawer", true) == Some(false) {
        app.sidebar_drawer_open = false;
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

    fn swipe(s: &mut Swipe, zone: Rect, (x, y): (f32, f32), (dx, dy): (f32, f32), secs: f64) -> Option<bool> {
        let mut out = s.feed(&[touch(TouchPhase::Start, x, y)], zone, 0.0, false);
        out = out.or(s.feed(&[touch(TouchPhase::Move, x + dx / 2.0, y + dy / 2.0)], zone, secs / 2.0, false));
        out.or(s.feed(&[touch(TouchPhase::End, x + dx, y + dy)], zone, secs, false))
    }

    #[test]
    fn right_opens_and_left_closes() {
        let mut s = Swipe::default();
        assert_eq!(swipe(&mut s, ZONE, (10.0, 300.0), (80.0, 5.0), 0.2), Some(true));
        assert_eq!(swipe(&mut s, ZONE, (20.0, 300.0), (-60.0, -5.0), 0.2), Some(false));
    }

    #[test]
    fn a_tap_a_vertical_drag_or_a_slow_one_is_not_a_swipe() {
        let mut s = Swipe::default();
        assert_eq!(swipe(&mut s, ZONE, (10.0, 300.0), (3.0, 2.0), 0.1), None);
        assert_eq!(swipe(&mut s, ZONE, (10.0, 300.0), (50.0, 120.0), 0.2), None);
        assert_eq!(swipe(&mut s, ZONE, (10.0, 300.0), (0.0, 0.0), 0.2), None);
        assert_eq!(swipe(&mut s, ZONE, (10.0, 300.0), (100.0, 0.0), 1.5), None);
    }

    #[test]
    fn a_drag_something_else_took_is_not_a_swipe() {
        let mut s = Swipe::default();
        s.feed(&[touch(TouchPhase::Start, 10.0, 300.0)], ZONE, 0.0, false);
        s.feed(&[touch(TouchPhase::Move, 10.0, 260.0)], ZONE, 0.1, true);
        assert_eq!(s.feed(&[touch(TouchPhase::End, 10.0, 220.0)], ZONE, 0.2, false), None);
        // The next one is a swipe again.
        assert_eq!(swipe(&mut s, ZONE, (10.0, 300.0), (80.0, 0.0), 0.2), Some(true));
    }

    #[test]
    fn a_mouse_sends_no_touches_so_never_swipes() {
        let mut s = Swipe::default();
        let mouse = [Event::PointerMoved(pos2(10.0, 300.0)), Event::PointerMoved(pos2(90.0, 300.0))];
        assert_eq!(s.feed(&mouse, ZONE, 0.1, false), None);
        assert!(s.start.is_none());
    }
}
