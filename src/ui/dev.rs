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
/// clicks, `d:x,y` and `u:x,y` press and let go there (a drag, with moves between), `md:x,y` and `mu:x,y` the same with the middle button, `r:w,h` resizes, `t:text` types, `k:esc` presses Esc (`k:f` F, and so on), `w:n` scrolls n lines (down), `f:n` flicks a touchpad n pixels (down) over 0.1 s, as Wayland sends it, `s:name` saves `<YTM_SCRIPT_DIR>/name.png`, `q` quits.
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
                ("k", _) if egui::Key::from_name(&value.to_uppercase()).is_some() || value == "esc" => {
                    let key = if value == "esc" { egui::Key::Escape } else { egui::Key::from_name(&value.to_uppercase()).unwrap_or(egui::Key::Escape) };
                    steps.push((at, Step::Key(key)));
                }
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

/// Whether the touch probe is on: always under iOS, and on `YTM_TOUCH_PROBE=1` anywhere.
fn probing() -> bool {
    cfg!(target_os = "ios") || dev_var("YTM_TOUCH_PROBE").is_some()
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

/// Diagnostic overlay for the iOS touch offset (the top bar's buttons answering taps
/// somewhere other than where they're drawn). Always on under iOS, and on
/// `YTM_TOUCH_PROBE=1` anywhere, since there's no way to read any of this off a device.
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
///
/// And, drawn: every interactive rect of the last pass in the top 200 points in magenta
/// (the top bar's buttons, where taps actually land), a red line from where the finger
/// landed to where it left, and the hit widget's rect in yellow. If the magenta boxes sit
/// above the icons they belong to, the hit test and the paint disagree; if the line's
/// start lands away from the finger, the touch coordinates come in wrong.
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
    text += &match ptr {
        Some(p) => format!("\nptr {:.0},{:.0}", p.x, p.y),
        None => "\nptr -".to_owned(),
    };

    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::unique("touch-probe")));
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
        painter.rect_stroke(rect, 0.0, Stroke::new(2.0, Color32::from_rgb(0, 255, 120)), StrokeKind::Outside);
    }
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
