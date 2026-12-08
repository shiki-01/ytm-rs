//! Dev hooks: test screenshots, the theme tour, frame pacing and `YTM_*` variables.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use super::App;

impl App {
    /// Dev hook: `YTM_SKIP=<secs>` skips to the next song once a song has played that
    /// long, and logs how many it has skipped: memory over many song changes (#107).
    pub(super) fn dev_skip(&mut self, ctx: &egui::Context, now: f64) {
        use std::sync::Mutex;
        let Some(every) = dev_var("YTM_SKIP").and_then(|v| v.parse::<f64>().ok()) else { return };
        // When the current song started playing, and how many songs have been skipped.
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

    /// Dev hook: `YTM_THEME_TOUR=<secs>` steps through every theme preset from
    /// `YTM_SCREENSHOT_AT`, saving `<YTM_SCREENSHOT stem>_<id>.png` for each, then exits.
    pub(super) fn theme_tour(&mut self, ctx: &egui::Context, now: f64) {
        let Some(path) = dev_var("YTM_SCREENSHOT").map(std::path::PathBuf::from) else { return };
        let at: f64 = dev_var("YTM_SCREENSHOT_AT").and_then(|v| v.parse().ok()).unwrap_or(8.0);
        let step: f64 = dev_var("YTM_THEME_TOUR").and_then(|v| v.parse().ok()).unwrap_or(3.0);
        // YTM_TOUR_ONLY=id,id limits the tour to those presets.
        let only = dev_var("YTM_TOUR_ONLY").unwrap_or_default();
        let all: Vec<&crate::preset::Preset> = crate::preset::all().iter().filter(|p| only.is_empty() || only.split(',').any(|o| o == p.id)).collect();
        ctx.request_repaint_after(Duration::from_millis(100));
        if now < at {
            return;
        }
        let n = ((now - at) / step) as usize;
        if n >= all.len() {
            // Let the last screenshot land, then quit.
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

/// Dev hook: `YTM_SCREENSHOT=out.png` saves the app's own framebuffer after
/// `YTM_SCREENSHOT_AT` seconds (default 8), independent of OS window capture.
/// `YTM_SCREENSHOT_BURST=<n>` instead keeps the next n frames from `YTM_SCREENSHOT_AT`
/// (in memory, so saving doesn't slow them) and then writes `<stem>_<i>_<ms>.png`,
/// `ms` being each frame's time: a filmstrip of an animation and its frame pacing.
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

/// Dev hook: `YTM_SCRIPT="<secs>:<step>;…"` drives a test window that has no mouse or
/// keyboard, with seconds from the first frame. Steps: `m:x,y` moves the pointer, `c:x,y`
/// clicks, `d:x,y` and `u:x,y` press and let go there (a drag, with moves between), `md:x,y` and `mu:x,y` the same with the middle button, `r:w,h` resizes, `t:text` types, `k:esc` presses Esc (`k:f` F, `k:enter` Enter, `k:ArrowLeft` ←, and so on), `w:n` scrolls n lines (down), `f:n` flicks a touchpad n pixels (down) over 0.1 s, as Wayland sends it, `s:name` saves `<YTM_SCRIPT_DIR>/name.png`, `q` quits.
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
                // Press and let go as two steps, with moves between them: a drag.
                ("d" | "md", Some(p)) => steps.extend([(at, Step::Move(p)), (at, Step::Press(p, button(kind), true))]),
                ("u" | "mu", Some(p)) => steps.extend([(at, Step::Move(p)), (at, Step::Press(p, button(kind), false))]),
                ("r", Some(p)) => steps.push((at, Step::Resize(p))),
                ("t", _) => steps.push((at, Step::Text(value))),
                ("k", _) if let Some(key) = script_key(value) => steps.push((at, Step::Key(key))),
                ("w", _) if value.parse::<f32>().is_ok() => steps.push((at, Step::Wheel(value.parse().unwrap_or(0.0)))),
                ("f", _) if value.parse::<f32>().is_ok() => {
                    // 6 moves 20 ms apart, then the fingers lift (Wayland's axis stop).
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
            // Positive scrolls down, in lines.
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
    // A repaint asked for here wouldn't last the frame: an idle window has to be kept going.
    static TICKING: AtomicBool = AtomicBool::new(false);
    if !TICKING.swap(true, Ordering::Relaxed) {
        let ctx = ctx.clone();
        // Until the script ends: a test of what happens after it shouldn't see these frames.
        std::thread::spawn(move || {
            while NEXT.load(Ordering::Relaxed) < STEPS.get().map_or(usize::MAX, Vec::len) {
                ctx.request_repaint();
                std::thread::sleep(Duration::from_millis(30));
            }
            ctx.request_repaint();
        });
    }
}

/// `YTM_SCRIPT`'s `s:<name>`, as a file: `.png` added unless it's there already (#362).
fn shot_file(name: &str) -> String {
    if name.ends_with(".png") { name.to_owned() } else { format!("{name}.png") }
}

/// `YTM_SCRIPT`'s `k:<key>`: a key by egui's name for it, the first letter in either case.
/// Uppercasing the whole name found letters but no longer "Enter", "Tab" or the arrows.
fn script_key(name: &str) -> Option<egui::Key> {
    let mut chars = name.chars();
    let first = chars.next()?;
    egui::Key::from_name(name).or_else(|| egui::Key::from_name(&format!("{}{}", first.to_uppercase(), chars.as_str())))
}

/// A `YTM_*` dev hook, read once: several are checked every frame.
pub(super) fn dev_var(name: &str) -> Option<&'static str> {
    static VARS: std::sync::OnceLock<std::collections::HashMap<String, String>> = std::sync::OnceLock::new();
    VARS.get_or_init(|| {
        std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).filter(|(k, _)| k.starts_with("YTM_")).collect()
    })
    .get(name)
    .map(String::as_str)
}

/// Dev hook: `YTM_PROBE=1` logs, each time the pointer stops somewhere new (`YTM_SCRIPT`'s
/// `m:x,y`), whether a press there would go to the title bar (move the window, maximize on
/// a double-click), and how many widgets are under it.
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

/// Dev hook: `YTM_MEM=<secs>` logs, that often, what the app's own caches hold: GPU
/// textures (thumbnails and the rest), the font atlas, the image loaders' bytes and, on
/// Linux, the process's resident memory. Elsewhere those come from outside (Task
/// Manager, `Get-Process`).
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

/// The process's resident memory as Linux counts it (`; VmRSS … RssAnon … RssFile …`), so
/// the `YTM_MEM` line alone shows whether it's growing; empty elsewhere.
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

/// `touch_probe`: where a ☰ was drawn this pass, and which one of the two (`bar` for the
/// top bar's, `side` for the sidebar's). The probe draws that rect, so a screenshot off a
/// device shows the button itself next to where the finger landed.
pub(super) fn note_menu(ctx: &egui::Context, which: &'static str, rect: egui::Rect) {
    if !probing() {
        return;
    }
    // The pass it was drawn in, so a stale one from an earlier frame isn't shown as this
    // frame's: while the drawer slides shut both ☰ are drawn, and the last one wins.
    // `cumulative_pass_nr` takes `egui::Context`'s own read lock, so it has to run before
    // `data_mut` takes the write lock below: calling it from inside that closure deadlocks
    // (the same `RwLock`, the same thread, already holding the write side).
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("probe-menu"), (which, rect, pass)));
}

/// Whether the touch probe is on: enabled via `YTM_TOUCH_PROBE=1` anywhere.
fn probing() -> bool {
    dev_var("YTM_TOUCH_PROBE").is_some()
}

/// Dev hook: `YTM_SIMULATE_IOS=1` makes a desktop build behave like a narrow iOS
/// window everywhere that already checks for one (`shell::sidebar_narrow`), and hides
/// the handful of settings rows the real iOS build hides
/// (`SettingsTab::hidden_on_mobile`, `settings_window`'s start-page/tray row) — so the
/// mobile layout and its settings can both be checked locally without a device or a
/// TestFlight round trip. `lib.rs` also sizes the window like a phone and skips
/// restoring a persisted desktop size when this is set.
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

/// Dev hook (debug builds only): F12 toggles egui's own inspection window — widget
/// bounds, memory and style — the closest equivalent this app has to a browser's
/// "inspect element", since it isn't a web page.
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

/// A finger, from where it landed to where it last was.
#[derive(Clone, Copy)]
struct Tap {
    /// Where and when it went down.
    from: egui::Pos2,
    at: f64,
    /// Where it last was, and its last phase.
    to: egui::Pos2,
    phase: &'static str,
    /// How long it has been down.
    secs: f32,
    /// Whether `egui` would still let a release count as a click: false once the finger
    /// has rolled further than `InputOptions::max_click_dist` (six points) from `from`,
    /// or been down longer than `max_click_duration`.
    click_ok: bool,
    /// The widget `egui`'s hit test gave it: its id, the rect it used (the previous
    /// pass's), its interact rect, and where that same widget was drawn in the pass the
    /// touch arrived in.
    hit: Option<(egui::Id, egui::Rect, egui::Rect, Option<egui::Rect>)>,
}

/// The pixel size the last frame was actually *rendered* at, with the points-to-pixels it
/// was rendered with: [`egui::PaintCallbackInfo::screen_size_px`], which is the `wgpu`
/// surface's own configured size (`egui-wgpu`'s `ScreenDescriptor::size_in_pixels`, what
/// `surface.configure` was last given). Written from the paint callback, read by the
/// overlay on the next frame.
///
/// This is the one number in the chain `egui` doesn't derive from the window each frame.
/// `egui-winit::take_egui_input` recomputes `viewport_rect` from `Window::inner_size()` and
/// `Window::scale_factor()` on *every* frame, while `eframe` only resizes the surface when
/// `winit` sends a `Resized` (the `WindowEvent::Resized` arm of
/// `eframe/src/native/wgpu_integration.rs`, which re-reads `inner_size()` itself). On iOS
/// those events come out of `layoutSubviews`, `safeAreaInsetsDidChange` and
/// `setContentScaleFactor:` in `vendor/winit/src/platform_impl/ios/view.rs`. If one is ever
/// missed or arrives late, `egui` lays a frame out at the window's real size and renders it
/// into a drawable of some other size, and CoreAnimation scales that drawable onto the
/// view: everything then appears a fixed *ratio* away from where it was laid out — and so
/// from where a finger on it lands — growing with the distance from the top-left corner.
/// That is the shape of the ☰ offset, and `px` against `vp × ppp` is the whole test.
static RENDERED_PX: std::sync::Mutex<Option<([u32; 2], f32)>> = std::sync::Mutex::new(None);

/// Draws nothing; it is in the frame only so [`RENDERED_PX`] learns the size the renderer
/// was handed. `prepare` is enough — it runs for every callback in the frame, while `paint`
/// is skipped for an empty viewport.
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

/// Adds [`SurfaceProbe`] to the frame, through whichever renderer is drawing it (iOS is
/// always `wgpu`; see `renderer::load`).
fn note_rendered_px(painter: &egui::Painter, rect: egui::Rect) {
    // iOS draws only through wgpu (`renderer::load`), and `eframe`'s `glow` feature isn't
    // even built for it — hence the `cfg` rather than a second match arm.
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

/// The side of the two corner reference squares, in points.
const REF_SIDE: f32 = 60.0;

/// Where the probe reported the top bar's ☰ off the device (`menu bar 28,61 40x32`),
/// hard-coded so the target stays put between runs and between builds: x, y, w, h.
const REF_MENU: [f32; 4] = [28.0, 61.0, 40.0, 32.0];

/// Reference markers at coordinates nothing computed: no safe area, no `content_rect`, no
/// layout, no `Ui`. The only input is `vp` ([`egui::Context::viewport_rect`]), and only to
/// find the far corner. What the device shows of these is ground truth for the question
/// every earlier theory assumed away — whether a point in `egui`'s coordinate space is the
/// same point on the glass.
///
/// - **red square, 60x60 at exactly (0,0)**: `egui`'s origin. Its corner has to sit in the
///   screen's own top-left corner — above the status bar, behind the notch — and its sides
///   have to measure 60 points, a little over a seventh of a 390-point-wide phone.
/// - **green square, 60x60 in `vp`'s bottom-right corner**: the far end of the same space,
///   flush with the bottom-right corner of the glass.
/// - **cyan lines right across the screen** at `sa.top` down from the top and `sa.bottom`
///   up from the bottom: the one landmark the device draws as well. The top line has to
///   run along the bottom edge of the status bar / Dynamic Island, the bottom one through
///   the home indicator. These are what catches a *stretch*: if the frame `egui` paints is
///   being scaled onto the screen (a `wgpu` surface configured at one size presented into
///   a view of another), both corner squares still land in their corners, because the
///   stretch maps corner to corner — but everything between them moves, and these lines
///   say by how much.
/// - **orange filled box at exactly (28,61)-(68,93)** with a cross at its centre (48,77):
///   where `egui` said the top bar's ☰ was. If the ☰ glyph is inside this box, paint and
///   layout agree and the ☰ really is where `egui` thinks; if the glyph is somewhere else,
///   they don't. Then tap the cross, whatever is drawn there, and read `tap` off the
///   overlay: `tap 48,77` means a finger on that spot arrives on that spot, and the fault
///   is further up in layout; anything else is the input side, and the difference is the
///   offset we have been chasing.
fn ground_truth(painter: &egui::Painter, vp: egui::Rect, sa_top: f32, sa_bottom: f32) {
    use egui::{Align2, Color32, FontId, Rect, Stroke, StrokeKind, pos2, vec2};
    let font = FontId::monospace(9.0);
    let label = |at: egui::Pos2, anchor: Align2, text: String, color: Color32| {
        painter.text(at, anchor, text, font.clone(), color);
    };
    // (0,0) outwards: the origin itself, ringed, so a corner cut off by a rounded screen
    // still shows which way the square runs.
    let red = Color32::from_rgb(255, 40, 40);
    let origin = Rect::from_min_size(egui::Pos2::ZERO, vec2(REF_SIDE, REF_SIDE));
    painter.rect_stroke(origin, 0.0, Stroke::new(3.0, red), StrokeKind::Inside);
    painter.circle_filled(egui::Pos2::ZERO, 4.0, red);
    label(pos2(REF_SIDE + 4.0, 2.0), Align2::LEFT_TOP, format!("0,0 {REF_SIDE:.0}pt"), red);
    // The far corner, inwards.
    let green = Color32::from_rgb(40, 255, 90);
    let far = Rect::from_min_max(vp.max - vec2(REF_SIDE, REF_SIDE), vp.max);
    painter.rect_stroke(far, 0.0, Stroke::new(3.0, green), StrokeKind::Inside);
    painter.circle_filled(vp.max, 4.0, green);
    label(far.left_top() - vec2(4.0, 0.0), Align2::RIGHT_BOTTOM, format!("{:.0},{:.0}", far.left(), far.top()), green);
    // The safe-area edges, which the device itself draws around: the stretch check.
    let cyan = Color32::from_rgb(0, 220, 255);
    for (y, name) in [(vp.top() + sa_top, "sa top"), (vp.bottom() - sa_bottom, "sa bottom")] {
        painter.hline(vp.x_range(), y, Stroke::new(1.0, cyan));
        label(pos2(vp.center().x, y - 2.0), Align2::CENTER_BOTTOM, format!("{name} y={y:.0}"), cyan);
    }
    // The ☰'s reported rect, filled, with a cross to aim at.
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

/// Diagnostic overlay for the iOS touch offset (the top bar's buttons answering taps
/// somewhere other than where they're drawn). Enabled on `YTM_TOUCH_PROBE=1` anywhere.
///
/// What it shows, over everything, down the left edge below the top bar:
/// - `vp`: [`egui::Context::viewport_rect`], the whole window as the app lays itself out,
///   outlined in white: if that outline isn't flush with the screen's edges, what's drawn
///   and what's touched are in different places, and nothing below here can be trusted.
/// - `ct`: [`egui::Context::content_rect`], what `egui` considers clear of the notch,
///   outlined in blue.
/// - `sa`: the safe area `egui-winit` read from `UIWindow.safeAreaInsets` this frame.
/// - `ppp`: points to pixels, and `egui`'s own zoom on top of it.
/// - `menu`: where a ☰ was drawn this pass (`note_menu`), outlined in green.
/// - `tap`: the last touch, from where it landed to where it last was, its phase, how far
///   it rolled, how long it was down, and whether `egui` would still call a release there
///   a click. **`click no` on a tap that looks fine is the bug**: the finger rolled more
///   than six points (`InputOptions::max_click_dist`) and `egui` threw the click away.
/// - `hit`: the widget `egui`'s hit test would have clicked at `to` — its id and the rect
///   it used, which is the rect from the *previous* pass — or `none`.
/// - `clip`: that widget's interact rect, when the clip rect cut it down.
/// - `now`: where that same widget was drawn in the pass the touch came in, shown only
///   when it differs from `hit`: that difference is the paint and the hit test coming
///   apart. Taken then and not now, so a stale touch can't make two different widgets
///   that happened to share an id look like one that moved.
/// - `ptr`: the pointer position `egui` is interacting with this frame.
/// - `px`: the pixel size the last frame was *rendered* at, and the points-to-pixels it was
///   rendered with, against the pixel size the frame was *laid out* at (`vp` × `ppp`).
///   `STRETCHED` on that line is a `wgpu` surface out of step with the window: see
///   [`RENDERED_PX`].
/// - `ref`: what the reference markers [`ground_truth`] draws claim to be, so a photo of
///   the screen carries its own key.
///
/// And, drawn: every interactive rect of the last pass in the top 200 points in magenta
/// (the top bar's buttons, where taps actually land), a red line from where the finger
/// landed to where it left, and the hit widget's rect in yellow. If the magenta boxes sit
/// above the icons they belong to, the hit test and the paint disagree; if the line's
/// start lands away from the finger, the touch coordinates come in wrong. And, under all
/// of it, [`ground_truth`]'s markers: fixed coordinates to check the screen against before
/// trusting any number above.
pub(super) fn touch_probe(ctx: &egui::Context) {
    use egui::{Color32, FontId, Rect, Stroke, StrokeKind, pos2, vec2};
    use std::sync::Mutex;
    if !probing() {
        return;
    }
    // The last touch, kept between frames.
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
        // This frame's hit test, which ran on the last pass's widget rects, and where that
        // same widget is in this pass: the whole question is whether those agree.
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
                    // The id's own `Debug` is as long as its source name: enough of it to
                    // tell the buttons apart, and no wider than a phone.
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
    // The size the last frame was rendered at against the size it was laid out at: equal
    // unless the surface and the window have come apart (see `RENDERED_PX`).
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
    // What the markers below claim, so a photo of the screen carries its own key.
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

    // `layer_painter` clips to `content_rect`, which on a phone starts below the notch:
    // without this the probe's own `vp` outline loses its top edge, and the reference
    // markers below — the whole point of which is that they sit at coordinates no one
    // computed — would be cut off at the one place worth looking at.
    let painter = ctx
        .layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::unique("touch-probe")))
        .with_clip_rect(Rect::EVERYTHING);
    // The window and the notch-free area as the app sees them, against the screen's own
    // edges: the one check that what's drawn and what's touched share a coordinate space.
    painter.rect_stroke(vp.shrink(0.5), 0.0, Stroke::new(1.0, Color32::WHITE), StrokeKind::Inside);
    painter.rect_stroke(ct.shrink(0.5), 0.0, Stroke::new(1.0, Color32::from_rgb(80, 160, 255)), StrokeKind::Inside);
    // The hit rects of the last pass, where the top bar is: if these don't sit on the
    // icons, the paint and the hit test have come apart.
    for rect in ctx.interactive_rects_last_pass() {
        if rect.top() < vp.top() + 200.0 && rect.width() < vp.width() {
            painter.rect_stroke(rect, 0.0, Stroke::new(1.0, Color32::from_rgb(255, 0, 200)), StrokeKind::Inside);
        }
    }
    if let Some((_, rect)) = menu {
        // Filled, not just outlined: on a photo of a phone a two-point green line next to
        // a white icon is easy to read as part of the icon, and the question being asked
        // is exactly whether the icon is inside this rect or somewhere else entirely.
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
        // Where it landed, crossed; where it left, ringed; and the roll between them.
        painter.line_segment([tap.from - vec2(14.0, 0.0), tap.from + vec2(14.0, 0.0)], cross);
        painter.line_segment([tap.from - vec2(0.0, 14.0), tap.from + vec2(0.0, 14.0)], cross);
        painter.circle_stroke(tap.to, 8.0, cross);
        painter.line_segment([tap.from, tap.to], cross);
    }
    // Clear of the top bar it's about, and of the player bar at the bottom.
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

#[cfg(test)]
mod script_key_tests {
    use super::script_key;
    use egui::Key;

    #[test]
    fn a_key_is_found_by_its_name_in_either_case() {
        assert_eq!(script_key("f"), Some(Key::F));
        assert_eq!(script_key("esc"), Some(Key::Escape));
        assert_eq!(script_key("enter"), Some(Key::Enter));
        assert_eq!(script_key("Enter"), Some(Key::Enter));
        assert_eq!(script_key("tab"), Some(Key::Tab));
        assert_eq!(script_key("space"), Some(Key::Space));
        assert_eq!(script_key("ArrowLeft"), Some(Key::ArrowLeft));
        assert_eq!(script_key("F11"), Some(Key::F11));
        assert_eq!(script_key("nope"), None);
        assert_eq!(script_key(""), None);
    }
}
