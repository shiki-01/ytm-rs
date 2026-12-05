//! フレームペーシング: 画面が表示できる以上のフレームは出さない。
//!
//! Vsync はフレームを refresh rate に抑えるが、graphics driver で強制的に
//! off に設定されている場合 (NVIDIA の "Vertical sync: Off") を除く: その場合、すべての input event が 1 フレームになり、~1000 fps
//! になる (1000 Hz mouse 使用時、issue #71)。

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static STATE: Mutex<Option<Pace>> = Mutex::new(None);

struct Pace {
    last: Instant,
    gap: Option<Duration>,
    gap_checked: Instant,
    window: Instant,
    frames: u32,
    worst: Duration,
}

/// 前回のフレームからの gap の残りを待ち切る。gap は 1 refresh より少し短いため、
/// 正常に動作する vsync が pace を決め、この処理が待つことはない。app が
/// refresh rate を問い合わせできる場合 (Windows) のみで、それ以外では推測がより高速な screen を抑える可能性がある。
///
/// eframe にはフレーム表示後の hook がないため、待機は input を読み取った後に行う:
/// その間に入ってきた input は 1 フレーム遅れて表示されるが、これは vsync の cost とほぼ同等である。
///
/// 開発用 hooks: YTM_FPS=<hz> は各フレームをちょうど 1/<hz> s に抑える。これは vsync が
/// その refresh rate の表示中の window で行う動作と同じである (test window は画面外にあり、Windows
/// では ~21 fps しか得られない); YTM_FPS_LOG は到達した rate を 5 s ごとに log 出力する。
pub(super) fn frame(ctx: &egui::Context) {
    // 同じフレーム内の 2 回目の pass は新しいフレームではない。
    if ctx.current_pass_index() > 0 {
        return;
    }
    static DEV_HZ: OnceLock<Option<f64>> = OnceLock::new();
    let dev_hz = *DEV_HZ.get_or_init(|| std::env::var("YTM_FPS").ok().and_then(|v| v.parse().ok()));
    let gap = || match dev_hz {
        Some(hz) => Some(Duration::from_secs_f64(1.0 / hz)),
        None => crate::fullscreen::refresh_rate().map(|hz| Duration::from_secs_f64(0.9 / hz)),
    };
    let mut st = STATE.lock().unwrap();
    let now = Instant::now();
    let p = st.get_or_insert_with(|| Pace { last: now, gap: gap(), gap_checked: now, window: now, frames: 0, worst: Duration::ZERO });
    // window が別の refresh rate の screen に移動している場合がある。
    if now - p.gap_checked >= Duration::from_secs(1) {
        p.gap = gap();
        p.gap_checked = now;
    }
    if let Some(next) = p.gap.map(|g| p.last + g)
        && next > now
    {
        std::thread::sleep(next - now);
    }
    let start = Instant::now();
    p.worst = p.worst.max(start - p.last);
    p.last = start;
    p.frames += 1;
    let span = p.last.duration_since(p.window).as_secs_f64();
    if span >= 5.0 {
        if std::env::var_os("YTM_FPS_LOG").is_some() {
            log::info!("fps {:.1}, longest frame {} ms", p.frames as f64 / span, p.worst.as_millis());
        }
        p.window = p.last;
        p.frames = 0;
        p.worst = Duration::ZERO;
    }
}

/// 次のフレームを、このフレーム開始から `gap` 後に要求する。egui に渡す delay は
/// 要求した時点 (フレームの途中) から数えられるため、1 フレーム分の作業と
/// 描画がそれに加算され、screen の refresh に間に合わなくなる。
pub(super) fn repaint_after(ctx: &egui::Context, gap: Duration) {
    let began = STATE.lock().unwrap().as_ref().map_or_else(Instant::now, |p| p.last);
    ctx.request_repaint_after(gap.saturating_sub(began.elapsed()));
}
