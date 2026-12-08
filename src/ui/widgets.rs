//! 再利用可能で、手描きの widget です。カスタム描画されるすべてのものにはアクセシブルな名前が付けられ
//! (`named`)、スクリーンリーダーと UI Automation がそれを見て呼び出せるようにします。

use std::sync::Arc;

use egui::layers::ShapeIdx;
use egui::{Align2, Color32, CornerRadius, Mesh, Pos2, Rect, Response, Sense, Shape, Ui, Vec2, pos2, vec2};

use super::Action;
use crate::model::{Card, Link, Shelf, ShelfKind, Target, Thumb, Track, pick_thumb, sized};
use crate::theme::{self, icon};
use crate::ytm::SongRating;

pub fn named(resp: Response, name: &str) -> Response {
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    resp
}

/// 1行のテキストを `width` に合わせて省略記号で切り詰めたものです。右から左へのテキストは
/// 表示順 (`bidi`) に置かれ、収まらない場合はその末尾 (左側) で切られます。
pub fn galley(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    galley_based(ui, text, font, color, width, None)
}

/// インターフェース自体のテキストは、その言語の方向に読みます。文が何で始まってもです。
pub fn ui_base() -> Option<bool> {
    crate::i18n::rtl().then_some(true)
}

/// [`galley`] で、`base` が言うとおりに右から左へ読むか否かです (`None`: 方向を持つ
/// 最初の文字によります; [`crate::bidi::job_based`] を参照)。
pub fn galley_based(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32, base: Option<bool>) -> std::sync::Arc<egui::Galley> {
    let width = width.max(10.0);
    let rtl = base.unwrap_or_else(|| crate::bidi::rtl_base(text));
    let mut job = if !crate::bidi::has_rtl(text) {
        egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color)
    } else if rtl {
        crate::bidi::job_based(&rtl_fit(ui, text, &font, width), font, color, Some(true))
    } else {
        crate::bidi::job_based(text, font, color, Some(false))
    };
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    ui.fonts_mut(|f| f.layout_job(job))
}

/// 右から左への `text` で、`width` に収まるまで論理的な末尾を "…" で短くしたものです
/// (egui は右側、つまり行の開始を切ってしまいます)。
fn rtl_fit(ui: &Ui, text: &str, font: &egui::FontId, width: f32) -> String {
    let fits = |s: &str| ui.fonts_mut(|f| f.layout_job(crate::bidi::job(s, font.clone(), Color32::WHITE)).size().x) <= width;
    if fits(text) {
        return text.to_owned();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let cut = |n: usize| format!("{}…", text[..chars.get(n).map_or(text.len(), |c| c.0)].trim_end());
    // 省略記号付きで収まる最大の文字数です。
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&cut(mid)) { lo = mid } else { hi = mid - 1 }
    }
    cut(lo)
}

/// `pos` にあるテキストの行で、その末尾は、`width` で切り詰められた場合、`fade` ポイントにわたってフェードします。
pub fn faded_text_at(ui: &Ui, pos: Pos2, text: &str, font: egui::FontId, color: Color32, width: f32, fade: f32) -> Rect {
    let g = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let rect = Rect::from_min_size(pos, vec2(g.size().x.min(width), g.size().y));
    if g.size().x <= width || fade <= 0.0 {
        let cut = g.size().x > width;
        ui.painter().with_clip_rect(rect.expand2(vec2(0.0, 2.0))).galley(pos, g, color);
        if cut && color.a() >= 16 {
            tip_full_text(ui, rect, text);
        }
        return rect;
    }
    // glyph 自体のメッシュで、各頂点の alpha は縁への近さによります。
    let mut mesh = egui::Mesh::with_texture(egui::TextureId::default());
    let [w, h] = ui.ctx().fonts(|f| f.font_image_size());
    for row in &g.rows {
        for gl in &row.row.glyphs {
            let uv = gl.uv_rect;
            if uv.is_nothing() {
                continue;
            }
            let r = Rect::from_min_size(pos + row.pos.to_vec2() + gl.pos.to_vec2() + uv.offset, uv.size);
            let a = |x: f32| ((pos.x + width - x) / fade).clamp(0.0, 1.0);
            let base = mesh.vertices.len() as u32;
            let u = |x: u16| x as f32 / w as f32;
            let v = |y: u16| y as f32 / h as f32;
            let c = |x: f32| theme::with_alpha(color, a(x));
            mesh.vertices.push(egui::epaint::Vertex { pos: r.left_top(), uv: pos2(u(uv.min[0]), v(uv.min[1])), color: c(r.left()) });
            mesh.vertices.push(egui::epaint::Vertex { pos: r.right_top(), uv: pos2(u(uv.max[0]), v(uv.min[1])), color: c(r.right()) });
            mesh.vertices.push(egui::epaint::Vertex { pos: r.right_bottom(), uv: pos2(u(uv.max[0]), v(uv.max[1])), color: c(r.right()) });
            mesh.vertices.push(egui::epaint::Vertex { pos: r.left_bottom(), uv: pos2(u(uv.min[0]), v(uv.max[1])), color: c(r.left()) });
            mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    ui.painter().with_clip_rect(rect.expand2(vec2(0.0, 2.0))).add(egui::Shape::mesh(mesh));
    if color.a() >= 16 {
        tip_full_text(ui, rect, text);
    }
    rect
}

/// 折り返されたテキストで、最大 `rows` 行です。
pub fn galley_wrapped(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    galley_wrapped_based(ui, text, font, color, width, rows, None)
}

/// [`galley_wrapped`] で、`base` が言うとおりに右から左へ読むか否かです ([`galley_based`] を参照)。
pub fn galley_wrapped_based(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    rows: usize,
    base: Option<bool>,
) -> std::sync::Arc<egui::Galley> {
    let width = width.max(10.0);
    if !crate::bidi::has_rtl(text) {
        let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
        job.wrap.max_rows = rows;
        job.wrap.break_anywhere = false;
        job.wrap.overflow_character = Some('…');
        return ui.fonts_mut(|f| f.layout_job(job));
    }
    // 読む順序で折り返し、その後各行を個別に表示順に置きます (テキスト全体を
    // 先に並べ替えると、最初の行が文の末尾から始まってしまいます)。行は
    // ここで計測して求められます: 整形された行の glyph はその文字を数えません
    // (لا は1つの glyph で2文字です)。そのためそれでテキストを切ると単語が分割されてしまいます。
    let measure = |s: &str| ui.fonts_mut(|f| f.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE).size().x);
    let rows_text = wrap_rows(text, width, rows, measure);
    let rtl = base.unwrap_or_else(|| crate::bidi::rtl_base(text));
    ui.fonts_mut(|f| f.layout_job(crate::bidi::job_based(&rows_text.join("\n"), font, color, Some(rtl))))
}

/// `measure` により `width` より広くない行に置かれた `text` で、単語の間で区切られ、最大
/// `rows` 行までで、続きがあった場合は最後が "…" で終わります。行より広い単語は
/// それだけで1行を持ちます。
fn wrap_rows(text: &str, width: f32, rows: usize, measure: impl Fn(&str) -> f32) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut more = false;
    'lines: for line in text.split('\n') {
        let mut row = String::new();
        for word in line.split(' ').filter(|w| !w.is_empty()) {
            let joined = if row.is_empty() { word.to_owned() } else { format!("{row} {word}") };
            if row.is_empty() || measure(&joined) <= width {
                row = joined;
                continue;
            }
            out.push(std::mem::replace(&mut row, word.to_owned()));
            if out.len() == rows {
                more = true;
                break 'lines;
            }
        }
        out.push(row);
        if out.len() == rows {
            more = text.split('\n').count() > rows;
            break;
        }
    }
    if more && let Some(last) = out.last_mut() {
        let mut words: Vec<&str> = last.split(' ').collect();
        while words.len() > 1 && measure(&format!("{}…", words.join(" "))) > width {
            words.pop();
        }
        *last = format!("{}…", words.join(" "));
    }
    out
}

/// インターフェース自体のテキストの段落で、そこにある幅全体にわたり、右から左への文字がある場合は表示
/// 順になり、右から左への言語では右から始まります。(egui のラベルはその単語を左から右へ並べてしまいます。)
///
pub fn note(ui: &mut Ui, text: &str, font: egui::FontId, color: Color32) -> Response {
    if !crate::bidi::has_rtl(text) {
        return ui.label(egui::RichText::new(text).font(font).color(color));
    }
    let w = ui.available_width();
    let g = galley_wrapped_based(ui, text, font, color, w, usize::MAX, ui_base());
    let (rect, resp) = ui.allocate_exact_size(vec2(w, g.size().y), Sense::hover());
    let x = if crate::i18n::rtl() { rect.right() - g.size().x } else { rect.left() };
    ui.painter().galley(pos2(x, rect.top()), g, color);
    resp
}

/// インターフェース自体の短いテキストで、ラベルやヒントとしてのもので、表示順です (次を参照
/// [`note`])。
pub fn ui_text(text: &str, font: egui::FontId, color: Color32) -> egui::WidgetText {
    if !crate::bidi::has_rtl(text) {
        return egui::RichText::new(text).font(font).color(color).into();
    }
    crate::bidi::job_based(text, font, color, ui_base()).into()
}

/// `g` が `text` と比較して省略記号で切り詰められたかどうかです (egui の
/// LTR 折り返しと自前の RTL 切り詰めヘルパーの両方を対象とします)。
pub fn is_elided(g: &egui::Galley, text: &str) -> bool {
    if g.elided {
        return true;
    }
    let Some(last) = g.text().lines().last() else { return false };
    let orig_last = text.lines().last().unwrap_or(text);
    (last.starts_with('…') && !orig_last.starts_with('…')) || (last.ends_with('…') && !orig_last.ends_with('…'))
}

/// `g` が収まるよう切り詰められた場合に、`text` をホバーツールチップに表示します。
/// `Sense::hover()` を使うため、親の行、カード、ボタンはクリックとホバーの
/// 状態を保持し、無効化された widget でも機能します (無効化された設定行など)。
pub fn tip_if_elided(ui: &Ui, rect: Rect, g: &egui::Galley, text: &str) {
    if is_elided(g, text) {
        tip_full_text(ui, rect, text);
    }
}

/// `g` を `pos` に描き、`g` が切り詰められた場合は `text` をホバーツールチップに表示します。
pub fn galley_tipped(ui: &Ui, pos: Pos2, g: std::sync::Arc<egui::Galley>, color: Color32, text: &str) {
    ui.painter().galley(pos, g.clone(), color);
    tip_if_elided(ui, Rect::from_min_size(pos, g.size()), &g, text);
}

fn tip_full_text(ui: &Ui, rect: Rect, text: &str) {
    if text.is_empty() || ui.is_sizing_pass() {
        return;
    }
    let id = ui.scope_id().with(("elided-tip", text, rect.left() as i32, rect.top() as i32));
    let resp = ui.interact(rect, id, Sense::hover());
    if resp.enabled() {
        resp.on_hover_text(text);
    } else {
        resp.on_disabled_hover_text(text);
    }
}

/// 1行の切り詰められたテキストを描き、その境界と省略されたかどうかを返します。
/// ホバー widget を登録しません (その上にクリック可能な widget を置く呼び出し元用です)。
pub fn text_at_elided(ui: &Ui, pos: Pos2, text: &str, font: egui::FontId, color: Color32, width: f32) -> (Rect, bool) {
    let g = galley(ui, text, font, color, width);
    let rect = Rect::from_min_size(pos, g.size());
    let elided = is_elided(&g, text);
    ui.painter().galley(pos, g, color);
    (rect, elided)
}

pub fn text_at(ui: &Ui, pos: Pos2, text: &str, font: egui::FontId, color: Color32, width: f32) -> Rect {
    let (rect, elided) = text_at_elided(ui, pos, text, font, color, width);
    if elided && color.a() >= 16 {
        tip_full_text(ui, rect, text);
    }
    rect
}

/// [`title_at`] で、ホバー widget を登録せずにタイトルが省略されたかどうかを返します
/// (返された rect の上にクリック可能な widget を置く呼び出し元用です)。
pub fn title_at_elided(ui: &Ui, pos: Pos2, title: &str, explicit: bool, font: egui::FontId, color: Color32, width: f32) -> (Rect, bool) {
    if !explicit {
        return text_at_elided(ui, pos, title, font, color, width);
    }
    let ppp = ui.ctx().pixels_per_point();
    let side = (font.size * 0.8 * ppp).round().max(9.0); // 物理ピクセル単位です
    let gap = (side * 0.4).round() / ppp;
    let (r, elided) = text_at_elided(ui, pos, title, font, color, width - side / ppp - gap);
    let snap = |v: f32| (v * ppp).round() / ppp;
    let b = Rect::from_min_size(pos2(snap(r.right() + gap), snap(r.center().y - side / ppp / 2.0)), Vec2::splat(side / ppp));
    // サイズごとに一度作られるマスクから描かれます: 1 texel が画面の1ピクセルで、鮮明に保たれます。
    // 現在のスケールのマスクだけが保持されます: 新しいスケールは古いものを捨てます。
    type Masks = (f32, std::collections::HashMap<usize, egui::TextureHandle>);
    let side = side as usize;
    let id = egui::Id::unique("explicit-badge");
    let cached = ui.ctx().data_mut(|d| {
        let (scale, masks) = d.get_temp_mut_or_default::<Masks>(id);
        if *scale != ppp {
            *scale = ppp;
            masks.clear();
        }
        masks.get(&side).cloned()
    });
    let tex = cached.unwrap_or_else(|| {
        let t = ui.ctx().load_texture("explicit-badge", badge_mask(side), egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Masks>(id).1.insert(side, t.clone()));
        t
    });
    ui.painter().image(tex.id(), b, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), color);
    (r.union(b), elided)
}

/// 曲のタイトルに続いて、YouTube Music が explicit な曲に付ける "E" です: タイトルの
/// 自体の `color` の正方形に E を切り抜いたもので、後ろにあるものが透けて見えます。
pub fn title_at(ui: &Ui, pos: Pos2, title: &str, explicit: bool, font: egui::FontId, color: Color32, width: f32) -> Rect {
    let (rect, elided) = title_at_elided(ui, pos, title, explicit, font, color, width);
    if elided && color.a() >= 16 {
        tip_full_text(ui, rect, title);
    }
    rect
}

/// E が切り抜かれた角丸の正方形で、一辺が `side` ピクセルで、色付け用の白いカバレッジ
/// (ピクセルあたり 8×8 サンプル) として表します: 滑らかな縁で、E は後ろにあるものを示します。
fn badge_mask(side: usize) -> egui::ColorImage {
    let s = side as f32;
    let radius = s * 0.24;
    // E で、一辺に対する割合です。
    let (x0, x1, y0, y1, t, arm) = (0.34, 0.68, 0.22, 0.78, 0.12, 0.63);
    let in_e = |x: f32, y: f32| {
        (x0..x1).contains(&x)
            && (y0..y1).contains(&y)
            && (x < x0 + t || y < y0 + t || y > y1 - t || ((y - 0.5).abs() < t / 2.0 && x < arm))
    };
    let in_square = |x: f32, y: f32| {
        let dx = (radius - x).max(x - (s - radius)).max(0.0);
        let dy = (radius - y).max(y - (s - radius)).max(0.0);
        dx * dx + dy * dy <= radius * radius
    };
    const N: usize = 8;
    let pixels = (0..side * side)
        .map(|i| {
            let (px, py) = ((i % side) as f32, (i / side) as f32);
            let hits = (0..N * N)
                .filter(|j| {
                    let x = px + ((j % N) as f32 + 0.5) / N as f32;
                    let y = py + ((j / N) as f32 + 0.5) / N as f32;
                    in_square(x, y) && !in_e(x / s, y / s)
                })
                .count();
            Color32::from_white_alpha((hits * 255 / (N * N)) as u8)
        })
        .collect();
    egui::ColorImage { size: [side, side], source_size: vec2(s, s), pixels }
}

/// スクリーンリーダーが曲を呼ぶものです: そのタイトルと、explicit かどうかです。
pub fn song_name(title: &str, explicit: bool) -> std::borrow::Cow<'_, str> {
    if explicit { crate::tr!("player-song-explicit", title = title).into() } else { title.into() }
}

/// アーティスト名がリンクである1行のテキストです: ホバーで下線が引かれ、クリックで
/// アーティストのページを開きます。チャンネル id がない名前はプレーンテキストのままです。
#[allow(clippy::too_many_arguments)]
pub fn linked_text(
    ui: &Ui,
    pos: Pos2,
    text: &str,
    links: &[Link],
    font: egui::FontId,
    color: Color32,
    width: f32,
    acts: &mut Vec<Action>,
) -> Rect {
    let g = galley(ui, text, font, color, width);
    let rect = Rect::from_min_size(pos, g.size());
    // 名前は表示されたとおりのテキストの中で見つかります: 右から左へのテキストは並べ替えられ、その名前も
    // 一緒に並べ替えられ、読む順序では来なくなります。
    let shown = g.job.text.clone();
    let rtl = crate::bidi::has_rtl(text);
    let mut search_from = 0;
    for (i, l) in links.iter().enumerate() {
        let Some(id) = &l.id else { continue };
        let name = crate::bidi::visual(&l.name);
        let from = if rtl { 0 } else { search_from };
        let Some(off) = shown[from..].find(name.as_ref()) else { continue };
        let start = from + off;
        let end = start + name.len();
        search_from = end;
        let c0 = shown[..start].chars().count();
        let c1 = shown[..end].chars().count();
        let x0 = g.pos_from_cursor(egui::text::CCursor::new(c0)).min.x;
        let x1 = g.pos_from_cursor(egui::text::CCursor::new(c1)).min.x;
        if x1 - x0 < 2.0 {
            continue; // 切り詰められてなくなります
        }
        let r = Rect::from_min_max(pos2(pos.x + x0, rect.top()), pos2(pos.x + x1, rect.bottom()));
        let resp = ui.interact(r, ui.scope_id().with(("artist-link", text, i, pos.x as i32, pos.y as i32)), Sense::click());
        let resp = named(resp, &l.name).on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.hovered() {
            ui.painter().hline(r.x_range(), r.bottom() - 1.0, egui::Stroke::new(1.0, color));
        }
        if resp.clicked() {
            acts.push(Action::Open(Target::Artist(id.clone())));
        }
    }
    ui.painter().galley(pos, g.clone(), color);
    if color.a() >= 16 {
        tip_if_elided(ui, rect, &g, text);
    }
    rect
}

pub fn icon_at(ui: &Ui, center: Pos2, glyph: char, size: f32, color: Color32) {
    // それに対するテーマ自体のアイコンです。ほとんどのテーマにはありません。
    if !crate::preset::active().app.icons.is_empty() && super::vector::name_of(glyph).is_some_and(|name| super::vector::paint(ui, name, center, size * 1.1, color)) {
        return;
    }
    // 好かれた曲が示すのと同じ鮮明なハートで、フォントのものではありません: メニューには両方が表示されます (#505)。
    if glyph == theme::icon::HEART {
        heart(ui, center, size, 0.0, color, color);
        return;
    }
    // 描かれた形の中央に配置されます: egui はこれらの glyph をそのボックス内で左寄せに配置し
    // (フォントのサイドベアリングを落として) 少し上に置くため、ボックスの中央合わせはずれます。
    let g = ui.painter().layout_no_wrap(glyph.to_string(), theme::icon_font(size), color);
    let ink = g.mesh_bounds;
    let pos = if ink.is_positive() { center - ink.center().to_vec2() } else { center - g.size() / 2.0 };
    // Play は三角形です: そのボックスの中央に配置すると、その重みは左にあります。その重心を中央にします。
    let pos = if glyph == theme::icon::PLAY { pos + vec2(0.083 * size, 0.0) } else { pos };
    ui.painter().galley(pos, g, color);
}

/// そのパラメトリック曲線から描かれたハートです: アウトラインで、`fill` (0..1) で塗りつぶされます。
/// アイコンフォントにはアウトラインしかなく、好かれた曲は一目で分かる必要があります。
pub fn heart(ui: &Ui, center: Pos2, size: f32, fill: f32, outline: Color32, fill_color: Color32) {
    if fill > 0.0 {
        super::vector::heart(ui, center, size, true, theme::with_alpha(fill_color, fill * fill_color.a() as f32 / 255.0));
    }
    super::vector::heart(ui, center, size, false, outline);
}

/// 何かが途中であることを示すものです: スピナー、または一部のテーマでは形が変形するものです。
pub fn loader(ui: &mut Ui) {
    if !crate::preset::active().app.morph_loader {
        ui.spinner();
        return;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(ui.spacing().interact_size.y), Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    let c = rect.center();
    let r = rect.width() * 0.46;
    // それが回るにつれて出入りする葉: 3、5、8、...
    const SHAPES: [f32; 4] = [3.0, 5.0, 8.0, 12.0];
    let phase = t * 0.8;
    let (a, b) = (SHAPES[phase as usize % 4], SHAPES[(phase as usize + 1) % 4]);
    let k = theme::ease_in_out(phase.fract());
    let color = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let pts: Vec<Pos2> = (0..64).map(|i| {
        let ang = i as f32 / 64.0 * std::f32::consts::TAU;
        let wave = |n: f32| (ang * n + t).cos() * 0.14;
        let rr = r * (0.82 + wave(a) * (1.0 - k) + wave(b) * k);
        c + vec2((ang + t * 0.5).cos(), (ang + t * 0.5).sin()) * rr
    }).collect();
    ui.painter().add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
}

/// キーボードフォーカスがあるものに対するテーマのリングです。
pub fn focus_ring(ui: &Ui, resp: &Response, rect: Rect, radius: f32) {
    let Some(f) = crate::preset::active().app.controls.focus.as_ref() else { return };
    if !resp.has_focus() {
        return;
    }
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let c = crate::preset::paint(&f.color, accent);
    let outer = rect.expand(f.px + f.inner_px);
    ui.painter().rect_stroke(outer, radius + f.px + f.inner_px, egui::Stroke::new(f.px, c), egui::StrokeKind::Inside);
    if f.inner_px > 0.0 {
        ui.painter().rect_stroke(rect.expand(f.inner_px), radius + f.inner_px, egui::Stroke::new(f.inner_px, Color32::BLACK), egui::StrokeKind::Inside);
    }
}

/// テーマの角を持つ角丸の rect です: それらを持つ場所では squircle です。
pub fn fill_rounded(ui: &Ui, rect: Rect, radius: f32, fill: Color32) {
    if crate::preset::active().app.squircle && radius >= 4.0 {
        ui.painter().add(egui::Shape::convex_polygon(squircle(rect, radius), fill, egui::Stroke::NONE));
    } else {
        ui.painter().rect_filled(rect, radius, fill);
    }
}

/// `rect` のアウトラインで、`corner-shape: superellipse(2)` の角が `r` です。
pub fn squircle(rect: Rect, r: f32) -> Vec<Pos2> {
    const STEPS: usize = 10;
    let r = r.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let mut pts = Vec::with_capacity((STEPS + 1) * 4);
    let corners = [(rect.right() - r, rect.top() + r, 1.0, -1.0, false), (rect.right() - r, rect.bottom() - r, 1.0, 1.0, true), (rect.left() + r, rect.bottom() - r, -1.0, 1.0, false), (rect.left() + r, rect.top() + r, -1.0, -1.0, true)];
    for (cx, cy, sx, sy, flip) in corners {
        for i in 0..=STEPS {
            let a = i as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
            let a = if flip { std::f32::consts::FRAC_PI_2 - a } else { a };
            // |x|^4 + |y|^4 = 1: 周回し、右上で x が 0 から 1 へ行きます。
            // 4分の1回転の `cos` はゼロをわずかに下回り、その根は数になりません。
            let (x, y) = (a.sin().max(0.0).sqrt(), a.cos().max(0.0).sqrt());
            pts.push(pos2(cx + sx * x * r, cy + sy * y * r));
        }
    }
    pts
}

/// ホバーハローがアニメーションする円形のアイコンボタンです。
pub fn icon_button(ui: &mut Ui, glyph: char, size: f32, name: &str, active: bool) -> Response {
    icon_button_turning(ui, glyph, size, name, active, None)
}

/// ホバーで大きくなり回る `icon_button` です: `[scale, degrees]`。
pub fn icon_button_turning(ui: &mut Ui, glyph: char, size: f32, name: &str, active: bool, hover: Option<[f32; 2]>) -> Response {
    let d = size + 16.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(d), Sense::click());
    let resp = named(resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let c = &crate::preset::active().app.controls;
    let turned = hover.map_or(0.0, |_| theme::anim_bool(ui.ctx(), resp.id.with("turn"), resp.hovered(), 0.3));
    let [grow, degrees] = hover.map_or([1.0, 0.0], |[s, a]| [1.0 + (s - 1.0) * turned, a * turned]);
    if h > 0.0 {
        ui.painter().circle_filled(rect.center(), d / 2.0 * grow, theme::glass(0.10 * h));
        if c.ghost_outline.max(c.hover_border) > 0.0 {
            ui.painter().circle_stroke(rect.center(), d / 2.0 * grow, egui::Stroke::new(1.0, theme::glass(c.ghost_outline.max(c.hover_border) * h)));
        }
    }
    if c.press_fill > 0.0 && resp.is_pointer_button_down_on() {
        ui.painter().circle_filled(rect.center(), d / 2.0, theme::glass(c.press_fill));
    }
    focus_ring(ui, &resp, rect, d / 2.0);
    let color = if active { theme::text() } else { theme::lerp_color(theme::with_alpha(theme::text_dim(), c.idle_alpha.clamp(0.5, 1.0)), theme::text(), h) };
    let press = if resp.is_pointer_button_down_on() { c.press_scale } else { 1.0 + (c.hover_scale - 1.0) * h };
    if degrees != 0.0 {
        icon_turned(ui, rect.center(), glyph, size * press * grow, color, degrees);
    } else {
        icon_at(ui, rect.center(), glyph, size * press * grow, color);
    }
    resp
}

/// `icon_button` を、呼び出し側が決めた `rect` の中心に描く版。flow レイアウトに
/// 頼らず、グリフ (実寸の ink で中央合わせされる) をセル中心へ確実に置きたい列
/// (transport 列など) で使う。見た目と hover / press の振る舞いは `icon_button` と同じ。
pub fn icon_button_in(ui: &mut Ui, rect: Rect, glyph: char, size: f32, name: &str, active: bool) -> Response {
    let resp = named(ui.interact(rect, ui.scope_id().with(("icon-button-in", name)), Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let c = &crate::preset::active().app.controls;
    let d = size + 16.0;
    if h > 0.0 {
        ui.painter().circle_filled(rect.center(), d / 2.0, theme::glass(0.10 * h));
        if c.ghost_outline.max(c.hover_border) > 0.0 {
            ui.painter().circle_stroke(rect.center(), d / 2.0, egui::Stroke::new(1.0, theme::glass(c.ghost_outline.max(c.hover_border) * h)));
        }
    }
    if c.press_fill > 0.0 && resp.is_pointer_button_down_on() {
        ui.painter().circle_filled(rect.center(), d / 2.0, theme::glass(c.press_fill));
    }
    focus_ring(ui, &resp, rect, d / 2.0);
    let color = if active { theme::text() } else { theme::lerp_color(theme::with_alpha(theme::text_dim(), c.idle_alpha.clamp(0.5, 1.0)), theme::text(), h) };
    let press = if resp.is_pointer_button_down_on() { c.press_scale } else { 1.0 + (c.hover_scale - 1.0) * h };
    icon_at(ui, rect.center(), glyph, size * press, color);
    resp
}

/// その中央を中心に回されたフォントアイコンです。
pub fn icon_turned(ui: &Ui, center: Pos2, glyph: char, size: f32, color: Color32, degrees: f32) {
    let g = ui.painter().layout_no_wrap(glyph.to_string(), theme::icon_font(size), color);
    let ink = if g.mesh_bounds.is_positive() { g.mesh_bounds.center().to_vec2() } else { g.size() / 2.0 };
    let angle = degrees.to_radians();
    // テキストは配置される隅を中心に回ります。
    let pos = center - egui::emath::Rot2::from_angle(angle) * ink;
    ui.painter().add(egui::epaint::TextShape::new(pos, g, color).with_angle(angle));
}

/// 暗いテキストか明るいテキストか、`bg` 上で読める方です。
pub fn contrast(bg: Color32) -> Color32 {
    let l = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
    if l > 150.0 { Color32::from_gray(20) } else { Color32::WHITE }
}

/// 角丸のピルボタンです。`primary` = 暗いテキストの白です (YouTube Music の Play ボタン)。
pub fn pill(ui: &mut Ui, label: &str, glyph: Option<char>, primary: bool) -> Response {
    pill_button(ui, label, glyph, primary, true, None).0
}

pub(super) fn unlike_pill(ui: &mut Ui, label: &str, wide: bool, target: egui::Id) -> bool {
    pill_button(ui, label, Some(icon::HEART), false, wide, Some(target)).1
}

fn pill_button(ui: &mut Ui, label: &str, glyph: Option<char>, primary: bool, labelled: bool, unlike: Option<egui::Id>) -> (Response, bool) {
    // 一度レイアウトされ、色は描かれる際に与えられます。
    let text = galley(ui, label, theme::semibold(14.0), Color32::PLACEHOLDER, f32::INFINITY);
    let icon_w = if glyph.is_some() { 24.0 } else { 0.0 };
    let width = if labelled { text.size().x + icon_w + 36.0 } else { 38.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 38.0), Sense::click());
    let resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let gesture = unlike.map(|target| super::ratings::like_gesture(ui, &resp, target, true, None));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let c = &crate::preset::active().app.controls;
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let (fill, fg) = if primary && c.accent_primary {
        (theme::lerp_color(accent, Color32::WHITE, 0.12 * h), theme::on_fill(accent))
    } else if primary {
        if theme::light() { (theme::lerp_color(theme::text(), Color32::BLACK, h), Color32::WHITE) } else { (theme::lerp_color(Color32::from_gray(240), Color32::WHITE, h), Color32::from_gray(12)) }
    } else {
        (theme::glass(c.button_fill + c.button_hover * h), theme::text())
    };
    let r = rect.shrink(if resp.is_pointer_button_down_on() { (1.0 - c.press_scale) * 10.0 } else { 0.0 });
    if let Some([y, blur, a]) = c.shadow {
        soft_shadow(ui, r.translate(vec2(0.0, y)), 19.0, blur, a);
    }
    ui.painter().rect_filled(r, 19.0, fill);
    if c.press_fill > 0.0 && !primary && resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(r, 19.0, theme::glass(c.press_fill));
    }
    let edge = c.ghost_outline + c.hover_border * h;
    if edge > 0.0 && !primary {
        ui.painter().rect_stroke(r, 19.0, egui::Stroke::new(1.0, theme::glass(edge)), egui::StrokeKind::Inside);
    }
    focus_ring(ui, &resp, r, 19.0);
    let mut x = r.left() + 18.0;
    if let Some(gesture) = &gesture {
        let center = if labelled { pos2(x + 8.0, r.center().y) } else { r.center() };
        super::ratings::unlike_heart(ui, center, 17.0, 1.0, fg, fg, gesture.progress);
        if gesture.hint {
            super::ratings::unlike_hint(ui, &resp);
        }
        x += icon_w;
    } else if let Some(g) = glyph {
        icon_at(ui, pos2(x + 8.0, r.center().y), g, 17.0, fg);
        x += icon_w;
    }
    if labelled {
        ui.painter().galley(pos2(x, r.center().y - text.size().y / 2.0), text, fg);
    }
    let activated = gesture.map_or_else(|| resp.clicked(), |gesture| gesture.activate);
    (resp, activated)
}

/// [`pill`] の高さの丸いボタンで、自前のボタンを必要としないもののメニュー用です。
pub fn more_pill(ui: &mut Ui, name: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(38.0), Sense::click());
    let resp = named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.15);
    ui.painter().circle_filled(rect.center(), 19.0, theme::glass(0.10 + 0.08 * h));
    icon_at(ui, rect.center(), icon::ELLIPSIS_VERTICAL, 18.0, theme::text());
    resp
}

/// 選択可能なチップです (ホームのムード、ライブラリのタブ)。
pub fn chip(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let chips = &crate::preset::active().app.chip_look;
    let weight = if selected { chips.selected_weight.unwrap_or(chips.weight) } else { chips.weight };
    let text = ui.painter().layout_no_wrap(label.to_owned(), theme::weighted(weight, 13.5), Color32::PLACEHOLDER);
    let (rect, resp) = ui.allocate_exact_size(vec2(text.size().x + 28.0, chips.height), Sense::click());
    let resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    use crate::preset::ChipStyle;
    let look = crate::preset::active();
    let style = look.app.chip;
    let radius = look.app.chip_radius.unwrap_or((look.chrome.radius * 0.55).clamp(4.0, 17.0));
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let (on_fill, on_fg) = match style {
        ChipStyle::Accent => (accent, theme::on_fill(accent)),
        ChipStyle::Tonal => (theme::glass(0.2), accent),
        ChipStyle::Ghost => (theme::glass(0.2), theme::text()),
        _ => (theme::text(), theme::on_text()),
    };
    // テーマ自体の選択された色は暗いページ用で、ペアとして扱われます。
    let on_fill = if chips.selected_fill.is_empty() || theme::light() { on_fill } else { theme::with_alpha(crate::preset::paint(&chips.selected_fill, accent), chips.selected_alpha) };
    let on_fg = if chips.selected_text.is_empty() || theme::light() { on_fg } else { crate::preset::paint(&chips.selected_text, accent) };
    let (rest, more) = match style {
        ChipStyle::Outline => (0.0, 0.04),
        ChipStyle::Ghost => (0.1, 0.05),
        _ => (0.09, 0.06),
    };
    let off_fill = theme::glass(chips.fill.unwrap_or(rest) + chips.hover.unwrap_or(more) * h);
    let fill = theme::lerp_color(off_fill, on_fill, s);
    let press = crate::preset::active().app.controls.press_chips;
    let rect = if press < 1.0 && resp.is_pointer_button_down_on() { Rect::from_center_size(rect.center(), rect.size() * press) } else { rect };
    let rect = rect.translate(vec2(0.0, -chips.hover_lift * h));
    // セグメント化された行では内側の角は小さく、行の端は gap の辺により丸くなります。
    let radius = chips.segmented.map_or(radius, |[_, inner, _]| inner);
    ui.painter().rect_filled(rect, radius, fill);
    if chips.border > 0.0 {
        ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, theme::glass(chips.border)), egui::StrokeKind::Inside);
    }
    focus_ring(ui, &resp, rect, radius);
    match style {
        ChipStyle::Outline => {
            ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, theme::glass(0.3 * (1.0 - s))), egui::StrokeKind::Inside);
        }
        ChipStyle::Ghost => {
            ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, theme::glass(0.2)), egui::StrokeKind::Inside);
        }
        _ => {}
    }
    let off_fg = if chips.text_color.is_empty() || theme::light() { theme::text() } else { crate::preset::paint(&chips.text_color, accent) };
    let fg = theme::lerp_color(off_fg, on_fg, s);
    ui.painter().galley(rect.center() - text.size() / 2.0, text, fg);
    resp
}

/// アプリ自体の見た目の選択可能なチップで、テーマにかかわらずです。再生中のタブで、常に
/// 暗く描かれます。
pub fn default_chip(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let look = crate::preset::get(crate::preset::DEFAULT_ID);
    let text = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(13.5), Color32::PLACEHOLDER);
    let (rect, resp) = ui.allocate_exact_size(vec2(text.size().x + 28.0, 34.0), Sense::click());
    let resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    let radius = (look.chrome.radius * 0.55).clamp(4.0, 17.0);
    let off_fill = Color32::from_white_alpha(((0.09 + 0.06 * h) * 255.0) as u8);
    ui.painter().rect_filled(rect, radius, theme::lerp_color(off_fill, theme::TEXT, s));
    focus_ring(ui, &resp, rect, radius);
    let fg = theme::lerp_color(theme::TEXT, Color32::from_gray(15), s);
    ui.painter().galley(rect.center() - text.size() / 2.0, text, fg);
    resp
}

/// `px` ピクセル用に画像を取得するサイズです: 少数の固定ステップに切り上げられるため、
/// ウィンドウのリサイズで毎 frame 新しいサイズを取得せず、小さなカバー (行、
/// サイドバー、プレイヤーバー) が1つのダウンロードを共有します。
fn fetch_px(px: u32) -> u32 {
    const STEPS: [u32; 9] = [60, 120, 180, 240, 360, 544, 720, 960, 1200];
    STEPS.into_iter().find(|&s| s >= px).unwrap_or(1200)
}

/// `px` で描くカバーの URL です: 読み込まれたらそのサイズ、そうでなければ同じカバーで最後に表示された
/// サイズです。サイズが変わるカバー (全画面への移行、ウィンドウの
/// リサイズ) は、新しいサイズが到着するまで、またはそのダウンロードが失敗した場合は永久に、空白にならずに表示され続けます。
///
fn steady_url(ctx: &egui::Context, base: &str, px: u32) -> String {
    let want = sized(base, px);
    let id = egui::Id::unique(("cover-shown", base));
    let ready = matches!(egui::Image::new(want.as_str()).load_for_size(ctx, Vec2::splat(px as f32)), Ok(egui::load::TexturePoll::Ready { .. }));
    if ready {
        ctx.data_mut(|d| d.insert_temp(id, px));
        return want;
    }
    match ctx.data(|d| d.get_temp::<u32>(id)) {
        Some(shown) if shown != px => sized(base, shown),
        _ => want,
    }
}

/// 画像取得のための可視判定です。clip 矩形との交差では判定しません: ページ側と
/// 棚側の二重の scroll area の中では clip は両者の交差になり、さらに棚の左右端
/// では、見えている部分が端フェードの範囲にだけ掛かっている要素が、clip の側の
/// 都合で画面外と判定され、取得が止まったり読み込み済みの表示が落ちたりする
/// ことがあります。取得リクエストはこの判定を通過した要素からしか発行されず、
/// 描画されない要素は再評価の機会もないため、その要素の取得はいつまでも
/// 始まりません。そのため判定は画面全体 (viewport) との交差だけで行い、要素が
/// 完全に画面外へ出た場合にのみ画面外として扱います。端フェードの範囲内に
/// ある要素は表示中として取得・保持します。判定用の矩形は周囲へ広げ、端に
/// 少しでも掛かっている要素と、間もなく見える要素も取得対象にします。描画は
/// painter の clip で切り取られるため、広げた分が画面に漏れることはありません。
pub fn art_visible(ui: &Ui, rect: Rect) -> bool {
    ui.is_visible() && rect.expand(160.0).intersects(ui.ctx().viewport_rect())
}

/// カバー画像 (正方形に切り取り、CDN でリサイズ) を、その下にプレースホルダーを置いて描きます。
pub fn paint_cover(ui: &Ui, rect: Rect, thumbs: &[Thumb], radius: f32, zoom: f32) {
    let px = (rect.width() * ui.ctx().pixels_per_point()) as u32;
    paint_cover_px(ui, rect, thumbs, radius, zoom, px);
}

/// 描かれたサイズではなく `px` で画像を取得する [`paint_cover`] です。サイズが
/// アニメーションするカバーは1つの固定サイズを要求しなければなりません: 新しいサイズはすべて新しいダウンロードで、
/// 到着するまで空白になります。
pub fn paint_cover_px(ui: &Ui, rect: Rect, thumbs: &[Thumb], radius: f32, zoom: f32, px: u32) {
    if !art_visible(ui, rect) {
        return;
    }
    let px = fetch_px(px);
    ui.painter().rect_filled(rect, radius, theme::glass_panel(0.07));
    let Some(t) = pick_thumb(thumbs, px.min(544)) else {
        icon_at(ui, rect.center(), icon::MUSIC, rect.width() * 0.3, theme::text_faint());
        return;
    };
    let mut uv = t.square_uv();
    if zoom > 1.0 {
        // UV rect を切り取ることでズームします: 角丸の内側に留まります。
        let c = uv.center();
        let half = uv.size() / (2.0 * zoom);
        uv = Rect::from_center_size(c, half * 2.0);
    }
    let url = steady_url(ui.ctx(), &t.url, px);
    paint_remote(ui, &url, rect, radius, uv, Color32::WHITE);
    // 動画のサムネイルは最大で高さ480として一覧され、そこから480の正方形です: より大きな
    // カバーは、それがそこにあると YouTube の720のものを取得します。
    if px > t.height
        && let Some(big) = crate::model::ytimg_max(&t.url)
    {
        // 常に 16:9 で、一覧されたものの形が何であってもです。
        let wide = Thumb { url: String::new(), width: 1280, height: 720 }.square_uv();
        paint_when_ready(ui, &big, rect, radius, if zoom > 1.0 { Rect::from_center_size(wide.center(), wide.size() / zoom) } else { wide });
    }
}

/// 読み込まれたら、`rect` に描かれたものの上に `url` を置きます: その間は何もなく、失敗した場合も
/// そうで、その下にあるものが表示されます。
pub fn paint_when_ready(ui: &Ui, url: &str, rect: Rect, radius: f32, uv: Rect) {
    if matches!(egui::Image::new(url).load_for_size(ui.ctx(), rect.size()), Ok(egui::load::TexturePoll::Ready { .. })) {
        paint_remote(ui, url, rect, radius, uv, Color32::WHITE);
    }
}

/// 自前の角を持つ [`paint_cover_px`] です。
pub fn paint_cover_corners(ui: &Ui, rect: Rect, thumbs: &[Thumb], corners: CornerRadius, px: u32) {
    let px = fetch_px(px);
    ui.painter().rect_filled(rect, corners, theme::glass(0.07));
    let Some(t) = pick_thumb(thumbs, px.min(544)) else { return };
    let url = steady_url(ui.ctx(), &t.url, px);
    if let Ok(egui::load::TexturePoll::Ready { texture }) = egui::Image::new(url).load_for_size(ui.ctx(), rect.size()) {
        egui::Image::from_texture(texture).uv(t.square_uv()).corner_radius(corners).paint_at(ui, rect);
    }
}

/// カバーを `rect` を埋めるよう切り取り (任意のアスペクト)、色付けして描き、全画面背景用です。
pub fn paint_cover_fill(ui: &Ui, rect: Rect, thumbs: &[Thumb], tint: Color32) {
    let ppp = ui.ctx().pixels_per_point();
    let px = fetch_px((rect.width().max(rect.height()) * ppp) as u32).clamp(200, 1200);
    let Some(t) = pick_thumb(thumbs, px) else { return };
    let uv = t.square_uv();
    // 正方形を rect のアスペクト比に切り取り、中央を保持します。
    let aspect = rect.width() / rect.height().max(1.0);
    let size = if aspect >= 1.0 { vec2(uv.width(), uv.height() / aspect) } else { vec2(uv.width() * aspect, uv.height()) };
    let url = steady_url(ui.ctx(), &t.url, px);
    paint_remote(ui, &url, rect, 0.0, Rect::from_center_size(uv.center(), size), tint);
}

/// 描かずに `px` でカバーの読み込みを開始し、現れる際に準備ができているようにします。
pub fn preload_cover(ctx: &egui::Context, thumbs: &[Thumb], px: u32) {
    let px = fetch_px(px);
    if let Some(t) = pick_thumb(thumbs, px.min(544)) {
        let _ = egui::Image::new(sized(&t.url, px)).load_for_size(ctx, Vec2::splat(px as f32));
    }
}

/// 一覧の track すべてのカバーの読み込みを、描かずに開始します。描画側の
/// 可視判定 (`art_visible`) に頼る発火はやめ、データ側 (backend の応答を
/// 適用する時点) からこれを呼び、一覧が届いた時点でその全 track 分を
/// 発火させます。可視範囲は問いません。px は行のサムネイルの描画サイズ
/// (高さ約56) に合わせ、paint 側が要求する fetch 段と一致させます。
pub fn preload_tracks(ctx: &egui::Context, tracks: &[Track]) {
    let px = (56.0 * ctx.pixels_per_point()) as u32;
    for t in tracks {
        preload_cover(ctx, &t.thumbs, px);
    }
}

/// 一覧の card すべてのカバーの読み込みを、描かずに開始します (データ側用、
/// [`preload_tracks`] を参照)。px は棚の card の描画幅 (180) に合わせます。
pub fn preload_cards(ctx: &egui::Context, cards: &[Card]) {
    let px = (180.0 * ctx.pixels_per_point()) as u32;
    for c in cards {
        preload_cover(ctx, &c.thumbs, px);
    }
}

/// 棚の一覧 (card の列と曲の列グリッドの両方) のカバーの読み込みを、
/// 描かずに開始します (データ側用、[`preload_tracks`] を参照)。
pub fn preload_shelves(ctx: &egui::Context, shelves: &[Shelf]) {
    for s in shelves {
        match &s.kind {
            ShelfKind::Cards(cards) => preload_cards(ctx, cards),
            ShelfKind::Songs { tracks, .. } => preload_tracks(ctx, tracks),
        }
    }
}

/// `angle` (ラジアン) で回された円盤としてのカバーです: テクスチャ付きの三角形ファンで、
/// egui の画像回転は角を丸くしないためです。`px` で取得されます ([`paint_cover_px`] を参照)。
pub fn paint_disc(ui: &Ui, center: Pos2, r: f32, thumbs: &[Thumb], angle: f32, tint: Color32, px: u32) {
    ui.painter().circle_filled(center, r, theme::glass_panel(0.07));
    let px = fetch_px(px);
    let Some(t) = pick_thumb(thumbs, px.min(544)) else { return };
    let url = steady_url(ui.ctx(), &t.url, px);
    // 読み込み中は、ローダーが準備できたら UI を一度起こします。
    let Ok(egui::load::TexturePoll::Ready { texture }) = egui::Image::new(url).load_for_size(ui.ctx(), Vec2::splat(r * 2.0)) else { return };
    let uv = t.square_uv();
    let (uc, uh) = (uv.center(), uv.width() / 2.0);
    let mut mesh = egui::Mesh::with_texture(texture.id);
    mesh.vertices.push(egui::epaint::Vertex { pos: center, uv: uc, color: tint });
    let ppp = ui.ctx().pixels_per_point();
    // 大きな円盤でもそれらが見えないほど十分な辺と、約1ピクセルにわたってフェードする縁です
    // : メッシュはアンチエイリアスされないため、硬い縁は段として表示されます。
    let n = ((r * ppp * 0.75) as u32).clamp(96, 480);
    let feather = 1.0 / ppp;
    let (inner, outer) = (|i: u32| 1 + 2 * i, |i: u32| 2 + 2 * i);
    for i in 0..=n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        let (s, c) = a.sin_cos();
        let (sr, cr) = (a - angle).sin_cos();
        let rim = uc + vec2(cr * uh, sr * uv.height() / 2.0);
        mesh.vertices.push(egui::epaint::Vertex { pos: center + vec2(c, s) * (r - feather / 2.0), uv: rim, color: tint });
        mesh.vertices.push(egui::epaint::Vertex { pos: center + vec2(c, s) * (r + feather / 2.0), uv: rim, color: Color32::TRANSPARENT });
        if i > 0 {
            let p = i - 1;
            mesh.add_triangle(0, inner(p), inner(i));
            mesh.add_triangle(inner(p), outer(p), inner(i));
            mesh.add_triangle(outer(p), outer(i), inner(i));
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// ホバーズーム、スクリム、再生ボタンを持つアルバム/プレイリスト/アーティスト/曲のカードです。`pin`: 次を参照
/// `card_menu_contents`。
pub fn card(ui: &mut Ui, c: &Card, width: f32, liked: bool, pin: Option<bool>, acts: &mut Vec<Action>) {
    let height = width + 58.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if !art_visible(ui, rect) {
        return;
    }
    let resp = named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    // hovered ではなく contains_pointer です: 上の再生ボタンがホバーを受け取り、
    // カードはポインタがその上にある間「ホバーされた」ままでなければならず、そうでないとボタンが消えます。
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer(), 0.22);
    let look = &crate::preset::active().app;
    let cl = &look.card_look;
    // ホバーで全体の絵が浮き上がり、与えられた空間の中に収まります。
    let press = if resp.is_pointer_button_down_on() { look.controls.press_cards } else { 1.0 };
    let img = Rect::from_center_size(rect.min + Vec2::splat(width / 2.0) - vec2(0.0, cl.lift_px * h), Vec2::splat(width * (1.0 + (cl.hover_scale - 1.0) * h) * press));
    let radius = if c.round { width / 2.0 } else { theme::card_radius().min(width / 2.0) };
    if let Some([y, blur, a]) = cl.shadow.filter(|_| cl.shadow_rest || h > 0.0) {
        soft_shadow(ui, img.translate(vec2(0.0, y)), radius, blur, if cl.shadow_rest { a } else { a * h });
    }
    if look.card_fill > 0.0 {
        ui.painter().rect_filled(rect, radius, theme::glass(look.card_fill));
    }
    if look.card_stroke > 0.0 {
        ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, theme::glass(look.card_stroke)), egui::StrokeKind::Inside);
    }
    paint_cover(ui, img, &c.thumbs, radius, 1.0 + cl.image_zoom * h * theme::hover_k());
    if h > 0.0 && !c.round {
        ui.painter().rect_filled(img, radius, theme::shade(cl.image_dim * h));
    }
    if let Target::Album(id) | Target::Playlist(id) = &c.target {
        download_veil(ui, img, radius, id);
    }
    if cl.image_outline > 0.0 {
        ui.painter().rect_stroke(img, radius, egui::Stroke::new(1.0, theme::glass(cl.image_outline)), egui::StrokeKind::Inside);
    }
    // 再生ボタンはホバーで隅に浮き上がります。再生中のアイテムでは上に残り
    // 一時停止を表示します。
    let active = active_state(ui, &c.target);
    let h = if active.is_some() { 1.0 } else { h };
    let mut play_hit = false;
    if h > 0.01 {
        let center = if cl.play_center { img.center() } else { img.right_bottom() + vec2(-30.0, -30.0 + 8.0 * (1.0 - h)) };
        let prect = Rect::from_center_size(center, Vec2::splat(cl.play_px.max(32.0)));
        let p = ui.interact(prect, resp.id.with("play"), Sense::click());
        let playing = active == Some(true);
        let label = if playing { crate::tr!("player-pause-item", title = c.title.as_str()) } else { crate::tr!("player-play-item", title = c.title.as_str()) };
        let p = named(p, &label).on_hover_cursor(egui::CursorIcon::PointingHand);
        let ph = theme::anim_bool(ui.ctx(), p.id.with("h"), p.hovered(), 0.12);
        let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
        let rest_a = egui::lerp(cl.play_alpha..=cl.play_hover_alpha.unwrap_or(cl.play_alpha), ph) * h;
        let back = crate::preset::hex(&cl.play_color).map_or(theme::shade(rest_a), |c| theme::with_alpha(c, rest_a));
        let back = if cl.play_hover_accent { theme::lerp_color(back, accent, ph) } else { back };
        if let Some(g) = look.glass.card_play {
            crate::shader::frost(ui.painter(), Rect::from_center_size(center, prect.size() + Vec2::splat(4.0 * ph)), crate::shader::Frost { look: g, radius: 999.0, opacity: h, fade: 0.0 });
        }
        let play_r = (prect.width() / 2.0 + 2.0 * ph) * (1.0 + (cl.play_hover_scale - 1.0) * ph);
        if !cl.play_bare {
            ui.painter().circle_filled(center, play_r, back);
        }
        if cl.play_ring > 0.0 {
            ui.painter().circle_stroke(center, play_r - 0.5, egui::Stroke::new(1.0, theme::with_alpha(Color32::WHITE, cl.play_ring * h)));
        }
        let glyph_c = crate::preset::hex(&cl.play_glyph_color).unwrap_or(Color32::WHITE);
        play_pause_glyph(ui, center, cl.play_glyph_px * (1.0 + (cl.play_hover_scale - 1.0) * ph), theme::with_alpha(glyph_c, h), playing);
        play_hit = p.clicked();
    }
    let tcolor = theme::text();
    let title = galley_wrapped(ui, &c.title, theme::weighted(cl.title_weight, cl.title_px), tcolor, width, 2);
    let title_h = title.size().y;
    let title_pos = pos2(rect.left(), img.bottom() + 10.0);
    galley_tipped(ui, title_pos, title, tcolor, &c.title);
    let sub_y = img.bottom() + 14.0 + title_h;
    // ダウンロード済みに保持されたプレイリストは、そのサブタイトルの開始に印が付けられます。
    let mark_w = if kept_downloaded(ui, &c.target) { DOWNLOAD_MARK_W } else { 0.0 };
    if mark_w > 0.0 {
        download_mark(ui, rect.left(), sub_y + 8.0, 1.0);
    }
    linked_text(ui, pos2(rect.left() + mark_w, sub_y), &c.subtitle, &c.links, theme::regular(13.0), theme::with_alpha(theme::text_dim(), cl.subtitle_alpha), width - 36.0 - mark_w, acts);
    // サブタイトルの行の上で、その幅にはそれのための余地があり、2行のタイトルがその下に来ることはありません。
    let more_rect = Rect::from_center_size(pos2(rect.right() - 16.0, sub_y + 8.0), Vec2::splat(30.0));
    let more = more_button(ui, more_rect, resp.id.with("more"), crate::tr!("ui-options"));
    let behavior = if matches!(c.target, Target::Song(_)) { egui::PopupCloseBehavior::CloseOnClickOutside } else { egui::PopupCloseBehavior::CloseOnClick };
    menu_popup(&more).close_behavior(behavior).show(|ui| card_menu_contents(ui, c, liked, pin, acts));
    // カードのどこを右クリックしても同じメニューが開きます。再生ボタンの上でも、
    // リンクされた名前や ⋮ の上でもです。それらはクリックを自ら受け取ります。
    right_click_menu(&resp).close_behavior(behavior).show(|ui| card_menu_contents(ui, c, liked, pin, acts));

    if play_hit {
        match &c.target {
            _ if active.is_some() => acts.push(Action::TogglePlay),
            Target::Song(t) => acts.push(Action::Radio(t.clone())),
            t => acts.push(Action::PlayCollection(t.clone(), false)),
        }
    } else if resp.clicked() && !more.clicked() {
        acts.push(Action::Open(c.target.clone()));
    }
}

/// プレイリスト `target` がダウンロード済みに保持されているかどうかです (そのメニューの Keep downloaded)。
pub fn kept_downloaded(ui: &Ui, target: &Target) -> bool {
    let Target::Playlist(id) = target else { return false };
    ui.ctx().data(|d| d.get_temp::<std::sync::Arc<Vec<String>>>(egui::Id::unique("kept-downloaded"))).is_some_and(|k| k.contains(id))
}

/// 行の開始でダウンロードマークが占める余地で、その後の gap を含みます。
pub const DOWNLOAD_MARK_W: f32 = 18.0;

/// ダウンロードされた曲、またはダウンロード済みに保持されたプレイリストのマークで、行の開始にあり、
/// その中央が `y` です: 塗りつぶされた円の中の下向き矢印で、他の音楽アプリが示す形式です。
/// `alpha` はそれがある行とともにそれをフェードさせます。
pub fn download_mark(ui: &Ui, x: f32, y: f32, alpha: f32) {
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let c = pos2(x + 6.5, y);
    ui.painter().circle_filled(c, 6.5, theme::with_alpha(accent, alpha));
    // アクセント上でよりよく読める方で、暗い色か白です。
    let ink = egui::Stroke::new(1.4, theme::with_alpha(theme::on_fill(accent), alpha));
    ui.painter().line_segment([c + vec2(0.0, -3.5), c + vec2(0.0, 3.2)], ink);
    ui.painter().line(vec![c + vec2(-2.8, 0.6), c + vec2(0.0, 3.4), c + vec2(2.8, 0.6)], ink);
}

/// アルバムまたはプレイリスト `id` がダウンロードされる間、そのカバー全体が暗くなり、その後暗さが
/// 進捗とともに下から後退し、絵が本来の色でますます
/// 表示されます。ダウンロードが終わると、残ったものはフェードアウトします。
pub fn download_veil(ui: &Ui, img: Rect, radius: f32, id: &str) {
    let ctx = ui.ctx();
    let runs = ctx.data(|d| d.get_temp::<std::sync::Arc<Vec<(String, f32)>>>(egui::Id::unique("download-progress")));
    let now = runs.as_ref().and_then(|r| r.iter().find(|(k, _)| k == id)).map(|&(_, p)| p);
    // 表示されている間にどこまで進んだかです: ダウンロードしておらず消えた場合は、何もすることがありません。
    let held = egui::Id::unique(("download-veil-held", id));
    let Some(last) = now.or_else(|| ctx.data(|d| d.get_temp::<f32>(held))) else { return };
    let on = theme::anim_bool(ctx, ("download-veil-on", id), now.is_some(), 0.35);
    // 進捗はカバーが完全に暗くなると表示されます: フェードアウト中は、あった場所を保持します。
    let target = match now {
        Some(f) if on >= 0.999 => f,
        Some(_) => 0.0,
        None => last,
    };
    let p = theme::anim(ctx, ("download-veil", id), target, 0.5);
    if now.is_none() && on <= 0.001 {
        // 消えました: その次のダウンロードは再び暗いカバーから始まります。
        ctx.data_mut(|d| d.remove::<f32>(held));
        ctx.animate_value_with_time(egui::Id::unique(("download-veil", id)), 0.0, 0.0);
        return;
    }
    ctx.data_mut(|d| d.insert_temp(held, p));
    if p >= 0.999 {
        return;
    }
    let y = egui::lerp(img.bottom()..=img.top(), p);
    // カバー自体の角丸の形で、進捗の上が薄暗くなります: コントラストが縁です。
    ui.painter().with_clip_rect(Rect::from_min_max(img.min, pos2(img.right(), y))).rect_filled(img, radius, theme::shade(0.62 * on));
}

/// カードのメニューです。`pin`: ピン留めが提供される場所で、プレイリストがピン留めされているかどうかです。
pub fn card_menu_contents(ui: &mut Ui, c: &Card, liked: bool, pin: Option<bool>, acts: &mut Vec<Action>) {
    match &c.target {
        Target::Song(t) => song_menu(ui, t, liked, None, acts),
        t => {
            menu_body(ui, crate::preset::active().app.menu_look.min_px);
            if menu_action(ui, Some(icon::PLAY), crate::tr!("ui-play")) {
                acts.push(Action::PlayCollection(t.clone(), false));
            }
            if menu_action(ui, Some(icon::SHUFFLE), crate::tr!("ui-shuffle-play")) {
                acts.push(Action::PlayCollection(t.clone(), true));
            }
            if menu_action(ui, None, crate::tr!("settings-open")) {
                acts.push(Action::Open(t.clone()));
            }
            if matches!(t, Target::Album(_) | Target::Playlist(_)) && menu_action(ui, Some(icon::DOWNLOAD), crate::tr!("settings-download")) {
                acts.push(Action::DownloadMany(Some(t.clone()), c.title.clone(), None));
            }
            // その曲はここでは分かりません: それらが自前のフォルダに入った場合に表示されます。
            if let Target::Album(id) | Target::Playlist(id) = t
                && crate::downloads::has_list_folder(id)
                && menu_action(ui, Some(icon::FOLDER_OPEN), crate::tr!("widget-show-in-folder"))
            {
                crate::downloads::show_list(id, &[]);
            }
            if let (Some(pinned), Target::Playlist(id)) = (pin, t)
                && menu_action(ui, Some(if pinned { icon::PIN_OFF } else { icon::PIN }), if pinned { crate::tr!("widget-unpin-playlist") } else { crate::tr!("widget-pin-playlist") })
            {
                acts.push(Action::Pin(id.clone(), !pinned));
            }
            if super::actions::shareable(t) {
                menu_divider(ui);
                if menu_action(ui, None, crate::tr!("ui-copy-link")) {
                    acts.push(Action::Share(t.clone()));
                }
            }
        }
    }
}

pub fn more_button(ui: &mut Ui, rect: Rect, id: egui::Id, label: &str) -> Response {
    let response = named(ui.interact(rect, id, Sense::click()), label)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response)) {
        ui.painter().rect_filled(rect, 7.0, theme::glass(0.16));
    }
    let lit = if crate::preset::active().app.card_look.menu_hover_accent { ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED) } else { theme::text() };
    let color = if response.hovered() { lit } else { theme::text_dim() };
    if crate::preset::active().app.row_look.menu_dots_across {
        for dx in [-5.5, 0.0, 5.5] {
            ui.painter().circle_filled(rect.center() + vec2(dx, 0.0), 1.7, color);
        }
    } else {
        icon_at(ui, rect.center(), icon::ELLIPSIS_VERTICAL, 18.0, color);
    }
    response
}

/// 開いたポップアップの後ろを曇らせ、それをポップインさせます。テーマがそう定める形式でです。
fn popup_extras(ctx: &egui::Context, id: egui::Id) {
    let open = egui::Popup::is_id_open(ctx, id);
    let opened = id.with("opened");
    if !open {
        ctx.data_mut(|d| d.remove::<f64>(opened));
        return;
    }
    let look = &crate::preset::active().app;
    let now = ctx.input(|i| i.time);
    let since = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(opened, || now));
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("menu-opened"), since));
    // オフ: メニューは最初の frame からフルサイズで開いています。
    let since = if theme::anim_off() { f64::NEG_INFINITY } else { since };
    if look.menu_look.item_slide > 0.0 && now - since < theme::secs(0.2) {
        ctx.request_repaint();
    }
    let scale = match look.menu_look.pop {
        Some([from, secs]) => {
            let t = ((now - since) as f32 / theme::secs(f64::from(secs.max(0.01))) as f32).clamp(0.0, 1.0);
            if t < 1.0 {
                ctx.request_repaint();
            }
            egui::lerp(from..=1.0, theme::ease_out(t))
        }
        None => 1.0,
    };
    let Some(rect) = ctx.memory(|m| m.area_rect(id)) else { return };
    // 毎 frame 設定されるため、ズームの最後の frame でメニューはフルサイズのままになります。
    let c = rect.center().to_vec2();
    ctx.set_transform_layer(egui::LayerId::new(egui::Order::Foreground, id), egui::emath::TSTransform::from_translation(c) * egui::emath::TSTransform::from_scaling(scale) * egui::emath::TSTransform::from_translation(-c));
    if let Some(glass) = look.glass.menu {
        // ポップアップのすぐ下の、自前のレイヤー上にあります。
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("menu-frost"));
        ctx.move_to_top(layer);
        let painter = ctx.layer_painter(layer);
        let r = Rect::from_center_size(rect.center(), rect.size() * scale);
        let radius = ctx.global_style().visuals.menu_corner_radius.nw as f32;
        crate::shader::frost(&painter, r, crate::shader::Frost { look: glass, radius, opacity: 1.0, fade: 0.0 });
    }
}

/// 開いた dialog の後ろの曇りと、テーマがそれだけを持つ場合はその下端に沿った線です。
pub fn modal_extras(ctx: &egui::Context, id: egui::Id) {
    let look = &crate::preset::active().app;
    let Some(rect) = ctx.memory(|m| m.area_rect(id)) else { return };
    if let Some(glass) = look.glass.dialog {
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("dialog-frost"));
        ctx.move_to_top(layer);
        crate::shader::frost(&ctx.layer_painter(layer), rect, crate::shader::Frost { look: glass, radius: look.menu_radius.unwrap_or(16.0), opacity: 1.0, fade: 0.0 });
    }
    if look.dialog_bottom_line {
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("dialog-line")));
        p.hline(rect.x_range(), rect.bottom(), egui::Stroke::new(1.0, theme::glass(look.menu_border.max(0.2))));
    }
}

/// ボタンのメニューで、テーマの見た目です。
pub fn menu_popup<'a>(resp: &Response) -> egui::Popup<'a> {
    popup_extras(&resp.ctx, egui::Popup::default_response_id(resp));
    egui::Popup::menu(resp).frame(theme::menu_frame(&resp.ctx.global_style()))
}

/// `resp` のどこを右クリックしてもポインタの位置で開くメニューで、その中のボタンや
/// リンクの上でもです。それらはクリックを自ら受け取ります。それ以外の
/// クリックでメニューは閉じます。
pub fn right_click_menu<'a>(resp: &Response) -> egui::Popup<'a> {
    menu_popup(resp)
        .open_memory(if resp.container_secondary_clicked() {
            Some(egui::SetOpenCommand::Bool(true))
        } else if resp.container_clicked() {
            Some(egui::SetOpenCommand::Bool(false))
        } else {
            None
        })
        .at_pointer_fixed()
}

/// 右クリックメニューで、テーマの見た目です。
pub fn context_popup<'a>(resp: &Response) -> egui::Popup<'a> {
    popup_extras(&resp.ctx, egui::Popup::default_response_id(resp));
    egui::Popup::context_menu(resp).frame(theme::menu_frame(&resp.ctx.global_style()))
}

/// メニューまたはドロップダウンを設定します: 幅は `width` で、行の間に小さな gap があり、2つの
/// ハイライト (選択済みとホバー) が重なることはありません。
pub fn menu_body(ui: &mut Ui, width: f32) {
    ui.set_width(width);
    ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
}

/// メニューの行のグループの間の細い線です。
pub fn menu_divider(ui: &mut Ui) {
    ui.add_space(5.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r.shrink2(vec2(8.0, 0.0)), 0.0, theme::glass_panel(0.08));
    ui.add_space(5.0);
}

pub fn menu_action(ui: &mut Ui, glyph: Option<char>, label: &str) -> bool {
    menu_row(ui, glyph, label, true, None)
}

/// いくつかの選択肢のうち1つのためのメニュー行 (Sort メニューの順序) で、それが有効な場合はチェックが付きます。
/// [`menu_action`] の行のように見え、チェックはそのアイコンが行く場所にあります。
pub fn menu_choice(ui: &mut Ui, label: &str, on: bool) -> bool {
    menu_row(ui, on.then_some(icon::CHECK), label, false, None)
}

/// メニュー行です。glyph がなく、`arrow` の場合はその場所に矢印、そうでない場合は何もありません。
fn menu_row(ui: &mut Ui, glyph: Option<char>, label: &str, arrow: bool, unlike: Option<&Track>) -> bool {
    let m = crate::preset::active().app.menu_look;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), m.row_px.max(26.0)), Sense::click());
    let response = named(response, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, m.row_radius, theme::glass(m.hover));
    }
    if m.separator > 0.0 {
        ui.painter().hline(rect.x_range(), rect.bottom() + ui.spacing().item_spacing.y / 2.0, egui::Stroke::new(1.0, theme::glass(m.separator)));
    }
    let color = if response.hovered() { theme::text() } else { theme::text_dim() };
    // メニューが開くにつれて行がスライドインします。
    let slide = if m.item_slide > 0.0 && !theme::anim_off() {
        let since = ui.ctx().input(|i| i.time) - ui.ctx().data(|d| d.get_temp::<f64>(egui::Id::unique("menu-opened"))).unwrap_or(0.0);
        m.item_slide * (1.0 - theme::ease_out(since as f32 / theme::secs(0.2) as f32))
    } else {
        0.0
    };
    let slide = slide + if m.row_slide > 0.0 { m.row_slide * theme::anim_bool(ui.ctx(), response.id.with("slide"), response.hovered(), 0.12) } else { 0.0 };
    let (icon_x, text_x) = if m.icon_right { (rect.right() - 19.0 + slide, rect.left() + 12.0 + slide) } else { (rect.left() + 19.0 + slide, rect.left() + 40.0 + slide) };
    let gesture = unlike.map(|track| super::ratings::like_gesture(ui, &response, super::ratings::rating_id(track), true, None));
    if let Some(gesture) = &gesture {
        super::ratings::unlike_heart(ui, pos2(icon_x, rect.center().y), 16.0, 1.0, color, color, gesture.progress);
        if gesture.hint {
            super::ratings::unlike_hint(ui, &response);
        }
    } else if let Some(glyph) = glyph {
        icon_at(ui, pos2(icon_x, rect.center().y), glyph, 16.0, color);
    } else if arrow {
        ui.painter().text(pos2(icon_x, rect.center().y), Align2::CENTER_CENTER, "↗", theme::semibold(17.0), color);
    }
    ui.painter().text(pos2(text_x, rect.center().y), Align2::LEFT_CENTER, label, theme::regular(14.0), theme::text());
    let activate = gesture.map_or_else(|| response.clicked(), |gesture| gesture.activate);
    if activate { ui.close(); }
    activate
}

/// `remove`: 開いているプレイリスト内の曲の行で、それが自分のもので曲を取り出せる場合です。
pub fn song_menu(ui: &mut Ui, t: &Track, liked: bool, remove: Option<usize>, acts: &mut Vec<Action>) {
    menu_body(ui, crate::preset::active().app.menu_look.min_px);
    song_actions(ui, t, liked, remove, acts);
}

/// 曲メニューの項目で、自前の項目を追加するメニュー用です (再生中のオプション)。
pub fn song_actions(ui: &mut Ui, t: &Track, liked: bool, remove: Option<usize>, acts: &mut Vec<Action>) {
    if menu_row(ui, Some(icon::HEART), if liked { crate::tr!("ui-unlike") } else { crate::tr!("ui-like-song") }, true, liked.then_some(t)) {
        acts.push(Action::Like(t.clone(), !liked));
    }
    if menu_action(ui, Some(icon::THUMBS_DOWN), crate::tr!("ui-dislike-song")) {
        acts.push(Action::Dislike(t.clone()));
    }
    if menu_action(ui, Some(icon::LIST_PLUS), crate::tr!("ui-add-playlist")) {
        acts.push(Action::AddToPlaylist(vec![t.clone()]));
    }
    if let Some(i) = remove
        && menu_action(ui, Some(icon::LIST_MINUS), crate::tr!("ui-remove-playlist"))
    {
        acts.push(Action::RemoveFromPlaylist(vec![i]));
    }
    if menu_action(ui, None, crate::tr!("ui-copy-link")) {
        acts.push(Action::Share(Target::Song(t.clone())));
    }
    match crate::downloads::file_for(t) {
        Some(path) => {
            if menu_action(ui, Some(icon::FOLDER_OPEN), crate::tr!("widget-show-in-folder")) {
                crate::downloads::show_file(&path);
            }
        }
        None => {
            if menu_action(ui, Some(icon::DOWNLOAD), crate::tr!("settings-download")) {
                acts.push(Action::Download(t.clone()));
            }
        }
    }
    menu_divider(ui);
    song_actions_rest(ui, t, acts);
}

/// 独立した好き/嫌いの行です (好きを取り消すために長押しします、[`song_action_icons`] のものと同様)。サイズは
/// メニューの狭いセルではなく、Now Playing の永続的な行に合わせたものです。
pub fn like_dislike_row(ui: &mut Ui, t: &Track, liked: bool, acts: &mut Vec<Action>, lyrics: Option<(bool, bool)>, add: bool) -> bool {
    let d = 44.0;
    let mut lyrics_clicked = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let cell = |ui: &mut Ui, label: &str| {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(d), Sense::click());
            let resp = named(resp, label).on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.hovered() {
                ui.painter().circle_filled(r.center(), d / 2.0, theme::glass(0.08));
            }
            let color = if resp.hovered() { theme::text() } else { theme::text_dim() };
            (r, resp, color)
        };
        let label = if liked { crate::tr!("ui-unlike") } else { crate::tr!("ui-like-song") };
        let (r, resp, color) = cell(ui, label);
        let like = if liked {
            let gesture = super::ratings::like_gesture(ui, &resp, super::ratings::rating_id(t), true, None);
            super::ratings::unlike_heart(ui, r.center(), 22.0, 1.0, color, color, gesture.progress);
            if gesture.hint {
                super::ratings::unlike_hint(ui, &resp);
            }
            gesture.activate
        } else {
            icon_at(ui, r.center(), icon::HEART, 22.0, color);
            resp.clicked()
        };
        if like {
            acts.push(Action::Like(t.clone(), !liked));
        }
        let (r, resp, color) = cell(ui, crate::tr!("ui-dislike-song"));
        icon_at(ui, r.center(), icon::THUMBS_DOWN, 22.0, color);
        if resp.clicked() {
            acts.push(Action::Dislike(t.clone()));
        }
        // スマートフォン向けレイアウトでは、歌詞のトグルもこの行に置く (layout.rs の cover_column を参照)。
        // `lyrics` は (選択中かどうか, 有効かどうか)。歌詞のない曲では薄く表示し、クリックは無効。
        if let Some((on, enabled)) = lyrics {
            let (r, resp, color) = cell(ui, crate::tr!("settings-lyrics"));
            let color = if on { theme::text() } else { color };
            let color = if enabled { color } else { theme::with_alpha(color, 0.45) };
            icon_at(ui, r.center(), icon::MIC_VOCAL, 22.0, color);
            lyrics_clicked = enabled && resp.clicked();
        }
        // スマートフォン向けレイアウトでは、プレイリストに追加もこの行に置く。
        // ピッカーは既存の `Action::AddToPlaylist` が開く。
        if add {
            let (r, resp, color) = cell(ui, crate::tr!("ui-add-playlist"));
            icon_at(ui, r.center(), icon::LIST_PLUS, 24.0, color);
            if resp.clicked() {
                acts.push(Action::AddToPlaylist(vec![t.clone()]));
            }
        }
    });
    lyrics_clicked
}

/// [`song_actions`] の最初の5つをアイコンの行として表し、それぞれホバーで名前が表示されます。短く
/// 保たなければならないメニュー用です: 好き (行と同様、長押しで取り消し)、嫌い、プレイリストに追加、
/// リンクをコピー、そしてダウンロードまたはそのフォルダで表示です。
pub fn song_action_icons(ui: &mut Ui, t: &Track, liked: bool, acts: &mut Vec<Action>) {
    let gap = 2.0;
    let w = ((ui.available_width() - 4.0 * gap) / 5.0).floor();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let cell = |ui: &mut Ui, label: &str| {
            let (r, resp) = ui.allocate_exact_size(vec2(w, 36.0), Sense::click());
            let resp = named(resp, label).on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand);
            let m = crate::preset::active().app.menu_look;
            if resp.hovered() {
                ui.painter().rect_filled(r, m.row_radius, theme::glass(m.hover));
            }
            let color = if resp.hovered() { theme::text() } else { theme::text_dim() };
            (r, resp, color)
        };
        let label = if liked { crate::tr!("ui-unlike") } else { crate::tr!("ui-like-song") };
        let (r, resp, color) = cell(ui, label);
        let like = if liked {
            let gesture = super::ratings::like_gesture(ui, &resp, super::ratings::rating_id(t), true, None);
            super::ratings::unlike_heart(ui, r.center(), 16.0, 1.0, color, color, gesture.progress);
            if gesture.hint {
                super::ratings::unlike_hint(ui, &resp);
            }
            gesture.activate
        } else {
            icon_at(ui, r.center(), icon::HEART, 16.0, color);
            resp.clicked()
        };
        if like {
            acts.push(Action::Like(t.clone(), !liked));
            ui.close();
        }
        // それぞれがその行と同様にメニューを閉じます。
        let icon = |ui: &mut Ui, glyph: char, label: &str| {
            let (r, resp, color) = cell(ui, label);
            icon_at(ui, r.center(), glyph, 16.0, color);
            if resp.clicked() {
                ui.close();
            }
            resp.clicked()
        };
        if icon(ui, icon::THUMBS_DOWN, crate::tr!("ui-dislike-song")) {
            acts.push(Action::Dislike(t.clone()));
        }
        if icon(ui, icon::LIST_PLUS, crate::tr!("ui-add-playlist")) {
            acts.push(Action::AddToPlaylist(vec![t.clone()]));
        }
        if icon(ui, icon::LINK, crate::tr!("ui-copy-link")) {
            acts.push(Action::Share(Target::Song(t.clone())));
        }
        match crate::downloads::file_for(t) {
            Some(path) => {
                if icon(ui, icon::FOLDER_OPEN, crate::tr!("widget-show-in-folder")) {
                    crate::downloads::show_file(&path);
                }
            }
            None => {
                if icon(ui, icon::DOWNLOAD, crate::tr!("settings-download")) {
                    acts.push(Action::Download(t.clone()));
                }
            }
        }
    });
}

/// [`song_actions`] の残りで、最初の5つを過ぎたものです: 次に再生、キュー、ラジオ、そして
/// アルバムとアーティストへです。
pub fn song_actions_rest(ui: &mut Ui, t: &Track, acts: &mut Vec<Action>) {
    if menu_action(ui, Some(icon::SKIP_FORWARD), crate::tr!("player-play-next")) {
        acts.push(Action::PlayNext(t.clone()));
    }
    if menu_action(ui, Some(icon::LIST_MUSIC), crate::tr!("ui-add-queue")) {
        acts.push(Action::Enqueue(t.clone()));
    }
    if menu_action(ui, Some(icon::RADIO), crate::tr!("player-start-radio")) {
        acts.push(Action::Radio(t.clone()));
    }
    if t.album.as_ref().and_then(|a| a.id.as_ref()).is_some() || t.first_artist_id().is_some() {
        menu_divider(ui);
    }
    if let Some(id) = t.album.as_ref().and_then(|a| a.id.clone())
        && menu_action(ui, Some(icon::DISC_3), crate::tr!("player-go-to-album"))
    {
        acts.push(Action::Open(Target::Album(id)));
    }
    if let Some(id) = t.first_artist_id()
        && menu_action(ui, Some(icon::USER), crate::tr!("player-go-to-artist")) {
            acts.push(Action::Open(Target::Artist(id.to_owned())));
        }
    if crate::ytm::upload_entity(&t.id).is_some() {
        menu_divider(ui);
        if menu_action(ui, Some(icon::TRASH_2), crate::tr!("dialog-delete-upload")) {
            acts.push(Action::DeleteUpload(t.clone()));
        }
    }
}

/// 角丸の rect の下の柔らかいドロップシャドウです (アートワークなど)。
pub fn soft_shadow(ui: &Ui, rect: Rect, radius: f32, blur: f32, alpha: f32) {
    shadow_dropped(ui, rect, radius, blur, alpha, (blur * 0.35) as i8);
}

/// `rect` が正確にある場所での [`soft_shadow`] で、すでにテーマ自体のオフセットでそれを移動した呼び出し元用です。
pub fn soft_shadow_placed(ui: &Ui, rect: Rect, radius: f32, blur: f32, alpha: f32) {
    shadow_dropped(ui, rect, radius, blur, alpha, 0);
}

/// 任意のサイズの円盤用の柔らかい丸い影で、その縁を越えて `blur` にわたってフェードアウトします。
pub fn disc_shadow(ui: &Ui, center: Pos2, r: f32, blur: f32, alpha: f32) {
    const RINGS: usize = 8;
    const STEPS: usize = 120;
    let mut mesh = egui::Mesh::default();
    for ring in 0..=RINGS {
        let t = ring as f32 / RINGS as f32;
        let fade = (1.0 - t) * (1.0 - t);
        for i in 0..STEPS {
            let (s, c) = (i as f32 / STEPS as f32 * std::f32::consts::TAU).sin_cos();
            mesh.colored_vertex(center + vec2(c, s) * (r - 4.0 + (blur + 4.0) * t), theme::shade(alpha * fade));
        }
    }
    let at = |ring: usize, i: usize| (ring * STEPS + i % STEPS) as u32;
    for ring in 0..RINGS {
        for i in 0..STEPS {
            mesh.add_triangle(at(ring, i), at(ring, i + 1), at(ring + 1, i));
            mesh.add_triangle(at(ring, i + 1), at(ring + 1, i + 1), at(ring + 1, i));
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

fn shadow_dropped(ui: &Ui, rect: Rect, radius: f32, blur: f32, alpha: f32, drop: i8) {
    let s = egui::epaint::Shadow { offset: [0, drop], blur: blur as u8, spread: 0, color: theme::shade(alpha) };
    ui.painter().add(s.as_shape(rect, CornerRadius::same(radius as u8)));
}

/// 再生中のもので、アプリが毎 frame 公開し、カードが再生中のアイテムに一時停止ボタンを
/// 表示できるようにします。
#[derive(Clone, Default)]
pub struct NowPlaying {
    pub song: PlayingSong,
    pub source: Option<Target>,
    pub playing: bool,
}

impl NowPlaying {
    pub fn id() -> egui::Id {
        egui::Id::unique("now-playing")
    }
}

/// リストが光らせる再生中の曲です: 現在のトラックと、その代わりが再生されている間
/// (ミュージックビデオ用のその曲バージョン、またはその逆) は、その代わりです。
#[derive(Clone, Default)]
pub struct PlayingSong(pub [Option<String>; 2]);

impl PlayingSong {
    pub fn is(&self, id: &str) -> bool {
        self.0.iter().any(|s| s.as_deref() == Some(id))
    }
}

/// `target` が読み込まれているものの場合は `Some(playing)` です: 現在の曲、またはキューが
/// 来た元のアルバム / プレイリスト / アーティストです。
pub fn active_state(ui: &Ui, target: &Target) -> Option<bool> {
    let np = ui.ctx().data(|d| d.get_temp::<NowPlaying>(NowPlaying::id()))?;
    let hit = match target {
        Target::Song(t) => np.song.is(&t.id),
        t => np.source.as_ref() == Some(t),
    };
    hit.then_some(np.playing)
}

/// 丸いボタンの glyph です: `active` が再生中は一時停止のバー、そうでなければ再生の三角形です。
pub fn play_pause_glyph(ui: &Ui, center: Pos2, r: f32, color: Color32, playing: bool) {
    if playing {
        for dx in [-0.45, 0.45] {
            let bar = Rect::from_center_size(center + vec2(dx * r, 0.0), vec2(r * 0.42, r * 1.7));
            ui.painter().rect_filled(bar, r * 0.1, color);
        }
    } else {
        play_triangle(ui, center, r, color);
    }
}

/// 再生の三角形で、`center` から各方向に `r` の高さがあり、その重心 (ボックスではない) がそこにあります。
/// そのため丸いボタンの中では、左に傾くのではなく中央にあるように見えます。
pub fn play_triangle(ui: &Ui, center: Pos2, r: f32, color: Color32) {
    let pts = vec![
        center + vec2(-r * 0.6 + r / 15.0, -r),
        center + vec2(r + r / 15.0, 0.0),
        center + vec2(-r * 0.6 + r / 15.0, r),
    ];
    ui.painter().add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

pub fn pause_bars(ui: &Ui, center: Pos2, r: f32, color: Color32) {
    for dx in [-r * 0.45, r * 0.45] {
        let bar = Rect::from_center_size(center + vec2(dx, 0.0), vec2(r * 0.42, r * 1.7));
        ui.painter().rect_filled(bar, 1.5, color);
    }
}

/// 再生中の行のバーです: 3つの角丸のバーがそれぞれゆっくりした独自の
/// ペースで上下し、一時停止時は低く落ち着きます。それらは画面上にあることを frame pacing に伝えるため、
/// ページのより遅いレートではなく安定したレートで動きます。
pub fn equalizer(ui: &Ui, rect: Rect, time: f64, playing: bool, color: Color32) {
    let ctx = ui.ctx();
    let on = theme::anim_bool(ctx, ui.scope_id().with("eq"), playing, 0.35);
    if on > 0.0 {
        let frame = ctx.cumulative_frame_nr();
        ctx.data_mut(|d| d.insert_temp(equalizer_id(), frame));
    }
    let px = ctx.pixels_per_point();
    let snap = |v: f32| (v * px).round() / px;
    let bar_w = snap((rect.width() * 0.22).max(2.0));
    let gap = snap(bar_w * 0.75);
    let total = bar_w * 3.0 + gap * 2.0;
    let left = snap(rect.center().x - total / 2.0);
    let t = time as f32;
    // バーごとに2つのゆっくりした波で、動きが目に見えて繰り返しません。
    const WAVES: [(f32, f32, f32); 3] = [(4.1, 2.3, 0.0), (3.3, 5.2, 1.9), (4.7, 2.9, 3.7)];
    for (i, (a, b, off)) in WAVES.into_iter().enumerate() {
        let wave = 0.5 + 0.3 * (t * a + off).sin() + 0.2 * (t * b + off * 1.7).sin();
        let rest = [0.35, 0.6, 0.45][i];
        let amp = rest + (0.3 + 0.7 * wave.clamp(0.0, 1.0) - rest) * on;
        // 高さは小数部を保持します (そして rect は丸められません): 整数ピクセルのステップは
        // これほど小さいバーではカクつきとして読み取られます。
        let h = (rect.height() * amp).max(bar_w);
        let x = left + i as f32 * (bar_w + gap);
        let bar = Rect::from_min_max(pos2(x, snap(rect.bottom()) - h), pos2(x + bar_w, snap(rect.bottom())));
        ui.painter().add(egui::epaint::RectShape::filled(bar, bar_w / 2.0, color).with_round_to_pixels(false));
    }
}

/// 再生中のバーが最後に描かれた frame です (frame pacing がそれを読みます)。
pub fn equalizer_id() -> egui::Id {
    egui::Id::unique("equalizer_frame")
}

/// 再生中のバーが前 frame で画面上にあったかどうかです。
pub fn equalizer_shown(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    ctx.data(|d| d.get_temp::<u64>(equalizer_id())).is_some_and(|f| f + 1 >= now)
}

pub struct RowOpts {
    pub number: Option<usize>,
    pub show_album: bool,
    /// この曲に再生回数があるかどうかに関係なく、再生回数の列のための余地を空けます: リスト全体に対して
    /// 設定されるため、そのアルバムと再生回数の列が行ごとに行ごとに揃います。
    pub plays_col: bool,
    pub current: bool,
    pub playing: bool,
    pub accent: Color32,
    pub time: f64,
    pub liked: bool,
    /// キュー内です: 曲を追加した人またはもの、表示されるとおりです ("Added by Sam")。
    pub added: Option<String>,
    /// Spotify 転送の一致を選ぶことです: クリックで曲を選択し、そのカバーでそれを再生します。
    pub pick: bool,
    /// 曲を選択することです: チェックボックスが行の先頭にあり、これが選ばれた場合は `Some(true)` です。
    pub selected: Option<bool>,
    /// 自前の開いているプレイリスト内の行のインデックスで、そのメニューがそれを取り出せるようにします。
    pub remove: Option<usize>,
    /// キュー内の行のインデックスです: ホバー時に、× が再生時間の場所を占めてそれを取り出します。
    pub queue_remove: Option<usize>,
}


/// 曲の行の高さで、次の行までの空間を含みます。
pub fn row_height(ui: &Ui) -> f32 {
    crate::preset::active().app.row_look.height + ui.spacing().item_spacing.y
}

/// 曲の行の長いリストです: 画面上にあるものだけが構築されます。残りは同じ高さの
/// 空の空間です。`row(ui, i)` は行 `i` を描き、自前の id の下に置かれるため、そのホバーと
/// メニューの状態は、リストがスクロールしても別の曲へ移りません。
pub fn visible_rows(ui: &mut Ui, n: usize, row: impl FnMut(&mut Ui, usize)) {
    visible_rows_gap(ui, n, 0, 0.0, row);
}

/// `visible_rows` で、行 `after` の下に `gap` の空間があります。
pub fn visible_rows_gap(ui: &mut Ui, n: usize, after: usize, gap: f32, mut row: impl FnMut(&mut Ui, usize)) {
    let h = row_height(ui);
    let top = ui.cursor().top();
    let clip = ui.clip_rect();
    let gap = if after < n { gap } else { 0.0 };
    // `after` より後の行は `gap` だけ低く配置されます。
    let below = (after + 1) as f32;
    let f = (clip.top() - top) / h;
    let first = if f < below { f.floor() } else { ((clip.top() - top - gap) / h).floor().max(below) };
    let first = (first.max(0.0) as usize).min(n);
    let last = ((((clip.bottom() - top) / h).ceil().max(0.0)) as usize + 1).clamp(first, n);
    // gap は、その行がスキップされる際にスキップされるものの中にあります。
    ui.add_space(first as f32 * h + if first > after { gap } else { 0.0 });
    for i in first..last {
        ui.push_id(i, |ui| row(ui, i));
        if i == after && gap > 0.0 {
            ui.add_space(gap);
        }
    }
    ui.add_space((n - last) as f32 * h + if last <= after { gap } else { 0.0 });
}

/// 曲の行です: カバー (またはインデックス)、タイトル、アーティスト、アルバム、再生時間です。クリックで再生します。
pub fn track_row(ui: &mut Ui, t: &Track, o: &RowOpts, acts: &mut Vec<Action>) -> Response {
    let in_queue;
    let rl = match ui.data(|d| d.get_temp::<bool>(egui::Id::unique("in-queue"))).filter(|on| *on).map(|_| crate::preset::active().app.queue_look) {
        Some(q) => {
            let base = &crate::preset::active().app.row_look;
            in_queue = crate::preset::RowLook { thumb_radius: q.thumb_radius.or(base.thumb_radius), radius: q.radius.unwrap_or(base.radius), pad: q.pad.unwrap_or(base.pad), hover_border: q.hover_border.unwrap_or(base.hover_border), image_zoom: q.image_zoom.unwrap_or(base.image_zoom), image_dim: q.image_dim.unwrap_or(base.image_dim), ..base.clone() };
            &in_queue
        }
        None => &crate::preset::active().app.row_look,
    };
    let (rect, base) = ui.allocate_exact_size(vec2(ui.available_width(), rl.height), Sense::hover());
    if !art_visible(ui, rect) {
        return base;
    }
    // ドラッグ中は、ドロップ先だけが表示されるべきです。
    let hovered = base.contains_pointer() && ui.ctx().dragged_id().is_none();
    let like_on_hover = !o.pick && o.selected.is_none();
    let (rating, show_rating, dimmed) = super::ratings::row(ui, t, o.liked, hovered && like_on_hover);
    let rating = rating.filter(|r| show_rating && (*r != SongRating::Indifferent || like_on_hover));
    let opacity = if dimmed { 0.58 } else { 1.0 };
    let dur_w = 52.0;
    let rating_w = if show_rating { 28.0 } else { 0.0 };
    // 選択中: カバー (左の54 px) が再生し、行の残りが選択します。
    let hit_left = if o.pick && o.number.is_none() { rect.left() + 54.0 } else { rect.left() };
    let hit_rect = Rect::from_min_max(pos2(hit_left, rect.top()), pos2(rect.right() - 42.0, rect.bottom()));
    let resp = named(ui.interact(hit_rect, base.id.with("play"), Sense::click()), &song_name(&t.title, t.explicit)).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), base.id.with("h"), hovered, 0.15);
    // 行自体の場所で大きくなったり小さくなったりし、周りのリストはそのままです。
    let press = if resp.is_pointer_button_down_on() { crate::preset::active().app.controls.press_rows } else { 1.0 };
    let rect = if rl.hover_scale != 1.0 || press != 1.0 { Rect::from_center_size(rect.center(), rect.size() * (1.0 + (rl.hover_scale - 1.0) * h) * press) } else { rect };
    let rect = rect.translate(vec2(0.0, -rl.hover_lift * h));
    if h > 0.0 || o.current {
        let a = if o.current { rl.current + 0.05 * h } else { rl.hover * h };
        let fill = if o.current && !rl.current_color.is_empty() { theme::with_alpha(crate::preset::paint(&rl.current_color, o.accent), a) } else { theme::glass(a) };
        fill_rounded(ui, rect, rl.radius, fill);
        let outline = crate::preset::active().app.controls.ghost_outline.max(rl.hover_border);
        if outline > 0.0 && h > 0.0 {
            ui.painter().rect_stroke(rect, rl.radius, egui::Stroke::new(1.0, theme::glass(outline * h)), egui::StrokeKind::Inside);
        }
        if o.current && rl.current_bar > 0.0 {
            ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rl.current_bar, rect.height())), rl.current_bar / 2.0, o.accent);
        }
    }
    if rl.separator > 0.0 {
        ui.painter().hline(rect.x_range(), rect.bottom(), egui::Stroke::new(1.0, theme::glass(rl.separator)));
    }
    // 選択中は、カバーは曲を示すだけ (クリックで選択) で、選択された行は色付けされます。
    let h = if o.selected.is_some() { 0.0 } else { h };
    if o.selected == Some(true) {
        ui.painter().rect_filled(rect, 8.0, theme::with_alpha(o.accent, 0.14));
    }
    if o.pick {
        let p = theme::anim_bool(ui.ctx(), base.id.with("p"), resp.hovered(), 0.12);
        if p > 0.0 {
            ui.painter().rect_stroke(rect, 8.0, egui::Stroke::new(1.5, theme::with_alpha(o.accent, p)), egui::StrokeKind::Inside);
        }
    }
    let mut x = rect.left() + rl.pad;
    let cy = rect.center().y;
    if let Some(on) = o.selected {
        checkbox(ui, pos2(x + 9.0, cy), on);
        x += 30.0;
    }
    if let Some(n) = o.number {
        let slot = Rect::from_center_size(pos2(x + 12.0, cy), vec2(24.0, 24.0));
        if o.current {
            equalizer(ui, slot.shrink(4.0), o.time, o.playing, theme::with_alpha(o.accent, opacity));
        } else if h > 0.5 {
            play_triangle(ui, slot.center(), 6.0, theme::text());
        } else {
            ui.painter().text(slot.center(), Align2::CENTER_CENTER, n.to_string(), theme::regular(14.0), theme::with_alpha(theme::text_dim(), opacity));
        }
        x += 36.0;
    } else {
        let img = Rect::from_min_size(pos2(x, cy - rl.thumb_px / 2.0), Vec2::splat(rl.thumb_px));
        let tr = rl.thumb_radius.unwrap_or_else(theme::thumb_radius);
        paint_cover(ui, img, &t.thumbs, tr, 1.0 + rl.image_zoom * h);
        if dimmed {
            ui.painter().rect_filled(img, tr, theme::panel(1.0 - opacity));
        }
        if o.pick {
            let play = named(ui.interact(img, base.id.with("cover"), Sense::click()), crate::tr!("ui-play")).on_hover_text(crate::tr!("ui-play")).on_hover_cursor(egui::CursorIcon::PointingHand);
            if play.clicked() {
                acts.push(Action::Play(vec![t.clone()], 0));
            }
        }
        if o.current {
            ui.painter().rect_filled(img, tr, theme::shade(0.45));
            equalizer(ui, img.shrink(10.0), o.time, o.playing, Color32::WHITE);
        } else if h > 0.0 {
            ui.painter().rect_filled(img, tr, theme::shade(rl.image_dim * h));
            play_triangle(ui, img.center(), 7.0, theme::with_alpha(Color32::WHITE, h));
        }
        x += rl.thumb_px + 14.0;
    }
    let right = rect.right() - 41.0 - rl.pad;
    let dim = theme::with_alpha(theme::text_dim(), rl.byline_alpha * opacity);
    let text_right = right - dur_w - rating_w;
    let avail = text_right - x;
    let wide = avail > 520.0;
    // アルバムの行 (番号付き) は曲名と再生回数だけです。他の行は
    // タイトル + アーティスト、その後アルバム、そして余地がある場合は再生回数です。
    let album_row = o.number.is_some();
    let (title_w, plays_x, album_x) = match (wide, o.show_album, o.plays_col) {
        (true, true, true) => (avail * 0.45, Some(x + avail * 0.82), Some(x + avail * 0.5)),
        (true, true, false) => (avail * 0.55, None, Some(x + avail * 0.6)),
        (true, false, true) => (avail * 0.78, Some(x + avail * 0.82), None),
        _ => (avail, None, None),
    };
    let plays = t.plays.map(|n| crate::tr!("status-plays", count = n, shown = crate::i18n::decimal(&crate::backend::compact(n))));
    let title_col = if dimmed { theme::with_alpha(theme::text_dim(), opacity) } else if o.current { o.accent } else { theme::text() };
    let sub = match (album_row, &plays, plays_x) {
        (true, Some(p), None) => Some(p.clone()),
        (true, _, _) => None,
        (false, Some(p), None) => Some(format!("{} \u{2022} {p}", t.artist_line())),
        (false, _, _) => Some(t.artist_line()),
    };
    // 最初に追加した人です: 狭いキューでは行の末尾が切り取られます。
    let sub = match (sub, &o.added) {
        (Some(s), Some(by)) if !s.is_empty() => Some(format!("{by} • {s}")),
        (_, Some(by)) => Some(by.clone()),
        (sub, _) => sub,
    };
    let title_y = if sub.is_some() { cy - 18.0 } else { cy - 9.0 };
    // ダウンロードされた曲は、その2行目の開始に印が付けられます (それがない場合は唯一の行)。
    let marked = crate::downloads::is_listed(t);
    let mark_w = if marked { DOWNLOAD_MARK_W } else { 0.0 };
    let (title_x, title_room) = if sub.is_none() { (x + mark_w, title_w - mark_w) } else { (x, title_w) };
    if marked {
        download_mark(ui, x, if sub.is_some() { cy + 10.0 } else { cy }, opacity);
    }
    title_at(ui, pos2(title_x, title_y), &t.title, t.explicit, theme::semibold(14.5), title_col, title_room);
    if let Some(sub) = &sub {
        linked_text(ui, pos2(x + mark_w, cy + 2.0), sub, &t.artists, theme::regular(13.0), dim, title_w - mark_w, acts);
    }
    if let (Some(px), Some(p)) = (plays_x, &plays) {
        ui.painter().text(pos2(px, cy), Align2::LEFT_CENTER, p, theme::regular(13.5), dim);
    }
    if let (Some(ax), Some(album)) = (album_x, &t.album) {
        let w = plays_x.unwrap_or(text_right) - ax - 10.0;
        let album_color = theme::with_alpha(theme::text_dim(), opacity);
        let g = galley(ui, &album.name, theme::regular(13.5), album_color, w);
        let ar = Rect::from_min_size(pos2(ax, cy - 9.0), g.size());
        ui.painter().galley(ar.min, g.clone(), album_color);
        // アルバム名は、アーティスト名と同様にアルバムを開きます。
        if let Some(id) = &album.id {
            let r = named(ui.interact(ar, resp.id.with("album"), Sense::click()), &album.name);
            let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.hovered() {
                ui.painter().hline(ar.x_range(), ar.bottom() - 1.0, egui::Stroke::new(1.0, album_color));
            }
            if r.clicked() {
                acts.push(Action::Open(Target::Album(id.clone())));
            }
        }
        tip_if_elided(ui, ar, &g, &album.name);
    }
    if let Some(rating) = rating {
        let label = match rating {
            SongRating::Like => crate::tr!("ui-unlike"),
            SongRating::Dislike => crate::tr!("ui-remove-dislike"),
            SongRating::Indifferent => crate::tr!("ui-like-song"),
        };
        let slot = Rect::from_center_size(pos2(text_right + rating_w / 2.0, cy), Vec2::splat(26.0));
        let button = named(ui.interact(slot, base.id.with(("rating", label)), Sense::click()), label)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let gesture = super::ratings::like_gesture(ui, &button, super::ratings::rating_id(t), rating == SongRating::Like, None);
        let highlighted = button.hovered() || button.has_focus();
        if rating != SongRating::Indifferent || hovered || button.has_focus() {
            if rating == SongRating::Dislike {
                if highlighted && theme::light() {
                    ui.painter().circle_filled(slot.center(), 11.0, theme::shade(0.68));
                }
                super::vector::dislike(ui, slot.center(), 14.0, true, if highlighted { Color32::WHITE } else { dim });
            } else {
                // ハート自体がポインタがその上にあることを示します: 空のものが灰色に塗られ、
                // その周りの色の輪が行の一部に見えたためです (#505)。
                let ink = if !highlighted { dim } else if theme::light() { theme::text() } else { Color32::WHITE };
                let fill = if rating == SongRating::Like { ink } else { theme::text_dim() };
                // ポインタのみです: キーボードフォーカスにはそのリングがあり、塗りつぶされたハートは好かれたものとして読み取られてしまいます。
                let filled = if rating == SongRating::Like || button.hovered() { 1.0 } else { 0.0 };
                super::ratings::unlike_heart(ui, slot.center(), 14.0, filled, ink, fill, gesture.progress);
            }
            focus_ring(ui, &button, slot, 13.0);
        }
        if gesture.hint {
            super::ratings::unlike_hint(ui, &button);
        } else if rating != SongRating::Like {
            button.clone().on_hover_text(label);
        }
        if gesture.activate {
            acts.push(match rating {
                SongRating::Like => Action::RemoveLike(super::ratings::rated_track(t)),
                SongRating::Dislike => Action::RemoveDislike(super::ratings::rating_id(t).to_owned()),
                SongRating::Indifferent => Action::Like(super::ratings::rated_track(t), true),
            });
        }
    }
    let always_actions = super::shell::sidebar_narrow(ui.ctx()) || cfg!(target_os = "ios") || super::dev::simulate_ios();
    // `hovered` ではありません: キューのドラッグ grip は press からドラッグされたものとして数えられ、それが × を
    // クリックが着地する前に隠してしまいます。キューは、本物のドラッグが始まったらそれを除外します。
    match o.queue_remove.filter(|_| always_actions || base.contains_pointer()) {
        Some(i) => {
            let x = Rect::from_center_size(pos2(right - 14.0, cy), Vec2::splat(28.0));
            let xr = named(ui.interact(x, base.id.with("rm"), Sense::click()), crate::tr!("ui-remove-queue")).on_hover_cursor(egui::CursorIcon::PointingHand);
            if xr.hovered() {
                ui.painter().circle_filled(x.center(), 14.0, theme::glass(0.16));
            }
            icon_at(ui, x.center(), icon::X, 15.0, if xr.hovered() { theme::text() } else { theme::text_dim() });
            if xr.clicked() {
                acts.push(Action::QueueRemove(i));
            }
        }
        None => {
            if let Some(d) = t.duration {
                digits_at(ui, pos2(right, cy), &super::fmt_time(d), theme::regular(13.0), dim);
            }
        }
    }
    let more_rect = Rect::from_center_size(pos2(rect.right() - 20.0, cy), Vec2::splat(30.0));
    // 一部のテーマでは静止時は非表示ですが、なくなってはいません: ホバー時にそこにあり、右クリックで同じメニューが開きます。
    let more_id = base.id.with("more");
    let open_id = more_id.with("open");
    if always_actions || !rl.hover_menu || hovered || ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false)) {
        let more = more_button(ui, more_rect, more_id, crate::tr!("ui-song-options"));
        menu_popup(&more).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| song_menu(ui, t, o.liked, o.remove, acts));
        if rl.hover_menu && !always_actions {
            let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&more));
            ui.data_mut(|d| d.insert_temp(open_id, open));
        }
    }
    // 行のどこを右クリックしても同じメニューが開きます。
    context_popup(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| song_menu(ui, t, o.liked, o.remove, acts));
    resp
}

/// `right` で終わる時刻で、テーマがそれらを持つ場合は等幅の数字です。
pub fn digits_at(ui: &Ui, right: Pos2, s: &str, font: egui::FontId, color: Color32) -> Rect {
    if !crate::preset::active().app.tabular_digits {
        return ui.painter().text(right, Align2::RIGHT_CENTER, s, font, color);
    }
    time_at(ui, right, Align2::RIGHT_CENTER, s, font, color)
}

/// `s` で、すべての数字が最も広い数字と同じ幅のセルの中央に配置され、再生中の時刻が
/// その幅を保持し、毎秒横にずれたりしません (egui はフォントにその
/// 表形式の数字を尋ねられません)。それ以外は自前の幅を保持します。
pub fn time_galley(ui: &Ui, s: &str, font: egui::FontId, color: Color32) -> std::sync::Arc<egui::Galley> {
    use egui::text::{LayoutJob, TextFormat};
    // 正確な送り幅で、galley の丸められたサイズではありません。
    let advance = |g: &egui::Galley| g.rows.first().map_or(0.0, |r| r.row.size.x);
    let width_of = |c: char| advance(&ui.painter().layout_no_wrap(c.to_string(), font.clone(), color));
    let widths: [f32; 10] = std::array::from_fn(|d| width_of(char::from(b'0' + d as u8)));
    let cell = widths.iter().copied().fold(0.0, f32::max);
    let format = TextFormat::simple(font.clone(), color);
    let mut job = LayoutJob::default();
    // 各数字がその後に残す空間で、次に来るものに与えられます。
    let mut carry = 0.0;
    // 全体が測るべきもので、同じ形のすべての時刻で同じです。
    let mut target = 0.0;
    let mut buf = [0u8; 4];
    for c in s.chars() {
        let pad = c.to_digit(10).map_or(0.0, |d| cell - widths[d as usize]);
        target += if c.is_ascii_digit() { cell } else { width_of(c) };
        job.append(c.encode_utf8(&mut buf), carry + pad / 2.0, format.clone());
        carry = pad / 2.0;
    }
    // 最後の数字の後半分で、幅がどの数字で終わるかに依存しません。
    job.append("", carry, format);
    let g = ui.fonts_mut(|f| f.layout_job(job.clone()));
    // glyph の送り幅はスナップされるため、合計はわずかにずれることがあります: 最後にそれを補います。
    let off = target - advance(&g);
    if off.abs() < 1e-3 {
        return g;
    }
    if let Some(last) = job.sections.last_mut() {
        last.leading_space = (last.leading_space + off).max(0.0);
    }
    ui.fonts_mut(|f| f.layout_job(job))
}

/// ボタンでもある、再生中の時刻 `g` が `at` に描かれたもの (`hit` 上) です: クリックで
/// 曲の長さと残り時間を切り替えます (`left`)。自前の対象で、プレイヤー
/// バーの再生中へのクリックの上にあります。ホバーまたはフォーカス時はより明るくなります。
pub fn time_toggle(ui: &Ui, hit: Rect, at: Pos2, g: std::sync::Arc<egui::Galley>, [rest, hover]: [Color32; 2], left: &mut bool) {
    let name = if *left { tr!("player-time-show-length", time = g.text()) } else { tr!("player-time-show-left", time = g.text()) };
    let resp = named(ui.interact(hit, ui.scope_id().with("time-toggle"), Sense::click()), &name).on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        *left = !*left;
    }
    let ring = Rect::from_min_size(at, g.size()).expand(2.0);
    focus_ring(ui, &resp, ring, 4.0);
    // フォーカスリングのないテーマでも、フォーカスがどこにあるかは表示されます。動画上の白いテキストを含みます。
    if resp.has_focus() && crate::preset::active().app.controls.focus.is_none() {
        ui.painter().rect_stroke(ring, 4.0, egui::Stroke::new(1.0, hover), egui::StrokeKind::Outside);
    }
    let lit = resp.hovered() || resp.has_focus();
    ui.painter().galley_with_override_text_color(at, g, if lit { hover } else { rest });
}

/// [`time_galley`] が `pos` に `align` で描かれたもので、`Painter::text` がする形式です。
pub fn time_at(ui: &Ui, pos: Pos2, align: Align2, s: &str, font: egui::FontId, color: Color32) -> Rect {
    let g = time_galley(ui, s, font, color);
    let rect = align.anchor_size(pos, g.size());
    ui.painter().galley(rect.min, g, color);
    rect
}

/// `c` を中心とする 18 px のチェックボックスで、チェックされた場合はプライマリピルのように白くなります。
fn checkbox(ui: &Ui, c: Pos2, on: bool) {
    let r = Rect::from_center_size(c, Vec2::splat(18.0));
    if on {
        ui.painter().rect_filled(r, 5.0, theme::text());
        icon_at(ui, c, icon::CHECK, 13.0, theme::on_text());
    } else {
        ui.painter().rect_stroke(r, 5.0, egui::Stroke::new(1.5, theme::text_dim()), egui::StrokeKind::Inside);
    }
}

/// 任意のストラップライン/アバターと ‹ › スクロール矢印を持つセクションヘッダーで、そのうちどちらが
/// 行き先を持つかです ([`shelf_arrows`])。行き先がないものは薄く表示され、もう一方がその
/// 場所をポインタの下に保持します。どちらもない場合は、両方が隠されます。
/// (左スクロール、右スクロール) のクリックを返します。
pub fn shelf_header(ui: &mut Ui, title: &str, strap: Option<&str>, strap_thumb: Option<&str>, arrows: Option<(bool, bool)>) -> (bool, bool) {
    let mut res = (false, false);
    let look = &crate::preset::active().app;
    ui.add_space(26.0);
    ui.horizontal(|ui| {
        if let Some(url) = strap_thumb {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 20.0, theme::glass(0.1));
            paint_remote(ui, url, r, 20.0, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            ui.add_space(4.0);
        }
        ui.vertical(|ui| {
            if let Some(s) = strap {
                ui.label(egui::RichText::new(s.to_uppercase()).font(theme::semibold(12.0)).color(theme::with_alpha(theme::text_dim(), look.strap_alpha)));
            }
            ui.label(egui::RichText::new(title).font(theme::weighted(look.heading_weight, look.heading_px)).extra_letter_spacing(look.heading_tracking_em * look.heading_px).color(theme::text()));
        });
        if let Some((left, right)) = arrows {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !left && !right {
                    // それらは余地を保持し、そうでないと現れたり消えたりするにつれてページがずれてしまいます。
                    ui.set_invisible();
                }
                let turn = crate::preset::active().app.controls.arrow_hover;
                let mut arrow = |on, glyph, name: &str| ui.add_enabled_ui(on, |ui| icon_button_turning(ui, glyph, 18.0, name, false, turn)).inner.clicked();
                res.1 = arrow(right, icon::CHEVRON_RIGHT, &crate::tr!("ui-scroll-right", title = title));
                res.0 = arrow(left, icon::CHEVRON_LEFT, &crate::tr!("ui-scroll-left", title = title));
            });
        }
    });
    ui.add_space(12.0);
    res
}

/// 完全な viewport ページに対する揃った開始位置で、最後のページが完全なものです。
fn shelf_page_starts(count: usize, visible: usize) -> Vec<usize> {
    let visible = visible.max(1);
    let last = count.saturating_sub(visible);
    let mut starts = vec![0];
    let mut next = visible;
    while next < last {
        starts.push(next);
        next += visible;
    }
    if last > *starts.last().unwrap() {
        starts.push(last);
    }
    starts
}

fn shelf_page_target(starts: &[usize], step: f32, from: f32, nudge: i32) -> f32 {
    let next = if nudge > 0 {
        starts.iter().copied().find(|&start| start as f32 * step > from + 0.5).unwrap_or(*starts.last().unwrap())
    } else {
        starts.iter().copied().rev().find(|&start| (start as f32 * step) < from - 0.5).unwrap_or(starts[0])
    };
    next as f32 * step
}

fn shelf_arrows_id(id: &str) -> egui::Id {
    egui::Id::unique(("hscroll", id)).with("arrows")
}

/// この `id` の [`h_scroll`] で、どちらの矢印 (左、右) が行き先を持つかで、最後に
/// レイアウトされたとおりです。その末尾には持ち込める `more` があり、右のものがそれを要求します。
pub fn shelf_arrows(ui: &Ui, id: &str, more: bool) -> (bool, bool) {
    let (left, right) = ui.ctx().data(|d| d.get_temp(shelf_arrows_id(id))).unwrap_or_default();
    (left, right || (more && left))
}

/// 横スクロール領域の左右端で、内容自体の alpha を減衰させる (マスク方式)。
/// 歌詞側の `karaoke::fade_edges` と同じ考え方: 背景色のグラデーションを
/// 上に塗る方式では、ページ背景がグラデーションやぼかしの場合にグレーの帯
/// として見えてしまうため、描画済みの図形の alpha を端からの距離に応じて
/// 減衰させ、ページ背景がそのまま透けるようにする。減衰は要素単位の
/// 表示/非表示ではなく位置ごとに連続的に行う: mesh は 2px の帯に切って
/// 頂点ごとに、角丸矩形や円は輪郭 mesh 化してから同じく帯に切って、
/// text のように位置ごとの alpha を持てないものは表示区間内の平均で近似する。
/// `from` は内容を描く直前の図形 index で、それ以降に描かれたものだけが対象。
/// `left` / `right` は、その側にまだ続きがある場合にのみ true とする
/// (端までスクロールし切っている側にはフェードを付けない)。
fn fade_h_edges(ctx: &egui::Context, layer: egui::LayerId, from: ShapeIdx, rect: Rect, zone: f32, left: bool, right: bool) {
    if !left && !right {
        return;
    }
    let edge = HEdgeFade { rect, zone: zone.max(1.0), left, right };
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        for i in from.0..list.next_idx().0 {
            list.mutate_shape(ShapeIdx(i), |c| edge.shape(&mut c.shape));
        }
    });
}

struct HEdgeFade {
    rect: Rect,
    zone: f32,
    left: bool,
    right: bool,
}

impl HEdgeFade {
    fn k(&self, x: f32) -> f32 {
        let s = |d: f32| {
            let t = (d / self.zone).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let l = if self.left { s(x - self.rect.left()) } else { 1.0 };
        let r = if self.right { s(self.rect.right() - x) } else { 1.0 };
        l * r
    }

    /// 区間 [a, b] における k の平均 (8点サンプリング)。text のように位置ごとの
    /// alpha を持てない図形で、中心が zone に入った途端に全体が一段階暗くなる
    /// ような消え方を避けるために使う。
    fn k_avg(&self, a: f32, b: f32) -> f32 {
        if b - a < 0.01 {
            return self.k((a + b) / 2.0);
        }
        let n = 8;
        (0..n).map(|i| self.k(a + (b - a) * (i as f32 + 0.5) / n as f32)).sum::<f32>() / n as f32
    }

    /// x 区間 [l, r] がどちらかの fade zone に触れているか。
    fn touches_zone(&self, l: f32, r: f32) -> bool {
        (self.left && l < self.rect.left() + self.zone) || (self.right && r > self.rect.right() - self.zone)
    }

    fn shape(&self, shape: &mut Shape) {
        match shape {
            Shape::Mesh(m) => {
                let inner_l = self.rect.left() + if self.left { self.zone } else { 0.0 };
                let inner_r = self.rect.right() - if self.right { self.zone } else { 0.0 };
                if m.vertices.iter().any(|v| v.pos.x < inner_l || v.pos.x > inner_r) {
                    *m = Arc::new(self.mesh(m));
                }
            }
            Shape::Rect(r) => {
                let rr = r.rect;
                if self.touches_zone(rr.left(), rr.right()) {
                    if r.angle != 0.0 {
                        // 回転した矩形は fan 化では再現できないため、表示区間内の
                        // 平均で近似する (テクスチャ付きでも tint の乗算として効く)。
                        let k = self.k_avg(rr.left(), rr.right());
                        r.fill = r.fill.gamma_multiply(k);
                        r.stroke.color = r.stroke.color.gamma_multiply(k);
                        return;
                    }
                    // 角丸矩形は輪郭 mesh 化してから帯に切り、位置ごとの alpha に
                    // する。中心基準で全体を一様に暗くすると、カードの背景が
                    // 段階的に消えて見えるため。テクスチャ付きの矩形
                    // (`Image::paint_at` が出すジャケット画像はこちらで、fill は
                    // テクスチャへの tint) は、テクスチャと UV を引き継がないと
                    // 白いピクセルを全面に描く mesh に化けてしまうため、brush を
                    // そのまま fan へ渡す。
                    let fan = match &r.brush {
                        Some(brush) => rounded_rect_mesh_uv(rr, r.corner_radius, r.fill, brush.fill_texture_id, brush.uv),
                        None => rounded_rect_mesh(rr, r.corner_radius, r.fill),
                    };
                    let fill = Shape::Mesh(Arc::new(self.mesh(&fan)));
                    if r.stroke.width <= 0.0 || r.stroke.color == Color32::TRANSPARENT {
                        *shape = fill;
                    } else {
                        let mut stroke_only = r.clone();
                        stroke_only.fill = Color32::TRANSPARENT;
                        stroke_only.stroke.color = stroke_only.stroke.color.gamma_multiply(self.k_avg(rr.left(), rr.right()));
                        *shape = Shape::Vec(vec![fill, Shape::Rect(stroke_only)]);
                    }
                }
            }
            Shape::Circle(c) => {
                if self.touches_zone(c.center.x - c.radius, c.center.x + c.radius) {
                    let m = ellipse_mesh(c.center, Vec2::splat(c.radius), c.fill);
                    let mut out = Shape::Mesh(Arc::new(self.mesh(&m)));
                    if c.stroke.width > 0.0 && c.stroke.color != Color32::TRANSPARENT {
                        let mut stroke_only = *c;
                        stroke_only.fill = Color32::TRANSPARENT;
                        stroke_only.stroke.color = stroke_only.stroke.color.gamma_multiply(self.k_avg(c.center.x - c.radius, c.center.x + c.radius));
                        out = Shape::Vec(vec![out, Shape::Circle(stroke_only)]);
                    }
                    *shape = out;
                }
            }
            Shape::Ellipse(e) => {
                if self.touches_zone(e.center.x - e.radius.x, e.center.x + e.radius.x) {
                    let m = ellipse_mesh(e.center, e.radius, e.fill);
                    let mut out = Shape::Mesh(Arc::new(self.mesh(&m)));
                    if e.stroke.width > 0.0 && e.stroke.color != Color32::TRANSPARENT {
                        let mut stroke_only = *e;
                        stroke_only.fill = Color32::TRANSPARENT;
                        stroke_only.stroke.color = stroke_only.stroke.color.gamma_multiply(self.k_avg(e.center.x - e.radius.x, e.center.x + e.radius.x));
                        out = Shape::Vec(vec![out, Shape::Ellipse(stroke_only)]);
                    }
                    *shape = out;
                }
            }
            Shape::LineSegment { points, stroke } => {
                let (a, b) = (points[0].x.min(points[1].x), points[0].x.max(points[1].x));
                stroke.color = stroke.color.gamma_multiply(self.k_avg(a, b));
            }
            Shape::Text(t) => {
                // text は位置ごとの alpha を持てないため、表示されている区間内の
                // 平均で近似する (中心基準より段階感が少ない)。
                let a = t.pos.x.max(self.rect.left());
                let b = (t.pos.x + t.galley.size().x).min(self.rect.right());
                t.opacity_factor *= self.k_avg(a, b);
            }
            Shape::Vec(v) => v.iter_mut().for_each(|s| self.shape(s)),
            _ => {}
        }
    }

    fn mesh(&self, m: &Mesh) -> Mesh {
        use egui::epaint::Vertex;
        const BAND: f32 = 2.0;
        let (r, z) = (self.rect, self.zone);
        let mut cuts = Vec::new();
        for (a, b) in [(r.left(), r.left() + z), (r.right() - z, r.right())] {
            let n = ((b - a) / BAND).ceil().max(1.0) as usize;
            cuts.extend((0..=n).map(|i| a + (b - a) * i as f32 / n as f32));
        }
        let lerp = |a: &Vertex, b: &Vertex, t: f32| Vertex { pos: a.pos + (b.pos - a.pos) * t, uv: a.uv + (b.uv - a.uv) * t, color: a.color.lerp_to_gamma(b.color, t) };
        // 縦の直線 x の片側にある polygon の部分。
        let clip = |poly: &[Vertex], x: f32, keep_right: bool, kept: &mut Vec<Vertex>| {
            let inside = |v: &Vertex| if keep_right { v.pos.x >= x } else { v.pos.x <= x };
            kept.clear();
            for i in 0..poly.len() {
                let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
                if inside(a) {
                    kept.push(*a);
                }
                if inside(a) != inside(b) {
                    kept.push(lerp(a, b, (x - a.pos.x) / (b.pos.x - a.pos.x)));
                }
            }
        };
        let mut out = Mesh::with_texture(m.texture_id);
        let (mut xs, mut right_part, mut piece): (Vec<f32>, Vec<Vertex>, Vec<Vertex>) = (Vec::new(), Vec::new(), Vec::new());
        for tri in m.indices.as_chunks::<3>().0 {
            let poly = [m.vertices[tri[0] as usize], m.vertices[tri[1] as usize], m.vertices[tri[2] as usize]];
            let lo = poly.iter().map(|v| v.pos.x).fold(f32::INFINITY, f32::min);
            let hi = poly.iter().map(|v| v.pos.x).fold(f32::NEG_INFINITY, f32::max);
            if hi <= r.left() || lo >= r.right() {
                continue;
            }
            // 両方の fade zone から clear: cut または dim するものはない。
            let clear_l = if self.left { r.left() + z } else { r.left() };
            let clear_r = if self.right { r.right() - z } else { r.right() };
            if lo >= clear_l && hi <= clear_r {
                let base = out.vertices.len() as u32;
                out.vertices.extend_from_slice(&poly);
                out.indices.extend([base, base + 1, base + 2]);
                continue;
            }
            xs.clear();
            xs.push(lo.max(r.left()));
            xs.extend(cuts.iter().copied().filter(|&x| x > lo && x < hi));
            xs.push(hi.min(r.right()));
            for w in xs.windows(2) {
                clip(&poly, w[0], true, &mut right_part);
                clip(&right_part, w[1], false, &mut piece);
                if piece.len() < 3 {
                    continue;
                }
                let base = out.vertices.len() as u32;
                out.vertices.extend(piece.iter().map(|v| Vertex { color: v.color.gamma_multiply(self.k(v.pos.x)), ..*v }));
                for i in 1..piece.len() as u32 - 1 {
                    out.indices.extend([base, base + i, base + i + 1]);
                }
            }
        }
        out
    }
}

/// 角丸矩形の輪郭を中心からの fan で mesh 化したもの (塗りのみ)。
/// fade zone に触れた矩形を、位置ごとの alpha で切れる形にするため。
fn rounded_rect_mesh(rect: Rect, radius: egui::CornerRadius, fill: Color32) -> Mesh {
    rounded_rect_mesh_uv(rect, radius, fill, egui::TextureId::default(), Rect::from_min_size(egui::epaint::WHITE_UV, Vec2::ZERO))
}

/// [`rounded_rect_mesh`] のテクスチャ付き版: fan の各頂点の UV を、矩形内の
/// 位置から `uv` の範囲へ affine に決める。テクスチャ付き矩形 (画像) を
/// テクスチャなしで mesh 化すると、白いピクセルを全面に描いてしまう。
fn rounded_rect_mesh_uv(rect: Rect, radius: egui::CornerRadius, fill: Color32, tex: egui::TextureId, uv: Rect) -> Mesh {
    let max_r = (rect.width().min(rect.height()) / 2.0).max(0.0);
    let rad = |v: u8| (v as f32).min(max_r);
    let corners = [
        (pos2(rect.right() - rad(radius.ne), rect.top() + rad(radius.ne)), rad(radius.ne), -90.0),
        (pos2(rect.right() - rad(radius.se), rect.bottom() - rad(radius.se)), rad(radius.se), 0.0),
        (pos2(rect.left() + rad(radius.sw), rect.bottom() - rad(radius.sw)), rad(radius.sw), 90.0),
        (pos2(rect.left() + rad(radius.nw), rect.top() + rad(radius.nw)), rad(radius.nw), 180.0),
    ];
    let mut outline: Vec<Pos2> = Vec::new();
    for (center, r, from) in corners {
        let steps = if r > 0.5 { 6 } else { 1 };
        for i in 0..=steps {
            let a = (from + 90.0 * i as f32 / steps as f32).to_radians();
            let pt = if r > 0.5 { center + r * vec2(a.cos(), a.sin()) } else { center };
            if outline.last().is_none_or(|p: &Pos2| (*p - pt).length() > 0.01) {
                outline.push(pt);
            }
        }
    }
    let uv_at = |p: Pos2| pos2(egui::remap(p.x, rect.x_range(), uv.x_range()), egui::remap(p.y, rect.y_range(), uv.y_range()));
    let mut mesh = Mesh::with_texture(tex);
    mesh.vertices.push(egui::epaint::Vertex { pos: rect.center(), uv: uv_at(rect.center()), color: fill });
    mesh.vertices.extend(outline.iter().map(|pt| egui::epaint::Vertex { pos: *pt, uv: uv_at(*pt), color: fill }));
    for i in 1..=outline.len() as u32 {
        let next = if i == outline.len() as u32 { 1 } else { i + 1 };
        mesh.indices.extend([0, i, next]);
    }
    mesh
}

/// 円・楕円の輪郭を中心からの fan で mesh 化したもの (塗りのみ)。
fn ellipse_mesh(center: Pos2, radius: Vec2, fill: Color32) -> Mesh {
    const SEGMENTS: usize = 24;
    let mut mesh = Mesh::with_texture(egui::TextureId::default());
    mesh.vertices.push(egui::epaint::Vertex { pos: center, uv: egui::epaint::WHITE_UV, color: fill });
    for i in 0..SEGMENTS {
        let a = i as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        mesh.vertices.push(egui::epaint::Vertex { pos: center + vec2(radius.x * a.cos(), radius.y * a.sin()), uv: egui::epaint::WHITE_UV, color: fill });
    }
    for i in 1..=SEGMENTS as u32 {
        let next = if i == SEGMENTS as u32 { 1 } else { i + 1 };
        mesh.indices.extend([0, i, next]);
    }
    mesh
}

/// 可変幅のアイテムの行 (チップなど) 用のプレーンな横スクローラーです — [`h_scroll`] の
/// 棚と同じドラッグと滑走の感触ですが、ページスナップ矢印はありません: それらは固定のアイテム幅でページングしますが、
/// 異なるサイズのチップの行にはそれがありません。縁の
/// フェードだけが、縁の先に続きがあることの唯一のヒントで、`h_scroll` 自体のものと同様です。
pub fn h_free_scroll<R>(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let sid = egui::Id::unique(("hfree", id));
    let anim_id = sid.with("anim");
    let coast_id = sid.with("coast");
    let max_id = sid.with("max");
    let size_id = sid.with("size");
    use egui::scroll_area::{DragScroll, ScrollSource};
    let mut area = egui::ScrollArea::horizontal()
        .id_salt(sid)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .scroll_source(ScrollSource { drag: DragScroll::Never, ..ScrollSource::default() });
    let state_id = ui.make_persistent_id(egui::IdSalt::new(sid));
    let current = egui::scroll_area::State::load(ui.ctx(), state_id).map_or(0.0, |s| s.clamped_offset().x);
    // 前 frame のものです: この frame 自体のコンテンツ幅は、下の `area.show` まで分かりません。
    let max_scroll = ui.ctx().data(|d| d.get_temp::<f32>(max_id)).unwrap_or(0.0);
    let mut coast: Option<f32> = ui.ctx().data(|d| d.get_temp(coast_id));
    let mut held = None;
    let bounds = ui.ctx().data(|d| d.get_temp::<Vec2>(size_id)).map(|size| Rect::from_min_size(ui.cursor().min, size));
    let stop_coast = |ctx: &egui::Context| ctx.data_mut(|d| d.remove::<f32>(coast_id));
    if bounds.is_some_and(|r| ui.rect_contains_pointer(r)) && ui.input(|i| i.smooth_scroll_delta.x != 0.0) {
        coast = None;
        stop_coast(ui.ctx());
    }
    if let Some(rect) = bounds {
        let resp = ui.interact(rect, sid.with("drag"), Sense::DRAG);
        match shelf_drag(ui, &resp, sid.with("axis")) {
            ShelfDrag::Move(dx) => {
                coast = None;
                stop_coast(ui.ctx());
                held = Some((current - dx).clamp(0.0, max_scroll));
            }
            ShelfDrag::Coast(dx) => {
                let c = (current - dx).clamp(0.0, max_scroll);
                ui.ctx().animate_value_with_time(anim_id, current, 0.0);
                coast = Some(c);
                ui.ctx().data_mut(|d| d.insert_temp(coast_id, c));
            }
            ShelfDrag::Idle => {}
        }
    }
    if let Some(x) = held {
        area = area.horizontal_scroll_offset(x);
    } else if let Some(t) = coast {
        let v = ui.ctx().animate_value_with_time(anim_id, t, 0.35 * theme::speed());
        area = area.horizontal_scroll_offset(v);
        if (v - t).abs() < 0.5 {
            stop_coast(ui.ctx());
        }
    }
    // 内容を描く直前の図形 index: 端のフェード (マスク方式) の対象を
    // このスクローラーが描いたものだけに絞るため。
    let layer = ui.layer_id();
    let first_shape = ui.ctx().graphics(|g| g.get(layer).map_or(ShapeIdx(0), |l| l.next_idx()));
    let out = area.show(ui, add);
    let max_scroll = (out.content_size.x - out.inner_rect.width()).max(0.0);
    ui.ctx().data_mut(|d| {
        d.insert_temp(size_id, vec2(out.inner_rect.width(), out.content_size.y));
        d.insert_temp(max_id, max_scroll);
    });
    let rect = out.inner_rect;
    let x = coast.unwrap_or_else(|| out.state.clamped_offset().x);
    let fade_w = 22.0_f32.min(rect.width() / 4.0);
    if fade_w > 0.0 && super::shell::ios_ui() {
        // 縁のフェードはマスク方式: 背景色を上に塗るのではなく、内容自体の
        // alpha を端で減衰させる。端まで来ている側には付けない。
        fade_h_edges(ui.ctx(), layer, first_shape, rect, fade_w, x > 0.5, x < max_scroll - 0.5);
    }
    out.inner
}

/// カードまたは曲の列の揃ったページ間をアニメーションする横スクローラーです。
/// `by_item` の棚 (曲の列グリッド) は、ページ単位ではなく列単位でページング
/// します: 1回の操作で次の列の左端が領域の左端に揃い、はじきの滑走も
/// 最も近い列境界に着地します。カードの棚は表示分ずつ進むページ単位のままです。
#[allow(clippy::too_many_arguments)]
pub fn h_scroll<R>(ui: &mut Ui, id: &str, nudge: i32, count: usize, item_width: f32, gap: f32, by_item: bool, add: impl FnOnce(&mut Ui) -> R) -> (R, bool) {
    let sid = egui::Id::unique(("hscroll", id));
    let anim_id = sid.with("anim");
    // ScrollArea はその id_salt をもう一度ハッシュします。同じ ID を読みます。そうしないと左クリックは
    // 常にゼロから始まるように見えます。
    let state_id = ui.make_persistent_id(egui::IdSalt::new(sid));
    let current = egui::scroll_area::State::load(ui.ctx(), state_id).map_or(0.0, |s| s.clamped_offset().x);
    let target_id = sid.with("target");
    let coast_id = sid.with("coast");
    // 滑走を呼び出します: 矢印のものと、はじきのものです。
    let stop_glide = |ctx: &egui::Context| ctx.data_mut(|d| {
        d.remove::<f32>(target_id);
        d.remove::<f32>(coast_id);
    });
    let viewport_id = sid.with("viewport");
    let viewport = ui.ctx().data(|d| d.get_temp::<f32>(viewport_id)).unwrap_or_else(|| ui.available_width());
    let step = item_width + gap;
    let visible = ((viewport + gap) / step).floor().max(1.0) as usize;
    // ページングの開始位置。`by_item` では全列が開始位置になる (1列ずつ進む)。
    // ページ単位だと、開始位置が表示列数に依存して列の途中には止まれず、
    // 1回の操作で複数列を飛ばしてしまうため。
    let starts = shelf_page_starts(count, if by_item { 1 } else { visible });
    let last_start = *starts.last().unwrap();
    // 最後のページに、その最初のアイテムに正確に着地するのに十分な末尾の余地を与えます。
    let content_width = (last_start as f32 * step + viewport).max(count as f32 * step - gap);
    let max_scroll = (content_width - viewport).max(0.0);
    let mut reached_end = false;
    // 矢印がそれを送る場所で、それ以外でははじきが滑走する場所です: 矢印は
    // はじきが止まったはずの場所からではなく、現在の場所からページングします。
    let mut target: Option<f32> = ui.ctx().data(|d| d.get_temp(target_id));
    let mut coast: Option<f32> = ui.ctx().data(|d| d.get_temp(coast_id));
    if nudge != 0 {
        let t = shelf_page_target(&starts, step, target.unwrap_or(current), nudge);
        reached_end = nudge > 0 && count > visible && (t - last_start as f32 * step).abs() < 0.5;
        // アニメーターを実際の位置にスナップし、その後対象へ滑走します。
        ui.ctx().animate_value_with_time(anim_id, current, 0.0);
        (target, coast) = (Some(t), None);
        ui.ctx().data_mut(|d| {
            d.insert_temp(target_id, t);
            d.remove::<f32>(coast_id);
        });
    }
    // 棚自体のドラッグは上下のスワイプも受け取りページが動かなくなるため、
    // ドラッグはここで代わりに処理されます。最後にレイアウトされたとおりのカードの上で (それらの
    // 高さまでだけなので、下の棚には届きません)。
    use egui::scroll_area::{DragScroll, ScrollSource};
    let mut area = egui::ScrollArea::horizontal()
        .id_salt(sid)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .scroll_source(ScrollSource { drag: DragScroll::Never, ..ScrollSource::default() });
    let size_id = sid.with("size");
    let mut held = None;
    let cards = ui.ctx().data(|d| d.get_temp::<Vec2>(size_id)).map(|size| Rect::from_min_size(ui.cursor().min, size));
    // 棚の上の横スクロール (タッチパッド、Shift+ホイール) が滑走から引き継ぎます。
    // そうしないと滑走がそれを戻してしまいます。
    if cards.is_some_and(|r| ui.rect_contains_pointer(r)) && ui.input(|i| i.smooth_scroll_delta.x != 0.0) {
        (target, coast) = (None, None);
        stop_glide(ui.ctx());
    }
    if let Some(rect) = cards {
        let resp = ui.interact(rect, sid.with("drag"), Sense::DRAG);
        match shelf_drag(ui, &resp, sid.with("axis")) {
            ShelfDrag::Move(dx) => {
                // ドラッグが滑走から引き継ぎます。
                (target, coast) = (None, None);
                stop_glide(ui.ctx());
                held = Some((current - dx).clamp(0.0, max_scroll));
            }
            ShelfDrag::Coast(dx) => {
                let mut c = (current - dx).clamp(0.0, max_scroll);
                if by_item {
                    // 列単位の棚は、滑走の着地も最も近い列境界に揃える。
                    // 勢いのまま任意の位置に止まると、列の左端が領域の左端から
                    // ずれた中途半端な位置で止まってしまうため。
                    c = ((c / step).round() * step).clamp(0.0, max_scroll);
                }
                ui.ctx().animate_value_with_time(anim_id, current, 0.0);
                coast = Some(c);
                ui.ctx().data_mut(|d| d.insert_temp(coast_id, c));
            }
            ShelfDrag::Idle => {}
        }
    }
    if let Some(x) = held {
        area = area.horizontal_scroll_offset(x);
    } else if let Some(t) = target.or(coast) {
        let v = ui.ctx().animate_value_with_time(anim_id, t, 0.35 * theme::speed());
        area = area.horizontal_scroll_offset(v);
        if (v - t).abs() < 0.5 {
            stop_glide(ui.ctx());
        }
    }
    // 内容を描く直前の図形 index: 端のフェード (マスク方式) の対象を
    // この棚が描いたものだけに絞るため。
    let layer = ui.layer_id();
    let first_shape = ui.ctx().graphics(|g| g.get(layer).map_or(ShapeIdx(0), |l| l.next_idx()));
    let out = area.show(ui, |ui| ui.horizontal_top(|ui| {
        ui.set_min_width(content_width);
        add(ui)
    }).inner);
    ui.ctx().data_mut(|d| {
        d.insert_temp(viewport_id, out.inner_rect.width());
        // `inner_rect` の高さではありません: それは下に残されたすべての余地で、次の棚の上にあります。
        d.insert_temp(size_id, vec2(out.inner_rect.width(), out.content_size.y));
    });
    // ヘッダーの次 frame 用です: それは棚の前に描かれます。
    let at = target.unwrap_or(out.state.clamped_offset().x);
    // ドラッグやホイールで末尾まで来た場合も、矢印で末尾のページへ進めた
    // 場合と同じ「末尾に到達」を返す (呼び出し側の追加読み込みを発動させる)。
    // 末尾に居続ける間は毎フレーム発火しないよう、末尾へ入った瞬間だけを
    // 対象にし、末尾から離れたら再び発火できるようにする。
    let end_id = sid.with("end-hit");
    let at_end = count > visible && max_scroll > 0.0 && at >= max_scroll - 0.5;
    let was_at_end = ui.ctx().data(|d| d.get_temp::<bool>(end_id)).unwrap_or(false);
    if at_end && !was_at_end {
        reached_end = true;
    }
    ui.ctx().data_mut(|d| d.insert_temp(end_id, at_end));
    let goes = |nudge| shelf_page_target(&starts, step, at, nudge);
    let arrows = (goes(-1) < at - 0.5, goes(1) > at + 0.5);
    // 縁の先に続きがあることのヒントで、タッチに矢印
    // ボタンを表示するものがない側用です。マスク方式: 背景色を上に塗るのでは
    // なく、内容自体の alpha を端で減衰させる。判定は矢印の有無ではなく
    // 実際のスクロール位置で行い、端まで来ている側には付けない。
    let rect = out.inner_rect;
    let fade_w = 22.0_f32.min(rect.width() / 4.0);
    if fade_w > 0.0 && super::shell::ios_ui() {
        let shown_offset = out.state.clamped_offset().x;
        fade_h_edges(ui.ctx(), layer, first_shape, rect, fade_w, shown_offset > 0.5, shown_offset < max_scroll - 0.5);
    }
    let was = ui.ctx().data_mut(|d| std::mem::replace(d.get_temp_mut_or_default(shelf_arrows_id(id)), arrows));
    if was != arrows || out.inner_rect.width() != viewport {
        ui.ctx().request_repaint();
    }
    (out.inner, reached_end)
}

/// 棚へのドラッグがこの frame でそれに要求するものです: ポイント単位で移動させるか、滑走させるかです。
pub(super) enum ShelfDrag {
    Idle,
    Move(f32),
    Coast(f32),
}

/// 棚へのドラッグです。指は、数ポイント行くと、ページ内のスクローラーで電話やブラウザがするように、
/// 残りの間は開始した方向にだけスクロールします:
/// 棚は横へ、ページは上下へです。マウスの左ボタンは棚を
/// 横へだけドラッグします。クリックには遠すぎるほど行った場合です。離すと、滑走します。
pub(super) fn shelf_drag(ui: &Ui, resp: &Response, state_id: egui::Id) -> ShelfDrag {
    use egui::style::ScrollAnimation;
    /// ドラッグが数えられるまで (そしてその方向が数えられるまで) に指が行く距離で、ポイント単位です。
    const LOCK: f32 = 6.0;
    /// 離す際の速度のうち滑走に使われる量です: ポイントあたりポイント/秒です。
    const COAST: f32 = 0.3;
    let (mut moved, mut axis, mut finger): (Vec2, Option<usize>, bool) = ui.ctx().data(|d| d.get_temp(state_id)).unwrap_or((Vec2::ZERO, None, false));
    if resp.drag_started() {
        // 一度だけ伝えられます: 指が離れる frame には残りのタッチがありません。
        (moved, axis, finger) = (Vec2::ZERO, None, ui.input(|i| i.any_touches()));
    }
    let mut out = ShelfDrag::Idle;
    if resp.dragged_by(egui::PointerButton::Primary) {
        // press の時点からです: ポインタ自体のデルタは、その直前に行われた移動を数えてしまいます。
        let delta = if resp.drag_started() { resp.total_drag_delta().unwrap_or_default() } else { resp.drag_delta() };
        moved += delta;
        let step = match axis {
            Some(_) => delta,
            // 今ロックされ、まだクリックとして数えられるものを過ぎています: その前に行ったものも数えられます。
            None if moved.length() > LOCK => {
                axis = Some(usize::from(finger && moved.y.abs() >= moved.x.abs()));
                moved
            }
            None => Vec2::ZERO,
        };
        match axis {
            Some(0) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                out = ShelfDrag::Move(step.x);
            }
            Some(_) => ui.scroll_with_delta_animation(vec2(0.0, step.y), ScrollAnimation::none()),
            None => {}
        }
    }
    if resp.drag_stopped() {
        // ドラッグが取り消された場合ではありません (Escape)。
        if resp.drag_stopped_by(egui::PointerButton::Primary)
            && let Some(a) = axis
        {
            let speed = (ui.input(|i| i.pointer.velocity())[a] * COAST).clamp(-2000.0, 2000.0);
            if a == 0 {
                // 最後の移動とともに、それが離すことと一緒に入ってきた場合です。
                out = ShelfDrag::Coast(speed + ui.input(|i| i.pointer.delta().x));
            } else if speed.abs() > 1.0 {
                ui.scroll_with_delta_animation(vec2(0.0, speed), ScrollAnimation::duration(theme::secs(0.6) as f32));
            }
        }
        (moved, axis) = (Vec2::ZERO, None);
    }
    ui.ctx().data_mut(|d| d.insert_temp(state_id, (moved, axis, finger)));
    out
}

/// まだ読み込み中のものすべて用に、`r` を横切って掃引するスケルトンの光の帯です。
pub fn shimmer_band(ui: &Ui, r: Rect, radius: f32, time: f64) {
    let phase = ((time * 0.8) % 1.6) as f32 - 0.3;
    let x = r.left() + (r.width() + 400.0) * phase - 200.0;
    let band = Rect::from_min_max(pos2((x - 120.0).max(r.left()), r.top()), pos2((x + 120.0).min(r.right()), r.bottom()));
    if band.width() > 0.0 {
        ui.painter().rect_filled(band, radius, theme::glass_panel(0.04));
    }
}

/// リモート画像を `rect` に描きます: ダウンロード中はスケルトンのきらめき (egui の
/// スピナーではありません)、その後素早いフェードインです。すでに読み込まれたものはそのまま表示されます。
pub fn paint_remote(ui: &Ui, url: &str, rect: Rect, radius: f32, uv: Rect, tint: Color32) {
    let fade = 0.22 / f64::from(theme::anim_speed());
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let id = egui::Id::unique(("img-fade", url));
    match egui::Image::new(url).load_for_size(ctx, rect.size()) {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            // 読み込みが見られたものだけをフェードさせます; Some(None) = 待機中、Some(Some(t)) = t からフェード中です。
            let a = match ctx.data(|d| d.get_temp::<Option<f64>>(id)) {
                Some(Some(t0)) if now - t0 < fade => ((now - t0) / fade) as f32,
                Some(None) => {
                    ctx.data_mut(|d| d.insert_temp(id, Some(now)));
                    0.0
                }
                _ => 1.0,
            };
            if a < 1.0 {
                ctx.request_repaint();
            }
            let tint = tint.gamma_multiply(theme::ease_out(a));
            if crate::preset::active().app.squircle && radius >= 6.0 {
                paint_squircle_image(ui.painter(), texture.id, rect, radius, uv, tint);
            } else {
                egui::Image::from_texture(texture).uv(uv).corner_radius(CornerRadius::same(radius as u8)).tint(tint).paint_at(ui, rect);
            }
        }
        Ok(egui::load::TexturePoll::Pending { .. }) => {
            ctx.data_mut(|d| d.insert_temp::<Option<f64>>(id, None));
            shimmer_band(ui, rect, radius, now);
            ctx.request_repaint_after(std::time::Duration::from_millis(66));
        }
        // 失敗した画像はそのプレーンなプレースホルダーを保持します。
        Err(_) => {}
    }
}

/// squircle 内の絵です: 柔らかい縁を持つファンです。
pub fn paint_squircle_image(painter: &egui::Painter, tex: egui::TextureId, rect: Rect, radius: f32, uv: Rect, tint: Color32) {
    if !rect.is_positive() {
        return;
    }
    let pts = squircle(rect, radius);
    let uv_at = |p: Pos2| pos2(egui::remap(p.x, rect.x_range(), uv.x_range()), egui::remap(p.y, rect.y_range(), uv.y_range()));
    let mut mesh = egui::Mesh::with_texture(tex);
    let c = rect.center();
    mesh.vertices.push(egui::epaint::Vertex { pos: c, uv: uv_at(c), color: tint });
    let n = pts.len() as u32;
    let feather = 0.7 / painter.ctx().pixels_per_point();
    for p in &pts {
        mesh.vertices.push(egui::epaint::Vertex { pos: *p, uv: uv_at(*p), color: tint });
    }
    for p in &pts {
        let out = *p + (*p - c).normalized() * feather;
        mesh.vertices.push(egui::epaint::Vertex { pos: out, uv: uv_at(*p), color: Color32::TRANSPARENT });
    }
    for i in 0..n {
        let j = (i + 1) % n;
        mesh.add_triangle(0, 1 + i, 1 + j);
        mesh.add_triangle(1 + i, 1 + n + i, 1 + j);
        mesh.add_triangle(1 + j, 1 + n + i, 1 + n + j);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// まだ途中の曲の行で、入ってくるリストの末尾にあります。
pub fn skeleton_rows(ui: &mut Ui, time: f64, rows: usize) {
    for _ in 0..rows {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), crate::preset::active().app.row_look.height), Sense::hover());
        if !ui.is_rect_visible(r) {
            continue;
        }
        let cy = r.center().y;
        for (b, radius) in [
            (Rect::from_min_size(pos2(r.left() + 10.0, cy - 20.0), Vec2::splat(40.0)), theme::thumb_radius()),
            (Rect::from_min_size(pos2(r.left() + 64.0, cy - 13.0), vec2((r.width() * 0.3).min(260.0), 11.0)), 4.0),
            (Rect::from_min_size(pos2(r.left() + 64.0, cy + 4.0), vec2((r.width() * 0.18).min(160.0), 9.0)), 4.0),
        ] {
            ui.painter().rect_filled(b, radius, theme::glass_panel(0.06));
            shimmer_band(ui, b, radius, time);
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(66));
    }
}

/// ページが読み込まれる間のきらめくプレースホルダーブロックです。
pub fn skeleton(ui: &mut Ui, time: f64, rows: usize, card: f32) {
    let shimmer = |ui: &Ui, r: Rect, radius: f32| {
        ui.painter().rect_filled(r, radius, theme::glass_panel(0.06));
        shimmer_band(ui, r, radius, time);
    };
    let top = ui.cursor().top();
    for _ in 0..rows {
        ui.add_space(26.0);
        let (t, _) = ui.allocate_exact_size(vec2(220.0, 26.0), Sense::hover());
        shimmer(ui, t, 6.0);
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            for _ in 0..8 {
                let (r, _) = ui.allocate_exact_size(vec2(card, card + 50.0), Sense::hover());
                shimmer(ui, Rect::from_min_size(r.min, Vec2::splat(card)), 8.0);
                shimmer(ui, Rect::from_min_size(r.min + vec2(0.0, card + 12.0), vec2(card * 0.8, 12.0)), 4.0);
                shimmer(ui, Rect::from_min_size(r.min + vec2(0.0, card + 32.0), vec2(card * 0.5, 10.0)), 4.0);
            }
        });
    }
    // きらめきは画面上にある間だけ frame が必要で、15 fps で十分です。
    if ui.is_rect_visible(Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.cursor().top())) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(66));
    }
}

#[cfg(test)]
mod shelf_scroll_tests {
    use super::{shelf_page_starts, shelf_page_target};

    #[test]
    fn a_squircle_has_only_real_points(){
        let pts = crate::ui::widgets::squircle(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(100.0)), 20.0);
        assert!(pts.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
    }

    #[test]
    fn arrows_visit_aligned_pages_in_both_directions() {
        let pages = shelf_page_starts(14, 5);
        assert_eq!(pages, [0, 5, 9]);
        let mut target = 0.0;
        for direction in [1, 1, -1] {
            target = shelf_page_target(&pages, 198.0, target, direction);
        }
        assert_eq!(target, 5.0 * 198.0);
        assert_eq!(shelf_page_target(&pages, 198.0, 0.0, -1), 0.0);
    }

    #[test]
    fn short_final_page_is_filled_without_overscrolling() {
        assert_eq!(shelf_page_starts(4, 3), [0, 1]);
        assert_eq!(shelf_page_starts(3, 3), [0]);
        assert_eq!(shelf_page_starts(1, 3), [0]);
        // 古い最後のページは、より多くの選択が到着した後、新しいページの開始の間にあります。
        assert_eq!(shelf_page_target(&shelf_page_starts(11, 3), 436.0, 2.0 * 436.0, 1), 3.0 * 436.0);
    }
}

#[cfg(test)]
mod shelf_touch_tests {
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, TouchDeviceId, TouchId, TouchPhase, Vec2, pos2, vec2};

    /// その中にカードの棚が2つある、上下にスクロールするページで、指
    /// またはマウスの下にあります。
    struct Page {
        ctx: egui::Context,
        time: f64,
        /// 棚の上の余地です: それを変更するとページ上でそれらが移動します。
        above: f32,
        /// 上部の棚に対する矢印の後押しで、次 frame 用です。
        nudge: i32,
        /// 上部の棚がいくつのカードを持つか、その末尾にさらに持ち込めるか、そして
        /// その矢印が最後に描かれたとおりどこへ行けるかです。
        count: usize,
        more: bool,
        arrows: (bool, bool),
        /// そのカードの幅です。
        card: f32,
        /// 上部の棚のキーです: それが載っているページで、`pages` が与える形式です。
        key: String,
        /// 各棚の最初のカードで、最後に描かれたとおりと、それが始まった場所です。
        cards: [Rect; 2],
        start: [Pos2; 2],
        clicks: usize,
    }

    /// 各棚がどれだけスクロールしたかと、ページです。
    #[derive(Debug, Clone, Copy)]
    struct Seen {
        shelf: [f32; 2],
        page: f32,
    }

    #[derive(Clone, Copy)]
    enum How {
        Finger,
        Mouse(PointerButton),
    }

    const LEFT: How = How::Mouse(PointerButton::Primary);

    impl Page {
        fn new(touch_screen: bool) -> Self {
            let mut p = Self { ctx: egui::Context::default(), time: 0.0, above: 100.0, nudge: 0, count: 20, more: false, arrows: (false, false), card: 150.0, key: "shelf-a".into(), cards: [Rect::NOTHING; 2], start: [Pos2::ZERO; 2], clicks: 0 };
            if touch_screen {
                // まず他の場所へのタッチで、ページがタッチスクリーンがあることを知ります。
                p.frame(vec![touch(TouchPhase::Start, pos2(790.0, 590.0)), touch(TouchPhase::End, pos2(790.0, 590.0))]);
            }
            p.idle(3);
            p.start = p.cards.map(|c| c.min);
            p
        }

        fn frame(&mut self, events: Vec<Event>) {
            let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(self.time), predicted_dt: 1.0 / 60.0, events, ..Default::default() };
            self.time += 1.0 / 60.0;
            let ctx = self.ctx.clone();
            let key = self.key.clone();
            let (above, nudge, count, more, width) = (self.above, std::mem::take(&mut self.nudge), self.count, self.more, self.card);
            let mut arrows = (false, false);
            let mut cards = [Rect::NOTHING; 2];
            let mut clicks = 0;
            let mut out = ctx.run_ui(raw, |ui| {
                egui::ScrollArea::vertical().id_salt("page").auto_shrink(false).show(ui, |ui| {
                    ui.add_space(above);
                    for (s, card) in cards.iter_mut().enumerate() {
                        let (id, nudge, count, width) = if s == 0 { (key.as_str(), nudge, count, width) } else { ("shelf-b", 0, 20, 150.0) };
                        if s == 0 {
                            arrows = super::shelf_arrows(ui, id, more);
                        }
                        super::h_scroll(ui, id, nudge, count, width, 10.0, false, |ui| {
                            for i in 0..count {
                                let (r, resp) = ui.allocate_exact_size(vec2(width, 150.0), egui::Sense::click());
                                if i == 0 {
                                    *card = r;
                                }
                                clicks += usize::from(resp.clicked());
                            }
                        });
                        ui.add_space(50.0);
                    }
                    ui.add_space(2000.0);
                });
            });
            out.textures_delta.clear();
            self.cards = cards;
            self.arrows = arrows;
            self.clicks += clicks;
        }

        fn idle(&mut self, frames: usize) {
            for _ in 0..frames {
                self.frame(vec![]);
            }
        }

        fn seen(&self) -> Seen {
            let moved = |s: usize| self.start[s] - self.cards[s].min;
            Seen { shelf: [moved(0).x, moved(1).x], page: moved(0).y }
        }

        /// 棚 `s` 上で、ウィンドウの左から `x` ポイントです。
        fn on(&self, s: usize, x: f32) -> Pos2 {
            pos2(x, self.cards[s].center().y)
        }

        /// `from` から `by` だけ `steps` でドラッグし、最後に離したものです: 離す直前に
        /// 移動していたものを返します。
        fn drag(&mut self, how: How, from: Pos2, by: Vec2, steps: usize) -> Seen {
            let button = match how {
                How::Finger => PointerButton::Primary,
                How::Mouse(b) => b,
            };
            let press = |pos, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
            let finger = |phase, pos| match how {
                How::Finger => vec![touch(phase, pos)],
                How::Mouse(_) => vec![],
            };
            self.frame([finger(TouchPhase::Start, from), vec![Event::PointerMoved(from), press(from, true)]].concat());
            let mut at = from;
            for _ in 0..steps {
                at += by / steps as f32;
                self.frame([finger(TouchPhase::Move, at), vec![Event::PointerMoved(at)]].concat());
            }
            let seen = self.seen();
            self.frame([vec![press(at, false)], finger(TouchPhase::End, at)].concat());
            seen
        }
    }

    fn touch(phase: TouchPhase, pos: Pos2) -> Event {
        Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos, force: None }
    }

    #[test]
    fn swiping_up_on_the_cards_scrolls_the_page() {
        let mut p = Page::new(true);
        let seen = p.drag(How::Finger, p.on(0, 300.0), vec2(4.0, -150.0), 10);
        assert!(seen.page > 100.0, "the page didn't scroll: {seen:?}");
        assert_eq!(seen.shelf, [0.0, 0.0], "a shelf moved: {seen:?}");
    }

    #[test]
    fn swiping_sideways_on_the_cards_scrolls_the_shelf() {
        let mut p = Page::new(true);
        let seen = p.drag(How::Finger, p.on(0, 400.0), vec2(-150.0, 4.0), 10);
        assert!(seen.shelf[0] > 100.0, "the shelf didn't scroll: {seen:?}");
        assert_eq!(seen.page, 0.0, "the page moved: {seen:?}");
    }

    #[test]
    fn a_finger_lifted_after_swiping_up_leaves_the_shelf_and_the_page_coasts_on() {
        let mut p = Page::new(true);
        let held = p.drag(How::Finger, p.on(0, 400.0), vec2(-40.0, -200.0), 10);
        p.idle(60);
        let after = p.seen();
        assert_eq!(after.shelf, [0.0, 0.0], "a shelf moved: {after:?}");
        assert!(after.page > held.page + 50.0, "the page didn't coast on: {held:?} then {after:?}");
    }

    #[test]
    fn a_finger_on_the_lower_shelf_after_the_shelves_moved_scrolls_only_it() {
        let mut p = Page::new(true);
        // 棚はページを上に移動し、指は下の棚の現在の場所に着地します。
        p.above = 0.0;
        p.idle(1);
        let seen = p.drag(How::Finger, p.on(1, 400.0), vec2(-150.0, 0.0), 10);
        assert_eq!(seen.shelf[0], 0.0, "the upper shelf moved: {seen:?}");
        assert!(seen.shelf[1] > 100.0, "the lower shelf didn't scroll: {seen:?}");
    }

    #[test]
    fn the_mouse_drags_the_shelf_sideways_even_when_it_starts_down() {
        let mut p = Page::new(false);
        let seen = p.drag(LEFT, p.on(1, 400.0), vec2(-150.0, 20.0), 10);
        assert!(seen.shelf[1] > 100.0, "the shelf didn't scroll: {seen:?}");
        assert_eq!((seen.shelf[0], seen.page), (0.0, 0.0), "something else moved: {seen:?}");
    }

    #[test]
    fn a_wobbly_click_is_a_click_and_leaves_the_shelf() {
        let mut p = Page::new(false);
        p.drag(LEFT, p.on(0, 80.0), vec2(-4.0, 1.0), 2);
        p.idle(30);
        assert_eq!(p.clicks, 1);
        assert_eq!(p.seen().shelf, [0.0, 0.0]);
    }

    #[test]
    fn other_mouse_buttons_dont_drag_the_shelf() {
        let mut p = Page::new(false);
        for b in [PointerButton::Secondary, PointerButton::Middle] {
            p.drag(How::Mouse(b), p.on(0, 400.0), vec2(-200.0, 0.0), 10);
        }
        p.idle(30);
        assert_eq!(p.seen().shelf, [0.0, 0.0]);
    }

    #[test]
    fn swiping_back_while_it_coasts_turns_it_around() {
        let mut p = Page::new(true);
        let forward = p.drag(How::Finger, p.on(0, 400.0), vec2(-250.0, 0.0), 10);
        assert!(forward.shelf[0] > 100.0, "the shelf didn't scroll: {forward:?}");
        let gone = p.seen().shelf[0];
        let back = p.drag(How::Finger, p.on(0, 100.0), vec2(250.0, 0.0), 10);
        assert!(back.shelf[0] < gone - 100.0, "the shelf didn't come back: from {gone} to {back:?}");
    }

    #[test]
    fn a_click_that_moves_as_far_as_a_click_may_leaves_the_shelf() {
        let mut p = Page::new(false);
        let at = p.on(0, 300.0);
        // press の直前に移動したものもです: それはその一部ではありません。
        p.frame(vec![Event::PointerMoved(at - vec2(50.0, 0.0))]);
        p.drag(LEFT, at, vec2(-6.0, 0.0), 1);
        p.idle(30);
        assert_eq!(p.clicks, 1);
        assert_eq!(p.seen().shelf, [0.0, 0.0]);
    }

    #[test]
    fn a_touchpad_swipe_back_during_a_coast_takes_over() {
        let flick = |swipe_back: bool| {
            let mut p = Page::new(false);
            p.drag(LEFT, p.on(0, 600.0), vec2(-200.0, 0.0), 4);
            if swipe_back {
                for _ in 0..5 {
                    p.frame(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(26.0, 0.0), phase: TouchPhase::Move, modifiers: Modifiers::NONE, source: egui::MouseWheelSource::Unknown }]);
                }
            }
            p.idle(90);
            p.seen().shelf[0]
        };
        let (alone, back) = (flick(false), flick(true));
        assert!(alone - back > 100.0, "the swipe back went {}", alone - back);
    }

    #[test]
    fn an_arrow_during_a_coast_goes_to_the_next_page() {
        let mut p = Page::new(false);
        p.drag(LEFT, p.on(0, 600.0), vec2(-200.0, 0.0), 4);
        p.idle(2);
        let from = p.seen().shelf[0];
        p.nudge = 1;
        p.idle(90);
        let to = p.seen().shelf[0];
        // カードは160間隔で4つか5つが収まるため、次のページは `from` を過ぎ、800以内にあります。
        assert!(to > from && to - from <= 800.0 && to % 160.0 == 0.0, "from {from} to {to}");
    }

    #[test]
    fn arrows_go_only_where_the_shelf_has_more_to_show() {
        let mut p = Page::new(false);
        assert_eq!(p.arrows, (false, true), "at the start");
        p.nudge = 1;
        p.idle(90);
        assert_eq!(p.arrows, (true, true), "in the middle");
        for _ in 0..5 {
            p.nudge = 1;
            p.idle(90);
        }
        assert_eq!(p.arrows, (true, false), "at the end");
        // そこにはさらに持ち込めます。
        p.more = true;
        p.idle(1);
        assert_eq!(p.arrows, (true, true), "at the end, with more to come");
        // 収まる数より少ないカードで、左にスクロールされたままでも、さらに来るものがあってもです。
        p.count = 3;
        p.idle(3);
        assert_eq!(p.arrows, (false, false), "all on show");
    }

    #[test]
    fn arrows_know_the_end_as_soon_as_a_click_sends_the_shelf_there() {
        let mut p = Page::new(false);
        p.count = 6;
        p.idle(3);
        assert_eq!(p.arrows, (false, true));
        p.nudge = 1;
        p.idle(2);
        assert_eq!(p.arrows, (true, false), "gliding to the end");
        p.idle(90);
        assert_eq!(p.arrows, (true, false), "there");
    }

    #[test]
    fn a_card_wider_than_the_page_dragged_aside_can_be_sent_back() {
        let mut p = Page::new(false);
        (p.count, p.card) = (1, 1000.0);
        p.idle(3);
        assert_eq!(p.arrows, (false, false));
        p.drag(LEFT, p.on(0, 600.0), vec2(-150.0, 0.0), 4);
        p.idle(90);
        assert_eq!(p.arrows, (true, false), "dragged aside");
        p.nudge = -1;
        p.idle(90);
        assert_eq!(p.arrows, (false, false), "sent back");
    }

    #[test]
    fn a_shelf_on_another_page_starts_at_its_beginning() {
        let mut p = Page::new(false);
        p.nudge = 1;
        p.idle(90);
        // 滑走している間に離し、その後次のアーティストを開きます。
        p.drag(LEFT, p.on(0, 600.0), vec2(-300.0, 0.0), 3);
        let scrolled = p.seen().shelf[0];
        assert!(scrolled > 0.0);
        p.key = "shelf-a-next".into();
        p.idle(90);
        assert_eq!((p.seen().shelf[0], p.arrows), (0.0, (false, true)), "the next page's shelf");
        // それは自らスクロールします。矢印とドラッグでです。
        p.nudge = 1;
        p.idle(90);
        assert_eq!(p.arrows, (true, true));
        p.drag(LEFT, p.on(0, 600.0), vec2(-200.0, 0.0), 4);
        p.idle(90);
        assert!(p.seen().shelf[0] > 0.0);
    }

    #[test]
    fn arrows_follow_a_drag() {
        let mut p = Page::new(false);
        p.drag(LEFT, p.on(0, 600.0), vec2(-200.0, 0.0), 4);
        p.idle(90);
        assert_eq!(p.arrows, (true, true));
        for _ in 0..3 {
            p.drag(LEFT, p.on(0, 100.0), vec2(600.0, 0.0), 4);
            p.idle(90);
        }
        assert_eq!(p.arrows, (false, true));
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::wrap_rows;

    /// 文字はポイントです: 単語の幅はその文字数です。
    fn width(s: &str) -> f32 {
        s.chars().count() as f32
    }

    #[test]
    fn rows_break_between_whole_words() {
        // لأغنية には2文字の合字があります: 行のテキストはまだ完全な単語です。
        let text = "يُطبَّق بدءاً من الأغنية التالية";
        let rows = wrap_rows(text, 14.0, 9, width);
        assert_eq!(rows, ["يُطبَّق بدءاً", "من الأغنية", "التالية"]);
        assert!(rows.iter().all(|r| width(r) <= 14.0));
        assert_eq!(rows.join(" "), text);
    }

    #[test]
    fn too_many_rows_end_in_an_ellipsis() {
        assert_eq!(wrap_rows("one two three four five", 9.0, 2, width), ["one two", "three…"]);
        assert_eq!(wrap_rows("a\nb\nc", 9.0, 2, width), ["a", "b…"]);
        assert_eq!(wrap_rows("a\nb", 9.0, 2, width), ["a", "b"]);
    }

    #[test]
    fn a_long_word_has_a_row_to_itself() {
        assert_eq!(wrap_rows("hi extraordinarily so", 5.0, 9, width), ["hi", "extraordinarily", "so"]);
    }
}

#[cfg(test)]
mod time_tests {
    #[test]
    fn running_times_keep_their_width() {
        let ctx = egui::Context::default();
        // Inter、アプリ自体のフォントで、その数字は特に求めない限りプロポーショナルです。
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("inter".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-Regular.ttf"))));
        fonts.families.insert(egui::FontFamily::Proportional, vec!["inter".into()]);
        ctx.set_fonts(fonts);
        // 何もこれらの frame を描きません: それらのテクスチャアップロードは意図的に手放されます。
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = egui::FontId::proportional(13.0);
            let width = |s: &str| super::time_galley(ui, s, font.clone(), egui::Color32::WHITE).rows[0].row.size.x;
            // Inter の 1 はその 0 より狭いため、これらはプレーンテキストとしては異なります。
            let plain = |s: &str| ui.painter().layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::WHITE).size().x;
            assert!((plain("1:11") - plain("0:00")).abs() > 0.5);
            for s in ["1:11", "0:00", "2:47", "9:58", "4:44 / 3:21"] {
                let base = if s.len() > 4 { width("0:00 / 0:00") } else { width("0:00") };
                assert!((width(s) - base).abs() < 0.01, "{s}: {} vs {base}", width(s));
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn elided_detects_single_and_multiline_truncation() {
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = egui::FontId::proportional(13.0);
            let long = "A long setting description that cannot fit in a narrow column without being cut off";
            let cut = super::galley(ui, long, font.clone(), egui::Color32::WHITE, 80.0);
            assert!(super::is_elided(&cut, long));
            let fit = super::galley(ui, "Short", font.clone(), egui::Color32::WHITE, 200.0);
            assert!(!super::is_elided(&fit, "Short"));
            let literal = super::galley(ui, "Wait…", font.clone(), egui::Color32::WHITE, 200.0);
            assert!(!super::is_elided(&literal, "Wait…"));
            let wrap_cut = super::galley_wrapped(ui, long, font.clone(), egui::Color32::WHITE, 80.0, 2);
            assert!(super::is_elided(&wrap_cut, long));
            let wrap_fit = super::galley_wrapped(ui, "Short text", font, egui::Color32::WHITE, 200.0, 2);
            assert!(!super::is_elided(&wrap_fit, "Short text"));
        });
        out.textures_delta.clear();
    }

    /// アラビア語の Up next も、ウィンドウボタンの横の余地には長すぎて、その開始を保持します。
    #[test]
    fn right_to_left_text_is_cut_at_its_end() {
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = egui::FontId::proportional(20.0);
            let text = "التالي في الانتظار";
            let full = ui.fonts_mut(|f| f.layout_job(crate::bidi::job(text, font.clone(), egui::Color32::WHITE)).size().x);
            let cut = super::rtl_fit(ui, text, &font, full / 2.0);
            assert!(cut.starts_with("التالي") && cut.ends_with('…'), "{cut}");
        });
        out.textures_delta.clear();
    }
}

#[cfg(test)]
mod edge_fade_tests {
    use super::HEdgeFade;
    use egui::epaint::{RectShape, Vertex};
    use egui::{Color32, CornerRadius, Mesh, Rect, Shape, TextureId, pos2};

    /// 幅 390 の棚 (端フェード 22px、両側に続きあり) のフェード。
    fn fade() -> HEdgeFade {
        HEdgeFade { rect: Rect::from_min_max(pos2(100.0, 0.0), pos2(490.0, 300.0)), zone: 22.0, left: true, right: true }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 0.02
    }

    /// 頂点色が「元の色 × k(x)」(各 channel ±1) になっているか。
    fn color_is(v: &Vertex, base: Color32, k: f32) -> bool {
        let want = base.gamma_multiply(k);
        let (a, b) = (v.color, want);
        (0..4).all(|i| (a[i] as i32 - b[i] as i32).abs() <= 1)
    }

    #[test]
    fn a_textured_rect_keeps_its_texture_and_uvs_in_the_fade_zone() {
        // `Image::paint_at` が出す形: テクスチャ付きの RectShape で、fill は
        // テクスチャへ乗算される tint (ジャケットでは白)。
        let img = Rect::from_min_max(pos2(80.0, 10.0), pos2(420.0, 350.0));
        let uv = Rect::from_min_max(pos2(0.1, 0.2), pos2(0.9, 0.8));
        let tex = TextureId::User(9);
        let mut shape = Shape::Rect(RectShape::filled(img, CornerRadius::same(12), Color32::WHITE).with_texture(tex, uv));
        let edge = fade();
        edge.shape(&mut shape);
        let Shape::Mesh(m) = &shape else { panic!("テクスチャ付き矩形は mesh 化されるはず: {shape:?}") };
        assert_eq!(m.texture_id, tex, "フェード変換でテクスチャが失われた");
        assert!(!m.vertices.is_empty() && !m.indices.is_empty());
        for v in &m.vertices {
            // uv は矩形内の位置から affine に決まるはず (全面 WHITE_UV ではない)。
            let eu = egui::remap(v.pos.x, img.x_range(), uv.x_range());
            let ev = egui::remap(v.pos.y, img.y_range(), uv.y_range());
            assert!(close(v.uv.x, eu) && close(v.uv.y, ev), "頂点 {:?} の uv {:?} が位置から決まる値 ({eu}, {ev}) と違う", v.pos, v.uv);
            assert!(color_is(v, Color32::WHITE, edge.k(v.pos.x)), "頂点 {:?} の色 {:?} が k による減衰になっていない", v.pos, v.color);
        }
    }

    #[test]
    fn a_plain_rect_still_fades_as_a_solid_fill() {
        let r = Rect::from_min_max(pos2(80.0, 10.0), pos2(200.0, 100.0));
        let fill = Color32::from_rgb(200, 40, 40);
        let mut shape = Shape::Rect(RectShape::filled(r, CornerRadius::same(8), fill));
        let edge = fade();
        edge.shape(&mut shape);
        let Shape::Mesh(m) = &shape else { panic!("矩形は mesh 化されるはず: {shape:?}") };
        assert_eq!(m.texture_id, TextureId::default());
        for v in &m.vertices {
            assert!(color_is(v, fill, edge.k(v.pos.x)), "頂点 {:?} の色 {:?} が想定と違う", v.pos, v.color);
        }
    }

    #[test]
    fn an_image_mesh_is_only_dimmed_never_repainted() {
        // paint_squircle_image 等が出す、テクスチャ付き quad mesh。
        let (x0, x1, y0, y1) = (80.0_f32, 420.0_f32, 10.0_f32, 350.0_f32);
        let mut mesh = Mesh::with_texture(TextureId::User(7));
        mesh.vertices = vec![
            Vertex { pos: pos2(x0, y0), uv: pos2(0.0, 0.0), color: Color32::WHITE },
            Vertex { pos: pos2(x1, y0), uv: pos2(1.0, 0.0), color: Color32::WHITE },
            Vertex { pos: pos2(x0, y1), uv: pos2(0.0, 1.0), color: Color32::WHITE },
            Vertex { pos: pos2(x1, y1), uv: pos2(1.0, 1.0), color: Color32::WHITE },
        ];
        mesh.indices = vec![0, 1, 2, 2, 1, 3];
        let mut shape = Shape::Mesh(std::sync::Arc::new(mesh));
        let edge = fade();
        edge.shape(&mut shape);
        let Shape::Mesh(m) = &shape else { panic!() };
        assert_eq!(m.texture_id, TextureId::User(7));
        // 出力三角形の総面積 = quad ∩ [rect.left, rect.right] の面積。
        let mut area = 0.0_f32;
        for t in m.indices.as_chunks::<3>().0 {
            let (a, b, c) = (m.vertices[t[0] as usize].pos, m.vertices[t[1] as usize].pos, m.vertices[t[2] as usize].pos);
            area += ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() / 2.0;
        }
        let want = (x1 - edge.rect.left()) * (y1 - y0);
        assert!((area - want).abs() / want < 0.01, "面積 {area} が quad の可視部分 {want} と違う");
        for v in &m.vertices {
            let eu = (v.pos.x - x0) / (x1 - x0);
            let ev = (v.pos.y - y0) / (y1 - y0);
            assert!(close(v.uv.x, eu) && close(v.uv.y, ev), "頂点 {:?} の uv {:?} がずれた", v.pos, v.uv);
            assert!(color_is(v, Color32::WHITE, edge.k(v.pos.x)), "頂点 {:?} の色 {:?} が k による減衰になっていない", v.pos, v.color);
        }
    }
}
