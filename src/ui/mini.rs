//! mini player: 同じ window を細長く縮め、曲、transport、seek line を置き、
//! pin を外さない限り他の window の上に保持する。Ctrl+M または player bar の
//! button で切り替え、strip の expand button (またはその double-click) で戻す。
//!
//! 各 mode はそれぞれの場所を保持する: full window は正確に元の場所へ戻り
//! (最大化されていた場合は再び最大化され)、strip は最後に移動した場所で再び開く。場所は
//! monitor の scale とともに物理 pixel で保持されるため、scaling の異なる monitor 間を
//! 移動しても保持される。起動時は常に full window を開く: mini player で閉じた場合、
//! app は次回のために full window の場所を保存する。
//!
//! Windows では app が strip の window button を自ら描く (`titlebar` 参照)。それ以外では
//! system の frame が残り、独自の close button を持つため、strip はそれを描かない。
//! 最前面に保つかどうかは window manager 次第である (Wayland には要求する方法がない)。
//!
//! card の最上段には lyrics button がある: その場合 body には歌唱中の行だけが表示され、
//! Now playing と同じ単語ごとの見た目になる。cover は card の play/pause である。

use std::time::Duration;

use egui::{Color32, Pos2, Rect, Sense, Ui, Vec2, ViewportCommand, WindowLevel, pos2, vec2};
use serde::{Deserialize, Serialize};

use super::widgets::{self, icon_at, named, paint_cover, text_at};
use super::{Action, App, fmt_time, titlebar};
use crate::theme::{self, icon};

// 変更しやすい判断事項。

/// 初めて開いたときの strip。内容の高さに合わせ、幅は両側により
/// `MIN_W` から `MAX_W` の範囲になる。
pub const SIZE: Vec2 = vec2(400.0, 112.0);
const MIN_W: f32 = 330.0;
const MAX_W: f32 = 720.0;
/// pin を外すまで他の window の上に保持する。
const PINNED_BY_DEFAULT: bool = true;
/// strip の × が行うこと。
const CLOSE: CloseButton = CloseButton::LikeFullWindow;
/// 初回は work area の隅から。
const MARGIN: f32 = 16.0;
const RATING_ICON_SIZE: f32 = 17.0;
/// Unison の credit は、最後の行が最後まで timing されていても、曲の終わり (または crossfade) の
/// 少なくともこの時間前には表示される。
const CREDIT_SECS: f64 = 6.0;
/// 開いた pill を、より多くの曲情報を含む card へ拡大する button: window を shape に
/// clip できる場所 (Windows) でのみ有効。それ以外では card に十分な大きさの window が
/// pill の周囲に対する click を奪ってしまう。
const CARD: bool = cfg!(windows);
const PILL_REST: f32 = 216.0;
const PILL_OPEN: f32 = 290.0 + if CARD { 26.0 } else { 0.0 };
const PILL_HEIGHT: f32 = 56.0;
/// 開いた pill と同じ幅であるため、上下にのみ拡大する。
const CARD_SIZE: Vec2 = vec2(PILL_OPEN, 252.0);
const CARD_RADIUS: f32 = 22.0;
/// card header の高さ: 上部 bar 表示中に lyrics が始まる位置であり、bar が card から
/// 離れる際に slide する距離でもある。
const HEADER_H: f32 = 46.0;
/// pill の window: 常に開いた pill に十分な大きさで、pill は拡大した分だけ描かれるため、
/// hover で window の resize が必要になることはない。pill だけのものであるため、
/// Windows が snap する (そして snap 中と表示する) のは pill である。
const PILL_WINDOW: Vec2 = vec2(PILL_OPEN + 2.0, PILL_HEIGHT + 2.0);
/// card 表示中、または表示への遷移中の window。
const CARD_WINDOW: Vec2 = vec2(PILL_WINDOW.x, CARD_SIZE.y + 2.0);
/// 上向きに開く card のために window が上に移動する距離 (point)。
const CARD_TRAVEL: f32 = CARD_SIZE.y - PILL_HEIGHT;
/// Picture in picture: video 用の mini player で、初めて開いたときの大きさと、最小および
/// 最大の大きさ。その間は video の shape になる (#104)。
const VIDEO_SIZE: Vec2 = vec2(480.0, 270.0);
const VIDEO_MIN: Vec2 = vec2(240.0, 135.0);
const VIDEO_MAX: Vec2 = vec2(1280.0, 720.0);

/// window が1つの size を保ってから video の shape にするまでの時間: app が追従できない
/// resize (desktop が行う Wayland のもの) はその頃には終わっている。Windows は代わりに
/// drag 中も shape を保持し、mpv もそうする。
const SNAP_AFTER: f64 = 0.3;

/// video の shape (`ratio`、高さに対する幅) 内で、`min` と `max` の範囲内の size で、
/// 幅を保持するか、`by_height` の場合は高さを保持する。
fn in_shape(ratio: f32, size: Vec2, by_height: bool, min: Vec2, max: Vec2) -> Vec2 {
    let lo = min.x.max(min.y * ratio);
    let hi = max.x.min(max.y * ratio).max(lo);
    let w = if by_height { size.y * ratio } else { size.x }.clamp(lo, hi);
    vec2(w, w / ratio)
}

/// `from` から `to` への resize が主に高さによるものか。その場合、保持すべきはその側である。
fn height_led(from: Vec2, to: Vec2) -> bool {
    (to.y - from.y).abs() / from.y.max(1.0) > (to.x - from.x).abs() / from.x.max(1.0)
}

/// window が drag または resize されている (それに対する Windows 独自の loop): size を
/// 変更するタイミングではない。Windows のみが伝える。
static MOVING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn moving() -> bool {
    MOVING.load(std::sync::atomic::Ordering::Relaxed)
}

/// Windows 用の picture in picture の shape で、edge の drag 中も保持される:
/// video の高さに対する幅と、size の制限を物理 pixel で表したもの。
#[cfg(windows)]
static SHAPE: std::sync::Mutex<Option<(f32, Vec2, Vec2)>> = std::sync::Mutex::new(None);

/// mini player が表示され、最前面に保持されている。Windows の Show desktop は最前面に保持された
/// window でも最小化するため、その際 window は自ら戻る; ユーザー自身の最小化のみが対象になる。
static ON_TOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// window を他のものの上に保つかどうかを、window 自身の処理にも伝える。
fn set_level(ctx: &egui::Context, on_top: bool) {
    ON_TOP.store(on_top, std::sync::atomic::Ordering::Relaxed);
    ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal }));
}

/// picture in picture の resize 中も video の shape を保持し (Windows; それ以外では
/// resize 終了後に shape になる)、最前面に保持された mini player を最前面に保つ。
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn set_hwnd(hwnd: *mut std::ffi::c_void) {
    #[cfg(windows)]
    shape::init(hwnd);
}

#[cfg(windows)]
mod shape {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetClientRect, GetWindowLongW, GetWindowRect, HWND_TOPMOST, IsIconic, PostMessageW, RegisterWindowMessageW, SC_MINIMIZE, SIZE_MINIMIZED, SW_SHOWNOACTIVATE,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_SIZE, WM_SIZING, WM_SYSCOMMAND, WM_WINDOWPOSCHANGED, WMSZ_BOTTOMLEFT,
        WMSZ_BOTTOM, WMSZ_LEFT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WS_EX_TOPMOST,
    };
    use windows::core::w;

    /// ユーザーが window を最小化した (taskbar button、Win+Down、window menu) もので、
    /// Windows が最初に要求する。Show desktop はそうではない。
    static ASKED: AtomicBool = AtomicBool::new(false);

    /// Windows が window に対する処理を終えた後に、window を戻すために post される
    /// (Show desktop の後、または再び最前面にしたとき)。
    fn restore_msg() -> u32 {
        static MSG: OnceLock<u32> = OnceLock::new();
        // SAFETY: 定数で、NUL 終端された名前である。
        *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("ytm-rs mini player restore")) })
    }

    pub fn init(hwnd: *mut std::ffi::c_void) {
        restore_msg();
        // SAFETY: app 自身の window で、それを作成した thread 上にある; subclass は
        // window が存続する限り存続する。
        if !unsafe { SetWindowSubclass(HWND(hwnd), Some(proc), 3, 0) }.as_bool() {
            log::warn!("picture in picture: couldn't subclass the window");
        }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
        let on_top = super::ON_TOP.load(Ordering::Relaxed);
        match msg {
            WM_ENTERSIZEMOVE => super::MOVING.store(true, Ordering::Relaxed),
            WM_EXITSIZEMOVE => super::MOVING.store(false, Ordering::Relaxed),
            WM_SYSCOMMAND if wparam.0 as u32 & 0xFFF0 == SC_MINIMIZE => ASKED.store(true, Ordering::Relaxed),
            // 要求されずに最小化された: Show desktop (または全て最小化)。ユーザーが移動した先から
            // keyboard を奪わずに戻る。
            WM_SIZE if wparam.0 as u32 == SIZE_MINIMIZED => {
                if !ASKED.swap(false, Ordering::Relaxed) && on_top {
                    log::info!("mini player: minimized by the system while kept on top, showing it again");
                    // SAFETY: app 自身の window である。
                    let _ = unsafe { PostMessageW(Some(hwnd), restore_msg(), WPARAM(0), LPARAM(0)) };
                }
            }
            WM_SIZE => ASKED.store(false, Ordering::Relaxed),
            // 他のものによって最前面から外された (app 自身の unpin は先に `ON_TOP` を clear する):
            // Windows がこの変更を終えたら再び最前面に戻る。
            WM_WINDOWPOSCHANGED if on_top && !topmost(hwnd) => {
                log::info!("mini player: taken off the top while kept there, putting it back");
                // SAFETY: app 自身の window である。
                let _ = unsafe { PostMessageW(Some(hwnd), restore_msg(), WPARAM(0), LPARAM(0)) };
            }
            _ if msg == restore_msg() => {
                if on_top {
                    // SAFETY: app 自身の window で、その thread 上にある。
                    unsafe {
                        if IsIconic(hwnd).as_bool() {
                            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        }
                        if !topmost(hwnd) {
                            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        }
                    }
                }
                return LRESULT(0);
            }
            _ => {}
        }
        // SAFETY: window 自身の message で、受け取ったまま渡される。
        let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        let shape = *super::SHAPE.lock().unwrap();
        let Some((ratio, min, max)) = shape.filter(|_| msg == WM_SIZING) else { return result };
        let (mut outer, mut inner) = (RECT::default(), RECT::default());
        // SAFETY: app 自身の window である; rectangle は自前のものである。
        if unsafe { GetWindowRect(hwnd, &mut outer).is_err() || GetClientRect(hwnd, &mut inner).is_err() } {
            return result;
        }
        // 内側の周囲の frame で、drag される rectangle に含まれる。
        let fx = (outer.right - outer.left) - (inner.right - inner.left);
        let fy = (outer.bottom - outer.top) - (inner.bottom - inner.top);
        // SAFETY: WM_SIZING の場合、lparam は window の提案された rectangle を指す。
        let r = unsafe { &mut *(lparam.0 as *mut RECT) };
        let edge = wparam.0 as u32;
        let size = egui::vec2((r.right - r.left - fx) as f32, (r.bottom - r.top - fy) as f32);
        // mpv と同様: 上端または下端が height を決め、それ以外は width を決める。
        let fit = super::in_shape(ratio, size, edge == WMSZ_TOP || edge == WMSZ_BOTTOM, min, max);
        let (w, h) = (fit.x.round() as i32 + fx, fit.y.round() as i32 + fy);
        // drag された edge の反対側の edge はそのまま保持される。
        if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
            r.left = r.right - w;
        } else {
            r.right = r.left + w;
        }
        if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
            r.top = r.bottom - h;
        } else {
            r.bottom = r.top + h;
        }
        LRESULT(1)
    }

    fn topmost(hwnd: HWND) -> bool {
        // SAFETY: app 自身の window に対する単純な query である。
        let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
        ex as u32 & WS_EX_TOPMOST.0 != 0
    }
}

/// mini player が video (picture in picture) である: 開いたときに video が表示されていた。
static VIDEO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 表示中、または最後に表示されていた mini player が video である。
pub fn video_active() -> bool {
    VIDEO.load(std::sync::atomic::Ordering::Relaxed)
}

/// pill がこの mini player である: video の場合はそうではない。
fn pill_now() -> bool {
    pill_active() && !video_active()
}

static PILL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// strip の代わりに experimental な pill が要求された。settings の隣に保存される:
/// window が開く前に必要である。保存された選択がない場合は strip が使われるため、
/// pill は既存 profile と新規 profile の両方で opt-in のままになる。
pub fn pill_saved(data_dir: &std::path::Path) -> bool {
    std::fs::read_to_string(data_dir.join("mini_style")).is_ok_and(|s| s.trim() == "pill")
}

pub fn save_pill(data_dir: &std::path::Path, on: bool) -> std::io::Result<()> {
    std::fs::write(data_dir.join("mini_style"), if on { "pill" } else { "strip" })
}

/// window が開く前に、この実行の style を確定する。window を透明にする必要があるかを返し、
/// それができるのは OpenGL のものだけである。
pub fn init_pill(data_dir: &std::path::Path, renderer: crate::renderer::Renderer) -> bool {
    let on = renderer == crate::renderer::Renderer::OpenGl && pill_saved(data_dir);
    let _ = PILL.set(on);
    on
}

/// この実行の mini player は pill である。
pub fn pill_active() -> bool {
    *PILL.get_or_init(|| false)
}

/// window `r` 内の幅 `width` の pill で、右 edge に合わせて配置されるため左へ拡大し、
/// 配置された隅に留まる。`low`: window の下部にあり、上向きに開く card が
/// 持ち上げたものである。
fn pill_rect(r: Rect, width: f32, low: bool) -> Rect {
    let top = if low { r.bottom() - 1.0 - PILL_HEIGHT } else { r.top() + 1.0 };
    Rect::from_min_size(pos2(r.right() - 1.0 - width, top), vec2(width, PILL_HEIGHT))
}

/// window `r` 内の card (card の window)。
fn card_rect(r: Rect) -> Rect {
    Rect::from_min_size(pos2(r.right() - 1.0 - CARD_SIZE.x, r.top() + 1.0), CARD_SIZE)
}

/// `rect` の周囲の window の shape (window の隅からの point) で、`radius` の隅を持つ:
/// 左、上、右、下と隅の直径を pixel で表す。edge を越えた point は
/// 滑らかさを保つ。
fn region(rect: Rect, radius: f32, ppp: f32) -> (i32, i32, i32, i32, i32) {
    let r = rect.expand(1.0);
    let d = ((radius + 1.0) * 2.0 * ppp).ceil() as i32;
    ((r.left() * ppp).floor() as i32, (r.top() * ppp).floor() as i32, (r.right() * ppp).ceil() as i32, (r.bottom() * ppp).ceil() as i32, d)
}

/// 上向きに開く card のために window が上に移動する距離 (整数 pixel であるため、
/// 上がってから下がっても開始した場所に戻る)。
fn travel(ppp: f32) -> f32 {
    (CARD_TRAVEL * ppp).round()
}

/// mini player の場所が保存される場所: size が異なるため style ごとに別々である。
fn place_key() -> &'static str {
    if video_active() {
        VIDEO_KEY
    } else if pill_active() {
        "mini_pill_window"
    } else {
        "mini_window"
    }
}

const VIDEO_KEY: &str = "mini_video_window";

/// 初めて開いたときの mini player の size。
fn mini_size() -> Vec2 {
    if video_active() {
        VIDEO_SIZE
    } else if pill_active() {
        PILL_WINDOW
    } else {
        SIZE
    }
}

fn width_limits() -> (f32, f32) {
    if video_active() {
        (VIDEO_MIN.x, VIDEO_MAX.x)
    } else if pill_active() {
        (PILL_WINDOW.x, PILL_WINDOW.x)
    } else {
        (MIN_W, MAX_W)
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq)]
enum CloseButton {
    /// full window の × が行うこと: 終了するか、"Close to tray" で tray に隠す。
    LikeFullWindow,
    /// full window に戻る (expand button の役割でもある)。
    Expand,
}

/// window があった場所: 物理 pixel での外側の隅、point での内側の size、
/// そして当時の monitor の scale と app の zoom (point はその大きさになる)。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    #[serde(default = "unzoomed")]
    pub zoom: f32,
}

fn unzoomed() -> f32 {
    1.0
}

impl Place {
    /// platform が伝えた後の、現在の window の場所。Wayland は app に window の場所を
    /// 教えることは決してなく (移動もさせない): そこでは size のみが対象になる。
    fn current(ctx: &egui::Context) -> Option<Place> {
        let ppp = ctx.pixels_per_point();
        let size = ctx.viewport_rect().size();
        let zoom = ctx.zoom_factor();
        ctx.input(|i| {
            let vp = i.viewport();
            let pos = vp.outer_rect.map_or(Pos2::ZERO, |r| r.min * ppp);
            Some(Place { x: pos.x, y: pos.y, w: size.x, h: size.y, scale: vp.native_pixels_per_point?, zoom })
        })
    }

    fn size(&self) -> Vec2 {
        vec2(self.w, self.h)
    }

    /// 現在の app の zoom での point 単位の size (その後変更されている可能性がある)。
    fn size_at(&self, zoom: f32) -> Vec2 {
        self.size() * (self.zoom / zoom)
    }

    /// 内側の周囲の frame (point) が与えられた場合の、物理 pixel での外側 rectangle。
    fn rect_px(&self, frame: Vec2) -> Rect {
        Rect::from_min_size(pos2(self.x, self.y), (self.size() + frame) * self.scale * self.zoom)
    }

    /// eframe の保存済み window format であるため、mini player で閉じた後に起動すると
    /// full window があった場所で開く。
    fn eframe_window(&self, maximized: bool) -> String {
        format!(
            "(normal_geometry:(outer_position_pixels:Some((x:{:?},y:{:?})),scale_factor:{:?},inner_size_points:(x:{:?},y:{:?})),fullscreen:false,maximized:{maximized})",
            self.x, self.y, self.scale, self.w, self.h
        )
    }
}

/// strip の最初の場所: `area` (物理 pixel) の右下で、その edge から離れ、
/// 内側の周囲に `frame` (point) を持つ window 用。1 point は `scale`
/// 掛ける `zoom` pixel である。
fn corner_place(area: Rect, frame: Vec2, scale: f32, zoom: f32) -> Place {
    let size = mini_size();
    let outer = (size + frame) * scale * zoom;
    let p = area.max - outer - Vec2::splat(MARGIN * scale);
    let p = p.max(area.min);
    Place { x: p.x.round(), y: p.y.round(), w: size.x, h: size.y, scale, zoom }
}

/// `area` (物理 pixel) の中央にある window `size` (point) で、その内側に保持される。
fn centered(area: Rect, size: Vec2, frame: Vec2, scale: f32, zoom: f32) -> Place {
    let outer = (size + frame) * scale * zoom;
    let p = (area.center() - outer / 2.0).max(area.min);
    Place { x: p.x.round(), y: p.y.round(), w: size.x, h: size.y, scale, zoom }
}

/// app が monitor について尋ねられること (system のもの; test では作り物)。
#[derive(Clone, Copy)]
struct Screens {
    /// rectangle (物理 pixel) の一部が接続された monitor 上にあるか。
    on_a_monitor: fn(Rect) -> bool,
    /// taskbar を除いた window の monitor で、物理 pixel 単位。
    work_area: fn() -> Option<Rect>,
}

const SYSTEM: Screens = Screens { on_a_monitor: crate::fullscreen::on_a_monitor, work_area: crate::fullscreen::work_area };

/// 覚えられた strip の size で、制限の範囲内 (その後変更されている可能性がある)。
fn clamp_size(p: Place) -> Place {
    let (min, max) = width_limits();
    // video のものは制限内の任意の高さ; 他のものは1つである。
    let h = if video_active() { p.h.clamp(VIDEO_MIN.y, VIDEO_MAX.y) } else { mini_size().y };
    Place { w: p.w.clamp(min, max), h, ..p }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// 最大化された full window が下りてきて、その通常の場所が分かるのを待っている。
    Unmaximize,
    /// 今すぐ移動と resize を行う。
    Resize,
    /// 別の scale の monitor へ移動した: window がその scale になったら size を決める。
    Rescale(Place),
    /// 新しい layout が表示される前に、window が新しい size に達するのを待っている
    /// (None: 最大化される)。
    Settle(Option<Vec2>),
}

struct Switch {
    to_mini: bool,
    step: Step,
    since: f64,
    /// 開始時点の window の size。
    from: Vec2,
}

/// この frame に描くもの。
#[derive(Clone, Copy, PartialEq)]
pub enum Layout {
    Full,
    Mini,
    /// 背景のみ: 切り替え途中では、window は古い layout に合わなくなり、
    /// 新しい layout の size にまだなっていない。
    Blank,
}

pub struct Mini {
    /// strip が表示されている。
    on: bool,
    pub pinned: bool,
    /// card の lyrics button が on: その body は lyrics である。
    lyrics: bool,
    /// lyrics mode では、card の上部 bar と player control は指されるまで隠れる。
    pub lyrics_autohide: bool,
    /// card は曲の cover art を暗くして背景として表示する。
    pub cover_bg: bool,
    /// 折りたたまれた pill は lyrics 表示中も hover 時の幅を保持する。
    pub pill_extended: bool,
    /// card の cover 背景がどれだけぼかされているか、0–10 (0: 鮮明)。
    pub cover_blur: f32,
    /// card の cover 背景がどれだけ見えるか、percent 単位。
    pub cover_opacity: f32,
    /// card の背景用に現在作られている、ぼかされた cover texture。
    cover_tex: Option<(String, egui::TextureHandle)>,
    /// 折りたたまれた pill の lyric view: Lucid の見た目で、pill の小さい size である。
    pill_lyric_view: super::karaoke::View,
    /// その pill view が layout された frame key。
    pill_lyric_key: u64,
    /// pill が表示する完全な lyrics で、credit は除かれ、その曲と source 用である。
    pill_lyric_lines: Option<crate::lyrics::Lyrics>,
    /// 歌唱中の行の block の高さで、pill の1行 window 用である。
    pill_lyric_h: f32,
    /// pill には今表示すべき歌唱中の行がある。
    pill_lyric_live: bool,
    /// card の lyrics view で、Now playing のものとは別に保持される。
    lyric_view: super::karaoke::View,
    /// その view が layout された frame key で、別の曲では新たに始まる。
    lyric_key: u64,
    /// card が表示する完全な lyrics で、credit は除かれ、その曲と source 用である。
    lyric_lines: Option<crate::lyrics::Lyrics>,
    /// 歌唱中の行の block の高さで、card の1行 window 用である。
    lyric_h: f32,
    /// 右 edge の volume hint が最後に表示されたとき (app time、s)。
    volume_at: f64,
    /// card が最後に pointer を持ったとき: その間 chrome が表示され、離れた後もしばらく
    /// 表示される (app time、s)。
    chrome_at: f64,
    /// strip (または pill) の最後の場所。
    place: Option<Place>,
    /// picture in picture のもの。
    video_place: Option<Place>,
    /// 縮む前の full window のもので、最大化されていたかどうか。
    full: Option<(Place, bool)>,
    was_maximized: bool,
    switch: Option<Switch>,
    /// 要求された切り替えで、window の準備ができたら開始される。
    wanted: Option<bool>,
    /// 現在の layout が現れたときで、その fade-in 用である。
    shown_at: f64,
    /// size limit が最後に送信された scale: winit はそれらを pixel で保持する。
    limits_scale: Option<f32>,
    screens: Screens,
    /// 最大化から戻った後の full window の通常の場所で、元に戻されるまで保持される。
    restored_max: Option<Place>,
    /// pill 用に window が最後に clip された shape。
    shape: Option<(i32, i32, i32, i32, i32)>,
    /// pill が card へ拡大した。
    card: bool,
    /// card は pill から上向きに開く; それ以外は下向き。開くときに選択される。
    up: bool,
    /// window は card の size である (少なくとも要求された)、開いてから閉じるまで。
    tall: bool,
    /// 上向きに開く card のために window が上に移動した: pill はその下部にある。
    lifted: bool,
    /// 要求されて以来 window が card の size に達した (失う可能性がある)。
    grown: bool,
    /// card が最後に要求されたときで、More への double-click の2回目の click が
    /// pointer の下で拡大したものに当たらないようにする。
    card_at: f64,
    /// 表示された video の高さに対する幅で、picture in picture にある間保持される。
    pub video_shape: Option<f32>,
    /// video の shape での picture in picture の最後の size で、resize がどちらの側を変更したかを知るため。
    shaped: Option<Vec2>,
    /// window の size と、それを持ち始めてからの時間。
    sized: Option<(Vec2, f64)>,
    /// video の shape が要求された元の size で、拒否した desktop に再び要求しないため。
    asked_from: Option<Vec2>,
}

impl Mini {
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Self {
        Mini {
            on: false,
            pinned: get("mini_pinned").map_or(PINNED_BY_DEFAULT, |v| v == "1"),
            lyrics: get("mini_lyrics").is_some_and(|v| v == "1"),
            lyrics_autohide: get("mini_lyrics_autohide").is_none_or(|v| v == "1"),
            cover_bg: get("mini_cover_bg").is_none_or(|v| v == "1"),
            pill_extended: get("mini_pill_extended").is_some_and(|v| v == "1"),
            cover_blur: get("mini_cover_blur").and_then(|v| v.parse::<f32>().ok()).unwrap_or(3.0).clamp(0.0, 10.0),
            cover_opacity: get("mini_cover_opacity").and_then(|v| v.parse::<f32>().ok()).unwrap_or(69.0).clamp(0.0, 100.0),
            cover_tex: None,
            pill_lyric_view: Default::default(),
            pill_lyric_key: 0,
            pill_lyric_lines: None,
            pill_lyric_h: 0.0,
            pill_lyric_live: false,
            lyric_view: Default::default(),
            lyric_key: 0,
            lyric_lines: None,
            lyric_h: 0.0,
            volume_at: f64::NEG_INFINITY,
            chrome_at: f64::NEG_INFINITY,
            place: get(place_key()).and_then(|v| serde_json::from_str::<Place>(&v).ok()).map(|p| {
                // より狭く保存された pill (card の button を持つ前) はその右 edge を保持するため、
                // 隅にあるものが画面から部分的に外れて再び開くことはない。
                let x = if pill_active() { p.x + (p.w - PILL_WINDOW.x) * p.scale * p.zoom } else { p.x };
                clamp_size(Place { x, ..p })
            }),
            video_place: get(VIDEO_KEY).and_then(|v| serde_json::from_str::<Place>(&v).ok()),
            full: None,
            was_maximized: false,
            switch: None,
            wanted: None,
            shown_at: f64::NEG_INFINITY,
            limits_scale: None,
            screens: SYSTEM,
            restored_max: None,
            shape: None,
            card: false,
            up: true,
            tall: false,
            lifted: false,
            grown: false,
            card_at: f64::NEG_INFINITY,
            video_shape: None,
            shaped: None,
            sized: None,
            asked_from: None,
        }
    }

    pub(super) fn cover_changed(&mut self) {
        self.cover_tex = None;
    }

    /// picture in picture は video の shape になる: Windows は edge が drag されている間も保持し、
    /// 他の resize は終了後にその shape になり (変更された側を保持し)、
    /// 別の shape の video が現れた場合も同様である。
    fn keep_shape(&mut self, ctx: &egui::Context, now: f64, still: bool) {
        let ratio = self.video_shape.filter(|_| still && self.showing() && video_active() && self.switch.is_none());
        #[cfg(windows)]
        {
            let px = ctx.pixels_per_point();
            *SHAPE.lock().unwrap() = ratio.map(|r| (r, VIDEO_MIN * px, VIDEO_MAX * px));
        }
        let Some(ratio) = ratio else {
            if !self.showing() {
                self.video_shape = None;
            }
            (self.shaped, self.sized, self.asked_from) = (None, None, None);
            return;
        };
        let size = ctx.viewport_rect().size();
        if (size.x / ratio - size.y).abs() < 1.5 {
            (self.shaped, self.asked_from) = (Some(size), None);
            return;
        }
        let since = match self.sized {
            Some((s, since)) if (s - size).length() < 0.5 => since,
            _ => {
                self.sized = Some((size, now));
                now
            }
        };
        if self.asked_from.is_some_and(|a| (a - size).length() < 0.5) {
            return;
        }
        // まだ drag 中である: まだ行わない。(system が行った resize の後では app が button が
        // 離されたことを見られない可能性があるため、pointer では判断できない。)
        if MOVING.load(std::sync::atomic::Ordering::Relaxed) {
            self.sized = Some((size, now));
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }
        let wait = SNAP_AFTER - (now - since);
        if wait > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(wait.max(0.05)));
            return;
        }
        let by_height = self.shaped.is_some_and(|from| height_led(from, size));
        let target = in_shape(ratio, size, by_height, VIDEO_MIN, VIDEO_MAX);
        log::debug!("picture in picture: {size:?} to the video's shape, {target:?}");
        self.asked_from = Some(size);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(target));
    }

    /// window を `rect` で pill (またはその card) に clip する。
    fn shape_to(&mut self, ctx: &egui::Context, rect: Rect, radius: f32) {
        // 戻る途中では、window の size が変わり始めるまで pill は描かれ続ける。
        if self.switch.is_some() {
            return;
        }
        let shape = Some(region(rect.translate(-ctx.viewport_rect().min.to_vec2()), radius, ctx.pixels_per_point()));
        if self.shape != shape {
            self.shape = shape;
            crate::fullscreen::set_window_shape(shape);
        }
    }

    /// pill を card へ拡大する、または戻す。開く際、window は card の size まで下へ拡大し
    /// (pill はその上部に留まる); card は下にだけ余地がある場合を除き上向きに開き、
    /// その場合は拡大後に [`Mini::lift`] が window を上へ移動する。
    fn set_card(&mut self, ctx: &egui::Context, on: bool) {
        self.card = on;
        if on {
            self.card_at = ctx.input(|i| i.time);
        }
        if !on || self.tall {
            return;
        }
        self.up = self.opens_up(ctx);
        self.tall = true;
        self.limits(ctx, true);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(CARD_WINDOW));
    }

    /// 現在の場所にある pill の window から card が上向きに開くかどうか: 下にだけ
    /// 余地がある場合を除く。
    fn opens_up(&self, ctx: &egui::Context) -> bool {
        let outer = ctx.input(|i| i.viewport().outer_rect);
        let (Some(outer), Some(area)) = (outer, (self.screens.work_area)()) else { return self.up };
        let ppp = ctx.pixels_per_point();
        let pill_top = (outer.min.y + 1.0) * ppp;
        let fits_up = pill_top - CARD_TRAVEL * ppp >= area.top();
        let fits_down = pill_top + CARD_SIZE.y * ppp <= area.bottom();
        fits_up || !fits_down
    }

    /// card のために window を上へ移動する (pill は今その下部にある)、または下へ戻し、
    /// pill を画面上の同じ場所に保持する。
    fn lift(&mut self, ctx: &egui::Context, up: bool) {
        let Some(outer) = ctx.input(|i| i.viewport().outer_rect) else { return };
        self.lifted = up;
        let ppp = ctx.pixels_per_point();
        let travel = travel(ppp) * if up { -1.0 } else { 1.0 };
        crate::fullscreen::move_window((outer.min.x * ppp).round() as i32, (outer.min.y * ppp + travel).round() as i32);
    }

    /// card が縮んだ後、pill の size に戻る。
    fn shrink(&mut self, ctx: &egui::Context) {
        if self.lifted {
            self.lift(ctx, false);
        }
        (self.tall, self.grown) = (false, false);
        self.limits(ctx, true);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(PILL_WINDOW));
    }

    /// `p` での pill の場所で、その window 用: card が持ち上げている間はより下になる。
    fn pill_place(&self, p: Place, ppp: f32) -> Place {
        let y = if self.lifted { p.y + travel(ppp) } else { p.y };
        clamp_size(Place { y, ..p })
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string("mini_pinned", if self.pinned { "1" } else { "0" }.into());
        storage.set_string("mini_lyrics", if self.lyrics { "1" } else { "0" }.into());
        storage.set_string("mini_lyrics_autohide", if self.lyrics_autohide { "1" } else { "0" }.into());
        storage.set_string("mini_cover_bg", if self.cover_bg { "1" } else { "0" }.into());
        storage.set_string("mini_pill_extended", if self.pill_extended { "1" } else { "0" }.into());
        storage.set_string("mini_cover_blur", self.cover_blur.to_string());
        storage.set_string("mini_cover_opacity", self.cover_opacity.to_string());
        let strip_key = if pill_active() { "mini_pill_window" } else { "mini_window" };
        for (key, place) in [(strip_key, &self.place), (VIDEO_KEY, &self.video_place)] {
            if let Some(p) = place {
                storage.set_string(key, serde_json::to_string(p).unwrap_or_default());
            }
        }
    }

    /// strip (true) または full window を要求する; [`Mini::take_request`] により開始される。
    pub fn request(&mut self, on: bool) {
        self.wanted = Some(on);
    }

    /// 今開始すべき切り替えがあればそれ (実行中はなし)。
    pub fn take_request(&mut self) -> Option<bool> {
        if self.switch.is_some() {
            return None;
        }
        self.wanted.take()
    }

    /// queue された切り替えが完了した後の行き先: Ctrl+M が反転させるもの。
    pub fn target(&self) -> bool {
        self.wanted.unwrap_or_else(|| self.active())
    }

    /// strip が表示されている、または表示へ向かっている。
    pub fn active(&self) -> bool {
        self.switch.as_ref().map_or(self.on, |s| s.to_mini)
    }

    /// strip が表示されている、または window がどちらかへ切り替え中である: full window の
    /// page と now playing は表示されていない。
    pub fn busy(&self) -> bool {
        self.on || self.switch.is_some()
    }

    /// strip が表示されている (切り替え途中ではない)。
    pub fn showing(&self) -> bool {
        self.on && self.switch.is_none()
    }

    /// pill が表示されている (戻る途中も含む。window の size が変わり始めるまで描かれる):
    /// その周囲の window は透明である。
    pub fn pill_showing(&self) -> bool {
        pill_now() && self.on
    }

    /// この mini player の最後の場所。
    fn place(&self) -> Option<Place> {
        if video_active() { self.video_place } else { self.place }
    }

    fn set_place(&mut self, p: Place) {
        if video_active() {
            self.video_place = Some(clamp_size(p));
        } else {
            self.place = Some(p);
        }
    }

    /// 古い layout は window の size が変わり始めるまで保持される。
    pub fn layout(&self, ctx: &egui::Context) -> Layout {
        match &self.switch {
            Some(sw) if (ctx.viewport_rect().size() - sw.from).length() > 1.0 => Layout::Blank,
            _ if self.on => Layout::Mini,
            _ => Layout::Full,
        }
    }

    /// eframe 自身のものが誤りになる間、eframe の format での full window の場所: strip が
    /// 表示中または戻る途中 (eframe のものは strip のもの)、およびその後も full window が
    /// まだ最大化されている間 (eframe は strip のものを通常 size とした)。
    pub fn full_window(&self) -> Option<String> {
        if self.active() || self.switch.is_some() {
            return self.full.map(|(p, max)| p.eframe_window(max));
        }
        self.restored_max.map(|p| p.eframe_window(true))
    }

    /// 新しい layout は `base` (背景自体の色) から fade in する: page と popup は独自の layer に
    /// 描くため、全ての上に描かれる。
    pub fn fade_in(&self, ctx: &egui::Context, now: f64, base: Color32) {
        if theme::anim_off() {
            return;
        }
        let t = ((now - self.shown_at) / theme::secs(0.18)).clamp(0.0, 1.0) as f32;
        if t >= 1.0 {
            return;
        }
        ctx.request_repaint();
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("mini-fade"));
        ctx.layer_painter(layer).rect_filled(ctx.viewport_rect(), 0.0, base.gamma_multiply(1.0 - theme::ease_out(t)));
    }

    /// strip へ切り替える、または戻す。full window は先に full screen を離れる (呼び出し側の処理)。
    /// `video`: 表示中の video とともに mini player へ移行し、その後それを再生する。
    pub fn toggle(&mut self, ctx: &egui::Context, now: f64, video: bool) {
        if self.switch.is_some() {
            return;
        }
        let to_mini = !self.on;
        if to_mini {
            VIDEO.store(video, std::sync::atomic::Ordering::Relaxed);
        }
        // window の title は追従する (`App::sync_title`)。
        let mut step = Step::Resize;
        self.card = false;
        if to_mini {
            self.was_maximized = ctx.input(|i| i.viewport().maximized == Some(true));
            if self.was_maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
                step = Step::Unmaximize;
            }
        }
        self.switch = Some(Switch { to_mini, step, since: now, from: ctx.viewport_rect().size() });
        ctx.request_repaint();
    }

    pub fn set_pinned(&mut self, ctx: &egui::Context, on: bool) {
        self.pinned = on;
        if self.active() {
            set_level(ctx, on);
        }
    }

    /// frame ごとに1回: 切り替えを駆動し、strip の場所を記録し、size limit を正しく保つ。
    pub fn tick(&mut self, ctx: &egui::Context, now: f64) {
        let scale = ctx.input(|i| i.viewport().native_pixels_per_point);
        // winit は limit を pixel で保持する: 別の scale への移動や zoom の後に再び設定する。
        if self.limits_scale.is_some_and(|s| s != ctx.pixels_per_point()) && self.switch.is_none() {
            self.limits(ctx, self.on);
        }
        if self.restored_max.is_some() && self.switch.is_none() && ctx.input(|i| i.viewport().maximized == Some(false)) {
            self.restored_max = None;
        }
        let (minimized, maximized) = ctx.input(|i| (i.viewport().minimized == Some(true), i.viewport().maximized == Some(true)));
        // Win+Up または画面の上 edge への drag: strip は1つの高さを持つ。
        if self.showing() && maximized && !minimized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        }
        // 最小化された場合、platform は場所を伝えず (strip のものは最大化されたものではない)。
        if self.showing()
            && !minimized
            && !maximized
            && let Some(p) = Place::current(ctx).filter(|p| p.w >= width_limits().0 - 1.0)
        {
            let p = self.pill_place(p, ctx.pixels_per_point());
            self.set_place(p);
        }
        self.keep_shape(ctx, now, !minimized && !maximized);
        let Some(sw) = &mut self.switch else { return };
        ctx.request_repaint_after(Duration::from_millis(16));
        let waited = now - sw.since;
        let to_mini = sw.to_mini;
        let next = match sw.step {
            Step::Unmaximize => {
                let down = ctx.input(|i| i.viewport().maximized != Some(true));
                // 通常の場所を直ちに: 次の step の前に閉じても保存される。
                if down {
                    self.full = Place::current(ctx).map(|p| (p, true));
                }
                (down || waited > 0.5).then_some(Step::Resize)
            }
            Step::Resize => Some(self.resize(ctx, to_mini)),
            Step::Rescale(target) => (scale.is_some_and(|s| (s - target.scale).abs() < 0.01) || waited > 0.6).then(|| {
                self.limits(ctx, to_mini);
                let size = target.size_at(ctx.zoom_factor());
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                Step::Settle(Some(size))
            }),
            Step::Settle(size) => {
                let done = match size {
                    Some(size) => (ctx.viewport_rect().size() - size).length() < 2.0,
                    None => ctx.input(|i| i.viewport().maximized == Some(true)),
                };
                if done || waited > 0.4 {
                    log::info!("{}: {:?}{}", if to_mini { "mini player" } else { "full window" }, Place::current(ctx), if done { "" } else { " (timed out)" });
                    self.on = to_mini;
                    if !to_mini {
                        self.restored_max = self.full.take().filter(|(_, max)| *max).map(|(p, _)| p);
                    }
                    self.switch = None;
                    self.shown_at = now;
                    return;
                }
                None
            }
        };
        if let (Some(step), Some(sw)) = (next, &mut self.switch) {
            sw.step = step;
            sw.since = now;
        }
    }

    /// 場所が接続された monitor 上に (少なくとも部分的に) あるか。Test run は画面外に存在する。
    fn visible(&self, p: Place, frame: Vec2) -> bool {
        // 掴める場所である上部中央: 画面上の細片では不十分である。
        let r = p.rect_px(frame);
        let grip = Rect::from_center_size(pos2(r.center().x, r.top() + 12.0 * p.scale), vec2(r.width().min(120.0 * p.scale), 16.0 * p.scale));
        std::env::var_os("YTM_BACKGROUND").is_some() || (self.screens.on_a_monitor)(grip)
    }

    /// 新しい mode のために window を移動し size を決める; その後に待つ step。
    fn resize(&mut self, ctx: &egui::Context, to_mini: bool) -> Step {
        let now_place = Place::current(ctx);
        let frame = ctx.input(|i| {
            let vp = i.viewport();
            vp.outer_rect.zip(vp.inner_rect).map_or(Vec2::ZERO, |(o, i)| o.size() - i.size())
        });
        // pill はどの system でも独自の frame を持たない。
        let frame = if to_mini && pill_now() { Vec2::ZERO } else { frame };
        if pill_now() {
            ctx.send_viewport_cmd(ViewportCommand::Decorations(!to_mini && !titlebar::custom()));
            self.shape = None;
            crate::fullscreen::set_window_shape(None);
        }
        if to_mini {
            self.full = now_place.map(|p| (p, self.was_maximized));
            let target = match (self.place(), now_place) {
                // Test run は画面外の現在の場所に留まる; YTM_MINI_W は他の幅を試す。
                (_, Some(here)) if std::env::var_os("YTM_BACKGROUND").is_some() => {
                    let w = std::env::var("YTM_MINI_W").ok().and_then(|w| w.parse().ok()).unwrap_or(mini_size().x);
                    clamp_size(Place { w, h: mini_size().y, ..here })
                }
                (Some(p), _) if self.visible(p, frame) => p,
                (_, here) => {
                    let scale = here.map_or(1.0, |h| h.scale);
                    // Windows 以外: player bar があった full window の右下。
                    let area = (self.screens.work_area)()
                        .or_else(|| here.map(|h| h.rect_px(frame)))
                        .unwrap_or(Rect::from_min_size(Pos2::ZERO, SIZE * scale));
                    corner_place(area, frame, scale, ctx.zoom_factor())
                }
            };
            set_level(ctx, self.pinned);
            self.go(ctx, target, false, true)
        } else {
            if let Some(p) = now_place {
                let p = self.pill_place(p, ctx.pixels_per_point());
                self.set_place(p);
            }
            (self.tall, self.lifted, self.grown) = (false, false, false);
            set_level(ctx, false);
            // window が落ち着くまで保持される: その間の save でも書き込まれる。
            match self.full {
                Some((p, max)) if self.visible(p, frame) => self.go(ctx, p, max, false),
                // その monitor はなくなった: その size で、strip の monitor の中央に置く。
                full => {
                    let zoom = ctx.zoom_factor();
                    let size = full.map_or(Vec2::from(crate::DEFAULT_SIZE), |(p, _)| p.size_at(zoom));
                    let max = full.is_some_and(|(_, max)| max);
                    match ((self.screens.work_area)(), now_place) {
                        (Some(area), Some(here)) => {
                            // その新しい場所が保存 (および復元) すべきものである。
                            let target = centered(area, size, frame, here.scale, zoom);
                            self.full = Some((target, max));
                            self.go(ctx, target, max, false)
                        }
                        _ => {
                            self.limits(ctx, false);
                            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                            Step::Settle(Some(size))
                        }
                    }
                }
            }
        }
    }

    /// 先に移動し、次に limit (それらを変更すると直ちに window が resize され、
    /// 移動前に別の monitor へ運ばれる可能性がある)、次に size を設定する。
    fn go(&mut self, ctx: &egui::Context, target: Place, maximize: bool, mini: bool) -> Step {
        let ppp = ctx.pixels_per_point();
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(target.x, target.y) / ppp));
        self.limits(ctx, mini);
        let scale = ctx.input(|i| i.viewport().native_pixels_per_point);
        if scale.is_some_and(|s| (s - target.scale).abs() >= 0.01) && !maximize {
            // point はそこでは別の size を意味する: 移動が完了するのを待つ。
            return Step::Rescale(target);
        }
        let size = target.size_at(ctx.zoom_factor());
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        if maximize {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            return Step::Settle(None);
        }
        Step::Settle(Some(size))
    }

    /// mode 用の window の size limit。縮小時は先にそれらを設定するため、full
    /// window の最小値が strip を妨げない。
    fn limits(&mut self, ctx: &egui::Context, mini: bool) {
        if mini && video_active() {
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(VIDEO_MIN));
            ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(VIDEO_MAX));
        } else if mini {
            let ((min, max), h) = (width_limits(), if self.tall { CARD_WINDOW.y } else { mini_size().y });
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(min, h)));
            ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(vec2(max, h)));
        } else {
            ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(Vec2::INFINITY));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::from(crate::MIN_SIZE)));
        }
        self.limits_scale = Some(ctx.pixels_per_point());
    }
}

/// strip: cover、title と artist、評価と再生 control、下部に沿った seek
/// line、そして右上の pin / full window / close。
pub fn strip(app: &mut App, ui: &mut Ui, now: f64) {
    let ctx = ui.ctx().clone();
    let r = ctx.viewport_rect();
    // その背景は window を移動する; double-click で full window に戻る。
    if titlebar::drag_strip(ui, r, "mini").double_clicked() {
        app.actions.push(Action::Mini(false));
    }
    ui.painter().rect_filled(r, 0.0, theme::panel(0.18));

    let track = app.current().cloned();
    let pad = 12.0;
    let art = Rect::from_min_size(r.min + Vec2::splat(pad), Vec2::splat(r.height() - 2.0 * pad - 4.0));
    match &track {
        Some(t) => paint_cover(ui, art, &t.thumbs, theme::thumb_radius() + 1.0, 1.0),
        None => {
            ui.painter().rect_filled(art, theme::thumb_radius() + 1.0, theme::glass_panel(0.08));
            icon_at(ui, art.center(), icon::MUSIC, 28.0, theme::text_faint());
        }
    }

    // title と artist。
    let x0 = art.right() + 12.0;
    let x1 = r.right() - 10.0;
    let text_w = (x1 - x0).max(20.0);
    let (title, artists) = match &track {
        Some(t) => (t.title.clone(), t.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")),
        None => (crate::tr!("player-nothing-playing").to_owned(), String::new()),
    };
    let explicit = track.as_ref().is_some_and(|t| t.explicit);
    let tr = super::widgets::title_at(ui, pos2(x0, art.top() + 1.0), &title, explicit, theme::semibold(14.5), theme::text(), text_w);
    if let Some(t) = &track {
        named(ui.interact(tr, ui.scope_id().with("mini-title"), Sense::hover()), &super::widgets::song_name(&t.title, t.explicit)).on_hover_text(&t.title);
    }
    text_at(ui, pos2(x0, art.top() + 22.0), &artists, theme::regular(12.5), theme::text_dim(), text_w);

    // 右上: pin、full window、close。pointer が strip 上にある間 (または
    // その1つが keyboard を持っている間) backdrop の上に表示されるため、title は全幅を使える。
    let scope = ui.scope_id();
    // label ではなく key による: pin のものは変わり、その focus は保持されなければならない。
    let btn_id = move |key: &str| scope.with(("mini-btn", key));
    let focused = ctx.memory(|m| m.focused()).is_some_and(|f| ["close", "full", "pin"].iter().any(|k| btn_id(k) == f));
    let over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| r.contains(p));
    let reveal = theme::anim_bool(&ctx, "mini-btns", over || focused, 0.15);
    let count = if titlebar::custom() { 3.0 } else { 2.0 };
    let backdrop = Rect::from_min_max(pos2(r.right() - 6.0 - 30.0 * count - 2.0, r.top() + 2.0), pos2(r.right() - 2.0, r.top() + 38.0));
    // 不透明であるため、その下の title は透けて見えるのではなく fade out する。
    let pill = theme::lerp_color(super::shell::base_color(app), if theme::light() { Color32::WHITE } else { Color32::BLACK }, 0.55);
    ui.painter().rect_filled(backdrop, 9.0, pill.gamma_multiply(reveal));
    let mut bx = r.right() - 6.0;
    let mut top_btn = |ui: &mut Ui, glyph: char, key: &str, name: &str, close: bool, on: bool| -> bool {
        let b = Rect::from_min_size(pos2(bx - 28.0, r.top() + 6.0), Vec2::splat(28.0));
        bx -= 30.0;
        let resp = ui.interact(b, btn_id(key), Sense::click());
        let resp = named(resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        let down = resp.is_pointer_button_down_on();
        if h > 0.0 {
            let fill = if close { Color32::from_rgb(0xC4, 0x2B, 0x1C).gamma_multiply(h) } else { theme::glass(if down { 0.16 } else { 0.10 } * h) };
            ui.painter().rect_filled(b, 6.0, fill.gamma_multiply(reveal));
        }
        let idle = if on { theme::text() } else { theme::text_dim() };
        let fg = theme::lerp_color(idle, if close { Color32::WHITE } else { theme::text() }, h);
        icon_at(ui, b.center(), glyph, if down { 13.0 } else { 14.0 }, fg.gamma_multiply(reveal));
        if resp.has_focus() {
            ui.painter().rect_stroke(b.shrink(1.0), 6.0, egui::Stroke::new(1.5, theme::text()), egui::StrokeKind::Inside);
        }
        // まだ隠れている間は行わない: そこへの素早い click は strip 向けだった。
        resp.clicked() && (reveal > 0.5 || resp.has_focus())
    };
    // system の frame は独自の close button を持つ。
    if titlebar::custom() && top_btn(ui, icon::X, "close", crate::tr!("ui-close"), true, false) {
        close_window(app, &ctx);
    }
    if top_btn(ui, icon::MAXIMIZE_2, "full", &crate::tr!("player-with-shortcut", action = crate::tr!("player-full-window"), key = "Ctrl+M"), false, false) {
        app.actions.push(Action::Mini(false));
    }
    let pinned = app.mini.pinned;
    if top_btn(ui, if pinned { icon::PIN } else { icon::PIN_OFF }, "pin", if pinned { crate::tr!("ui-unpin-window") } else { crate::tr!("settings-keep-on-top") }, false, pinned) {
        app.mini.set_pinned(&ctx, !pinned);
    }

    // text の下に中央揃えされた1つの group: like、dislike、previous、play、next、volume。
    let cy = art.bottom() - 17.0;
    let show_dislike = app.rating_settings.player_button;
    let gap = if show_dislike { 36.0 } else { 44.0 };
    let cx = (x0 + x1) / 2.0 + if show_dislike { gap / 2.0 } else { 0.0 };
    let enabled = track.is_some();
    let small = |ui: &mut Ui, c: Pos2, glyph: char, name: &str| -> bool {
        let b = Rect::from_center_size(c, Vec2::splat(34.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(b));
        widgets::icon_button(&mut child, glyph, 18.0, name, false).clicked()
    };
    if small(ui, pos2(cx - gap, cy), icon::SKIP_BACK, crate::tr!("ui-previous")) && enabled {
        app.prev();
    }
    if small(ui, pos2(cx + gap, cy), icon::SKIP_FORWARD, crate::tr!("ui-next")) && enabled {
        app.next();
    }
    let playing = app.playing();
    let pr = Rect::from_center_size(pos2(cx, cy), Vec2::splat(36.0));
    let presp = named(ui.interact(pr, ui.scope_id().with("mini-play"), Sense::click()), if playing { crate::tr!("ui-pause") } else { crate::tr!("ui-play") }).on_hover_cursor(egui::CursorIcon::PointingHand);
    let ph = theme::anim_bool(&ctx, presp.id.with("h"), presp.hovered(), 0.15);
    let scale = if presp.is_pointer_button_down_on() { 0.92 } else { 1.0 + 0.05 * ph };
    let c = pr.center();
    ui.painter().circle_filled(c, 18.0 * scale, if theme::light() { theme::text() } else { Color32::WHITE });
    play_glyph(app, ui, c, 1.0, theme::on_text(), now);
    if presp.clicked() && enabled {
        app.toggle();
    }

    if let Some(t) = &track {
        // 聞こえているもの、Now playing の menu と同様: music video の代わりとなる曲 version。
        let t = &app.playing_track().cloned().unwrap_or_else(|| t.clone());
        let liked = app.heard_liked();
        let lpos = pos2(cx - gap * if show_dislike { 3.0 } else { 2.0 }, cy);
        let lresp = ui.interact(Rect::from_center_size(lpos, Vec2::splat(32.0)), ui.scope_id().with(("mini-like", &t.id, app.generation)), Sense::click());
        let name = if liked { crate::tr!("ui-unlike") } else { crate::tr!("ui-like") };
        let lresp = named(lresp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let gesture = super::ratings::like_gesture(ui, &lresp, (), liked, None);
        let lh = theme::anim_bool(&ctx, lresp.id.with("h"), lresp.hovered(), 0.15);
        let pop = theme::anim_bool(&ctx, ("liked", &t.id), liked, 0.3);
        ui.painter().circle_filled(lpos, 16.0, theme::glass(0.1 * lh));
        let size = RATING_ICON_SIZE * (1.0 + 0.25 * (pop * std::f32::consts::PI).sin());
        let outline = theme::lerp_color(theme::lerp_color(theme::text_dim(), theme::text(), lh), theme::RED, pop);
        super::ratings::unlike_heart(ui, lpos, size, pop, outline, theme::RED, gesture.progress);
        if gesture.hint {
            super::ratings::unlike_hint(ui, &lresp);
        }
        if gesture.activate && let Some(action) = app.heard_like_action(!liked) {
            app.actions.push(action);
        }
        if show_dislike {
            let rect = Rect::from_center_size(pos2(cx - 2.0 * gap, cy), Vec2::splat(34.0));
            super::ratings::player_button(app, ui, rect, t, RATING_ICON_SIZE, true);
        }
    }

    // Volume: click で mute、scroll で変更。
    let vol = app.audio.volume();
    let vpos = pos2(cx + 2.0 * gap, cy);
    let vresp = ui.interact(Rect::from_center_size(vpos, Vec2::splat(32.0)), ui.scope_id().with("mini-vol"), Sense::click());
    let pct = crate::tr!("player-volume-level", percent = (vol * 100.0).round());
    let vresp = named(vresp, crate::tr!("ui-mute")).on_hover_text(pct).on_hover_cursor(egui::CursorIcon::PointingHand);
    let vh = theme::anim_bool(&ctx, vresp.id.with("h"), vresp.hovered(), 0.15);
    ui.painter().circle_filled(vpos, 16.0, theme::glass(0.1 * vh));
    let vglyph = if vol == 0.0 { icon::VOLUME_X } else if vol < 0.5 { icon::VOLUME_1 } else { icon::VOLUME_2 };
    icon_at(ui, vpos, vglyph, 17.0, theme::lerp_color(theme::text_dim(), theme::text(), vh));
    if vresp.hovered() {
        let scroll = super::autoscroll::wheel_y(ui);
        if scroll != 0.0 {
            app.audio.set_volume((vol + scroll / 600.0).clamp(0.0, 1.0));
        }
    }
    if vresp.clicked() {
        toggle_mute(app, ui);
    }

    seek_line(app, ui, r, track.as_ref());
}

/// play button 上のもの、`k` 倍の strip の size: play、pause または spinner。
fn play_glyph(app: &App, ui: &Ui, c: Pos2, k: f32, glyph: Color32, now: f64) {
    let morph = theme::anim_bool(ui.ctx(), "mini-play-morph", app.playing() || app.buffering, 0.18);
    if app.buffering {
        let a = now as f32 * 6.0;
        let pts = (0..20).map(|i| c + vec2((a + i as f32 * 0.22).cos(), (a + i as f32 * 0.22).sin()) * 7.0 * k).collect();
        ui.painter().add(egui::Shape::Path(egui::epaint::PathShape::line(pts, egui::epaint::PathStroke::new(2.0, glyph))));
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    } else if morph > 0.5 {
        widgets::pause_bars(ui, c, 6.5 * k * (2.0 * morph - 1.0).max(0.4), glyph);
    } else {
        widgets::play_triangle(ui, c, 7.0 * k * (1.0 - 2.0 * morph).max(0.4), glyph);
    }
}

/// pill: progress ring 内の cover、title と artist; 指すと previous、play、next、
/// card の button と close が slide out する。drag で移動、double-click で
/// full window へ。card はそこから拡大し、より多くの曲情報と control を含む。
pub fn pill(app: &mut App, ui: &mut Ui, now: f64) {
    let ctx = ui.ctx().clone();
    let r = ctx.viewport_rect();
    if app.mini.card && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.mini.set_card(&ctx, false);
    }
    let card_on = app.mini.card;
    // card 内で drag された seek は card とともに終わる; 矢印 key のもの (`seek_wheel`) は続く。
    if !card_on && !app.seek_wheel.seeking() {
        app.seek_drag = None;
    }
    // card はその window を待つ: 拡大し、上向きに開く場合は上に移動している。
    let tall = r.height() >= CARD_WINDOW.y - 1.0;
    // window が card の size を持つまでの card の size で、他のもの (snap を離れる Windows) が
    // 再び小さくした後も同様: card を閉じることだけが縮小する。
    if app.mini.tall && app.mini.switch.is_none() {
        if tall {
            app.mini.grown = true;
        } else {
            app.mini.limits(&ctx, true);
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(CARD_WINDOW));
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
    if card_on && tall && app.mini.up && !app.mini.lifted {
        app.mini.lift(&ctx, true);
    }
    let ready = app.mini.grown && (app.mini.lifted || !app.mini.up);
    // full window から戻る: 離れたときに半分縮んだ card は残らない。
    if app.mini.shape.is_none() {
        ctx.animate_bool_with_time(egui::Id::unique("pill-card"), card_on && ready, 0.0);
    }
    let grow = theme::anim_bool(&ctx, "pill-card", card_on && ready, 0.3).clamp(0.0, 1.0);
    // 閉じる: window を pill の size に戻す。
    if !card_on && app.mini.tall && grow <= 0.0 {
        app.mini.shrink(&ctx);
    }
    let low = app.mini.lifted;
    let width_id = egui::Id::unique("pill-width");
    let was = ctx.data(|d| d.get_temp::<f32>(width_id)).unwrap_or(PILL_REST);
    let over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| pill_rect(r, was, low).contains(p));
    // keyboard でも開く。そうでなければ Tab が誰にも見えない button に当たる。
    let focused = ctx.memory(|m| m.focused()).is_some_and(|f| ["prev", "play", "next", "lyrics", "card", "close"].iter().any(|k| pill_btn(k) == f));
    let active = over || focused || card_on;
    // toast が text の場所を占め、余地のために pill が開かれ、指されるまで続く。
    let toast = app.toast.as_ref().filter(|_| !active).map(|(msg, _)| msg.clone());
    if app.toast.is_some() {
        ctx.request_repaint_after(Duration::from_millis(500));
    }
    // lyrics mode では pointer が離れていても pill を開いた幅に保てる; control は
    // hover 時にのみ slide out する。
    let extended = app.mini.lyrics && app.mini.pill_extended;
    // Unison の credit も開かせ、投稿者の名前が収まるようにする。
    let credit = app.mini.lyrics && pill_credit(app).is_some();
    let open = theme::anim_bool(&ctx, "pill-open", active || toast.is_some() || extended || credit, 0.18);
    let reveal = theme::anim_bool(&ctx, "pill-buttons", active, 0.18);
    let width = egui::lerp(PILL_REST..=PILL_OPEN, open);
    ctx.data_mut(|d| d.insert_temp(width_id, width));
    let (small, card) = (pill_rect(r, width, low), card_rect(r));
    let rect = Rect::from_min_max(small.min.lerp(card.min, grow), small.max.lerp(card.max, grow));
    let radius = egui::lerp(PILL_HEIGHT / 2.0..=CARD_RADIUS, grow);
    app.mini.shape_to(&ctx, rect, radius);

    // 落ち着いた後にのみ: More または Less への素早い2回目の click が pointer の下で fade in
    // しているものに当たったり、背景への double-click と数えられたりしてはならない。上向きに開く場合、
    // volume slider は More があった場所の下で拡大する: 遅い double-click (Windows は
    // 0.5秒を許す) も待つ。
    let wait = app.mini.card_at + 0.5 - ctx.input(|i| i.time);
    if app.mini.card && wait > 0.0 {
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
    }
    let settled = if grow < 0.5 { grow <= 0.0 } else { app.mini.card && grow >= 0.99 && wait <= 0.0 };
    let mut back = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    if !settled {
        back.disable();
    }
    let drag = titlebar::drag_strip(&back, rect, "mini");
    let name = app.current().map_or_else(|| crate::tr!("player-nothing-playing").to_owned(), |t| widgets::song_name(&t.title, t.explicit).into_owned());
    if named(drag, &name).double_clicked() {
        app.actions.push(Action::Mini(false));
    }
    ui.painter().rect_filled(rect, radius, super::shell::base_color(app));
    // cover は card が描く全ての下に full-bleed で置かれる: 埋めるために crop され、theme の
    // 方法で暗くされるため、通常の lyrics と control はその上で色を保つ。blur
    // index は鮮明な cover と app のぼかされた cover art を blend する。
    if app.mini.cover_bg && grow > 0.5 {
        // card の後ろには静止した cover を使う。blur slider は描画時に2つの layer を blend する
        // ため、全ての位置で同じぼかされた texture を共有する。
        let covered = app.art_key.as_deref().filter(|id| Some(*id) == app.current_id()).zip(app.track_art.as_ref());
        match covered {
            Some((id, art)) if app.mini.cover_tex.as_ref().is_none_or(|(key, _)| key != id) => {
                let image = egui::ColorImage::from_rgba_unmultiplied([crate::art::SIZE as usize; 2], &art.rgba);
                let tex = ui.ctx().load_texture("mini-cover-blur", image, egui::TextureOptions::LINEAR);
                app.mini.cover_tex = Some((id.to_owned(), tex));
            }
            None => app.mini.cover_changed(),
            _ => {}
        };
        if let Some(t) = app.current() {
            let fade = ((grow - 0.5) * 2.0).clamp(0.0, 1.0);
            let alpha = (app.mini.cover_opacity / 100.0).clamp(0.0, 1.0) * fade;
            let blur = (app.mini.cover_blur / 10.0).clamp(0.0, 1.0);
            if alpha > 0.001 {
                let mut art = ui.new_child(egui::UiBuilder::new().max_rect(card));
                art.set_clip_rect(rect.intersect(ui.clip_rect()));
                if let Some((_, tex)) = &app.mini.cover_tex {
                    // 64×64 の backdrop art で、cover のように card の shape に合わせて crop される。
                    let aspect = card.width() / card.height().max(1.0);
                    let size = if aspect >= 1.0 { vec2(1.0, 1.0 / aspect) } else { vec2(aspect, 1.0) };
                    let uv = Rect::from_center_size(pos2(0.5, 0.5), size);
                    egui::Image::from_texture(tex).uv(uv).tint(Color32::WHITE).paint_at(&art, card);
                }
                // その上の鮮明な cover: blur 0 ではぼかされた layer 全体を覆い;
                // より高い index ではより多くの blur が透ける。
                let sharp = if app.mini.cover_tex.is_some() { 1.0 - blur } else { 1.0 };
                if sharp > 0.001 {
                    let tint = if theme::light() { Color32::from_gray(224) } else { Color32::from_gray(140) };
                    widgets::paint_cover_fill(&art, card, &t.thumbs, tint.gamma_multiply(sharp));
                }
                let scrim = if theme::light() { theme::with_alpha(Color32::WHITE, 0.5) } else { theme::shade(0.3) };
                ui.painter().rect_filled(rect, radius, scrim);
                // backdrop 全体 (art と scrim) を card 自身の色へ fade させるため、
                // opacity は最終背景における art の割合になる。
                ui.painter().rect_filled(rect, radius, super::shell::base_color(app).gamma_multiply(1.0 - alpha));
            }
        }
    }
    ui.painter().rect_stroke(rect, radius, egui::Stroke::new(1.0, theme::glass(0.18)), egui::StrokeKind::Inside);

    // shape が拡大する内側で、一方が fade out してから他方が fade in する。
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    inside.set_clip_rect(rect.intersect(ui.clip_rect()));
    // dim せずに無効化する: fade で十分である。
    if !settled {
        inside.visuals_mut().disabled_alpha = 1.0;
        inside.disable();
    }
    if grow < 0.5 {
        inside.multiply_opacity(1.0 - grow * 2.0);
        pill_row(app, &mut inside, small, reveal, toast, now, false, active);
    } else {
        inside.multiply_opacity(grow * 2.0 - 1.0);
        card_body(app, &mut inside, card, now);
    }
}

/// pill button の id で、尋ねられる場所では同じ (pill の focus check、その row)。
fn pill_btn(key: &str) -> egui::Id {
    egui::Id::unique(("pill-btn", key))
}

/// pill の中身: progress ring 内の cover、title と artist または toast、そして
/// slide out する button。`in_card`: 同じ row が card の lyrics の下部にある。
#[allow(clippy::too_many_arguments)]
fn pill_row(app: &mut App, ui: &mut Ui, rect: Rect, reveal: f32, toast: Option<String>, now: f64, in_card: bool, active: bool) {
    let ctx = ui.ctx().clone();
    // cover と、その周囲での曲の進行度。
    let track = app.current().cloned();
    let c = pos2(rect.left() + 27.0, rect.center().y);
    let status = app.audio.status.clone();
    let total = song_length(app, track.as_ref());
    let frac = if total > 0.0 { (status.position_smooth().as_secs_f32() / total).clamp(0.0, 1.0) } else { 0.0 };
    ui.painter().circle_stroke(c, 18.5, egui::Stroke::new(2.0, theme::glass(0.2)));
    if frac > 0.0 {
        let steps = ((frac * 64.0).ceil() as usize).max(2);
        let pts = (0..=steps).map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac * i as f32 / steps as f32;
            c + vec2(a.cos(), a.sin()) * 18.5
        });
        ui.painter().add(egui::Shape::Path(egui::epaint::PathShape::line(pts.collect(), egui::epaint::PathStroke::new(2.0, app.accent_color()))));
    }
    let art = Rect::from_center_size(c, Vec2::splat(32.0));
    match &track {
        Some(t) => paint_cover(ui, art, &t.thumbs, 16.0, 1.0),
        None => {
            ui.painter().rect_filled(art, 16.0, theme::glass_panel(0.08));
            icon_at(ui, c, icon::MUSIC, 15.0, theme::text_faint());
        }
    }

    // title と artist で、button が slide out するにつれて余地を作る。折りたたまれた
    // pill の mic はそこで button 1つ分の余地をさらに使う (card の capsule は独自のものを持つ)。
    let shift = if CARD { 26.0 } else { 0.0 };
    let extra = if in_card { 0.0 } else { 26.0 };
    let x0 = c.x + 30.0;
    let text_w = (rect.right() - 14.0 - (126.0 + shift + extra) * reveal - x0).max(10.0);
    let cy = rect.center().y;
    let (title, artists) = match &track {
        Some(t) => (t.title.clone(), t.artist_line()),
        None => (crate::tr!("player-nothing-playing").to_owned(), String::new()),
    };
    let explicit = track.as_ref().is_some_and(|t| t.explicit);
    // pill の lyric line: app が使う theme に関わらず Lucid の見た目で、lyrics が on で
    // pointer が離れている間に開き、title と artist は上へ slide して外れる。
    let lyrics_on = app.mini.lyrics && !in_card;
    // Unison の credit は、lyrics が歌われた後、pointer に関わらず title の場所を占める。
    let credit = if lyrics_on { pill_credit(app) } else { None };
    let lyrics_show = lyrics_on && !active && toast.is_none() && app.mini.pill_lyric_live && credit.is_none();
    let lyrics_k = theme::anim_bool(&ctx, "pill-lyrics", lyrics_show, 0.22).clamp(0.0, 1.0);
    // 幅広い lyrics pill では、静止時でも行は拡張された text area を使う。
    let lyric_rest = if lyrics_on && app.mini.pill_extended { PILL_OPEN } else { PILL_REST };
    let lyric_area = Rect::from_min_max(pos2(rect.right() - lyric_rest + 57.0, rect.top() + 1.0), pos2(rect.right() - 14.0, rect.bottom() - 1.0));
    if lyrics_on && toast.is_none() && credit.is_none() && (lyrics_k > 0.001 || !active) {
        let shifted = lyric_area.translate(vec2(0.0, (1.0 - lyrics_k) * 18.0));
        let mut lyric_ui = ui.new_child(egui::UiBuilder::new().max_rect(lyric_area));
        lyric_ui.set_clip_rect(lyric_area);
        lyric_ui.multiply_opacity(lyrics_k);
        pill_lyrics(app, &mut lyric_ui, shifted, lyric_area, now);
    }
    let details_k = 1.0 - lyrics_k;
    if let Some(msg) = toast {
        let g = ui.painter().layout(msg, theme::semibold(13.0), theme::text(), text_w);
        ui.painter().galley(pos2(x0, cy - g.size().y / 2.0), g, theme::text());
    } else if details_k > 0.001 {
        let mut detail_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        detail_ui.multiply_opacity(details_k);
        let dy = -lyrics_k * 18.0;
        if let Some(c) = &credit {
            let links = super::karaoke::unison_parts(c).into_iter().filter_map(|(text, url)| Some((text, url?)));
            for ((text, url), (y, font, color)) in links.zip([(cy - 17.0, theme::semibold(13.0), theme::text()), (cy + 2.0, theme::regular(11.5), theme::text_dim())]) {
                credit_link(&detail_ui, pos2(x0, y + dy), &text, &url, font, color, text_w);
            }
        } else {
            widgets::title_at(&detail_ui, pos2(x0, cy - 17.0 + dy), &title, explicit, theme::semibold(13.0), theme::text(), text_w);
            text_at(&detail_ui, pos2(x0, cy + 2.0 + dy), &artists, theme::regular(11.5), theme::text_dim(), text_w);
        }
    }

    // 大部分が出た後に click 可能になる: pill を素早く通過しても何も押してはならない。
    // それまでは Tab で到達でき、それにより pill が開く。card の lyrics では
    // row は既に出ており、その button は有効である。
    let live = reveal > 0.5 && (!app.mini.card || in_card);
    let button = |ui: &mut Ui, center: Pos2, key: &str, name: &str| -> egui::Response {
        let sense = if live { Sense::click() } else { Sense::focusable_noninteractive() };
        // 折りたたまれた pill の mic は card button の前の隙間に収まり、hit target は
        // 少し小さい; card の capsule はより広いものを保持する。
        let hit = if in_card { 28.0 } else { 24.0 };
        let resp = named(ui.interact(Rect::from_center_size(center, Vec2::splat(hit)), pill_btn(key), sense), name);
        if resp.has_focus() {
            ui.painter().circle_stroke(center, 14.0, egui::Stroke::new(1.5, theme::text()));
        }
        if live { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
    };
    let enabled = track.is_some();
    let right = rect.right();
    // window が pill のものである間、ここからどちらへ開くか。
    let up = if app.mini.tall { app.mini.up } else { app.mini.opens_up(&ctx) };
    let mut buttons = vec![(113.0 + shift + extra, icon::SKIP_BACK, "prev", crate::tr!("ui-previous")), (47.0 + shift + extra, icon::SKIP_FORWARD, "next", crate::tr!("ui-next")), (21.0, icon::X, "close", crate::tr!("ui-close"))];
    if CARD {
        let (glyph, name) = if in_card { (icon::CHEVRON_UP, crate::tr!("player-less")) } else if up { (icon::CHEVRON_UP, crate::tr!("player-more")) } else { (icon::CHEVRON_DOWN, crate::tr!("player-more")) };
        buttons.push((47.0, glyph, "card", name));
    }
    if !in_card {
        // expand chevron の左: prev、play、next、lyrics、more、close。mic は
        // card button がない場所 (Linux/macOS) では card button の slot を占める。
        buttons.push((47.0 + shift, icon::MIC_VOCAL, "lyrics", crate::tr!("settings-lyrics")));
    }
    for (dx, glyph, key, name) in buttons {
        let center = pos2(right - dx, cy);
        let resp = button(ui, center, key, name);
        let hot = live && resp.hovered();
        if hot {
            ui.painter().circle_filled(center, 13.0, theme::glass(0.12));
        }
        let active_lyrics = key == "lyrics" && app.mini.lyrics;
        let color = if active_lyrics { app.accent_color() } else if hot { theme::text() } else { theme::text_dim() };
        icon_at(ui, center, glyph, if key == "close" { 13.0 } else { 16.0 }, color.gamma_multiply(reveal));
        if resp.clicked() {
            match key {
                "prev" if enabled => app.prev(),
                "next" if enabled => app.next(),
                "lyrics" => app.mini.lyrics = !app.mini.lyrics,
                "card" => app.mini.set_card(&ctx, !in_card),
                "close" => close_window(app, &ctx),
                _ => {}
            }
        }
    }
    let center = pos2(right - 80.0 - shift - extra, cy);
    let resp = button(ui, center, "play", if app.playing() { crate::tr!("ui-pause") } else { crate::tr!("ui-play") });
    ui.painter().circle_filled(center, 15.0, if theme::light() { theme::text() } else { Color32::WHITE }.gamma_multiply(reveal));
    play_glyph(app, ui, center, 0.82, theme::on_text().gamma_multiply(reveal), now);
    if resp.clicked() && enabled {
        app.toggle();
    }
}

/// Unison の credit で、pill がそれを表示する番になったときのもの。
fn pill_credit(app: &App) -> Option<crate::lyrics::UnisonCredit> {
    let (id, set) = app.lyrics.as_ref()?;
    let lyrics = app.lyric_prefs.choose(id, set).and_then(|p| set.get(p))?;
    if lyrics.sync == crate::lyrics::Sync::None {
        return None;
    }
    let pos = app.audio.status.position_smooth().as_secs_f64() - app.audio.status.lyric_latency().as_secs_f64();
    let off = app.lyric_prefs.offset(id, lyrics.provider, lyrics.sync == crate::lyrics::Sync::Word);
    credit_due(app, lyrics, pos - off, off).and(lyrics.unison.clone())
}

/// Unison は最後の行の下に credit を求める。mini view は一度に1行を表示するため、
/// それには独自の番がある: 最後に歌われた行の後、または曲の終わりや crossfade が先に来る場合は
/// その [`CREDIT_SECS`] 前である。Some: 表示時期であり、最後の行の終わりを伴う。
/// `t` は lyric time: lyrics の offset `off` を引いた position である。
fn credit_due(app: &App, lyrics: &crate::lyrics::Lyrics, t: f64, off: f64) -> Option<f64> {
    lyrics.unison.as_ref().filter(|_| lyrics.provider.is_unison())?;
    // renderer の最後に歌われた行であるため、card の credit block が focus されるものである。
    let last = lyrics.lines.iter().rev().find(|l| !l.instrumental)?;
    let (start, end) = (f64::from(last.start) / 1000.0, f64::from(last.end()) / 1000.0);
    let len = f64::from(song_length(app, app.current()));
    // audio engine の crossfade として: 実時間で (速いほど曲のより多くの部分)、そして
    // fade の2倍より長い曲の場合のみ。
    let speed = f64::from(app.audio.status.speed());
    let fade = if app.crossfade { f64::from(app.crossfade_secs) * speed } else { 0.0 };
    let fade = if len > 2.0 * fade { fade } else { 0.0 };
    let due = if len > 0.0 { end.min(len - fade - CREDIT_SECS * speed - off).max(start) } else { end };
    (t >= due).then_some(end)
}

/// pill 内の Unison の credit の1部分: link で、hover 時に下線が引かれる。
fn credit_link(ui: &Ui, pos: Pos2, text: &str, url: &str, font: egui::FontId, color: Color32, width: f32) {
    let g = widgets::galley(ui, text, font, color, width);
    let r = Rect::from_min_size(pos, g.size());
    let resp = ui.interact(r, ui.scope_id().with(("pill-unison", url)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, text));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().hline(r.x_range(), r.bottom() - 1.0, egui::Stroke::new(1.0, color));
    }
    if resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    ui.painter().galley(pos, g.clone(), color);
    // pointer が pill 上にある間 button がそれを圧縮する: credit 全体を tip として表示する。
    widgets::tip_if_elided(ui, r, &g, text);
}

/// pill の lyric line: app の他の部分が使う theme に関わらず、常に Lucid の見た目と単語の sweep を使う。
/// 通常の scroll で次の行が入るよう、lyrics set 全体を受け取る。
fn pill_lyrics(app: &mut App, ui: &mut Ui, area: Rect, clip: Rect, now: f64) {
    let Some((id, set)) = app.lyrics.as_ref() else {
        app.mini.pill_lyric_live = false;
        return;
    };
    let Some(lyrics) = app.lyric_prefs.choose(id, set).and_then(|p| set.get(p)) else {
        app.mini.pill_lyric_live = false;
        return;
    };
    if lyrics.sync == crate::lyrics::Sync::None {
        app.mini.pill_lyric_live = false;
        return;
    }
    let playing = app.playing();
    let pos = app.audio.status.position_smooth().as_secs_f64() - app.audio.status.lyric_latency().as_secs_f64();
    let pos = app.lyric_clock.tick(pos, playing, now, app.audio.status.speed() as f64);
    let t = pos - app.lyric_prefs.offset(id, lyrics.provider, lyrics.sync == crate::lyrics::Sync::Word);
    let t_ms = (t * 1000.0) as i32;
    let has_line = lyrics.lines.iter().any(|l| !l.instrumental && !l.text.trim().is_empty() && l.start <= t_ms);
    if !has_line {
        app.mini.pill_lyric_live = false;
        return;
    }
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        id.hash(&mut h);
        lyrics.provider.key().hash(&mut h);
        "lucid".hash(&mut h);
        13.0_f32.to_bits().hash(&mut h);
        h.finish()
    };
    if app.mini.pill_lyric_key != key || app.mini.pill_lyric_lines.is_none() {
        app.mini.pill_lyric_key = key;
        app.mini.pill_lyric_view.reset();
        app.mini.pill_lyric_h = 0.0;
        // 作詞者と Unison credit を保持する: renderer は最後の行の後にそれらを追加し、
        // lyrics はここでもその帰属を保持しなければならない。
        app.mini.pill_lyric_lines = Some(lyrics.clone());
    }
    let full = app.mini.pill_lyric_lines.as_ref().expect("the pill's lyrics were cached above");
    let target_h = if app.mini.pill_lyric_h > 0.0 { (app.mini.pill_lyric_h + 12.0).min(area.height()) } else { area.height() };
    let band_h = ui.ctx().animate_value_with_time(egui::Id::unique(("pill-lyric-band", key)), target_h, 0.2);
    let band = Rect::from_center_size(area.center(), vec2(area.width(), band_h));
    let mut line_ui = ui.new_child(egui::UiBuilder::new().max_rect(area));
    line_ui.set_clip_rect(band.intersect(area).intersect(clip));
    let lucid = crate::preset::get("lucid");
    let frame = super::karaoke::Frame {
        lyrics: full,
        key,
        roman: Vec::new(),
        trans: Vec::new(),
        t,
        playing,
        now,
        rect: area,
        style: &lucid.lyrics,
        accent: crate::preset::hex(&lucid.accent).unwrap_or(Color32::WHITE),
        centered: false,
        own: super::karaoke::Own {
            scale: 1.0,
            weight: None,
            font: app.lyric_prefs.font.clone(),
            deco_scale: 1.0,
            size: Some(13.0),
            anchor: Some(0.5),
            padding: Some(0.0),
            // light mode では Lucid の白の後ろの暗い backdrop の代わりに黒い ink を使う。
            ink: theme::light().then_some(Color32::BLACK),
            edge_fade: None,
            follow: true,
            active_row: true,
        },
        fullscreen: false,
        glass_chip: None,
        quick_scroll: false,
        soft: false,
    };
    let mut view = std::mem::take(&mut app.mini.pill_lyric_view);
    let out = view.show(&mut line_ui, frame);
    app.mini.pill_lyric_view = view;
    if out.active_h > 0.0 {
        app.mini.pill_lyric_h = out.active_h;
    }
    if out.animating {
        super::pace::repaint_after(ui.ctx(), Duration::from_millis(16));
    }
    app.mini.pill_lyric_live = true;
}

/// card の lyrics: 歌唱中の行 (および chrome が隠れている場合はその周囲の行) で、
/// Now playing が使うのと同じ renderer で描かれるため、単語ごとの sweep が保持される。
fn card_lyrics(app: &mut App, ui: &mut Ui, area: Rect, open: f32, now: f64) {
    let message = |ui: &Ui, msg: &str| {
        let g = widgets::galley(ui, msg, theme::regular(13.0), theme::text_dim(), area.width() - 24.0);
        ui.painter().galley(area.center() - g.size() / 2.0, g, theme::text_dim());
    };
    let Some((id, set)) = app.lyrics.as_ref() else {
        app.mini.lyric_h = 0.0;
        return message(ui, crate::tr!("player-loading-lyrics"));
    };
    let Some(lyrics) = app.lyric_prefs.choose(id, set).and_then(|p| set.get(p)) else {
        app.mini.lyric_h = 0.0;
        return message(ui, crate::tr!("player-no-lyrics"));
    };
    if lyrics.sync == crate::lyrics::Sync::None {
        app.mini.lyric_h = 0.0;
        return message(ui, crate::tr!("player-lyrics-unsynced"));
    }
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        id.hash(&mut h);
        lyrics.provider.key().hash(&mut h);
        // download の投稿者はその lyrics の後に到着する。
        lyrics.unison.hash(&mut h);
        app.theme_id.hash(&mut h);
        app.lyric_prefs.look.hash(&mut h);
        h.finish()
    };
    if app.mini.lyric_key != key || app.mini.lyric_lines.is_none() {
        app.mini.lyric_key = key;
        app.mini.lyric_view.reset();
        // 作詞者と Unison credit を保持する: renderer は最後の行の後にそれらを追加し、
        // lyrics はここでもその帰属を保持しなければならない。
        app.mini.lyric_lines = Some(lyrics.clone());
    }
    let full = app.mini.lyric_lines.as_ref().expect("the lyrics were cached above");
    let playing = app.playing();
    let pos = app.audio.status.position_smooth().as_secs_f64() - app.audio.status.lyric_latency().as_secs_f64();
    let pos = app.lyric_clock.tick(pos, playing, now, app.audio.status.speed() as f64);
    let off = app.lyric_prefs.offset(id, lyrics.provider, lyrics.sync == crate::lyrics::Sync::Word);
    let t = pos - off;
    // Unison の credit は crossfade が曲を奪う前にその番を得る。
    let t = credit_due(app, lyrics, t, off).map_or(t, |end| t.max(end + 0.05));
    // lyrics 全体が renderer に渡されるため、その通常の scroll が行の間に実行される。
    // chrome 表示中は band は歌唱中の行のみである: 次の行は遷移中に roll するが、
    // 静止時は card 内には active な行のみがある。chrome が隠れている場合は band は card 全体に開き、
    // 隣接する行が表示される。
    // その edge に向かって fade する、通常の player のように。
    let target_h = if app.mini.lyric_h > 0.0 { (app.mini.lyric_h + 12.0).min(area.height()) } else { 96.0_f32.min(area.height()) };
    let one_h = ui.ctx().animate_value_with_time(egui::Id::unique(("mini-lyric-band", key)), target_h, 0.2);
    let band_h = egui::lerp(one_h..=area.height(), open.clamp(0.0, 1.0));
    let band = Rect::from_center_size(area.center(), vec2(area.width(), band_h));
    let mut line_ui = ui.new_child(egui::UiBuilder::new().max_rect(area));
    line_ui.set_clip_rect(band.intersect(area));
    let frame = super::karaoke::Frame {
        lyrics: full,
        key,
        roman: Vec::new(),
        trans: Vec::new(),
        t,
        playing,
        now,
        rect: area,
        style: app.lyric_prefs.style(app.look()),
        accent: app.accent_color(),
        centered: true,
        own: super::karaoke::Own {
            scale: app.lyric_prefs.text_scale,
            weight: app.lyric_prefs.weight,
            font: app.lyric_prefs.font.clone(),
            deco_scale: app.lyric_prefs.deco_scale,
            size: None,
            anchor: None,
            padding: None,
            // card は light mode では明るくなる: 読みやすさを保つため lyrics は黒になる。
            ink: theme::light().then_some(Color32::BLACK),
            edge_fade: None,
            follow: false,
            active_row: false,
        },
        fullscreen: false,
        glass_chip: app.look().app.glass.instrumental,
        quick_scroll: app.quick_lyric_scroll,
        soft: true,
    };
    let mut view = std::mem::take(&mut app.mini.lyric_view);
    let out = view.show(&mut line_ui, frame);
    app.mini.lyric_view = view;
    if out.active_h > 0.0 {
        app.mini.lyric_h = out.active_h;
    }
    if let Some(s) = out.seek {
        // card 内で click された行は Now playing 内のものと同様に seek する: 読者の
        // scroll を置いていき、行の時間を player の clock に置く。
        let at = s + app.lyric_prefs.offset(id, full.provider, full.sync == crate::lyrics::Sync::Word) + app.audio.status.lyric_latency().as_secs_f64();
        app.mini.lyric_view.resume();
        app.actions.push(Action::Seek(at.max(0.0) as f32));
    }
    if out.animating {
        super::pace::repaint_after(ui.ctx(), Duration::from_millis(16));
    }
}

/// pill の card: 再生元、cover、曲の詳細と評価 control、
/// 時間付きの seek bar、shuffle / previous / play / next / repeat、そして volume。
fn card_body(app: &mut App, ui: &mut Ui, cr: Rect, now: f64) {
    let ctx = ui.ctx().clone();
    let (l, rt, top) = (cr.left() + 18.0, cr.right() - 18.0, cr.top());
    let track = app.current().cloned();
    let enabled = track.is_some();
    let button = |ui: &mut Ui, c: Pos2, glyph: char, size: f32, name: &str, active: bool| -> bool {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(c, Vec2::splat(size + 16.0))));
        widgets::icon_button(&mut child, glyph, size, name, active).clicked()
    };

    // lyrics mode では card は lyrics のみになり得る: その上部 bar と player control は
    // pointer が戻るまで離れ、離れた後もしばらく離れたままになる。
    let lyrics_mode = app.mini.lyrics && enabled;
    let wants_autohide = lyrics_mode && app.mini.lyrics_autohide && !ctx.input(|i| i.has_touch_screen());
    // card に付き合う行がある間のみ: message と最初の行の前の lead-in は
    // bar を保持する。曲の変更は最初の frame の間古い答えを保持するため、
    // chrome が一瞬戻ることはない。
    let autohide = wants_autohide && app.mini.lyric_h > 0.0;
    let hovered = ctx.pointer_hover_pos().is_some_and(|p| cr.contains(p));
    if hovered {
        app.mini.chrome_at = now;
    }
    let lingering = now - app.mini.chrome_at < 0.35;
    let target = !autohide || hovered || lingering || app.toast.is_some();
    // 1つの値が両方の bar と lyric area を駆動するため、それらが離れ、行が再び中央に来るのが
    // 1つの動きになる。自動で隠れない場合は完全に表示されたまま保持される。
    let chrome = theme::anim_bool(&ctx, "mini-chrome", target, if wants_autohide { 0.32 } else { 0.0 }).clamp(0.0, 1.0);
    // chrome が邪魔にならない場合、lyrics は active な行から card 全体へ開く;
    // hover すると bar が戻るにつれて再び閉じる。
    let open = if wants_autohide { 1.0 - chrome } else { 0.0 };
    if autohide && !hovered && lingering {
        ctx.request_repaint_after(Duration::from_secs_f64(0.35 - (now - app.mini.chrome_at)));
    }

    if chrome > 0.001 {
        let mut header_ui = ui.new_child(egui::UiBuilder::new().max_rect(cr));
        header_ui.set_clip_rect(cr.intersect(ui.clip_rect()));
        header_ui.multiply_opacity(chrome);
        // fade out した場合、その button は lyrics 向けの click を受けてはならない。
        if chrome < 0.5 {
            header_ui.visuals_mut().disabled_alpha = 1.0;
            header_ui.disable();
        }
        let ui = &mut header_ui;
        // 再生元 (その名前で full window 内で開く); 最前面保持、full
        // window、pill へ戻るものをその隣に置く。
        let head = top + 30.0 - (1.0 - chrome) * HEADER_H;
        if button(ui, pos2(rt - 8.0, head), if app.mini.up { icon::CHEVRON_DOWN } else { icon::CHEVRON_UP }, 16.0, crate::tr!("player-less"), false) {
            app.mini.set_card(&ctx, false);
        }
        if button(ui, pos2(rt - 42.0, head), icon::MAXIMIZE_2, 14.0, &crate::tr!("player-with-shortcut", action = crate::tr!("player-full-window"), key = "Ctrl+M"), false) {
            app.actions.push(Action::Mini(false));
        }
        let pinned = app.mini.pinned;
        if button(ui, pos2(rt - 76.0, head), if pinned { icon::PIN } else { icon::PIN_OFF }, 14.0, if pinned { crate::tr!("ui-unpin-window") } else { crate::tr!("settings-keep-on-top") }, pinned) {
            app.mini.set_pinned(&ctx, !pinned);
        }
        let lyrics = app.mini.lyrics;
        let mic = pos2(rt - 110.0, head);
        if button(ui, mic, icon::MIC_VOCAL, 14.0, crate::tr!("settings-lyrics"), lyrics) && enabled {
            app.mini.lyrics = !lyrics;
        }
        let head_w = rt - 134.0 - l;
        // toast ("Only the host can shuffle the jam", "Sign in to like songs") はそれが続く間 header の場所を占め、
        // その fade-out を通じて保持される。
        let toast_id = egui::Id::unique("card-toast");
        if let Some((msg, _)) = &app.toast {
            ctx.data_mut(|d| d.insert_temp(toast_id, msg.clone()));
        }
        // まだ開いている間: 現在の toast が何であれ、古いものを fade out しない。
        if !ui.is_enabled() {
            ctx.animate_bool_with_time(egui::Id::unique(toast_id), app.toast.is_some(), 0.0);
        }
        let tt = theme::anim_bool(&ctx, toast_id, app.toast.is_some(), 0.2).clamp(0.0, 1.0);
        if let Some(msg) = ctx.data(|d| d.get_temp::<String>(toast_id)).filter(|_| tt > 0.0) {
            let g = ui.painter().layout(msg, theme::semibold(13.0), theme::text().gamma_multiply(tt), head_w);
            ui.painter().galley(pos2(l, head - g.size().y / 2.0 + 4.0 * (1.0 - tt)), g, theme::text());
        }
        // toast の下で fade し、大部分を占めた後は click できない。
        let live = tt < 0.5;
        {
            let mut from_ui = ui.new_child(egui::UiBuilder::new().max_rect(cr));
            from_ui.multiply_opacity(1.0 - tt);
            let ui = &mut from_ui;
            match app.playing_from() {
                Some((label, name, target)) => {
                    text_at(ui, pos2(l, head - 16.0), label, theme::regular(11.0), theme::text_faint(), head_w);
                    let (nr, elided) = widgets::text_at_elided(ui, pos2(l, head - 1.0), &name, theme::semibold(13.0), theme::text(), head_w);
                    let sense = if live { Sense::click() } else { Sense::hover() };
                    let resp = named(ui.interact(nr, ui.scope_id().with("card-from"), sense), &name);
                    let resp = if live { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
                    let resp = if elided { resp.on_hover_text(&name) } else { resp };
                    if resp.hovered() && live {
                        ui.painter().hline(nr.x_range(), nr.bottom(), egui::Stroke::new(1.0, theme::text()));
                    }
                    if resp.clicked() {
                        // Liked Music は再生元である Library › Songs である。
                        let liked = matches!(&target, crate::model::Target::Playlist(id) if id == super::lists::LIKED_MUSIC);
                        app.actions.push(Action::Mini(false));
                        app.actions.push(if liked { Action::Go(super::Page::Library(super::LibTab::Songs)) } else { Action::Open(target) });
                    }
                }
                None => {
                    text_at(ui, pos2(l, head - 8.0), crate::tr!("ui-now-playing"), theme::semibold(13.0), theme::text_dim(), head_w);
                }
            }
        }
    }

    if lyrics_mode {
        let bar = Rect::from_min_max(pos2(cr.left() + 7.0, cr.bottom() - 12.0 - 56.0), pos2(cr.right() - 7.0, cr.bottom() - 12.0));
        // lyrics は chrome が残した余地を使う。それがない場合、上下の等しい inset により
        // 歌唱中の行は card 自身の中央に来る。
        let area_top = egui::lerp(top + HEADER_H..=top + 12.0, 1.0 - chrome);
        let area_bottom = egui::lerp(bar.top() - 8.0..=cr.bottom() - 12.0, 1.0 - chrome);
        let area = Rect::from_min_max(pos2(l, area_top), pos2(cr.right() - 38.0, area_bottom));
        card_lyrics(app, ui, area, open, now);
        // 折りたたまれた pill と同じ capsule で、card の下部から slide out する。
        if chrome > 0.001 {
            let bar = bar.translate(vec2(0.0, (1.0 - chrome) * (bar.height() + 16.0)));
            ui.painter().rect_filled(bar, bar.height() / 2.0, theme::panel(0.4).gamma_multiply(chrome));
            ui.painter().rect_stroke(bar, bar.height() / 2.0, egui::Stroke::new(1.0, theme::glass(0.16).gamma_multiply(chrome)), egui::StrokeKind::Inside);
            let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar));
            bar_ui.set_clip_rect(bar.intersect(ui.clip_rect()));
            bar_ui.multiply_opacity(chrome);
            // fade out した場合、その button は lyrics 向けの click を受けてはならない。
            if chrome < 0.5 {
                bar_ui.visuals_mut().disabled_alpha = 1.0;
                bar_ui.disable();
            }
            pill_row(app, &mut bar_ui, bar, 1.0, None, now, true, true);
        }
        // 右 edge が volume を設定する: card の lyrics には slider はない。
        let zone = Rect::from_min_max(pos2(cr.right() - 36.0, area_top), pos2(cr.right() - 6.0, area_bottom));
        let zresp = ui.interact(zone, ui.scope_id().with("card-vol"), Sense::hover());
        let scroll = if zresp.hovered() { super::autoscroll::wheel_y(ui) } else { 0.0 };
        if scroll != 0.0 {
            let vol = (app.audio.volume() + scroll / 600.0).clamp(0.0, 1.0);
            app.audio.set_volume(vol);
            app.mini.volume_at = now + theme::secs(1.2);
        }
        let show = zresp.hovered() || now < app.mini.volume_at;
        if show {
            let vol = app.audio.volume();
            let alpha = if zresp.hovered() { 1.0 } else { ((app.mini.volume_at - now) / theme::secs(1.2)).clamp(0.0, 1.0) as f32 };
            // strip の上部に小さい percent 表示、次に level 自体。
            let pct = format!("{}%", (vol * 100.0).round() as u32);
            let g = widgets::galley(ui, &pct, theme::regular(10.0), theme::text().gamma_multiply(alpha), zone.width());
            let tag = Rect::from_center_size(pos2(zone.center().x, zone.top() + g.size().y / 2.0 + 3.0), g.size() + vec2(6.0, 3.0));
            ui.painter().rect_filled(tag, 3.0, theme::shade(0.75).gamma_multiply(alpha));
            ui.painter().galley(pos2(tag.center().x - g.size().x / 2.0, tag.center().y - g.size().y / 2.0), g, theme::text().gamma_multiply(alpha));
            let track = Rect::from_min_max(pos2(zone.center().x - 1.5, tag.bottom() + 6.0), pos2(zone.center().x + 1.5, zone.bottom() - 8.0));
            ui.painter().rect_filled(track, 1.5, theme::glass(0.25 * alpha));
            let fill = Rect::from_min_max(pos2(track.left(), track.bottom() - track.height() * vol), track.max);
            ui.painter().rect_filled(fill, 1.5, theme::with_alpha(app.accent_color(), alpha));
            if !zresp.hovered() {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
        }
        return;
    }

    // cover、title、artist、album と評価 control。
    let art = Rect::from_min_size(pos2(l, top + 60.0), Vec2::splat(68.0));
    match &track {
        Some(t) => paint_cover(ui, art, &t.thumbs, theme::thumb_radius() + 4.0, 1.0),
        None => {
            ui.painter().rect_filled(art, theme::thumb_radius() + 4.0, theme::glass_panel(0.08));
            icon_at(ui, art.center(), icon::MUSIC, 26.0, theme::text_faint());
        }
    }
    // cover は card の play/pause である: そこで click し、再開するために再び click する。
    let art_hit = ui.interact(art, ui.scope_id().with("card-art"), Sense::click());
    let art_hit = named(art_hit, if app.playing() { crate::tr!("ui-pause") } else { crate::tr!("ui-play") });
    let art_hit = if enabled { art_hit.on_hover_cursor(egui::CursorIcon::PointingHand) } else { art_hit };
    if art_hit.clicked() && enabled {
        app.toggle();
    }
    let x0 = art.right() + 14.0;
    let show_dislike = app.rating_settings.player_button;
    let text_w = (rt - if show_dislike { 68.0 } else { 34.0 } - x0).max(20.0);
    match &track {
        Some(t) => {
            let tr = widgets::title_at(ui, pos2(x0, art.top() + 6.0), &t.title, t.explicit, theme::semibold(15.0), theme::text(), text_w);
            named(ui.interact(tr, ui.scope_id().with("card-title"), Sense::hover()), &widgets::song_name(&t.title, t.explicit)).on_hover_text(&t.title);
            text_at(ui, pos2(x0, art.top() + 27.0), &t.artist_line(), theme::regular(12.5), theme::text_dim(), text_w);
            if let Some(album) = &t.album {
                text_at(ui, pos2(x0, art.top() + 45.0), &album.name, theme::regular(12.0), theme::text_faint(), text_w);
            }
        }
        None => {
            text_at(ui, pos2(x0, art.center().y - 9.0), crate::tr!("player-nothing-playing"), theme::semibold(15.0), theme::text_dim(), text_w);
        }
    }
    if let Some(t) = &track {
        // 聞こえているもの、Now playing の menu と同様: music video の代わりとなる曲 version。
        let t = &app.playing_track().cloned().unwrap_or_else(|| t.clone());
        let liked = app.heard_liked();
        let lpos = pos2(rt - if show_dislike { 44.0 } else { 8.0 }, art.center().y);
        let lresp = ui.interact(Rect::from_center_size(lpos, Vec2::splat(32.0)), ui.scope_id().with(("card-like", &t.id, app.generation)), Sense::click());
        let name = if liked { crate::tr!("ui-unlike") } else { crate::tr!("ui-like") };
        let lresp = named(lresp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let gesture = super::ratings::like_gesture(ui, &lresp, (), liked, None);
        let lh = theme::anim_bool(&ctx, lresp.id.with("h"), lresp.hovered(), 0.15);
        let pop = theme::anim_bool(&ctx, ("liked", &t.id), liked, 0.3);
        ui.painter().circle_filled(lpos, 16.0, theme::glass(0.1 * lh));
        let size = RATING_ICON_SIZE * (1.0 + 0.25 * (pop * std::f32::consts::PI).sin());
        let outline = theme::lerp_color(theme::lerp_color(theme::text_dim(), theme::text(), lh), theme::RED, pop);
        super::ratings::unlike_heart(ui, lpos, size, pop, outline, theme::RED, gesture.progress);
        if gesture.hint {
            super::ratings::unlike_hint(ui, &lresp);
        }
        if gesture.activate && let Some(action) = app.heard_like_action(!liked) {
            app.actions.push(action);
        }
        if show_dislike {
            let rect = Rect::from_center_size(pos2(rt - 8.0, art.center().y), Vec2::splat(34.0));
            super::ratings::player_button(app, ui, rect, t, RATING_ICON_SIZE, true);
        }
    }

    card_seek(app, ui, Rect::from_min_max(pos2(l, top + 146.0), pos2(rt, top + 146.0)), track.as_ref());

    // Shuffle、previous、play、next、repeat の順である。
    let cy = top + 192.0;
    let cx = cr.center().x;
    let spos = pos2(cx - 104.0, cy);
    if button(ui, spos, icon::SHUFFLE, 16.0, crate::tr!("ui-shuffle"), app.queue.shuffled()) {
        app.toggle_shuffle();
    }
    if app.queue.shuffled() {
        ui.painter().circle_filled(spos + vec2(0.0, 15.0), 2.0, app.accent_color());
    }
    if button(ui, pos2(cx - 54.0, cy), icon::SKIP_BACK, 20.0, crate::tr!("ui-previous"), false) && enabled {
        app.prev();
    }
    if button(ui, pos2(cx + 54.0, cy), icon::SKIP_FORWARD, 20.0, crate::tr!("ui-next"), false) && enabled {
        app.next();
    }
    use super::Repeat;
    let (rep_icon, rep_on) = match app.queue.repeat {
        Repeat::Off => (icon::REPEAT, false),
        Repeat::All => (icon::REPEAT, true),
        Repeat::One => (icon::REPEAT_1, true),
    };
    let rpos = pos2(cx + 104.0, cy);
    if button(ui, rpos, rep_icon, 16.0, crate::tr!("ui-repeat"), rep_on) {
        app.queue.repeat = app.queue.repeat.next();
    }
    if rep_on {
        ui.painter().circle_filled(rpos + vec2(0.0, 15.0), 2.0, app.accent_color());
    }
    let playing = app.playing();
    let pr = Rect::from_center_size(pos2(cx, cy), Vec2::splat(44.0));
    let presp = named(ui.interact(pr, ui.scope_id().with("card-play"), Sense::click()), if playing { crate::tr!("ui-pause") } else { crate::tr!("ui-play") }).on_hover_cursor(egui::CursorIcon::PointingHand);
    let ph = theme::anim_bool(&ctx, presp.id.with("h"), presp.hovered(), 0.15);
    let scale = if presp.is_pointer_button_down_on() { 0.92 } else { 1.0 + 0.05 * ph };
    ui.painter().circle_filled(pr.center(), 22.0 * scale, if theme::light() { theme::text() } else { Color32::WHITE });
    play_glyph(app, ui, pr.center(), 1.15, theme::on_text(), now);
    widgets::focus_ring(ui, &presp, pr, 22.0);
    if presp.clicked() && enabled {
        app.toggle();
    }

    // Volume: speaker は mute し、slider は設定する。
    let vy = top + 232.0;
    let vol = app.audio.volume();
    let vglyph = if vol == 0.0 { icon::VOLUME_X } else if vol < 0.5 { icon::VOLUME_1 } else { icon::VOLUME_2 };
    if button(ui, pos2(l + 6.0, vy), vglyph, 16.0, if vol == 0.0 { crate::tr!("ui-unmute") } else { crate::tr!("ui-mute") }, false) {
        toggle_mute(app, ui);
    }
    super::shell::volume_slider(app, ui, Rect::from_min_max(pos2(l + 30.0, vy - 10.0), pos2(rt, vy + 10.0)), "card-vol");
}

/// mute し、戻るための volume を保持するか、それに戻る。
pub(super) fn toggle_mute(app: &mut App, ui: &Ui) {
    let vol = app.audio.volume();
    let stash = super::shell::unmute_id();
    if vol > 0.0 {
        ui.data_mut(|d| d.insert_temp(stash, vol));
        app.audio.set_volume(0.0);
    } else {
        app.audio.set_volume(ui.data(|d| d.get_temp::<f32>(stash)).unwrap_or(0.6));
    }
}

/// `line` に沿った card の seek bar で、その下に経過時間と曲の長さがある。
fn card_seek(app: &mut App, ui: &mut Ui, line: Rect, track: Option<&crate::model::Track>) {
    let total = song_length(app, track);
    let pos = app.seek_drag.unwrap_or(app.audio.status.position_smooth().as_secs_f32()).min(total.max(0.0));
    let resp = ui.interact(line.expand2(vec2(4.0, 9.0)), ui.scope_id().with("card-seek"), Sense::click_and_drag());
    let resp = if total > 0.0 { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.widget_info(|| egui::WidgetInfo::slider(total > 0.0, pos as f64, crate::tr!("ui-seek")));
    app.seek_wheel.hover(&resp);
    let h = theme::anim_bool(ui.ctx(), "card-seek-h", total > 0.0 && (resp.hovered() || resp.dragged()), 0.15);
    let thick = 4.0 + 2.0 * h;
    let bar = Rect::from_center_size(line.center(), vec2(line.width(), thick));
    ui.painter().rect_filled(bar, thick / 2.0, theme::glass(0.18));
    let frac = if total > 0.0 { pos / total } else { 0.0 };
    let fill = Rect::from_min_size(bar.min, vec2(bar.width() * frac, thick));
    ui.painter().rect_filled(fill, thick / 2.0, app.accent_color());
    super::ab_loop::paint_loop(app, ui, bar, total, pos, thick / 2.0, theme::text());
    super::ab_loop::loop_menu(app, ui, &resp, bar, total, pos);
    if h > 0.0 {
        ui.painter().circle_filled(pos2(fill.right(), bar.center().y), 6.0 * h, theme::text());
    }
    let font = theme::regular(11.0);
    widgets::time_at(ui, pos2(bar.left(), bar.bottom() + 7.0), egui::Align2::LEFT_TOP, &fmt_time(pos as u32), font.clone(), theme::text_faint());
    let g = widgets::time_galley(ui, &super::fmt_end(pos, total, app.time_left), font.clone(), theme::text_faint());
    let r = Rect::from_min_size(pos2(bar.right() - g.size().x, bar.bottom() + 7.0), g.size());
    // 長さがまだない場合は残り時間は表示できない: 0:00 のみである。
    if total > 0.0 {
        // 最大の幅 (残り時間全て) であるため、2回目の click が card に当たらない
        // (そこへの double click は main window を開く)。
        let w = widgets::time_galley(ui, &super::fmt_end(0.0, total, true), font, theme::text_faint()).size().x;
        // seek line 自身の hit の下であるため、その終わりのすぐ下の click でも seek する。
        let hit = Rect::from_min_max(pos2(bar.right() - w, r.top().max(resp.rect.bottom())), r.max);
        widgets::time_toggle(ui, hit, r.min, g, [theme::text_faint(), theme::text()], &mut app.time_left);
    } else {
        ui.painter().galley(r.min, g, theme::text_faint());
    }
    let at = |p: Pos2| ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0) * total;
    if total > 0.0
        && let Some(p) = resp.interact_pointer_pos()
    {
        if resp.dragged_by(egui::PointerButton::Primary) {
            app.seek_drag = Some(at(p));
        }
        if resp.drag_stopped_by(egui::PointerButton::Primary) || resp.clicked() {
            app.seek_drag = None;
            app.actions.push(Action::Seek(at(p)));
        }
    }
}

/// Picture in picture: window を埋める video (その後に再生される曲についてはその cover)。
/// 指すとその上に previous / play / next、右上に pin、full window と close、
/// そして seek line。drag で移動、double-click で full window へ。
pub fn video_pip(app: &mut App, ui: &mut Ui, now: f64) {
    let ctx = ui.ctx().clone();
    let r = ctx.viewport_rect();
    if titlebar::drag_strip(ui, r, "pip").double_clicked() {
        app.actions.push(Action::Mini(false));
    }
    ui.painter().rect_filled(r, 0.0, Color32::BLACK);
    let track = app.current().cloned();
    let video = app.shown_video().cloned();
    let frame = video.as_ref().and_then(|t| super::layout::video_frame(app, &ctx, t));
    // window はその shape になる (`keep_shape` 参照); video のない曲はそのままにする。
    app.mini.video_shape = frame.as_ref().map(|tex| tex.size_vec2()).filter(|s| s.x > 0.0 && s.y > 0.0).map(|s| s.x / s.y);
    match (&frame, &video, &track) {
        (Some(tex), _, _) => {
            let size = tex.size_vec2();
            let fit = size * (r.width() / size.x).min(r.height() / size.y);
            egui::Image::from_texture((tex.id(), fit)).paint_at(ui, Rect::from_center_size(r.center(), fit));
        }
        (None, Some(v), _) => {
            let fit = vec2(16.0, 9.0) * (r.width() / 16.0).min(r.height() / 9.0);
            super::layout::video_placeholder(ui, Rect::from_center_size(r.center(), fit), v, 0.0);
        }
        (None, None, Some(t)) => paint_cover(ui, Rect::from_center_size(r.center(), Vec2::splat(r.height() - 24.0)), &t.thumbs, theme::thumb_radius() + 2.0, 1.0),
        (None, None, None) => icon_at(ui, r.center(), icon::MUSIC, 32.0, theme::text_faint()),
    }

    // pointer が指している間 (またはその1つが keyboard を持っている間) の control。
    let keys = ["prev", "play", "next", "pin", "full", "close"];
    let btn_id = |key: &str| egui::Id::unique(("pip-btn", key));
    let focused = ctx.memory(|m| m.focused()).is_some_and(|f| keys.iter().any(|k| btn_id(k) == f));
    let over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| r.contains(p));
    let reveal = theme::anim_bool(&ctx, "pip-controls", over || focused, 0.15);
    if reveal <= 0.0 {
        return;
    }
    ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha((110.0 * reveal) as u8));
    let enabled = track.is_some();
    let btn = |ui: &mut Ui, c: Pos2, side: f32, key: &str, name: &str| -> egui::Response {
        let b = Rect::from_center_size(c, Vec2::splat(side));
        let resp = named(ui.interact(b, btn_id(key), Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        if h > 0.0 {
            ui.painter().circle_filled(c, side / 2.0, Color32::WHITE.gamma_multiply(0.16 * h * reveal));
        }
        if resp.has_focus() {
            ui.painter().circle_stroke(c, side / 2.0 - 1.0, egui::Stroke::new(1.5, Color32::WHITE));
        }
        resp
    };
    // まだ fade in している間は行わない: そこへの素早い click は window 向けだった。
    let live = |resp: &egui::Response| resp.clicked() && (reveal > 0.5 || resp.has_focus());
    let white = Color32::WHITE.gamma_multiply(reveal);

    // previous、play、next を中央に。
    let c = r.center();
    let gap = (r.width() * 0.16).clamp(48.0, 84.0);
    let prev = btn(ui, c - vec2(gap, 0.0), 44.0, "prev", crate::tr!("ui-previous"));
    icon_at(ui, c - vec2(gap, 0.0), icon::SKIP_BACK, 22.0, white);
    if live(&prev) && enabled {
        app.prev();
    }
    let next = btn(ui, c + vec2(gap, 0.0), 44.0, "next", crate::tr!("ui-next"));
    icon_at(ui, c + vec2(gap, 0.0), icon::SKIP_FORWARD, 22.0, white);
    if live(&next) && enabled {
        app.next();
    }
    let play = btn(ui, c, 56.0, "play", if app.playing() { crate::tr!("ui-pause") } else { crate::tr!("ui-play") });
    ui.painter().circle_filled(c, 26.0, white);
    play_glyph(app, ui, c, 1.3, Color32::BLACK.gamma_multiply(reveal), now);
    if live(&play) && enabled {
        app.toggle();
    }

    // 右上: close (それを持つ system frame がない場合)、full window、pin。
    let mut x = r.right() - 22.0;
    let mut corner = |ui: &mut Ui, glyph: char, key: &str, name: &str| -> bool {
        let resp = btn(ui, pos2(x, r.top() + 22.0), 32.0, key, name);
        icon_at(ui, pos2(x, r.top() + 22.0), glyph, 16.0, white);
        x -= 36.0;
        live(&resp)
    };
    if titlebar::custom() && corner(ui, icon::X, "close", crate::tr!("ui-close")) {
        close_window(app, &ctx);
    }
    if corner(ui, icon::MAXIMIZE_2, "full", &crate::tr!("player-with-shortcut", action = crate::tr!("player-full-window"), key = "Ctrl+M")) {
        app.actions.push(Action::Mini(false));
    }
    let pinned = app.mini.pinned;
    if corner(ui, if pinned { icon::PIN } else { icon::PIN_OFF }, "pin", if pinned { crate::tr!("ui-unpin-window") } else { crate::tr!("settings-keep-on-top") }) {
        app.mini.set_pinned(&ctx, !pinned);
    }

    let mut faded = ui.new_child(egui::UiBuilder::new().max_rect(r));
    faded.multiply_opacity(reveal);
    seek_line(app, &mut faded, r, track.as_ref());
}

/// mini player の × が行うこと。
fn close_window(app: &mut App, ctx: &egui::Context) {
    match CLOSE {
        CloseButton::LikeFullWindow => ctx.send_viewport_cmd(ViewportCommand::Close),
        CloseButton::Expand => app.actions.push(Action::Mini(false)),
    }
}

/// 曲の長さ (秒): その stream のもの、なければ一覧にあるもの、なければ 0。
fn song_length(app: &App, track: Option<&crate::model::Track>) -> f32 {
    app.audio.status.duration().map(|d| d.as_secs_f32()).or(track.and_then(|t| t.duration).map(|d| d as f32)).unwrap_or(0.0)
}

/// 下部に沿った line; hover 時により太くなり、pointer の下に時間がある。
fn seek_line(app: &mut App, ui: &mut Ui, r: Rect, track: Option<&crate::model::Track>) {
    let status = app.audio.status.clone();
    let total = song_length(app, track);
    let pos = app.seek_drag.unwrap_or(status.position_smooth().as_secs_f32()).min(total.max(0.0));
    let hit = Rect::from_min_max(pos2(r.left(), r.bottom() - 10.0), r.max);
    let resp = ui.interact(hit, ui.scope_id().with("mini-seek"), Sense::click_and_drag());
    let resp = if total > 0.0 { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.widget_info(|| egui::WidgetInfo::slider(total > 0.0, pos as f64, crate::tr!("ui-seek")));
    app.seek_wheel.hover(&resp);
    let h = theme::anim_bool(ui.ctx(), "mini-seek-h", total > 0.0 && (resp.hovered() || resp.dragged()), 0.15);
    let thick = 4.0 + 2.0 * h;
    let line = Rect::from_min_max(pos2(r.left(), r.bottom() - thick), r.max);
    ui.painter().rect_filled(line, 0.0, theme::glass(0.2));
    let frac = if total > 0.0 { pos / total } else { 0.0 };
    ui.painter().rect_filled(Rect::from_min_size(line.min, vec2(line.width() * frac, thick)), 0.0, app.accent_color());
    super::ab_loop::paint_loop(app, ui, line, total, pos, 0.0, theme::text());
    super::ab_loop::loop_menu(app, ui, &resp, line, total, pos);
    let at = |p: Pos2| ((p.x - r.left()) / r.width()).clamp(0.0, 1.0) * total;
    if h > 0.0
        && let Some(p) = resp.hover_pos().or(resp.interact_pointer_pos())
    {
        // 残り時間表示が on の場合、そこから残るはずのもの。
        let txt = super::fmt_running(at(p), total, app.time_left);
        let g = widgets::time_galley(ui, &txt, theme::semibold(11.5), Color32::WHITE);
        let half = g.size().x / 2.0 + 6.0;
        let x = p.x.clamp(r.left() + half + 2.0, r.right() - half - 2.0);
        let bg = Rect::from_center_size(pos2(x, line.top() - 13.0), g.size() + vec2(12.0, 5.0));
        ui.painter().rect_filled(bg, 5.0, theme::shade(0.8).gamma_multiply(h));
        ui.painter().galley(bg.min + vec2(6.0, 2.5), g, Color32::WHITE.gamma_multiply(h));
    }
    if total > 0.0
        && let Some(p) = resp.interact_pointer_pos()
    {
        if resp.dragged_by(egui::PointerButton::Primary) {
            app.seek_drag = Some(at(p));
        }
        if resp.drag_stopped_by(egui::PointerButton::Primary) || resp.clicked() {
            app.seek_drag = None;
            app.actions.push(Action::Seek(at(p)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_in_picture_takes_the_videos_shape_within_its_limits() {
        let wide = 16.0 / 9.0;
        // 最初の 16:9 window 内の 4:3 video: 幅は保持される。
        assert_eq!(in_shape(4.0 / 3.0, vec2(480.0, 270.0), false, VIDEO_MIN, VIDEO_MAX), vec2(480.0, 360.0));
        // より高くされた: 高さは保持される。
        assert_eq!(in_shape(wide, vec2(480.0, 360.0), true, VIDEO_MIN, VIDEO_MAX), vec2(640.0, 360.0));
        // どちらの方向でも制限を決して越えず、video の shape のままである。
        assert_eq!(in_shape(wide, vec2(2000.0, 100.0), false, VIDEO_MIN, VIDEO_MAX), vec2(1280.0, 720.0));
        assert_eq!(in_shape(wide, vec2(100.0, 100.0), false, VIDEO_MIN, VIDEO_MAX), vec2(240.0, 135.0));
        // 背の高い video は最も高い window が許すより広くなれない。
        let tall = in_shape(9.0 / 16.0, vec2(480.0, 270.0), false, VIDEO_MIN, VIDEO_MAX);
        assert!(tall.y <= VIDEO_MAX.y + 0.01 && (tall.x / tall.y - 9.0 / 16.0).abs() < 0.001);
    }

    #[test]
    fn the_side_a_resize_changed_more_is_the_one_kept() {
        assert!(height_led(vec2(480.0, 270.0), vec2(490.0, 400.0)));
        assert!(!height_led(vec2(480.0, 270.0), vec2(700.0, 280.0)));
        // 両方とも同じ割合: 幅である。
        assert!(!height_led(vec2(400.0, 200.0), vec2(800.0, 400.0)));
    }

    #[test]
    fn first_place_is_the_work_areas_corner() {
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(2560.0, 1400.0));
        let p = corner_place(area, Vec2::ZERO, 1.0, 1.0);
        assert_eq!((p.x, p.y, p.w, p.h), (2560.0 - 400.0 - 16.0, 1400.0 - 112.0 - 16.0, SIZE.x, SIZE.y));
        // scale された: pixel は scale とともに増えるが、point は増えない。
        let p = corner_place(area, vec2(0.0, 0.0), 1.5, 1.0);
        assert_eq!((p.x, p.y, p.w), (2560.0 - 600.0 - 24.0, 1400.0 - 168.0 - 24.0, SIZE.x));
        // main の左にある2番目の monitor は負の座標を持つ。
        let left = Rect::from_min_max(pos2(-1920.0, 100.0), pos2(0.0, 1140.0));
        let p = corner_place(left, vec2(2.0, 2.0), 1.0, 1.0);
        assert_eq!((p.x, p.y), (-402.0 - 16.0, 1140.0 - 114.0 - 16.0));
        // どれだけ小さくても、area の左上を決して越えない。
        let tiny = Rect::from_min_max(pos2(10.0, 20.0), pos2(200.0, 50.0));
        let p = corner_place(tiny, Vec2::ZERO, 1.0, 1.0);
        assert_eq!((p.x, p.y), (10.0, 20.0));
        // zoom in すると point は大きくなる: strip は依然 margin で終わる。
        let p = corner_place(area, Vec2::ZERO, 1.0, 2.0);
        assert_eq!((p.x, p.y, p.zoom), (2560.0 - 800.0 - 16.0, 1400.0 - 224.0 - 16.0, 2.0));
    }

    #[test]
    fn the_pill_grows_from_the_windows_right_edge() {
        let (win, ppp) = (Rect::from_min_size(Pos2::ZERO, PILL_WINDOW), 1.5);
        let shape = |w: f32| region(pill_rect(win, w, false), PILL_HEIGHT / 2.0, ppp);
        let (rest, open) = (shape(PILL_REST), shape(PILL_OPEN));
        assert_eq!(rest.2, open.2);
        assert!(open.0 < rest.0);
        // 開いた pill はその window を埋める。
        assert_eq!(open, (0, 0, (PILL_WINDOW.x * ppp).ceil() as i32, (PILL_WINDOW.y * ppp).ceil() as i32, 87));
        // card はその window を埋める; pill はそのどちらかの端にある。
        let tall = Rect::from_min_size(Pos2::ZERO, CARD_WINDOW);
        let c = region(card_rect(tall), CARD_RADIUS, ppp);
        assert_eq!(c, (0, 0, (CARD_WINDOW.x * ppp).ceil() as i32, (CARD_WINDOW.y * ppp).ceil() as i32, c.4));
        let (top, low) = (pill_rect(tall, PILL_OPEN, false), pill_rect(tall, PILL_OPEN, true));
        assert_eq!(low.top() - top.top(), CARD_TRAVEL);
    }

    #[test]
    fn a_lost_full_window_is_centred() {
        let area = Rect::from_min_max(pos2(1920.0, 0.0), pos2(3840.0, 1040.0));
        let p = centered(area, vec2(1200.0, 780.0), Vec2::ZERO, 1.0, 1.0);
        assert_eq!((p.x, p.y, p.w, p.h), (1920.0 + 360.0, 130.0, 1200.0, 780.0));
        // area より大きい: その左上はその上に留まる。
        let p = centered(area, vec2(1000.0, 800.0), Vec2::ZERO, 2.0, 1.0);
        assert_eq!((p.x, p.y), (1920.0, 0.0));
    }

    #[test]
    fn remembered_sizes_stay_in_limits() {
        let p = Place { x: 5.0, y: 6.0, w: 2000.0, h: 300.0, scale: 1.25, zoom: 1.0 };
        assert_eq!(clamp_size(p), Place { w: MAX_W, h: SIZE.y, ..p });
        assert_eq!(clamp_size(Place { w: 10.0, ..p }).w, MIN_W);
    }

    #[test]
    fn full_window_is_saved_in_eframes_format() {
        let p = Place { x: 814.0, y: -183.0, w: 1200.0, h: 812.0, scale: 1.0, zoom: 1.0 };
        assert_eq!(
            p.eframe_window(false),
            "(normal_geometry:(outer_position_pixels:Some((x:814.0,y:-183.0)),scale_factor:1.0,inner_size_points:(x:1200.0,y:812.0)),fullscreen:false,maximized:false)"
        );
        let s = p.eframe_window(true);
        assert!(s.ends_with("maximized:true)"));
    }

    #[test]
    fn places_round_trip_through_settings() {
        let p = Place { x: -1500.0, y: 900.0, w: 420.0, h: SIZE.y, scale: 1.5, zoom: 1.25 };
        let back: Place = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        // 場所に zoom がなかった頃に保存された: zoom されていない。
        let old: Place = serde_json::from_str(r#"{"x":1.0,"y":2.0,"w":400.0,"h":112.0,"scale":1.0}"#).unwrap();
        assert_eq!(old.zoom, 1.0);
        // 100% で保持された full window は 125% では pixel で同じ size に戻る。
        assert_eq!(Place { w: 1250.0, h: 1000.0, zoom: 1.0, ..p }.size_at(1.25), vec2(1000.0, 800.0));
        let m = Mini::load(|k| (k == "mini_window").then(|| serde_json::to_string(&p).unwrap()));
        assert_eq!(m.place, Some(p));
        assert_eq!(m.pinned, PINNED_BY_DEFAULT);
        let m = Mini::load(|k| (k == "mini_pinned").then(|| "0".to_owned()));
        assert!(!m.pinned && m.place.is_none() && !m.active());
        // lyrics の auto-hide と cover 背景は off にしない限り on である;
        // 背景は少しぼかされ、大部分が見える状態から始まる。
        let m = Mini::load(|_| None);
        assert!(m.lyrics_autohide && m.cover_bg && !m.pill_extended);
        assert_eq!((m.cover_blur, m.cover_opacity), (3.0, 69.0));
        let m = Mini::load(|k| {
            (k == "mini_lyrics_autohide" || k == "mini_cover_bg" || k == "mini_pill_extended").then(|| "1".to_owned()).or_else(|| match k {
                "mini_cover_blur" => Some("6".to_owned()),
                "mini_cover_opacity" => Some("45".to_owned()),
                _ => None,
            })
        });
        assert!(m.lyrics_autohide && m.cover_bg && m.pill_extended);
        assert_eq!((m.cover_blur, m.cover_opacity), (6.0, 45.0));
    }

    #[test]
    fn a_profile_without_a_saved_style_uses_the_strip() {
        let dir = std::env::temp_dir().join(format!("ytm-rs-pill-default-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!pill_saved(&dir));
        save_pill(&dir, true).unwrap();
        assert!(pill_saved(&dir));
        save_pill(&dir, false).unwrap();
        assert!(!pill_saved(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
