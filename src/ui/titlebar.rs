//! app 独自の title bar。system frame はなく、window buttons は右上に描かれ、
//! window 上部の空いた部分で window を移動でき (double-click で最大化)、その edges で
//! resize できる。Windows では常時有効である (winit は snapping に必要な window styles を保持するため、
//! screen edge への drag や Win+arrows は引き続き動作する)。Linux では、desktop が
//! Wayland window に frame を描かない場合 (GNOME)、または Settings › Window で求められた場合。
//!
//! macOS では system の frame が残る (その corners、shadow、resizing、full screen) が、
//! title strip は残らない。app は window の上端まで広がり、system の window
//! buttons (traffic lights) は app 独自の上部 row の左側、その line 上に置かれる。

use egui::{Color32, CursorIcon, Id, Pos2, Rect, ResizeDirection, Sense, Stroke, Ui, ViewportCommand, pos2, vec2};

use crate::theme;

/// window の上部。search box の row を含む。その中央が、search box と logo が共有する
/// line である。
pub const HEIGHT: f32 = 56.0;
/// window 右上の、window buttons を収める notch。window の上端から垂れ下がり、
/// page がその横に置くものの高さはこれである。
const NOTCH_H: f32 = 32.0;
/// notch 内の button と、その highlight が window の上端からどれだけ離れるか。notch の
/// 下端からも離れる。
pub const NOTCH_BUTTON: egui::Vec2 = vec2(30.0, 24.0);
const NOTCH_TOP: f32 = 3.0;
const NOTCH_GAP: f32 = 2.0;
/// window の edge から最も外側の button までと、notch の曲がった側から
/// 最も内側の button まで。後者は curve を避ける。
const NOTCH_PAD_EDGE: f32 = 3.0;
const NOTCH_PAD_IN: f32 = 8.0;
/// notch が window の上端と接する curve と、その丸い下部の corner。
const NOTCH_FLARE: f32 = 8.0;
const NOTCH_CURVE: f32 = 14.0;
/// window buttons と、page が notch に置くものの間。細い line。
const NOTCH_SEP: f32 = 7.0;
const BUTTONS_W: f32 = 3.0 * NOTCH_BUTTON.x + 2.0 * NOTCH_GAP;
/// Windows が描くような classic window button の幅。title bar の全高。
const CLASSIC_BUTTON_W: f32 = 46.0;
/// window の edge から resizing が始まる距離と、corner に沿った距離。
const EDGE: f32 = 5.0;
const CORNER: f32 = 14.0;

/// Linux: title bar を誰が描くか (Settings › Window)。window は settings の読み込み前に
/// frame の有無を決めて作られるため、data folder 内の `titlebar` に保存される。
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Choice {
    /// desktop が frame を描かない場所では app のもの、それ以外では system のもの。
    #[default]
    Auto,
    Own,
    System,
}

impl Choice {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Own, Self::System];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => crate::tr!("ui-automatic"),
            Self::Own => crate::tr!("window-app-titlebar"),
            Self::System => crate::tr!("window-system-titlebar"),
        }
    }

    pub fn load(data_dir: &std::path::Path) -> Self {
        match std::fs::read_to_string(data_dir.join("titlebar")).unwrap_or_default().trim() {
            "own" => Self::Own,
            "system" => Self::System,
            _ => Self::Auto,
        }
    }

    pub fn save(self, data_dir: &std::path::Path) -> std::io::Result<()> {
        let key = match self {
            Self::Auto => "auto",
            Self::Own => "own",
            Self::System => "system",
        };
        std::fs::write(data_dir.join("titlebar"), key)
    }

    /// この選択で Linux 上で app が title bar を描くかどうか。`wayland`:
    /// window が Wayland のもの。`desktop`: `XDG_CURRENT_DESKTOP`。
    pub fn own(self, wayland: bool, desktop: &str) -> bool {
        match self {
            Self::Own => true,
            Self::System => false,
            // GNOME は Wayland windows の周囲に frame を描かない (xdg-decoration がない) ため、
            // winit が代わりに描くものは素の strip である。X11 windows には frame が付く。
            Self::Auto => wayland && desktop.split(':').any(|d| d.trim().eq_ignore_ascii_case("gnome")),
        }
    }

    /// [`Self::own`] と同様。この session について。
    pub fn own_here(self) -> bool {
        self.own(crate::wayland_window(), &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
    }
}

static CUSTOM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// window が作られる前に、この実行で title bar を誰が描くかを確定させる。
pub fn init(data_dir: &std::path::Path) {
    let _ = CUSTOM.set(decide(data_dir));
}

/// traffic lights の左端が来る位置と、window 左上にそれらが占める空間
/// (lights と、その前と同じだけの後ろの空間)。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const LIGHTS_X: f32 = 20.0;
const LIGHTS_W: f32 = 84.0;

/// 3つの window buttons。最初のものの左端から最後のものの右端まで
/// (macOS 26 のもの。それ以前は少し狭い)。`LIGHTS_W` は左上にそれらのために
/// 確保される空間であり、これは buttons 自体である。
const LIGHTS_SPAN: f32 = 60.0;

/// sidebar の icon rail が取りうる最小の幅。macOS では window buttons がその上部に重なり、
/// その前と同じだけの後ろの空間があるため、その edge が buttons に接しない。
/// fullscreen では buttons は隠れるが、この幅は維持され、
/// 入出時に rail が跳ねない。
pub fn rail_min() -> f32 {
    if inset() { LIGHTS_X + LIGHTS_SPAN + LIGHTS_X } else { 0.0 }
}

/// macOS: system の window buttons が app の上部 row に重なり、system の title strip は
/// なくなる。`YTM_NATIVE_TITLEBAR` は strip を保持する。
pub fn inset() -> bool {
    cfg!(target_os = "macos") && std::env::var_os("YTM_NATIVE_TITLEBAR").is_none()
}

/// window の上部が app の 56 point の row で、window buttons がその line 上にあるかどうか。
/// app 独自の title bar、または app に重なる macOS の buttons のいずれか。
pub fn own_row() -> bool {
    custom() || inset()
}

fn decide(data_dir: &std::path::Path) -> bool {
    if std::env::var_os("YTM_NATIVE_TITLEBAR").is_some() {
        return false;
    }
    if cfg!(target_os = "linux") {
        return Choice::load(data_dir).own_here();
    }
    cfg!(windows)
}

/// app が title bar を自身で描くかどうか。Windows、および [`init`] が確定した Linux。
/// ただし `YTM_NATIVE_TITLEBAR` が system のものを求める場合は除く。
pub fn custom() -> bool {
    *CUSTOM.get_or_init(|| cfg!(windows) && std::env::var_os("YTM_NATIVE_TITLEBAR").is_none())
}

/// full screen には title bar がない。app 独自の full screen (`crate::fullscreen`) は winit を
/// 経由しないため、app は描画の1 frame 前に、それが有効であることを伝える。
pub fn set_fullscreen(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(Id::unique("titlebar-fullscreen"), on));
}

/// app の上部 row が今 title bar である。full screen ではそうではない。
fn shown(ctx: &egui::Context) -> bool {
    own_row() && !ctx.data(|d| d.get_temp::<bool>(Id::unique("titlebar-fullscreen")).unwrap_or(false)) && !ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
}

/// Settings › Appearance › Classic title bar。window buttons は notch 以前のように
/// 右上に四角く並び、notch に入っていたものはその page に戻る。描画の
/// 1 frame 前に設定される。
pub fn set_classic(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(Id::unique("titlebar-classic"), on));
}

fn classic(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(Id::unique("titlebar-classic")).unwrap_or(false))
}

fn maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false))
}

/// page の buttons がどちらの上部 corner に入るか。右の window buttons の notch、または
/// 左の独自のもの。
#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Start,
    End,
}

/// 各 notch に pages が確保した空間の量。この pass と前回。notch を埋める page より前に描かれた row は、
/// それでもそれを避ける。
#[derive(Clone, Copy, Default)]
struct Taken {
    pass: u64,
    end: f32,
    start: f32,
    last_end: f32,
}

fn taken(ctx: &egui::Context) -> Taken {
    let pass = ctx.cumulative_pass_nr();
    let t = ctx.data(|d| d.get_temp::<Taken>(Id::unique("notch-taken"))).unwrap_or_default();
    if t.pass == pass { t } else { Taken { pass, end: 0.0, start: 0.0, last_end: t.end } }
}

/// gaps を含め、pages が notch に置くものの幅。
fn items_w(taken: f32) -> f32 {
    (taken - NOTCH_GAP).max(0.0)
}

/// notch 自体の部分。window の上端への curve は含まない。右では window buttons と
/// その横にあるもの、左では page のもの。title bar がない間 (full screen) は None で、
/// 左のものに何もない場合も None。
fn notch_body(ctx: &egui::Context, side: Side, end: f32, start: f32) -> Option<Rect> {
    if !notch_shown(ctx) {
        return None;
    }
    let s = ctx.viewport_rect();
    let px = 1.0 / ctx.pixels_per_point();
    // 整数 pixel 上に置く。その直線の edges は sharp なままとなり、継ぎ目なく curve に接する。
    let snap = |x: f32| (x / px).round() * px;
    match side {
        Side::End => {
            let items = items_w(end);
            let w = NOTCH_PAD_EDGE + BUTTONS_W + if items > 0.0 { NOTCH_SEP + items } else { 0.0 } + NOTCH_PAD_IN;
            Some(Rect::from_min_max(pos2(snap(s.right() - w), s.top()), pos2(s.right(), snap(s.top() + NOTCH_H))))
        }
        Side::Start => {
            let items = items_w(start);
            (items > 0.0).then(|| Rect::from_min_max(s.min, pos2(snap(s.left() + NOTCH_PAD_EDGE + items + NOTCH_PAD_IN), snap(s.top() + NOTCH_H))))
        }
    }
}

/// window buttons の notch (その curve を含む)、または classic buttons の corner。その右上に描かれるものは
/// それを避ける。
pub fn buttons_rect(ctx: &egui::Context) -> Option<Rect> {
    if classic(ctx) {
        return classic_rect(ctx);
    }
    let t = taken(ctx);
    notch_body(ctx, Side::End, t.end.max(t.last_end), 0.0).map(|b| b.with_min_x(b.left() - NOTCH_FLARE))
}

/// notches が描かれる layer と、その中身のためにそのすぐ上にある layer。
fn notch_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, Id::unique("window-buttons"))
}

fn notch_items_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, Id::unique("notch-items"))
}

/// notch 内の page の buttons のための `w` points の空間。window の edge から内側へ配置され
/// (右のものでは右から左へ)、notch の layer 上に置かれる。title bar がない間は none。
/// この pass の各呼び出しはさらに内側へ進み、notch はそれらを収めるために広がる。
pub fn notch_ui(ui: &mut Ui, side: Side, w: f32) -> Option<Ui> {
    let ctx = ui.ctx();
    if !notch_shown(ctx) {
        return None;
    }
    let s = ctx.viewport_rect();
    let mut t = taken(ctx);
    let (x0, x1, layout) = match side {
        Side::End => {
            let right = s.right() - NOTCH_PAD_EDGE - BUTTONS_W - NOTCH_SEP - t.end;
            t.end += w + NOTCH_GAP;
            (right - w, right, egui::Layout::right_to_left(egui::Align::Center))
        }
        Side::Start => {
            let left = s.left() + NOTCH_PAD_EDGE + t.start;
            t.start += w + NOTCH_GAP;
            (left, left + w, egui::Layout::left_to_right(egui::Align::Center))
        }
    };
    ctx.data_mut(|d| d.insert_temp(Id::unique("notch-taken"), t));
    // notch の上に置く。notch は pass の最後に描かれるためである。
    ctx.set_sublayer(notch_layer(), notch_items_layer());
    let rect = Rect::from_x_y_ranges(x0..=x1, s.top() + NOTCH_TOP..=s.top() + NOTCH_TOP + NOTCH_BUTTON.y);
    let mut child = ui.new_child(egui::UiBuilder::new().layer_id(notch_items_layer()).max_rect(rect).layout(layout));
    child.set_clip_rect(s);
    // notch は、それを置いたもの (Now playing が上がってくること) とともに fade や slide はしない。
    child.set_opacity(1.0);
    // ちょうど `w` の幅。caller が自身で buttons の間隔を決める。
    child.spacing_mut().item_spacing.x = 0.0;
    Some(child)
}

/// notches が表示されているかどうか。app 独自の title bar で、classic ではなく、full screen でもない場合。
/// 表示されている間、それらに入るものは page 内の元の場所には決して戻らない。
pub fn notch_shown(ctx: &egui::Context) -> bool {
    custom() && shown(ctx) && !classic(ctx)
}

/// classic window buttons の corner。title bar の全高。
fn classic_rect(ctx: &egui::Context) -> Option<Rect> {
    (custom() && shown(ctx)).then(|| {
        let screen = ctx.viewport_rect();
        Rect::from_min_size(pos2(screen.right() - 3.0 * CLASSIC_BUTTON_W, screen.top()), vec2(3.0 * CLASSIC_BUTTON_W, HEIGHT))
    })
}

/// notch 内の highlighted button の後ろの fill。
pub fn notch_highlight(ui: &Ui, r: Rect, h: f32, down: bool) {
    if h > 0.0 {
        ui.painter().rect_filled(r, 7.0, theme::glass(if down { 0.20 } else { 0.14 } * h));
    }
}

/// window buttons の大きさの icon button。notch 用。
pub fn notch_button(ui: &mut Ui, glyph: char, size: f32, name: &str, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(NOTCH_BUTTON, Sense::click());
    let resp = super::widgets::named(resp, name).on_hover_text(name).on_hover_cursor(CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || on, 0.12);
    notch_highlight(ui, r, h, resp.is_pointer_button_down_on());
    super::widgets::focus_ring(ui, &resp, r, 7.0);
    super::widgets::icon_at(ui, r.center(), glyph, size, theme::lerp_color(theme::text_dim(), theme::text(), h));
    resp
}

/// notch に合う chip。`selected` の間は白。
pub fn notch_chip(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let text = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(12.5), Color32::PLACEHOLDER);
    let (r, resp) = ui.allocate_exact_size(vec2(text.size().x + 22.0, NOTCH_BUTTON.y), Sense::click());
    let resp = super::widgets::named(resp, label).on_hover_cursor(CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    ui.painter().rect_filled(r, 7.0, theme::lerp_color(theme::glass(0.12 + 0.06 * h), theme::text(), s));
    super::widgets::focus_ring(ui, &resp, r, 7.0);
    let fg = theme::lerp_color(theme::text(), Color32::from_gray(15), s);
    ui.painter().galley(r.center() - text.size() / 2.0, text, fg);
    resp
}

/// notches。その後ろにあるものより暗く、その colour で。light pages ではより明るく。
fn notch_fill() -> Color32 {
    if theme::light() { theme::with_alpha(Color32::WHITE, 0.55) } else { theme::with_alpha(Color32::BLACK, 0.42) }
}

/// notch。`body` と、その横で window の上端と接する curve。
fn paint_notch(painter: &egui::Painter, body: Rect, side: Side, fill: Color32) {
    let corner = match side {
        Side::End => egui::CornerRadius { sw: NOTCH_CURVE as u8, ..Default::default() },
        Side::Start => egui::CornerRadius { se: NOTCH_CURVE as u8, ..Default::default() },
    };
    painter.rect_filled(body, corner, fill);
    // curve。notch の側面と window の上端の間の corner から、
    // 四分円を差し引いたもので、その arc は1 pixel にわたって柔らかくされる。
    let px = 1.0 / painter.ctx().pixels_per_point();
    let (k, c, from, to) = match side {
        Side::End => (body.left_top(), pos2(body.left() - NOTCH_FLARE, body.top() + NOTCH_FLARE), -std::f32::consts::FRAC_PI_2, 0.0),
        Side::Start => (body.right_top(), pos2(body.right() + NOTCH_FLARE, body.top() + NOTCH_FLARE), -std::f32::consts::FRAC_PI_2, -std::f32::consts::PI),
    };
    let clear = theme::with_alpha(fill, 0.0);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(k, fill);
    const N: u32 = 12;
    for i in 0..=N {
        let a = from + (to - from) * i as f32 / N as f32;
        let dir = vec2(a.cos(), a.sin());
        mesh.colored_vertex(c + dir * (NOTCH_FLARE + px / 2.0), fill);
        mesh.colored_vertex(c + dir * (NOTCH_FLARE - px / 2.0), clear);
    }
    for i in 0..N {
        let (s0, t0, s1, t1) = (1 + 2 * i, 2 + 2 * i, 3 + 2 * i, 4 + 2 * i);
        mesh.add_triangle(0, s0, s1);
        mesh.add_triangle(s0, t0, s1);
        mesh.add_triangle(t0, t1, s1);
    }
    painter.add(mesh);
}

/// window 上部にある高さ `row` の row の上の top margin。`normal`、または app の
/// title bar の場合は window buttons の line の中央に合わせるもの。
pub fn top_margin(normal: i8, row: f32) -> i8 {
    if own_row() { ((HEIGHT - row) / 2.0).round() as i8 } else { normal }
}

/// `row` (上部に沿った strip) のどれだけを window buttons が右から覆うか。
fn overlap(ctx: &egui::Context, row: Rect) -> f32 {
    buttons_rect(ctx).map_or(0.0, |b| (row.right() - b.left()).max(0.0))
}

/// 上部に沿った row の右側に空ける空間。`normal`、または
/// window buttons がその末端を覆う場合はその横に置く。
pub fn right_gap(ctx: &egui::Context, row: Rect, normal: f32) -> f32 {
    let o = overlap(ctx, row);
    if o > 0.0 { o + 10.0 } else { normal }
}

/// macOS: traffic lights の corner。window の左上にあり、そこに描かれるものは
/// それを避ける。full screen では None で、そこには存在しない。
pub fn lights_rect(ctx: &egui::Context) -> Option<Rect> {
    (inset() && shown(ctx)).then(|| Rect::from_min_size(ctx.viewport_rect().min, vec2(LIGHTS_W, HEIGHT)))
}

/// 上部に沿った row の左側に空ける空間。`normal`、または traffic
/// lights がその始まりに重なる場合はそれを過ぎた位置に置く。
pub fn left_gap(ctx: &egui::Context, row: Rect, normal: f32) -> f32 {
    match lights_rect(ctx) {
        Some(l) if row.left() < l.right() && row.top() < l.bottom() => (l.right() - row.left()).max(normal),
        _ => normal,
    }
}

/// traffic lights が上部 row を独占できるよう、sidebar の content がどれだけ下から始まるか。
/// traffic lights、sidebar の menu button、logo は横に並ぶと収まらないためである。
pub fn below_lights(ctx: &egui::Context) -> f32 {
    if lights_rect(ctx).is_some() { HEIGHT } else { 0.0 }
}

/// 描画前、frame ごとに一度。macOS は traffic lights を app の上部 row に保持し、
/// Windows は maximize button がどこにあったかを、それが再び描かれるまで忘れる (mini
/// player や full screen ではそうではない)。`full`: full window が表示されている (mini player は
/// system の title strip を保持する)。それらの間を切り替え中は None。
///
/// macOS は、window を再び layout する際に、
/// それらを独自の title strip が置く位置に戻す (resize、full screen の終了、mini player の後に frame が戻る)。そして
/// それは変更のために描かれた frame の後に来ることがある。そのため、変更の直後しばらくの間は、
/// それらが所定の位置に収まるまで、1秒に数回再確認される。
pub fn sync(ctx: &egui::Context, full: Option<bool>) {
    #[cfg(windows)]
    frame::snap_forget();
    #[cfg(target_os = "macos")]
    if inset() {
        let id = Id::unique("titlebar-sync");
        let (now, state) = ctx.input(|i| (i.time, (i.viewport().inner_rect.map(|r| r.size()), i.viewport().fullscreen, i.focused)));
        let (last, until) = ctx.data(|d| d.get_temp::<((Option<egui::Vec2>, Option<bool>, bool), f64)>(id)).map_or((None, 0.0), |(l, u)| (Some(l), u));
        let until = if last != Some(state) { now + 1.0 } else { until };
        let moved = full.is_some_and(|full| mac::sync(full, f64::from(HEIGHT) / 2.0, f64::from(LIGHTS_X)));
        let until = if moved { until.max(now + 0.5) } else { until };
        ctx.data_mut(|d| d.insert_temp(id, (state, until)));
        if now < until {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    let _ = (ctx, full);
}

/// その上に他に何も pointer を取らない `rect` で window を移動する。double-click で
/// 最大化または復元する。その strip 上に描かれるものより前に呼ぶ。
///
/// click のみを感知する。egui は drag を、その下で drag を感知するものに渡す。button はそうしないため、
/// Back を押してから移動した press が window を移動させてしまうことがある。それを移動させるのは、
/// ここに着地した press であり (上に click 可能なものはない)、press
/// 自体で記録され (egui は、click 専用のものへの press を、click には遠すぎるほど移動すると忘れる)、
/// その後 drag される。focus 可能ではない。Tab はそれを skip する。
pub fn drag_area(ui: &Ui, rect: Rect, id: &str) {
    if !shown(ui.ctx()) {
        return;
    }
    if toggles(ui, &drag_strip(ui, rect, id)) {
        let max = maximized(ui.ctx());
        // macOS: title bar の double-click について System Settings › Desktop & Dock が示す内容。
        #[cfg(target_os = "macos")]
        match mac::double_click() {
            mac::DoubleClick::Minimize => return ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
            mac::DoubleClick::Nothing => return,
            mac::DoubleClick::Zoom => {}
        }
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max));
    }
}

/// strip `resp` への click が window を最大化または復元するかどうか。指の場合は
/// [`double_tapped`] のみによる。egui は taps も clicks として数えるため、その double-click も認めると、
/// 素早い3回目の tap で window が元に戻ってしまう。
fn toggles(ui: &Ui, resp: &egui::Response) -> bool {
    let finger = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Touch { .. })));
    if finger { double_tapped(ui, resp) } else { resp.double_clicked() }
}

/// `resp` への指の double tap。指は mouse の click より正確には着地せず、
/// egui の double-click は両方の clicks が6 points 以内かつ0.3秒以内であることを求める (#190)。tap は
/// 前の tap から touch target の幅以内、かつ GNOME の double-click 時間以内であれば数えられる。
fn double_tapped(ui: &Ui, resp: &egui::Response) -> bool {
    const DELAY: f64 = 0.4;
    const NEAR: f32 = 48.0;
    let (Some(at), true) = (resp.interact_pointer_pos(), resp.clicked()) else { return false };
    let now = ui.input(|i| i.time);
    let id = resp.id.with("tap");
    let double = ui.data(|d| d.get_temp::<(f64, Pos2)>(id)).is_some_and(|(t, p)| now - t < DELAY && p.distance(at) < NEAR);
    ui.data_mut(|d| {
        // 3回目の tap は、元に戻すのではなく、最初からやり直す。
        if double {
            d.remove::<(f64, Pos2)>(id);
        } else {
            d.insert_temp(id, (now, at));
        }
    });
    double
}

/// double-click なしの [`drag_area`]。system の frame の有無にかかわらない (mini
/// player はどこでもその background で移動する)。caller の double-click のための response。
pub fn drag_strip(ui: &Ui, rect: Rect, id: &str) -> egui::Response {
    let resp = ui.interact(rect, Id::unique(("titlebar-drag", id)), Sense::CLICK);
    let pressed_here = resp.id.with("pressed");
    let (pressed, down, dragging) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.is_decidedly_dragging()));
    if pressed {
        let here = resp.is_pointer_button_down_on();
        ui.ctx().data_mut(|d| d.insert_temp(pressed_here, here));
    } else if !down {
        ui.ctx().data_mut(|d| d.remove::<bool>(pressed_here));
    }
    if !resp.double_clicked() && down && dragging && ui.ctx().data_mut(|d| d.remove_temp::<bool>(pressed_here)).unwrap_or(false) {
        // 一度だけ。system は button が離されるまで window を移動する。
        let from = ui.input(|i| i.pointer.press_origin().map(|p| p * i.pixels_per_point())).map(|p| (p.x.round() as i32, p.y.round() as i32));
        if !from.is_some_and(crate::fullscreen::start_drag) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }
    resp
}

/// window の右 edge にある scroll bar が、window の右 edge からどれだけ内側に置かれるか。
/// window を resize する edge を避けるためである。
pub fn edge_inset() -> f32 {
    if custom() { EDGE } else { 0.0 }
}

/// 右上の notch 内の window button のための interactive hit area。window の
/// 上端、notch の下端まで届き、Close については window の右端まで届く。そのため、
/// 最大化中に pointer を corner へ投げ入れても Close が highlight され click される。
fn window_button_hit(r: Rect, screen: Rect, notch_bottom: f32, close: bool) -> Rect {
    Rect::from_min_max(pos2(r.left(), screen.top()), pos2(if close { screen.right() } else { r.right() }, notch_bottom))
}

/// notches と、右のものの中の minimize、maximize または restore、close。pass の最後に、
/// pages がそれらに置くものを置いた後に行う。
pub fn window_buttons(ctx: &egui::Context) {
    if classic(ctx) {
        return classic_buttons(ctx);
    }
    let t = taken(ctx);
    let Some(body) = notch_body(ctx, Side::End, t.end, 0.0) else { return };
    let start = notch_body(ctx, Side::Start, 0.0, t.start);
    let max = maximized(ctx);
    let screen = ctx.viewport_rect();
    // layer はこの area のものであるため、pages が notch に置くもの (そのすぐ上) はそれとともに移動する。
    egui::Area::new(Id::unique("window-buttons")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        ui.set_clip_rect(screen);
        let fill = notch_fill();
        // notches も、その buttons の間で window を移動する。
        for (b, side) in [(Some(body), Side::End), (start, Side::Start)] {
            let Some(b) = b else { continue };
            paint_notch(ui.painter(), b, side, fill);
            drag_area(ui, b, if side == Side::End { "notch-end" } else { "notch-start" });
        }
        let items = items_w(t.end);
        if items > 0.0 {
            let x = screen.right() - NOTCH_PAD_EDGE - BUTTONS_W - NOTCH_SEP / 2.0;
            let mid = screen.top() + NOTCH_TOP + NOTCH_BUTTON.y / 2.0;
            ui.painter().vline(x, mid - 7.0..=mid + 7.0, Stroke::new(1.0, theme::glass(0.18)));
        }
        let left = screen.right() - NOTCH_PAD_EDGE - BUTTONS_W;
        for (i, (kind, name)) in kinds(max).into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(left + i as f32 * (NOTCH_BUTTON.x + NOTCH_GAP), screen.top() + NOTCH_TOP), NOTCH_BUTTON);
            let hit = window_button_hit(r, screen, body.bottom(), kind == Kind::Close);
            let resp = ui.interact(hit, Id::unique(("window-button", i)), Sense::click());
            let resp = super::widgets::named(resp, name);
            let snap = if kind.maximizes() { snap(ui, if max { hit } else { hit.with_min_y(screen.top() + EDGE) }) } else { Snap::default() };
            paint_button(ui, r, kind, &resp, snap, false);
            if resp.has_focus() {
                ui.painter().rect_stroke(r, 7.0, Stroke::new(1.5, theme::text()), egui::StrokeKind::Inside);
            }
            if resp.clicked() || snap.clicked {
                ctx.send_viewport_cmd(kind.command());
            }
        }
    });
}

/// classic window buttons。四角く、右上に横に並び、title bar の
/// 全高で、Windows が描くとおりである。
fn classic_buttons(ctx: &egui::Context) {
    let Some(rect) = classic_rect(ctx) else { return };
    let max = maximized(ctx);
    egui::Area::new(Id::unique("window-buttons")).order(egui::Order::Foreground).fixed_pos(rect.min).show(ctx, |ui| {
        for (i, (kind, name)) in kinds(max).into_iter().enumerate() {
            let r = Rect::from_min_size(rect.min + vec2(i as f32 * CLASSIC_BUTTON_W, 0.0), vec2(CLASSIC_BUTTON_W, HEIGHT));
            // Close は window の右端まで届くため、最大化中に corner へ投げ入れられた pointer でも
            // それを click できる。
            let hit = if kind == Kind::Close { r.with_max_x(ctx.viewport_rect().right()) } else { r };
            // notch の ids ではない。切り替えを通じて保持された click が、今その下にあるものに着地してはならないためである。
            let resp = super::widgets::named(ui.interact(hit, Id::unique(("classic-window-button", i)), Sense::click()), name);
            let top = ctx.viewport_rect().top() + if max { 0.0 } else { EDGE };
            let snap = if kind.maximizes() { snap(ui, r.with_min_y(top)) } else { Snap::default() };
            paint_button(ui, r, kind, &resp, snap, true);
            if resp.has_focus() {
                ui.painter().rect_stroke(r.shrink(3.0), 3.0, Stroke::new(1.5, theme::text()), egui::StrokeKind::Inside);
            }
            if resp.clicked() || snap.clicked {
                ctx.send_viewport_cmd(kind.command());
            }
        }
    });
}

/// Minimize、maximize または restore (`max`: window が最大化されている)、close。それらの名前付き。
fn kinds(max: bool) -> [(Kind, &'static str); 3] {
    [
        (Kind::Minimize, crate::tr!("window-minimize")),
        if max { (Kind::Restore, crate::tr!("window-restore")) } else { (Kind::Maximize, crate::tr!("window-maximize")) },
        (Kind::Close, crate::tr!("ui-close")),
    ]
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl Kind {
    fn maximizes(self) -> bool {
        matches!(self, Self::Maximize | Self::Restore)
    }

    fn command(self) -> ViewportCommand {
        match self {
            Self::Minimize => ViewportCommand::Minimized(true),
            Self::Maximize => ViewportCommand::Maximized(true),
            Self::Restore => ViewportCommand::Maximized(false),
            Self::Close => ViewportCommand::Close,
        }
    }
}

/// maximize button 上の pointer について Windows 11 が知らせる内容。Windows はそこを、その snap layouts のために
/// 自側のものとして扱うため、egui は pointer が離れたように見る。他では何もない。
#[derive(Clone, Copy, Default)]
struct Snap {
    hovered: bool,
    down: bool,
    clicked: bool,
}

/// この frame で、Windows 11 に window の maximize button として `hit` (points 単位) を扱わせる。
/// それに hover すると snap layouts が表示されるためである。
fn snap(ui: &Ui, hit: Rect) -> Snap {
    #[cfg(windows)]
    return frame::snap(ui, hit);
    #[cfg(not(windows))]
    {
        let _ = (ui, hit);
        Snap::default()
    }
}

/// `r` 内の window button。notch 内では丸く、または四角く `classic` である。
fn paint_button(ui: &Ui, r: Rect, kind: Kind, resp: &egui::Response, snap: Snap, classic: bool) {
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || snap.hovered, 0.1);
    let down = resp.is_pointer_button_down_on() || snap.down;
    let p = ui.painter();
    let radius = if classic { 0.0 } else { 7.0 };
    let fg = if kind == Kind::Close {
        // Windows 自身の close の赤と、保持されている間はより暗い赤。
        let red = match (classic, down) {
            (true, true) => Color32::from_rgb(0x94, 0x1F, 0x15),
            (true, false) => Color32::from_rgb(0xC4, 0x2B, 0x1C),
            (false, true) => Color32::from_rgb(0xB8, 0x0F, 0x1D),
            (false, false) => Color32::from_rgb(0xE8, 0x11, 0x23),
        };
        if h > 0.0 {
            p.rect_filled(r, radius, red.gamma_multiply(h));
        }
        theme::lerp_color(theme::text_dim(), Color32::WHITE, h)
    } else {
        if !classic {
            notch_highlight(ui, r, h, down);
        } else if h > 0.0 {
            p.rect_filled(r, 0.0, theme::glass(if down { 0.16 } else { 0.10 } * h));
        }
        theme::lerp_color(theme::text_dim(), theme::text(), h)
    };
    // 細い glyphs。横10 points。整数 pixel 上に置き、sharp なままにする。
    let px = 1.0 / ui.ctx().pixels_per_point();
    let snap = |p: Pos2| pos2((p.x / px).round() * px + px / 2.0, (p.y / px).round() * px + px / 2.0);
    let c = snap(r.center());
    let s = Stroke::new(1.0, fg);
    match kind {
        Kind::Minimize => {
            p.line_segment([c + vec2(-5.0, 0.0), c + vec2(5.0, 0.0)], s);
        }
        Kind::Maximize => {
            p.rect_stroke(Rect::from_center_size(c, vec2(10.0, 10.0)), if classic { 1.0 } else { 2.0 }, s, egui::StrokeKind::Middle);
        }
        Kind::Restore => {
            p.rect_stroke(Rect::from_center_size(c + vec2(-1.0, 1.0), vec2(8.0, 8.0)), if classic { 1.0 } else { 1.5 }, s, egui::StrokeKind::Middle);
            // 後ろの window。その上端と右端が、前のものの先に表示される。
            let b = Rect::from_center_size(c + vec2(1.0, -1.0), vec2(8.0, 8.0));
            p.line_segment([pos2(b.left() + 2.0, b.top()), b.right_top()], s);
            p.line_segment([b.right_top(), pos2(b.right(), b.bottom() - 2.0)], s);
        }
        Kind::Close => {
            p.line_segment([c + vec2(-5.0, -5.0), c + vec2(5.0, 5.0)], s);
            p.line_segment([c + vec2(-5.0, 5.0), c + vec2(5.0, -5.0)], s);
        }
    }
}

/// window の edges と corners で resize する (最大化中はしない)。最後に、すべてのものの上に描かれるが、
/// 数 points の深さだけである。
pub fn resize_edges(ctx: &egui::Context) {
    edges(ctx, false);
}

/// 左右の edges のみで resize する。mini player はその contents の高さであるためである。
pub fn resize_sides(ctx: &egui::Context) {
    edges(ctx, true);
}

fn edges(ctx: &egui::Context, sides_only: bool) {
    // macOS は自身の frame を resize する。
    if !custom() || !shown(ctx) || maximized(ctx) {
        return;
    }
    let s = ctx.viewport_rect();
    let (l, r, t, b) = (s.left(), s.right(), s.top(), s.bottom());
    let edges = [
        (Rect::from_min_max(pos2(l + CORNER, t), pos2(r - CORNER, t + EDGE)), ResizeDirection::North, CursorIcon::ResizeNorth),
        (Rect::from_min_max(pos2(l + CORNER, b - EDGE), pos2(r - CORNER, b)), ResizeDirection::South, CursorIcon::ResizeSouth),
        (Rect::from_min_max(pos2(l, t + CORNER), pos2(l + EDGE, b - CORNER)), ResizeDirection::West, CursorIcon::ResizeWest),
        (Rect::from_min_max(pos2(r - EDGE, t + CORNER), pos2(r, b - CORNER)), ResizeDirection::East, CursorIcon::ResizeEast),
        (Rect::from_min_max(pos2(l, t), pos2(l + CORNER, t + EDGE)), ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (Rect::from_min_max(pos2(l, t), pos2(l + EDGE, t + CORNER)), ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (Rect::from_min_max(pos2(r - CORNER, t), pos2(r, t + EDGE)), ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (Rect::from_min_max(pos2(r - EDGE, t), pos2(r, t + CORNER)), ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (Rect::from_min_max(pos2(l, b - EDGE), pos2(l + CORNER, b)), ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (Rect::from_min_max(pos2(l, b - CORNER), pos2(l + EDGE, b)), ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (Rect::from_min_max(pos2(r - CORNER, b - EDGE), pos2(r, b)), ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
        (Rect::from_min_max(pos2(r - EDGE, b - CORNER), pos2(r, b)), ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
    ];
    // `window-buttons` と `notch-items` の上 (どちらも `Order::Foreground` で、click で最前面に移動する)。
    // 入力を受け取るのは下の細い strips のみである。各々は clicks と drags の両方を感知し
    // (focus なしで)、その下の buttons や notch drag strips が、外側の resize edge 上でも
    // hover や trigger を起こさないようにする。
    egui::Area::new(Id::unique("resize-edges"))
        .order(egui::Order::Tooltip)
        .sense(Sense::hover())
        .fixed_pos(s.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(s);
            for (i, (rect, dir, cursor)) in edges.into_iter().enumerate() {
                let side = matches!(dir, ResizeDirection::East | ResizeDirection::West);
                if sides_only && !side {
                    continue;
                }
                // sides は、他に何もない場合は全高にわたる。
                let rect = if sides_only { Rect::from_x_y_ranges(rect.x_range(), s.y_range()) } else { rect };
                // focus 可能ではない。そうでなければ Tab のために名前のない stops が12個できる。
                let resp = ui.interact(rect, Id::unique(("resize-edge", i)), Sense::CLICK | Sense::DRAG).on_hover_cursor(cursor);
                // press 自体で。edge が pointer に遅れないためである。
                if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                    ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
                }
            }
        });
}

/// main window。`main` から得る。その全体の area が app の描画用である。
///
/// winit の frameless window は上部に沿って1 pixel の system frame を保持する (window の
/// 描画可能 area を1 pixel 下へ移動し、Windows が drop shadow を描き続けるようにする)。そしてそれは
/// app の上に暗い line として現れる。ここではその shift が元に戻されるため、描画可能 area は
/// window 全体となり、shadow は代わりに下部に沿った1 pixel の frame から
/// 得られる。その frame は app の最下部 row の下にあり、app は常にそれを
/// 不透明に描くため、決して現れない。winit が決めるその他の内容 (最大化時の work area) は
/// そのままである。
///
/// `gl_vendor` は、OpenGL が描画する場合の OpenGL driver の vendor。[`drop_caption`] を参照。
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn set_hwnd(hwnd: *mut std::ffi::c_void, gl_vendor: Option<&str>) {
    #[cfg(windows)]
    if custom() {
        frame::init(hwnd, drop_caption(gl_vendor, std::env::var("YTM_DROP_CAPTION").ok().as_deref()));
    }
}

/// frameless window が caption style もなしで済むかどうか (#196)。winit はそれを保持する
/// (snapping と minimize・maximize の animations のため)。window に caption が表示されなくてもである。古い chips (HD 5500) 向けの Intel の OpenGL drivers は、その場合、画像を
/// 古い chips (HD 5500) 向けの Intel の OpenGL drivers は、その場合、画像を caption のある
/// window の描画可能 area が始まる位置に置く。window より caption の高さだけ低い位置であり、
/// 一方 pointer は本来の位置に着地する。style を外す full screen と、
/// 描画可能 area が caption の下から始まる system title bar は、
/// それを所定の位置に表示する。style を外す代償はそれらの animations のみであるため、対象は
/// Intel の OpenGL のみである。`YTM_DROP_CAPTION=1` はどこでもそれを外し、`=0` は保持する。
#[cfg_attr(not(windows), allow(dead_code))]
fn drop_caption(gl_vendor: Option<&str>, forced: Option<&str>) -> bool {
    match forced {
        Some("1") => true,
        Some("0") => false,
        _ => gl_vendor.is_some_and(|v| v.to_ascii_lowercase().contains("intel")),
    }
}

/// macOS: main window の view。`main` から得る。
#[cfg(target_os = "macos")]
pub fn set_view(ns_view: *mut std::ffi::c_void) {
    mac::init(ns_view);
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::atomic::{AtomicPtr, Ordering};

    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSView, NSWindow, NSWindowButton, NSWindowStyleMask, NSWindowTitleVisibility};
    use objc2_foundation::{NSPoint, NSString, NSUserDefaults};

    static VIEW: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

    pub fn init(ns_view: *mut std::ffi::c_void) {
        VIEW.store(ns_view, Ordering::Relaxed);
    }

    /// traffic lights の左端を `left` に、その中央を window の上端から `center_y` 下に置く。または、
    /// `full` ではない場合 (mini player) は、window に title strip を戻す。
    /// 何かを変更する必要があったかどうか。
    pub fn sync(full: bool, center_y: f64, left: f64) -> bool {
        let ptr = VIEW.load(Ordering::Relaxed);
        if ptr.is_null() || MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: main window に対する winit の view。これは、これを呼ぶ app の loop が続く限り有効で、
        // main thread 上で使用される。
        let view = unsafe { &*(ptr as *const NSView) };
        let Some(window) = view.window() else { return false };
        let mask = window.styleMask();
        // Borderless は mini player である。full screen には macOS 独自の上部があり、下へ slide する。
        if !mask.contains(NSWindowStyleMask::Titled) || mask.contains(NSWindowStyleMask::FullScreen) {
            return false;
        }
        if !full {
            if !mask.contains(NSWindowStyleMask::FullSizeContentView) {
                return false;
            }
            // macOS は strip を新たに layout し、buttons は通常の位置に戻る。
            set_mask(&window, mask & !NSWindowStyleMask::FullSizeContentView);
            window.setTitlebarAppearsTransparent(false);
            window.setTitleVisibility(NSWindowTitleVisibility::Visible);
            return true;
        }
        if !mask.contains(NSWindowStyleMask::FullSizeContentView) {
            // mini player から戻った場合。または、pill の後に frame が戻ったときに、
            // winit がこれなしで mask を新たに設定した場合。
            set_mask(&window, mask | NSWindowStyleMask::FullSizeContentView);
        }
        if !window.titlebarAppearsTransparent() {
            window.setTitlebarAppearsTransparent(true);
            window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        }
        let Some(close) = window.standardWindowButton(NSWindowButton::CloseButton) else { return false };
        // buttons の bar とそれを保持するものを一体として移動する。pointer が buttons の上にある間の
        // buttons の highlight はそれらとともに移動する。buttons をその内側で移動すると、
        // それが元の場所に残ってしまった (winit#4466)。
        // SAFETY: AppKit 独自の views。これが実行される間、window により有効に保たれる。
        let Some(holder) = (unsafe { close.superview() }).and_then(|bar| unsafe { bar.superview() }) else { return false };
        let Some(frame_view) = (unsafe { holder.superview() }) else { return false };
        // window 独自の座標系で。その左下から上方向。
        let at = close.convertRect_toView(close.bounds(), None);
        let height = window.frame().size.height;
        let dx = left - at.origin.x;
        let down = center_y - (height - (at.origin.y + at.size.height / 2.0));
        if dx.abs() < 0.5 && down.abs() < 0.5 {
            return false;
        }
        let o = holder.frame().origin;
        let dy = if frame_view.isFlipped() { down } else { -down };
        holder.setFrameOrigin(NSPoint::new(o.x + dx, o.y + dy));
        true
    }

    /// window の style を変更し、app の area は元の大きさのままにする。strip の
    /// 出現や消失が、そうでなければその高さを area から奪うか加えてしまい、window の外側は同じままである
    /// (strip に合わせて大きさを決めた mini player は row を1つ失う)。
    /// 上端は所定の位置に留まる。
    fn set_mask(window: &NSWindow, mask: NSWindowStyleMask) {
        let content = || window.contentView().map(|v| v.frame().size.height);
        let before = content();
        window.setStyleMask(mask);
        if let (Some(before), Some(after)) = (before, content()) {
            let lost = before - after;
            if lost.abs() > 0.5 {
                let mut f = window.frame();
                f.origin.y -= lost;
                f.size.height += lost;
                window.setFrame_display(f, true);
            }
        }
    }

    pub enum DoubleClick {
        Zoom,
        Minimize,
        Nothing,
    }

    /// System Settings › Desktop & Dock › "Double-click a window's title bar to" が示す内容。
    pub fn double_click() -> DoubleClick {
        let defaults = NSUserDefaults::standardUserDefaults();
        match defaults.stringForKey(&NSString::from_str("AppleActionOnDoubleClick")).map(|s| s.to_string()).as_deref() {
            Some("Minimize") => DoubleClick::Minimize,
            Some("None") => DoubleClick::Nothing,
            Some(_) => DoubleClick::Zoom,
            // 古い systems: minimize のための switch。それ以外は zoom。
            None if defaults.boolForKey(&NSString::from_str("AppleMiniaturizeOnDoubleClick")) => DoubleClick::Minimize,
            None => DoubleClick::Zoom,
        }
    }
}

#[cfg(windows)]
mod frame {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
    use windows::Win32::Graphics::Gdi::{
        BLACK_BRUSH, ClientToScreen, FillRect, GetMonitorInfoW, GetStockObject, GetWindowDC, HBRUSH, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow, ReleaseDC,
        ScreenToClient,
    };
    use windows::Win32::UI::Controls::MARGINS;
    use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetClientRect, GetWindowLongW, GetWindowRect, HTMAXBUTTON, IsZoomed, MINMAXINFO, NCCALCSIZE_PARAMS, STYLESTRUCT, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongW, SetWindowPos, WM_GETMINMAXINFO, WM_MOUSEMOVE, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP,
        WM_CANCELMODE, WM_CAPTURECHANGED, WM_DPICHANGED, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCPAINT, WM_SIZE, WM_STYLECHANGING, WM_WINDOWPOSCHANGING, WINDOWPOS,
        WS_CAPTION,
    };

    /// `super::drop_caption` を参照。
    static NO_CAPTION: AtomicBool = AtomicBool::new(false);

    /// Windows 11。その snap layouts は、window が maximize button であると示す area の上に表示される。
    /// Windows 10 にはそれがなく、その window は元のままにされる。
    static SNAP_LAYOUTS: AtomicBool = AtomicBool::new(false);

    /// Windows から見た maximize button。その位置 (window の pixels 単位。描かれていない間は None) と、
    /// その上にある pointer。Windows は pointer を app の area ではなく
    /// frame に対する messages として送るため、egui はそれを見ない。
    struct SnapButton {
        rect: Option<RECT>,
        /// 前 frame に描かれたため、その上の pointer の state はまだ有効である。
        drawn: bool,
        hovered: bool,
        down: bool,
        clicked: bool,
        ctx: Option<egui::Context>,
    }

    static SNAP: Mutex<SnapButton> = Mutex::new(SnapButton { rect: None, drawn: false, hovered: false, down: false, clicked: false, ctx: None });

    pub fn init(hwnd: *mut std::ffi::c_void, no_caption: bool) {
        let hwnd = HWND(hwnd);
        NO_CAPTION.store(no_caption, Ordering::Relaxed);
        SNAP_LAYOUTS.store(crate::backdrop::windows_build().is_some_and(|build| build >= 22000), Ordering::Relaxed);
        // SAFETY: app 独自の window。それを作った thread 上にある (まだ隠れている。eframe は
        // 最初の frame の後にそれを表示する)。subclass は window が続く限り有効である。
        unsafe {
            if !SetWindowSubclass(hwnd, Some(proc), 1, 0).as_bool() {
                log::warn!("title bar: couldn't subclass the window");
                return;
            }
            let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: 1 });
            if no_caption {
                // winit が style を再び設定する際、subclass はそれを off に保つ。
                log::info!("title bar: window without the caption style");
                SetWindowLongW(hwnd, GWL_STYLE, GetWindowLongW(hwnd, GWL_STYLE) & !(WS_CAPTION.0 as i32));
            }
            // Windows に window の areas を再び尋ねさせる。
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// この frame で maximize button が再び描かれるまで、window にはそれがない。
    /// 前 frame に描かれなかった button (mini player、full screen) は pointer を解放する。
    pub fn snap_forget() {
        let mut s = SNAP.lock().unwrap();
        s.rect = None;
        if !std::mem::take(&mut s.drawn) {
            (s.hovered, s.down, s.clicked) = (false, false, false);
        }
    }

    /// `super::snap` を参照。
    pub fn snap(ui: &egui::Ui, hit: egui::Rect) -> super::Snap {
        if !SNAP_LAYOUTS.load(Ordering::Relaxed) {
            return super::Snap::default();
        }
        let ctx = ui.ctx();
        let ppp = ctx.pixels_per_point();
        // 最も近い位置ではなく上方向。上の resize strip に半分入った pixel row は、その strip のままになる。
        let px = |v: f32| (v * ppp).ceil() as i32;
        let mut s = SNAP.lock().unwrap();
        s.ctx.get_or_insert_with(|| ctx.clone());
        // dialog の下ではない。そこでは egui も button から pointer を遠ざける。
        if !ctx.memory(|m| m.allows_interaction(ui.layer_id())) {
            s.clicked = false;
            return super::Snap::default();
        }
        s.rect = Some(RECT { left: px(hit.left()), top: px(hit.top()), right: px(hit.right()), bottom: px(hit.bottom()) });
        s.drawn = true;
        super::Snap { hovered: s.hovered, down: s.down, clicked: std::mem::take(&mut s.clicked) }
    }

    /// maximize button の messages。ここで応答される。pointer が、window が `HTMAXBUTTON` と応答する場所に留まる間、Windows は snap layouts を表示し、それ以降は
    /// pointer の移動と press を frame のものとして送る。
    /// 通常どおり進むものについては None。
    fn snap_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let on_button = wparam.0 == HTMAXBUTTON as usize;
        let mut s = SNAP.lock().unwrap();
        let before = (s.hovered, s.down);
        let result = match msg {
            WM_NCHITTEST => {
                let r = s.rect?;
                // screen 座標。符号付き。main のものの左または上にある monitor。
                let mut p = POINT { x: lparam.0 as i16 as i32, y: (lparam.0 >> 16) as i16 as i32 };
                // SAFETY: app 独自の window。その point は自側のものである。
                let inside = unsafe { ScreenToClient(hwnd, &mut p) }.as_bool() && p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
                return inside.then_some(LRESULT(HTMAXBUTTON as isize));
            }
            WM_NCMOUSEMOVE if on_button => {
                if !s.hovered {
                    let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: hwnd, dwHoverTime: 0 };
                    // SAFETY: app 独自の window。その struct は自側のもので、大きさが設定されている。
                    let _ = unsafe { TrackMouseEvent(&mut track) };
                }
                s.hovered = true;
                // Windows へ渡す。Windows はそれによって snap layouts の timing を決める。
                None
            }
            // Windows へは渡さない。Windows は pointer を独自の loop に保持してしまうためである。
            // app の button は、click と同様に、離された時点で最大化または復元する。
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if on_button => {
                (s.hovered, s.down) = (true, true);
                Some(LRESULT(0))
            }
            WM_NCLBUTTONUP if on_button => {
                s.clicked |= std::mem::take(&mut s.down);
                Some(LRESULT(0))
            }
            // resize されたか、別の monitor の scale 上にある。button は移動し、次の
            // frame がそれを描く位置にある。
            WM_SIZE | WM_DPICHANGED => {
                s.rect = None;
                return None;
            }
            // button の外にあるか、Windows が取り消した press。その場合は click しない。
            WM_NCMOUSEMOVE | WM_NCMOUSELEAVE | WM_MOUSEMOVE | WM_CANCELMODE | WM_CAPTURECHANGED => {
                (s.hovered, s.down) = (false, false);
                None
            }
            _ => return None,
        };
        if ((s.hovered, s.down) != before || s.clicked)
            && let Some(ctx) = &s.ctx
        {
            ctx.request_repaint();
        }
        result
    }

    /// 確保された row は egui の clear の外にある。黒により DWM がそこに material を表示できる。
    fn clear_edge(hwnd: HWND) {
        if !crate::backdrop::shows() {
            return;
        }
        // SAFETY: app 独自の window。その rectangles は自側のもので、DC は解放される。
        unsafe {
            if !IsZoomed(hwnd).as_bool() {
                return;
            }
            let (mut outer, mut client, mut origin) = (RECT::default(), RECT::default(), POINT::default());
            if GetWindowRect(hwnd, &mut outer).is_err() || GetClientRect(hwnd, &mut client).is_err() || !ClientToScreen(hwnd, &mut origin).as_bool() {
                return;
            }
            let dc = GetWindowDC(Some(hwnd));
            if dc.is_invalid() {
                return;
            }
            let x = origin.x - outer.left;
            let y = origin.y - outer.top + client.bottom;
            let line = RECT { left: x, top: y, right: x + client.right, bottom: y + 1 };
            FillRect(dc, &line, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            ReleaseDC(Some(hwnd), dc);
        }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
        // SAFETY: Windows から window 独自の message で呼ばれる。WM_NCCALCSIZE で
        // wparam が設定されている場合、lparam は NCCALCSIZE_PARAMS を指す。WM_STYLECHANGING では STYLESTRUCT を、
        // WM_WINDOWPOSCHANGING では WINDOWPOS を指す。
        unsafe {
            if SNAP_LAYOUTS.load(Ordering::Relaxed)
                && let Some(result) = snap_message(hwnd, msg, wparam, lparam)
            {
                return result;
            }
            if msg == WM_STYLECHANGING && wparam.0 as i32 == GWL_STYLE.0 && NO_CAPTION.load(Ordering::Relaxed) {
                (*(lparam.0 as *mut STYLESTRUCT)).styleNew &= !WS_CAPTION.0;
            }
            // caption style がない場合。GLFW の frameless windows と同様である (#196)。work area まで最大化され、
            // activation や新しい title の際に旧式の title bar は描かれない。
            if NO_CAPTION.load(Ordering::Relaxed) {
                if msg == WM_GETMINMAXINFO {
                    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                    to_work_area(hwnd, &mut *(lparam.0 as *mut MINMAXINFO));
                    return result;
                }
                if msg == WM_WINDOWPOSCHANGING {
                    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                    let pos = &mut *(lparam.0 as *mut WINDOWPOS);
                    if IsZoomed(hwnd).as_bool() && !pos.flags.contains(SWP_NOSIZE) {
                        keep_to_work_area(hwnd, pos);
                    }
                    return result;
                }
                // activation は引き続き winit へ送られる。winit はそれで focus を追跡するためである。lparam -1 は
                // Windows にそのための frame の再描画をしないよう求めるため、旧式の title bar は表示されない。
                if msg == WM_NCACTIVATE {
                    DefSubclassProc(hwnd, msg, wparam, LPARAM(-1));
                    return LRESULT(1);
                }
                if msg == WM_NCPAINT {
                    clear_edge(hwnd);
                    return LRESULT(1);
                }
            }
            if msg != WM_NCCALCSIZE || wparam.0 == 0 {
                let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                if msg == WM_NCPAINT {
                    clear_edge(hwnd);
                }
                return result;
            }
            let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
            let proposed = params.rgrc[0];
            let result = DefSubclassProc(hwnd, msg, wparam, lparam);
            // winit の shift。同じ rectangle が1 pixel 下にある。それ以外はそれ自身の
            // sizing (最大化) であり、保持される。
            let r = params.rgrc[0];
            if (r.left, r.right, r.top, r.bottom) == (proposed.left, proposed.right, proposed.top + 1, proposed.bottom + 1) {
                params.rgrc[0] = proposed;
            }
            // 最大化された GPU window は monitor 全体を埋めることができ、Windows はその場合それを
            // screen へ直接提示する。blending がないため、window material は黒くなる。それより
            // 1 pixel 小さいと composited なままになる (Chromium も同様である)。
            if IsZoomed(hwnd).as_bool() {
                if crate::backdrop::active() != crate::backdrop::Backdrop::None {
                    params.rgrc[0].bottom -= 1;
                } else if fills_monitor(&params.rgrc[0]) {
                    // ちょうどその monitor の大きさ (taskbar が自動で隠れる状態で最大化された場合) では、
                    // 一部の drivers から exclusive full screen とみなされる。AMD の OpenGL は
                    // その時点から約80 MB 多くを保持する。screen の edge を1 pixel 超えるとそうはならず、
                    // 1 pixel 小さい場合とは異なり、何も表示されない。
                    params.rgrc[0].bottom += 1;
                }
            }
            result
        }
    }

    /// caption style がない場合、Windows は full-screen game に対して行うように、
    /// taskbar を含め monitor 全体にわたって window を最大化する。winit は引き続き app の area を
    /// work area に保つため、それを超えた strip は見えなかったが taskbar の clicks を奪った
    /// (#196)。最大化された場合は、GLFW の frameless windows と同様に、代わりに work area を埋める。
    fn to_work_area(hwnd: HWND, mm: &mut MINMAXINFO) {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: app 独自の window。`info` は自側のもので、大きさが設定されている。
        if !unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool() {
            return;
        }
        let (m, w) = (info.rcMonitor, info.rcWork);
        mm.ptMaxPosition = POINT { x: w.left - m.left, y: w.top - m.top };
        mm.ptMaxSize = POINT { x: w.right - w.left, y: w.bottom - w.top };
    }

    /// Windows は上記の最大化された大きさを main monitor のものとして扱い、それが
    /// その monitor を両方向に覆う場合、2つの monitors の差を加える。
    /// taskbar のある、少なくとも main のものと同じ大きさの monitor では、そこで大きさが与えられない場合は
    /// その work area として結果が出る。window はそれを超えて広がり、taskbar の上や
    /// 次の monitor へ広がり、そのすべてが何も描かない frame となった (#257)。そのため、最大化された
    /// work area より大きい最大化された window は、設定される時点でそれに戻される。
    fn keep_to_work_area(hwnd: HWND, pos: &mut WINDOWPOS) {
        let r = RECT { left: pos.x, top: pos.y, right: pos.x + pos.cx, bottom: pos.y + pos.cy };
        // SAFETY: app 独自の window。`r` は自側のものである。resize のみでは window の
        // monitor 上に留まる。move は、winit が最大化された window の area を保持する場所へ行く。
        let monitor = unsafe { if pos.flags.contains(SWP_NOMOVE) { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) } else { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) } };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: `info` は自側のもので、大きさが設定されている。
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            fit(pos, info.rcWork);
        }
    }

    /// `pos` が work area `w` より大きい場合に、それに保つ。その位置に置くか、window がある場所への
    /// resize のみでその大きさにする場合である。
    fn fit(pos: &mut WINDOWPOS, w: RECT) {
        let (cx, cy) = (w.right - w.left, w.bottom - w.top);
        if pos.cx <= cx && pos.cy <= cy {
            return;
        }
        if pos.flags.contains(SWP_NOMOVE) {
            (pos.cx, pos.cy) = (pos.cx.min(cx), pos.cy.min(cy));
        } else {
            (pos.x, pos.y, pos.cx, pos.cy) = (w.left, w.top, cx, cy);
        }
    }

    /// `r` が、それがある monitor の全体を覆うかどうか。window が別の monitor へ
    /// 移動する間は、移動先の monitor のものである。
    fn fills_monitor(r: &RECT) -> bool {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: `r` と `info` は自側のもので、`info` は大きさが設定されている。
        if !unsafe { GetMonitorInfoW(MonitorFromRect(r, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool() {
            return false;
        }
        let m = info.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }

    #[cfg(test)]
    mod tests {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{SWP_NOMOVE, SWP_NOZORDER, WINDOWPOS};

        use super::fit;

        /// #257 の monitors。1920x1080 の main のものと、その上にある 2560x1440 のもので、後者の
        /// taskbar は48 pixels を占める。
        const WORK: RECT = RECT { left: 0, top: -1440, right: 2560, bottom: -48 };

        /// Windows は work area の大きさを、2つの monitors の差だけ広げる。
        /// 上のものの左上から 3200x1752。
        #[test]
        fn maximized_on_a_bigger_monitor_stays_on_its_work_area() {
            let mut pos = WINDOWPOS { x: 0, y: -1440, cx: 3200, cy: 1752, flags: SWP_NOZORDER, ..Default::default() };
            fit(&mut pos, WORK);
            assert_eq!((pos.x, pos.y, pos.cx, pos.cy), (0, -1440, 2560, 1392));
            assert_eq!(pos.flags, SWP_NOZORDER);
        }

        /// resize のみでは window は移動しない。その monitor へも、他の monitor へも。
        #[test]
        fn a_resize_alone_stays_where_it_is() {
            let mut pos = WINDOWPOS { x: 0, y: 0, cx: 4000, cy: 1000, flags: SWP_NOZORDER | SWP_NOMOVE, ..Default::default() };
            fit(&mut pos, WORK);
            assert_eq!((pos.x, pos.y, pos.cx, pos.cy), (0, 0, 2560, 1000));
            assert_eq!(pos.flags, SWP_NOZORDER | SWP_NOMOVE);
        }

        /// 既に work area 内にある (より小さいか同じ monitor)。元のままである。
        #[test]
        fn within_the_work_area_is_left_alone() {
            let mut pos = WINDOWPOS { x: 0, y: -1440, cx: 2560, cy: 1392, flags: SWP_NOZORDER, ..Default::default() };
            fit(&mut pos, WORK);
            assert_eq!((pos.x, pos.y, pos.cx, pos.cy), (0, -1440, 2560, 1392));
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::{Rect, pos2, vec2};

    use super::{Choice, NOTCH_BUTTON, NOTCH_H, NOTCH_PAD_EDGE, NOTCH_TOP, window_button_hit};

    #[test]
    fn close_button_hit_reaches_top_right_corner() {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0));
        let close_r = Rect::from_min_size(pos2(screen.right() - NOTCH_PAD_EDGE - NOTCH_BUTTON.x, NOTCH_TOP), NOTCH_BUTTON);
        let close_hit = window_button_hit(close_r, screen, NOTCH_H, true);
        assert!(close_hit.contains(pos2(screen.right(), screen.top())));
        assert!(close_hit.contains(pos2(close_r.center().x, NOTCH_H)));
        let max_r = close_r.translate(vec2(-(NOTCH_BUTTON.x + 2.0), 0.0));
        let max_hit = window_button_hit(max_r, screen, NOTCH_H, false);
        assert!(max_hit.contains(pos2(max_r.center().x, screen.top())));
        assert!(!max_hit.contains(pos2(screen.right(), screen.top())));
    }

    #[test]
    fn only_intel_opengl_drops_the_caption_style_unless_forced() {
        use super::drop_caption;
        assert!(drop_caption(Some("Intel"), None));
        assert!(!drop_caption(Some("NVIDIA Corporation"), None));
        assert!(!drop_caption(None, None));
        assert!(drop_caption(None, Some("1")));
        assert!(!drop_caption(Some("Intel"), Some("0")));
        assert!(!drop_caption(Some("ATI Technologies Inc."), Some("")));
    }

    #[test]
    fn linux_draws_its_own_title_bar_only_where_the_desktop_draws_none() {
        assert!(Choice::Auto.own(true, "GNOME"));
        assert!(Choice::Auto.own(true, "ubuntu:GNOME"));
        // XWayland windows には desktop の frame が付く。
        assert!(!Choice::Auto.own(false, "GNOME"));
        assert!(!Choice::Auto.own(true, "KDE"));
        assert!(!Choice::Auto.own(true, ""));
        assert!(Choice::Own.own(false, "KDE"));
        assert!(!Choice::System.own(true, "GNOME"));
    }
}
#[cfg(test)]
mod tap_tests {
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};

    /// title bar strip への2回の clicks。`gap` 秒と `dx` points 離れている。指
    /// (egui-winit が tap を送る方法。pointer の events を伴う touch) または mouse による。
    /// 2回目が最大化するかどうかは、`drag_area` が決めるとおりである。
    fn second_is_double(finger: bool, gap: f64, dx: f32) -> bool {
        let doubles = toggles(finger, &[(0.5, 0.0), (0.5 + gap, dx)]);
        assert!(doubles <= 1);
        doubles == 1
    }

    /// (秒、右方向の points) における title bar strip への clicks。window が
    /// 最大化または復元する回数。
    fn toggles(finger: bool, clicks: &[(f64, f32)]) -> usize {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx, "", &[]);
        let click = |t: f64, p: Pos2, id: u64| {
            let touch = |phase| Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(id), phase, pos: p, force: None };
            let button = |pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            match finger {
                true => vec![(t, vec![touch(egui::TouchPhase::Start), Event::PointerMoved(p), button(true)]), (t + 0.08, vec![touch(egui::TouchPhase::End), button(false), Event::PointerGone])],
                false => vec![(t, vec![Event::PointerMoved(p), button(true)]), (t + 0.08, vec![button(false)])],
            }
        };
        let mut frames = vec![(0.0, vec![])];
        for (n, &(t, dx)) in clicks.iter().enumerate() {
            frames.extend(click(t, pos2(300.0 + dx, 20.0), n as u64 + 1));
        }
        let mut doubles = 0;
        for (t, events) in frames {
            let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(t), events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                let strip = super::drag_strip(ui, Rect::from_min_size(Pos2::ZERO, vec2(800.0, 50.0)), "test");
                doubles += usize::from(super::toggles(ui, &strip));
            });
            out.textures_delta.clear();
        }
        doubles
    }

    /// 素早い triple tap は一度だけ最大化する。egui が double-click として扱う taps の
    /// pair がどれであってもである。
    #[test]
    fn a_quick_triple_tap_maximizes_once() {
        assert_eq!(toggles(true, &[(0.5, 0.0), (0.65, 0.0), (0.8, 0.0)]), 1);
        assert_eq!(toggles(true, &[(0.5, 0.0), (0.85, 0.0), (1.0, 0.0)]), 1);
    }

    #[test]
    fn a_finger_double_taps_the_title_bar_as_a_finger_lands() {
        // egui の double-click が既に扱う内容。
        assert!(second_is_double(true, 0.15, 0.0));
        // 指の2回目の tap が、最初のものから少し横、または少し後にある。
        assert!(second_is_double(true, 0.15, 8.0));
        assert!(second_is_double(true, 0.35, 0.0));
        // 遅すぎるか、別の場所である。2回の taps。
        assert!(!second_is_double(true, 0.5, 0.0));
        assert!(!second_is_double(true, 0.15, 60.0));
    }

    #[test]
    fn the_mouse_double_clicks_as_before() {
        assert!(second_is_double(false, 0.15, 0.0));
        assert!(!second_is_double(false, 0.15, 8.0));
        assert!(!second_is_double(false, 0.35, 0.0));
    }
}
