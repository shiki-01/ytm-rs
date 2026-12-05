//! seek bar 上の mouse wheel は seek し、volume 上では volume を設定するのと同様に、
//! ← と → もそうする。
//!
//! 指している seek bar は、smooth scrolling が見る前にその frame の wheel events を取得し、
//! その下では何も scroll せず、touchpad の flick による coast で seek することもない。
//! 表示位置は dragging 中と同様に即座に動き、seek 自体は wheel が静止した時点で
//! 実行されるため、速い回転でも数十回ではなく1回の seek になる (HLS や MP3 の seek には時間がかかる)。
//! 表示位置は playback がそこに到達するまで保持され、さらに回すとそこから続く。

use egui::{Event, MouseWheelSource, MouseWheelUnit, Pos2, Rect};

use super::wheel::{NOTCH_PX, PAUSE, TOUCHPAD_SCALE};
use super::{Action, App};

/// wheel の1 notch または arrow key で seek する量 (秒): YouTube の arrow-key step。1行を聞き直すのに十分で、
/// 10 notch でほぼ1分進む。
const STEP: f32 = 5.0;
/// touchpad の1 notch あたりの points: page を1 notch scroll する swipe で1 step seek する。
const NOTCH_PT: f32 = NOTCH_PX / TOUCHPAD_SCALE;
/// これ未満の touchpad の drift では何も動かない (秒)。
const MIN: f32 = 1.0;
/// seek が実行されるまでに wheel が静止する時間 (秒)。
const SETTLE: f64 = 0.3;
/// 表示位置が seek の到達を待ってから諦めるまでの時間 (秒)。
const HOLD: f64 = 2.0;
/// playback が到達したとみなす近さ (秒)。
const NEAR: f32 = 1.0;
/// wheel が end の手前で止まる距離 (秒): 最後まで seek すると曲が終了してしまうため、
/// end 付近での余分な1 notch でそうならないようにする。
const END: f32 = 1.0;

pub(super) struct SeekWheel {
    /// 指している seek bar (前 frame、描画時に設定)。
    over: Option<Rect>,
    /// 回した秒数のうち、まだ位置を動かしていない分 ([`MIN`] 未満)。
    secs: f32,
    /// seek 先。playback が到達するまで表示される。およびその曲。
    target: Option<f32>,
    song: Option<String>,
    /// seek が実行された時刻 (実行済みの場合)。
    sent: Option<f64>,
    /// wheel が最後に回った時刻、および最後に丸1 notch 回った時刻。
    last: f64,
    notched: f64,
}

impl Default for SeekWheel {
    fn default() -> Self {
        Self { over: None, secs: 0.0, target: None, song: None, sent: None, last: f64::NEG_INFINITY, notched: f64::NEG_INFINITY }
    }
}

impl SeekWheel {
    /// 描画された seek bar: 指していると、その上の wheel で次 frame に seek する。
    pub(super) fn hover(&mut self, resp: &egui::Response) {
        if resp.hovered() {
            self.over = Some(self.over.map_or(resp.interact_rect, |r| r.union(resp.interact_rect)));
        }
    }

    /// 表示すべき位置があるかどうか: seek 中の位置、または seek 予定の位置。
    pub(super) fn seeking(&self) -> bool {
        self.target.is_some()
    }

    /// 前 frame に指していた seek bar 上の wheel events を、1 frame 分の
    /// `events` から取り除き、`time` 時点で、pointer の開始位置を `pointer` として、target を `pos` から
    /// `0..=total` の範囲内、end の手前まで動かす (秒)。Ctrl+wheel の zoom は残す。何か取得したかを返す。
    fn take(&mut self, events: &mut Vec<Event>, time: f64, mut pointer: Option<Pos2>, pos: f32, total: f32) -> bool {
        let Some(over) = self.over.take().filter(|_| total > 0.0) else { return false };
        // frame 内のどこかに notch があれば、その events の順序によらず wheel のものとする。
        if events.iter().any(|e| matches!(e, Event::MouseWheel { unit: MouseWheelUnit::Line | MouseWheelUnit::Page, modifiers, .. } if !(modifiers.command || modifiers.ctrl))) {
            self.notched = time;
        }
        // 静止した回転による drift は消え、次の回転には加算されない。
        if time - self.last >= SETTLE {
            self.secs = 0.0;
        }
        let (before, mut turned) = (events.len(), false);
        events.retain(|e| {
            match e {
                Event::PointerMoved(p) => pointer = Some(*p),
                Event::PointerGone => pointer = None,
                _ => {}
            }
            let Event::MouseWheel { unit, delta, modifiers, source, .. } = e else { return true };
            if modifiers.command || modifiers.ctrl || !pointer.is_some_and(|p| over.contains(p)) {
                return true;
            }
            // macOS の flick 後の coast: bar の下では何も scroll せず、何も seek しない。
            if *source == MouseWheelSource::Momentum {
                return false;
            }
            let secs = STEP
                * match unit {
                    MouseWheelUnit::Line | MouseWheelUnit::Page => delta.y,
                    // 高解像度 wheel の部分 notch は、完全な notch の間にあるもの (次を参照
                    // `wheel::Glide`): notch は既に数えられている。
                    MouseWheelUnit::Point if time - self.notched <= PAUSE => 0.0,
                    MouseWheelUnit::Point => delta.y / NOTCH_PT,
                };
            // 横方向の swipe では何も回らない。
            if secs != 0.0 {
                self.secs += secs;
                turned = true;
            }
            false
        });
        if turned {
            self.last = time;
            // 送信済みの seek からさらに回す場合も、drift より大きな量が必要である。
            if (self.target.is_some() && self.sent.is_none()) || self.secs.abs() >= MIN {
                let secs = std::mem::take(&mut self.secs);
                self.shift(secs, pos, total);
            }
        }
        events.len() != before
    }

    /// target を現在位置、または `pos` から `secs` だけ進めたもの。`0..=total` の範囲内、end の手前まで。
    fn shift(&mut self, secs: f32, pos: f32, total: f32) {
        let from = self.target.unwrap_or(pos);
        // 既に end から `END` 以内にある場合、前進はどこにも行かない (後退は引き続き動作する)。
        let last = (total - END).max(from.min(total));
        let t = (from + secs).clamp(0.0, last);
        // end では、既に送信済みのそこへの seek は再送されず、現在の playback 位置への seek も
        // 送信されない。
        if self.target != Some(t) && (self.target.is_some() || t != pos) {
            (self.target, self.sent) = (Some(t), None);
        }
    }

    /// ← または → (`back`) を `time` に押下。playback は `total` のうち `pos` の位置。seek が進行中でない
    /// 押下では即座に seek し、seek 先を返す。key の長押しによる repeat や、seek 進行中の
    /// 押下では target を動かし、wheel と同様に key が静止した時点で seek する。
    fn key(&mut self, back: bool, repeat: bool, time: f64, pos: f32, total: f32) -> Option<f32> {
        if total <= 0.0 {
            return None;
        }
        let idle = self.target.is_none();
        self.last = time;
        self.shift(if back { -STEP } else { STEP }, pos, total);
        if idle && !repeat && self.target.is_some() {
            self.sent = Some(time);
            return self.target;
        }
        None
    }

    /// wheel が `time` に静止した後に seek する target。動かすには小さすぎる drift は
    /// 破棄される。
    fn settled(&mut self, time: f64) -> Option<f32> {
        if self.sent.is_some() || time - self.last < SETTLE {
            return None;
        }
        self.secs = 0.0;
        self.sent = self.target.map(|_| time);
        self.target
    }

    /// 送信済みの seek が到達したかどうか。`time` 時点で playback が `pos` にあるか、または諦めたか。
    fn landed(&self, time: f64, pos: f32) -> bool {
        self.sent.is_some_and(|sent| self.target.is_some_and(|t| (pos - t).abs() < NEAR) || time - sent >= HOLD)
    }

    /// wheel が静止したとみなされるまで、または seek が到達したとみなされるまでの時間 (秒)。
    fn wait(&self, time: f64) -> Option<f32> {
        let until = match self.sent {
            Some(sent) => sent + HOLD,
            None if self.target.is_some() || self.secs != 0.0 => self.last + SETTLE,
            None => return None,
        };
        Some((until - time).max(0.0) as f32)
    }

    /// 他の何かが表示位置を動かしたかどうか (`shown`: drag、click)、または
    /// target の下で曲が変わったかどうか。
    fn stale(&self, shown: Option<f32>, song: Option<&str>) -> bool {
        self.target.is_some_and(|t| shown != Some(t) || self.song.as_deref() != song)
    }

    fn reset(&mut self) {
        (self.target, self.secs, self.sent) = (None, 0.0, None);
    }
}

impl App {
    fn seek_length(&self) -> f32 {
        let status = &self.audio.status;
        status.duration().map(|d| d.as_secs_f32()).or(self.current().and_then(|t| t.duration).map(|d| d as f32)).unwrap_or(0.0)
    }

    /// target は破棄される。表示位置がまだそのものであれば、playback の位置に戻る。
    fn seek_wheel_drop(&mut self) {
        if self.seek_drag == self.seek_wheel.target {
            self.seek_drag = None;
        }
        self.seek_wheel.reset();
    }

    /// target。ただし、他の何かが表示位置を動かした場合や曲が変わった場合を除く。
    fn seek_wheel_keep(&mut self) {
        let song = self.current_id().map(str::to_owned);
        if self.seek_wheel.stale(self.seek_drag, song.as_deref()) {
            self.seek_wheel_drop();
        }
        self.seek_wheel.song = song;
    }

    /// `at` への seek (秒): wheel 以外によるもの (Previous で先頭に戻る、
    /// jam guest によるもの) は wheel の seek を終了させる。
    pub(super) fn seek_wheel_seeked(&mut self, at: f32) {
        if self.seek_wheel.target.is_some_and(|t| (t - at).abs() > 0.01) {
            self.seek_wheel_drop();
        }
    }

    /// frame の前: seek bar 上の wheel で表示位置を動かす。button が
    /// 押されている間 (drag 中) は、wheel はそこで何もしない。
    pub(super) fn seek_by_wheel(&mut self, ctx: &egui::Context, events: &mut Vec<Event>, time: f64) {
        self.seek_wheel_keep();
        let total = self.seek_length();
        let pos = self.seek_drag.unwrap_or(self.audio.status.position_smooth().as_secs_f32()).min(total.max(0.0));
        let (down, pointer) = ctx.input(|i| (i.pointer.any_down(), i.pointer.latest_pos()));
        // host が control を与えていない jam guest に対しても同様: bar が動いても、host が拒否すると
        // 元に戻ってしまうため。
        if down || self.jam.guest_without_control() {
            self.seek_wheel.over = None;
        }
        if self.seek_wheel.take(events, time, pointer, pos, total) {
            // その下で coast している page も scroll し続けない。
            self.wheel.stop_coast();
            if self.seek_wheel.target.is_some() {
                self.seek_drag = self.seek_wheel.target;
            }
        }
    }

    /// ← または → の押下 (`back`)、`repeat` の場合は長押し: 5秒戻るか進む。何も再生されていない、
    /// live stream、または長さがまだ不明な場合は行き先がなく、再生し終えた queue も同様である
    /// (player は停止しており、seek は破棄される)。
    pub(super) fn seek_by_key(&mut self, ctx: &egui::Context, back: bool, repeat: bool) {
        // seek bar 上の drag が位置を保持する。wheel からの場合と同様である。
        let (down, time) = ctx.input(|i| (i.pointer.any_down(), i.time));
        let played_out = self.ended && self.resume_at.is_none();
        if self.current().is_none() || played_out || down || self.jam.guest_without_control() {
            return;
        }
        let total = self.seek_length();
        let pos = self.seek_drag.unwrap_or(self.audio.status.position_smooth().as_secs_f32()).min(total.max(0.0));
        let now = self.seek_wheel.key(back, repeat, time, pos, total);
        if self.seek_wheel.target.is_some() {
            self.seek_drag = self.seek_wheel.target;
        }
        if let Some(t) = now {
            self.apply(Action::Seek(t));
        }
        // seek の実行、または表示位置の復帰は、次 frame の `seek_wheel_rest` から行われる。
        ctx.request_repaint();
    }

    /// frame 内で、actions と jam の通知の後 (それらで変わった曲には seek しない):
    /// wheel が静止した時点で seek し、表示位置は playback が到達したらその位置に戻る。
    /// 到達後の処理。
    pub(super) fn seek_wheel_rest(&mut self, ctx: &egui::Context, now: f64) {
        self.seek_wheel_keep();
        if let Some(t) = self.seek_wheel.settled(now) {
            self.apply(Action::Seek(t));
        }
        if self.seek_wheel.landed(now, self.audio.status.position_smooth().as_secs_f32()) {
            self.seek_wheel_drop();
        }
        if let Some(wait) = self.seek_wheel.wait(now) {
            ctx.request_repaint_after_secs(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, TouchPhase, pos2, vec2};

    const BAR: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(100.0, 10.0) };
    const IN: Option<Pos2> = Some(pos2(50.0, 5.0));

    fn wheel(unit: MouseWheelUnit, y: f32) -> Event {
        Event::MouseWheel { unit, delta: vec2(0.0, y), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: MouseWheelSource::Unknown }
    }

    fn notch(n: f32) -> Event {
        wheel(MouseWheelUnit::Line, n)
    }

    /// 200秒の曲の `pos` における seek bar 上の1 frame。target を返す。
    fn turn(w: &mut SeekWheel, mut events: Vec<Event>, time: f64, pos: f32) -> Option<f32> {
        w.over = Some(BAR);
        assert!(w.take(&mut events, time, IN, pos, 200.0));
        assert!(events.is_empty(), "{events:?}");
        w.target
    }

    #[test]
    fn notches_seek_a_step_each_and_settle_once() {
        let mut w = SeekWheel::default();
        assert_eq!(turn(&mut w, vec![notch(1.0)], 1.0, 60.0), Some(65.0));
        // 表示位置は現在 target であり、次の notch はそこから進む。
        assert_eq!(turn(&mut w, vec![notch(1.0), notch(1.0)], 1.1, 65.0), Some(75.0));
        assert_eq!(turn(&mut w, vec![notch(-1.0)], 1.2, 75.0), Some(70.0));
        assert_eq!(w.settled(1.2 + SETTLE - 0.01), None);
        assert_eq!(w.wait(1.3), Some((SETTLE - 0.1) as f32));
        assert_eq!(w.settled(1.2 + SETTLE), Some(70.0));
        assert_eq!(w.settled(5.0), None);
    }

    #[test]
    fn the_position_shown_waits_for_the_seek_to_land() {
        let mut w = SeekWheel::default();
        turn(&mut w, vec![notch(1.0)], 1.0, 60.0);
        assert_eq!(w.settled(2.0), Some(65.0));
        // 遅い seek で playback がまだ元の位置にある場合: 次の回転は target から進む。
        assert!(!w.landed(2.5, 60.0));
        assert_eq!(turn(&mut w, vec![notch(1.0)], 2.5, 65.0), Some(70.0));
        assert!(!w.landed(5.0, 60.0));
        assert_eq!(w.settled(5.0), Some(70.0));
        assert!(w.landed(5.1, 70.2));
        // または、到達しない場合。
        assert!(!w.landed(5.0 + HOLD - 0.01, 60.0));
        assert_eq!(w.wait(5.0 + HOLD - 0.5), Some(0.5));
        assert!(w.landed(5.0 + HOLD, 60.0));
    }

    #[test]
    fn a_touchpad_seeks_in_proportion_past_its_drift() {
        let mut w = SeekWheel::default();
        // Windows touchpad の小数 lines、1回に notch の10分の1: 何も起きない
        // 1秒分に達するまで。その後はすべて反映される。
        assert_eq!(turn(&mut w, vec![notch(0.1)], 1.0, 60.0), None);
        assert_eq!(turn(&mut w, vec![notch(0.1)], 1.02, 60.0), Some(61.0));
        assert_eq!(turn(&mut w, vec![notch(0.1)], 1.04, 61.0), Some(61.5));
        // 他の場所での points、1 notch 分の scroll が1 step 分である。
        let mut w = SeekWheel::default();
        let t = turn(&mut w, vec![wheel(MouseWheelUnit::Point, -2.0 * NOTCH_PT)], 1.0, 60.0).unwrap();
        assert!((t - 50.0).abs() < 1e-3, "{t}");
    }

    #[test]
    fn drift_too_small_to_move_is_dropped() {
        let mut w = SeekWheel::default();
        assert_eq!(turn(&mut w, vec![notch(0.1)], 1.0, 60.0), None);
        assert!(w.wait(1.0).is_some());
        assert_eq!(w.settled(1.0 + SETTLE), None);
        assert_eq!(w.wait(1.0 + SETTLE), None);
        assert_eq!(turn(&mut w, vec![notch(0.1)], 5.0, 60.0), None);
    }

    #[test]
    fn a_macos_coast_seeks_nothing_and_scrolls_nothing() {
        let mut w = SeekWheel::default();
        let coast = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(0.0, 40.0), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: MouseWheelSource::Momentum };
        assert_eq!(turn(&mut w, vec![coast], 1.0, 60.0), None);
        assert_eq!(w.wait(1.0), None);
    }

    #[test]
    fn it_stops_at_the_start_and_the_end() {
        let mut w = SeekWheel::default();
        assert_eq!(turn(&mut w, vec![notch(-3.0)], 1.0, 4.0), Some(0.0));
        let mut w = SeekWheel::default();
        // end の1秒手前であり、曲は終了しない。
        assert_eq!(turn(&mut w, vec![notch(10.0)], 1.0, 190.0), Some(199.0));
        // そこから戻る場合はそこからであり、それを超えた位置からではない。
        assert_eq!(turn(&mut w, vec![notch(-1.0)], 1.1, 199.0), Some(194.0));
    }

    #[test]
    fn in_the_last_second_onward_goes_nowhere() {
        let mut w = SeekWheel::default();
        assert_eq!(turn(&mut w, vec![notch(1.0)], 1.0, 199.5), None);
        assert_eq!(w.wait(1.0 + SETTLE), None);
        assert_eq!(w.settled(1.0 + SETTLE), None);
        assert_eq!(turn(&mut w, vec![notch(-1.0)], 2.0, 199.5), Some(194.5));
    }

    #[test]
    fn a_high_res_wheels_part_notches_dont_count_twice() {
        let mut w = SeekWheel::default();
        // その frame 内の notch より先行する部分 notch、その後の回転中の notch。
        assert_eq!(turn(&mut w, vec![wheel(MouseWheelUnit::Point, 1.25), notch(1.0)], 1.0, 60.0), Some(65.0));
        assert_eq!(turn(&mut w, vec![wheel(MouseWheelUnit::Point, 1.25)], 1.1, 65.0), Some(65.0));
    }

    #[test]
    fn the_wheel_scrolls_on_elsewhere_or_without_a_length() {
        let mut w = SeekWheel::default();
        let mut events = vec![notch(1.0)];
        assert!(!w.take(&mut events, 1.0, IN, 60.0, 200.0));
        assert_eq!(events.len(), 1);
        // live stream、または長さがまだ不明な場合。
        w.over = Some(BAR);
        assert!(!w.take(&mut events, 1.0, IN, 0.0, 0.0));
        assert_eq!(events.len(), 1);
        // 指していることは次 frame についてのみ有効である。
        assert_eq!(w.over, None);
    }

    #[test]
    fn the_pointer_moving_off_the_bar_takes_the_wheel_with_it() {
        let mut w = SeekWheel { over: Some(BAR), ..SeekWheel::default() };
        let mut events = vec![notch(1.0), Event::PointerMoved(pos2(50.0, 40.0)), notch(1.0), Event::PointerGone, notch(1.0)];
        assert!(w.take(&mut events, 1.0, IN, 60.0, 200.0));
        assert_eq!(events.len(), 4);
        assert_eq!(w.target, Some(65.0));
        // 既に外れている場合。
        let mut w = SeekWheel { over: Some(BAR), ..SeekWheel::default() };
        let mut events = vec![notch(1.0)];
        assert!(!w.take(&mut events, 1.0, Some(pos2(50.0, 40.0)), 60.0, 200.0));
    }

    #[test]
    fn zooming_passes_through() {
        let mut w = SeekWheel { over: Some(BAR), ..SeekWheel::default() };
        let zoom = Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, 1.0), phase: TouchPhase::Move, modifiers: Modifiers::CTRL, source: MouseWheelSource::Wheel };
        let mut events = vec![zoom.clone()];
        assert!(!w.take(&mut events, 1.0, IN, 60.0, 200.0));
        assert_eq!(events, vec![zoom]);
        assert_eq!(w.target, None);
    }

    #[test]
    fn something_else_moving_the_bar_or_a_new_song_makes_it_stale() {
        let mut w = SeekWheel { song: Some("a".into()), ..SeekWheel::default() };
        assert!(!w.stale(None, Some("b")));
        turn(&mut w, vec![notch(1.0)], 1.0, 60.0);
        assert!(!w.stale(Some(65.0), Some("a")));
        // drag、それを消す click、別の曲。
        assert!(w.stale(Some(30.0), Some("a")));
        assert!(w.stale(None, Some("a")));
        assert!(w.stale(Some(65.0), Some("b")));
    }

    #[test]
    fn nothing_turned_sends_nothing_again() {
        let mut w = SeekWheel::default();
        turn(&mut w, vec![notch(1.0)], 1.0, 60.0);
        assert_eq!(w.settled(2.0), Some(65.0));
        // 横方向の swipe、次に touchpad の drift。seek が到達する間。
        let sideways = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(30.0, 0.0), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: MouseWheelSource::Unknown };
        assert_eq!(turn(&mut w, vec![sideways], 2.1, 65.0), Some(65.0));
        assert_eq!(turn(&mut w, vec![notch(0.1)], 2.2, 65.0), Some(65.0));
        assert_eq!(w.settled(3.0), None);
        // drift より大きな量は target から進む。
        assert_eq!(turn(&mut w, vec![notch(0.1)], 2.3, 65.0), Some(66.0));
        assert_eq!(w.settled(3.0), Some(66.0));
        // 間隔を空けた drift は合算されない。
        assert_eq!(turn(&mut w, vec![notch(0.1)], 3.1, 66.0), Some(66.0));
        assert_eq!(turn(&mut w, vec![notch(0.1)], 4.1, 66.0), Some(66.0));
        assert_eq!(w.settled(5.0), None);
    }

    #[test]
    fn an_arrow_key_seeks_a_step_at_once() {
        let mut w = SeekWheel::default();
        assert_eq!(w.key(false, false, 1.0, 60.0, 200.0), Some(65.0));
        // 既に送信済み: 静止しても再送されない。
        assert_eq!(w.settled(2.0), None);
        assert!(w.landed(2.0, 65.1));
        w.reset();
        assert_eq!(w.key(true, false, 3.0, 65.0, 200.0), Some(60.0));
    }

    #[test]
    fn a_held_arrow_key_seeks_once_it_rests() {
        let mut w = SeekWheel::default();
        assert_eq!(w.key(false, false, 1.0, 60.0, 200.0), Some(65.0));
        // repeat により target は前回から動き、停止するまで何も送信されない。
        for (n, time) in [1.5, 1.53, 1.56].into_iter().enumerate() {
            assert_eq!(w.key(false, true, time, 60.0, 200.0), None);
            assert_eq!(w.target, Some(65.0 + 5.0 * (n + 1) as f32));
        }
        assert_eq!(w.settled(1.56 + SETTLE - 0.01), None);
        assert_eq!(w.settled(1.56 + SETTLE), Some(80.0));
        // seek 進行中の素早い押下も同様に合算される。
        assert_eq!(w.key(true, false, 2.0, 60.0, 200.0), None);
        assert_eq!(w.key(true, false, 2.25, 60.0, 200.0), None);
        assert_eq!(w.settled(2.25 + SETTLE - 0.01), None);
        assert_eq!(w.settled(2.6), Some(70.0));
    }

    #[test]
    fn arrow_keys_stop_at_the_start_and_short_of_the_end() {
        let mut w = SeekWheel::default();
        assert_eq!(w.key(true, false, 1.0, 3.0, 200.0), Some(0.0));
        let mut w = SeekWheel::default();
        assert_eq!(w.key(false, false, 1.0, 197.0, 200.0), Some(199.0));
        // 先頭、または最後の1秒では、進む方向にはどこにも行かない。
        let mut w = SeekWheel::default();
        assert_eq!(w.key(true, false, 1.0, 0.0, 200.0), None);
        assert_eq!(w.key(false, false, 1.0, 199.5, 200.0), None);
        assert_eq!(w.wait(1.0), None);
        // end まで長押し: そこへの seek は1回のみ。
        let mut w = SeekWheel::default();
        assert_eq!(w.key(false, false, 1.0, 190.0, 200.0), Some(195.0));
        assert_eq!(w.key(false, true, 1.5, 190.0, 200.0), None);
        assert_eq!(w.key(false, true, 1.53, 190.0, 200.0), None);
        assert_eq!(w.target, Some(199.0));
        assert_eq!(w.settled(2.0), Some(199.0));
        assert_eq!(w.key(false, true, 2.1, 195.0, 200.0), None);
        assert_eq!(w.settled(3.0), None);
    }

    #[test]
    fn arrow_keys_do_nothing_without_a_length() {
        let mut w = SeekWheel::default();
        assert_eq!(w.key(false, false, 1.0, 0.0, 0.0), None);
        assert_eq!(w.target, None);
        assert_eq!(w.wait(1.0), None);
    }

    #[test]
    fn past_the_end_a_seek_sent_there_isnt_sent_again() {
        let mut w = SeekWheel::default();
        turn(&mut w, vec![notch(3.0)], 1.0, 190.0);
        assert_eq!(w.settled(2.0), Some(199.0));
        assert_eq!(turn(&mut w, vec![notch(1.0)], 2.1, 199.0), Some(199.0));
        assert_eq!(w.settled(3.0), None);
    }
}
