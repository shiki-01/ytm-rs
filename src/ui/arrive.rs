//! ページ上に cascade 状に現れるもの: それぞれが少し下から fade in しながら現れ、
//! 前のものより少し遅れて現れる (shelf の card 群や list の row 群など)、group が
//! ページに初めて表示される際に再生される。ページへ遷移すると再び再生される。

use std::collections::HashMap;
use std::hash::Hash;

use egui::emath::TSTransform;
use egui::{Id, Rect, Shape, Ui, vec2};

use crate::theme;

/// 1つの item 自体の fade と、group 内の2つの item の開始間隔。[`theme::motion`] を
/// 適用する前の値で、app の通常速度で記述すると 0.56 s と 45 ms になる。
const FADE: f64 = 0.86;
const STEP: f64 = 0.07;
/// この数を超えた item は最後のものと一緒に現れる: 長い list がいつまでも現れ続けないようにする。
const MAX_SEQ: usize = 14;
/// theme の遅い fade は cascade を遅くするが、上限はこの値まで: shelf は2秒未満で
/// 落ち着く。
const SLOWEST: f64 = 1.5;

fn rise_id() -> Id {
    Id::unique("arrive-rise-enabled")
}

/// `item` 自体の小さな rise が、その fade に加えて再生されるかどうか。狭い window の page
/// transition (`pages::page`) は既にページ全体を横方向へ slide させるため、その item が同時に
/// 上昇すると、2つの別々の動きではなく斜めの動きに見える。そのため、再生中は fade のみとし、
/// これは無効化される。
pub fn set_rise(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(rise_id(), on));
}

fn rise_enabled(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(rise_id())).unwrap_or(true)
}

/// cascade が従う範囲での [`theme::motion`]: 遅い theme はまず上限で制限されるため、
/// Animation speed はそこからさらに短縮できる。
fn speed() -> f64 {
    let fast = f64::from(theme::anim_speed());
    (f64::from(theme::motion()) * fast).min(SLOWEST) / fast
}

/// ページへ最後に遷移してから、各 group が初めて表示された時刻。
#[derive(Clone, Default)]
struct Shown {
    page: f64,
    groups: HashMap<Id, f64>,
}

fn shown_id() -> Id {
    Id::unique("arrive-shown")
}

/// frame ごとに1回、ページの前に呼び出す: 遷移した時刻。新しい遷移ではすべての
/// group が最初からやり直しになる。
pub fn page(ctx: &egui::Context, changed: f64) {
    ctx.data_mut(|d| {
        let s = d.get_temp_mut_or_default::<Shown>(shown_id());
        if s.page != changed {
            *s = Shown { page: changed, groups: HashMap::new() };
        }
    });
}

/// `ui` の cursor 位置に layout されようとしている item の group: 初めて表示範囲に入った時刻を返し、
/// まだ入っていない場合は None を返す (画面外に layout されたものは現れたとは見なされない)。
pub fn group(ui: &Ui, key: impl Hash + std::fmt::Debug) -> Option<f64> {
    // Off の場合: 何も現れず、そのままそこにある。
    if crate::theme::anim_off() {
        return None;
    }
    let id = Id::unique("arrive").with(key);
    let at = ui.ctx().data(|d| d.get_temp::<Shown>(shown_id()).and_then(|s| s.groups.get(&id).copied()));
    if at.is_some() {
        return at;
    }
    let top = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width().max(1.0), 24.0));
    if !ui.is_rect_visible(top) {
        return None;
    }
    let now = ui.input(|i| i.time);
    ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Shown>(shown_id()).groups.insert(id, now));
    Some(now)
}

/// `since` に表示された group の item `seq` がどれだけ進んだか。0 から 1 の範囲。
fn progress(since: f64, seq: usize, now: f64) -> f32 {
    let k = speed();
    let delay = seq.min(MAX_SEQ) as f64 * STEP * k;
    ((now - since - delay) / (FADE * k)).clamp(0.0, 1.0) as f32
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `ease-out-quint`: 早い段階で大部分まで進み、その後落ち着く。
fn ease_out_quint(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(5)
}

/// `since` に表示された group ( [`group`] から取得) の item `seq` を、現れる状態で layout する: `rise`
/// point 下から現れ、動きより少し遅れて fade in するため、完全に現れる前に落ち着く。動くのは
/// 描画されるもののみで、layout 上の位置は即座に確保される。
pub fn item<R>(ui: &mut Ui, since: Option<f64>, seq: usize, rise: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let Some(since) = since else { return add(ui) };
    let p = progress(since, seq, ui.input(|i| i.time));
    // 現れているかどうかによらず、`ui` 自体の中で layout する: widget は id を保持するため、現れる途中で
    // 始まった press でも click として扱われ、開いた menu は開いたままになり、折り返される
    // row も折り返される (child ui を使うと row 全体が1行に残ってしまう)。
    if p >= 1.0 {
        return add(ui);
    }
    ui.ctx().request_repaint();
    let layer = ui.layer_id();
    let start = ui.painter().add(Shape::Noop);
    let dy = if rise_enabled(ui.ctx()) { rise * (1.0 - ease_out_quint(p)) } else { 0.0 };
    // shape を下へ動かすと clip も一緒に動く: 描画が下がる分だけ上側を clip することで、
    // clip は元の位置に戻り、ページの外には何も表示されない。
    let (clip, opacity) = (ui.clip_rect(), ui.opacity());
    ui.set_clip_rect(clip.translate(vec2(0.0, -dy)));
    ui.multiply_opacity(smoothstep(0.0, 0.85, p));
    let out = add(ui);
    ui.set_clip_rect(clip);
    ui.set_opacity(opacity);
    if dy > 0.0 {
        ui.ctx().graphics_mut(|g| {
            let list = g.entry(layer);
            let end = list.next_idx();
            list.transform_range(start, end, TSTransform::from_translation(vec2(0.0, dy)));
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_start_one_after_another_and_stop_at_the_cap() {
        let k = speed();
        assert_eq!(progress(0.0, 0, 0.0), 0.0);
        assert!(progress(0.0, 0, STEP * k) > 0.0);
        assert_eq!(progress(0.0, 1, STEP * k), 0.0);
        assert_eq!(progress(0.0, 0, FADE * k), 1.0);
        // 20番目は14番目と一緒に開始する。
        assert_eq!(progress(0.0, 20, 1.0), progress(0.0, MAX_SEQ, 1.0));
    }

    #[test]
    fn a_wrapped_row_of_items_wraps_as_they_arrive_and_once_they_have() {
        let k = speed();
        for time in [0.1, FADE * k * 0.5, 10.0] {
            let ctx = egui::Context::default();
            let mut rects = Vec::new();
            let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, 2000.0))), time: Some(time), ..Default::default() };
            ctx.run_ui(raw, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(20.0, 22.0);
                    for i in 0..12 {
                        rects.push(item(ui, Some(0.0), i, 16.0, |ui| ui.allocate_exact_size(vec2(180.0, 238.0), egui::Sense::click()).0));
                    }
                });
            })
            .textures_delta
            .clear();
            assert!(rects.iter().all(|r| r.right() <= 600.0), "at {time}: past the edge: {rects:?}");
            let rows = rects.iter().map(|r| r.top() as i32).collect::<std::collections::BTreeSet<_>>();
            assert_eq!(rows.len(), 4, "at {time}: three to a row, four rows: {rects:?}");
        }
    }

    #[test]
    fn a_press_as_it_arrives_clicks_once_it_has() {
        use egui::{Event, Modifiers, PointerButton, RawInput, pos2};
        let ctx = egui::Context::default();
        let button = std::cell::Cell::new(Rect::NOTHING);
        let clicked = std::cell::Cell::new(false);
        let frame = |time: f64, events: Vec<Event>| {
            let raw = RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))), time: Some(time), events, ..Default::default() };
            ctx.run_ui(raw, |ui| {
                let r = item(ui, Some(0.0), 0, 20.0, |ui| ui.button("Open"));
                button.set(r.rect);
                clicked.set(clicked.get() || r.clicked());
            })
            .textures_delta
            .clear();
        };
        let k = speed();
        frame(0.0, vec![]);
        let at = button.get().center();
        let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        // 途中で press し、完全に現れた直後に離す。
        frame(FADE * k * 0.6, vec![Event::PointerMoved(at), press(true)]);
        frame(FADE * k * 0.6 + 0.1, vec![Event::PointerMoved(at)]);
        frame(FADE * k + 0.05, vec![press(false)]);
        frame(FADE * k + 0.1, vec![]);
        assert!(clicked.get(), "the press at {:?} was lost (button at {:?})", pos2(at.x, at.y), button.get());
    }
}
