//! ブラウザと同様の中クリックによる autoscroll (#478): スクロールするものの上で
//! 中クリックするとそこに marker が置かれ、pointer がその上下へ離れるほど、
//! スクロールが速くなります。別のクリックか Esc で終了します。中ボタンを押したまま
//! ドラッグした後にボタンを離した場合も終了します。
//!
//! window の input に対して、egui がそれを見る前に動作するため、スクロールするすべての list と page が
//! wheel と同じ方法でこれを受けます。その間、クリックと移動は egui には渡らず、
//! egui の pointer は marker 上にとどまり、スクロールはそこへの wheel 移動として入力されます。
//! そこにあるものがスクロールするかどうかも同じ方法で確認します。見えないほど小さい nudge を下方向、次に
//! 上方向へ送り、何かがそれを受け取ったかどうかを見ます。

use egui::{Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchPhase, vec2};

use crate::theme;

/// marker からこの points 数以内では、スクロールしません。
const DEAD_ZONE: f32 = 14.0;
/// クリックの下にあるものがスクロールするかを確認する nudge (points) です。
const PROBE: f32 = 0.05;
/// 1 秒あたりの points 数で、dead zone を超えた 1 point 分です。その後は point ごとに少しずつ増えます。
const SPEED: f32 = 5.0;
const ACCEL: f32 = 0.04;
const MAX_SPEED: f32 = 6000.0;
/// smooth scrolling が有効な場合、速度はこの程度の時間 (秒) をかけて変化へ滑らかに移行します。
const EASE: f32 = 0.08;

#[derive(Default)]
pub(super) struct Autoscroll {
    state: State,
    /// pointer の実際の位置です。その間、egui 側の pointer は marker 上にとどまります。
    pointer: Pos2,
    /// 押下と同様に、離す操作も egui には渡らない button です (それぞれ 1 bit)。
    swallow: u8,
    /// そのうち、window が focus を失ったときに押されていたものです。その離す操作は別の場所へ
    /// 行った可能性があるため開始の妨げにはなりませんが、実際に来たものは保持されます。
    lost: u8,
    /// egui が押下を認識し、まだ離されていない button です。これらと `swallow` のいずれも
    /// 押下されていないことが、開始の条件です。
    down: u8,
    /// これを終了させた Esc です。離されるまではリピートも含め egui には渡りません。
    swallow_esc: bool,
    /// 中ボタンの押下に伴った paste です。そこにあるものがスクロールしない場合に egui へ渡します。
    paste: Option<Event>,
    /// クリックについても同様です。場所と、すでに離されたかどうかです。
    click: Option<(Pos2, bool)>,
    /// frame が最後まで実行され、スクロールを何かが受け取ったかを確認しました。途中で
    /// 早期 return する frame (mini player) では確認されず、その場合は終了します。
    checked: bool,
    /// 終了したら、egui に pointer の移動先が伝わります。
    restore: bool,
    /// 同様の処理を 1 frame 遅れて行います。paste の frame では egui の pointer はクリックした位置にとどまります。
    restore_next: bool,
    /// この frame で wheel が egui へ通過したため、スクロールは nudge だけではありません。
    wheeled: bool,
    /// その間に pointer が window の外へ出ました。
    gone: bool,
    speed: f32,
    /// 前回の frame の input が来た時刻です。各 step の長さの基準になります。
    last: Option<f64>,
    /// この frame のスクロールです。frame の最後に何かがそれを受け取ったかを確認するために使います。
    sent: f32,
    pub(super) smooth: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum State {
    #[default]
    Off,
    /// `at` の下にあるものがスクロールするかを確認中です。まず下方向、次に `up` です。
    Probe { at: Pos2, up: bool, held: bool, moved: bool },
    On { at: Pos2, held: bool, moved: bool },
}

fn bit(button: PointerButton) -> u8 {
    1 << button as u8
}

/// page がスクロールする速さ (1 秒あたりの points 数、下方向が正) です。pointer の `dy` は
/// marker の下方向への距離です。
fn speed(dy: f32) -> f32 {
    let past = (dy.abs() - DEAD_ZONE).max(0.0);
    ((SPEED * past + ACCEL * past * past).min(MAX_SPEED)).copysign(dy)
}

impl Autoscroll {
    pub(super) fn active(&self) -> bool {
        self.state != State::Off
    }

    /// 有効な場合に終了します。スクロール対象の page が切り替わった場合 (keyboard から戻った場合など) です。
    pub(super) fn cancel(&mut self) {
        if self.active() {
            self.end();
        }
    }

    fn end(&mut self) {
        // まだ押されている中ボタンは、その押下と同様に、認識されずに離されます。
        if matches!(self.state, State::Probe { held: true, .. } | State::On { held: true, .. }) {
            self.swallow |= bit(PointerButton::Middle);
        }
        self.state = State::Off;
        self.paste = None;
        self.speed = 0.0;
        self.restore = true;
    }

    /// 有効な間、frame のクリックと移動を取り込み、自身のスクロールを追加します。次の
    /// frame が必要な間は true を返します。`now` は input の時刻です。ない場合は各 step に `predicted` を使います。
    pub(super) fn filter(&mut self, events: &mut Vec<Event>, now: Option<f64>, predicted: f32) -> bool {
        let dt = match (now, self.last) {
            (Some(now), Some(last)) if now > last => (now - last) as f32,
            _ => predicted,
        }
        .clamp(0.001, 0.05);
        self.last = now;
        self.sent = 0.0;
        let mut out = Vec::with_capacity(events.len());
        let mut took_middle = false;
        self.wheeled = false;
        self.restore |= std::mem::take(&mut self.restore_next);
        if self.active() && !std::mem::take(&mut self.checked) {
            self.end();
        }
        self.restore_pointer(&mut out, false);
        for e in std::mem::take(events) {
            match e {
                // これを終了させてから押し続けられているため、同じ Esc です。次を終了させるものにはなりません。
                Event::Key { key: Key::Escape, pressed, .. } if self.swallow_esc => self.swallow_esc = pressed,
                // その間、スクロールは marker のものです。wheel (またはその glide) のものも
                // nudge を何かが受け取ったかどうかの判定を曖昧にします。
                Event::MouseWheel { .. } if self.active() => {}
                // ボタンを押したままのドラッグは window の端を超えることがあり、そのまま継続します。
                // それ以外で window の外へ出た場合は終了します。
                Event::PointerGone if self.active() => {
                    self.gone = true;
                    if matches!(self.state, State::Probe { held: false, .. } | State::On { held: false, .. }) {
                        self.end();
                    }
                }
                Event::PointerMoved(p) => {
                    self.pointer = p;
                    self.gone = false;
                    match &mut self.state {
                        State::Off => out.push(e),
                        State::Probe { at, held: true, moved, .. } | State::On { at, held: true, moved } if p.distance(*at) > DEAD_ZONE => *moved = true,
                        _ => {}
                    }
                }
                Event::PointerButton { pos, button, pressed: true, .. } => {
                    // 再び押されたため、それ用に保持していた離す操作は別の場所へ行きました。
                    self.lost &= !bit(button);
                    if !self.active() {
                        self.swallow &= !bit(button);
                    }
                    if self.active() {
                        // どのクリックでも終了し、それ以外のことはしません。
                        self.end();
                        self.swallow |= bit(button);
                        took_middle |= button == PointerButton::Middle;
                    } else if button == PointerButton::Middle && self.down | (self.swallow & !self.lost) == 0 {
                        // 以前のものの後に pointer が最終的に到達した場所で、egui がそこを確認します。
                        self.restore = false;
                        self.restore_next = false;
                        self.paste = None;
                        self.click = None;
                        // nudge を何かが受け取ったかどうかは、この frame 自身の終了時のみが示します。
                        self.checked = false;
                        out.push(Event::PointerMoved(pos));
                        self.pointer = pos;
                        self.state = State::Probe { at: pos, up: false, held: true, moved: false };
                        took_middle = true;
                    } else {
                        self.down |= bit(button);
                        out.push(e);
                    }
                }
                Event::PointerButton { button, pressed: false, .. } => {
                    if self.swallow & bit(button) != 0 {
                        self.swallow &= !bit(button);
                        continue;
                    }
                    match &mut self.state {
                        State::Probe { held, .. } if button == PointerButton::Middle => *held = false,
                        // ボタンを押したままドラッグした場合、離すと終了します。通常のクリックでは
                        // 有効なままになります。
                        State::On { held, moved: true, .. } if *held && button == PointerButton::Middle => {
                            *held = false;
                            self.end();
                        }
                        State::On { held, .. } if button == PointerButton::Middle => *held = false,
                        State::Off => {
                            self.down &= !bit(button);
                            out.push(e);
                        }
                        _ => {}
                    }
                }
                // Linux では中ボタンの押下で選択範囲も paste されます。そこにあるものがスクロールしないと
                // 分かるまで保持し、これを終了させる押下があった場合は破棄します。
                Event::MiddleClickPaste { .. } if took_middle || self.active() => {
                    if matches!(self.state, State::Probe { up: false, .. }) {
                        self.paste = Some(e);
                    }
                }
                // egui-winit はリピートを mark しないため、離されるまでのすべての Esc がその 1 回に当たります。
                Event::Key { key: Key::Escape, pressed: true, .. } if self.active() => {
                    self.end();
                    self.swallow_esc = true;
                }
                // 別の場所へ行った離す操作では、ここで button が押されたままにはなりません。
                Event::WindowFocused(false) => {
                    self.down = 0;
                    self.swallow_esc = false;
                    if self.active() {
                        self.end();
                    }
                    // 開始用に取り込んだものについても、押されたままにはなりません。
                    self.lost = self.swallow;
                    out.push(e);
                }
                Event::MouseWheel { .. } => {
                    self.wheeled = true;
                    out.push(e);
                }
                Event::PointerGone => {
                    self.gone = true;
                    out.push(e);
                }
                _ => out.push(e),
            }
        }
        self.restore_pointer(&mut out, true);
        match self.state {
            State::Off => {}
            State::Probe { up, .. } => self.sent = if up { PROBE } else { -PROBE },
            State::On { at, .. } => {
                let target = speed(self.pointer.y - at.y);
                self.speed = if self.smooth { self.speed + (target - self.speed) * (1.0 - (-dt / EASE).exp()) } else { target };
                // wheel 移動は逆方向です。正の値で上へスクロールします。
                self.sent = -self.speed * dt;
            }
        }
        // egui は 8 points 以上の wheel 移動を smooth にするため、これはより小さい step に分けて入力します。
        let n = (self.sent.abs() / 7.5).ceil();
        for _ in 0..n as usize {
            out.push(Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, self.sent / n),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: MouseWheelSource::Wheel,
            });
        }
        *events = out;
        match self.state {
            State::Off => false,
            State::Probe { .. } => true,
            State::On { .. } => self.speed.abs() > 0.5,
        }
    }

    /// 終了したら、egui に pointer の移動先が伝わります。保持していた paste が先に来て、
    /// クリックした場所で、frame 自身の移動の後 (`last`) に来ます。text field は egui の pointer の
    /// 下にある場合にのみそれを受け取ります。
    fn restore_pointer(&mut self, out: &mut Vec<Event>, last: bool) {
        if !self.restore {
            return;
        }
        // この frame の何よりも前にクリックし、その離す操作も同様です。
        if let Some((at, released)) = self.click.take() {
            let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Middle, pressed, modifiers: Modifiers::NONE };
            out.extend([Event::PointerMoved(at), button(true)]);
            if released {
                out.push(button(false));
            } else {
                self.down |= bit(PointerButton::Middle);
            }
        }
        if self.paste.is_some() && !last {
            return;
        }
        self.restore = false;
        if let Some(paste) = self.paste.take() {
            if let Event::MiddleClickPaste { pos, .. } = paste {
                out.push(Event::PointerMoved(pos));
            }
            out.push(paste);
            self.restore_next = true;
            return;
        }
        out.push(if self.gone { Event::PointerGone } else { Event::PointerMoved(self.pointer) });
    }

    /// frame に対して、そのスクロールが nudge のみかどうかを [`probing`] 向けに伝え、また
    /// すべてがこの処理によるものかどうかを [`wheel_y`] 向けに伝えます。
    pub(super) fn tell(&self, ctx: &egui::Context) {
        // その間に回された wheel は egui に届かないため、そのすべてがこの処理によるものです。
        let ours = self.active();
        let probing = matches!(self.state, State::Probe { .. }) && !self.wheeled;
        ctx.data_mut(|d| {
            d.insert_temp(egui::Id::unique("autoscroll-probing"), probing);
            d.insert_temp(egui::Id::unique("autoscroll-ours"), ours);
        });
    }

    /// frame の後処理です。nudge を何かが受け取ったかどうかと、marker を扱います。
    pub(super) fn after_frame(&mut self, ctx: &egui::Context) {
        self.checked = true;
        // window manager が window のドラッグやリサイズを取り込み、それに伴う離す操作も取り込みます。
        let os = |c: &egui::ViewportCommand| matches!(c, egui::ViewportCommand::StartDrag | egui::ViewportCommand::BeginResize(_));
        if ctx.viewport(|v| v.commands.iter().any(os)) {
            self.down &= !bit(PointerButton::Primary);
        }
        // スクロールしたものは何でもその移動を受け取り、次のものへは何も残しません。wheel による
        // glide がまだ続いていることは兆候にはなりません。何もそれを受け取っていないため、そのまま残ります。
        let taken = self.sent != 0.0 && ctx.input(|i| i.smooth_scroll_delta.y.abs() < PROBE * 0.5);
        if let State::Probe { at, up, held, moved } = self.state {
            self.state = match (taken, up) {
                // 分かる前に押してドラッグして離した場合、それで全体が完結します。
                (true, _) if !held && moved => {
                    self.restore = true;
                    self.paste = None;
                    State::Off
                }
                (true, _) => {
                    self.paste = None;
                    State::On { at, held, moved }
                }
                (false, false) => State::Probe { at, up: true, held, moved },
                // ここでは何もスクロールしません。結局 egui にクリックが伝わり (別の場所で開いた menu が
                // 閉じます)、離す操作はそれが来たときに伝わります。
                (false, true) => {
                    self.restore = true;
                    self.click = Some((at, !held));
                    State::Off
                }
            };
            ctx.request_repaint();
        }
        let State::On { at, .. } = self.state else {
            if self.restore {
                ctx.request_repaint();
            }
            return;
        };
        let dy = self.pointer.y - at.y;
        ctx.set_cursor_icon(if dy.abs() <= DEAD_ZONE {
            egui::CursorIcon::ResizeVertical
        } else if dy < 0.0 {
            egui::CursorIcon::ResizeNorth
        } else {
            egui::CursorIcon::ResizeSouth
        });
        paint_marker(ctx, at, dy);
    }

    #[cfg(test)]
    fn anchor(&self) -> Option<Pos2> {
        match self.state {
            State::Off => None,
            State::Probe { at, .. } | State::On { at, .. } => Some(at),
        }
    }
}

/// この frame のスクロールが、スクロールするものがあるかを確認する nudge のみかどうかです。
/// スクロールされると追従を止める list (歌詞) が追従を続けます。
pub(super) fn probing(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(egui::Id::unique("autoscroll-probing"))).unwrap_or(false)
}

/// wheel のスクロールです。それを別のものへ変換する control (volume) 向けです。この処理によるもの、
/// nudge、またはその下の page が残したものは含みません。
pub(super) fn wheel_y(ui: &egui::Ui) -> f32 {
    let ours = ui.ctx().data(|d| d.get_temp(egui::Id::unique("autoscroll-ours"))).unwrap_or(false);
    if ours { 0.0 } else { ui.input(|i| i.smooth_scroll_delta.y) }
}

/// 上向きの矢印と下向きの矢印を持つ丸い marker です。進む方向が明るくなります。
fn paint_marker(ctx: &egui::Context, at: Pos2, dy: f32) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("autoscroll")));
    let fg = theme::text();
    painter.circle(at, 15.0, theme::panel(0.92), egui::Stroke::new(1.0, theme::with_alpha(fg, 0.35)));
    painter.circle_filled(at, 2.0, theme::with_alpha(fg, 0.8));
    for dir in [-1.0f32, 1.0] {
        let lit = dy * dir > DEAD_ZONE;
        let tip = at + vec2(0.0, 10.0 * dir);
        let base = at.y + 5.0 * dir;
        let arrow = vec![tip, egui::pos2(at.x - 4.5, base), egui::pos2(at.x + 4.5, base)];
        painter.add(egui::Shape::convex_polygon(arrow, theme::with_alpha(fg, if lit { 1.0 } else { 0.55 }), egui::Stroke::NONE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(button: PointerButton, pressed: bool, pos: Pos2) -> Event {
        Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }
    }

    fn wheel_sum(events: &[Event]) -> f32 {
        events.iter().map(|e| if let Event::MouseWheel { delta, .. } = e { delta.y } else { 0.0 }).sum()
    }

    /// スクロールする (またはしない) page が行うように、frame を egui 経由で実行します。その残りの
    /// wheel 移動が、何も受け取らなかったものです。
    fn frame(a: &mut Autoscroll, ctx: &egui::Context, events: Vec<Event>, scrolls: bool) -> Vec<Event> {
        let mut events = events;
        a.filter(&mut events, None, 1.0 / 60.0);
        let raw = egui::RawInput { events: events.clone(), ..Default::default() };
        ctx.run_pass(raw, |ctx| {
            if scrolls {
                ctx.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
            }
            a.after_frame(ctx);
        })
        .textures_delta
        .clear();
        events
    }

    const AT: Pos2 = egui::pos2(300.0, 300.0);

    #[test]
    fn a_middle_click_over_a_page_that_scrolls_starts_it_out_of_egui_sight() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        let seen = frame(&mut a, &ctx, vec![Event::PointerMoved(AT), press(PointerButton::Middle, true, AT)], true);
        assert!(!seen.iter().any(|e| matches!(e, Event::PointerButton { .. })));
        assert_eq!(a.anchor(), Some(AT));
        assert!(matches!(a.state, State::On { .. }));
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Middle, false, AT)], true);
        assert!(!seen.iter().any(|e| matches!(e, Event::PointerButton { .. })));
        // 通常のクリックでは有効なままになります。
        assert!(a.active());
    }

    #[test]
    fn over_something_that_doesnt_scroll_it_asks_both_ways_then_lets_go() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], false);
        assert!(matches!(a.state, State::Probe { up: true, .. }));
        frame(&mut a, &ctx, vec![], false);
        assert!(!a.active());
        // 結局 egui にクリックが伝わり、次にその離す操作と、pointer のある場所が伝わります。
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Middle, false, AT)], false);
        let buttons: Vec<bool> = seen.iter().filter_map(|e| if let Event::PointerButton { pressed, .. } = e { Some(*pressed) } else { None }).collect();
        assert_eq!(buttons, [true, false], "{seen:?}");
        assert!(seen.iter().any(|e| matches!(e, Event::PointerMoved(_))));
    }

    #[test]
    fn it_scrolls_faster_the_further_the_pointer_goes_and_not_near_the_marker() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
        let near = wheel_sum(&frame(&mut a, &ctx, vec![Event::PointerMoved(AT + vec2(0.0, DEAD_ZONE - 1.0))], true));
        let some = wheel_sum(&frame(&mut a, &ctx, vec![Event::PointerMoved(AT + vec2(0.0, 60.0))], true));
        let more = wheel_sum(&frame(&mut a, &ctx, vec![Event::PointerMoved(AT + vec2(0.0, 200.0))], true));
        let up = wheel_sum(&frame(&mut a, &ctx, vec![Event::PointerMoved(AT - vec2(0.0, 200.0))], true));
        assert_eq!(near, 0.0);
        // marker の下では下方向へスクロールし、それは負の wheel 移動です。
        assert!(some < 0.0 && more < some, "{some} {more}");
        assert!(up > 0.0);
    }

    #[test]
    fn egui_keeps_the_pointer_on_the_marker_meanwhile() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], true);
        let seen = frame(&mut a, &ctx, vec![Event::PointerMoved(AT + vec2(0.0, 100.0))], true);
        assert!(!seen.iter().any(|e| matches!(e, Event::PointerMoved(_))));
    }

    #[test]
    fn any_click_or_esc_ends_it_and_does_nothing_else() {
        let esc = Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        // それぞれについて、その後 egui が 3 つの button の離す操作のうちいくつを認識するかです。
        for (end, heard) in [(press(PointerButton::Primary, true, AT), 2), (press(PointerButton::Secondary, true, AT), 2), (press(PointerButton::Middle, true, AT), 2), (esc, 3)] {
            let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
            frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
            let seen = frame(&mut a, &ctx, vec![end], true);
            assert!(!a.active());
            assert!(!seen.iter().any(|e| matches!(e, Event::PointerButton { .. } | Event::Key { .. })));
            // クリックの離す操作も渡りません。残りは継続します。
            let seen = frame(&mut a, &ctx, vec![press(PointerButton::Primary, false, AT), press(PointerButton::Secondary, false, AT), press(PointerButton::Middle, false, AT)], true);
            assert_eq!(seen.iter().filter(|e| matches!(e, Event::PointerButton { .. })).count(), heard);
        }
    }

    #[test]
    fn letting_go_after_dragging_with_the_button_held_ends_it() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], true);
        frame(&mut a, &ctx, vec![Event::PointerMoved(AT + vec2(0.0, 80.0))], true);
        assert!(a.active());
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Middle, false, AT + vec2(0.0, 80.0))], true);
        assert!(!a.active());
        assert!(!seen.iter().any(|e| matches!(e, Event::PointerButton { .. })));
    }

    #[test]
    fn pressed_dragged_and_let_go_before_it_knew_ends_it() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        // 上方向の nudge のみを受け取るものの上にあるため、2 番目の frame で分かります。
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), Event::PointerMoved(AT + vec2(0.0, 80.0)), press(PointerButton::Middle, false, AT + vec2(0.0, 80.0))], false);
        frame(&mut a, &ctx, vec![], true);
        assert!(!a.active());
    }

    #[test]
    fn leaving_the_window_ends_it_unless_the_button_is_held() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], true);
        frame(&mut a, &ctx, vec![Event::PointerGone], true);
        assert!(a.active());
        frame(&mut a, &ctx, vec![Event::PointerMoved(AT), press(PointerButton::Middle, false, AT)], true);
        assert!(a.active());
        let seen = frame(&mut a, &ctx, vec![Event::PointerGone], true);
        assert!(!a.active());
        assert!(seen.iter().any(|e| matches!(e, Event::PointerGone)));
    }

    #[test]
    fn the_click_that_ended_it_still_down_keeps_it_from_starting_and_lets_go_unseen() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
        frame(&mut a, &ctx, vec![press(PointerButton::Primary, true, AT)], true);
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], true);
        assert!(!a.active());
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Primary, false, AT), press(PointerButton::Middle, false, AT)], true);
        assert!(matches!(seen[..], [Event::PointerButton { button: PointerButton::Middle, pressed: false, .. }]), "{seen:?}");
    }

    #[test]
    fn it_doesnt_start_while_another_button_is_down() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Primary, true, AT), press(PointerButton::Middle, true, AT)], true);
        assert!(!a.active());
        assert_eq!(seen.iter().filter(|e| matches!(e, Event::PointerButton { .. })).count(), 2);
        frame(&mut a, &ctx, vec![press(PointerButton::Primary, false, AT), press(PointerButton::Middle, false, AT)], true);
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], true);
        assert!(a.active());
    }

    #[test]
    fn the_middle_press_it_takes_pastes_nothing() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        let paste = Event::MiddleClickPaste { pos: AT, text: "x".into() };
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), paste.clone()], true);
        assert!(!seen.iter().any(|e| matches!(e, Event::MiddleClickPaste { .. })));
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Middle, false, AT), press(PointerButton::Middle, true, AT), paste], true);
        assert!(!a.active());
        assert!(!seen.iter().any(|e| matches!(e, Event::MiddleClickPaste { .. })));
    }

    #[test]
    fn the_esc_that_ends_it_repeats_and_lets_go_unseen() {
        let key = |pressed, repeat| Event::Key { key: Key::Escape, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE };
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
        frame(&mut a, &ctx, vec![key(true, false)], true);
        let seen = frame(&mut a, &ctx, vec![key(true, false), key(true, false), key(false, false)], true);
        assert!(!seen.iter().any(|e| matches!(e, Event::Key { .. })));
        // 次の Esc は再び egui のものになります。
        let seen = frame(&mut a, &ctx, vec![key(true, false)], true);
        assert!(seen.iter().any(|e| matches!(e, Event::Key { .. })));
    }

    #[test]
    fn a_wheel_glide_still_going_doesnt_pass_for_something_that_scrolls() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        let mut ev = vec![press(PointerButton::Middle, true, AT)];
        a.filter(&mut ev, None, 1.0 / 60.0);
        for _ in 0..2 {
            ctx.run_pass(egui::RawInput::default(), |ctx| {
                // ここでは何も受け取らない、以前の wheel 回転の残りです。
                ctx.input_mut(|i| i.smooth_scroll_delta.y += 3.0);
                a.after_frame(ctx);
            })
            .textures_delta
            .clear();
            a.filter(&mut Vec::new(), None, 1.0 / 60.0);
        }
        assert!(!a.active());
    }

    #[test]
    fn a_frame_that_never_checks_ends_it() {
        let mut a = Autoscroll::default();
        let mut ev = vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)];
        a.filter(&mut ev, None, 1.0 / 60.0);
        // mini player が確認前に return しました。この後はそれ以上何も送られません。
        let mut ev = Vec::new();
        assert!(!a.filter(&mut ev, None, 1.0 / 60.0));
        assert!(!a.active());
        assert_eq!(wheel_sum(&ev), 0.0);
    }

    #[test]
    fn esc_while_the_middle_button_is_held_keeps_its_release_too() {
        let esc = Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], true);
        frame(&mut a, &ctx, vec![esc], true);
        assert!(!a.active());
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Primary, true, AT), press(PointerButton::Middle, false, AT)], true);
        assert!(matches!(seen[..], [Event::PointerButton { button: PointerButton::Primary, pressed: true, .. }]), "{seen:?}");
    }

    #[test]
    fn a_release_that_never_came_doesnt_take_the_next_click() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
        frame(&mut a, &ctx, vec![press(PointerButton::Primary, true, AT)], true);
        // その離す操作は別の window へ行きました。次のクリックはどちらの方向でも egui のものです。
        let seen = frame(&mut a, &ctx, vec![press(PointerButton::Primary, true, AT), press(PointerButton::Primary, false, AT)], true);
        assert_eq!(seen.iter().filter(|e| matches!(e, Event::PointerButton { .. })).count(), 2);
    }

    #[test]
    fn where_nothing_scrolls_the_paste_goes_on_where_it_clicked() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        let paste = Event::MiddleClickPaste { pos: AT, text: "x".into() };
        let away = AT + vec2(80.0, 0.0);
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), paste], false);
        frame(&mut a, &ctx, vec![Event::PointerMoved(away)], false);
        assert!(!a.active());
        // その間に再び移動しました。paste は依然としてクリックした場所へ送られます。
        let seen = frame(&mut a, &ctx, vec![Event::PointerMoved(away)], false);
        assert!(matches!(seen[..], [Event::PointerMoved(_), Event::PointerButton { pressed: true, .. }, Event::PointerMoved(_), Event::PointerMoved(p), Event::MiddleClickPaste { .. }] if p == AT), "{seen:?}");
        let seen = frame(&mut a, &ctx, vec![], false);
        assert!(matches!(seen[..], [Event::PointerMoved(p)] if p == away), "{seen:?}");
    }

    #[test]
    fn a_release_lost_to_another_window_doesnt_keep_it_from_starting() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
        frame(&mut a, &ctx, vec![press(PointerButton::Primary, true, AT), Event::WindowFocused(false)], true);
        frame(&mut a, &ctx, vec![Event::WindowFocused(true), press(PointerButton::Middle, true, AT)], true);
        assert!(a.active());
    }

    #[test]
    fn a_window_drag_doesnt_keep_the_left_button_down() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        let mut ev = vec![press(PointerButton::Primary, true, AT)];
        a.filter(&mut ev, None, 1.0 / 60.0);
        ctx.run_pass(egui::RawInput { events: ev, ..Default::default() }, |ctx| {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            a.after_frame(ctx);
        })
        .textures_delta
        .clear();
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], true);
        assert!(a.active());
    }

    #[test]
    fn a_release_that_comes_back_after_focus_still_stays_out() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT)], true);
        frame(&mut a, &ctx, vec![Event::WindowFocused(false)], true);
        assert!(!a.active());
        let seen = frame(&mut a, &ctx, vec![Event::WindowFocused(true), press(PointerButton::Primary, true, AT), press(PointerButton::Middle, false, AT)], true);
        assert!(!seen.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Middle, .. })), "{seen:?}");
    }

    #[test]
    fn the_esc_held_since_it_ended_doesnt_end_the_next() {
        let esc = Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
        frame(&mut a, &ctx, vec![esc.clone()], true);
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
        frame(&mut a, &ctx, vec![esc], true);
        assert!(a.active());
    }

    #[test]
    fn a_wheel_with_the_press_is_more_than_the_nudge() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        let wheel = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(0.0, 40.0), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: MouseWheelSource::Wheel };
        let mut ev = vec![wheel, press(PointerButton::Middle, true, AT)];
        a.filter(&mut ev, None, 1.0 / 60.0);
        a.tell(&ctx);
        assert!(!probing(&ctx));
        let mut ev = Vec::new();
        a.checked = true;
        a.filter(&mut ev, None, 1.0 / 60.0);
        a.tell(&ctx);
        assert!(probing(&ctx));
    }

    #[test]
    fn another_page_ends_it() {
        let mut a = Autoscroll { state: State::On { at: AT, held: true, moved: false }, ..Autoscroll::default() };
        a.cancel();
        assert!(!a.active());
        // まだ押されている中ボタンは認識されずに離されます。
        let mut ev = vec![press(PointerButton::Middle, false, AT)];
        a.filter(&mut ev, None, 1.0 / 60.0);
        assert!(!ev.iter().any(|e| matches!(e, Event::PointerButton { .. })));
    }

    #[test]
    fn the_volume_hears_none_of_its_scroll() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        let ours = |ctx: &egui::Context| ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("autoscroll-ours"))).unwrap_or(false);
        let mut ev = vec![press(PointerButton::Middle, true, AT)];
        a.filter(&mut ev, None, 1.0 / 60.0);
        a.tell(&ctx);
        assert!(ours(&ctx));
        a.state = State::On { at: AT, held: true, moved: false };
        a.checked = true;
        a.filter(&mut Vec::new(), None, 1.0 / 60.0);
        a.tell(&ctx);
        assert!(ours(&ctx) && !probing(&ctx));
        a.state = State::Off;
        a.filter(&mut Vec::new(), None, 1.0 / 60.0);
        a.tell(&ctx);
        assert!(!ours(&ctx));
    }

    #[test]
    fn the_wheel_waits_while_it_is_on() {
        let (mut a, ctx) = (Autoscroll::default(), egui::Context::default());
        frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
        let wheel = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(0.0, 40.0), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: MouseWheelSource::Wheel };
        let seen = frame(&mut a, &ctx, vec![wheel], true);
        assert_eq!(wheel_sum(&seen), 0.0);
    }

    #[test]
    fn smooth_scrolling_eases_into_the_speed_and_off_jumps_to_it() {
        let run = |smooth: bool| {
            let (mut a, ctx) = (Autoscroll { smooth, ..Default::default() }, egui::Context::default());
            frame(&mut a, &ctx, vec![press(PointerButton::Middle, true, AT), press(PointerButton::Middle, false, AT)], true);
            wheel_sum(&frame(&mut a, &ctx, vec![Event::PointerMoved(AT + vec2(0.0, 100.0))], true))
        };
        assert!(run(true).abs() < run(false).abs());
        assert!((run(false) + speed(100.0) / 60.0).abs() < 0.01);
    }
}
