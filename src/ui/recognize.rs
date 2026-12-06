//! "Recognize song": mini player のような card で、聴き取り中と、見つけた内容を
//! しばらく表示する。app が前面にある間は app の上、player bar の上に表示し、それ以外は
//! 他の window より上に保たれる専用の小さな window に表示する (曲は別の
//! app や game で再生されている可能性が高い)。聴き取るために自前の再生を一時停止した場合、見つけた内容が
//! 代わりに再生される。

use std::time::Duration;

use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2};

use super::widgets::{self, icon_at, named, paint_cover};
use super::{Action, App, Page, mini, shell};
use crate::audio::AudioCmd;
use crate::model::Track;
use crate::recognize::{BARS, Phase, Problem};
use crate::theme::{self, icon};

/// 自前の pause が fade out する時間 (200 ms) と出力の遅延: 録音する価値はない。
const PAUSE_SETTLES: Duration = Duration::from_millis(400);
/// 回答を表示し続ける時間 (秒) (pointer が上に乗っている間はより長く)。
const HOLD: f64 = 8.0;
/// Play または Add to playlist の後: pointer の有無にかかわらずこの時間表示し、その後 fade する。
const ACTED_HOLD: f64 = 3.0;
/// fade out の時間 (秒)。
const FADE: f64 = 0.4;
/// mini player の strip。
const SIZE: Vec2 = mini::SIZE;
/// screen の隅から、および mini player からの距離。
const MARGIN: f32 = 16.0;
/// app 上での card の角 (専用 window の角は system のもの)。
const RADIUS: f32 = 12.0;
/// player bar と inline card の間隔で、toast の余白に合わせる。
const BAR_GAP: f32 = 12.0;

#[derive(Default)]
pub(super) struct Recognizing {
    /// それ越しに聴き取るために一時停止した、自前の再生。
    paused: Option<Paused>,
    /// 回答が来た時刻 (egui の時刻)。
    answered: Option<f64>,
    /// pointer が card の上にある: 表示し続ける。
    hovered: bool,
    /// Play または Add to playlist が click された時刻: 少し後に fade して消える。
    acted: Option<f64>,
    /// 描画される bar: 一気に上がり、ゆっくり下がる。
    bars: [f32; BARS],
    /// 前 frame で app が前面にあったか: 戻ってくると回答を片付ける。
    front: bool,
}

struct Paused {
    id: String,
    /// player が停止済み: それ以降の再再生は user の操作によるもの。
    settled: bool,
}

/// 聴き取りを開始する。その間、自前の再生は一時停止し、他の app を聴き取れるようにする。ただし
/// jam 中は行わない (全員を一時停止してしまうため)。
pub(super) fn start(app: &mut App) {
    if app.recognize.busy() {
        return;
    }
    // frame が進む前に cancel して再開した場合: 依然として自前のもので、一時停止中。
    let kept = app.recognizing.paused.take().filter(|p| app.current_id() == Some(p.id.as_str()));
    let pause = kept.is_none() && app.playing() && !app.jam.active();
    let settling = pause || kept.as_ref().is_some_and(|p| !p.settled);
    app.recognizing = Recognizing { paused: kept, ..Default::default() };
    let skip = if settling { PAUSE_SETTLES } else { Duration::ZERO };
    if !app.recognize.start(&app.backend, skip) {
        return;
    }
    if let Some(id) = app.current_id().filter(|_| pause) {
        app.recognizing.paused = Some(Paused { id: id.to_owned(), settled: false });
        app.audio.send(AudioCmd::Pause);
    }
}

/// shortcut、tray の項目、search box の button: 開始するか、進行中のものを
/// 停止する。
pub(super) fn toggle(app: &mut App) {
    if app.recognize.busy() {
        app.recognize.close();
    } else {
        start(app);
    }
}

/// frame ごとに1回、描画されるか否かにかかわらず (window が tray にある場合もある) 実行する: 回答を受け取り、
/// 十分な時間表示したら片付ける。
pub(super) fn tick(app: &mut App, ctx: &egui::Context) {
    let Some(phase) = app.recognize.phase() else {
        // 聴き取り中に cancel された場合: 残したまま一時停止中なら (または
        // pause がまだ完了していない場合: これはその後に来る) 自前の曲に戻す。
        if app.recognizing.paused.take().is_some_and(|p| app.current_id() == Some(p.id.as_str()) && (!p.settled || !app.playing())) {
            app.audio.send(AudioCmd::Resume);
        }
        app.recognizing.answered = None;
        app.recognizing.acted = None;
        return;
    };
    // card の window は、app が tray にある場合や最小化されている場合も表示される。
    ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
    ctx.request_repaint_after(Duration::from_millis(250));
    let (now, dt) = ctx.input(|i| (i.time, i.stable_dt.min(0.1)));
    // 別の曲、または pause が落ち着いた後に自前の曲が再び再生される場合: user の操作によるもの。
    let (playing, changed) = (app.playing(), app.recognizing.paused.as_ref().is_some_and(|p| app.current_id() != Some(p.id.as_str())));
    let heard = if matches!(phase, Phase::Listening { .. }) { app.recognize.bars() } else { [0.0; BARS] };
    // 開いた search が表示される場所: mini player ではない。
    let front = in_app(app, ctx);
    let r = &mut app.recognizing;
    let back = front && !std::mem::replace(&mut r.front, front);
    let fall = 1.0 - (-dt * 6.0).exp();
    for (shown, heard) in r.bars.iter_mut().zip(heard) {
        *shown = if heard > *shown { heard } else { *shown - (*shown - heard) * fall };
    }
    if let Some(p) = &mut r.paused {
        if changed || (p.settled && playing) {
            r.paused = None;
        } else if !playing {
            p.settled = true;
        }
    }
    match r.answered {
        _ if matches!(phase, Phase::Listening { .. } | Phase::Identifying) => {}
        None => answer(app, phase, now),
        // 再生または追加された場合: picker のために app が前面に出るか否かにかかわらず、fade したら消える。
        Some(_) if r.acted.is_some_and(|at| now - at > ACTED_HOLD + theme::secs(FADE)) => app.recognize.close(),
        Some(_) if r.acted.is_some() => ctx.request_repaint(),
        // 開いた search として、いま app 内で表示されている。
        Some(_) if back => app.recognize.close(),
        Some(at) if now - at > HOLD && !r.hovered => app.recognize.close(),
        Some(_) => {}
    }
}

/// 自前の再生を一時停止していた場合 (その間に jam が開始していない場合) は見つけた内容が再生され、それ以外は自前の再生が
/// 再開する。推測は再生しない: 確実な match がない場合、card には YouTube Music の top hit を
/// そのものとして再生できるよう表示する。Shazam が挙げた内容の search も開く。
fn answer(app: &mut App, phase: Phase, now: f64) {
    app.recognizing.answered = Some(now);
    let ours = app.recognizing.paused.take().is_some() && !app.jam.active();
    let found = match phase {
        Phase::Found(t) => {
            app.actions.push(Action::Go(Page::Search(format!("{} {}", t.title, t.artist_line()))));
            // Explicit なものを非表示にしている場合: それは再生されないため、自前のものが再生される。
            Some(t).filter(|t| !(app.hide_explicit && t.explicit))
        }
        Phase::Unsure(h, _) => {
            app.actions.push(Action::Go(Page::Search(format!("{} {}", h.title, h.artist))));
            None
        }
        _ => None,
    };
    match found {
        Some(t) if ours => app.actions.push(Action::Play(vec![*t], 0)),
        _ if ours => app.audio.send(AudioCmd::Resume),
        _ => {}
    }
}

/// card の opacity: Play または Add to playlist の後に fade するまでは 1。
fn opacity(app: &App, ctx: &egui::Context) -> f32 {
    let Some(at) = app.recognizing.acted else { return 1.0 };
    let t = ((ctx.input(|i| i.time) - at - ACTED_HOLD) / theme::secs(FADE)).clamp(0.0, 1.0) as f32;
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// app が前面にある間は app の上に表示する (mini player は小さすぎるため除く)。それ以外は
/// 専用の window に表示する。
fn in_app(app: &App, ctx: &egui::Context) -> bool {
    !app.window_hidden && !app.mini.busy() && ctx.input(|i| i.viewport().focused) != Some(false)
}

/// card 専用の window。`App::ui` から、hidden window の早期 return の前に呼ばれる。
pub(super) fn popout(app: &mut App, ctx: &egui::Context) {
    if in_app(app, ctx) {
        return;
    }
    let Some(v) = view(app) else { return };
    let mut builder = ViewportBuilder::default()
        .with_title(tr!("recognize-overline"))
        .with_inner_size(SIZE)
        .with_resizable(false)
        .with_decorations(false)
        .with_always_on_top()
        .with_taskbar(false)
        // fade して消えられるようにするため。
        .with_transparent(true)
        // keyboard は使わない: user は曲を再生している app や game にいる可能性が高い。
        .with_active(false);
    if let Some(p) = place(app, ctx) {
        builder = builder.with_position(p);
    }
    let fade = opacity(app, ctx);
    let out = ctx.show_viewport_immediate(ViewportId::from_hash_of("recognize"), builder, |ui, _| {
        let ctx = ui.ctx().clone();
        ui.multiply_opacity(fade);
        // card の button の下: それ以外の部分は app を前面に出す。
        let bg = ui.interact(ctx.viewport_rect(), egui::Id::unique("recognize-focus"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let mut out = card(app, ui, ctx.viewport_rect(), &v, 0.0);
        out.focus = bg.clicked();
        out.close |= ctx.input(|i| i.viewport().close_requested());
        out.hovered = ctx.input(|i| i.pointer.hover_pos().is_some());
        out
    });
    apply(app, ctx, v.track, out);
}

/// app 上の card で、player bar の上の右下に表示する。
pub(super) fn inline(app: &mut App, ctx: &egui::Context) {
    if !in_app(app, ctx) {
        return;
    }
    let Some(v) = view(app) else { return };
    let screen = ctx.viewport_rect();
    let fade = opacity(app, ctx);
    let size = Vec2::new(SIZE.x.min((screen.width() - 2.0 * MARGIN).max(240.0)), SIZE.y);
    let out = egui::Area::new(egui::Id::unique("recognize-card"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_BOTTOM)
        .fixed_pos(pos2(screen.right() - MARGIN, screen.bottom() - (app.bar_height(ctx) + BAR_GAP)))
        .show(ctx, |ui| {
            ui.multiply_opacity(fade);
            let (r, _) = ui.allocate_exact_size(size, Sense::hover());
            let shadow = egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.45) };
            ui.painter().add(shadow.as_shape(r, RADIUS));
            let mut out = card(app, ui, r, &v, RADIUS);
            out.hovered = ctx.pointer_hover_pos().is_some_and(|p| r.contains(p));
            out
        })
        .inner;
    apply(app, ctx, v.track, out);
}

/// card が表示する内容。
struct View {
    /// 見つけた内容 (または Shazam が聴き取った内容の top hit)。
    track: Option<Track>,
    title: String,
    line: String,
    /// 何かを聴き取っている間、badge からこの速さで広がる ring: 聴き取り中であることを示す。
    pulse: Option<f64>,
    failed: bool,
    busy: bool,
    /// player 内の曲である: Play は表示しない。
    played: bool,
    /// Explicit なものを非表示にしている場合: 再生されない。
    playable: bool,
    bars: [f32; BARS],
}

fn view(app: &App) -> Option<View> {
    let phase = app.recognize.phase()?;
    let track = match &phase {
        Phase::Found(t) | Phase::Unsure(_, Some(t)) => Some((**t).clone()),
        _ => None,
    };
    let (title, line): (String, String) = match (&phase, &track) {
        // Play と Add to playlist が対象とするもので、Shazam が挙げたものではない。
        (_, Some(t)) => (t.title.clone(), t.artist_line()),
        (Phase::Unsure(h, _), _) => (h.title.clone(), h.artist.clone()),
        (Phase::Listening { hearing: false }, _) => (tr!("recognize-waiting").into(), tr!("recognize-waiting-line").into()),
        (Phase::Listening { hearing: true }, _) => (tr!("recognize-listening").into(), tr!("recognize-listening-line").into()),
        (Phase::Identifying, _) => (tr!("recognize-identifying").into(), tr!("recognize-identifying-line").into()),
        (Phase::Failed(p), _) => (tr!("recognize-failed").into(), problem(p)),
        _ => (tr!("recognize-no-match").into(), tr!("recognize-no-match-line").into()),
    };
    let pulse = match phase {
        Phase::Listening { hearing: true } => Some(1.1),
        Phase::Identifying => Some(1.8),
        _ => None,
    };
    Some(View {
        failed: matches!(phase, Phase::Failed(_) | Phase::NoMatch),
        busy: matches!(phase, Phase::Listening { .. } | Phase::Identifying),
        played: track.as_ref().is_some_and(|t| app.playing_song().is(&t.id)),
        playable: track.as_ref().is_some_and(|t| !(app.hide_explicit && t.explicit)),
        bars: app.recognizing.bars,
        track,
        title,
        line,
        pulse,
    })
}

#[derive(Default)]
struct Out {
    close: bool,
    play: bool,
    playlist: bool,
    /// card 専用の window が click された: app が前面に出る。
    focus: bool,
    hovered: bool,
}

/// `r` 内の card で、mini player の strip のように layout する: 左に cover (聴き取り中は badge)、
/// title と artist、その下に Play と Add to playlist、または
/// 聴き取っている内容。Close は hover 時に右上に表示される。
fn card(app: &App, ui: &mut Ui, r: Rect, v: &View, radius: f32) -> Out {
    let ctx = ui.ctx().clone();
    let mut out = Out::default();
    let (base, accent) = (shell::base_color(app), app.accent_color());
    ui.painter().rect_filled(r, radius, base);
    ui.painter().rect(r, radius, theme::panel(0.18), Stroke::new(1.0, theme::glass(0.14)), egui::StrokeKind::Inside);

    let pad = 12.0;
    let art = Rect::from_min_size(r.min + Vec2::splat(pad), Vec2::splat(r.height() - 2.0 * pad - 4.0));
    let corner = theme::thumb_radius() + 1.0;
    match &v.track {
        Some(t) => paint_cover(ui, art, &t.thumbs, corner, 1.0),
        None => {
            ui.painter().rect_filled(art, corner, theme::glass_panel(0.08));
            let c = art.center();
            if let Some(speed) = v.pulse {
                let now = ctx.input(|i| i.time);
                for k in 0..2 {
                    let t = ((now * speed + k as f64 * 0.5).fract()) as f32;
                    ui.painter().circle_stroke(c, 20.0 + 14.0 * t, Stroke::new(2.0, theme::with_alpha(accent, 0.55 * (1.0 - t))));
                }
                ctx.request_repaint_after(Duration::from_millis(33));
            }
            let lit = v.pulse.is_some();
            ui.painter().circle_filled(c, 20.0, if lit { accent } else { theme::glass_panel(0.10) });
            let glyph = if v.failed { icon::X } else { icon::HEADPHONES };
            icon_at(ui, c, glyph, 20.0, if lit { theme::on_fill(accent) } else { theme::text_dim() });
        }
    }

    // title と artist、または実行中の内容。
    let (x0, x1) = (art.right() + 12.0, r.right() - 10.0);
    let w = x1 - x0;
    let explicit = v.track.as_ref().is_some_and(|t| t.explicit);
    widgets::title_at(ui, pos2(x0, art.top() + 1.0), &v.title, explicit, theme::semibold(14.5), theme::text(), w);
    let buttons = v.track.is_some() && !v.played;
    let line = widgets::galley_wrapped(ui, &v.line, theme::regular(12.5), theme::text_dim(), w, if buttons { 1 } else { 2 });
    ui.painter().galley(pos2(x0, art.top() + 22.0), line, theme::text_dim());

    // strip の control がある場所。
    let cy = art.bottom() - 17.0;
    if buttons {
        let row = Rect::from_min_max(pos2(x0, cy - 18.0), pos2(x1, cy + 18.0));
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)));
        row.spacing_mut().item_spacing.x = 8.0;
        out.play = v.playable && widgets::pill(&mut row, tr!("recognize-play"), Some(icon::PLAY), true).clicked();
        out.playlist = widgets::pill(&mut row, tr!("recognize-playlist"), Some(icon::LIST_PLUS), false).clicked();
    } else if v.played {
        widgets::text_at(ui, pos2(x0, cy - 7.0), tr!("recognize-playing"), theme::semibold(11.5), accent, w);
    } else {
        meter(ui, Rect::from_min_max(pos2(x0, cy - 12.0), pos2(x1, cy + 12.0)), &v.bars, if v.failed { None } else { Some(accent) });
        if v.busy {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    // Close は strip と同様: hover 時に、title がその下に隠れるよう backdrop の上に表示する。
    let b = Rect::from_min_size(pos2(r.right() - 34.0, r.top() + 6.0), Vec2::splat(28.0));
    let name = if v.busy { tr!("recognize-cancel") } else { tr!("recognize-dismiss") };
    let resp = named(ui.interact(b, egui::Id::unique("recognize-close"), Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let over = shell::sidebar_narrow(&ctx) || cfg!(target_os = "ios") || super::dev::simulate_ios() || ctx.pointer_hover_pos().is_some_and(|p| r.contains(p));
    let reveal = theme::anim_bool(&ctx, "recognize-close-reveal", over || resp.has_focus(), 0.15);
    if reveal > 0.0 {
        let backdrop = theme::lerp_color(base, if theme::light() { Color32::WHITE } else { Color32::BLACK }, 0.55);
        ui.painter().rect_filled(b.expand(2.0), 9.0, backdrop.gamma_multiply(reveal));
        let h = theme::anim_bool(&ctx, resp.id.with("h"), resp.hovered(), 0.12);
        if h > 0.0 {
            ui.painter().rect_filled(b, 6.0, Color32::from_rgb(0xC4, 0x2B, 0x1C).gamma_multiply(h * reveal));
        }
        let fg = theme::lerp_color(theme::text_dim(), Color32::WHITE, h);
        icon_at(ui, b.center(), icon::X, 14.0, fg.gamma_multiply(reveal));
    }
    // まだ隠れている間は対象外: そこへの素早い click は card に向けたもの。
    out.close = resp.clicked() && (reveal > 0.5 || resp.has_focus());
    out
}

/// 聴き取り中に card の下段に表示されるもの: 低いものから高いものへ並ぶ bar で、それぞれその帯域で
/// 聴き取った音の大きさに応じ、accent から lavender へ fade する色にする (None: 平らで暗く)。
fn meter(ui: &Ui, r: Rect, bars: &[f32; BARS], accent: Option<Color32>) {
    let gap = 3.0;
    let w = (r.width() - gap * (BARS - 1) as f32) / BARS as f32;
    let (top, bottom) = match accent {
        Some(a) => (a, theme::lerp_color(a, Color32::from_rgb(0xA9, 0x9C, 0xFF), 0.6)),
        None => (theme::glass_panel(0.14), theme::glass_panel(0.14)),
    };
    let mut mesh = egui::Mesh::default();
    for (i, level) in bars.iter().enumerate() {
        let x = r.left() + i as f32 * (w + gap);
        let h = 3.0 + (r.height() - 3.0) * level;
        let bar = Rect::from_min_max(pos2(x, r.bottom() - h), pos2(x + w, r.bottom()));
        let n = mesh.vertices.len() as u32;
        for (p, c) in [(bar.left_top(), top), (bar.right_top(), top), (bar.right_bottom(), bottom), (bar.left_bottom(), bottom)] {
            mesh.colored_vertex(p, c);
        }
        mesh.add_triangle(n, n + 1, n + 2);
        mesh.add_triangle(n, n + 2, n + 3);
    }
    ui.painter().add(mesh);
}

/// Play、または Add to playlist: app 内の picker を前面に出す (mini player からも出す。そこには
/// picker の余地がないため)。
fn apply(app: &mut App, ctx: &egui::Context, track: Option<Track>, out: Out) {
    match track {
        Some(t) if out.play => app.actions.push(Action::Play(vec![t], 0)),
        Some(t) if out.playlist => {
            if app.mini.active() {
                app.actions.push(Action::Mini(false));
            }
            // Wayland では window を前面に出せないため、picker はその中で待つ。
            app.bring_back(ctx, crate::wayland_window());
            app.actions.push(Action::AddToPlaylist(vec![t]));
        }
        _ if out.focus => {
            // 開いた search が表示される場所: mini player ではない。回答は app が前面に出た時点で
            // 消える (`tick`)。
            if app.mini.active() && app.recognizing.answered.is_some() {
                app.actions.push(Action::Mini(false));
            }
            app.bring_back(ctx, crate::wayland_window());
        }
        _ => {}
    }
    let r = &mut app.recognizing;
    r.hovered = out.hovered;
    if (out.play || out.playlist) && r.acted.is_none() {
        r.acted = Some(ctx.input(|i| i.time));
    }
    if out.close {
        app.recognize.close();
    }
}

/// card の window の位置 (points): mini player が表示中はその横 (上に、余地がなければ下に)、
/// それ以外は app の screen の右下で、system が taskbar の位置を教えてくれる場合は
/// それを避ける。
fn place(app: &App, ctx: &egui::Context) -> Option<Pos2> {
    let ppp = ctx.pixels_per_point();
    let area = crate::fullscreen::work_area()
        .map(|r| Rect::from_min_max((r.min.to_vec2() / ppp).to_pos2(), (r.max.to_vec2() / ppp).to_pos2()))
        .or_else(|| ctx.input(|i| i.viewport().monitor_size).map(|s| Rect::from_min_size(Pos2::ZERO, s)));
    let strip = ctx.input(|i| i.viewport().outer_rect).filter(|_| app.mini.showing() && !app.window_hidden);
    if let Some(w) = strip {
        let left = area.map_or(w.right() - SIZE.x, |a| (w.right() - SIZE.x).max(a.left()));
        let above = w.top() - MARGIN / 2.0 - SIZE.y;
        let y = if area.is_none_or(|a| above >= a.top()) { above } else { w.bottom() + MARGIN / 2.0 };
        return Some(pos2(left, y));
    }
    Some(area?.max - SIZE - Vec2::splat(MARGIN))
}

fn problem(p: &Problem) -> String {
    match p {
        Problem::Unsupported => tr!("recognize-unsupported").into(),
        Problem::HeadsetOutput => tr!("recognize-headset-output").into(),
        Problem::NoDevice => tr!("recognize-no-device").into(),
        Problem::NothingPlaying => tr!("recognize-nothing-playing").into(),
        Problem::DeviceChanged => tr!("recognize-device-changed").into(),
        Problem::Offline => tr!("recognize-offline").into(),
        Problem::NoAnswer => tr!("recognize-no-answer").into(),
        Problem::RateLimited(until) => tr!("recognize-rate-limited", secs = until.saturating_duration_since(std::time::Instant::now()).as_secs().max(1)),
    }
}
