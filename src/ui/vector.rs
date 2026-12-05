//! テーマ独自のアイコン: SVG パスデータで、塗りつぶしまたは線で描かれ、サイズごとに一度だけテクスチャに描かれます。

use egui::{Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2};

/// パス自体の単位で、閉じたポリゴンとしてのパスです。
#[cfg(test)]
fn flatten(d: &str) -> Vec<Vec<[f32; 2]>> {
    flatten_paths(d, false)
}

/// `close_ends`: 最初の点で端を閉じるパスで、線が一周できるようにします。
fn flatten_paths(d: &str, close_ends: bool) -> Vec<Vec<[f32; 2]>> {
    let mut tokens = Tokens { s: d.as_bytes(), i: 0 };
    let mut polys: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut cur: Vec<[f32; 2]> = Vec::new();
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let (mut start_x, mut start_y) = (0.0f32, 0.0f32);
    // S と T 用の、最後の制御点です。
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let mut cmd = b'M';
    let mut last = b' ';
    while let Some(next) = tokens.command_or_number() {
        if let Some(c) = next {
            cmd = c;
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            b'Z' => {
                // Z は数値を取りません: その後の数値はどこにも属さず、ここで永遠に読み続けられてしまいます。
                if next.is_none() {
                    break;
                }
                if !cur.is_empty() {
                    if close_ends {
                        cur.push([start_x, start_y]);
                    }
                    polys.push(std::mem::take(&mut cur));
                }
                x = start_x;
                y = start_y;
            }
            b'M' => {
                let (Some(a), Some(b)) = (tokens.number(), tokens.number()) else { break };
                if !cur.is_empty() {
                    polys.push(std::mem::take(&mut cur));
                }
                x = a + ox;
                y = b + oy;
                start_x = x;
                start_y = y;
                cur.push([x, y]);
                // 移動の後の追加のペアは直線です。
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let (Some(a), Some(b)) = (tokens.number(), tokens.number()) else { break };
                x = a + ox;
                y = b + oy;
                cur.push([x, y]);
            }
            b'H' => {
                let Some(a) = tokens.number() else { break };
                x = a + ox;
                cur.push([x, y]);
            }
            b'V' => {
                let Some(a) = tokens.number() else { break };
                y = a + oy;
                cur.push([x, y]);
            }
            b'C' | b'S' => {
                let smooth = cmd.eq_ignore_ascii_case(&b'S');
                let (x1, y1) = if smooth {
                    if matches!(last.to_ascii_uppercase(), b'C' | b'S') { (2.0 * x - cx, 2.0 * y - cy) } else { (x, y) }
                } else {
                    let (Some(a), Some(b)) = (tokens.number(), tokens.number()) else { break };
                    (a + ox, b + oy)
                };
                let (Some(a), Some(b), Some(e), Some(f)) = (tokens.number(), tokens.number(), tokens.number(), tokens.number()) else { break };
                let (x2, y2, ex, ey) = (a + ox, b + oy, e + ox, f + oy);
                for k in 1..=12 {
                    let t = k as f32 / 12.0;
                    let u = 1.0 - t;
                    cur.push([u * u * u * x + 3.0 * u * u * t * x1 + 3.0 * u * t * t * x2 + t * t * t * ex, u * u * u * y + 3.0 * u * u * t * y1 + 3.0 * u * t * t * y2 + t * t * t * ey]);
                }
                cx = x2;
                cy = y2;
                x = ex;
                y = ey;
            }
            b'Q' | b'T' => {
                let smooth = cmd.eq_ignore_ascii_case(&b'T');
                let (x1, y1) = if smooth {
                    if matches!(last.to_ascii_uppercase(), b'Q' | b'T') { (2.0 * x - cx, 2.0 * y - cy) } else { (x, y) }
                } else {
                    let (Some(a), Some(b)) = (tokens.number(), tokens.number()) else { break };
                    (a + ox, b + oy)
                };
                let (Some(e), Some(f)) = (tokens.number(), tokens.number()) else { break };
                let (ex, ey) = (e + ox, f + oy);
                for k in 1..=10 {
                    let t = k as f32 / 10.0;
                    let u = 1.0 - t;
                    cur.push([u * u * x + 2.0 * u * t * x1 + t * t * ex, u * u * y + 2.0 * u * t * y1 + t * t * ey]);
                }
                cx = x1;
                cy = y1;
                x = ex;
                y = ey;
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot), Some(large), Some(sweep), Some(e), Some(f)) = (tokens.number(), tokens.number(), tokens.number(), tokens.flag(), tokens.flag(), tokens.number(), tokens.number()) else { break };
                let (ex, ey) = (e + ox, f + oy);
                arc(&mut cur, [x, y], [ex, ey], rx, ry, rot, large, sweep);
                x = ex;
                y = ey;
            }
            _ => break,
        }
        last = cmd;
    }
    if !cur.is_empty() {
        polys.push(cur);
    }
    polys
}

struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
}

impl Tokens<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') {
            self.i += 1;
        }
    }
    /// `Some(Some(c))` はコマンド、`Some(None)` は次が数値 (コマンドの繰り返し)、`None` は終わりです。
    fn command_or_number(&mut self) -> Option<Option<u8>> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(Some(c))
        } else {
            Some(None)
        }
    }
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        Some(c == b'1')
    }
    fn number(&mut self) -> Option<f32> {
        self.skip();
        let begin = self.i;
        let (mut dot, mut digits) = (false, false);
        while let Some(&c) = self.s.get(self.i) {
            let at_start = self.i == begin;
            match c {
                b'+' | b'-' if at_start => {}
                b'+' | b'-' if matches!(self.s[self.i - 1], b'e' | b'E') => {}
                b'0'..=b'9' => digits = true,
                b'.' if !dot => dot = true,
                b'e' | b'E' if digits => {}
                _ => break,
            }
            self.i += 1;
        }
        std::str::from_utf8(&self.s[begin..self.i]).ok()?.parse().ok()
    }
}

/// 楕円弧を線分として表したもので、SVG 仕様の端点から中心への変換です。
#[allow(clippy::too_many_arguments)]
fn arc(out: &mut Vec<[f32; 2]>, from: [f32; 2], to: [f32; 2], rx: f32, ry: f32, rot: f32, large: bool, sweep: bool) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        out.push(to);
        return;
    }
    let (sin, cos) = rot.to_radians().sin_cos();
    let (dx, dy) = ((from[0] - to[0]) / 2.0, (from[1] - to[1]) / 2.0);
    let (x1, y1) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    let k = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry);
    if k > 1.0 {
        rx *= k.sqrt();
        ry *= k.sqrt();
    }
    let num = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let co = (num / den).sqrt() * if large == sweep { -1.0 } else { 1.0 };
    let (cxp, cyp) = (co * rx * y1 / ry, -co * ry * x1 / rx);
    let (cx, cy) = (cos * cxp - sin * cyp + (from[0] + to[0]) / 2.0, sin * cxp + cos * cyp + (from[1] + to[1]) / 2.0);
    let a0 = ((y1 - cyp) / ry).atan2((x1 - cxp) / rx);
    let a1 = ((-y1 - cyp) / ry).atan2((-x1 - cxp) / rx);
    let mut delta = a1 - a0;
    if sweep && delta < 0.0 {
        delta += std::f32::consts::TAU;
    } else if !sweep && delta > 0.0 {
        delta -= std::f32::consts::TAU;
    }
    let steps = ((delta.abs() / 0.2).ceil() as usize).clamp(2, 40);
    for i in 1..=steps {
        let a = a0 + delta * i as f32 / steps as f32;
        let (s, c) = a.sin_cos();
        out.push([cos * rx * c - sin * ry * s + cx, sin * rx * c + cos * ry * s + cy]);
    }
}

/// この幅の直線のアウトラインで、丸い端と接合を持ち、すべて同じ方向に巻いたポリゴンとして表します。
/// そのため、重なる場所では non-zero ルールにより1つの形として保持されます。
fn stroke_outline(lines: &[Vec<[f32; 2]>], width: f32) -> Vec<Vec<[f32; 2]>> {
    const ROUND: usize = 16;
    let r = width / 2.0;
    let mut out = Vec::new();
    for line in lines {
        for (i, a) in line.iter().enumerate() {
            out.push((0..ROUND).map(|k| {
                let (s, c) = (-(k as f32) / ROUND as f32 * std::f32::consts::TAU).sin_cos();
                [a[0] + c * r, a[1] + s * r]
            }).collect());
            let Some(b) = line.get(i + 1) else { continue };
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let len = dx.hypot(dy);
            if len > 0.0 {
                let (nx, ny) = (-dy / len * r, dx / len * r);
                out.push(vec![[a[0] + nx, a[1] + ny], [b[0] + nx, b[1] + ny], [b[0] - nx, b[1] - ny], [a[0] - nx, a[1] - ny]]);
            }
        }
    }
    out
}

/// non-zero ルールによりポリゴンが各ピクセルをどれだけ覆うかで、ピクセルあたり4本の線で判定します。
fn coverage(polys: &[Vec<[f32; 2]>], w: usize, h: usize) -> Vec<f32> {
    const LINES: usize = 4;
    let mut cover = vec![0.0f32; w * h];
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for row in 0..h * LINES {
        let y = (row as f32 + 0.5) / LINES as f32;
        crossings.clear();
        for poly in polys {
            for (i, a) in poly.iter().enumerate() {
                let b = &poly[(i + 1) % poly.len()];
                if (a[1] <= y) != (b[1] <= y) {
                    crossings.push((a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]), if b[1] > a[1] { 1 } else { -1 }));
                }
            }
        }
        crossings.sort_by(|p, q| p.0.total_cmp(&q.0));
        let line = &mut cover[(row / LINES) * w..(row / LINES + 1) * w];
        let mut winding = 0;
        for pair in crossings.windows(2) {
            winding += pair[0].1;
            if winding == 0 {
                continue;
            }
            let (from, to) = (pair[0].0.max(0.0), pair[1].0.min(w as f32));
            if to <= from {
                continue;
            }
            for (x, c) in line.iter_mut().enumerate().take(to.ceil() as usize).skip(from.floor() as usize) {
                let span = (x as f32 + 1.0).min(to) - (x as f32).max(from);
                *c += span.max(0.0) / LINES as f32;
            }
        }
    }
    cover
}

/// 幅と高さが `px` で、パスが内側に収まり中央に配置されます。
fn rasterize(icon: &crate::preset::VectorIcon, px: usize) -> ColorImage {
    let [vw, vh] = icon.view;
    let [ox, oy] = icon.origin;
    let scale = px as f32 / vw.max(vh).max(1.0);
    let (dx, dy) = ((px as f32 - vw * scale) / 2.0 - ox * scale, (px as f32 - vh * scale) / 2.0 - oy * scale);
    let mut polys = flatten_paths(&icon.d, icon.stroke > 0.0);
    for p in polys.iter_mut().flatten() {
        let x = p[0] * scale + dx;
        *p = [if icon.flip { px as f32 - x } else { x }, p[1] * scale + dy];
    }
    if icon.stroke > 0.0 {
        polys = stroke_outline(&polys, icon.stroke * scale);
    }
    let cover = coverage(&polys, px, px);
    let pixels = cover.iter().map(|c| Color32::from_white_alpha((c.clamp(0.0, 1.0) * 255.0) as u8)).collect();
    ColorImage { size: [px, px], source_size: Vec2::splat(px as f32), pixels }
}

/// この名前でテーマ独自のアイコンを描きます。存在する場合のみです。
pub fn paint(ui: &Ui, name: &str, center: Pos2, size: f32, color: Color32) -> bool {
    let Some(icon) = crate::preset::active().app.icons.get(name) else { return false };
    paint_icon(ui, name, icon, center, size, color);
    true
}

/// Lucide の thumbs-down (ISC、本アプリに同梱されるアイコンフォントのライセンスで、その glyph を
/// 曲メニューが表示します): 袖口を横切る線と、手です。
const DISLIKE_CUFF: &str = "M17 14V2";
const DISLIKE_HAND: &str = "M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88Z";

/// thumbs-down で、曲が低評価されると `filled` になり、好かれるとハートが塗りつぶされるのと同様です。
pub fn dislike(ui: &Ui, center: Pos2, size: f32, filled: bool, color: Color32) {
    use std::sync::OnceLock;

    static OUTLINE: OnceLock<crate::preset::VectorIcon> = OnceLock::new();
    static FILL: OnceLock<crate::preset::VectorIcon> = OnceLock::new();
    let icon = |d: String, stroke| crate::preset::VectorIcon { view: [24.0, 24.0], origin: [0.0, 0.0], d, flip: false, stroke };
    if filled {
        let fill = FILL.get_or_init(|| icon(DISLIKE_HAND.to_owned(), 0.0));
        paint_icon(ui, "thumbs-down-fill", fill, center, size, color);
    }
    let outline = OUTLINE.get_or_init(|| icon(format!("{DISLIKE_CUFF}{DISLIKE_HAND}"), 2.0));
    paint_icon(ui, "thumbs-down", outline, center, size, color);
}

/// ハートの曲線で、x = 16 sin³ t、y = 13 cos t − 5 cos 2t − 2 cos 3t − cos 4t を、幅
/// 34 単位で中央が 0 のボックスに入れ、画面用に y を反転したものです。
fn heart_curve() -> &'static [[f32; 2]] {
    static CURVE: std::sync::OnceLock<Vec<[f32; 2]>> = std::sync::OnceLock::new();
    CURVE.get_or_init(|| {
        (0..64)
            .map(|i| {
                let t = i as f32 / 64.0 * std::f32::consts::TAU;
                let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
                [16.0 * t.sin().powi(3), -y - 2.5]
            })
            .collect()
    })
}

/// ハートに対してそのテクスチャがどれだけ大きいかです: アウトラインは曲線上にあり、その半分が
/// 最も広い点で切り取られてしまいます。
const HEART_ROOM: f32 = 1.25;

/// 幅 `px` のテクスチャ内のハートで、その内側または幅 `line` ピクセルのアウトラインです。
fn heart_image(px: usize, filled: bool, line: f32) -> ColorImage {
    let s = px as f32 / HEART_ROOM / 34.0;
    let mut pts: Vec<[f32; 2]> = heart_curve().iter().map(|p| [p[0] * s + px as f32 / 2.0, p[1] * s + px as f32 / 2.0]).collect();
    let polys = if filled {
        vec![pts]
    } else {
        pts.push(pts[0]);
        stroke_outline(&[pts], line)
    };
    let pixels = coverage(&polys, px, px).iter().map(|c| Color32::from_white_alpha((c.clamp(0.0, 1.0) * 255.0) as u8)).collect();
    ColorImage { size: [px, px], source_size: Vec2::splat(px as f32), pixels }
}

/// ハートで、その内側または 1.7 ポイントのアウトラインです。上のアイコンのようにテクスチャに描かれます:
/// egui の線として描くと、その64個の断片がそれぞれ個別に滑らかにされ、縁が柔らかくなってしまいました (#505)。
pub fn heart(ui: &Ui, center: Pos2, size: f32, filled: bool, color: Color32) {
    let ppp = ui.ctx().pixels_per_point();
    let side = size * HEART_ROOM;
    // 2ピクセル刻みのサイズで、大きくなるハートが毎 frame テクスチャを作らないようにします。
    let px = (((side * ppp) as usize + 1) & !1).clamp(8, 320);
    let key = egui::Id::unique(("vector-heart", filled, px, (ppp * 100.0) as u32));
    let tex = ui.ctx().data_mut(|d| d.get_temp::<TextureHandle>(key)).unwrap_or_else(|| {
        let tex = ui.ctx().load_texture(format!("icon-heart-{px}"), heart_image(px, filled, 1.7 * ppp), TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(key, tex.clone()));
        tex
    });
    // 1 texel が画面の1ピクセルです: その中間では、平滑化により線が再びぼやけます。
    let min = ((center.to_vec2() * ppp - Vec2::splat(px as f32 / 2.0)).round() / ppp).to_pos2();
    let rect = Rect::from_min_size(min, Vec2::splat(px as f32 / ppp));
    ui.painter().image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), color);
}

/// Lucide の鉛筆 (ISC、上の thumbs-down と同様) です: その本体と、それを横切る線です。
const PENCIL: &str = "M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497zm-6.174-1.812 4 4";

/// プレイリスト自体のカバーの上に置く鉛筆で、それを編集するためのものです。アイコンフォントのサブセット
/// には含まれていません。
pub fn pencil(ui: &Ui, center: Pos2, size: f32, color: Color32) {
    lucide(ui, PENCIL, center, size, color);
}

/// アイコンフォントにない Lucide アイコン (ISC) で、そのパスデータによるもので、フォントと同様に線で描かれます。
pub fn lucide(ui: &Ui, d: &'static str, center: Pos2, size: f32, color: Color32) {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    static ICONS: OnceLock<Mutex<HashMap<&'static str, &'static crate::preset::VectorIcon>>> = OnceLock::new();
    let icon = *ICONS.get_or_init(Mutex::default).lock().unwrap().entry(d).or_insert_with(|| {
        Box::leak(Box::new(crate::preset::VectorIcon { view: [24.0, 24.0], origin: [0.0, 0.0], d: d.to_owned(), flip: false, stroke: 2.0 }))
    });
    paint_icon(ui, "lucide", icon, center, size, color);
}

fn paint_icon(ui: &Ui, name: &str, icon: &crate::preset::VectorIcon, center: Pos2, size: f32, color: Color32) {
    let ppp = ui.ctx().pixels_per_point();
    // 2ピクセル刻みのサイズで、大きくなるアイコンが毎 frame テクスチャを作らないようにします。
    let px = (((size * ppp) as usize + 1) & !1).clamp(8, 256);
    let key = egui::Id::unique(("vector-icon", icon.d.as_ptr() as usize, icon.d.len(), px));
    let tex = ui.ctx().data_mut(|d| d.get_temp::<TextureHandle>(key)).unwrap_or_else(|| {
        let tex = ui.ctx().load_texture(format!("icon-{name}-{px}"), rasterize(icon, px), TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(key, tex.clone()));
        tex
    });
    let rect = Rect::from_center_size(center, vec2(size, size));
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    ui.painter().image(tex.id(), rect, uv, color);
}

/// テーマがこの glyph 用に描かれるアイコンに付ける名前です。
pub fn name_of(glyph: char) -> Option<&'static str> {
    use crate::theme::icon;
    Some(match glyph {
        icon::HOUSE => "home",
        icon::COMPASS => "explore",
        icon::LIBRARY => "library",
        icon::SKIP_BACK => "previous",
        icon::SKIP_FORWARD => "next",
        icon::LIST_MUSIC => "up_next",
        icon::MIC_VOCAL => "lyrics",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 鉛筆は、その本体とそれを横切る線として読み取れ、すべて Lucide の 24×24 の内側に収まります。
    #[test]
    fn the_pencil_is_its_body_and_a_line() {
        let polys = flatten(PENCIL);
        assert_eq!(polys.len(), 2, "{polys:?}");
        assert!(polys.iter().flatten().all(|p| (0.0..=24.0).contains(&p[0]) && (0.0..=24.0).contains(&p[1])));
        // それを横切る線で、(15, 5) から (19, 9) までです。
        let line = &polys[1];
        assert!((line[0][0] - 15.0).abs() < 0.01 && (line[0][1] - 5.0).abs() < 0.01, "{line:?}");
        assert!((line[line.len() - 1][0] - 19.0).abs() < 0.01 && (line[line.len() - 1][1] - 9.0).abs() < 0.01, "{line:?}");
    }

    fn icon(d: &str) -> crate::preset::VectorIcon {
        crate::preset::VectorIcon { view: [10.0, 10.0], origin: [0.0, 0.0], d: d.into(), flip: false, stroke: 0.0 }
    }

    #[test]
    fn compact_numbers_and_implicit_lines_parse() {
        let polys = flatten("M1-1.5.5 2zm1 1h1v1z");
        assert_eq!(polys.len(), 2);
        assert_eq!(polys[0], vec![[1.0, -1.5], [0.5, 2.0]]);
        assert_eq!(polys[0].len(), 2);
    }

    #[test]
    fn the_thumbs_down_fills_its_box_like_the_heart_beside_it() {
        let points: Vec<[f32; 2]> = flatten(DISLIKE_HAND).into_iter().flatten().collect();
        let (min_x, max_x) = points.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[0]), b.max(p[0])));
        let (min_y, max_y) = points.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[1]), b.max(p[1])));
        // Lucide の 24 単位のボックスに 2 単位の余白を持ち、形はその中央に配置されます。
        assert!((2.0..2.5).contains(&min_x) && (21.9..22.1).contains(&max_x), "x {min_x}..{max_x}");
        assert!((1.9..2.1).contains(&min_y) && (21.9..22.1).contains(&max_y), "y {min_y}..{max_y}");
        let cover: f32 = rasterize(&crate::preset::VectorIcon { view: [24.0, 24.0], origin: [0.0, 0.0], d: DISLIKE_HAND.into(), flip: false, stroke: 0.0 }, 24).pixels.iter().map(|p| f32::from(p.a()) / 255.0).sum();
        // 手であって、細片でもボックス全体でもありません。
        assert!((150.0..300.0).contains(&cover), "covers {cover} of 576 px");
    }

    /// ハートのアウトラインが余裕を持ってそのテクスチャに収まり、その線がどこかで
    /// 実線になっています: 全周が柔らかい縁では完全には覆われません (#505)。
    #[test]
    fn the_heart_outline_is_whole_and_solid() {
        for px in [18, 24, 48] {
            let img = heart_image(px, false, 1.7);
            let a = |x: usize, y: usize| img.pixels[y * px + x].a();
            assert!((0..px).all(|i| a(i, 0) == 0 && a(i, px - 1) == 0 && a(0, i) == 0 && a(px - 1, i) == 0), "touches the edge at {px} px");
            assert!(img.pixels.iter().any(|p| p.a() == 255), "no solid pixel at {px} px");
            // 中央は空で、別に描かれる内側がそれを埋めます。
            assert_eq!(a(px / 2, px / 2), 0);
            assert_eq!(heart_image(px, true, 1.7).pixels[px / 2 * px + px / 2].a(), 255);
        }
    }

    #[test]
    fn a_filled_square_covers_what_it_should() {
        let img = rasterize(&icon("M0 0H5V10H0Z"), 10);
        assert_eq!(img.pixels[0].a(), 255);
        assert_eq!(img.pixels[4].a(), 255);
        assert_eq!(img.pixels[5].a(), 0);
    }

    #[test]
    fn an_opposite_winding_hole_stays_filled_only_when_it_should() {
        // 同じ方向: non-zero で内側が塗られます。反対方向: 穴になります。
        let same = rasterize(&icon("M0 0H10V10H0ZM3 3H7V7H3Z"), 10);
        let hole = rasterize(&icon("M0 0H10V10H0ZM3 3V7H7V3Z"), 10);
        assert_eq!(same.pixels[55].a(), 255);
        assert_eq!(hole.pixels[55].a(), 0);
    }

    #[test]
    fn a_stroke_draws_the_line_and_keeps_its_overlaps() {
        let img = rasterize(&crate::preset::VectorIcon { stroke: 2.0, ..icon("M2 5H8M5 2V8") }, 10);
        // 各線の上と、それらが交差する場所です (巻き数が加算され、相殺されません)。
        assert_eq!(img.pixels[5 * 10 + 3].a(), 255);
        assert_eq!(img.pixels[3 * 10 + 5].a(), 255);
        assert_eq!(img.pixels[5 * 10 + 5].a(), 255);
        // 丸い端は終端を越えて届き、角は空のままです。
        assert!(img.pixels[5 * 10 + 1].a() > 100);
        assert_eq!(img.pixels[0].a(), 0);
    }

    #[test]
    fn a_stroke_goes_all_the_way_round_a_closed_path() {
        let img = rasterize(&crate::preset::VectorIcon { stroke: 1.0, ..icon("M2 2H8V8H2Z") }, 10);
        // 閉じる側で、内側は空のままです。
        assert!(img.pixels[5 * 10 + 2].a() > 100);
        assert_eq!(img.pixels[5 * 10 + 5].a(), 0);
    }

    #[test]
    fn arcs_end_where_they_say() {
        let polys = flatten("M0 5A5 5 0 0 1 10 5Z");
        let last = polys[0].last().unwrap();
        assert!((last[0] - 10.0).abs() < 0.01 && (last[1] - 5.0).abs() < 0.01);
        // 上部を通過します。
        assert!(polys[0].iter().any(|p| p[1] < 0.5));
    }
}
