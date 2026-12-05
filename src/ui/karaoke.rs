//! 同期歌詞。Better Lyrics の renderer (`@braccato/core` 1.16: engine.js,
//! inject.js, instrumental.js, lyrics.css, variables.css) を egui へ移植したもの。
//!
//! 構造上、拡張機能と同じ点:
//! - Timing: clock は、word 同期歌詞では 150 ms 先、line 同期歌詞では 115 ms 先を
//!   表示し、view はそこからさらに 0.5 s 先へ scroll する。
//! - Words: provider の各 part は空白で分割され、その時間は
//!   文字数で按分される。空白の間の words は group を形成し、20 文字より
//!   長くない限り折り返さない。
//! - Karaoke: 各 word は dim な copy の上に lit な copy を持ち、linear gradient で表示される
//!   (soft edge は word 幅の 10 分の 1) 。gradient は word の duration の 1.6 倍をかけて
//!   -0.2..-0.1 から 1.4..1.5 へ進み、word より 10 % 先行する。letters が分割される場合 (既定の "letter
//!   wave")、gradient は index space で letter ごとに進み、各 letter は lit になると浮き上がり、
//!   word group は横方向へ小さく pop する。
//! - Glow: lit な copy への `drop-shadow(0 0 0.8rem glow-color)`。max(1.2×, 1.2 s) かけて
//!   `ease` でゼロへ減衰する。lit な glyph pixels のみの Gaussian blur (box ではない)。
//! - Lines: 開始時に 166 ms かけて scale 0.95 → 1、終了時に戻る。lit な words は
//!   次の line が始まると 0.5 s かけて dim へ fade back する。
//! - Scrolling: view は新しい位置へ jump し、各 line は元の位置から ease する。
//!   下の方の lines は少し長くかかる (cubic-bezier(0.86, 0, 0.2, 1), 750 ms +)。

use std::collections::HashMap;
use std::sync::Arc;

use egui::epaint::Vertex;
use egui::epaint::text::FontsView;
use egui::layers::ShapeIdx;
use egui::{Color32, ColorImage, FontId, Galley, Mesh, Pos2, Rect, Shape, TextureHandle, TextureId, TextureOptions, Vec2, pos2, vec2};

use crate::lyrics::{Line, Lyrics, Part, Sync, UnisonCredit};
use crate::preset::{AgentAlign, Fill, Instrumental, LetterWave, LyricStyle, Timing, Weight, WordBounce};
use crate::theme;

// ------------------------------------------------------------------ easing

/// CSS の `cubic-bezier()` timing function。
#[derive(Clone, Copy, Debug)]
pub struct Bezier(pub f32, pub f32, pub f32, pub f32);

impl Bezier {
    pub fn at(self, x: f32) -> f32 {
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        let Bezier(x1, y1, x2, y2) = self;
        let curve = |t: f32, a: f32, b: f32| {
            let u = 1.0 - t;
            3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
        };
        let slope = |t: f32, a: f32, b: f32| {
            let u = 1.0 - t;
            3.0 * u * u * a + 6.0 * u * t * (b - a) + 3.0 * t * t * (1.0 - b)
        };
        let mut t = x;
        for _ in 0..8 {
            let e = curve(t, x1, x2) - x;
            if e.abs() < 1e-6 {
                return curve(t, y1, y2);
            }
            let d = slope(t, x1, x2);
            if d.abs() < 1e-6 {
                break;
            }
            t = (t - e / d).clamp(0.0, 1.0);
        }
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        t = x;
        for _ in 0..40 {
            let v = curve(t, x1, x2);
            if (v - x).abs() < 1e-6 {
                break;
            }
            if v < x {
                lo = t;
            } else {
                hi = t;
            }
            t = (lo + hi) * 0.5;
        }
        curve(t, y1, y2)
    }
}

pub const EASE: Bezier = Bezier(0.25, 0.1, 0.25, 1.0);
pub const EASE_IN: Bezier = Bezier(0.42, 0.0, 1.0, 1.0);
pub const EASE_OUT: Bezier = Bezier(0.0, 0.0, 0.58, 1.0);
pub const EASE_IN_OUT: Bezier = Bezier(0.42, 0.0, 0.58, 1.0);
/// `blyrics-decoration-in`.
const DECO_EASE: Bezier = Bezier(0.25, 1.0, 0.5, 1.0);
/// theme が独自の値を設定しない場合の `--blyrics-lyric-scroll-timing-function`。
const SCROLL_EASE: Bezier = Bezier(0.86, 0.0, 0.2, 1.0);

// ------------------------------------------------------------------ theme values

/// `--blyrics-richsync-timing-offset` / `--blyrics-timing-offset`.
pub const RICHSYNC_OFFSET: f64 = 0.150;
pub const LINE_OFFSET: f64 = 0.115;
/// `blyrics-lyric-ending-threshold-s`.
const ENDING_THRESHOLD: f64 = 0.5;
const TIME_JUMP: f64 = 0.5;
/// `blyrics-swipe-lead-ratio`、`blyrics-swipe-duration-ratio` と swipe ramp。
const SWIPE_LEAD: f64 = 0.1;
const SWIPE_DURATION: f64 = 1.6;
const SWIPE_START: (f32, f32) = (-0.2, 1.4);
const SWIPE_END: (f32, f32) = (-0.1, 1.5);
const GLOW_RATIO: f64 = 1.2;
const GLOW_MIN: f64 = 1.2;
const FADE_OUT: f64 = 0.5;
const LETTER_WAVE_CREST: f32 = 0.4;
/// `blyrics-long-word-threshold` (ms → s): 長く保持される words は letters が膨らむ。
const LONG_WORD: f64 = 1.5;
/// `blyrics-line-synced-animation-delay`.
#[cfg(test)]
const LINE_SYNC_DELAY: f64 = 0.05;
/// `blyrics-long-word-wrap-threshold` の 2 倍より長い word groups は折れる場合がある。
const LONG_GROUP_CHARS: usize = 20;
const USER_SCROLL_RESUME: f64 = 25.0;
const DECO_ENTRY: f64 = 0.35;
/// Romanization と translation の size (rem) と alpha (`--blyrics-translated-color`)。
const ROMAN_REM: f32 = 1.6;
const TRANS_REM: f32 = 2.0;
const DECO_ALPHA: f32 = 0.6;

/// 1 frame 分の解決済みの見た目: この window size における theme の値。
#[derive(Clone)]
struct Cfg {
    font: String,
    weight: Weight,
    size: f32,
    /// theme に対する、listener の translation size。
    deco_scale: f32,
    /// points 単位の 1 CSS rem。
    rem: f32,
    active: Color32,
    /// compact view 用の固定 ink。theme の sung (および unsung) colours より優先される。
    ink: Option<Color32>,
    /// その line の opacity を適用する前の、unsung words の alpha。
    dim_alpha: f32,
    glow: Color32,
    glow_rem: f32,
    scale: f32,
    active_scale: f32,
    scale_secs: f64,
    hover_scale: Option<f32>,
    hover_reveal: bool,
    padding: f32,
    line_height: f32,
    /// points 単位の `letter-spacing`。
    spacing: f32,
    target_ratio: f32,
    agent_align: AgentAlign,
    centered: bool,
    fill: Fill,
    /// 歌われている row のみが lit でき、word ごとに fill される (pill)。
    active_row: bool,
    wave: LetterWave,
    wobble: bool,
    wobble_secs: f64,
    bounce: Option<WordBounce>,
    rise_px: f32,
    rise_secs: f64,
    reveal_dim: Option<f32>,
    line_fade: f64,
    sung_fade: Option<[f32; 2]>,
    /// active line からの距離による: (opacity, blur)。
    past: Vec<[f32; 2]>,
    upcoming: Vec<[f32; 2]>,
    past_lines: Vec<[f32; 2]>,
    upcoming_lines: Vec<[f32; 2]>,
    past_dim: Option<f32>,
    past_color: Option<Color32>,
    opacity_t: Timing,
    blur_t: Timing,
    scroll_opacity: f32,
    agent_colors: Vec<Color32>,
    dim_from_agent: bool,
    band: Vec<Color32>,
    band_width: f32,
    stroke: Option<(f32, Color32)>,
    bg_em: f32,
    instrumental: Instrumental,
    aura: Option<[f32; 2]>,
    marker: Option<[f32; 4]>,
    line_exit: Option<[f32; 2]>,
    scroll_secs: f64,
    scroll_ease: Bezier,
    scroll_offset: f64,
    early_scroll: f64,
    /// `.blyrics-container` の inline padding (start, end)。
    pad: (f32, f32),
    /// container と held words に対する `--blyrics-glow-color` の alpha。
    glow_alpha: f32,
    long_glow_alpha: f32,
    line_ease: Option<Bezier>,
    past_op_t: Option<Timing>,
    past_blur_t: Option<Timing>,
    active_op_t: Option<Timing>,
    active_blur_t: Option<Timing>,
    pre_sharp: f64,
    active_op_lines: f32,
    scroll_scale: Option<f32>,
    hover_op: Option<f32>,
    hover_box: Option<[f32; 2]>,
    scale_ease: Bezier,
    scale_exit_ease: Bezier,
    line_enter: Option<[f32; 2]>,
    word_rest_scale: f32,
    word_gap: f32,
    word_shadow: Option<[f32; 2]>,
    sweep_lead: f64,
    sweep_ratio: f64,
    glow_ratio: f64,
    glow_min: f64,
    bg_alpha: f32,
    bg_weight: Weight,
    inst_rem: Option<f32>,
    breathe: Option<[f32; 3]>,
    inst_chip: Option<f32>,
    credits_alpha: [f32; 2],
    edge_fade: [f32; 2],
    balance: bool,
    exit_fade: (f64, f64),
    agent_glow: Vec<Color32>,
    aura_colors: Vec<Color32>,
    marker_colors: Vec<Color32>,
    active_glow: Option<[f32; 2]>,
    active_glow_colors: Vec<Color32>,
    hover_glow: Option<[f32; 2]>,
    rest_saturate: f32,
    scroll_curve: Option<[f32; 5]>,
    line_stagger: f64,
    sweep_soft: Option<f32>,
    sweep_end: (f32, f32),
    hover_dim: Option<f32>,
    hover_box_line: f32,
    hover_box_pop: Option<[f32; 2]>,
    marker_hover: f32,
    glow_ease: Bezier,
    glow_fade: f64,
    bg_gap: f32,
    bg_sung: Option<f32>,
    hover_unsung: Option<f32>,
    hover_glow_sung: bool,
    panel_reveal: bool,
    bg_lit: Option<f32>,
    exit_by_side: bool,
    blur_from: Option<f32>,
    marker_alt: Vec<Color32>,
    saturate_far: Option<f32>,
    shadow_blur: f32,
    shadow_unsung: bool,
    padding_top: f32,
    credits_center: bool,
    credits_weight: Weight,
    credits_margin: f32,
    inst_glow: f32,
    dot_em: Option<[f32; 2]>,
    ring_wave: bool,
    scroll_t: Option<Timing>,
    scroll_op_t: Option<Timing>,
    rise_ratio: f64,
    rest_em: f32,
}

/// `GLOW_INVISIBLE_ALPHA`: これほど淡い glow colour は何も描画せず、skip される。
const GLOW_INVISIBLE: f32 = 0.5 / 255.0;

/// `dist` lines 先 (1: 次のもの) における `[opacity, blur]`。最後の entry が以降続く。
fn ladder(table: &[[f32; 2]], dist: usize) -> (f32, f32) {
    table.get(dist.saturating_sub(1)).or(table.last()).map_or((1.0, 0.0), |e| (e[0], e[1]))
}

impl Cfg {
    /// line が scale up される最大値: 歌われている間、または theme の hover scale の下で。
    fn max_scale(&self) -> f32 {
        self.active_scale.max(self.hover_scale.unwrap_or(1.0)).max(1.0)
    }

    /// mini card の近傍: 読めるが、soft に focus が外れている。active line は
    /// そのままで、theme 自身の (多くはより強い) blur はここでのみ置き換えられる。
    fn soften_neighbors(&mut self) {
        // [opacity, blur px] 歌われている line からの距離による: words がまだ
        // 読める程度に light にする。
        let ladder = vec![[0.86, 1.1], [0.6, 2.0], [0.38, 3.0], [0.22, 4.0]];
        self.past = ladder.clone();
        self.upcoming = ladder.clone();
        self.past_lines = ladder.clone();
        self.upcoming_lines = ladder;
        // mini card の 1 line window は active line を中央に保つ。
        self.target_ratio = 0.5;
    }

    /// `width`: lyrics panel。`viewport`: window (theme の media queries)。
    #[allow(clippy::too_many_arguments)]
    fn new(s: &LyricStyle, accent: Color32, width: f32, viewport: f32, viewport_h: f32, centered: bool, own: &Own, fullscreen: bool) -> Self {
        let mut rem = s.rem;
        let steps = s.font_rem.iter().filter(|st| viewport >= st[0]).map(|st| st[1]).next_back();
        let vw_step = s.font_vw_steps.iter().find(|st| viewport < st[0]).map(|st| [st[1], st[2], st[3]]).or(s.font_vw);
        let full_vw = s.font_vw_full.filter(|_| fullscreen);
        let step = match full_vw.or(vw_step) {
            Some([lo, vw, hi]) => (viewport * vw / 100.0 / rem).clamp(lo, hi),
            None => steps.or(s.font_rem.first().map(|st| st[1])).unwrap_or(3.0),
        };
        let mut size = step * rem * if fullscreen && full_vw.is_none() { s.fullscreen_scale } else { 1.0 };
        // 狭い windows では 1 row あたり約 12 CJK characters に保つ。
        let cap = (width / 12.0).max(22.0);
        if size > cap {
            rem *= cap / size;
            size = cap;
        }
        // compact view は独自の size を固定し、theme の proportions を rem で保つ。
        if let Some(fixed) = own.size {
            let fixed = fixed.round().max(1.0);
            rem *= fixed / size.max(0.001);
            size = fixed;
        }
        // listener の text size が上に乗り、rem のものはすべて一緒に乗る
        // (romanization、translation、spacing)。これにより theme の proportions が保たれる。
        // 整数 points: 新しい size のたびに font atlas は再び fill される (縮小することはない)。
        // window の resize では、そうでなければ width の pixel ごとに 1 つ作られる。
        let rounded = (size * own.scale).round().max(1.0);
        rem *= rounded / size;
        size = rounded;
        let padding = match s.line_padding_vh {
            Some([lo, vh, hi]) => (viewport_h * vh / 100.0).clamp(lo, hi),
            None => rem * if fullscreen { s.fullscreen_padding_rem.unwrap_or(s.line_padding_rem) } else { s.line_padding_rem },
        };
        let colour = |c: &str| crate::preset::hex(c);
        let ink = own.ink;
        Self {
            font: theme::effective_lyric_font(&s.font, own.font.as_deref()),
            weight: own.weight.unwrap_or(s.weight),
            size,
            deco_scale: own.deco_scale,
            rem,
            active: ink.unwrap_or_else(|| theme::with_alpha(crate::preset::paint(&s.sung_color, accent), s.active_alpha)),
            ink,
            dim_alpha: s.dim_alpha,
            glow: ink.unwrap_or_else(|| crate::preset::paint(&s.glow_color, accent)),
            glow_rem: s.glow_rem,
            scale: s.rest_scale,
            active_scale: s.active_scale.max(0.1),
            scale_secs: s.scale_secs.max(0.001) as f64,
            hover_scale: s.hover_scale,
            hover_reveal: s.hover_reveal,
            padding: own.padding.unwrap_or(padding),
            line_height: s.line_height,
            spacing: s.letter_spacing_em * size,
            target_ratio: own.anchor.unwrap_or(s.anchor).clamp(0.1, 0.7),
            agent_align: s.agent_align,
            centered,
            fill: s.fill,
            active_row: own.active_row,
            wave: s.letter_wave,
            wobble: s.wobble,
            wobble_secs: s.wobble_secs.max(0.001) as f64,
            bounce: s.word_bounce,
            rise_px: s.word_rise_px * rem / s.rem.max(0.1),
            rise_secs: s.word_rise_secs.max(0.01) as f64,
            reveal_dim: s.reveal_dim_alpha,
            line_fade: s.line_fade_secs.max(0.01) as f64,
            sung_fade: s.sung_fade,
            past: s.past.clone(),
            upcoming: s.upcoming.clone(),
            past_lines: if s.past_line_synced.is_empty() { s.past.clone() } else { s.past_line_synced.clone() },
            upcoming_lines: if s.upcoming_line_synced.is_empty() { s.upcoming.clone() } else { s.upcoming_line_synced.clone() },
            past_dim: s.past_dim_alpha,
            past_color: ink.or_else(|| colour(&s.past_color)),
            opacity_t: s.opacity_transition,
            blur_t: s.blur_transition,
            scroll_opacity: s.scroll_opacity,
            agent_colors: match ink {
                Some(c) => vec![c; s.agent_colors.len()],
                None => s.agent_colors.iter().map(|c| crate::preset::paint(c, accent)).collect(),
            },
            dim_from_agent: s.dim_from_agent,
            band: match ink {
                Some(c) => vec![c; s.sweep_band.len()],
                None => s.sweep_band.iter().map(|c| crate::preset::paint(c, accent)).collect(),
            },
            band_width: s.sweep_band_width,
            stroke: (s.stroke_em > 0.0).then(|| (s.stroke_em * size, ink.unwrap_or_else(|| crate::preset::paint(&s.stroke_color, accent)))),
            bg_em: s.background_em,
            instrumental: s.instrumental,
            aura: s.aura,
            marker: s.marker_px,
            line_exit: s.line_exit,
            scroll_secs: s.scroll_secs as f64,
            scroll_ease: Bezier(s.scroll_ease[0], s.scroll_ease[1], s.scroll_ease[2], s.scroll_ease[3]),
            scroll_offset: s.scroll_offset as f64,
            early_scroll: s.early_scroll as f64,
            pad: match (s.fullscreen_inline.filter(|_| fullscreen), s.padding_vw) {
                (Some([a, b]), _) => (a, b),
                (None, Some([lo, vw, hi])) => {
                    let p = (viewport * vw / 100.0).clamp(lo, hi);
                    (p, p)
                }
                _ => (s.padding_inline[0] * rem / 10.0, s.padding_inline[1] * rem / 10.0),
            },
            glow_alpha: s.glow_alpha,
            long_glow_alpha: s.long_glow_alpha,
            line_ease: s.line_ease.map(|e| Bezier(e[0], e[1], e[2], e[3])),
            past_op_t: s.past_opacity_transition,
            past_blur_t: s.past_blur_transition,
            active_op_t: s.active_opacity_transition,
            active_blur_t: s.active_blur_transition,
            pre_sharp: s.pre_sharp_secs as f64,
            active_op_lines: s.active_opacity_line_synced.unwrap_or(1.0),
            scroll_scale: s.scroll_scale,
            hover_op: s.hover_opacity,
            hover_box: s.hover_box,
            scale_ease: s.scale_ease.map_or(EASE, |e| Bezier(e[0], e[1], e[2], e[3])),
            scale_exit_ease: s.scale_exit_ease.or(s.scale_ease).map_or(EASE, |e| Bezier(e[0], e[1], e[2], e[3])),
            line_enter: s.line_enter,
            word_rest_scale: s.word_rest_scale,
            word_gap: s.word_gap_em * size,
            word_shadow: s.word_shadow,
            sweep_lead: s.sweep_lead as f64,
            sweep_ratio: s.sweep_ratio.max(0.01) as f64,
            glow_ratio: s.glow_ratio as f64,
            glow_min: s.glow_min_secs as f64,
            bg_alpha: s.background_alpha,
            bg_weight: own.weight.unwrap_or(s.background_weight),
            inst_rem: s.instrumental_rem,
            breathe: s.instrumental_breathe,
            inst_chip: s.instrumental_chip,
            credits_alpha: s.credits_alpha,
            edge_fade: own.edge_fade.unwrap_or(s.edge_fade),
            balance: s.balance,
            exit_fade: s.exit_fade.map_or((FADE_OUT, 0.0), |[secs, delay]| (secs.max(0.01) as f64, delay as f64)),
            agent_glow: match ink {
                Some(c) => vec![c; s.agent_glow.len()],
                None => s.agent_glow.iter().map(|c| crate::preset::paint(c, accent)).collect(),
            },
            aura_colors: match ink {
                Some(c) => vec![c; s.aura_colors.len()],
                None => s.aura_colors.iter().map(|c| crate::preset::paint(c, accent)).collect(),
            },
            marker_colors: match ink {
                Some(c) => vec![c; s.marker_colors.len()],
                None => s.marker_colors.iter().map(|c| crate::preset::paint(c, accent)).collect(),
            },
            active_glow: s.active_glow,
            active_glow_colors: match ink {
                Some(c) => vec![c; s.active_glow_colors.len()],
                None => s.active_glow_colors.iter().map(|c| crate::preset::paint(c, accent)).collect(),
            },
            hover_glow: s.hover_glow,
            rest_saturate: s.rest_saturate,
            scroll_curve: s.scroll_curve,
            line_stagger: s.line_stagger as f64,
            sweep_soft: s.sweep_soft,
            sweep_end: s.sweep_end.map_or((SWIPE_START.1, SWIPE_END.1), |e| (e[0], e[1])),
            hover_dim: s.hover_dim_alpha,
            hover_box_line: s.hover_box_line,
            hover_box_pop: s.hover_box_pop,
            marker_hover: s.marker_hover,
            glow_ease: s.glow_ease.map_or(EASE, |e| Bezier(e[0], e[1], e[2], e[3])),
            glow_fade: s.glow_fade_secs as f64,
            bg_gap: s.background_gap_em,
            bg_sung: s.background_sung_alpha,
            hover_unsung: s.hover_unsung_alpha,
            hover_glow_sung: s.hover_glow_sung_only,
            panel_reveal: s.panel_reveal,
            bg_lit: s.background_lit_alpha,
            exit_by_side: s.line_exit_by_side,
            blur_from: s.active_blur_from,
            marker_alt: s.marker_colors_alt.iter().map(|c| crate::preset::paint(c, accent)).collect(),
            saturate_far: s.rest_saturate_far,
            shadow_blur: s.word_shadow_blur,
            shadow_unsung: s.word_shadow_unsung,
            padding_top: s.padding_top,
            credits_center: s.credits_center,
            credits_weight: s.credits_weight,
            credits_margin: s.credits_margin_rem * rem,
            inst_glow: s.instrumental_glow,
            dot_em: s.dot_em,
            ring_wave: s.ring_wave,
            scroll_t: s.scroll_transition,
            scroll_op_t: s.scroll_opacity_transition,
            rise_ratio: s.word_rise_ratio as f64,
            rest_em: s.word_rest_em,
        }
    }
    /// romanization と translation の size の単位: 既定の見た目と同様に line の 3 分の 1。
    /// これにより、theme 自身の rem が何であれ、それらとの proportion が同じに保たれる。
    fn deco_rem(&self) -> f32 {
        self.size / 3.0 * self.deco_scale
    }
    fn rem(&self) -> f32 {
        self.rem
    }
    /// break の icon の横幅。
    fn inst_em(&self) -> f32 {
        self.inst_rem.map_or(self.size, |r| r * self.rem)
    }
    fn line_h(&self) -> f32 {
        self.size * self.line_height
    }
    /// singer の words が使う colours: (lit, unsung tint)。
    fn agent_color(&self, agent: Option<&str>) -> (Color32, Color32) {
        if let Some(ink) = self.ink {
            return (ink, ink);
        }
        let c = agent.and_then(|a| a.strip_prefix('v')?.parse::<usize>().ok()).and_then(|n| self.agent_colors.get(n.checked_sub(1)?).copied());
        match c {
            Some(c) => (c, if self.dim_from_agent { c } else { Color32::WHITE }),
            None => (self.active, Color32::WHITE),
        }
    }
    // 各々は設定する text を取るため、font にない script の line はすべて Inter になる。
    fn main_font(&self, text: &str) -> FontId {
        theme::lyric_font_for_exact(&self.font, self.weight, self.size, text)
    }
    fn bg_font(&self, text: &str) -> FontId {
        theme::lyric_font_for_exact(&self.font, self.bg_weight, self.size * self.bg_em, text)
    }
    fn roman_font(&self, text: &str) -> FontId {
        theme::lyric_font_for_exact(&self.font, Weight::Semibold, self.deco_rem() * ROMAN_REM, text)
    }
    fn trans_font(&self, text: &str) -> FontId {
        theme::lyric_font_for_exact(&self.font, Weight::Semibold, self.deco_rem() * TRANS_REM, text)
    }
}

// ------------------------------------------------------------------ layout

/// 1 つの animated word (`.blyrics--word`)。その line の content box に対する相対位置。
#[derive(Clone)]
struct Word {
    text: String,
    font: FontId,
    start: f64,
    dur: f64,
    /// duration ゼロ (line-synced) の word: sweep せず fade in する。
    line_synced: bool,
    bg: bool,
    /// `LONG_WORD` より長く保持される: letters は crest のときに膨らむ。
    long: bool,
    pos: Pos2,
    w: f32,
    h: f32,
    group: usize,
    letters: bool,
    /// 右から左への letters: 右から lit する。
    rtl: bool,
    /// `letter-spacing`、points。
    spacing: f32,
}

/// word group (`.blyrics-word-group`): wobble するもので、最初の word により駆動される。
#[derive(Clone)]
struct Group {
    first: usize,
    words: std::ops::Range<usize>,
    /// Inline (long) groups は transform できない。
    wobbles: bool,
}

#[derive(Clone)]
enum DecoBody {
    Timed { words: Vec<Word>, groups: Vec<Group> },
    Text(String, FontId),
}

#[derive(Clone)]
struct Deco {
    body: DecoBody,
    /// line の content origin に対する相対的な box (pill、または translation の text box)。
    rect: Rect,
    pill: bool,
    /// translation ではなく romanization。
    roman: bool,
    /// 表示されたものを識別する。新しい decoration が animate in できるようにするため。
    id: u64,
    /// その text が測定された width: それ以外で描画すると wrap が変わる可能性がある。
    wrap: f32,
}

#[derive(Clone)]
struct Block {
    /// lyrics の lines への index (credits の場合は `None`)。
    line: Option<usize>,
    start: f64,
    dur: f64,
    instrumental: bool,
    /// `v2`/`v3` は右で歌い、`v1000` (全員) は中央で歌う。
    align: Align,
    /// この singer の lit colour と unsung tint。
    colors: (Color32, Color32),
    top: f32,
    height: f32,
    words: Vec<Word>,
    groups: Vec<Group>,
    decos: Vec<Deco>,
    /// Songwriter credits の text。
    credits: Option<(String, FontId)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Right,
    Center,
}

struct Layout {
    key: u64,
    width: f32,
    blocks: Vec<Block>,
    pad_top: f32,
    content_h: f32,
    richsync: bool,
}

/// 空白の run、または part の一部 (`splitPartIntoTokens`)。
#[derive(Clone)]
struct Tok {
    text: String,
    start: f64,
    dur: f64,
    bg: bool,
    space: bool,
}

fn split_part(p: &Part) -> Vec<Tok> {
    let mut chunks: Vec<(String, bool)> = Vec::new();
    for c in p.text.chars() {
        let ws = c.is_whitespace();
        match chunks.last_mut() {
            Some((s, w)) if *w == ws => s.push(c),
            _ => chunks.push((c.to_string(), ws)),
        }
    }
    let total: usize = chunks.iter().filter(|(_, w)| !*w).map(|(s, _)| s.chars().count()).sum();
    let mut cursor = 0usize;
    chunks
        .into_iter()
        .map(|(text, space)| {
            if space {
                return Tok { text, start: 0.0, dur: 0.0, bg: p.bg, space: true };
            }
            let n = text.chars().count();
            let (start_ms, end_ms) = if total == 0 {
                (p.start as f64, p.start as f64)
            } else {
                (
                    p.start as f64 + (p.dur as f64 * cursor as f64 / total as f64).round(),
                    p.start as f64 + (p.dur as f64 * (cursor + n) as f64 / total as f64).round(),
                )
            };
            cursor += n;
            Tok { text, start: start_ms / 1000.0, dur: (end_ms - start_ms) / 1000.0, bg: p.bg, space: false }
        })
        .collect()
}

/// `buildLineSyncedParts`: timed parts のない line は duration ゼロの words になり、各々は
/// 前のものより 50 ms 後になる。
#[cfg(test)]
fn line_synced_parts(l: &Line) -> Vec<Part> {
    line_synced_parts_with(l, LINE_SYNC_DELAY)
}

/// word timing のない line の words。`delay` 秒間隔。
fn line_synced_parts_with(l: &Line, delay: f64) -> Vec<Part> {
    let mut out = Vec::new();
    let mut word = 0;
    let mut chunks: Vec<(String, bool)> = Vec::new();
    for c in l.text.chars() {
        let ws = c.is_whitespace();
        match chunks.last_mut() {
            Some((s, w)) if *w == ws => s.push(c),
            _ => chunks.push((c.to_string(), ws)),
        }
    }
    for (text, ws) in chunks {
        let start = l.start + (word as f64 * delay * 1000.0) as i32;
        out.push(Part { start, dur: 0, text, bg: false });
        if !ws {
            word += 1;
        }
    }
    out
}

/// 結合する scripts (Arabic など) は、拡張機能と同様に whole-word sweeps を保つ。
fn joining_script(s: &str) -> bool {
    s.chars().any(|c| matches!(c as u32, 0x0600..=0x06FF | 0x0700..=0x074F | 0x0750..=0x077F | 0x0780..=0x07BF | 0x0840..=0x085F | 0x08A0..=0x08FF | 0x1800..=0x18AF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF))
}

struct Flow {
    words: Vec<Word>,
    groups: Vec<Group>,
    height: f32,
    width: f32,
}

/// 拡張機能における inline formatting の方法で tokens を layout する: 空白の間の groups は
/// 折れず (長い場合を除く)、空白は折れる。
fn text_size(fonts: &mut FontsView<'_>, s: &str, font: &FontId) -> Vec2 {
    fonts.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE).size()
}

/// `rtl`: line は右から左へ読むため、各 row は右から layout される。
#[allow(clippy::too_many_arguments)]
fn flow(fonts: &mut FontsView<'_>, toks: Vec<Tok>, font: &FontId, max_w: f32, line_h: f32, align: Align, rtl: bool, spacing: f32, gap: f32) -> Flow {
    // `groupTokensByWord`
    enum Item {
        Space,
        Group(Vec<Tok>),
    }
    let mut items: Vec<Item> = Vec::new();
    // line より広い単一の piece (line-synced な CJK phrase は、折るための空白なしに
    // 1 つとして届く) は、その時間を共有する characters へ分割され、wrap できるようになる。
    let toks = toks.into_iter().flat_map(|t| {
        // 右から左への words も同様: それらの letters を 1 つずつ layout すると逆向きに読めてしまう。
        if t.space || joining_script(&t.text) || crate::bidi::has_rtl(&t.text) || t.text.chars().count() < 2 || text_size(fonts, &t.text, font).x <= max_w {
            return vec![t];
        }
        let n = t.text.chars().count();
        t.text
            .chars()
            .enumerate()
            .map(|(i, c)| Tok { text: c.to_string(), start: t.start + t.dur * i as f64 / n as f64, dur: t.dur / n as f64, bg: t.bg, space: false })
            .collect()
    });
    for t in toks {
        if t.space {
            items.push(Item::Space);
            continue;
        }
        match items.last_mut() {
            Some(Item::Group(g)) if g[0].bg == t.bg => g.push(t),
            _ => items.push(Item::Group(vec![t])),
        }
    }
    let space_w = text_size(fonts, " ", font).x.max(font.size * 0.25) + gap;
    let mut words: Vec<Word> = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut rows: Vec<(usize, f32)> = vec![(0, 0.0)]; // (最初の word index, width)
    let (mut x, mut row) = (0.0f32, 0usize);
    let mut pending_space = false;
    for item in items {
        match item {
            Item::Space => pending_space = !words.is_empty(),
            Item::Group(toks) => {
                let text: String = toks.iter().map(|t| t.text.as_str()).collect();
                let long = text.chars().count() > LONG_GROUP_CHARS;
                let rtl_group = crate::bidi::has_rtl(&text);
                let letters = !joining_script(&text) && !rtl_group;
                let sizes: Vec<Vec2> = toks.iter().map(|t| text_size(fonts, &t.text, font) + vec2(spacing * t.text.chars().count() as f32, 0.0)).collect();
                let w: f32 = sizes.iter().map(|s| s.x).sum();
                let sp = if pending_space { space_w } else { 0.0 };
                pending_space = false;
                // 自身の row にも収まらない group は、その parts の間で折れる。
                // 側方へはみ出すよりはましである (拡張機能では overflow させる)。
                let breakable = long || w > max_w;
                if x > 0.0 && x + sp + w > max_w && !breakable {
                    row += 1;
                    x = 0.0;
                    rows.push((words.len(), 0.0));
                } else {
                    x += sp;
                }
                let gi = groups.len();
                let first = words.len();
                for (t, size) in toks.iter().zip(sizes) {
                    if breakable && x > 0.0 && x + size.x > max_w {
                        row += 1;
                        x = 0.0;
                        rows.push((words.len(), 0.0));
                    }
                    words.push(Word {
                        text: t.text.clone(),
                        font: font.clone(),
                        start: t.start,
                        dur: t.dur,
                        line_synced: t.dur <= 0.0,
                        bg: t.bg,
                        long: t.dur > LONG_WORD,
                        pos: pos2(x, row as f32 * line_h + (line_h - size.y) * 0.5),
                        w: size.x,
                        h: size.y,
                        group: gi,
                        letters,
                        rtl: crate::bidi::has_rtl(&t.text),
                        spacing,
                    });
                    x += size.x;
                    rows[row].1 = x;
                }
                groups.push(Group { first, words: first..words.len(), wobbles: !long });
            }
        }
    }
    // 右から左: words は各 row の右から進む。ただし左から右へのものの run
    // (Latin、numbers) はその順序を保つ。左から右への line では、その
    // 逆になる。
    for (r, &(first, rw)) in rows.iter().enumerate() {
        let end = rows.get(r + 1).map_or(words.len(), |n| n.0);
        let row = &mut words[first..end];
        if rtl {
            for w in row.iter_mut() {
                w.pos.x = rw - w.pos.x - w.w;
            }
        }
        let mut i = 0;
        while i < row.len() {
            let mut j = i;
            while j < row.len() && row[j].rtl != rtl {
                j += 1;
            }
            if j > i + 1 {
                let lo = row[i..j].iter().map(|w| w.pos.x).fold(f32::INFINITY, f32::min);
                let hi = row[i..j].iter().map(|w| w.pos.x + w.w).fold(f32::NEG_INFINITY, f32::max);
                for w in &mut row[i..j] {
                    w.pos.x = lo + hi - w.pos.x - w.w;
                }
            }
            i = j.max(i + 1);
        }
    }
    // rows を右または中央へ align する。
    if align != Align::Left {
        for (r, &(first, rw)) in rows.iter().enumerate() {
            let end = rows.get(r + 1).map_or(words.len(), |n| n.0);
            let shift = if align == Align::Right { max_w - rw } else { (max_w - rw) * 0.5 };
            for w in &mut words[first..end] {
                w.pos.x += shift.max(0.0);
            }
        }
    }
    let width = rows.iter().map(|r| r.1).fold(0.0, f32::max);
    let height = if words.is_empty() { 0.0 } else { (row + 1) as f32 * line_h };
    Flow { words, groups, height, width }
}

/// line の romanization: timed (lyrics から) または plain text。
pub enum Roman<'a> {
    Timed(&'a [Part], &'a str),
    Text(&'a str),
}

fn hash<T: std::hash::Hash>(v: T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// `text-wrap: balance`: 同じ row 数で line が収まる最も狭い幅。line が layout される
/// ときにのみ行うため、frame ごとの cost はない。
#[allow(clippy::too_many_arguments)]
fn balanced(fonts: &mut FontsView<'_>, toks: Vec<Tok>, font: &FontId, max_w: f32, line_h: f32, align: Align, rtl: bool, cfg: &Cfg) -> Flow {
    let full = flow(fonts, toks.clone(), font, max_w, line_h, align, rtl, cfg.spacing, cfg.word_gap);
    let rows = (full.height / line_h.max(1.0)).round() as i32;
    if rows < 2 {
        return full;
    }
    let (mut lo, mut hi, mut best) = (max_w / rows as f32, max_w, None);
    for _ in 0..6 {
        let mid = (lo + hi) * 0.5;
        let f = flow(fonts, toks.clone(), font, mid, line_h, align, rtl, cfg.spacing, cfg.word_gap);
        if (f.height / line_h.max(1.0)).round() as i32 == rows {
            hi = mid;
            best = Some((f, mid));
        } else {
            lo = mid;
        }
    }
    let Some((mut f, w)) = best else { return full };
    // より狭い measure で layout された: column の edge または centre へ戻す。
    let dx = match align {
        Align::Left => 0.0,
        Align::Right => max_w - w,
        Align::Center => (max_w - w) * 0.5,
    };
    for word in &mut f.words {
        word.pos.x += dx;
    }
    f
}

/// Unison の credit の一部: その text、place と link。
type CreditPart = (Arc<Galley>, Pos2, Option<String>);

/// songwriters と、その下の Unison の credit の間の space。
fn credit_gap(writers: &str, font: &FontId) -> f32 {
    if writers.is_empty() { 0.0 } else { font.size * 0.4 }
}

/// Unison の credit。songwriters への脚注: それらより小さく、light。
fn unison_font(writers: &FontId) -> FontId {
    theme::regular((writers.size * 0.7).max(11.0))
}

/// songwriters に対して Unison の credit がどれだけ dim か。link が hover されるまで。
const UNISON_DIM: f32 = 0.6;

/// Unison の credit (その terms がすべての app に求める): "Lyrics from Unison"。そこでの
/// song の page へ link され、提出者は彼らの page へ link される。収まれば 1 row、
/// そうでなければ各々 1 row。songwriters の下での place と link を持つ各 part と、height。
fn unison_credit(fonts: &mut FontsView<'_>, c: &UnisonCredit, font: &FontId, wrap: f32, align: Align) -> (Vec<CreditPart>, f32) {
    let font = unison_font(font);
    let parts: Vec<_> = unison_parts(c).into_iter().map(|(t, url)| (deco_galley(fonts, t, font.clone(), wrap, align), url)).collect();
    let rows = if parts.iter().map(|(g, _)| g.size().x).sum::<f32>() <= wrap { vec![parts] } else { parts.into_iter().filter(|(_, url)| url.is_some()).map(|p| vec![p]).collect() };
    let (mut out, mut y) = (Vec::new(), 0.0);
    for row in rows {
        let w: f32 = row.iter().map(|(g, _)| g.size().x).sum();
        let mut x = match align {
            Align::Left => 0.0,
            Align::Center => (wrap - w).max(0.0) * 0.5,
            Align::Right => (wrap - w).max(0.0),
        };
        let h = row.iter().map(|(g, _)| g.size().y).fold(0.0, f32::max);
        for (g, url) in row {
            let gw = g.size().x;
            out.push((g, pos2(x, y), url));
            x += gw;
        }
        y += h;
    }
    (out, y)
}

/// parts における Unison の credit。各 part に link を持つ: "Lyrics from Unison"。そこでの
/// song の page へ link され、提出者は彼らの page へ link される。そのすべての view が表示するもの。
pub fn unison_parts(c: &UnisonCredit) -> Vec<(String, Option<String>)> {
    let mut parts = vec![(crate::tr!("player-lyrics-from-unison").to_owned(), Some(c.song_url()))];
    if let Some((name, key)) = &c.submitter {
        parts.push((" · ".to_owned(), None));
        parts.push((crate::tr!("player-lyrics-submitted-by", name = name.as_str()), Some(UnisonCredit::submitter_url(key))));
    }
    parts
}

/// Romanization、translation または credits。その rows は galley の width 内で `align` に設定される。
fn deco_galley(fonts: &mut FontsView<'_>, text: String, font: FontId, wrap: f32, align: Align) -> Arc<Galley> {
    let g = fonts.layout(text.clone(), font.clone(), Color32::WHITE, wrap);
    if !crate::bidi::has_rtl(&text) {
        return align_rows(g, align);
    }
    // `widgets::galley_wrapped` と同様: reading order で wrap され、次に各 row が
    // 単独で display order に置かれる。
    let mut chars = text.chars();
    let rows: Vec<String> = g.rows.iter().map(|row| chars.by_ref().take(row.char_count_including_newline().0).collect::<String>().trim_end().to_owned()).collect();
    align_rows(fonts.layout_job(crate::bidi::job(&rows.join("\n"), font, Color32::WHITE)), align)
}

/// wrap された text の短い rows を、その最も広い row の右または中央へ移動したもの。
fn align_rows(mut g: Arc<Galley>, align: Align) -> Arc<Galley> {
    if align == Align::Left || g.rows.len() < 2 {
        return g;
    }
    let width = g.size().x;
    for row in &mut Arc::make_mut(&mut g).rows {
        let used = row.row.glyphs.iter().rev().find(|gl| !gl.chr.is_whitespace()).map_or(0.0, |gl| gl.pos.x + gl.advance_width);
        let gap = (width - used).max(0.0);
        row.pos.x += if align == Align::Right { gap } else { gap * 0.5 };
    }
    g
}

#[allow(clippy::too_many_arguments)]
fn build_block(fonts: &mut FontsView<'_>, cfg: &Cfg, l: &Line, index: usize, width: f32, roman: Option<Roman>, trans: Option<&str>, agent: Option<&str>) -> Block {
    let em = cfg.size;
    let rtl = crate::bidi::rtl_base(&l.text);
    let own = if cfg.centered { Align::Center } else { Align::Left };
    let align = match (cfg.agent_align, agent) {
        (AgentAlign::Stock, Some("v2" | "v3")) => Align::Right,
        (AgentAlign::Stock, Some("v1000")) => Align::Center,
        (AgentAlign::OnlyV1Left, Some("v1") | None) => Align::Left,
        (AgentAlign::OnlyV1Left, Some(_)) => Align::Right,
        _ => own,
    };
    // 右から左への lines は右から始まる (第 2 singer のものは左から)。
    let align = match align {
        Align::Left if rtl => Align::Right,
        Align::Right if rtl => Align::Left,
        a => a,
    };
    // line の最大 scale (sung、または theme の hover) に収まるよう wrap される。その scale は
    // align された edge を中心に拡大するため、full width で wrap すると sung line が側方へはみ出した。
    let full_w = (width - em * 0.5).max(40.0);
    let content_w = (full_w / cfg.max_scale()).max(40.0);
    let line_h = cfg.line_h();
    let mut y = cfg.padding;
    let mut block = Block {
        line: Some(index),
        start: l.start as f64 / 1000.0,
        dur: l.dur.max(0) as f64 / 1000.0,
        instrumental: l.instrumental,
        align,
        colors: cfg.agent_color(agent),
        top: 0.0,
        height: 0.0,
        words: vec![],
        groups: vec![],
        decos: vec![],
        credits: None,
    };
    if l.instrumental {
        block.height = cfg.padding * 2.0 + line_h;
        return block;
    }
    let parts = if l.parts.is_empty() { line_synced_parts_with(l, cfg.line_stagger) } else { l.parts.clone() };
    let toks: Vec<Tok> = parts.iter().flat_map(split_part).collect();
    let (main, bg): (Vec<Tok>, Vec<Tok>) = toks.into_iter().partition(|t| !t.bg);
    let joined = |toks: &[Tok]| toks.iter().map(|t| t.text.as_str()).collect::<String>();
    let font = cfg.main_font(&joined(&main));
    let f = if cfg.balance { balanced(fonts, main, &font, content_w, line_h, align, rtl, cfg) } else { flow(fonts, main, &font, content_w, line_h, align, rtl, cfg.spacing, cfg.word_gap) };
    for w in f.words {
        block.words.push(Word { pos: w.pos + vec2(0.0, y), ..w });
    }
    block.groups = f.groups;
    y += f.height;
    if bg.iter().any(|t| !t.space) {
        y += em * cfg.bg_gap;
        let base = block.words.len();
        let g0 = block.groups.len();
        let font = cfg.bg_font(&joined(&bg));
        let f = flow(fonts, bg, &font, content_w, line_h, align, rtl, cfg.spacing * cfg.bg_em, cfg.word_gap * cfg.bg_em);
        for w in f.words {
            block.words.push(Word { pos: w.pos + vec2(0.0, y), group: w.group + g0, ..w });
        }
        block.groups.extend(f.groups.into_iter().map(|g| Group { first: g.first + base, words: g.words.start + base..g.words.end + base, ..g }));
        y += f.height;
    }
    let gap = em / 6.0; // margin-top: 48 px における 8px
    if let Some(r) = roman {
        y += gap;
        let pad = vec2(cfg.deco_rem() * 0.75, cfg.deco_rem() * 0.25);
        let inner_w = content_w - pad.x * 2.0 - 2.0;
        let (body, inner, id) = match r {
            Roman::Timed(parts, text) => {
                let toks: Vec<Tok> = parts.iter().flat_map(split_part).collect();
                let font = cfg.roman_font(text);
                let lh = fonts.row_height(&font);
                let f = flow(fonts, toks, &font, inner_w, lh, Align::Left, false, 0.0, 0.0);
                (DecoBody::Timed { words: f.words, groups: f.groups }, vec2(f.width, f.height), hash(("rt", text)))
            }
            Roman::Text(t) => {
                let font = cfg.roman_font(t);
                let g = deco_galley(fonts, t.to_owned(), font.clone(), inner_w, align);
                (DecoBody::Text(t.to_owned(), font), g.size(), hash(("r", t)))
            }
        };
        let size = inner + pad * 2.0 + vec2(2.0, 2.0);
        let x = match align {
            Align::Left => 0.0,
            Align::Right => content_w - size.x,
            Align::Center => (content_w - size.x) * 0.5,
        };
        let rect = Rect::from_min_size(pos2(x, y), size);
        // Timed words は pill の padding の内側に置かれる。
        let body = match body {
            DecoBody::Timed { words, groups } => DecoBody::Timed { words: words.into_iter().map(|w| Word { pos: w.pos + rect.min.to_vec2() + pad + vec2(1.0, 1.0), ..w }).collect(), groups },
            b => b,
        };
        block.decos.push(Deco { body, rect, pill: true, roman: true, id, wrap: inner_w });
        y += size.y;
    }
    if let Some(t) = trans {
        y += gap;
        let font = cfg.trans_font(t);
        let g = deco_galley(fonts, t.to_owned(), font.clone(), content_w, align);
        let x = match align {
            Align::Left => 0.0,
            Align::Right => content_w - g.size().x,
            Align::Center => (content_w - g.size().x) * 0.5,
        };
        block.decos.push(Deco { body: DecoBody::Text(t.to_owned(), font), rect: Rect::from_min_size(pos2(x, y), g.size()), pill: false, roman: false, id: hash(("t", t)), wrap: content_w });
        y += g.size().y;
    }
    block.height = y + cfg.padding;
    if !cfg.wave.on {
        for w in &mut block.words {
            w.letters = false;
        }
    }
    for w in &mut block.words {
        w.long = w.dur > cfg.wave.long_secs as f64;
    }
    if cfg.wave.min_secs > 0.0 || cfg.wave.max_letters > 0 {
        for w in &mut block.words {
            w.letters &= w.dur >= cfg.wave.min_secs as f64 && (cfg.wave.max_letters == 0 || w.text.chars().count() <= cfg.wave.max_letters);
        }
    }
    // より狭い wrap により移動した、column の edge または centre へ戻す。
    let inset = match align {
        Align::Left => 0.0,
        Align::Right => full_w - content_w,
        Align::Center => (full_w - content_w) * 0.5,
    };
    if inset > 0.0 {
        let dx = vec2(inset, 0.0);
        for w in &mut block.words {
            w.pos += dx;
        }
        for d in &mut block.decos {
            d.rect = d.rect.translate(dx);
            if let DecoBody::Timed { words, .. } = &mut d.body {
                for w in words {
                    w.pos += dx;
                }
            }
        }
    }
    block
}

// ------------------------------------------------------------------ state

/// 1 回の scroll: すべての line は、新しい place の上/下の `delta` から ease する。
#[derive(Clone, Copy)]
struct ScrollAnim {
    start: f64,
    delta: f32,
    active: usize,
}

/// relayout (translation または romanization の到着) により shift された line。
#[derive(Clone, Copy)]
struct Shift {
    start: f64,
    delta: f32,
}

/// 1 つの値に対する CSS transition: delay の後、元の位置から新しい target へ ease する。
#[derive(Clone, Copy, Default)]
struct Trans {
    from: f32,
    to: f32,
    start: f64,
    dur: f64,
    delay: f64,
    init: bool,
    /// theme の curve。`None`: CSS `ease`。
    ease: Option<Bezier>,
}

impl Trans {
    fn value(&self, now: f64) -> f32 {
        if !self.init {
            return self.to;
        }
        let p = ((now - self.start - self.delay) / self.dur.max(1e-3)).clamp(0.0, 1.0) as f32;
        lerp(self.from, self.to, self.ease.unwrap_or(EASE).at(p))
    }

    fn set(&mut self, to: f32, now: f64, dur: f64, delay: f64, ease: Option<Bezier>) {
        if !self.init {
            *self = Trans { from: to, to, start: now, dur, delay, init: true, ease };
        } else if (to - self.to).abs() > 1e-4 {
            let from = self.value(now);
            *self = Trans { from, to, start: now, dur, delay, init: true, ease };
        }
    }

    fn moving(&self, now: f64) -> bool {
        self.init && (self.from - self.to).abs() > 1e-4 && now < self.start + self.delay + self.dur
    }
}

#[derive(Clone, Copy, Default)]
struct LineState {
    /// line 全体の opacity と blur (theme の line-state rules)。
    opacity: Trans,
    blur: Trans,
    selected: bool,
    /// exit animations が始まった wall time (line scale の復帰、lit words の fading)。
    exit: Option<f64>,
    /// exit 時点の song time: どの words が始まっていたか。
    exit_t: f64,
}

/// frames 間における lyrics view の state。
#[derive(Default)]
pub struct View {
    layout: Option<Layout>,
    states: Vec<LineState>,
    scroll_top: f32,
    scroll_set: bool,
    /// 前 frame の mini card の height: その chrome が slide するため、view の height は
    /// 歌われている line の下で変化し、scroll は各変化の半分だけそれに追従する。
    soft_h: f32,
    scrolls: Vec<ScrollAnim>,
    shifts: Vec<Vec<Shift>>,
    last_scroll: Vec<usize>,
    /// view より背の高い、歌われている line とその row: view はそれに合わせて page down する。
    page: Option<(usize, i32)>,
    last_t: f64,
    last_wall: f64,
    /// 前 frame に song が playing だったか: そうである場合にのみ、その time と clock が一致する。
    last_playing: bool,
    /// 前 frame の font atlas の fill: egui は atlas が fill されるか fonts が
    /// 変わると atlas を空にする。それ以前に layout または copy されたものは有効でなくなる。
    atlas_fill: f32,
    user_until: f64,
    /// 指を離した後も coast し続ける finger の flick。points per second (下方向が正)。
    coast: f32,
    /// 前 frame に reader scrolling が on だったか: 終了すると、current line へ scroll back する。
    was_user: bool,
    deco_born: HashMap<u64, f64>,
    glow: Glow,
    /// 最後に解決された look と、その解決元: それらの 1 つが変わるときにのみ再構築され、
    /// すべての frame では再構築されない。
    cfg: Option<(CfgKey, String, Arc<Cfg>)>,
    credits_focused: bool,
    /// view が最後に描画された frame (`cumulative_pass_nr`)。その textures が解放されると 0。
    /// textures が解放されると 0 になる。
    shown_pass: u64,
}

/// listener の font 以外で `Cfg::new` が読むすべてのもの。font はその横に保持される。
#[derive(Clone, Copy, PartialEq)]
struct CfgKey {
    /// theme の style。address による: app が存続する間存続する。
    style: usize,
    accent: Color32,
    /// Panel width、window width と height、text scale、translation size。
    sizes: [u32; 5],
    /// view が設定する場合の、theme に対する固定 text size、anchor と line padding。
    fixed_size: Option<u32>,
    anchor: Option<u32>,
    line_padding: Option<u32>,
    ink: Option<Color32>,
    active_row: bool,
    weight: Option<Weight>,
    centered: bool,
    fullscreen: bool,
    soft: bool,
    fonts: u32,
    font_hash: u64,
    /// `Own::edge_fade` の上書き (bits)。theme の値と異なる場合に cfg を作り直すため。
    edge_fade: Option<[u32; 2]>,
}

pub struct Frame<'a> {
    pub lyrics: &'a Lyrics,
    /// layout が依存する song、source、decorations と settings を識別する。
    pub key: u64,
    pub roman: Vec<Option<Roman<'a>>>,
    pub trans: Vec<Option<&'a str>>,
    /// 可聴 song position (s)。output latency と listener の
    /// offsets について既に補正済み。
    pub t: f64,
    pub playing: bool,
    pub now: f64,
    pub rect: Rect,
    pub style: &'static LyricStyle,
    pub accent: Color32,
    pub centered: bool,
    /// theme の look に対する listener の settings。
    pub own: Own,
    pub fullscreen: bool,
    /// break の chip は背後にあるものを frost する。
    pub glass_chip: Option<[f32; 3]>,
    /// "Quick line changes": lines は theme の方法ではなく、拡張機能独自の方法で scroll する。
    pub quick_scroll: bool,
    /// mini card の look: neighbor lines は dim され soft に blur されるが、まだ読める。
    pub soft: bool,
}

/// theme 自身の look に対する Settings › Lyrics。
#[derive(Clone, PartialEq)]
pub struct Own {
    /// Text size。theme に対する倍数。
    pub scale: f32,
    /// theme の代わりに使う lines の weight。
    pub weight: Option<Weight>,
    /// theme / app の font の代わりに使う lyrics 用 font。
    pub font: Option<String>,
    /// Translations と romanizations の size。theme に対する倍数。
    pub deco_scale: f32,
    /// compact view 用に、theme の代わりに使う points 単位の固定 text size。
    pub size: Option<f32>,
    /// theme の代わりに使う、歌われている line 用の固定 anchor (0.5: 中央)。
    pub anchor: Option<f32>,
    /// theme の代わりに使う points 単位の固定 line padding (0: lines が密に詰まる)。
    pub padding: Option<f32>,
    /// compact view 用の固定 ink。theme の sung および unsung colours より優先される。
    pub ink: Option<Color32>,
    /// theme の代わりに使う、view の上下端における line の fade 範囲
    /// (rect の高さに対する割合で [上, 下])。line の alpha 自体を位置で
    /// 減衰させるマスク方式で、上に何かを塗って隠す方式ではない。
    pub edge_fade: Option<[f32; 2]>,
    /// 最新の sung word を含む row を anchor に保ち、歌われるにつれて line を
    /// 1 line window を通して scroll させる (pill の compact karaoke)。
    pub follow: bool,
    /// 歌われている row のみを light し、その words は歌われるにつれて fill される (pill)。
    pub active_row: bool,
}

impl Default for Own {
    fn default() -> Self {
        Self { scale: 1.0, weight: None, font: None, deco_scale: 1.0, size: None, anchor: None, padding: None, ink: None, edge_fade: None, follow: false, active_row: false }
    }
}

pub struct Out {
    pub seek: Option<f64>,
    /// 何かが動いている: frames の描画を続ける。
    pub animating: bool,
    /// reader が scroll して離れた。"resume" control で view を戻せる。
    pub user_scrolling: bool,
    /// 1 line mini viewport 用の、歌われている line の block height。
    pub active_h: f32,
}

impl View {
    pub fn reset(&mut self) {
        *self = Self { glow: std::mem::take(&mut self.glow), ..Default::default() };
    }

    /// すべての frame で呼ばれる: view が描画されなくなると (別の tab または page)、その glows、
    /// blurred lines と atlas copy は消える。戻ると再構築される。
    pub fn release_hidden(&mut self, pass: u64) {
        if self.shown_pass != 0 && self.shown_pass + 1 < pass {
            self.glow = Glow::default();
            self.shown_pass = 0;
        }
    }

    pub fn resume(&mut self) {
        self.user_until = 0.0;
    }

    /// `at` にある layout 済み text に対する CSS `text-shadow: 0 0 <blur>`: lyric が使うものと同じ Gaussian
    /// glow (σ = blur / 2)。painting 時に tint するための white mask として。
    pub fn text_glow(&mut self, ctx: &egui::Context, g: Arc<Galley>, at: Pos2, blur: f32) -> Option<(TextureId, Rect, Rect)> {
        let atlas = ctx.fonts(|fv| fv.font_image_size());
        let ppp = ctx.pixels_per_point();
        // position ごとに cache されるため、移動または resize された view は再 render する。
        let key = (hash(("text-glow", at.x.round() as i32, at.y.round() as i32, g.job.text.as_str())), usize::MAX);
        self.glow.blurred_line(ctx, key, blur / 2.0, &[], &[(g, at, 1.0)], &[], 1.0, atlas, ppp)
    }

    pub fn show(&mut self, ui: &mut egui::Ui, f: Frame) -> Out {
        let rect = f.rect;
        let ctx = ui.ctx().clone();
        self.shown_pass = ctx.cumulative_pass_nr();
        let fill = ctx.fonts(|fv| fv.font_atlas_fill_ratio());
        if fill < self.atlas_fill {
            self.layout = None;
            self.glow.atlas = None;
            self.glow.lines.clear();
        }
        self.atlas_fill = fill;
        let (viewport, viewport_h) = (ctx.viewport_rect().width(), ctx.viewport_rect().height());
        let cfg_key = CfgKey {
            style: std::ptr::from_ref(f.style) as usize,
            accent: f.accent,
            sizes: [rect.width().to_bits(), viewport.to_bits(), viewport_h.to_bits(), f.own.scale.to_bits(), f.own.deco_scale.to_bits()],
            fixed_size: f.own.size.map(f32::to_bits),
            anchor: f.own.anchor.map(f32::to_bits),
            line_padding: f.own.padding.map(f32::to_bits),
            ink: f.own.ink,
            active_row: f.own.active_row,
            weight: f.own.weight,
            centered: f.centered,
            fullscreen: f.fullscreen,
            soft: f.soft,
            fonts: theme::fonts_generation(),
            font_hash: hash(&f.own.font),
            edge_fade: f.own.edge_fade.map(|[a, b]| [a.to_bits(), b.to_bits()]),
        };
        let cfg = match &self.cfg {
            Some((key, font, cfg)) if *key == cfg_key && theme::font_choice_is(font) => cfg.clone(),
            _ => {
                let mut soft = Cfg::new(f.style, f.accent, rect.width(), viewport, viewport_h, f.centered, &f.own, f.fullscreen);
                if f.soft {
                    soft.soften_neighbors();
                }
                let cfg = Arc::new(soft);
                self.cfg = Some((cfg_key, theme::font_choice(), cfg.clone()));
                cfg
            }
        };
        // line 自身の picture が依存するもの。view の height は含まれない: それは lines を移動させるだけで、
        // resize の各 step ごとに line ごとの新しい blurred image が積み上がった。
        let image_key = hash((f.key, rect.width().round() as i32, (cfg.size.to_bits(), cfg.deco_scale.to_bits()), (cfg.padding.to_bits(), cfg.max_scale().to_bits(), cfg.centered, cfg.ink.map(|c| c.to_array())), &cfg.font, (cfg.weight as u8, cfg.bg_weight as u8), cfg.spacing.to_bits(), cfg.line_height.to_bits(), (cfg.agent_align as u8, cfg.wave.on), theme::fonts_generation()));
        // mini card の lyrics area は、その chrome が slide するにつれて height が変わる。soft mode では
        // view は単に歌われている line を centre に置くため、height はその layout の一部ではない:
        // slide の各 step ごとに lines を再構築すると、それらは jitter するだけだった。
        let layout_key = hash((image_key, if f.soft { 0 } else { rect.height().round() as i32 }, cfg.target_ratio.to_bits()));
        if self.layout.as_ref().is_none_or(|l| l.key != layout_key) {
            self.relayout(ui, &cfg, &f, layout_key, rect);
        }
        let layout = self.layout.as_ref().unwrap();
        let richsync = layout.richsync;
        // credits ではない lines。
        let lines_n = layout.blocks.iter().filter(|b| b.line.is_some()).count();

        // Clock: 拡張機能は media time よりこれだけ先の lyrics を表示する。
        let t = f.t + if richsync { RICHSYNC_OFFSET } else { LINE_OFFSET };
        // Paused (または resumed 直後) では wall clock のみが進む: song の time のみが jump したことを示す。
        let drift = if f.playing && self.last_playing { t - self.last_t - (f.now - self.last_wall) } else { t - self.last_t };
        let jumped = drift.abs() > TIME_JUMP || self.last_wall == 0.0;
        self.last_playing = f.playing;
        self.last_t = t;
        self.last_wall = f.now;

        // ---- selection と exits (tickView の line ごとの loop)
        let early = if f.playing { 2.0 } else { 0.0 };
        let mut animating = false;
        let mut active_h = 0.0;
        for i in 0..lines_n {
            let b = &layout.blocks[i];
            let next = layout.blocks.get(i + 1).filter(|n| n.line.is_some()).map_or(f64::INFINITY, |n| n.start);
            let end = next.max(b.start + b.dur + 0.05);
            let st = &mut self.states[i];
            let selected = t + early >= b.start && t < end;
            if selected && !st.selected {
                st.selected = true;
                st.exit = None;
            } else if !selected && st.selected {
                st.selected = false;
                let stale = end + FADE_OUT + 0.05;
                st.exit = if (f.playing || jumped) && t <= stale { Some(f.now) } else { None };
                st.exit_t = t;
            } else if !selected && jumped {
                st.exit = None;
            }
            if st.exit.is_some_and(|e| f.now - e > (cfg.exit_fade.0 + cfg.exit_fade.1).max(cfg.scale_secs).max(cfg.line_exit.map_or(0.0, |x| x[1] as f64))) {
                st.exit = None;
            }
            animating |= st.exit.is_some();
        }

        // ---- scrolling
        let view_h = rect.height();
        if f.soft {
            // 歌われている line は view の centre に留まる: height の変化は
            // その centre をその半分だけ移動させるため、scroll も同じ半分だけ移動する。
            if self.scroll_set && self.soft_h > 0.0 {
                let d = view_h - self.soft_h;
                if d.abs() > 0.01 {
                    self.scroll_top -= d * 0.5;
                }
            }
            self.soft_h = view_h;
        } else {
            self.soft_h = 0.0;
        }
        let scroll_time = t + cfg.scroll_offset;
        let user = f.now < self.user_until;
        let mut active: Vec<usize> = Vec::new();
        // reader scrolling を離れると (button、または timeout)、今すぐ current line へ戻る。
        let mut new_lyric = jumped || (self.was_user && !user);
        self.was_user = user;
        for i in 0..lines_n {
            let b = &layout.blocks[i];
            let next = layout.blocks.get(i + 1).filter(|n| n.line.is_some()).map_or(f64::INFINITY, |n| n.start);
            if scroll_time >= b.start - cfg.early_scroll && (scroll_time < next || scroll_time < b.start + b.dur) {
                active.push(i);
                if !self.last_scroll.contains(&i) && scroll_time >= b.start {
                    new_lyric = true;
                }
            }
        }
        let active_real = !active.is_empty();
        let last_sung = (0..lines_n).rev().find(|&i| !layout.blocks[i].instrumental);
        let credits = layout.blocks.iter().position(|b| b.credits.is_some());
        let credits_focused = credits.is_some() && last_sung.is_some_and(|i| scroll_time >= layout.blocks[i].start + layout.blocks[i].dur);
        if credits_focused != self.credits_focused {
            self.credits_focused = credits_focused;
            new_lyric = true;
        }
        // その line の中で歌唱がどれだけ進んだか: 最新の sung word の row、または
        // line-synced line では、その time が進んだ分。
        let line_h = cfg.line_h();
        let row_y = |i: usize| -> Option<f32> {
            let b = &layout.blocks[i];
            if scroll_time < b.start {
                return None;
            }
            let mut timed = b.words.iter().filter(|w| !w.line_synced && !w.bg).peekable();
            Some(if timed.peek().is_none() {
                b.height * ((scroll_time - b.start) / b.dur.max(0.001)).clamp(0.0, 1.0) as f32
            } else {
                timed.filter(|w| w.start <= scroll_time).map(|w| w.pos.y).fold(0.0, f32::max)
            })
        };
        // view より背の高い line は、歌唱に合わせて page down する。
        let sung_y = |i: usize| -> Option<f32> {
            let b = &layout.blocks[i];
            if b.height <= view_h { None } else { row_y(i) }
        };
        // pill は sung row に追従し、active な部分がその 1 line window の
        // 中央に留まる。より大きな views は line 全体を centred に保つ。
        let follow_line = if f.own.follow { active.iter().copied().rev().find(|&i| layout.blocks[i].start <= scroll_time) } else { None };
        let page = if let Some(i) = follow_line {
            row_y(i).map(|y| (i, (y / line_h) as i32))
        } else {
            active.last().and_then(|&i| sung_y(i).map(|y| (i, (y / line_h) as i32)))
        };
        if page != self.page {
            self.page = page;
            new_lyric |= page.is_some();
        }
        let pos = |i: usize| layout.pad_top + layout.blocks[i].top;
        let max_scroll = (layout.content_h - view_h).max(0.0);
        // mini card は renderer に歌われている line のみを与える: theme が multi-line view に使う
        // anchor が何であれ、正確に中央に置く。
        let single = f.soft && lines_n == 1 && !credits_focused;
        if single {
            let b = &layout.blocks[0];
            let centre = layout.pad_top + b.top + b.height / 2.0;
            self.scroll_top = centre - view_h / 2.0;
            self.scroll_set = true;
            self.scrolls.clear();
            self.coast = 0.0;
            self.user_until = 0.0;
            self.last_scroll = active.clone();
        } else if !user && (new_lyric || !self.scroll_set) && lines_n > 0 {
            if active.is_empty() {
                active.push(0);
            }
            let offset = view_h * cfg.target_ratio;
            let last = *active.last().unwrap();
            let sung: Vec<usize> = active.iter().copied().enumerate().filter(|&(k, i)| scroll_time < layout.blocks[i].start + layout.blocks[i].dur - ENDING_THRESHOLD || k == active.len() - 1).map(|(_, i)| i).collect();
            let anchor = sung
                .iter()
                .rev()
                .find(|&&i| layout.blocks[i].start <= scroll_time && scroll_time < layout.blocks[i].start + layout.blocks[i].dur)
                .or_else(|| sung.iter().rev().find(|&&i| layout.blocks[i].start <= scroll_time))
                .copied()
                .unwrap_or(sung[0]);
            // `computeActiveLinesScrollTop`
            let (first, lastl) = (sung[0], *sung.last().unwrap());
            let centre = sung.iter().map(|&i| pos(i) + layout.blocks[i].height / 2.0).sum::<f32>() / sung.len() as f32;
            let h = |i: usize| layout.blocks[i].height;
            let mut top = centre - offset;
            top = top.max(pos(lastl) + h(lastl) - view_h);
            top = top.min(pos(lastl)).min(pos(first));
            top = top.max(pos(anchor) + h(anchor) - view_h);
            top = top.min(pos(anchor));
            if let Some(y) = sung_y(anchor) {
                // 歌われている row と、その次の row を view 内に保つ。
                top = top.max(pos(anchor) + y + line_h * 2.0 - view_h);
            }
            if credits_focused && let (Some(c), Some(ls)) = (credits, last_sung) {
                top = (pos(c) + h(c) / 2.0 - offset).min(pos(ls));
            }
            let top = if let Some(i) = follow_line {
                // pill: line が進むにつれて、歌われている row を中央に保つ。
                row_y(i).map_or(centre - offset, |y| pos(i) + y + line_h * 0.5 - offset)
            } else if f.soft && credits_focused && let Some(c) = credits {
                // mini card は song が歌い終わると、その band を credits へ開く: それらを centre に置く。
                pos(c) + h(c) / 2.0 - offset
            } else if f.soft || f.own.anchor.is_some() {
                // mini card と pill: 通常の view が lyrics の edge で止まる、最初または最後の
                // line であっても、歌われている line を centre に置く。
                centre - offset
            } else {
                top.clamp(0.0, max_scroll)
            };
            if !self.scroll_set {
                self.scroll_top = top;
                self.scroll_set = true;
            } else if (top - self.scroll_top).abs() > 2.0 {
                self.scrolls.push(ScrollAnim { start: f.now, delta: top - self.scroll_top, active: last });
                self.scroll_top = top;
            }
            self.last_scroll = active.clone();
        }

        // Reader scrolling。
        let hovered = ui.rect_contains_pointer(rect);
        let mut wheel = if hovered && !single { ui.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
        // scroll area が取るのと同様にここで取るため、その下のものは scroll せず、
        // middle-click autoscroll はこれが scroll することを認識する。
        if wheel != 0.0 && max_scroll > 0.0 {
            ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
        }
        // 指もそれらを drag し、egui の scroll areas が許すように、flick は coast し続ける。
        // lines の下。それらは taps のみを取る: tap は依然としてその line へ jump する。
        if !single && ui.input(|i| i.has_touch_screen()) {
            let drag = ui.interact(rect, ui.scope_id().with("lyr-drag"), egui::Sense::DRAG);
            if drag.dragged() {
                wheel += ui.input(|i| i.pointer.delta().y);
                self.coast = 0.0;
            }
            if drag.drag_stopped() {
                self.coast = ui.input(|i| i.pointer.velocity().y).clamp(-6000.0, 6000.0);
            }
        }
        if !single && self.coast != 0.0 {
            let dt = ui.input(|i| i.stable_dt).min(0.1);
            wheel += self.coast * dt;
            // scroll area の coast のように、約 1 秒で減速して止まる。
            self.coast *= (1.0 - 3.0 * dt).max(0.0);
            if self.coast.abs() < 20.0 || self.scroll_top - wheel <= 0.0 || self.scroll_top - wheel >= max_scroll {
                self.coast = 0.0;
            }
            animating = true;
        }
        // 見えないほど小さい nudge のためではない。autoscroll がこれが scroll するか尋ねる場合: それは
        // 上で取られており、lines はそのままである (end を過ぎた centred credits も同様)。
        if wheel != 0.0 && !super::autoscroll::probing(ui.ctx()) {
            self.scroll_top = (self.scroll_top - wheel).clamp(0.0, max_scroll);
            self.user_until = f.now + USER_SCROLL_RESUME;
            self.scrolls.clear();
        }
        let user = f.now < self.user_until;

        // Scroll animations: line ごとに、元の位置から eased。
        self.scrolls.retain(|a| f.now - a.start < 2.0);
        animating |= !self.scrolls.is_empty();
        for s in &mut self.shifts {
            s.retain(|a| f.now - a.start < DECO_ENTRY);
            animating |= !s.is_empty();
        }

        // ---- paint
        let painter = ui.painter_at(rect);
        let origin_y = rect.top() - self.scroll_top + layout.pad_top;
        let x0 = rect.left() + cfg.pad.0;
        let line_w = rect.width() - cfg.pad.0 - cfg.pad.1;
        let atlas = ctx.fonts(|fv| fv.font_image_size());
        let ppp = ctx.pixels_per_point();
        let mut seek = None;
        let first_active = active.first().copied().filter(|_| active_real);
        // 最新の歌われている line: `active` は scrolling のため song より先行する。
        let last_sung_now = (0..lines_n).rev().find(|&k| self.states[k].selected && t >= layout.blocks[k].start);
        let mut glow_work: Vec<GlowJob> = Vec::new();
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p));

        for o in &f.style.column_overlays {
            super::shell::overlay_light(&painter, rect, o, f.accent);
        }
        // ここからは、`fade_edges` が dim するもの: その下の overlays ではなく lines。
        let first_shape = ctx.graphics(|g| g.get(painter.layer_id()).map_or(ShapeIdx(0), |l| l.next_idx()));
        let scroll_ease = if f.quick_scroll { SCROLL_EASE } else { cfg.scroll_ease };
        for (i, b) in layout.blocks.iter().enumerate() {
            let mut dy = 0.0;
            for a in &self.scrolls {
                let rel = i as isize - a.active as isize;
                let d = match cfg.scroll_curve {
                    _ if f.quick_scroll => scroll_duration(rel, a.delta),
                    Some(curve) => curve_duration(rel, a.delta, curve),
                    None => scroll_duration(rel, a.delta) + cfg.scroll_secs - 0.75,
                };
                let p = ((f.now - a.start) / d.max(0.01)).clamp(0.0, 1.0) as f32;
                dy += a.delta * (1.0 - scroll_ease.at(p));
            }
            if let Some(shifts) = self.shifts.get(i) {
                for s in shifts {
                    let p = ((f.now - s.start) / DECO_ENTRY).clamp(0.0, 1.0) as f32;
                    dy += s.delta * (1.0 - DECO_EASE.at(p));
                }
            }
            let top = origin_y + b.top + dy;
            if top > rect.bottom() + 40.0 || top + b.height < rect.top() - 40.0 {
                continue;
            }
            let block_rect = Rect::from_min_size(pos2(x0, top), vec2(line_w, b.height));
            let content = pos2(x0 + cfg.size * 0.25, top);

            if let Some((text, font)) = &b.credits {
                let focus = usize::from(credits_focused);
                let theme_a = cfg.credits_alpha[focus];
                // theme は songwriters を隠せるが、Unison の credit は決して隠せない: それは既定 theme と同様に dim する。
                let a = match (theme_a < 0.0, &f.lyrics.unison) {
                    (false, _) => theme_a,
                    (true, Some(_)) => [0.2, 0.85][focus],
                    (true, None) => continue,
                };
                let a = theme::anim_song(&ctx, ("lyr-credits", f.key), a, 0.35);
                // mini card 自身の ink (light card 上の black)。他の場所ではすべて white。
                let ink = cfg.ink.unwrap_or(Color32::WHITE);
                let color = theme::with_alpha(ink, a);
                let o = transform_origin(block_rect, b.align, content.x);
                let wrap = line_w - cfg.size * 0.5;
                let xf = Xf { origin: o, scale: cfg.scale, content };
                let mut y = cfg.padding + cfg.credits_margin;
                if !text.is_empty() && theme_a >= 0.0 {
                    let g = ctx.fonts_mut(|fv| deco_galley(fv, text.clone(), font.clone(), wrap, b.align));
                    let at_x = if b.align == Align::Center { (wrap - g.size().x).max(0.0) * 0.5 } else { 0.0 };
                    paint_galley(&painter, &g, pos2(at_x, y), &xf, color, atlas);
                    y += g.size().y + credit_gap(text, font);
                }
                if let Some(c) = &f.lyrics.unison {
                    let (parts, _) = ctx.fonts_mut(|fv| unison_credit(fv, c, font, wrap, b.align));
                    for (n, (g, at, url)) in parts.iter().enumerate() {
                        let at = pos2(at.x, y + at.y);
                        let dim = theme::with_alpha(ink, a * UNISON_DIM);
                        let r = xf.rect(Rect::from_min_size(at, g.size())).intersect(rect);
                        let Some(url) = url.as_ref().filter(|_| r.is_positive()) else {
                            paint_galley(&painter, g, at, &xf, dim, atlas);
                            continue;
                        };
                        let resp = ui.interact(r, ui.scope_id().with(("lyr-unison", f.key, n)), egui::Sense::click());
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, g.text()));
                        paint_galley(&painter, g, at, &xf, if resp.hovered() { color } else { dim }, atlas);
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            let base = at.y + g.size().y;
                            painter.line_segment([xf.point(pos2(at.x, base)), xf.point(pos2(at.x + g.size().x, base))], egui::Stroke::new(1.0, color));
                        }
                        if resp.clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                }
                continue;
            }
            let li = b.line.unwrap();
            let hovered = pointer.is_some_and(|p| block_rect.contains(p));
            let st = self.states[i];
            let sung_now = st.selected && t >= b.start;

            // themes の `.blyrics--active` rules と同様に、state による line 全体の opacity と blur。
            let on = sung_now;
            if on {
                active_h = b.height;
            }
            let (past_t, up_t) = if richsync { (&cfg.past, &cfg.upcoming) } else { (&cfg.past_lines, &cfg.upcoming_lines) };
            let is_past = match first_active {
                Some(a) => i < a,
                None => lines_n > 0 && t >= layout.blocks[0].start,
            };
            let line_timed = !richsync;
            let pre = cfg.pre_sharp > 0.0 && !on && t < b.start && t >= b.start - cfg.pre_sharp;
            let target = if on {
                (if line_timed { cfg.active_op_lines } else { 1.0 }, 0.0)
            } else if (hovered && cfg.hover_reveal) || pre {
                (1.0, 0.0)
            } else if user || (cfg.panel_reveal && pointer.is_some_and(|p| rect.contains(p))) {
                (cfg.scroll_opacity, 0.0)
            } else {
                match (first_active, last_sung_now) {
                    (Some(a), _) if i < a => ladder(past_t, a - i),
                    (_, Some(l)) if i > l => ladder(up_t, i - l),
                    (None, _) if is_past => ladder(past_t, lines_n.saturating_sub(i)),
                    // まだ何も歌われていない。ただし view は既にそこへ scrolling している可能性がある。
                    (_, None) => ladder(up_t, i + 1),
                    _ => (1.0, 0.0),
                }
            };
            // hover された line の opacity のみ: その blur はそのまま。
            let target = match cfg.hover_op {
                Some(o) if hovered && !on => (o, target.1),
                _ => target,
            };
            let line_s = b.dur as f32;
            let (op_t, blur_t) = if hovered && cfg.hover_reveal {
                // `:hover { transition: all 0.3s ease }`
                ((0.3, 0.0), (0.3, 0.0))
            } else {
                let timing = |x: Timing| ((line_s * x.frac + x.secs) as f64, x.delay as f64);
                // theme は、lines が active になる timing と past になる timing を独自に設定する場合がある。
                let (o, b) = if on {
                    (cfg.active_op_t, cfg.active_blur_t)
                } else if is_past {
                    (cfg.past_op_t, cfg.past_blur_t)
                } else {
                    (None, None)
                };
                match cfg.scroll_t.filter(|_| user) {
                    Some(x) => (timing(cfg.scroll_op_t.unwrap_or(x)), timing(x)),
                    None => (timing(o.unwrap_or(cfg.opacity_t)), timing(b.unwrap_or(cfg.blur_t))),
                }
            };
            let s = &mut self.states[i];
            s.opacity.set(target.0, f.now, op_t.0, op_t.1, cfg.line_ease);
            // Lit words とその fade は sharp にのみ描画される: それらが終わると line は blur する。
            s.blur.set(if st.exit.is_some() { 0.0 } else { target.1 }, f.now, blur_t.0, blur_t.1, cfg.line_ease);
            animating |= s.opacity.moving(f.now) || s.blur.moving(f.now);
            let (opacity, blur) = (s.opacity.value(f.now), s.blur.value(f.now));
            let blur = match cfg.blur_from {
                Some(from) if sung_now && t < b.start + blur_t.0.max(0.01) => {
                    animating |= f.playing;
                    lerp(from, 0.0, EASE.at(((t - b.start) / blur_t.0.max(0.01)) as f32))
                }
                _ => blur,
            };
            // view の edges に向けて fade out する。
            let edge_y = top + b.height * 0.5;
            let opacity = opacity
                * if cfg.edge_fade[0] > 0.0 { ((edge_y - rect.top()) / (rect.height() * cfg.edge_fade[0])).clamp(0.0, 1.0) } else { 1.0 }
                * if cfg.edge_fade[1] > 0.0 { ((rect.bottom() - edge_y) / (rect.height() * cfg.edge_fade[1])).clamp(0.0, 1.0) } else { 1.0 };
            let dim = match (cfg.reveal_dim, cfg.past_dim) {
                _ if hovered && !on && cfg.hover_dim.is_some() => cfg.hover_dim.unwrap_or(cfg.dim_alpha),
                _ if hovered && on && cfg.hover_unsung.is_some() => cfg.hover_unsung.unwrap_or(cfg.dim_alpha),
                (Some(d), _) if user || hovered || (cfg.panel_reveal && pointer.is_some_and(|p| rect.contains(p))) => d,
                (_, Some(d)) if is_past && !on => d,
                _ => cfg.dim_alpha,
            };
            let dim_tint = match cfg.past_color {
                Some(c) if is_past && !on => c,
                _ => b.colors.1,
            };
            let rest_sat = match (cfg.saturate_far, first_active) {
                (Some(far), Some(a)) => lerp(cfg.rest_saturate, far, ((a.abs_diff(i).max(1) - 1) as f32 / 3.0).min(1.0)),
                _ => cfg.rest_saturate,
            };
            let dim_tint = if rest_sat < 1.0 && !on { desaturate(dim_tint, rest_sat) } else { dim_tint };

            // Line scale: rest では 0.95、sung では 1 (開始時に enter、終了時に exit)。
            // 歌われていない lines に対する theme の hover scale。
            let mut scale = cfg.scale;
            if st.selected && t >= b.start {
                scale = lerp(cfg.scale, cfg.active_scale, cfg.scale_ease.at(((t - b.start) / cfg.scale_secs) as f32));
            } else if let Some(e) = st.exit {
                scale = lerp(cfg.active_scale, cfg.scale, cfg.scale_exit_ease.at(((f.now - e) / cfg.scale_secs) as f32));
            } else if let Some(h) = cfg.hover_scale {
                let k = theme::anim_bool(&ctx, ("lyr-hover", i), hovered, 0.3);
                scale = lerp(cfg.scale, h, EASE.at(k));
            } else if let Some(ss) = cfg.scroll_scale.filter(|_| user) {
                scale = ss;
            }
            if st.selected && t >= b.start && t < b.start + cfg.scale_secs {
                animating |= f.playing;
            }
            let origin = transform_origin(block_rect, b.align, content.x);
            // 歌われた line が slide して離れる。
            let content = match (cfg.line_exit, st.exit) {
                (Some([rem, secs]), Some(e)) => content + vec2(if cfg.exit_by_side && b.align == Align::Right { -rem } else { rem } * cfg.rem() * EASE.at(((f.now - e) / secs.max(0.01) as f64) as f32), 0.0),
                _ => content,
            };
            // active になる line が slide in する。他の singers のものは反対側から。
            let content = match cfg.line_enter {
                Some([rem, secs]) if st.selected && t >= b.start && t < b.start + secs as f64 => {
                    animating |= f.playing;
                    let k = 1.0 - EASE.at(((t - b.start) / secs.max(0.01) as f64) as f32);
                    let side = if b.align == Align::Right { 1.0 } else { -1.0 };
                    content + vec2(side * rem * cfg.rem() * k, 0.0)
                }
                _ => content,
            };
            let xf = Xf { origin, scale, content };
            if let Some([a, r]) = cfg.hover_box {
                let k = theme::anim_bool(&ctx, ("lyr-hover-box", i), hovered && !on, 0.2);
                if k > 0.0 {
                    let radius = r * cfg.rem() / 10.0;
                    let mut boxed = block_rect.shrink2(vec2(0.0, cfg.padding * 0.4));
                    if let Some([from, secs]) = cfg.hover_box_pop {
                        let pop = theme::anim_bool_timed(&ctx, ("lyr-hover-pop", i), hovered && !on, secs);
                        boxed = Rect::from_center_size(boxed.center(), boxed.size() * lerp(from, 1.0, Bezier(0.34, 1.56, 0.64, 1.0).at(pop)));
                    }
                    painter.rect_filled(boxed, radius, theme::glass(a * k));
                    if cfg.hover_box_line > 0.0 {
                        painter.rect_stroke(boxed, radius, egui::Stroke::new(1.0, theme::glass(cfg.hover_box_line * k)), egui::StrokeKind::Inside);
                    }
                }
            }
            if on && !b.instrumental {
                let px = cfg.rem() / 10.0;
                if let Some([a, bleed]) = cfg.aura {
                    let whole = block_rect.expand2(vec2(bleed * px, bleed * 0.4 * px));
                    if cfg.aura_colors.is_empty() {
                        painter.add(aura_mesh(whole, theme::with_alpha(cfg.active, a * opacity)));
                    } else {
                        // 各 colour の soft な pools が、line に沿って重なる。
                        let n = cfg.aura_colors.len() as f32;
                        for (k, c) in cfg.aura_colors.iter().enumerate() {
                            let w = whole.width() * 1.5 / n;
                            let x = whole.left() + whole.width() * k as f32 / n - whole.width() * 0.1;
                            painter.add(aura_mesh(Rect::from_min_size(pos2(x, whole.top()), vec2(w, whole.height())), theme::with_alpha(*c, a * opacity)));
                        }
                    }
                }
                if let Some([w, h, a, left]) = cfg.marker {
                    paint_marker(&painter, &cfg, pos2(block_rect.left() - left * px, block_rect.center().y), vec2(w, h) * px, a * opacity, b.align == Align::Right);
                }
            } else if hovered && cfg.marker_hover > 0.0 && !b.instrumental
                && let Some([w, h, _, left]) = cfg.marker
            {
                let px = cfg.rem() / 10.0;
                paint_marker(&painter, &cfg, pos2(block_rect.left() - left * px, block_rect.center().y), vec2(w, h) * px, cfg.marker_hover * opacity, b.align == Align::Right);
            }
            // line 全体自身の glow。その words の下にあり、line の soft な copy で、1 回作られる。
            let line_glow = if hovered && cfg.hover_glow.is_some() && (on || !cfg.hover_glow_sung) { cfg.hover_glow } else if on { cfg.active_glow } else { None };
            // line が glow を止めると fade out するため、それらの frames でも求められる。pointer のみが
            // lit した glow は Animation speed に従い、in も out も同様。sung line のものは song の pace を保つ。
            let k = if cfg.active_glow.is_some() || cfg.hover_glow.is_some() {
                let pointer_lit = ctx.data_mut(|d| {
                    let lit = d.get_temp_mut_or(egui::Id::unique(("lyr-line-glow-pointer", i)), false);
                    if line_glow.is_some() {
                        *lit = !on;
                    }
                    *lit
                });
                let (id, lit) = (("lyr-line-glow", i), line_glow.is_some());
                if pointer_lit { theme::anim_bool(&ctx, id, lit, 0.3) } else { theme::anim_bool_song(&ctx, id, lit, 0.3) }
            } else {
                0.0
            };
            if let Some([radius, a]) = line_glow.or(cfg.active_glow).or(cfg.hover_glow).filter(|_| k > 0.0 && !b.instrumental && blur <= 0.05) {
                let colors: &[Color32] = if (on || line_glow.is_none()) && !cfg.active_glow_colors.is_empty() { &cfg.active_glow_colors } else { std::slice::from_ref(&cfg.glow) };
                for (ci, c) in colors.iter().enumerate() {
                    let r = ((radius * cfg.rem() / 10.0 * (1.0 + ci as f32) * 4.0).round() / 4.0).max(1.0);
                    let key = (hash((image_key, ppp.to_bits())) ^ 0x6c69_6e65, i * 8 + ci);
                    // line の words は、その image を作らなければならないときにのみ集められる。
                    let made = self.glow.cached_line(&ctx, key, r, scale).or_else(|| {
                        let words: Vec<(&Word, f32)> = b.words.iter().map(|w| (w, 1.0)).collect();
                        self.glow.blurred_line(&ctx, key, r, &words, &[], &[], scale, atlas, ppp)
                    });
                    if let Some((tex, rr, uv)) = made {
                        let to = xf.rect(rr);
                        let snapped = (to.min.to_vec2() * ppp).round() / ppp;
                        painter.image(tex, to.translate(snapped - to.min.to_vec2()), uv, theme::with_alpha(*c, a * k * opacity / colors.len() as f32 * 2.0));
                    }
                }
            }

            if b.instrumental {
                let em = cfg.inst_em();
                // note の middle は edge から 1/3 em (`paint_instrumental` を参照)。
                let inset = if cfg.instrumental == Instrumental::Note { em / 3.0 } else { em * 0.5 };
                let ix = match b.align {
                    Align::Left => inset,
                    Align::Right => line_w - cfg.size * 0.5 - inset,
                    Align::Center => (line_w - cfg.size * 0.5) * 0.5,
                };
                let at = pos2(ix, cfg.padding + cfg.line_h() * 0.5);
                if let Some(a) = cfg.inst_chip {
                    let c = xf.point(at);
                    if let Some(g) = f.glass_chip {
                        let side = em * 1.9 * scale;
                        crate::shader::frost(&painter, Rect::from_center_size(c, Vec2::splat(side)), crate::shader::Frost { look: g, radius: side / 2.0, opacity, fade: 0.0 });
                    }
                    painter.circle_filled(c, em * 0.95 * scale, theme::glass(a * opacity));
                    painter.circle_stroke(c, em * 0.95 * scale, egui::Stroke::new(1.0, theme::glass(a * opacity)));
                }
                // 自身の middle を中心に breathing する。
                let bxf = match cfg.breathe.filter(|_| on) {
                    Some([lo, hi, secs]) => {
                        animating |= f.playing;
                        let k = lerp(lo, hi, 0.5 - 0.5 * (f.now as f32 * std::f32::consts::TAU / secs.max(0.1)).cos());
                        let c = xf.point(at);
                        Xf { origin: pos2(c.x + (xf.origin.x - c.x) * k, c.y + (xf.origin.y - c.y) * k), scale: scale * k, content }
                    }
                    None => xf,
                };
                animating |= paint_instrumental(&painter, &mut self.glow, &ctx, &cfg, b, &bxf, t, f.now, st, dim * opacity, line_w - cfg.size * 0.5) && (f.playing || st.exit.is_some());
            } else {
                // 歌われている line は、その blurred copy が clear になるにつれて、その上に sharp に入る: copy は
                // lit な words を表示できず、blur がなくなるとそれらがすべて一度に現れてしまう。
                let sharp = if blur <= 0.05 {
                    1.0
                } else if on {
                    // blur され得る最大に対して: 次の line として、最後の line として、または theme 自身の start として。
                    let from = [cfg.blur_from, up_t.first().map(|u| u[1]), past_t.first().map(|u| u[1])].into_iter().flatten().fold(0.05, f32::max);
                    1.0 - (blur / from).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if blur > 0.05 {
                    // `filter: blur()` を line 全体に適用: その text、romanization と translation。
                    let r = (blur * 4.0).round() / 4.0;
                    // line が sharp になると、ここから entrance なしで表示される。
                    for d in &b.decos {
                        self.deco_born.entry(d.id).or_insert(f.now - 10.0);
                    }
                    // `blurred_line` が check する radius と scale 以外で image が示すもの: line の
                    // wrap と text size、および steps でそれに bake された alpha。
                    let line_key = hash((image_key, ((dim * 64.0).round() / 64.0).to_bits(), ppp.to_bits()));
                    // image に入るものは、作らなければならないときにのみ集められる。
                    let made = self.glow.cached_line(&ctx, (line_key, i), r, scale).or_else(|| {
                        let deco_words: Vec<(&Word, f32)> = b
                            .decos
                            .iter()
                            .flat_map(|d| match &d.body {
                                DecoBody::Timed { words, .. } => words.iter().map(|w| (w, dim)).collect::<Vec<_>>(),
                                DecoBody::Text(..) => vec![],
                            })
                            .collect();
                        let texts: Vec<(Arc<Galley>, Pos2, f32)> = b
                            .decos
                            .iter()
                            .filter_map(|d| match &d.body {
                                DecoBody::Text(text, font) => {
                                    let g = ctx.fonts_mut(|fv| deco_galley(fv, text.clone(), font.clone(), d.wrap, b.align));
                                    let pad = if d.roman { vec2(cfg.deco_rem() * 0.75 + 1.0, cfg.deco_rem() * 0.25 + 1.0) } else { Vec2::ZERO };
                                    Some((g, d.rect.min + pad, DECO_ALPHA))
                                }
                                DecoBody::Timed { .. } => None,
                            })
                            .collect();
                        let words: Vec<(&Word, f32)> = b.words.iter().map(|w| (w, if w.bg { dim * cfg.bg_alpha } else { dim })).chain(deco_words).collect();
                        // romanization pill は line の一部であるため、それとともに blur される。
                        let pills: Vec<(Rect, f32)> = b.decos.iter().filter(|d| d.pill).map(|d| (d.rect, cfg.deco_rem())).collect();
                        self.glow.blurred_line(&ctx, (line_key, i), r, &words, &texts, &pills, scale, atlas, ppp)
                    });
                    if let Some((tex, rr, uv)) = made {
                        // line の scale で rendered される。screen pixels に 1:1 で landing するよう snapped される。
                        let to = xf.rect(rr);
                        let snapped = (to.min.to_vec2() * ppp).round() / ppp;
                        painter.image(tex, to.translate(snapped - to.min.to_vec2()), uv, theme::with_alpha(dim_tint, opacity * (1.0 - sharp)));
                    }
                    animating |= st.exit.is_some();
                }
                if sharp > 0.0 {
                    let opacity = opacity * sharp;
                    let mut lit = LitState::new(&cfg, st, t, f.now, sung_now || st.selected, b.start);
                    if let Some(c) = f.lyrics.lines[li].agent.as_deref().and_then(|a| a.strip_prefix('v')?.parse::<usize>().ok()).and_then(|n| cfg.agent_glow.get(n.checked_sub(1)?)) {
                        lit.glow = *c;
                    }
                    let tints = (b.colors.0, dim_tint);
                    paint_words(&painter, &ctx, &cfg, &b.words, &b.groups, &xf, &lit, dim, opacity, tints, atlas, &mut glow_work, (f.key, i, 0));
                    for (k, d) in b.decos.iter().enumerate() {
                        let born = *self.deco_born.entry(d.id).or_insert(f.now);
                        let enter = ((f.now - born) / DECO_ENTRY).clamp(0.0, 1.0) as f32;
                        let e = DECO_EASE.at(enter);
                        if enter < 1.0 {
                            animating = true;
                        }
                        // `blyrics-decoration-in`: 0.4em 上から fade in する。
                        let font_size = match &d.body {
                            DecoBody::Text(_, f) => f.size,
                            DecoBody::Timed { words, .. } => words.first().map_or(cfg.deco_rem() * 1.6, |w| w.font.size),
                        };
                        let dxf = Xf { content: xf.content + vec2(0.0, -0.4 * font_size * (1.0 - e)), ..xf };
                        // Unsung words の alpha は、歌われていない lines でのみ decoration を隠す。
                        let a = e * opacity * if on { 1.0 } else { (dim / 0.05).min(1.0) };
                        if d.pill {
                            let r = dxf.rect(d.rect);
                            let radius = (cfg.deco_rem() * scale).min(255.0) as u8;
                            painter.rect(r, radius, theme::with_alpha(Color32::WHITE, 0.05 * a), egui::Stroke::new(1.0, theme::with_alpha(Color32::WHITE, 0.1 * a)), egui::StrokeKind::Inside);
                        }
                        match &d.body {
                            DecoBody::Timed { words, groups } => {
                                paint_words(&painter, &ctx, &cfg, words, groups, &dxf, &lit, dim, a, tints, atlas, &mut glow_work, (f.key, i, k as u32 + 1));
                            }
                            DecoBody::Text(text, font) => {
                                let g = ctx.fonts_mut(|fv| deco_galley(fv, text.clone(), font.clone(), d.wrap, b.align));
                                let pad = if d.roman { vec2(cfg.deco_rem() * 0.75 + 1.0, cfg.deco_rem() * 0.25 + 1.0) } else { Vec2::ZERO };
                                // `--blyrics-translated-color`。line の transform を通して描画され、
                                // layout された 1 つの size で描画される。
                                paint_galley(&painter, &g, d.rect.min + pad, &dxf, theme::with_alpha(Color32::WHITE, DECO_ALPHA * a), atlas);
                            }
                        }
                    }
                    animating |= lit.animating(b, t) && (f.playing || lit.exit.is_some());
                }
            }

            // line を click してそこへ seek する (拡張機能は line の time へ seek する)。
            let hit = block_rect.intersect(rect);
            if hit.is_positive() {
                let resp = ui.interact(hit, ui.scope_id().with(("lyr-line", f.key, i)), egui::Sense::click());
                if resp.clicked() && f.lyrics.sync != Sync::None {
                    seek = Some(f.lyrics.lines[li].start as f64 / 1000.0);
                }
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        }
        // 最後の line が歌われると、credits block が 1 line mini views が開くべきものになる:
        // そうでなければ songwriters と Unison credit が clipped される。
        if credits_focused && let Some(c) = credits {
            active_h = layout.blocks[c].height;
        }
        // Glows (lit text の drop-shadows) は painting 中に queue された。それらが属する lit text の
        // 下に、記録された positions に insert して描画する。
        self.glow.finish(&ctx, &painter, glow_work, atlas, ppp);
        fade_edges(&ctx, painter.layer_id(), first_shape, rect, cfg.size);
        Out { seek, animating, user_scrolling: user, active_h }
    }

    fn relayout(&mut self, ui: &mut egui::Ui, cfg: &Cfg, f: &Frame, key: u64, rect: Rect) {
        let width = rect.width() - cfg.pad.0 - cfg.pad.1;
        let lyrics = f.lyrics;
        let mut blocks: Vec<Block> = ui.ctx().fonts_mut(|fonts| {
            lyrics
                .lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let agent = if l.instrumental { nearest_agent(lyrics, i) } else { l.agent.clone() };
                    let roman = f.roman.get(i).and_then(|r| r.as_ref()).map(|r| match r {
                        Roman::Timed(p, t) => Roman::Timed(p, t),
                        Roman::Text(t) => Roman::Text(t),
                    });
                    let trans = f.trans.get(i).copied().flatten();
                    build_block(fonts, cfg, l, i, width, roman, trans, agent.as_deref())
                })
                .collect()
        });
        if !lyrics.songwriters.is_empty() || lyrics.unison.is_some() {
            let names = &lyrics.songwriters;
            let text = match names.len() {
                0 => String::new(),
                1 => crate::tr!("player-lyrics-written-by", name = names[0].as_str()),
                n => crate::tr!("player-lyrics-written-by-several", names = names[..n - 1].join(", "), last = names[n - 1].as_str()),
            };
            let font = theme::weighted(cfg.credits_weight, (cfg.size * 0.4).max(12.0));
            let wrap = width - cfg.size * 0.5;
            let h = ui.ctx().fonts_mut(|fv| {
                let writers = if text.is_empty() { 0.0 } else { deco_galley(fv, text.clone(), font.clone(), wrap, Align::Left).size().y };
                writers + lyrics.unison.as_ref().map_or(0.0, |c| credit_gap(&text, &font) + unison_credit(fv, c, &font, wrap, Align::Left).1)
            }) + cfg.credits_margin;
            blocks.push(Block {
                line: None,
                start: 0.0,
                dur: 0.0,
                instrumental: false,
                align: if cfg.centered || cfg.credits_center { Align::Center } else { Align::Left },
                colors: (cfg.active, Color32::WHITE),
                top: 0.0,
                height: h + cfg.padding * 2.0,
                words: vec![],
                groups: vec![],
                decos: vec![],
                credits: Some((text, font)),
            });
        }
        let mut y = 0.0;
        for b in &mut blocks {
            b.top = y;
            y += b.height;
        }
        let view_h = rect.height();
        // `computeScrollPadding`
        let first_h = blocks.first().map_or(0.0, |b| b.height);
        let pad_top = (view_h * cfg.target_ratio - first_h / 2.0).max(cfg.padding_top);
        let last_centre = blocks.iter().rev().find(|b| b.line.is_some()).map(|b| b.top + b.height / 2.0);
        let last_h = blocks.iter().rev().find(|b| b.line.is_some()).map_or(0.0, |b| b.height);
        let content = y;
        let trailing = blocks.last().filter(|b| b.credits.is_some()).map_or(0.0, |b| b.height) + last_h / 2.0;
        let want = last_centre.map_or(view_h, |c| c + view_h * (1.0 - cfg.target_ratio));
        let pad_bottom = (want - content).max(view_h - content).max(view_h * (1.0 - cfg.target_ratio) - trailing).max(0.0);
        let richsync = lyrics.sync == Sync::Word;
        let same_song = self.layout.as_ref().is_some_and(|l| l.blocks.len() == blocks.len() && self.states.len() == blocks.len() && l.richsync == richsync && same_lines(l, &blocks));
        if same_song {
            // Decorations が到着した (または window が resized された): lines は新しい places へ slide し、
            // view は current line へ再び scroll する。それが今どこにあっても。
            self.last_scroll.clear();
            let old = self.layout.as_ref().unwrap();
            let now = ui.input(|i| i.time);
            self.shifts.resize_with(blocks.len(), Vec::new);
            for (i, b) in blocks.iter().enumerate() {
                let delta = (old.pad_top + old.blocks[i].top) - (pad_top + b.top);
                if delta.abs() > 0.5 && (old.width - width).abs() < 1.0 {
                    self.shifts[i].push(Shift { start: now, delta });
                }
            }
        } else {
            let glow = std::mem::take(&mut self.glow);
            *self = Self { glow, ..Default::default() };
            self.states = vec![LineState::default(); blocks.len()];
            self.shifts = vec![Vec::new(); blocks.len()];
        }
        self.layout = Some(Layout { key, width, blocks, pad_top, content_h: pad_top + content + pad_bottom, richsync });
    }
}

fn same_lines(l: &Layout, blocks: &[Block]) -> bool {
    l.blocks.iter().zip(blocks).all(|(a, b)| a.line == b.line && a.start == b.start && a.words.len() == b.words.len())
}

/// `findNearestAgent`: instrumental break は、最も近い singer の side を取る。
fn nearest_agent(l: &Lyrics, i: usize) -> Option<String> {
    l.lines[i + 1..].iter().chain(l.lines[..i].iter().rev()).find(|x| !x.instrumental && x.agent.is_some()).and_then(|x| x.agent.clone())
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// scroll における 1 line の part の duration。active line からの距離による
/// (`LINE_SCROLL_AFTER_FUNCTION` と `above` variant)。
/// line が、scroll が来る side にあるかどうか。
fn is_above(rel: isize, delta: f32) -> bool {
    let up = delta < 0.0;
    (rel < 0 && !up) || (rel > 0 && up)
}

/// theme の `scroll_curve`: 歌われている line から `rel` lines の line に対する seconds。
fn curve_duration(rel: isize, delta: f32, [above, above_log, below, below_log, below_step]: [f32; 5]) -> f64 {
    let i = rel.unsigned_abs() as f64;
    let log = (i + 1.0).ln();
    (if is_above(rel, delta) { above as f64 + log * above_log as f64 } else { below as f64 + log * below_log as f64 + i * below_step as f64 }) / 1000.0
}

fn scroll_duration(rel: isize, delta: f32) -> f64 {
    let above = is_above(rel, delta);
    let i = rel.unsigned_abs() as f64;
    if above { (750.0 + i.min(6.0) * 20.0) / 1000.0 } else { (750.0 + (i + 2.0).ln() * 80.0 + (i + 1.0) * 20.0) / 1000.0 }
}

fn transform_origin(block: Rect, align: Align, content_left: f32) -> Pos2 {
    match align {
        Align::Left => pos2(block.left(), block.center().y),
        Align::Right => pos2(block.right(), block.center().y),
        Align::Center => pos2(block.center().x.max(content_left), block.center().y),
    }
}

/// line の transform: content に対する相対 positions → screen、`origin` を中心に scaled。
#[derive(Clone, Copy)]
struct Xf {
    origin: Pos2,
    scale: f32,
    content: Pos2,
}

impl Xf {
    fn point(&self, p: Pos2) -> Pos2 {
        let s = self.content + p.to_vec2();
        self.origin + (s - self.origin) * self.scale
    }
    fn rect(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.point(r.min), self.point(r.max))
    }
}

/// Lines は view の top と bottom edges で cut off される代わりに、そこで fade out する。
/// edge zone を横切る geometry は薄い horizontal bands に slice され、各 band は
/// 自身の height で dim されるため、fade は smooth で、edge で正確に zero に達する
/// (per-vertex alpha のみでは glyph 全体で interpolate し、visible な cut が残る)。
fn fade_edges(ctx: &egui::Context, layer: egui::LayerId, from: ShapeIdx, rect: Rect, size: f32) {
    let zone = (size * 1.6).min(rect.height() * 0.15).max(1.0);
    let edge = EdgeFade { rect, zone };
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        for i in from.0..list.next_idx().0 {
            list.mutate_shape(ShapeIdx(i), |c| edge.shape(&mut c.shape));
        }
    });
}

struct EdgeFade {
    rect: Rect,
    zone: f32,
}

impl EdgeFade {
    fn k(&self, y: f32) -> f32 {
        let s = |d: f32| {
            let x = (d / self.zone).clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        s(y - self.rect.top()) * s(self.rect.bottom() - y)
    }

    fn shape(&self, shape: &mut Shape) {
        match shape {
            Shape::Mesh(m) => {
                let (top, bottom) = (self.rect.top() + self.zone, self.rect.bottom() - self.zone);
                if m.vertices.iter().any(|v| v.pos.y < top || v.pos.y > bottom) {
                    *m = Arc::new(self.mesh(m));
                }
            }
            Shape::Rect(r) => {
                let f = self.k(r.rect.center().y);
                r.fill = r.fill.gamma_multiply(f);
                r.stroke.color = r.stroke.color.gamma_multiply(f);
            }
            Shape::Text(t) => t.opacity_factor *= self.k(t.pos.y + t.galley.size().y / 2.0),
            Shape::Vec(v) => v.iter_mut().for_each(|s| self.shape(s)),
            _ => {}
        }
    }

    fn mesh(&self, m: &Mesh) -> Mesh {
        use egui::epaint::Vertex;
        const BAND: f32 = 2.0;
        let (r, z) = (self.rect, self.zone);
        let mut cuts = Vec::new();
        for (a, b) in [(r.top(), r.top() + z), (r.bottom() - z, r.bottom())] {
            let n = ((b - a) / BAND).ceil().max(1.0) as usize;
            cuts.extend((0..=n).map(|i| a + (b - a) * i as f32 / n as f32));
        }
        let lerp = |a: &Vertex, b: &Vertex, t: f32| Vertex {
            pos: a.pos + (b.pos - a.pos) * t,
            uv: a.uv + (b.uv - a.uv) * t,
            color: a.color.lerp_to_gamma(b.color, t),
        };
        // horizontal line の片側にある polygon の部分。
        let clip = |poly: &[Vertex], y: f32, keep_below: bool, kept: &mut Vec<Vertex>| {
            let inside = |v: &Vertex| if keep_below { v.pos.y >= y } else { v.pos.y <= y };
            kept.clear();
            for i in 0..poly.len() {
                let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
                if inside(a) {
                    kept.push(*a);
                }
                if inside(a) != inside(b) {
                    kept.push(lerp(a, b, (y - a.pos.y) / (b.pos.y - a.pos.y)));
                }
            }
        };
        let mut out = Mesh::with_texture(m.texture_id);
        let (mut ys, mut below, mut piece): (Vec<f32>, Vec<Vertex>, Vec<Vertex>) = (Vec::new(), Vec::new(), Vec::new());
        for tri in m.indices.as_chunks::<3>().0 {
            let poly = [m.vertices[tri[0] as usize], m.vertices[tri[1] as usize], m.vertices[tri[2] as usize]];
            let lo = poly.iter().map(|v| v.pos.y).fold(f32::INFINITY, f32::min);
            let hi = poly.iter().map(|v| v.pos.y).fold(f32::NEG_INFINITY, f32::max);
            if hi <= r.top() || lo >= r.bottom() {
                continue;
            }
            // 両方の edge zones から clear: cut または dim するものはない。
            if lo >= r.top() + z && hi <= r.bottom() - z {
                let base = out.vertices.len() as u32;
                out.vertices.extend_from_slice(&poly);
                out.indices.extend([base, base + 1, base + 2]);
                continue;
            }
            ys.clear();
            ys.push(lo.max(r.top()));
            ys.extend(cuts.iter().copied().filter(|&y| y > lo && y < hi));
            ys.push(hi.min(r.bottom()));
            for w in ys.windows(2) {
                clip(&poly, w[0], true, &mut below);
                clip(&below, w[1], false, &mut piece);
                if piece.len() < 3 {
                    continue;
                }
                let base = out.vertices.len() as u32;
                out.vertices.extend(piece.iter().map(|v| Vertex { color: v.color.gamma_multiply(self.k(v.pos.y)), ..*v }));
                for i in 1..piece.len() as u32 - 1 {
                    out.indices.extend([base, base + i, base + i + 1]);
                }
            }
        }
        out
    }
}

/// line transform を通して描画された layout 済み galley。font texture 上の glyph quads として。
fn paint_galley(painter: &egui::Painter, g: &Galley, at: Pos2, xf: &Xf, color: Color32, atlas: [usize; 2]) {
    let mut mesh = Mesh::with_texture(TextureId::default());
    let none: [f32; 0] = [];
    for row in &g.rows {
        for gl in &row.row.glyphs {
            let uv = gl.uv_rect;
            if uv.is_nothing() {
                continue;
            }
            let r = Rect::from_min_size(at + row.pos.to_vec2() + gl.pos.to_vec2() + uv.offset, uv.size);
            let uvr = Rect::from_min_max(
                pos2(uv.min[0] as f32 / atlas[0] as f32, uv.min[1] as f32 / atlas[1] as f32),
                pos2(uv.max[0] as f32 / atlas[0] as f32, uv.max[1] as f32 / atlas[1] as f32),
            );
            push_quad(&mut mesh, xf.rect(r), uvr, color, &|_| 1.0, &none);
        }
    }
    painter.add(Shape::mesh(mesh));
}

// ------------------------------------------------------------------ words

/// この frame における line の highlight animations の位置。
struct LitState {
    /// Line はまだその animations を実行中 (song time がそれらを駆動する)。
    live: bool,
    /// Exit: 始まってからの wall time と、それが起きた song time。
    exit: Option<(f32, f64)>,
    t: f64,
    /// line が始まるときの song time。
    line_start: f64,
    fill: Fill,
    /// この line の glow colour。
    glow: Color32,
}

impl LitState {
    fn new(cfg: &Cfg, st: LineState, t: f64, now: f64, live: bool, line_start: f64) -> Self {
        Self { live: live && st.exit.is_none(), exit: st.exit.map(|e| ((now - e) as f32, st.exit_t)), t, line_start, fill: cfg.fill, glow: cfg.glow }
    }

    fn animating(&self, b: &Block, t: f64) -> bool {
        if self.exit.is_some() {
            return true;
        }
        self.live && b.words.iter().any(|w| t >= w.start - 0.5 && t < w.start + w.dur.max(0.0) * SWIPE_DURATION + GLOW_MIN.max(w.dur * GLOW_RATIO) + 1.0)
    }
}

/// この frame における word の見た目。
struct WordLook {
    /// Lit layer の opacity。
    opacity: f32,
    /// Gradient の start/end。word (または letter-index space) に対する fractions として。
    start: f32,
    end: f32,
    /// points 単位の glow radius (0 = なし)。
    glow: f32,
    /// この word の `--blyrics-glow-color` の alpha。
    glow_alpha: f32,
}

fn word_look(w: &Word, lit: &LitState, cfg: &Cfg) -> WordLook {
    let glow_alpha = if w.long { cfg.long_glow_alpha } else { cfg.glow_alpha };
    let none = WordLook { opacity: 0.0, start: SWIPE_START.0, end: SWIPE_END.0, glow: 0.0, glow_alpha };
    let full = |opacity: f32| WordLook { opacity, start: SWIPE_START.1, end: SWIPE_END.1, glow: 0.0, glow_alpha };
    if let Some((since, exit_t)) = lit.exit {
        // 既に歌われた words は 0.5 s かけて fade back する。残りは reset された。
        if exit_t < w.start {
            return none;
        }
        let end = cfg.sung_fade.map_or(0.0, |f| f[0]);
        let p = ((since as f64 - cfg.exit_fade.1).max(0.0) / cfg.exit_fade.0) as f32;
        let mut look = full(lerp(1.0, end, EASE.at(p)).min(1.0));
        // line とともに止まるのではなく、glow が尽きる。
        if cfg.glow_fade > 0.0 && glow_alpha >= GLOW_INVISIBLE {
            let gone = (exit_t - w.start) + since as f64;
            look.glow = glow_radius(gone, (w.dur.max(0.0) * cfg.glow_ratio).max(cfg.glow_min).min(cfg.glow_fade + (exit_t - w.start)), cfg.glow_rem * cfg.rem(), cfg.glow_ease);
        }
        return look;
    }
    if !lit.live {
        return none;
    }
    // line 全体が一度に lit する。その words の timing が何であれ。
    let e = lit.t - if lit.fill == Fill::Line { lit.line_start } else { w.start };
    if e < 0.0 {
        return none;
    }
    // `resolveLineGlowSuppression`: 見えないほど淡い glow colour は一切 animate されない。
    let glow_rem = if glow_alpha < GLOW_INVISIBLE { 0.0 } else if w.letters && cfg.wave.glow_rem > 0.0 { cfg.wave.glow_rem * cfg.rem() } else { cfg.glow_rem * cfg.rem() };
    // Sung words が resting alpha へ落ち着く。
    let rest = |look: WordLook| match cfg.sung_fade {
        Some([alpha, secs]) if e > w.dur.max(0.0) => WordLook { opacity: lerp(look.opacity, alpha, EASE.at(((e - w.dur.max(0.0)) / secs.max(0.01) as f64) as f32)), ..look },
        _ => look,
    };
    // Background vocals が歌われた後に dim する。
    let rest = |look: WordLook| match cfg.bg_sung.filter(|_| w.bg && e > w.dur.max(0.0)) {
        Some(alpha) => WordLook { opacity: lerp(look.opacity, alpha, EASE.at(((e - w.dur.max(0.0)) / 0.3) as f32)), ..rest(look) },
        None => rest(look),
    };
    // Background vocals が歌われている間、控えめにされる。
    let rest = |look: WordLook| match cfg.bg_lit.filter(|_| w.bg && e <= w.dur.max(0.0)) {
        Some(alpha) => {
            let r = rest(look);
            WordLook { opacity: r.opacity * alpha, ..r }
        }
        None => rest(look),
    };
    // word の bump が始まると、淡い状態から現れる。
    let rest = |look: WordLook| match cfg.bounce.filter(|b| b.from_alpha > 0.0) {
        Some(b) => {
            let k = EASE.at((e / bounce_secs(&b, w) as f64) as f32);
            let r = rest(look);
            WordLook { opacity: r.opacity * lerp(b.from_alpha, 1.0, k), ..r }
        }
        None => rest(look),
    };
    rest(match lit.fill {
        Fill::Line | Fill::Word => {
            // Word: 短い transition を伴う colour flip (`data-word-state`)。
            // Line: line-synced な fade。
            let d = if lit.fill == Fill::Word { 0.18 } else { cfg.line_fade };
            let p = EASE.at((e / d) as f32);
            WordLook { glow: glow_radius(e, cfg.glow_min, glow_rem, cfg.glow_ease), ..full(p) }
        }
        Fill::Sweep if w.line_synced => {
            let p = EASE.at((e / cfg.line_fade) as f32);
            WordLook { glow: glow_radius(e, cfg.glow_min, glow_rem, cfg.glow_ease), ..full(p) }
        }
        Fill::Sweep => {
            let d = w.dur.max(0.0);
            let sd = d * cfg.sweep_ratio;
            let p = if sd <= 0.0 { 1.0 } else { ((e + d * cfg.sweep_lead) / sd).clamp(0.0, 1.0) as f32 };
            WordLook {
                opacity: 1.0,
                start: lerp(SWIPE_START.0, cfg.sweep_end.0, p),
                end: match cfg.sweep_soft {
                    Some(soft) => lerp(SWIPE_START.0, cfg.sweep_end.0, p) + soft,
                    None => lerp(SWIPE_END.0, cfg.sweep_end.1, p),
                },
                glow: glow_radius(e, (d * cfg.glow_ratio).max(cfg.glow_min), glow_rem, cfg.glow_ease),
                glow_alpha,
            }
        }
    })
}

/// `drop-shadow` radius: 0.8rem → `ease` で 0、その後消える。
fn glow_radius(e: f64, dur: f64, from: f32, ease: Bezier) -> f32 {
    if e < 0.0 || e >= dur {
        return 0.0;
    }
    from * (1.0 - ease.at((e / dur) as f32))
}

/// word の bump はこの長さ続く。
fn bounce_secs(b: &WordBounce, w: &Word) -> f32 {
    b.secs + w.dur.max(0.0) as f32 * b.dur_ratio
}

/// grey に対する `c` の colour。
fn desaturate(c: Color32, k: f32) -> Color32 {
    let gray = (0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32) as u8;
    theme::lerp_color(Color32::from_rgba_premultiplied(gray, gray, gray, c.a()), c, k)
}

/// theme の colours における、sung line の横の bar。
fn paint_marker(painter: &egui::Painter, cfg: &Cfg, center: Pos2, size: Vec2, alpha: f32, other_singer: bool) {
    let bar = Rect::from_center_size(center, size);
    let colors = if other_singer && !cfg.marker_alt.is_empty() { &cfg.marker_alt } else { &cfg.marker_colors };
    if colors.len() < 2 {
        let c = colors.first().copied().unwrap_or(cfg.active);
        painter.rect_filled(bar, size.x / 2.0, theme::with_alpha(c, alpha));
        return;
    }
    let n = colors.len() - 1;
    for i in 0..n {
        let top = bar.top() + bar.height() * i as f32 / n as f32;
        let bottom = bar.top() + bar.height() * (i + 1) as f32 / n as f32;
        super::shell::vgradient(painter, Rect::from_x_y_ranges(bar.x_range(), top..=bottom), theme::with_alpha(colors[i], alpha), theme::with_alpha(colors[i + 1], alpha));
    }
}

/// 既定の swipe ramp に対する `planLetterWave`: letter ごとの (delay, duration)、seconds。
fn letter_waves(n: usize, d: f64, float: f64) -> Vec<(f64, f64)> {
    let sd = d * SWIPE_DURATION;
    let lead = d * SWIPE_LEAD;
    let rise = float * LETTER_WAVE_CREST as f64;
    (0..n)
        .map(|i| {
            if sd <= 0.0 {
                return (0.0, float);
            }
            let (sf, st) = (SWIPE_START.0 as f64, SWIPE_START.1 as f64);
            let (ef, et) = (SWIPE_END.0 as f64, SWIPE_END.1 as f64);
            let begin = (sd * (i as f64 / n as f64 - ef) / (et - ef)).clamp(0.0, sd);
            let finish = (sd * ((i + 1) as f64 / n as f64 - sf) / (st - sf)).clamp(0.0, sd);
            let dur = (finish - begin).max(0.001);
            let touched = begin - lead;
            let lit = touched + dur;
            if lit - rise > touched { (touched, (lit - touched) / LETTER_WAVE_CREST as f64) } else { (lit - rise, float) }
        })
        .collect()
}

/// この frame における letter の float: (em 単位の lift, scale)。
fn letter_float(e: f64, wave: (f64, f64), long: bool, cfg: &Cfg) -> (f32, f32) {
    let p = (e - wave.0) / wave.1;
    if p < 0.0 {
        return (0.0, cfg.wave.rest_scale);
    }
    let p = p.min(1.0) as f32;
    let peak = if long { cfg.wave.emphasis } else { 1.0 };
    if p < LETTER_WAVE_CREST {
        let k = EASE_IN_OUT.at(p / LETTER_WAVE_CREST);
        (cfg.wave.crest * k, lerp(cfg.wave.rest_scale, peak, k))
    } else {
        let k = EASE_OUT.at((p - LETTER_WAVE_CREST) / (1.0 - LETTER_WAVE_CREST));
        (lerp(cfg.wave.crest, cfg.wave.settle, k), lerp(peak, 1.0, k))
    }
}

/// group の横方向 pop: (em 単位の translateX, scaleX)。
fn wobble(e: f64, secs: f64) -> (f32, f32) {
    if !(0.0..secs).contains(&e) {
        return (0.0, 1.0);
    }
    let p = EASE.at((e / secs) as f32);
    let peak = (0.05, 1.025);
    if p < 0.125 {
        let k = p / 0.125;
        (peak.0 * k, lerp(1.0, peak.1, k))
    } else if p < 0.75 {
        let k = EASE_IN_OUT.at((p - 0.125) / 0.625);
        (lerp(peak.0, 0.0, k), lerp(peak.1, 1.0, k))
    } else {
        (0.0, 1.0)
    }
}

/// この frame における word の bump: (em 単位の lift, scale)。
fn word_bounce(e: f64, b: &WordBounce, secs: f32) -> (f32, f32) {
    if e < 0.0 {
        return (0.0, 1.0);
    }
    let p = (e / secs.max(0.01) as f64).min(1.0) as f32;
    if p >= 1.0 {
        return (b.settle, 1.0);
    }
    // 上がって戻る。spring は下がる途中で resting point を 1 回通過する。
    let shape = if b.spring { (p * std::f32::consts::PI * 1.5).sin() * (1.0 - p) * 1.4 } else { (p * std::f32::consts::PI).sin() };
    (b.settle * p + b.lift * shape, lerp(1.0, b.scale.max(0.1), shape.max(0.0)))
}

/// この frame 用に positioned された、word の 1 glyph。
struct GlyphQuad {
    rect: Rect,
    uv: Rect,
    /// letter-space gradient 用の letter index と count。
    letter: usize,
    letters: usize,
}

/// content coordinates における、この frame の word の glyphs (line transform の前):
/// letter floats が適用され、次に group の wobble。font の size で 1 回 layout され、
/// line とともに scaled される: 第 2 の size は、すべての glyph の第 2 の copy を
/// 共有 font atlas に置くことになり、それは増える一方である。
fn word_glyphs(ctx: &egui::Context, w: &Word, lit: &LitState, cfg: &Cfg, wob: Option<(f32, f32, f32)>, atlas: [usize; 2]) -> Vec<GlyphQuad> {
    let g = ctx.fonts_mut(|fv| fv.layout_no_wrap(w.text.clone(), w.font.clone(), Color32::WHITE));
    let n: usize = g.rows.iter().map(|r| r.row.glyphs.len()).sum();
    // line の start から: それまでは、その letters はまだ resting scale になっていない。
    let waves = if w.letters && lit.live && lit.exit.is_none() && lit.t >= lit.line_start { Some(letter_waves(n, w.dur.max(0.0), cfg.wave.secs as f64)) } else { None };
    let e = lit.t - w.start;
    let em = w.font.size;
    // 歌われるまで低く resting し、次に glide up する。
    let rise_secs = cfg.rise_secs + w.dur.max(0.0) * cfg.rise_ratio;
    let rise = if (cfg.rise_px > 0.0 || cfg.rest_em != 0.0) && !w.line_synced { (cfg.rise_px + cfg.rest_em * em) * (1.0 - EASE.at((e.max(0.0) / rise_secs) as f32)) } else { 0.0 };
    // 歌われるまで少し小さく resting する。
    let rest = if cfg.word_rest_scale < 1.0 && !w.line_synced { lerp(cfg.word_rest_scale, 1.0, EASE.at((e.max(0.0) / cfg.rise_secs) as f32)) } else { 1.0 };
    let bounce = cfg.bounce.filter(|_| lit.live && lit.exit.is_none() && !w.line_synced).map(|b| (word_bounce(e, &b, bounce_secs(&b, w)), b.side_em * ((e as f32 / bounce_secs(&b, w).max(0.01)).clamp(0.0, 1.0) * std::f32::consts::PI).sin()));
    let mut out = Vec::with_capacity(n);
    let mut k = 0;
    for row in &g.rows {
        for gl in &row.row.glyphs {
            let idx = k;
            k += 1;
            let uv = gl.uv_rect;
            if uv.is_nothing() {
                continue;
            }
            let mut r = Rect::from_min_size(w.pos + row.pos.to_vec2() + gl.pos.to_vec2() + uv.offset + vec2(w.spacing * idx as f32, rise), uv.size);
            if rest < 1.0 {
                let c = pos2(w.pos.x + w.w * 0.5, w.pos.y + w.h * 0.5);
                r = Rect::from_min_max(c + (r.min - c) * rest, c + (r.max - c) * rest);
            }
            if let Some((b, side)) = bounce {
                // word はその centre を中心に、1 つとして動く。
                let c = pos2(w.pos.x + w.w * 0.5, w.pos.y + w.h * 0.5);
                r = Rect::from_min_max(c + (r.min - c) * b.1, c + (r.max - c) * b.1).translate(vec2(side * em, -b.0 * em));
            }
            if let Some(waves) = &waves {
                let (lift, s) = letter_float(e, waves[idx], w.long, cfg);
                // Letters は自身の centre を中心に scale する (`.blyrics--letter` box)。
                let c = pos2(w.pos.x + row.pos.x + gl.pos.x + gl.advance_width * 0.5, r.center().y);
                r = Rect::from_min_max(c + (r.min - c) * s, c + (r.max - c) * s).translate(vec2(0.0, -lift * em));
            }
            if let Some((cx, tx, sx)) = wob {
                let f = |x: f32| cx + (x - cx) * sx + tx;
                r = Rect::from_x_y_ranges(f(r.left())..=f(r.right()), r.y_range());
            }
            let uvr = Rect::from_min_max(
                pos2(uv.min[0] as f32 / atlas[0] as f32, uv.min[1] as f32 / atlas[1] as f32),
                pos2(uv.max[0] as f32 / atlas[0] as f32, uv.max[1] as f32 / atlas[1] as f32),
            );
            out.push(GlyphQuad { rect: r, uv: uvr, letter: idx, letters: n });
        }
    }
    out
}

/// lit gradient に従う alpha で glyph quad を描画する: `a` の左で 1、`b` の右で 0
/// (screen x)。その間は linear。そのため soft edge は正確で、決して box にならない。
fn push_quad(mesh: &mut Mesh, r: Rect, uv: Rect, color: Color32, alpha: &dyn Fn(f32) -> f32, cuts: &[f32]) {
    let mut xs = vec![r.left()];
    xs.extend(cuts.iter().copied().filter(|&c| c > r.left() && c < r.right()));
    xs.push(r.right());
    for s in xs.windows(2) {
        let (x0, x1) = (s[0], s[1]);
        if x1 - x0 <= 0.0 {
            continue;
        }
        let (a0, a1) = (alpha(x0), alpha(x1));
        if a0 <= 0.0 && a1 <= 0.0 {
            continue;
        }
        let u = |x: f32| uv.left() + (x - r.left()) / r.width().max(1e-6) * uv.width();
        let base = mesh.vertices.len() as u32;
        let c = |a: f32| theme::with_alpha(color, a);
        mesh.vertices.push(Vertex { pos: pos2(x0, r.top()), uv: pos2(u(x0), uv.top()), color: c(a0) });
        mesh.vertices.push(Vertex { pos: pos2(x1, r.top()), uv: pos2(u(x1), uv.top()), color: c(a1) });
        mesh.vertices.push(Vertex { pos: pos2(x1, r.bottom()), uv: pos2(u(x1), uv.bottom()), color: c(a1) });
        mesh.vertices.push(Vertex { pos: pos2(x0, r.bottom()), uv: pos2(u(x0), uv.bottom()), color: c(a0) });
        mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// screen x における、1 glyph 上の lit gradient: (alpha function, cut points)。
/// Letter mode は letter ごとの masks (index space) に従う。そうでなければ word box。
/// `rtl`: word は右から左へ読むため、右から lit する。
fn lit_gradient(q: &Rect, letter: usize, letters: usize, word: Rect, look: &WordLook, by_letter: bool, rtl: bool) -> (Box<dyn Fn(f32) -> f32>, Vec<f32>) {
    let (s, e) = (look.start, look.end);
    if rtl && !by_letter {
        let xs = word.right() - word.width() * s;
        let xe = word.right() - word.width() * e - 1.0;
        let f = move |x: f32| if x >= xs { 1.0 } else if x <= xe { 0.0 } else { 1.0 - (xs - x) / (xs - xe) };
        return (Box::new(f), vec![xe, xs]);
    }
    if by_letter {
        let n = letters.max(1) as f32;
        // この glyph 全体の letter units: X = letter + (x - left) / width。
        let (l, w) = (q.left(), q.width().max(1e-6));
        let i = letter as f32;
        let x_at = |v: f32| l + (v * n - i) * w; // X/n == v となる場所
        let (xs, xe) = (x_at(s), x_at(e) + 1.0);
        let f = move |x: f32| if x <= xs { 1.0 } else if x >= xe { 0.0 } else { 1.0 - (x - xs) / (xe - xs) };
        (Box::new(f), vec![xs, xe])
    } else {
        let xs = word.left() + word.width() * s;
        let xe = word.left() + word.width() * e + 1.0;
        let f = move |x: f32| if x <= xs { 1.0 } else if x >= xe { 0.0 } else { 1.0 - (x - xs) / (xe - xs) };
        (Box::new(f), vec![xs, xe])
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_words(
    painter: &egui::Painter,
    ctx: &egui::Context,
    cfg: &Cfg,
    words: &[Word],
    groups: &[Group],
    xf: &Xf,
    lit: &LitState,
    dim: f32,
    opacity: f32,
    tints: (Color32, Color32),
    atlas: [usize; 2],
    glow: &mut Vec<GlowJob>,
    key: (u64, usize, u32),
) {
    let no_cut: [f32; 0] = [];
    let mut base = Mesh::with_texture(TextureId::default());
    let mut per_word = Vec::with_capacity(words.len());
    for w in words {
        let gr = &groups[w.group];
        // Wobble: group はその最初の word の timing で pop する (transform-origin: centre)。
        let wob = if cfg.wobble && gr.wobbles && lit.live && lit.exit.is_none() {
            let first = &words[gr.first];
            let (tx, sx) = wobble(lit.t - first.start, cfg.wobble_secs);
            let ws = &words[gr.words.clone()];
            let l = ws.iter().map(|w| w.pos.x).fold(f32::INFINITY, f32::min);
            let r = ws.iter().map(|w| w.pos.x + w.w).fold(f32::NEG_INFINITY, f32::max);
            ((sx - 1.0).abs() > 1e-4 || tx.abs() > 1e-4).then_some(((l + r) * 0.5, tx * first.font.size, sx))
        } else {
            None
        };
        let quads = word_glyphs(ctx, w, lit, cfg, wob, atlas);
        let dim_c = if w.bg { dim * cfg.bg_alpha } else { dim } * opacity;
        // soft shadow: 2 つの淡い copies。そのため geometry は少し増えるだけである。
        // まだ lit していない words に対して、lit したものに対してそれを off に保つ theme において。
        let shadowed = !cfg.shadow_unsung || lit.t < w.start || !lit.live;
        if let Some([down, a]) = cfg.word_shadow.filter(|_| shadowed) {
            let k = cfg.rem() / 10.0;
            for (d, part) in [(down * (1.0 - 0.4 * cfg.shadow_blur), 0.6), (down * (1.0 + 0.2 * cfg.shadow_blur), 0.4)] {
                for q in &quads {
                    push_quad(&mut base, xf.rect(q.rect.translate(vec2(0.0, d * k))), q.uv, theme::shade(a * part * opacity), &|_| 1.0, &no_cut);
                }
            }
        }
        for q in &quads {
            push_quad(&mut base, xf.rect(q.rect), q.uv, theme::with_alpha(tints.1, dim_c), &|_| 1.0, &no_cut);
        }
        per_word.push((quads, wob));
    }
    // dim run、次にその上の highlight run (`.blyrics-highlight-run`, z-index 1):
    // 各 word の drop-shadow、次にその lit text。
    painter.add(Shape::mesh(base));
    // compact pill では、歌われている row のみが light できる。その words は通常の sweep を
    // 通して順に fill される。離れる row は cut せず fade out する。
    const ROW_FADE: f64 = 0.3;
    let active_row = if cfg.active_row && key.2 == 0 && lit.exit.is_none() && lit.fill == Fill::Sweep {
        words
            .iter()
            .filter(|w| !w.line_synced && !w.bg && w.start <= lit.t)
            .max_by(|a, b| a.start.total_cmp(&b.start))
            .map(|w| w.pos.y)
    } else {
        None
    };
    let next_start = active_row
        .map(|row| {
            words.iter().filter(|w| !w.line_synced && !w.bg && (w.pos.y - row).abs() <= 0.5).map(|w| w.start).fold(f64::INFINITY, f64::min)
        })
        .filter(|start| start.is_finite());
    for (wi, (w, (quads, wob))) in words.iter().zip(per_word).enumerate() {
        let look = word_look(w, lit, cfg);
        // pill の background vocals は、line の全期間、dim layer に留まる。
        // sung rows のみに gating すると、それらの line が exit する間、短時間 lit したままになり、
        // row が scroll up するとき flash として現れた。
        let look = if cfg.active_row && w.bg {
            WordLook { opacity: 0.0, ..look }
        } else if cfg.active_row && key.2 == 0 && lit.exit.is_none() && lit.fill == Fill::Sweep && !w.line_synced {
            match active_row {
                Some(row) if (w.pos.y - row).abs() <= 0.5 => look,
                Some(row) if w.pos.y < row => {
                    // 上の row は次の row の最初の word まで active だった: それを fade down する。
                    let p = next_start.map_or(1.0, |start| ((lit.t - start) / ROW_FADE).clamp(0.0, 1.0)) as f32;
                    WordLook { opacity: look.opacity * (1.0 - p), ..look }
                }
                Some(_) => WordLook { opacity: 0.0, ..look },
                None => look,
            }
        } else {
            look
        };
        if look.opacity <= 0.0 || look.end <= 0.0 {
            continue;
        }
        let word_box = {
            let (cx, tx, sx) = wob.unwrap_or((0.0, 0.0, 1.0));
            let f = |x: f32| cx + (x - cx) * sx + tx;
            xf.rect(Rect::from_min_size(pos2(f(w.pos.x), w.pos.y), vec2(w.w * sx, w.h)))
        };
        let mut m = Mesh::with_texture(TextureId::default());
        let color = theme::with_alpha(tints.0, look.opacity * opacity);
        let mut screen_quads = Vec::with_capacity(quads.len());
        for q in &quads {
            let r = xf.rect(q.rect);
            let (alpha, cuts) = lit_gradient(&r, q.letter, q.letters, word_box, &look, w.letters, w.rtl);
            if let Some((width, stroke)) = cfg.stroke {
                // text stroke: stroke の colour における lit glyph が自身の周りにある。
                let c = theme::with_alpha(stroke, look.opacity * opacity);
                for d in [vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(0.0, -1.0), vec2(0.0, 1.0)] {
                    push_quad(&mut m, r.translate(d * width), q.uv, c, alpha.as_ref(), &cuts);
                }
            }
            push_quad(&mut m, r, q.uv, color, alpha.as_ref(), &cuts);
            // sweep の edge の背後にある coloured band。stop が次々に続く。
            let stops = cfg.band.len();
            if stops > 0 && look.start < cfg.sweep_end.0 - 1e-3 && lit.exit.is_none() && !w.line_synced {
                let step = cfg.band_width / stops as f32 * word_box.width();
                let lead = word_box.left() + word_box.width() * look.start;
                for (si, stop) in cfg.band.iter().enumerate() {
                    let hi = lead - step * si as f32;
                    let lo = hi - step;
                    let band = move |x: f32| if x > hi || x < lo { 0.0 } else { 1.0 - (x - (lo + hi) / 2.0).abs() / (step / 2.0).max(1e-3) };
                    push_quad(&mut m, r, q.uv, theme::with_alpha(*stop, look.opacity * opacity), &band, &[lo, (lo + hi) / 2.0, hi]);
                }
            }
            screen_quads.push((r, q.uv, q.letter, q.letters, 1.0));
        }
        if look.glow > 0.05 && look.glow_alpha >= GLOW_INVISIBLE && !dev_off("glow") {
            glow.push(GlowJob {
                key: (key.0, key.1, key.2, wi as u32),
                quads: screen_quads,
                word: word_box,
                by_letter: w.letters,
                rtl: w.rtl,
                // steps で。そのため fading glow の image をその間に保持できる。
                radius: ((look.glow * xf.scale * 4.0).round() / 4.0).max(0.25),
                pills: Vec::new(),
                color: theme::with_alpha(lit.glow, look.glow_alpha * look.opacity * opacity),
                look,
                layer: painter.add(Shape::Noop),
            });
        }
        if !m.is_empty() {
            painter.add(Shape::mesh(m));
        }
    }
}

/// theme 独自 style の instrumental break: 3 つの dots が順に fill される、または ring が閉じる。
#[allow(clippy::too_many_arguments)]
fn paint_break(painter: &egui::Painter, cfg: &Cfg, b: &Block, xf: &Xf, t: f64, now: f64, st: LineState, dim: f32, content_w: f32) -> bool {
    let e = t - b.start;
    let d = b.dur.max(0.001);
    let p = (e / d).clamp(0.0, 1.0) as f32;
    let mut lit = if st.selected && e >= 0.0 { EASE.at((e / 0.15) as f32) } else { 0.0 };
    if let Some(x) = st.exit {
        lit = 1.0 - EASE.at(((now - x) / FADE_OUT) as f32);
    }
    let em = cfg.inst_em();
    let (r, spacing) = cfg.dot_em.map_or((em * 0.14, 2.5), |[size, gap]| (em * size * 0.5, (size + gap) / (size * 0.5).max(0.01)));
    let total = r * (2.0 + 2.0 * spacing);
    let x0 = match b.align {
        Align::Left => r,
        Align::Right => content_w - total,
        Align::Center => (content_w - total) * 0.5,
    };
    let cy = cfg.padding + cfg.line_h() * 0.5;
    match cfg.instrumental {
        Instrumental::Hidden | Instrumental::Note => {}
        Instrumental::Glyph => {
            let c = xf.point(pos2(x0 + em * 0.3, cy));
            if cfg.inst_glow > 0.0 {
                let s = egui::epaint::Shadow { offset: [0, 0], blur: (em * 0.8).min(255.0) as u8, spread: 0, color: theme::with_alpha(cfg.active, cfg.inst_glow * (dim + lit).min(1.0)) };
                painter.add(s.as_shape(Rect::from_center_size(c, Vec2::splat(em * 0.5)), egui::CornerRadius::same((em * 0.25) as u8)));
            }
            // transform を通した 1 つの layout 済み size: breathing size は新しい
            // glyphs をすべての frame で font atlas へ追加し、egui がそれを空にしなければならなくなる。
            let color = theme::with_alpha(cfg.active, dim + (1.0 - dim) * lit);
            let g = painter.layout_no_wrap(crate::theme::icon::MUSIC.to_string(),crate::theme::icon_font(em * 0.8), color);
            let atlas = painter.ctx().fonts(|f| f.font_image_size());
            paint_galley(painter, &g, pos2(x0 + em * 0.3, cy) - g.size() * 0.5, xf, color, atlas);
        }
        Instrumental::Dots => {
            for i in 0..3 {
                let c = xf.point(pos2(x0 + r * (1.0 + spacing * i as f32), cy));
                let fill = ((p * 3.0 - i as f32).clamp(0.0, 1.0) * lit).max(0.0);
                painter.circle_filled(c, r * xf.scale, theme::with_alpha(cfg.active, dim + (1.0 - dim) * fill));
            }
        }
        Instrumental::Ring => {
            let c = xf.point(pos2(x0 + em * 0.4, cy));
            let radius = em * 0.36 * xf.scale;
            // 角度における ring の edge: theme の ring は進むにつれて ripple する。
            let wavy = |a: f32| radius * if cfg.ring_wave { 1.0 + 0.07 * (a * 8.0 + now as f32 * 3.0).sin() } else { 1.0 };
            if cfg.ring_wave {
                let round: Vec<Pos2> = (0..=96).map(|i| {
                    let a = i as f32 / 96.0 * std::f32::consts::TAU;
                    c + vec2(a.cos(), a.sin()) * wavy(a)
                }).collect();
                painter.add(Shape::line(round, egui::Stroke::new(em * 0.08, theme::with_alpha(cfg.active, dim))));
            } else {
                painter.circle_stroke(c, radius, egui::Stroke::new(em * 0.08, theme::with_alpha(cfg.active, dim)));
            }
            let n = 48;
            let arc: Vec<Pos2> = (0..=n).map(|i| {
                let a = -std::f32::consts::FRAC_PI_2 + i as f32 / n as f32 * p * std::f32::consts::TAU;
                c + vec2(a.cos(), a.sin()) * wavy(a)
            }).collect();
            painter.add(Shape::line(arc, egui::Stroke::new(em * 0.08, theme::with_alpha(cfg.active, lit))));
        }
    }
    (st.selected && e >= 0.0 && e <= d) || st.exit.is_some()
}

// ------------------------------------------------------------------ glow

/// この frame の glyphs が判明した後に 1 回 rasterize する、word の drop-shadow。
pub struct GlowJob {
    key: (u64, usize, u32, u32),
    quads: Vec<(Rect, Rect, usize, usize, f32)>,
    word: Rect,
    look: WordLook,
    by_letter: bool,
    rtl: bool,
    /// points 単位の blur radius (CSS: 標準偏差 = radius / 2)。
    radius: f32,
    /// text の下の romanization pills (box, corner radius): `rgba(255,255,255,.05)`、
    /// 1px の `rgba(255,255,255,.1)` border を伴う。
    pills: Vec<(Rect, f32)>,
    color: Color32,
    /// paint list 内の placeholder。word の lit text の下。
    layer: ShapeIdx,
}

/// 64 px steps で size された GL texture。収まる新しい image はその場で書き込まれ
/// (`glTexSubImage2D`)、新しい texture または新しい size は driver に allocate させ、144
/// frames per second ではそれらの allocations が 100 MB を超えて保持された (すべての line の blur step ごとの
/// 新しい texture がその大部分だった)。
struct Slot {
    tex: TextureHandle,
    size: [usize; 2],
    /// current image が cover する部分。
    used: [usize; 2],
    /// current image について: 変わらないもの (動かなくなった glow) は再送されない。
    hash: u64,
    /// word の glow が何から描画されたか (`glow_source`): 同じものは再描画されない。
    source: u64,
}

const SLOT_STEP: usize = 64;
/// 次の glow または line が書き込むために保持される unused slots。
const SPARE_SLOTS: usize = 8;

impl Slot {
    fn uv(&self) -> Rect {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(self.used[0] as f32 / self.size[0] as f32, self.used[1] as f32 / self.size[1] as f32))
    }
}

/// 1/4 px 単位の blurred line の radius と、1/1000 単位の scale。
type LineStep = (i32, i32);

/// blurred line の image が何のために保持されるか。その scale は blur が示せる範囲でのみ重要である:
/// soft glow は 5% ごと、slight blur は 1% ごとに再描画されるため、line が
/// 新しい size へ easing する間、その途中のすべての frame で新たに blur されることはない。
fn line_step(radius: f32, scale: f32) -> LineStep {
    let per = if radius >= 8.0 { 20.0 } else if radius >= 1.0 { 100.0 } else { 1000.0 };
    ((radius * 4.0) as i32, ((scale * per).round() / per * 1000.0).round() as i32)
}

#[derive(Default)]
struct Glow {
    /// font atlas の copy。必要な glyphs がまだ含まれていないときに refresh される。
    atlas: Option<Arc<Coverage>>,
    textures: HashMap<(u64, usize, u32, u32), (Slot, f64)>,
    /// line ごとに: その blurred image、それが描画された radius (1/4 px 単位) と scale (1/1000 単位)、
    /// 描画先。
    lines: HashMap<(u64, usize), (Slot, LineStep, Rect, f64)>,
    spare: Vec<Slot>,
    scratch: Vec<f32>,
    note: Option<(usize, Arc<Vec<f32>>)>,
    note_tex: Option<(usize, TextureHandle)>,
    /// note の fill と glow textures が示すもの: steps における size、progress と wave。
    note_fill: Option<(usize, u32, u32)>,
}

impl Glow {
    fn atlas(&mut self, ctx: &egui::Context, size: [usize; 2], need: &[Rect]) -> Arc<Coverage> {
        let stale = match &self.atlas {
            None => true,
            Some(a) => a.size != size || need.iter().any(|uv| glyph_blank(a, *uv)),
        };
        if stale {
            // coverage (alpha) のみが保持される: egui が渡す RGBA image の 4 分の 1。
            let img = ctx.fonts(|f| f.image());
            self.atlas = Some(Arc::new(Coverage { size: img.size, alpha: img.pixels.iter().map(|p| p.a()).collect() }));
        }
        self.atlas.clone().unwrap()
    }

    /// `img` を texture に入れる: 収まれば `old`、そうでなければ収まる spare、そうでなければ新しいもの。
    fn upload(&mut self, ctx: &egui::Context, old: Option<Slot>, img: ColorImage, name: &str) -> Slot {
        let used = img.size;
        let image_hash = hash((used, &img.pixels));
        if let Some(s) = &old
            && s.used == used
            && s.hash == image_hash
        {
            return old.unwrap();
        }
        // image に transparent な column と row を加えたもの。そのため、その edge での filtering は
        // 独自の texture 上にあった場合と同じものを読む。それより前にあった、より大きな image がそれらを超えて残したものは
        // 決して sample されない。
        let (w, h) = (used[0] + 1, used[1] + 1);
        let bucket = [w.next_multiple_of(SLOT_STEP), h.next_multiple_of(SLOT_STEP)];
        let fits = |s: &Slot| s.size[0] >= w && s.size[1] >= h && s.size[0] * s.size[1] <= 2 * bucket[0] * bucket[1];
        let slot = match old {
            Some(s) if fits(&s) => Some(s),
            Some(s) => {
                self.recycle(s);
                None
            }
            None => None,
        };
        let slot = slot.or_else(|| self.spare.iter().position(fits).map(|k| self.spare.swap_remove(k)));
        let size = slot.as_ref().map_or(bucket, |s| s.size);
        // 新しい texture は full size を得る。古いものは描画される部分のみ。
        let (pw, ph) = if slot.is_some() { (w, h) } else { (size[0], size[1]) };
        let mut pixels = vec![Color32::TRANSPARENT; pw * ph];
        for (y, row) in img.pixels.chunks_exact(used[0]).enumerate() {
            pixels[y * pw..y * pw + used[0]].copy_from_slice(row);
        }
        let img = ColorImage { size: [pw, ph], source_size: vec2(pw as f32, ph as f32), pixels };
        match slot {
            Some(mut s) => {
                s.tex.set_partial([0, 0], img, TextureOptions::LINEAR);
                s.used = used;
                s.hash = image_hash;
                s
            }
            None => Slot { tex: ctx.load_texture(name, img, TextureOptions::LINEAR), size, used, hash: image_hash, source: 0 },
        }
    }

    fn recycle(&mut self, s: Slot) {
        if self.spare.len() >= SPARE_SLOTS {
            self.spare.remove(0);
        }
        self.spare.push(s);
    }

    fn finish(&mut self, ctx: &egui::Context, painter: &egui::Painter, jobs: Vec<GlowJob>, atlas_size: [usize; 2], ppp: f32) {
        let now = ctx.input(|i| i.time);
        if !jobs.is_empty() {
            let uvs: Vec<Rect> = jobs.iter().flat_map(|j| j.quads.iter().map(|q| q.1)).collect();
            let atlas = self.atlas(ctx, atlas_size, &uvs);
            for j in jobs {
                let bounds = j.quads.iter().fold(Rect::NOTHING, |a, q| a.union(q.0));
                let source = glow_source(&j, bounds, ppp);
                let (slot, rect) = match self.textures.remove(&j.key) {
                    // 同じ picture。word がどこへ移動しても。
                    Some((s, _)) if s.source == source => {
                        let pad = ((j.radius * 0.5 * ppp).max(0.3) * 3.0).ceil() + 2.0;
                        let rect = Rect::from_min_size(bounds.min - Vec2::splat(pad / ppp), vec2(s.used[0] as f32, s.used[1] as f32) / ppp);
                        (s, rect)
                    }
                    old => {
                        let Some((img, rect)) = rasterize_glow(&atlas, &j, ppp, &mut self.scratch) else {
                            if let Some(o) = old {
                                self.textures.insert(j.key, o);
                            }
                            continue;
                        };
                        let mut s = self.upload(ctx, old.map(|(s, _)| s), img, "lyric-glow");
                        s.source = source;
                        (s, rect)
                    }
                };
                let mut mesh = Mesh::with_texture(slot.tex.id());
                mesh.add_rect_with_uv(rect, slot.uv(), j.color);
                self.textures.insert(j.key, (slot, now));
                painter.set(j.layer, Shape::mesh(mesh));
            }
        }
        let gone: Vec<Slot> = (self.textures.extract_if(|_, (_, used)| now - *used >= 1.0).map(|(_, (s, _))| s))
            .chain(self.lines.extract_if(|_, (.., used)| now - *used >= 4.0).map(|(_, (s, ..))| s))
            .collect();
        for s in gone {
            self.recycle(s);
        }
    }

    /// `key` 用に `blurred_line` が作った image。それがまだこの radius と scale にある場合。
    fn cached_line(&mut self, ctx: &egui::Context, key: (u64, usize), radius: f32, scale: f32) -> Option<(TextureId, Rect, Rect)> {
        let (s, r, rect, used) = self.lines.get_mut(&key)?;
        if *r != line_step(radius, scale) {
            return None;
        }
        *used = ctx.input(|i| i.time);
        Some((s.tex.id(), *rect, s.uv()))
    }

    /// blur された line 全体 (`filter: blur()`): その words (各々独自の alpha を持つ)、その text
    /// decorations と pills。content coordinates で、line の `scale` で rendered されるため
    /// image は screen 上で resample されない。最新の radius と scale で line ごとに cached される。
    #[allow(clippy::too_many_arguments)]
    fn blurred_line(
        &mut self,
        ctx: &egui::Context,
        key: (u64, usize),
        radius: f32,
        words: &[(&Word, f32)],
        texts: &[(Arc<Galley>, Pos2, f32)],
        pills: &[(Rect, f32)],
        scale: f32,
        atlas_size: [usize; 2],
        ppp: f32,
    ) -> Option<(TextureId, Rect, Rect)> {
        if dev_off("blur") {
            return None;
        }
        if let Some(hit) = self.cached_line(ctx, key, radius, scale) {
            return Some(hit);
        }
        let now = ctx.input(|i| i.time);
        let step = line_step(radius, scale);
        let uv_of = |min: [u16; 2], max: [u16; 2]| {
            Rect::from_min_max(
                pos2(min[0] as f32 / atlas_size[0] as f32, min[1] as f32 / atlas_size[1] as f32),
                pos2(max[0] as f32 / atlas_size[0] as f32, max[1] as f32 / atlas_size[1] as f32),
            )
        };
        let mut quads = Vec::new();
        let push_galley = |g: &Galley, origin: Pos2, spacing: f32, weight: f32, quads: &mut Vec<(Rect, Rect, usize, usize, f32)>| {
            let mut k = 0;
            for row in &g.rows {
                for gl in &row.row.glyphs {
                    let idx = k;
                    k += 1;
                    let uv = gl.uv_rect;
                    if uv.is_nothing() {
                        continue;
                    }
                    let r = Rect::from_min_size(origin + row.pos.to_vec2() + gl.pos.to_vec2() + uv.offset + vec2(spacing * idx as f32, 0.0), uv.size);
                    quads.push((r, uv_of(uv.min, uv.max), 0, 1, weight));
                }
            }
        };
        for (w, weight) in words {
            let g = ctx.fonts_mut(|fv| fv.layout_no_wrap(w.text.clone(), w.font.clone(), Color32::WHITE));
            push_galley(&g, w.pos, w.spacing, *weight, &mut quads);
        }
        for (g, at, weight) in texts {
            push_galley(g, *at, 0.0, *weight, &mut quads);
        }
        if quads.is_empty() {
            return None;
        }
        let uvs: Vec<Rect> = quads.iter().map(|q| q.1).collect();
        let atlas = self.atlas(ctx, atlas_size, &uvs);
        let bounds = quads.iter().fold(Rect::NOTHING, |a, q| a.union(q.0));
        let job = GlowJob {
            key: (0, 0, 0, 0),
            quads,
            word: bounds,
            look: WordLook { opacity: 1.0, start: 2.0, end: 3.0, glow: 0.0, glow_alpha: 0.0 },
            by_letter: false,
            rtl: false,
            // CSS `blur(r)` は σ = r の Gaussian である。
            radius: radius * 2.0,
            pills: pills.to_vec(),
            color: Color32::WHITE,
            layer: ShapeIdx(0),
        };
        let (img, content_rect) = rasterize_glow(&atlas, &job, ppp * scale, &mut self.scratch)?;
        let old = self.lines.remove(&key).map(|(s, ..)| s);
        let slot = self.upload(ctx, old, img, "lyric-blur");
        let out = (slot.tex.id(), content_rect, slot.uv());
        self.lines.insert(key, (slot, step, content_rect, now));
        Some(out)
    }
}

/// active line の背後の diffuse light: line の start に向けて最も明るい ellipse で、
/// `r` の edges の前に fade out する。
fn aura_mesh(r: Rect, color: Color32) -> egui::Mesh {
    const STEPS: usize = 48;
    const RINGS: [(f32, f32); 5] = [(0.0, 1.0), (0.32, 0.57), (0.59, 0.27), (0.76, 0.1), (1.0, 0.0)];
    let c = pos2(r.left() + r.width() * 0.16, r.center().y);
    let (left, right, ry) = (r.width() * 0.16, r.width() * 0.84, r.height() * 0.5);
    let mut m = egui::Mesh::default();
    for &(t, a) in &RINGS {
        for i in 0..STEPS {
            let (sin, cos) = (i as f32 / STEPS as f32 * std::f32::consts::TAU).sin_cos();
            let x = cos * if cos < 0.0 { left } else { right };
            m.colored_vertex(c + vec2(x, sin * ry) * t, color.gamma_multiply(a));
        }
    }
    let at = |ring: usize, i: usize| (ring * STEPS + i % STEPS) as u32;
    for ring in 0..RINGS.len() - 1 {
        for i in 0..STEPS {
            m.add_triangle(at(ring, i), at(ring, i + 1), at(ring + 1, i));
            m.add_triangle(at(ring, i + 1), at(ring + 1, i + 1), at(ring + 1, i));
        }
    }
    m
}

/// glyph の texels が、こちらの atlas copy ですべて empty かどうか (それ以降に追加された)。
/// font atlas の coverage。texel あたり 1 byte。
struct Coverage {
    size: [usize; 2],
    alpha: Vec<u8>,
}

fn glyph_blank(a: &Coverage, uv: Rect) -> bool {
    let (w, h) = (a.size[0] as f32, a.size[1] as f32);
    let (x0, y0, x1, y1) = ((uv.left() * w) as usize, (uv.top() * h) as usize, (uv.right() * w) as usize, (uv.bottom() * h) as usize);
    if x1 <= x0 || y1 <= y0 || x1 > a.size[0] || y1 > a.size[1] {
        return true;
    }
    for y in y0..y1 {
        for x in x0..x1 {
            if a.alpha[y * a.size[0] + x] > 0 {
                return false;
            }
        }
    }
    true
}

/// blur された lit glyph pixels (coverage × gradient): CSS `drop-shadow(0 0 r color)`
/// は element の alpha の σ = r / 2 の Gaussian で、その下に描画される。`ppp`: bitmap
/// pixels。quads の coordinates の unit あたり。
fn rasterize_glow(atlas: &Coverage, j: &GlowJob, ppp: f32, scratch: &mut Vec<f32>) -> Option<(ColorImage, Rect)> {
    let sigma = (j.radius * 0.5 * ppp).max(0.3);
    let pad = (sigma * 3.0).ceil() + 2.0;
    let bounds = j.quads.iter().map(|q| q.0).chain(j.pills.iter().map(|p| p.0)).fold(Rect::NOTHING, |a, r| a.union(r));
    if !bounds.is_positive() {
        return None;
    }
    let origin = bounds.min - Vec2::splat(pad / ppp);
    let w = (bounds.width() * ppp + pad * 2.0).ceil() as usize;
    let h = (bounds.height() * ppp + pad * 2.0).ceil() as usize;
    if w == 0 || h == 0 || w * h > 4_000_000 {
        return None;
    }
    scratch.clear();
    scratch.resize(w * h, 0.0);
    for &(r, radius) in &j.pills {
        paint_pill(scratch, w, h, (r.min - origin) * ppp, r.size() * ppp, radius * ppp, ppp);
    }
    let (aw, ah) = (atlas.size[0] as f32, atlas.size[1] as f32);
    for &(r, uv, letter, letters, weight) in &j.quads {
        let (alpha, _) = lit_gradient(&r, letter, letters, j.word, &j.look, j.by_letter, j.rtl);
        let tx0 = (uv.left() * aw).round() as isize;
        let ty0 = (uv.top() * ah).round() as isize;
        let tw = ((uv.right() - uv.left()) * aw).round() as isize;
        let th = ((uv.bottom() - uv.top()) * ah).round() as isize;
        if tw <= 0 || th <= 0 {
            continue;
        }
        // bitmap pixels における destination box (glyphs は line により少し scaled される場合がある)。
        let dx0 = (r.left() - origin.x) * ppp;
        let dy0 = (r.top() - origin.y) * ppp;
        let dw = r.width() * ppp;
        let dh = r.height() * ppp;
        let (ix0, iy0) = (dx0.floor().max(0.0) as usize, dy0.floor().max(0.0) as usize);
        let (ix1, iy1) = (((dx0 + dw).ceil() as usize).min(w), ((dy0 + dh).ceil() as usize).min(h));
        // Bilinear で、glyph 自身の texels の外側には何もない: atlas と異なる scale では、
        // nearest-texel picks は rows を drop または double し、edges は jagged になる。
        let texel = |x: isize, y: isize| -> f32 {
            if x < 0 || y < 0 || x >= tw || y >= th {
                return 0.0;
            }
            atlas.alpha.get((ty0 + y) as usize * atlas.size[0] + (tx0 + x) as usize).map_or(0.0, |&p| p as f32 / 255.0)
        };
        for y in iy0..iy1 {
            let fy = (y as f32 + 0.5 - dy0) / dh * th as f32 - 0.5;
            let (sy, ky) = (fy.floor() as isize, fy - fy.floor());
            for x in ix0..ix1 {
                let fx = (x as f32 + 0.5 - dx0) / dw * tw as f32 - 0.5;
                let (sx, kx) = (fx.floor() as isize, fx - fx.floor());
                let top = texel(sx, sy) * (1.0 - kx) + texel(sx + 1, sy) * kx;
                let bottom = texel(sx, sy + 1) * (1.0 - kx) + texel(sx + 1, sy + 1) * kx;
                let cov = top * (1.0 - ky) + bottom * ky;
                if cov <= 0.0 {
                    continue;
                }
                let screen_x = origin.x + (x as f32 + 0.5) / ppp;
                let a = cov * alpha(screen_x) * weight;
                let d = &mut scratch[y * w + x];
                *d = (*d + a - *d * a).min(1.0);
            }
        }
    }
    gaussian(scratch, w, h, sigma);
    let pixels = scratch
        .iter()
        .map(|v| {
            let a = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            Color32::from_rgba_premultiplied(a, a, a, a)
        })
        .collect();
    let img = ColorImage { size: [w, h], source_size: vec2(w as f32, h as f32), pixels };
    Some((img, Rect::from_min_size(origin, vec2(w as f32, h as f32) / ppp)))
}

/// word の glow image が依存するもの。blur を通して見えないほど小さい steps で: その
/// word 内の glyphs の places、gradient と radius。word がどこにあるかではない。
fn glow_source(j: &GlowJob, bounds: Rect, ppp: f32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let step = |v: f32| (v * 4.0).round() as i32;
    for r in j.quads.iter().map(|q| q.0).chain(std::iter::once(j.word)) {
        [step(r.left() - bounds.left()), step(r.top() - bounds.top()), step(r.right() - bounds.left()), step(r.bottom() - bounds.top())].hash(&mut h);
    }
    // glyphs も同様: 別の weight が同じ boxes を設定できる。
    for q in &j.quads {
        [q.1.min.x, q.1.min.y, q.1.max.x, q.1.max.y].map(f32::to_bits).hash(&mut h);
    }
    let gradient = |v: f32| (v * 64.0).round() as i32;
    (gradient(j.look.start), gradient(j.look.end), j.radius.to_bits(), ppp.to_bits(), j.by_letter, j.rtl).hash(&mut h);
    h.finish().max(1)
}

/// Gaussian blur: 小さい σ では true kernel (Skia の cut-off は 2)、そうでなければ axis ごとに 3 回の box passes
/// (browsers が大きな blurs に使うもの)。σ が 1 未満の boxes は 1 つの
/// 3-tap box になり、soft ではなく blocky に見える。
fn gaussian(buf: &mut [f32], w: usize, h: usize, sigma: f32) {
    if sigma < 2.0 {
        let r = (sigma * 3.0).ceil() as usize;
        let mut k: Vec<f32> = (0..=2 * r).map(|i| (-(i as f32 - r as f32).powi(2) / (2.0 * sigma * sigma)).exp()).collect();
        let sum: f32 = k.iter().sum();
        k.iter_mut().for_each(|v| *v /= sum);
        let mut tmp = vec![0.0f32; buf.len()];
        convolve(buf, &mut tmp, w, h, &k, true);
        convolve(&tmp, buf, w, h, &k, false);
        return;
    }
    // n = 3 の box sizes (W3C filter effects / "boxes for gauss")。
    let n = 3.0f32;
    let ideal = (12.0 * sigma * sigma / n + 1.0).sqrt();
    let mut wl = ideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wu = wl + 2;
    let m_ideal = (12.0 * sigma * sigma - n * (wl * wl) as f32 - 4.0 * n * wl as f32 - 3.0 * n) / (-4.0 * wl as f32 - 4.0);
    let m = m_ideal.round() as i32;
    let mut tmp = vec![0.0f32; buf.len()];
    for i in 0..3 {
        let size = if i < m { wl } else { wu };
        let r = ((size - 1) / 2).max(0) as usize;
        if r == 0 {
            continue;
        }
        box_pass(buf, &mut tmp, w, h, r, true);
        box_pass(&tmp, buf, w, h, r, false);
    }
}

/// separable kernel の 1 axis (奇数 length、centred)。edges を超えると zero。
fn convolve(src: &[f32], dst: &mut [f32], w: usize, h: usize, k: &[f32], horizontal: bool) {
    let r = (k.len() / 2) as isize;
    let (n, lines) = if horizontal { (w, h) } else { (h, w) };
    let at = |line: usize, i: usize| if horizontal { line * w + i } else { i * w + line };
    for line in 0..lines {
        for i in 0..n {
            let mut acc = 0.0;
            for (j, kv) in k.iter().enumerate() {
                let s = i as isize + j as isize - r;
                if s >= 0 && (s as usize) < n {
                    acc += src[at(line, s as usize)] * kv;
                }
            }
            dst[at(line, i)] = acc;
        }
    }
}

/// alpha bitmap への romanization pill。egui の rect のように anti-aliased: 5% fill と
/// その内側の 1-point 10% border (`min`/`size`/`radius` は bitmap pixels)。
fn paint_pill(buf: &mut [f32], w: usize, h: usize, min: Vec2, size: Vec2, radius: f32, ppp: f32) {
    let radius = radius.min(size.x * 0.5).min(size.y * 0.5);
    let half = size * 0.5;
    let centre = min + half;
    let (x0, y0) = (min.x.floor().max(0.0) as usize, min.y.floor().max(0.0) as usize);
    let (x1, y1) = (((min.x + size.x).ceil() as usize).min(w), ((min.y + size.y).ceil() as usize).min(h));
    let over = |d: &mut f32, a: f32| *d = (*d + a - *d * a).min(1.0);
    for y in y0..y1 {
        for x in x0..x1 {
            // rounded box への signed distance。内側では negative。
            let p = vec2(x as f32 + 0.5, y as f32 + 0.5) - centre;
            let q = vec2(p.x.abs(), p.y.abs()) - half + Vec2::splat(radius);
            let d = vec2(q.x.max(0.0), q.y.max(0.0)).length() + q.x.max(q.y).min(0.0) - radius;
            let inside = (0.5 - d).clamp(0.0, 1.0);
            let border = inside - (0.5 - (d + ppp)).clamp(0.0, 1.0);
            let px = &mut buf[y * w + x];
            over(px, 0.05 * inside);
            over(px, 0.1 * border);
        }
    }
}

fn box_pass(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, horizontal: bool) {
    let (n, lines) = if horizontal { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| if horizontal { line * w + i } else { i * w + line };
    let norm = 1.0 / (2 * r + 1) as f32;
    for line in 0..lines {
        let mut acc = 0.0;
        for i in 0..=r.min(n - 1) {
            acc += src[idx(line, i)];
        }
        for i in 0..n {
            dst[idx(line, i)] = acc * norm;
            if i + r + 1 < n {
                acc += src[idx(line, i + r + 1)];
            }
            if i >= r {
                acc -= src[idx(line, i - r)];
            }
        }
    }
}

// ------------------------------------------------------------------ instrumental

/// polygon としての music note (Material Symbols `music_note`、24-unit viewBox)。
fn note_polygon() -> &'static [Pos2] {
    static NOTE: std::sync::OnceLock<Vec<Pos2>> = std::sync::OnceLock::new();
    NOTE.get_or_init(|| svg_path("M10 21q-1.65 0-2.825-1.175T6 17t1.175-2.825T10 13q.575 0 1.063.138t.937.412V4q0-.425.288-.712T13 3h4q.425 0 .713.288T18 4v2q0 .425-.288.713T17 7h-3v10q0 1.65-1.175 2.825T10 21"))
}

/// polyline への minimal な SVG path reader (M L H V Q T Z、absolute と relative)。
fn svg_path(d: &str) -> Vec<Pos2> {
    let mut toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, toks: &mut Vec<String>| {
        if !cur.is_empty() {
            toks.push(std::mem::take(cur));
        }
    };
    for c in d.chars() {
        if c.is_ascii_alphabetic() {
            flush(&mut cur, &mut toks);
            toks.push(c.to_string());
        } else if (c == '-' && !cur.is_empty() && !cur.ends_with('e')) || (c == '.' && cur.contains('.')) {
            // 符号、または 2 つ目の decimal point は、次の number を開始する。
            flush(&mut cur, &mut toks);
            cur.push(c);
        } else if c == ' ' || c == ',' {
            flush(&mut cur, &mut toks);
        } else {
            cur.push(c);
        }
    }
    flush(&mut cur, &mut toks);
    let mut out = Vec::new();
    let (mut p, mut start) = (pos2(0.0, 0.0), pos2(0.0, 0.0));
    let mut ctrl: Option<Pos2> = None;
    let mut i = 0;
    let mut cmd = 'M';
    let num = |toks: &[String], i: &mut usize| -> f32 {
        let v = toks.get(*i).and_then(|t| t.parse().ok()).unwrap_or(0.0);
        *i += 1;
        v
    };
    let quad = |out: &mut Vec<Pos2>, a: Pos2, c: Pos2, b: Pos2| {
        for k in 1..=8 {
            let t = k as f32 / 8.0;
            let u = 1.0 - t;
            out.push(pos2(u * u * a.x + 2.0 * u * t * c.x + t * t * b.x, u * u * a.y + 2.0 * u * t * c.y + t * t * b.y));
        }
    };
    while i < toks.len() {
        if toks[i].chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            cmd = toks[i].chars().next().unwrap();
            i += 1;
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { p.to_vec2() } else { Vec2::ZERO };
        match cmd.to_ascii_uppercase() {
            'M' => {
                p = pos2(num(&toks, &mut i), num(&toks, &mut i)) + base;
                start = p;
                out.push(p);
                cmd = if rel { 'l' } else { 'L' };
                ctrl = None;
            }
            'L' => {
                p = pos2(num(&toks, &mut i), num(&toks, &mut i)) + base;
                out.push(p);
                ctrl = None;
            }
            'H' => {
                let x = num(&toks, &mut i);
                p = pos2(if rel { p.x + x } else { x }, p.y);
                out.push(p);
                ctrl = None;
            }
            'V' => {
                let y = num(&toks, &mut i);
                p = pos2(p.x, if rel { p.y + y } else { y });
                out.push(p);
                ctrl = None;
            }
            'Q' => {
                let c = pos2(num(&toks, &mut i), num(&toks, &mut i)) + base;
                let b = pos2(num(&toks, &mut i), num(&toks, &mut i)) + base;
                quad(&mut out, p, c, b);
                ctrl = Some(c);
                p = b;
            }
            'T' => {
                let c = ctrl.map_or(p, |c| p + (p - c));
                let b = pos2(num(&toks, &mut i), num(&toks, &mut i)) + base;
                quad(&mut out, p, c, b);
                ctrl = Some(c);
                p = b;
            }
            'Z' => {
                p = start;
                out.push(p);
                ctrl = None;
            }
            _ => i += 1,
        }
    }
    out
}

fn point_in_polygon(poly: &[Pos2], p: Pos2) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// viewBox x における wave の top edge。2 つの paths の間で morphing し (`m`: 0 high, 1 low)、
/// `flatten` によりその base (y = 4) に向けて flattened される。
fn wave_y(x: f32, m: f32, flatten: f32) -> f32 {
    // `M -4 3 Q 1 2 5 3 Q 10 4 14 3 Q 18 2 22 3 Q 26 4 30 3`。low path は
    // y = 3 を中心に control points を mirror する。対応する command lists は point ごとに interpolate する。
    let segs: [(f32, f32, f32, f32); 4] = [(-4.0, 1.0, 5.0, 2.0), (5.0, 10.0, 14.0, 4.0), (14.0, 18.0, 22.0, 2.0), (22.0, 26.0, 30.0, 4.0)];
    let (a, c, b, high) = *segs.iter().find(|s| x <= s.2).unwrap_or(&segs[3]);
    // x(t) = (1-t)^2 a + 2(1-t)t c + t^2 b; [0, 1] で t を解く。
    let qa = a - 2.0 * c + b;
    let qb = 2.0 * (c - a);
    let qc = a - x;
    let t = if qa.abs() < 1e-6 {
        -qc / qb
    } else {
        let disc = (qb * qb - 4.0 * qa * qc).max(0.0).sqrt();
        let t1 = (-qb + disc) / (2.0 * qa);
        let t2 = (-qb - disc) / (2.0 * qa);
        if (0.0..=1.0).contains(&t1) { t1 } else { t2 }
    }
    .clamp(0.0, 1.0);
    let cy = lerp(high, 6.0 - high, m);
    let y = (1.0 - t) * (1.0 - t) * 3.0 + 2.0 * (1.0 - t) * t * cy + t * t * 3.0;
    4.0 - (4.0 - y) * flatten
}

#[allow(clippy::too_many_arguments)]
fn paint_instrumental(painter: &egui::Painter, glow: &mut Glow, ctx: &egui::Context, cfg: &Cfg, b: &Block, xf: &Xf, t: f64, now: f64, st: LineState, dim: f32, content_w: f32) -> bool {
    let em = cfg.inst_em();
    if cfg.instrumental != Instrumental::Note {
        return paint_break(painter, cfg, b, xf, t, now, st, dim, content_w);
    }
    // icon: 高さ 1 em、幅 4/3 em、edge に向けて 1/3 em 引かれる。viewBox 24 はその中央にある。
    let box_x = match b.align {
        Align::Left => -em / 3.0,
        Align::Right => content_w - em,
        Align::Center => (content_w - em * 4.0 / 3.0) * 0.5,
    };
    let row_h = cfg.line_h();
    let top = cfg.padding + (row_h - em) * 0.5;
    let unit = em / 24.0;
    let vb_origin = pos2(box_x + (em * 4.0 / 3.0 - em) * 0.5, top);
    let to_screen = |p: Pos2| xf.point(vb_origin + p.to_vec2() * unit);
    let e = t - b.start;
    let d = b.dur.max(0.001);
    // Fill opacity: start から 150 ms かけて in、line の後 0.5 s かけて out。
    let mut fill_a = if st.selected && e >= 0.0 { EASE.at((e / 0.15) as f32) } else { 0.0 };
    if let Some(x) = st.exit {
        fill_a = 1.0 - EASE.at(((now - x) / FADE_OUT) as f32);
    }
    // pixel の fraction の steps で: その間、下の textures は保持される。
    let p = ((e / d).clamp(0.0, 1.0) as f32 * 128.0).round() / 128.0;
    // Clip: 24-unit box の translateY(78%) -> translateY(-4%)、linear。wave は
    // flatten し (scaleY 1.2 -> 0, ease-in)、1.25 s ごとに high <-> low を morph する。
    let travel = lerp(0.78, -0.04, p) * 24.0;
    let flatten = lerp(1.2, 0.0, EASE_IN.at(p));
    let phase = ((e.max(0.0) % 1.25) / 1.25) as f32;
    let m = (EASE_IN_OUT.at(if phase < 0.5 { phase * 2.0 } else { (1.0 - phase) * 2.0 }) * 8.0).round() / 8.0;
    let sz =(em * ctx.pixels_per_point()).ceil() as usize + 2;
    let rect = Rect::from_min_max(to_screen(pos2(0.0, 0.0)), to_screen(pos2(24.0, 24.0)));
    let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let note_tex = glow.note_texture(ctx, sz);
    painter.image(note_tex, rect, full, theme::with_alpha(Color32::WHITE, dim));
    if fill_a > 0.0 {
        // `feGaussianBlur stdDeviation=5` (viewBox units)。fill の下で 0.6。
        let sigma = 5.0 * sz as f32 / 24.0;
        let pad = (sigma * 3.0).ceil() as usize;
        let gpad = pad as f32 / sz as f32 * 24.0;
        let grect = Rect::from_min_max(to_screen(pos2(-gpad, -gpad)), to_screen(pos2(24.0 + gpad, 24.0 + gpad)));
        let key = (sz, (p * 128.0).round() as u32, (m * 8.0).round() as u32);
        let ((gt, guv), (ft, fuv)) = match glow.note_images(ctx, key) {
            Some(images) => images,
            None => {
                let mask = glow.note_mask(sz);
                let mut fill = vec![0.0f32; sz * sz];
                for y in 0..sz {
                    for x in 0..sz {
                        let v = mask[y * sz + x];
                        if v <= 0.0 {
                            continue;
                        }
                        let q = pos2((x as f32 + 0.5) / sz as f32 * 24.0, (y as f32 + 0.5) / sz as f32 * 24.0);
                        // clip は wave shape とその下の rect (y >= 3.9) を下へ移動したもの。
                        if q.y >= wave_y(q.x, m, flatten).min(3.9) + travel {
                            fill[y * sz + x] = v;
                        }
                    }
                }
                let gw = sz + pad * 2;
                let mut g = vec![0.0f32; gw * gw];
                for y in 0..sz {
                    for x in 0..sz {
                        g[(y + pad) * gw + x + pad] = fill[y * sz + x];
                    }
                }
                gaussian(&mut g, gw, gw, sigma);
                let under = glow.set_tex(ctx, 1, mask_image(&g, gw, 0.6));
                let over = glow.set_tex(ctx, 2, mask_image(&fill, sz, 1.0));
                glow.note_fill = Some(key);
                (under, over)
            }
        };
        painter.image(gt, grect, guv, theme::with_alpha(cfg.active, fill_a));
        painter.image(ft, rect, fuv, theme::with_alpha(cfg.active, fill_a));
    }
    (st.selected && e >= 0.0 && e <= d) || st.exit.is_some()
}

fn mask_image(v: &[f32], w: usize, a: f32) -> ColorImage {
    ColorImage {
        size: [w, v.len() / w],
        source_size: vec2(w as f32, (v.len() / w) as f32),
        pixels: v
            .iter()
            .map(|v| {
                let q = ((v * a).clamp(0.0, 1.0) * 255.0).round() as u8;
                Color32::from_rgba_premultiplied(q, q, q, q)
            })
            .collect(),
    }
}

impl Glow {
    /// `sz` pixels square における note の coverage (2x2 supersampled)、cached。
    fn note_mask(&mut self, sz: usize) -> Arc<Vec<f32>> {
        if let Some((s, m)) = &self.note
            && *s == sz
        {
            return m.clone();
        }
        let poly = note_polygon();
        let mut out = vec![0.0f32; sz * sz];
        for y in 0..sz {
            for x in 0..sz {
                let mut c = 0;
                for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                    let q = pos2((x as f32 + ox) / sz as f32 * 24.0, (y as f32 + oy) / sz as f32 * 24.0);
                    if point_in_polygon(poly, q) {
                        c += 1;
                    }
                }
                out[y * sz + x] = c as f32 / 4.0;
            }
        }
        let m = Arc::new(out);
        self.note = Some((sz, m.clone()));
        m
    }

    fn note_texture(&mut self, ctx: &egui::Context, sz: usize) -> TextureId {
        if let Some((s, t)) = &self.note_tex
            && *s == sz
        {
            return t.id();
        }
        let mask = self.note_mask(sz);
        let t = ctx.load_texture("lyric-note", mask_image(&mask, sz, 1.0), TextureOptions::LINEAR);
        let id = t.id();
        self.note_tex = Some((sz, t));
        id
    }

    /// 最後に描画された note の glow と fill。それが `key` が求めるものである場合。
    fn note_images(&mut self, ctx: &egui::Context, key: (usize, u32, u32)) -> Option<((TextureId, Rect), (TextureId, Rect))> {
        if self.note_fill != Some(key) {
            return None;
        }
        let now = ctx.input(|i| i.time);
        let mut kept = |slot: u32| {
            self.textures.get_mut(&(u64::MAX, usize::MAX, slot, 0)).map(|(s, used)| {
                *used = now;
                (s.tex.id(), s.uv())
            })
        };
        Some((kept(1)?, kept(2)?))
    }

    /// この frame の instrumental note の fill または glow と、それが cover する texture の部分。
    fn set_tex(&mut self, ctx: &egui::Context, slot: u32, img: ColorImage) -> (TextureId, Rect) {
        let key = (u64::MAX, usize::MAX, slot, 0);
        let now = ctx.input(|i| i.time);
        let old = self.textures.remove(&key).map(|(s, _)| s);
        let s = self.upload(ctx, old, img, "lyric-instrumental");
        let out = (s.tex.id(), s.uv());
        self.textures.insert(key, (s, now));
        out
    }
}

/// Dev hook: YTM_LYR_OFF=glow,blur,view はそれらの parts を除外する (memory breakdowns)。
pub fn dev_off(what: &str) -> bool {
    static OFF: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    OFF.get_or_init(|| std::env::var("YTM_LYR_OFF").unwrap_or_default()).split(',').any(|x| x == what)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_rewritten_in_place() {
        let ctx = egui::Context::default();
        let img = |w: usize, h: usize| ColorImage::filled([w, h], Color32::WHITE);
        let mut g = Glow::default();
        let a = g.upload(&ctx, None, img(100, 40), "t");
        assert_eq!(a.size, [128, 64]);
        let id = a.tex.id();
        // より小さく、slot 内で少し大きく: 同じ texture を部分的に描画する。
        let b = g.upload(&ctx, Some(a), img(60, 30), "t");
        assert_eq!((b.tex.id(), b.used), (id, [60, 30]));
        assert_eq!(b.uv().max, pos2(60.0 / 128.0, 30.0 / 64.0));
        let c = g.upload(&ctx, Some(b), img(120, 60), "t");
        assert_eq!(c.tex.id(), id);
        // Outgrown: 新しい texture。古いものは、収まる次の image のために保持される。
        let d = g.upload(&ctx, Some(c), img(300, 40), "t");
        assert_ne!(d.tex.id(), id);
        assert_eq!(g.spare.len(), 1);
        let e = g.upload(&ctx, None, img(90, 50), "t");
        assert_eq!(e.tex.id(), id);
        // 小さい image に対して大きすぎる: 再利用されない。
        let f = g.upload(&ctx, Some(d), img(10, 10), "t");
        assert_eq!(f.size, [64, 64]);
    }

    #[test]
    fn bezier_matches_css_ease() {
        // CSS `ease` (cubic-bezier(0.25, 0.1, 0.25, 1)) の reference values。
        assert!((EASE.at(0.5) - 0.8024).abs() < 0.002);
        assert!((EASE.at(0.25) - 0.4094).abs() < 0.002);
        assert!((EASE_IN.at(0.5) - 0.3153).abs() < 0.002);
        assert_eq!(EASE.at(0.0), 0.0);
        assert_eq!(EASE.at(1.0), 1.0);
    }

    #[test]
    fn parts_split_on_spaces_with_prorated_time() {
        let p = Part { start: 1000, dur: 1000, text: "ab cd".into(), bg: false };
        let t = split_part(&p);
        assert_eq!(t.len(), 3);
        assert!((t[0].start - 1.0).abs() < 1e-9 && (t[0].dur - 0.5).abs() < 1e-9);
        assert!(t[1].space);
        assert!((t[2].start - 1.5).abs() < 1e-9);
    }

    #[test]
    fn rtl_lines_run_from_the_right() {
        let mut fonts = egui::epaint::text::Fonts::new(Default::default(), egui::FontDefinitions::default());
        let mut fv = fonts.with_pixels_per_point(1.0);
        let font = FontId::proportional(20.0);
        let line = |text: &str| line_synced_parts(&Line { start: 0, dur: 1000, text: text.into(), ..Default::default() }).iter().flat_map(split_part).collect::<Vec<_>>();
        let x = |f: &Flow, word: &str| f.words.iter().find(|w| w.text == word).unwrap().pos.x;
        // Hebrew は右から読む。その内側の English はその順序を保つ。
        let f = flow(&mut fv, line("שלום עולם hello world"), &font, 1000.0, 27.0, Align::Right, true, 0.0, 0.0);
        assert!(x(&f, "שלום") > x(&f, "עולם"));
        assert!(x(&f, "עולם") > x(&f, "world"));
        assert!(x(&f, "world") > x(&f, "hello"));
        // Hebrew phrase を含む English line: phrase のみが反転する。
        let f = flow(&mut fv, line("my song שלום עולם remix"), &font, 1000.0, 27.0, Align::Left, false, 0.0, 0.0);
        assert!(x(&f, "song") < x(&f, "עולם") && x(&f, "עולם") < x(&f, "שלום") && x(&f, "שלום") < x(&f, "remix"));
        // 長い line は edge を超えるのではなく wrap する。
        let f = flow(&mut fv, line(&"word ".repeat(40)), &font, 300.0, 27.0, Align::Left, false, 0.0, 0.0);
        assert!(f.height > 27.0 && f.words.iter().all(|w| w.pos.x + w.w <= 300.0 + 0.5));
    }

    /// 2 words の RTL phrase の各 word が landing する場所。以前と現在の layout で、
    /// app の fonts を使用: 最初の word は右に属する (古い layout は左に置いた)。
    /// Hebrew と Arabic 用に app が fallback する system fonts が必要。
    /// `cargo test --release -- --ignored rtl_word_positions --nocapture`
    #[test]
    #[ignore]
    fn rtl_word_positions() {
        let ctx = shot_ctx();
        let font = crate::theme::semibold(26.0);
        for (a, b) in [("אבג", "דהו"), ("عمر", "دياب")] {
            let text = format!("{a} {b}");
            let mean = |g: &Galley, w: &str| {
                let xs: Vec<f32> = g.rows.iter().flat_map(|r| r.row.glyphs.iter()).filter(|gl| w.contains(gl.chr)).map(|gl| gl.pos.x).collect();
                xs.iter().sum::<f32>() / xs.len().max(1) as f32
            };
            let (before, after) = ctx.fonts_mut(|f| (f.layout_no_wrap(text.clone(), font.clone(), Color32::WHITE), f.layout_job(crate::bidi::job(&text, font.clone(), Color32::WHITE))));
            println!("{text}: before first word x {:.0}, second {:.0} | after first {:.0}, second {:.0}", mean(&before, a), mean(&before, b), mean(&after, a), mean(&after, b));
            assert!(mean(&after, a) > mean(&after, b), "{text}: the first word should be on the right");
        }
    }

    /// Paused では、view は settle し、その後 frames を求めない。他のものがそれを起こす frames の間の
    /// gaps がどれだけ長くても。
    #[test]
    fn paused_lyrics_stop_asking_for_frames() {
        let ctx = shot_ctx();
        let words = |at: i32| (0..4).map(|k| Part { start: at + k * 1000, dur: 900, text: format!("word{k} "), bg: false }).collect::<Vec<_>>();
        let lines: Vec<Line> = (0..6).map(|i| Line { start: i * 4000, dur: 3900, text: "word0 word1 word2 word3".into(), parts: words(i * 4000), ..Default::default() }).collect();
        let lyrics = Lyrics { lines, sync: Sync::Word, provider: crate::lyrics::Provider::BLyricsRich, language: None, songwriters: vec![], unison: None };
        let style: &'static LyricStyle = Box::leak(Box::new(LyricStyle::default()));
        let mut view = View::default();
        // (frame time, song time, playing) → すぐに別の frame を求めたかどうか。
        let mut frame = |now: f64, t: f64, playing: bool| {
            let input = egui::RawInput { time: Some(now), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), ..Default::default() };
            let mut animating = false;
            let mut out = ctx.run_ui(input, |ui| {
                let n = lyrics.lines.len();
                let f = Frame { lyrics: &lyrics, key: 1, roman: (0..n).map(|_| None).collect(), trans: vec![None; n], t, playing, now, rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0)), style, accent: Color32::RED, centered: false, own: Own::default(), fullscreen: false, glass_chip: None, quick_scroll: false, soft: false };
                animating = view.show(ui, f).animating;
            });
            out.textures_delta.clear();
            let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |v| v.repaint_delay);
            animating || delay < std::time::Duration::from_millis(500)
        };
        // word の middle まで playing し、そこで paused。
        let (mut now, t) = (100.0, 5.45);
        for k in 0..90 {
            frame(now, 4.0 + k as f64 / 60.0, true);
            now += 1.0 / 60.0;
        }
        let mut busy = true;
        for _ in 0..240 {
            busy = frame(now, t, false);
            now += 1.0 / 60.0;
        }
        assert!(!busy, "still asking for frames 4 s after pausing");
        // 時々起こされる (別の場所の timer、pointer): そのたびに、animate するものはない。
        for gap in [0.7, 2.0, 2.0, 5.0, 0.3, 2.0] {
            now += gap;
            assert!(!frame(now, t, false), "a frame {gap} s after the last one started animating again");
        }
    }

    /// touch screen 上の指は lyrics を scroll し、flick は coast し続ける。一方、line 上の tap は
    /// 依然としてそこへ jump する。
    #[test]
    fn a_finger_scrolls_the_lyrics_and_a_tap_still_seeks() {
        use egui::{Event, Modifiers, PointerButton, TouchDeviceId, TouchId, TouchPhase};
        let ctx = shot_ctx();
        let lines: Vec<Line> = (0..30).map(|i| Line { start: i * 4000, dur: 3900, text: format!("line {i}"), ..Default::default() }).collect();
        let lyrics = Lyrics { lines, sync: Sync::Line, provider: crate::lyrics::Provider::BLyricsRich, language: None, songwriters: vec![], unison: None };
        let style: &'static LyricStyle = Box::leak(Box::new(LyricStyle::default()));
        let mut view = View::default();
        let mut now = 100.0;
        let touch = |phase, pos| Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos, force: None };
        let press = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        // 1 frame。start で paused。seek 先を返す。
        let mut frame = |view: &mut View, events: Vec<Event>| {
            let input = egui::RawInput { time: Some(now), predicted_dt: 1.0 / 60.0, screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), events, ..Default::default() };
            now += 1.0 / 60.0;
            let mut seek = None;
            let mut out = ctx.run_ui(input, |ui| {
                let n = lyrics.lines.len();
                let f = Frame { lyrics: &lyrics, key: 1, roman: (0..n).map(|_| None).collect(), trans: vec![None; n], t: 0.5, playing: false, now, rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 500.0)), style, accent: Color32::RED, centered: false, own: Own::default(), fullscreen: false, glass_chip: None, quick_scroll: false, soft: false };
                seek = view.show(ui, f).seek;
            });
            out.textures_delta.clear();
            seek
        };
        // 最初に touch し、touch screen があることを認識させる。
        frame(&mut view, vec![touch(TouchPhase::Start, pos2(700.0, 550.0)), touch(TouchPhase::End, pos2(700.0, 550.0))]);
        frame(&mut view, vec![]);
        let top = view.scroll_top;
        // 200 points 上へ、素早く、離す。
        let mut at = pos2(300.0, 400.0);
        frame(&mut view, vec![touch(TouchPhase::Start, at), Event::PointerMoved(at), press(at, true)]);
        for _ in 0..10 {
            at.y -= 20.0;
            frame(&mut view, vec![touch(TouchPhase::Move, at), Event::PointerMoved(at)]);
        }
        let dragged = view.scroll_top - top;
        assert!((150.0..=210.0).contains(&dragged), "dragged {dragged}");
        frame(&mut view, vec![press(at, false), touch(TouchPhase::End, at), Event::PointerGone]);
        let let_go = view.scroll_top;
        for _ in 0..10 {
            frame(&mut view, vec![]);
        }
        assert!(view.scroll_top > let_go + 10.0, "didn't coast: {let_go} → {}", view.scroll_top);
        for _ in 0..120 {
            frame(&mut view, vec![]);
        }
        assert_eq!(view.coast, 0.0, "still coasting");
        // screen 上の line への tap はそこへ jump する。
        let tap = pos2(100.0, 250.0);
        frame(&mut view, vec![touch(TouchPhase::Start, tap), Event::PointerMoved(tap), press(tap, true)]);
        let seek = frame(&mut view, vec![press(tap, false), touch(TouchPhase::End, tap)]);
        assert!(seek.is_some(), "a tap didn't seek");
    }

    /// 下の pictures 用の、headless egui における app の fonts。
    fn shot_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx, "Inter", &[]);
        for _ in 0..2 {
            ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        }
        ctx
    }

    /// galley の glyphs を font atlas から `img` へ描画する。`clip` (y) の間のみ。
    fn blit(img: &mut image::RgbaImage, atlas: &ColorImage, at: Pos2, g: &Galley, rgb: [u8; 3], clip: (f32, f32)) {
        let (w, h) = (img.width() as i64, img.height() as i64);
        for row in &g.rows {
            for gl in &row.row.glyphs {
                let uv = gl.uv_rect;
                if uv.is_nothing() {
                    continue;
                }
                let o = at + row.pos.to_vec2() + gl.pos.to_vec2() + uv.offset;
                for (dy, ty) in (uv.min[1]..uv.max[1]).enumerate() {
                    for (dx, tx) in (uv.min[0]..uv.max[0]).enumerate() {
                        let a = atlas.pixels[ty as usize * atlas.size[0] + tx as usize].a() as f32 / 255.0;
                        let (x, y) = ((o.x + dx as f32).round() as i64, (o.y + dy as f32).round() as i64);
                        if a <= 0.0 || x < 0 || y < 0 || x >= w || y >= h || (y as f32) < clip.0 || (y as f32) >= clip.1 {
                            continue;
                        }
                        let p = img.get_pixel_mut(x as u32, y as u32);
                        for c in 0..3 {
                            p[c] = (p[c] as f32 * (1.0 - a) + rgb[c] as f32 * a) as u8;
                        }
                    }
                }
            }
        }
    }

    /// fallback list にその script 用の font がない PC: system の fallback が 1 つ見つける。
    /// Devanagari font が installed されている必要がある。
    /// `cargo test -- --ignored system_fonts_cover_scripts_the_list_lacks --nocapture`
    #[test]
    #[ignore]
    fn system_fonts_cover_scripts_the_list_lacks() {
        let font = FontId::proportional(30.0);
        let text = "हिजोमै";
        let without = egui::Context::default();
        without.run_ui(Default::default(), |_| {}).textures_delta.clear();
        assert!(!without.fonts_mut(|f| f.has_glyphs(&font, text)), "egui's own fonts have no Devanagari");
        let with = egui::Context::default();
        with.add_font_provider(Arc::new(egui_system_font_provider::SystemFontProvider::new()));
        with.run_ui(Default::default(), |_| {}).textures_delta.clear();
        let g = with.fonts_mut(|f| f.layout_no_wrap(text.into(), font.clone(), Color32::WHITE));
        assert!(with.fonts_mut(|f| f.has_glyphs(&font, text)), "the system's fallback found no font");
        println!("laid out {} wide", g.size().x);
    }

    /// bundled lyric fonts と weights の各々における Devanagari lyric。lines が layout される形で。
    /// `YTM_SHOT=<file.png> cargo test --release -- --ignored devanagari_png --nocapture`
    #[test]
    #[ignore]
    fn devanagari_png() {
        use crate::preset::Weight;
        let ctx = shot_ctx();
        let lyric = "एक त हिजोमै खेर गइगो, आज नि अबेर भइसक्यो";
        let mut rows = Vec::new();
        for name in ["Inter", "DM Sans", "Google Sans Flex", "Figtree", "Instrument Sans", "Segoe UI Variable"] {
            for weight in [Weight::Regular, Weight::Semibold, Weight::Bold] {
                let font = crate::theme::lyric_font_for(name, weight, 30.0, lyric);
                let g = ctx.fonts_mut(|f| f.layout_no_wrap(lyric.into(), font.clone(), Color32::WHITE));
                let glyphs = g.rows.iter().map(|r| r.row.glyphs.len()).sum::<usize>();
                let has = ctx.fonts_mut(|f| f.has_glyphs(&font, "एकतहिजोमैखेरगइ"));
                println!("{name}: family {:?}, {} wide, {glyphs} glyphs, has_glyphs {has}", font.family, g.size().x);
                rows.push(g);
            }
        }
        let atlas = ctx.fonts(|f| f.image());
        let mut img = image::RgbaImage::from_pixel(1000, 50 * rows.len() as u32 + 20, image::Rgba([24, 22, 30, 255]));
        let h = img.height() as f32;
        for (i, g) in rows.iter().enumerate() {
            blit(&mut img, &atlas, pos2(20.0, 10.0 + 50.0 * i as f32), g, [242, 240, 245], (0.0, h));
        }
        img.save(std::env::var("YTM_SHOT").unwrap_or_else(|_| "devanagari.png".into())).unwrap();
    }

    /// view より背の高い lyric line の before/after picture。その 6th row が
    /// 歌われている間: 古い view は line の top に留まった。新しいものはそれに合わせて page down する。
    /// view positions は scroll code のもの (line の top、次に paging rule)。
    /// `YTM_SHOT=<file.png> cargo test --release -- --ignored paging_before_after_png`
    #[test]
    #[ignore]
    fn paging_before_after_png() {
        let ctx = shot_ctx();
        let lyric = "And I keep on running down the same old road that takes me back to you every single night, \
            through the rain and the lights of a city that never learned your name, and I still hear you calling out to me";
        let (width, view_h, font) = (470.0, 230.0, crate::theme::lyric_font_for("Inter", crate::preset::Weight::Bold, 30.0, lyric));
        let lh = 30.0 * 1.333;
        let toks = line_synced_parts(&Line { start: 0, dur: 1000, text: lyric.into(), ..Default::default() }).iter().flat_map(split_part).collect();
        let (words, galleys) = ctx.fonts_mut(|f| {
            let fl = flow(f, toks, &font, width, lh, Align::Left, false, 0.0, 0.0);
            let gs: Vec<Arc<Galley>> = fl.words.iter().map(|w| f.layout_no_wrap(w.text.clone(), font.clone(), Color32::WHITE)).collect();
            (fl.words, gs)
        });
        let labels = ctx.fonts_mut(|f| {
            ["Before (0.2.28): the 6th row is being sung, off the bottom", "After: the view pages down with it"].map(|t| f.layout_no_wrap(t.into(), crate::theme::semibold(16.0), Color32::WHITE))
        });
        let atlas = ctx.fonts(|f| f.image());
        let sung_row = 5.0;
        let y_row = sung_row * lh;
        // Old: line の top。New: view 内の sung row とその次の row。
        let tops = [0.0f32, (y_row + lh * 2.0 - view_h).max(0.0)];
        let (col, pad) = (width + 70.0, 30.0);
        let (iw, ih) = ((col * 2.0) as u32, (view_h + 110.0) as u32);
        let mut img = image::RgbaImage::from_pixel(iw, ih, image::Rgba([24, 22, 30, 255]));
        for (k, top) in tops.iter().enumerate() {
            let x0 = pad + col * k as f32;
            let (v0, v1) = (60.0, 60.0 + view_h);
            blit(&mut img, &atlas, pos2(x0, 20.0), &labels[k], [200, 196, 210], (0.0, ih as f32));
            // view の frame。
            for x in (x0 - 10.0) as u32..(x0 + width + 10.0) as u32 {
                for y in [v0 as u32 - 1, v1 as u32] {
                    img.put_pixel(x, y, image::Rgba([90, 84, 104, 255]));
                }
            }
            for (w, g) in words.iter().zip(&galleys) {
                let row = (w.pos.y / lh).floor();
                let rgb = if row < sung_row { [242, 240, 245] } else if row == sung_row { [196, 160, 255] } else { [110, 106, 120] };
                blit(&mut img, &atlas, pos2(x0 + w.pos.x, v0 + w.pos.y - top), g, rgb, (v0, v1));
            }
        }
        let out = std::env::var("YTM_SHOT").unwrap_or_else(|_| "paging-before-after.png".into());
        img.save(&out).unwrap();
        println!("wrote {out}");
    }

    /// app の fonts を使った right-to-left text の before/after picture (#29)。PNG へ。
    /// `YTM_SHOT=<file.png> cargo test --release -- --ignored rtl_before_after_png`
    #[test]
    #[ignore]
    fn rtl_before_after_png() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx, "Inter", &[]);
        for _ in 0..2 {
            ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        }
        let titles = ["عمرو دياب - تملي معاك", "עומר אדם - תגידו לה", "Fairuz - نسم علينا الهوى (Live)"];
        let lyric = "يا ليل الصب متى غده أقيام الساعة موعده رقد السمار فأرقه أسف للبين يردده";
        let (col, width) = (560.0, 470.0);
        let title_font = crate::theme::semibold(26.0);
        let lyric_font = crate::theme::lyric_font_for("Inter", crate::preset::Weight::Bold, 30.0, lyric);
        // 描画されるすべてのものに対する (position, galley)。
        let mut draw: Vec<(Pos2, Arc<Galley>)> = Vec::new();
        ctx.fonts_mut(|f| {
            for (i, label) in ["Before (0.2.28)", "After"].into_iter().enumerate() {
                draw.push((pos2(30.0 + col * i as f32, 20.0), f.layout_no_wrap(label.into(), crate::theme::bold(20.0), Color32::WHITE)));
            }
            for (k, t) in titles.iter().enumerate() {
                let y = 70.0 + k as f32 * 50.0;
                draw.push((pos2(30.0, y), f.layout_no_wrap(t.to_string(), title_font.clone(), Color32::WHITE)));
                draw.push((pos2(30.0 + col, y), f.layout_job(crate::bidi::job(t, title_font.clone(), Color32::WHITE))));
            }
            // Lyrics: 古い view は words を左から右へ置き、width で wrap した。
            // 新しいものは右から。
            let y = 240.0;
            let (lh, space) = (30.0 * 1.333, text_size(f, " ", &lyric_font).x);
            let mut at = vec2(0.0, 0.0);
            for word in lyric.split(' ') {
                let g = f.layout_no_wrap(word.into(), lyric_font.clone(), Color32::WHITE);
                if at.x > 0.0 && at.x + g.size().x > width {
                    at = vec2(0.0, at.y + lh);
                }
                let w = g.size().x;
                draw.push((pos2(30.0, y) + at, g));
                at.x += w + space;
            }
            let toks = line_synced_parts(&Line { start: 0, dur: 1000, text: lyric.into(), ..Default::default() }).iter().flat_map(split_part).collect();
            let fl = flow(f, toks, &lyric_font, width, 30.0 * 1.333, Align::Right, true, 0.0, 0.0);
            for w in fl.words {
                draw.push((pos2(30.0 + col, y) + w.pos.to_vec2(), f.layout_no_wrap(w.text.clone(), lyric_font.clone(), Color32::WHITE)));
            }
        });
        let atlas = ctx.fonts(|f| f.image());
        let (w, h) = ((col * 2.0) as u32, 470u32);
        let mut img = image::RgbaImage::from_pixel(w, h, image::Rgba([24, 22, 30, 255]));
        // column divider。
        for y in 0..h {
            img.put_pixel(col as u32 - 15, y, image::Rgba([70, 66, 80, 255]));
        }
        for (at, g) in &draw {
            blit(&mut img, &atlas, *at, g, [242, 240, 245], (0.0, h as f32));
        }
        let out = std::env::var("YTM_SHOT").unwrap_or_else(|_| "rtl-before-after.png".into());
        img.save(&out).unwrap();
        println!("wrote {out}");
    }

    #[test]
    fn line_synced_words_are_staggered() {
        let l = Line { start: 2000, dur: 3000, text: "one two  three".into(), ..Default::default() };
        let p = line_synced_parts(&l);
        let words: Vec<_> = p.iter().filter(|p| !p.text.trim().is_empty()).collect();
        assert_eq!(words[1].start, 2050);
        assert_eq!(words[2].start, 2100);
    }

    #[test]
    fn letter_waves_crest_when_lit() {
        // 4 letters の 1 s word: 最後の letter は最初の letter より遅く始まる。
        let w = letter_waves(4, 1.0, 0.9);
        assert!(w[0].0 < w[3].0);
        // duration ゼロの words はすべての letters を一緒に float させる。
        assert!(letter_waves(3, 0.0, 0.9).iter().all(|w| w.0 == 0.0 && (w.1 - 0.9).abs() < 1e-9));
    }

    #[test]
    fn a_soft_blur_isnt_redrawn_for_a_small_change_of_size() {
        assert_eq!(line_step(26.0, 1.004), line_step(26.0, 1.012));
        assert_ne!(line_step(26.0, 0.94), line_step(26.0, 1.012));
        assert_eq!(line_step(2.0, 1.001), line_step(2.0, 1.004));
        assert_ne!(line_step(2.0, 1.0), line_step(2.0, 1.012));
        // わずかに blurred され、正確なままである。
        assert_ne!(line_step(0.5, 1.001), line_step(0.5, 1.002));
    }

    #[test]
    fn a_scroll_curve_grows_with_distance() {
        let curve = [620.0, 16.0, 650.0, 58.0, 12.0];
        // sung line 自体: 下にあり、何も追加されない。
        assert!((curve_duration(0, 10.0, curve) - 0.650).abs() < 1e-6);
        assert!((curve_duration(-3, 10.0, curve) - (0.620 + 4f64.ln() * 0.016)).abs() < 1e-6);
        assert!((curve_duration(3, 10.0, curve) - (0.650 + 4f64.ln() * 0.058 + 0.036)).abs() < 1e-6);
    }

    #[test]
    fn scroll_durations_follow_the_extension() {
        assert!((scroll_duration(0, 10.0) - (0.750 + 2f64.ln() * 0.08 + 0.02)).abs() < 1e-9);
        assert!((scroll_duration(-3, 10.0) - 0.810).abs() < 1e-9);
        assert!((scroll_duration(2, 10.0) - (0.750 + 4f64.ln() * 0.08 + 0.06)).abs() < 1e-9);
    }

    #[test]
    fn gradient_is_soft_and_never_a_box() {
        let look = WordLook { opacity: 1.0, start: 0.5, end: 0.6, glow: 0.0, glow_alpha: 0.5 };
        let word = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 40.0));
        let (f, cuts) = lit_gradient(&word, 0, 1, word, &look, false, false);
        assert_eq!(f(10.0), 1.0);
        assert!(f(55.0) > 0.0 && f(55.0) < 1.0);
        assert_eq!(f(70.0), 0.0);
        assert_eq!(cuts.len(), 2);
    }

    #[test]
    fn note_path_is_closed() {
        let p = note_polygon();
        assert!(p.len() > 20);
        assert!(point_in_polygon(p, pos2(10.0, 17.0)));
        assert!(!point_in_polygon(p, pos2(2.0, 2.0)));
    }
}
