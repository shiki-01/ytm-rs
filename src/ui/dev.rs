//! Dev フック: テスト用スクリーンショット、テーマツアー、frame pacing、`YTM_*` 変数です。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use super::App;

impl App {
    /// Dev フック: `YTM_SKIP=<secs>` は、曲がその長さ再生されたら次の曲へスキップし、
    /// スキップした数をログに残します: 多くの曲変更にわたるメモリです (#107)。
    pub(super) fn dev_skip(&mut self, ctx: &egui::Context, now: f64) {
        use std::sync::Mutex;
        let Some(every) = dev_var("YTM_SKIP").and_then(|v| v.parse::<f64>().ok()) else { return };
        // 現在の曲が再生を開始した時刻と、スキップされた曲の数です。
        static STATE: Mutex<(Option<f64>, usize)> = Mutex::new((None, 0));
        ctx.request_repaint_after(Duration::from_millis(500));
        let mut state = STATE.lock().unwrap();
        if !self.playing() || self.buffering {
            return;
        }
        let since = *state.0.get_or_insert(now);
        if now - since >= every {
            state.0 = None;
            state.1 += 1;
            log::info!("skip: {} songs", state.1);
            self.next();
        }
    }

    /// Dev フック: `YTM_THEME_TOUR=<secs>` は `YTM_SCREENSHOT_AT` からすべてのテーマプリセットを順にたどり、
    /// それぞれについて `<YTM_SCREENSHOT stem>_<id>.png` を保存して、終了します。
    pub(super) fn theme_tour(&mut self, ctx: &egui::Context, now: f64) {
        let Some(path) = dev_var("YTM_SCREENSHOT").map(std::path::PathBuf::from) else { return };
        let at: f64 = dev_var("YTM_SCREENSHOT_AT").and_then(|v| v.parse().ok()).unwrap_or(8.0);
        let step: f64 = dev_var("YTM_THEME_TOUR").and_then(|v| v.parse().ok()).unwrap_or(3.0);
        // `YTM_TOUR_ONLY=id,id` はツアーをそれらのプリセットに限定します。
        let only = dev_var("YTM_TOUR_ONLY").unwrap_or_default();
        let all: Vec<&crate::preset::Preset> = crate::preset::all().iter().filter(|p| only.is_empty() || only.split(',').any(|o| o == p.id)).collect();
        ctx.request_repaint_after(Duration::from_millis(100));
        if now < at {
            return;
        }
        let n = ((now - at) / step) as usize;
        if n >= all.len() {
            // 最後のスクリーンショットが保存されるのを待って、終了します。
            if now - at > step * all.len() as f64 + 1.5 {
                self.quit(ctx);
            }
        } else if self.theme_id != all[n].id {
            self.theme_id = all[n].id.clone();
            self.art_key = None;
            self.request_art();
        }
        let shot_id = egui::Id::unique("tour-shot");
        let requested: usize = ctx.data(|d| d.get_temp(shot_id)).unwrap_or(usize::MAX);
        let in_slot = (now - at) - n as f64 * step;
        if n < all.len() && requested != n && in_slot > step * 0.8 {
            ctx.data_mut(|d| d.insert_temp(shot_id, n));
            let id = all[n].id.clone();
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let out = path.with_file_name(format!("{stem}_{n:02}_{id}.png"));
            ctx.request_screenshot(move |img| {
                let [w, h] = img.size;
                let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                match image::RgbaImage::from_raw(w as u32, h as u32, bytes).map(|im| im.save(&out)) {
                    Some(Ok(())) => log::info!("tour screenshot saved: {id}"),
                    other => log::warn!("tour screenshot failed: {other:?}"),
                }
            });
        }
    }
}

/// Dev フック: `YTM_SCREENSHOT=out.png` は、`YTM_SCREENSHOT_AT` 秒 (デフォルト 8) の後に
/// アプリ自体の framebuffer を保存します。OS のウィンドウキャプチャには依存しません。
/// `YTM_SCREENSHOT_BURST=<n>` は代わりに `YTM_SCREENSHOT_AT` から次の n frame を保持し
/// (メモリ内にあるため、保存で遅くなりません)、その後 `<stem>_<i>_<ms>.png` を書き込みます。
/// `ms` は各 frame の時刻です: アニメーションとその frame pacing のフィルムストリップです。
pub(super) fn dev_screenshot(ctx: &egui::Context, now: f64) {
    let Some(path) = dev_var("YTM_SCREENSHOT") else { return };
    let at: f64 = dev_var("YTM_SCREENSHOT_AT").and_then(|v| v.parse().ok()).unwrap_or(8.0);
    if let Some(n) = dev_var("YTM_SCREENSHOT_BURST").and_then(|v| v.parse::<usize>().ok()) {
        static FRAMES: std::sync::Mutex<Vec<(f64, Arc<egui::ColorImage>)>> = std::sync::Mutex::new(Vec::new());
        static REQUESTED: AtomicUsize = AtomicUsize::new(0);
        static DONE: AtomicBool = AtomicBool::new(false);
        if DONE.load(Ordering::Relaxed) {
            return;
        }
        if now >= at && REQUESTED.load(Ordering::Relaxed) < n {
            REQUESTED.fetch_add(1, Ordering::Relaxed);
            let c = ctx.clone();
            ctx.request_screenshot(move |img| {
                FRAMES.lock().unwrap().push((now, img));
                c.request_repaint();
            });
            ctx.request_repaint();
        } else if now < at {
            ctx.request_repaint_after(Duration::from_secs_f64(at - now));
        } else if FRAMES.lock().unwrap().len() == n {
            let path = std::path::PathBuf::from(path);
            let shots = std::mem::take(&mut *FRAMES.lock().unwrap());
            DONE.store(true, Ordering::Relaxed);
            std::thread::spawn(move || {
                let t0 = shots[0].0;
                for (i, (t, img)) in shots.iter().enumerate() {
                    let [w, h] = img.size;
                    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                    let out = path.with_file_name(format!("{}_{i:03}_{:04}.png", path.file_stem().unwrap_or_default().to_string_lossy(), ((t - t0) * 1000.0) as u32));
                    if let Some(img) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                        let _ = img.save(out);
                    }
                }
                log::info!("screenshot saved ({} frames)", shots.len());
            });
        }
        return;
    }
    let requested = egui::Id::unique("dev-shot-requested");
    if now >= at && !ctx.data(|d| d.get_temp::<bool>(requested).unwrap_or(false)) {
        ctx.data_mut(|d| d.insert_temp(requested, true));
        ctx.request_screenshot(move |img| {
            let [w, h] = img.size;
            let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            match image::RgbaImage::from_raw(w as u32, h as u32, bytes).map(|i| i.save(&path)) {
                Some(Ok(())) => log::info!("screenshot saved"),
                other => log::warn!("screenshot failed: {other:?}"),
            }
        });
    } else if now < at {
        ctx.request_repaint_after(Duration::from_secs_f64(at - now));
    }
}

/// Dev フック: `YTM_SCRIPT="<secs>:<step>;…"` は、マウスも
/// キーボードもないテストウィンドウを、最初の frame からの秒数で駆動します。ステップ: `m:x,y` はポインタを移動し、`c:x,y`
/// はクリック、`d:x,y` と `u:x,y` はそこで押して離し (その間の移動でドラッグ)、`md:x,y` と `mu:x,y` は中央ボタンで同様、`r:w,h` はリサイズ、`t:text` は入力、`k:esc` は Esc を押し (`k:f` は F など)、`w:n` は n 行スクロール (下)、`f:n` は Wayland が送るようにタッチパッドを 0.1 秒で n ピクセルはじき (下)、`s:name` は `<YTM_SCRIPT_DIR>/name.png` を保存し、`q` は終了します。
pub(super) fn dev_script(ctx: &egui::Context, raw: &mut egui::RawInput) {
    use std::sync::OnceLock;
    use std::time::Instant;
    enum Step {
        Move(egui::Pos2),
        Press(egui::Pos2, egui::PointerButton, bool),
        Resize(egui::Pos2),
        Text(&'static str),
        Key(egui::Key),
        Wheel(f32),
        Swipe(egui::TouchPhase, f32),
        Shot(&'static str),
        Quit,
    }
    let Some(script) = dev_var("YTM_SCRIPT") else { return };
    static START: OnceLock<Instant> = OnceLock::new();
    static STEPS: OnceLock<Vec<(f64, Step)>> = OnceLock::new();
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let steps = STEPS.get_or_init(|| {
        let point = |v: &str| v.split_once(',').and_then(|(x, y)| Some(egui::pos2(x.parse().ok()?, y.parse().ok()?)));
        let button = |kind: &str| if kind.starts_with('m') { egui::PointerButton::Middle } else { egui::PointerButton::Primary };
        let mut steps = Vec::new();
        for step in script.split(';') {
            let mut parts = step.splitn(3, ':');
            let (Some(at), Some(kind)) = (parts.next().and_then(|t| t.trim().parse::<f64>().ok()), parts.next()) else { continue };
            let value = parts.next().unwrap_or("");
            match (kind, point(value)) {
                ("m", Some(p)) => steps.push((at, Step::Move(p))),
                ("c", Some(p)) => steps.extend([(at, Step::Move(p)), (at + 0.2, Step::Press(p, egui::PointerButton::Primary, true)), (at + 0.3, Step::Press(p, egui::PointerButton::Primary, false))]),
                // 押すことと離すことを、間に移動を挟んだ2ステップとして行います: ドラッグです。
                ("d" | "md", Some(p)) => steps.extend([(at, Step::Move(p)), (at, Step::Press(p, button(kind), true))]),
                ("u" | "mu", Some(p)) => steps.extend([(at, Step::Move(p)), (at, Step::Press(p, button(kind), false))]),
                ("r", Some(p)) => steps.push((at, Step::Resize(p))),
                ("t", _) => steps.push((at, Step::Text(value))),
                ("k", _) if egui::Key::from_name(&value.to_uppercase()).is_some() || value == "esc" => {
                    let key = if value == "esc" { egui::Key::Escape } else { egui::Key::from_name(&value.to_uppercase()).unwrap_or(egui::Key::Escape) };
                    steps.push((at, Step::Key(key)));
                }
                ("w", _) if value.parse::<f32>().is_ok() => steps.push((at, Step::Wheel(value.parse().unwrap_or(0.0)))),
                ("f", _) if value.parse::<f32>().is_ok() => {
                    // 20 ms 間隔で6回移動し、その後指が離れます (Wayland の axis stop)。
                    let n: f32 = value.parse().unwrap_or(0.0);
                    steps.push((at, Step::Swipe(egui::TouchPhase::Start, n / 6.0)));
                    steps.extend((1..6).map(|i| (at + 0.02 * f64::from(i), Step::Swipe(egui::TouchPhase::Move, n / 6.0))));
                    steps.push((at + 0.11, Step::Swipe(egui::TouchPhase::End, 0.0)));
                }
                ("s", _) => steps.push((at, Step::Shot(value))),
                ("q", _) => steps.push((at, Step::Quit)),
                _ => log::warn!("YTM_SCRIPT: can't read {step}"),
            }
        }
        steps.sort_by(|a, b| a.0.total_cmp(&b.0));
        steps
    });
    let now = START.get_or_init(Instant::now).elapsed().as_secs_f64();
    let mut next = NEXT.load(Ordering::Relaxed);
    while let Some((_, step)) = steps.get(next).filter(|(at, _)| *at <= now) {
        next += 1;
        match step {
            Step::Move(p) => raw.events.push(egui::Event::PointerMoved(*p)),
            Step::Press(p, button, pressed) => raw.events.push(egui::Event::PointerButton { pos: *p, button: *button, pressed: *pressed, modifiers: egui::Modifiers::NONE }),
            Step::Resize(p) => ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(p.to_vec2())),
            Step::Text(text) => raw.events.push(egui::Event::Text((*text).to_owned())),
            // 正のスクロールは下方向で、単位は行です。
            Step::Wheel(n) => raw.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: egui::vec2(0.0, -*n), phase: egui::TouchPhase::Move, modifiers: egui::Modifiers::NONE, source: egui::MouseWheelSource::Wheel }),
            Step::Swipe(phase, n) => raw.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -*n), phase: *phase, modifiers: egui::Modifiers::NONE, source: egui::MouseWheelSource::Unknown }),
            Step::Key(key) => {
                for pressed in [true, false] {
                    raw.events.push(egui::Event::Key { key: *key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE });
                }
            }
            Step::Shot(name) => {
                let path = std::path::Path::new(dev_var("YTM_SCRIPT_DIR").unwrap_or(".")).join(shot_file(name));
                ctx.request_screenshot(move |img| {
                    let [w, h] = img.size;
                    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                    if let Some(Err(e)) = image::RgbaImage::from_raw(w as u32, h as u32, bytes).map(|i| i.save(&path)) {
                        log::warn!("screenshot failed: {e}");
                    }
                });
            }
            Step::Quit => std::process::exit(0),
        }
    }
    NEXT.store(next, Ordering::Relaxed);
    // ここで要求された再描画は frame の間持ちません: アイドルなウィンドウは動かし続ける必要があります。
    static TICKING: AtomicBool = AtomicBool::new(false);
    if !TICKING.swap(true, Ordering::Relaxed) {
        let ctx = ctx.clone();
        // スクリプトが終わるまで: その後に起こることのテストではこれらの frame は見えてはいけません。
        std::thread::spawn(move || {
            while NEXT.load(Ordering::Relaxed) < STEPS.get().map_or(usize::MAX, Vec::len) {
                ctx.request_repaint();
                std::thread::sleep(Duration::from_millis(30));
            }
            ctx.request_repaint();
        });
    }
}

/// `YTM_SCRIPT` の `s:<name>` をファイルとして表したものです: すでにない限り `.png` が追加されます (#362)。
fn shot_file(name: &str) -> String {
    if name.ends_with(".png") { name.to_owned() } else { format!("{name}.png") }
}

/// `YTM_*` dev フックで、一度だけ読み取られます: いくつかは毎 frame 確認されます。
pub(super) fn dev_var(name: &str) -> Option<&'static str> {
    static VARS: std::sync::OnceLock<std::collections::HashMap<String, String>> = std::sync::OnceLock::new();
    VARS.get_or_init(|| {
        std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).filter(|(k, _)| k.starts_with("YTM_")).collect()
    })
    .get(name)
    .map(String::as_str)
}

/// Dev フック: `YTM_PROBE=1` は、ポインタが新しい場所で止まるたびに (`YTM_SCRIPT` の
/// `m:x,y`)、そこでの press がタイトルバーに行くか (ウィンドウの移動、ダブルクリックで
/// 最大化)、その下にいくつの widget があるかをログに残します。
pub(super) fn dev_probe(ctx: &egui::Context) {
    use std::sync::Mutex;
    if dev_var("YTM_PROBE").is_none() {
        return;
    }
    static LAST: Mutex<Option<egui::Pos2>> = Mutex::new(None);
    let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    {
        let mut last = LAST.lock().unwrap();
        if *last == Some(p) {
            return;
        }
        *last = Some(p);
    }
    let (hovered, under) = ctx.viewport(|v| (v.interact_widgets.hovered.clone(), v.interact_widgets.contains_pointer.len()));
    let names = ["main", "main-over", "band-back", "capsule-back", "now-playing", "queue-float"];
    let title = names.iter().any(|n| hovered.contains(&egui::Id::unique(("titlebar-drag", *n)))) || hovered.contains(&egui::Id::unique("np-full-top"));
    log::info!("probe {:.0},{:.0}: title bar {}, {} hovered, {under} under", p.x, p.y, if title { "yes" } else { "NO" }, hovered.len());
}

/// Dev フック: `YTM_MEM=<secs>` は、その頻度で、アプリ自体のキャッシュが保持するものをログに残します: GPU
/// テクスチャ (サムネイルなど)、フォントアトラス、画像ローダーのバイト数、そして
/// Linux ではプロセスの常駐メモリです。他の環境ではそれらは外部から取得します (Task
/// Manager、`Get-Process`)。
pub(super) fn dev_memory(ctx: &egui::Context, now: f64) {
    use std::sync::Mutex;
    let Some(every) = dev_var("YTM_MEM").and_then(|v| v.parse::<f64>().ok()) else { return };
    static LAST: Mutex<f64> = Mutex::new(f64::NEG_INFINITY);
    {
        let mut last = LAST.lock().unwrap();
        if now - *last < every {
            ctx.request_repaint_after(Duration::from_secs_f64(every - (now - *last)));
            return;
        }
        *last = now;
    }
    let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
    let (count, textures, biggest) = {
        let tm = ctx.tex_manager();
        let tm = tm.read();
        let mut all: Vec<(usize, String)> = tm.allocated().map(|(_, m)| (m.bytes_used(), m.name.clone())).collect();
        all.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
        let total = all.iter().map(|a| a.0).sum::<usize>();
        let top: Vec<String> = all.iter().take(3).map(|(b, n)| format!("{} {:.1}", n.chars().take(48).collect::<String>(), mb(*b))).collect();
        (all.len(), total, top.join(", "))
    };
    let atlas = ctx.fonts(|f| f.font_image_size());
    let loaders = ctx.loaders();
    let bytes: usize = loaders.bytes.lock().iter().map(|l| l.byte_size()).sum();
    let images: usize = loaders.image.lock().iter().map(|l| l.byte_size()).sum();
    let tex_loaders: usize = loaders.texture.lock().iter().map(|l| l.byte_size()).sum();
    log::info!(
        "mem: {count} textures {:.1} MB (loader {:.1}); font atlas {}x{}; bytes {:.1} MB, decoded {:.1} MB; {} audio buffers{} [{biggest}]",
        mb(textures),
        mb(tex_loaders),
        atlas[0],
        atlas[1],
        mb(bytes),
        mb(images),
        crate::stream::LIVE.load(std::sync::atomic::Ordering::Relaxed),
        process_memory()
    );
}

/// プロセスの常駐メモリを Linux の数え方で表したもので (`; VmRSS … RssAnon … RssFile …`)、
/// `YTM_MEM` の行だけでそれが増えているかどうかが分かります。他の環境では空です。
fn process_memory() -> String {
    let status = if cfg!(target_os = "linux") { std::fs::read_to_string("/proc/self/status").unwrap_or_default() } else { String::new() };
    let fields: Vec<String> = status
        .lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(k, _)| matches!(*k, "VmRSS" | "RssAnon" | "RssFile"))
        .map(|(k, v)| format!("{k} {}", v.trim()))
        .collect();
    if fields.is_empty() { String::new() } else { format!("; {}", fields.join(", ")) }
}

/// `touch_probe`: このパスで ☰ が描かれた場所と、2つのうちどちらか (`bar` は
/// 上部バーのもの、`side` はサイドバーのもの) です。プローブはその rect を描くため、デバイスからのスクリーンショットで
/// 指が着地した場所の隣にボタン自体が表示されます。
pub(super) fn note_menu(ctx: &egui::Context, which: &'static str, rect: egui::Rect) {
    if !probing() {
        return;
    }
    // それが描かれたパスで、前の frame の古いものがこの
    // frame のものとして表示されません: ドロワーが閉じる間は両方の ☰ が描かれ、最後のものが勝ちます。
    // `cumulative_pass_nr` は `egui::Context` 自体の read lock を取るため、下の
    // `data_mut` が write lock を取る前に実行しなければなりません: そのクロージャの中から呼ぶとデッドロックします
    // (同じ `RwLock`、同じスレッドで、すでに write 側を保持しています)。
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("probe-menu"), (which, rect, pass)));
}

/// タッチプローブが有効かどうかです: どこでも `YTM_TOUCH_PROBE=1` で有効化されます。
fn probing() -> bool {
    dev_var("YTM_TOUCH_PROBE").is_some()
}

/// Dev フック: `YTM_SIMULATE_IOS=1` は、デスクトップビルドを、すでにそれを確認しているすべての場所で
/// 狭い iOS ウィンドウのように振る舞わせ (`shell::sidebar_narrow`)、実際の iOS ビルドが隠す
/// 少数の設定行を隠します
/// (`SettingsTab::hidden_on_mobile`、`settings_window` の開始ページ/トレイ行) — そのため
/// モバイルレイアウトとその設定の両方を、デバイスや
/// TestFlight の往復なしにローカルで確認できます。`lib.rs` もウィンドウを電話のようなサイズにし、
/// これが設定されている場合は永続化されたデスクトップサイズの復元をスキップします。
///
/// 横向き iOS をシミュレートする場合は `YTM_SIMULATE_IOS=landscape` または
/// `YTM_SIMULATE_IOS_LANDSCAPE=1` を指定します（`YTM_SIMULATE_IOS_LANDSCAPE=1` 単体でも
/// `simulate_ios()` は `true` になります）。
pub(crate) fn simulate_ios() -> bool {
    parse_simulate_ios(dev_var("YTM_SIMULATE_IOS"), dev_var("YTM_SIMULATE_IOS_LANDSCAPE"))
}

/// Dev フック: `YTM_SIMULATE_IOS=landscape`（大文字小文字不問）または
/// `YTM_SIMULATE_IOS_LANDSCAPE=1` が設定されている場合に `true` を返します。
pub(crate) fn simulate_ios_landscape() -> bool {
    parse_simulate_ios_landscape(dev_var("YTM_SIMULATE_IOS"), dev_var("YTM_SIMULATE_IOS_LANDSCAPE"))
}

fn is_truthy(v: Option<&str>) -> bool {
    v.is_some_and(|s| {
        let s = s.trim();
        !s.is_empty() && s != "0" && !s.eq_ignore_ascii_case("false")
    })
}

fn parse_simulate_ios_landscape(ios: Option<&str>, landscape: Option<&str>) -> bool {
    ios.is_some_and(|v| v.trim().eq_ignore_ascii_case("landscape")) || is_truthy(landscape)
}

fn parse_simulate_ios(ios: Option<&str>, landscape: Option<&str>) -> bool {
    is_truthy(ios) || parse_simulate_ios_landscape(ios, landscape)
}

/// Dev フック: `YTM_SIMULATE_IOS` が設定されている間、マウスの一次ボタンを touch としても
/// egui へ届ける。`bar_swipe` や `edge_swipe` のような `Event::Touch` 専用の入力を、実機なしで
/// デスクトップから検証できるようにするため。pointer イベント自体は残すため、通常のクリックや
/// pointer ベースのドラッグは従来どおり動く。実タッチと衝突しないよう、専用の device / touch id を使う。
pub(super) fn simulate_ios_touch(ctx: &egui::Context, raw: &mut egui::RawInput) {
    if !simulate_ios() {
        return;
    }
    let id = egui::Id::unique("simulate-ios-touch");
    // (押下中かどうか, 最後に見た位置)。frame 間で保持する。
    let (mut down, mut last) = ctx.data(|d| d.get_temp::<(bool, egui::Pos2)>(id)).unwrap_or((false, egui::Pos2::ZERO));
    let touch = |phase: egui::TouchPhase, pos: egui::Pos2| egui::Event::Touch { device_id: egui::TouchDeviceId(999), id: egui::TouchId(999), phase, pos, force: None };
    let mut extra = Vec::new();
    for e in &raw.events {
        match e {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. } => {
                down = true;
                last = *pos;
                extra.push(touch(egui::TouchPhase::Start, *pos));
            }
            egui::Event::PointerMoved(pos) if down => {
                last = *pos;
                extra.push(touch(egui::TouchPhase::Move, *pos));
            }
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. } => {
                down = false;
                last = *pos;
                extra.push(touch(egui::TouchPhase::End, *pos));
            }
            egui::Event::PointerGone if down => {
                down = false;
                extra.push(touch(egui::TouchPhase::Cancel, last));
            }
            _ => {}
        }
    }
    ctx.data_mut(|d| d.insert_temp(id, (down, last)));
    raw.events.extend(extra);
}

/// `simulate_ios_rotate_toggle` が回転後に設定する `(min_inner_size, inner_size)` を返す。
/// 現在が横向き (`landscape == true`) なら縦向きへ、縦向きなら横向きへ反転する。
fn simulate_ios_rotated_sizes(landscape: bool) -> (egui::Vec2, egui::Vec2) {
    if landscape {
        (egui::vec2(320.0, 480.0), egui::vec2(390.0, 844.0))
    } else {
        (egui::vec2(480.0, 320.0), egui::vec2(844.0, 390.0))
    }
}

/// Dev フック: `YTM_SIMULATE_IOS` 有効時に `Ctrl+Shift+R` / `Cmd+Shift+R` で
/// 画面の縦横（`390×844` ⇄ `844×390`）を切り替える。
/// `Ctrl+R`（ページ再読み込み）との衝突とキーリピートによる連続回転を防ぐため、
/// `repeat: false` のイベントを検出して消費する。
pub(super) fn simulate_ios_rotate_toggle(ctx: &egui::Context) {
    if !simulate_ios() {
        return;
    }
    static LOGGED_HINT: AtomicBool = AtomicBool::new(false);
    if !LOGGED_HINT.swap(true, Ordering::Relaxed) {
        log::info!("YTM_SIMULATE_IOS: press Ctrl+Shift+R (Cmd+Shift+R on macOS) to rotate between portrait and landscape");
    }
    let triggered = ctx.input_mut(|i| {
        let mut hit = false;
        i.events.retain(|e| {
            if let egui::Event::Key { key: egui::Key::R, pressed: true, repeat: false, modifiers, .. } = e
                && modifiers.command
                && modifiers.shift
                && !modifiers.alt
            {
                hit = true;
                return false;
            }
            true
        });
        hit
    });
    if triggered {
        let was_landscape = super::shell::landscape(ctx);
        let (min_size, inner_size) = simulate_ios_rotated_sizes(was_landscape);
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_size));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(inner_size));
        let next = if was_landscape { "portrait" } else { "landscape" };
        log::info!("YTM_SIMULATE_IOS: rotated to {next} ({:.0}x{:.0})", inner_size.x, inner_size.y);
    }
}

/// Dev フック (debug ビルドのみ): F12 で egui 自体の検査ウィンドウを切り替えます — widget の
/// 境界、メモリ、スタイルです — 本アプリがブラウザの
/// 「要素を検証」に最も近いものを持ちます。Web ページではないためです。
#[cfg(debug_assertions)]
pub(super) fn debug_inspection_toggle(ctx: &egui::Context) {
    static OPEN: AtomicBool = AtomicBool::new(false);
    if ctx.input(|i| i.key_pressed(egui::Key::F12)) {
        OPEN.fetch_xor(true, Ordering::Relaxed);
    }
    if OPEN.load(Ordering::Relaxed) {
        let mut open = true;
        egui::Window::new("🔍 Inspection").open(&mut open).show(ctx, |ui| ctx.inspection_ui(ui));
        if !open {
            OPEN.store(false, Ordering::Relaxed);
        }
    }
}

/// 指で、それが着地した場所から最後にあった場所までです。
#[derive(Clone, Copy)]
struct Tap {
    /// それが押された場所と時刻です。
    from: egui::Pos2,
    at: f64,
    /// それが最後にあった場所と、その最後のフェーズです。
    to: egui::Pos2,
    phase: &'static str,
    /// それが押されてからの時間です。
    secs: f32,
    /// `egui` が release をクリックとしてまだ数えるかどうかです: 指が
    /// `from` から `InputOptions::max_click_dist` (6ポイント) より遠くへ転がった場合、または
    /// `max_click_duration` より長く押されていた場合は false です。
    click_ok: bool,
    /// `egui` のヒットテストがそれに与えた widget です: その id、使用した rect (前の
    /// パスのもの)、その interact rect、そしてタッチが到着したパスで同じ widget が描かれた場所です。
    ///
    hit: Option<(egui::Id, egui::Rect, egui::Rect, Option<egui::Rect>)>,
}

/// 前 frame が実際に*レンダリング*されたピクセルサイズと、それがレンダリングされた
/// ポイント対ピクセルです: [`egui::PaintCallbackInfo::screen_size_px`] で、`wgpu`
/// サーフェス自体に設定されたサイズです (`egui-wgpu` の `ScreenDescriptor::size_in_pixels`、何が
/// `surface.configure` に最後に与えられたか)。paint callback から書かれ、overlay が
/// 次 frame で読みます。
///
/// これは `egui` が毎 frame ウィンドウから導出しない、連鎖の中の唯一の数です。
/// `egui-winit::take_egui_input` は `viewport_rect` を `Window::inner_size()` と
/// `Window::scale_factor()` から*毎* frame 再計算する一方、`eframe` はサーフェスをリサイズするのは
/// `winit` が `Resized` を送ったときだけです (`WindowEvent::Resized` アームの
/// `eframe/src/native/wgpu_integration.rs` で、それ自体が `inner_size()` を再読みします)。iOS では
/// それらのイベントは `vendor/winit/src/platform_impl/ios/view.rs` の `layoutSubviews`、`safeAreaInsetsDidChange`、
/// `setContentScaleFactor:` から来ます。いずれかが
/// 見逃されたり遅れて到着したりすると、`egui` はウィンドウの実際のサイズで frame をレイアウトし、それを
/// 別のサイズの drawable にレンダリングし、CoreAnimation がその drawable を
/// ビュー上に拡大縮小します: するとすべてが、レイアウトされた場所から固定の*比率*だけ離れて表示され — そのため
/// その上に着地する指からも離れ — 左上隅からの距離とともに大きくなります。
/// それが ☰ オフセットの形状であり、`px` と `vp × ppp` の対比がテストのすべてです。
static RENDERED_PX: std::sync::Mutex<Option<([u32; 2], f32)>> = std::sync::Mutex::new(None);

/// 何も描きません; [`RENDERED_PX`] がレンダラに渡されたサイズを知るためだけに frame の中にあります。
/// `prepare` で十分です — それは frame 内のすべての callback で実行されますが、`paint` は
/// 空の viewport ではスキップされます。
struct SurfaceProbe;

impl eframe::egui_wgpu::CallbackTrait for SurfaceProbe {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        screen: &eframe::egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        _resources: &mut eframe::egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        *RENDERED_PX.lock().unwrap() = Some((screen.size_in_pixels, screen.pixels_per_point));
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, _pass: &mut wgpu::RenderPass<'static>, _resources: &eframe::egui_wgpu::CallbackResources) {}
}

/// [`SurfaceProbe`] を frame に追加します。それを描いているレンダラを経由します (iOS は
/// 常に `wgpu` です; `renderer::load` を参照)。
fn note_rendered_px(painter: &egui::Painter, rect: egui::Rect) {
    // iOS は `wgpu` を通してのみ描き (`renderer::load`)、`eframe` の `glow` feature は
    // それ用にビルドすらされていません — そのため2つ目の match アームではなく `cfg` を使います。
    #[cfg(not(target_os = "ios"))]
    if crate::renderer::active() == crate::renderer::Renderer::OpenGl {
        let cb = eframe::egui_glow::CallbackFn::new(|info: egui::PaintCallbackInfo, _: &eframe::egui_glow::Painter| {
            *RENDERED_PX.lock().unwrap() = Some((info.screen_size_px, info.pixels_per_point));
        });
        painter.add(egui::PaintCallback { rect, callback: Arc::new(cb) });
        return;
    }
    painter.add(eframe::egui_wgpu::Callback::new_paint_callback(rect, SurfaceProbe));
}

/// 2つの隅の参照正方形の一辺で、ポイント単位です。
const REF_SIDE: f32 = 60.0;

/// プローブがデバイス外で報告した上部バーの ☰ の場所 (`menu bar 28,61 40x32`) で、
/// 実行間やビルド間で対象がそのままの位置に留まるようハードコードされています: x、y、w、h です。
const REF_MENU: [f32; 4] = [28.0, 61.0, 40.0, 32.0];

/// 何も計算していない座標にある参照マーカーです: safe area も、`content_rect` も、
/// レイアウトも、`Ui` もありません。唯一の入力は `vp` ([`egui::Context::viewport_rect`]) で、それも
/// 遠い隅を見つけるためだけです。デバイスがこれらについて示すものは、その疑問に対する ground truth です。
/// 以前のすべての理論が前提として退けていたこと — `egui` の座標空間内の点が
/// ガラス上の同じ点であるかどうかです。
///
/// - **赤い正方形、正確に (0,0) の 60x60**: `egui` の原点です。その隅は
///   画面自体の左上隅に — ステータスバーの上、ノッチの後ろに — 位置しなければならず、その辺は
///   60 ポイントを測らなければならず、幅390ポイントの電話の7分の1を少し超えます。
/// - **緑の正方形、`vp` の右下隅の 60x60**: 同じ空間の遠い端で、
///   ガラスの右下隅にぴったり合います。
/// - **画面を横切るシアンの線**で、上から `sa.top` の位置と下から `sa.bottom` の位置にあります: デバイスも描く唯一のランドマークです。上の線は
///   ステータスバー / Dynamic Island の下端に沿って走らなければならず、下の線は
///   ホームインジケーターを通ります。これらが*引き伸ばし*を捉えるものです: `egui` が描く frame が
///   画面上に拡大縮小されている場合 (`wgpu` サーフェスがあるサイズで設定され、別のサイズのビューに提示される)、
///   両方の隅の正方形はまだその隅に着地します。引き伸ばしは
///   隅から隅へ写像するためです — しかしその間のすべては移動し、これらの線が
///   その量を伝えます。
/// - **正確に (28,61)-(68,93) のオレンジ色で塗りつぶされたボックス**と、その中央の十字 (48,77) です:
///   `egui` が上部バーの ☰ があると述べた場所です。☰ の glyph がこのボックスの中にあれば、描画と
///   レイアウトは一致し、☰ は本当に `egui` が考える場所にあります。glyph が別の場所にあれば、
///   一致していません。その場合は、そこに何が描かれていても十字をタップし、`tap` を
///   overlay から読みます: `tap 48,77` は、その場所の指がその場所に到着することを意味し、不具合は
///   レイアウトのさらに上にあります。それ以外は入力側で、その差が
///   レイアウトのさらに上にあります。それ以外は入力側で、その差が
///   追ってきたオフセットです。
fn ground_truth(painter: &egui::Painter, vp: egui::Rect, sa_top: f32, sa_bottom: f32) {
    use egui::{Align2, Color32, FontId, Rect, Stroke, StrokeKind, pos2, vec2};
    let font = FontId::monospace(9.0);
    let label = |at: egui::Pos2, anchor: Align2, text: String, color: Color32| {
        painter.text(at, anchor, text, font.clone(), color);
    };
    // (0,0) から外側へ: 原点自体に輪を付け、丸い画面で切り取られた隅でも
    // 正方形がどちらの方向へ走るかが分かります。
    let red = Color32::from_rgb(255, 40, 40);
    let origin = Rect::from_min_size(egui::Pos2::ZERO, vec2(REF_SIDE, REF_SIDE));
    painter.rect_stroke(origin, 0.0, Stroke::new(3.0, red), StrokeKind::Inside);
    painter.circle_filled(egui::Pos2::ZERO, 4.0, red);
    label(pos2(REF_SIDE + 4.0, 2.0), Align2::LEFT_TOP, format!("0,0 {REF_SIDE:.0}pt"), red);
    // 遠い隅で、内側へです。
    let green = Color32::from_rgb(40, 255, 90);
    let far = Rect::from_min_max(vp.max - vec2(REF_SIDE, REF_SIDE), vp.max);
    painter.rect_stroke(far, 0.0, Stroke::new(3.0, green), StrokeKind::Inside);
    painter.circle_filled(vp.max, 4.0, green);
    label(far.left_top() - vec2(4.0, 0.0), Align2::RIGHT_BOTTOM, format!("{:.0},{:.0}", far.left(), far.top()), green);
    // safe area の縁で、デバイス自体がその周りに描きます: 引き伸ばしの確認です。
    let cyan = Color32::from_rgb(0, 220, 255);
    for (y, name) in [(vp.top() + sa_top, "sa top"), (vp.bottom() - sa_bottom, "sa bottom")] {
        painter.hline(vp.x_range(), y, Stroke::new(1.0, cyan));
        label(pos2(vp.center().x, y - 2.0), Align2::CENTER_BOTTOM, format!("{name} y={y:.0}"), cyan);
    }
    // ☰ の報告された rect で、塗りつぶされ、狙うための十字が付いています。
    let orange = Color32::from_rgb(255, 150, 0);
    let [x, y, w, h] = REF_MENU;
    let menu_box = Rect::from_min_size(pos2(x, y), vec2(w, h));
    painter.rect_filled(menu_box, 0.0, Color32::from_rgba_unmultiplied(255, 150, 0, 70));
    painter.rect_stroke(menu_box, 0.0, Stroke::new(2.0, orange), StrokeKind::Outside);
    let c = menu_box.center();
    painter.line_segment([c - vec2(10.0, 0.0), c + vec2(10.0, 0.0)], Stroke::new(1.0, orange));
    painter.line_segment([c - vec2(0.0, 10.0), c + vec2(0.0, 10.0)], Stroke::new(1.0, orange));
    label(menu_box.right_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, format!("tap {:.0},{:.0}", c.x, c.y), orange);
}

/// iOS のタッチオフセット用の診断 overlay です (上部バーのボタンが、それが描かれた場所とは
/// 別の場所でタップに応答します)。どこでも `YTM_TOUCH_PROBE=1` で有効化されます。
///
/// それが表示するものは、すべての上に、上部バーの下の左端に沿って並びます:
/// - `vp`: [`egui::Context::viewport_rect`] で、アプリが自らをレイアウトするウィンドウ全体で、
///   白で輪郭が描かれます: その輪郭が画面の縁にぴったり合わなければ、描かれたものと
///   触れられたものは異なる場所にあり、ここから下のものは何も信頼できません。
/// - `ct`: [`egui::Context::content_rect`] で、`egui` がノッチから離れていると考えるもので、
///   青で輪郭が描かれます。
/// - `sa`: `egui-winit` がこの frame に `UIWindow.safeAreaInsets` から読み取った safe area です。
/// - `ppp`: ポイントからピクセルへの変換と、その上の `egui` 自体のズームです。
/// - `menu`: このパスで ☰ が描かれた場所 (`note_menu`) で、緑で輪郭が描かれます。
/// - `tap`: 最後のタッチで、それが着地した場所から最後にあった場所まで、そのフェーズ、どれだけ
///   転がったか、どれだけ長く押されていたか、そして `egui` がそこで release をまだ
///   クリックと呼ぶかどうかです。**問題なく見えるタップで `click no` になるのがバグです**: 指が
///   6ポイント (`InputOptions::max_click_dist`) より多く転がり、`egui` がクリックを捨てました。
/// - `hit`: `egui` のヒットテストが `to` でクリックしたはずの widget — その id と、それが
///   使用した rect で、それは*前*パスの rect です — または `none` です。
/// - `clip`: その widget の interact rect で、clip rect がそれを切り取った場合です。
/// - `now`: タッチが来たパスで同じ widget が描かれた場所で、それが
///   `hit` と異なる場合にのみ表示されます: その差が描画とヒットテストが
///   離れることです。そのときに取られ今ではありません。そのため古いタッチが、偶然 id を共有した
///   2つの異なる widget を、移動した1つのように見せることはありません。
/// - `ptr`: `egui` がこの frame で対話しているポインタ位置です。
/// - `px`: 前 frame が*レンダリング*されたピクセルサイズと、それがレンダリングされたポイント対ピクセルで、
///   frame が*レイアウト*されたピクセルサイズ (`vp` × `ppp`) と対比されます。
///   その行の `STRETCHED` は、ウィンドウとずれた `wgpu` サーフェスです: 次を参照
///   [`RENDERED_PX`]。
/// - `ref`: 参照マーカー [`ground_truth`] が描くものが何であると主張するかで、画面の写真が
///   それ自体の凡例を持ちます。
///
/// そして描かれるもの: 前パスのすべての対話可能な rect を上部200ポイント以内でマゼンタにします
/// (上部バーのボタンで、タップが実際に着地する場所)、指が
/// 着地した場所から離れた場所までの赤い線、そして hit widget の rect を黄色にします。マゼンタのボックスが
/// それが属するアイコンの上に位置すれば、ヒットテストと描画は一致しません。線の
/// 開始が指から離れて着地すれば、タッチ座標が誤って入ってきます。そして、そのすべての下に、
/// [`ground_truth`] のマーカーがあります: 上のどの数も信頼する前に画面と照らす固定座標です。
///
pub(super) fn touch_probe(ctx: &egui::Context) {
    use egui::{Color32, FontId, Rect, Stroke, StrokeKind, pos2, vec2};
    use std::sync::Mutex;
    if !probing() {
        return;
    }
    // 最後のタッチで、frame 間に保持されます。
    static LAST: Mutex<Option<Tap>> = Mutex::new(None);
    let touches: Vec<(egui::Pos2, &'static str)> = ctx.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                egui::Event::Touch { pos, phase, .. } => Some((
                    *pos,
                    match phase {
                        egui::TouchPhase::Start => "start",
                        egui::TouchPhase::Move => "move",
                        egui::TouchPhase::End => "end",
                        egui::TouchPhase::Cancel => "cancel",
                    },
                )),
                _ => None,
            })
            .collect()
    });
    if !touches.is_empty() {
        let (now, click_ok) = ctx.input(|i| (i.time, i.pointer.could_any_button_be_click()));
        // この frame のヒットテストで、前パスの widget rect 上で実行され、その
        // 同じ widget がこのパスでどこにあるかです: 問題のすべてはそれらが一致するかどうかです。
        let hit = ctx.viewport(|v| v.hits.click.as_ref().map(|w| (w.id, w.rect, w.interact_rect)));
        let hit = hit.map(|(id, rect, clip)| (id, rect, clip, ctx.viewport(|v| v.this_pass.widgets.get(id).map(|w| w.rect))));
        let mut last = LAST.lock().unwrap();
        for (pos, phase) in touches {
            match (phase, last.as_mut()) {
                ("start", _) | (_, None) => *last = Some(Tap { from: pos, at: now, to: pos, phase, secs: 0.0, click_ok, hit }),
                (_, Some(tap)) => *tap = Tap { to: pos, phase, secs: (now - tap.at) as f32, click_ok, hit, ..*tap },
            }
        }
    }
    let last = *LAST.lock().unwrap();
    let vp = ctx.viewport_rect();
    let ct = ctx.content_rect();
    let sa = ctx.input(|i| i.safe_area_insets()).0;
    let ptr = ctx.input(|i| i.pointer.interact_pos());
    let menu: Option<(&'static str, Rect)> = ctx
        .data(|d| d.get_temp::<(&'static str, Rect, u64)>(egui::Id::unique("probe-menu")))
        .filter(|(_, _, pass)| *pass == ctx.cumulative_pass_nr())
        .map(|(which, rect, _)| (which, rect));
    let r = |r: Rect| format!("{:.0},{:.0} {:.0}x{:.0}", r.left(), r.top(), r.width(), r.height());
    let mut text = format!(
        "vp  {}\nct  {}\nsa  t{:.0} b{:.0} l{:.0} r{:.0}\nppp {:.2}  zoom {:.2}",
        r(vp),
        r(ct),
        sa.top,
        sa.bottom,
        sa.left,
        sa.right,
        ctx.pixels_per_point(),
        ctx.zoom_factor()
    );
    if let Some((which, rect)) = menu {
        text += &format!("\nmenu {which} {}", r(rect));
    }
    match last {
        Some(tap) => {
            text += &format!(
                "\ntap {:.0},{:.0} -> {:.0},{:.0} {}\n    rolled {:.0} in {:.2}s, click {}",
                tap.from.x,
                tap.from.y,
                tap.to.x,
                tap.to.y,
                tap.phase,
                tap.from.distance(tap.to),
                tap.secs,
                if tap.click_ok { "ok" } else { "NO" }
            );
            match tap.hit {
                Some((id, rect, clip, now)) => {
                    // id 自体の `Debug` はそのソース名と同じ長さです: ボタンを
                    // 区別するのに十分で、電話より広くはありません。
                    let name: String = format!("{id:?}").chars().take(22).collect();
                    text += &format!("\nhit {name} {}", r(rect));
                    if clip != rect {
                        text += &format!("\n    clip {}", r(clip));
                    }
                    if let Some(now) = now.filter(|n| *n != rect) {
                        text += &format!("\n    now  {}", r(now));
                    }
                }
                None => text += "\nhit none",
            }
        }
        None => text += "\ntap -\nhit -",
    }
    // 前 frame がレンダリングされたサイズと、それがレイアウトされたサイズとの対比です: 等しいのは
    // サーフェスとウィンドウが離れていない場合のみです (`RENDERED_PX` を参照)。
    text += &match *RENDERED_PX.lock().unwrap() {
        Some(([w, h], ppp)) => {
            let (want_w, want_h) = (vp.width() * ppp, vp.height() * ppp);
            let stretched = (w as f32 - want_w).abs() > 1.0 || (h as f32 - want_h).abs() > 1.0;
            format!(
                "\npx  {w}x{h} @{ppp:.2}, laid out {want_w:.0}x{want_h:.0}{}",
                if stretched { format!("\n    STRETCHED x{:.3} y{:.3}", want_w / w as f32, want_h / h as f32) } else { String::new() }
            )
        }
        None => "\npx  -".to_owned(),
    };
    // 下のマーカーが何であると主張するかで、画面の写真がそれ自体の凡例を持ちます。
    text += &format!(
        "\nref red 0,0 {0:.0}x{0:.0}, green {1:.0},{2:.0} {0:.0}x{0:.0}\n    box {3:.0},{4:.0} {5:.0}x{6:.0}, cross {7:.0},{8:.0}",
        REF_SIDE,
        vp.right() - REF_SIDE,
        vp.bottom() - REF_SIDE,
        REF_MENU[0],
        REF_MENU[1],
        REF_MENU[2],
        REF_MENU[3],
        REF_MENU[0] + REF_MENU[2] / 2.0,
        REF_MENU[1] + REF_MENU[3] / 2.0,
    );
    text += &match ptr {
        Some(p) => format!("\nptr {:.0},{:.0}", p.x, p.y),
        None => "\nptr -".to_owned(),
    };

    // `layer_painter` は `content_rect` でクリップします。それは電話ではノッチの下から始まるため:
    // これがないとプローブ自体の `vp` の輪郭はその上端を失い、下の参照
    // マーカー — その要点のすべては、誰も
    // 計算していない座標に位置することです — が、見る価値のある唯一の場所で切り取られてしまいます。
    let painter = ctx
        .layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::unique("touch-probe")))
        .with_clip_rect(Rect::EVERYTHING);
    // アプリから見たウィンドウとノッチのない領域で、画面自体の
    // 縁と対比します: 描かれたものと触れられたものが座標空間を共有するかの唯一の確認です。
    painter.rect_stroke(vp.shrink(0.5), 0.0, Stroke::new(1.0, Color32::WHITE), StrokeKind::Inside);
    painter.rect_stroke(ct.shrink(0.5), 0.0, Stroke::new(1.0, Color32::from_rgb(80, 160, 255)), StrokeKind::Inside);
    // 前パスの hit rect で、上部バーがある場所です: これらが
    // アイコンの上に位置しなければ、描画とヒットテストは離れています。
    for rect in ctx.interactive_rects_last_pass() {
        if rect.top() < vp.top() + 200.0 && rect.width() < vp.width() {
            painter.rect_stroke(rect, 0.0, Stroke::new(1.0, Color32::from_rgb(255, 0, 200)), StrokeKind::Inside);
        }
    }
    if let Some((_, rect)) = menu {
        // 輪郭だけでなく塗りつぶします: 電話の写真では、白いアイコンの隣にある2ポイントの緑の線は
        // アイコンの一部として読み取られやすく、問われている問題は
        // まさにアイコンがこの rect の中にあるか、それとも全く別の場所にあるかです。
        painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0, 255, 120, 60));
        painter.rect_stroke(rect, 0.0, Stroke::new(2.0, Color32::from_rgb(0, 255, 120)), StrokeKind::Outside);
    }
    ground_truth(&painter, vp, sa.top, sa.bottom);
    note_rendered_px(&painter, Rect::from_min_size(vp.min, vec2(1.0, 1.0)));
    if let Some(tap) = last {
        if let Some((_, rect, _, _)) = tap.hit {
            painter.rect_stroke(rect, 0.0, Stroke::new(2.0, Color32::YELLOW), StrokeKind::Outside);
        }
        let cross = Stroke::new(1.0, Color32::RED);
        // それが着地した場所には十字、離れた場所には輪、そしてその間の転がりです。
        painter.line_segment([tap.from - vec2(14.0, 0.0), tap.from + vec2(14.0, 0.0)], cross);
        painter.line_segment([tap.from - vec2(0.0, 14.0), tap.from + vec2(0.0, 14.0)], cross);
        painter.circle_stroke(tap.to, 8.0, cross);
        painter.line_segment([tap.from, tap.to], cross);
    }
    // それが対象とする上部バーから離れ、下部のプレイヤーバーからも離れます。
    let at = pos2(vp.left() + 8.0, vp.top() + 210.0);
    let galley = painter.layout_no_wrap(text, FontId::monospace(10.0), Color32::WHITE);
    painter.rect_filled(Rect::from_min_size(at, galley.size()).expand(4.0), 4.0, Color32::from_black_alpha(200));
    painter.galley(at, galley, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::{parse_simulate_ios, parse_simulate_ios_landscape};

    #[test]
    fn simulate_ios_flags() {
        assert!(!parse_simulate_ios(None, None));
        assert!(!parse_simulate_ios_landscape(None, None));

        for falsy in [Some(""), Some("   "), Some("0"), Some("false"), Some(" FALSE ")] {
            assert!(!parse_simulate_ios(falsy, None));
            assert!(!parse_simulate_ios_landscape(falsy, None));
            assert!(!parse_simulate_ios(None, falsy));
            assert!(!parse_simulate_ios_landscape(None, falsy));
        }

        assert!(parse_simulate_ios(Some("1"), None));
        assert!(!parse_simulate_ios_landscape(Some("1"), None));

        assert!(parse_simulate_ios(Some("portrait"), None));
        assert!(!parse_simulate_ios_landscape(Some("portrait"), None));

        assert!(parse_simulate_ios(Some("1"), Some("0")));
        assert!(!parse_simulate_ios_landscape(Some("1"), Some("0")));

        assert!(parse_simulate_ios(Some("landscape"), None));
        assert!(parse_simulate_ios_landscape(Some("landscape"), None));

        assert!(parse_simulate_ios(Some("LANDSCAPE"), None));
        assert!(parse_simulate_ios_landscape(Some("LANDSCAPE"), None));

        assert!(parse_simulate_ios(Some("landscape"), Some("0")));
        assert!(parse_simulate_ios_landscape(Some("landscape"), Some("0")));

        assert!(parse_simulate_ios(None, Some("1")));
        assert!(parse_simulate_ios_landscape(None, Some("1")));

        assert!(parse_simulate_ios(Some("1"), Some("1")));
        assert!(parse_simulate_ios_landscape(Some("1"), Some("1")));
    }

    #[test]
    fn simulate_ios_rotate_sizes_toggle() {
        let (min_l, size_l) = super::simulate_ios_rotated_sizes(false);
        assert_eq!(min_l, egui::vec2(480.0, 320.0));
        assert_eq!(size_l, egui::vec2(844.0, 390.0));

        let (min_p, size_p) = super::simulate_ios_rotated_sizes(true);
        assert_eq!(min_p, egui::vec2(320.0, 480.0));
        assert_eq!(size_p, egui::vec2(390.0, 844.0));
    }
}
