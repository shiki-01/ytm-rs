//! Cloudflare Turnstile for the Better Lyrics API, completed the same way the browser
//! extension does: the API's own challenge page runs in a real browser engine
//! (WebView2) and its widget reports the token. The widget uses
//! `appearance: interaction-only`, so it normally passes invisibly; if Cloudflare wants
//! an interaction, the window is shown so the user can complete it. Nothing here
//! solves or forges the challenge.
//!
//! Like the sign-in window, this runs in a child process (`ytm-rs --turnstile <dir>`)
//! because tao and winit can't share a process. On iOS, where there is no child
//! process, the Swift side runs the same page in an in-process `WKWebView` instead
//! (see `mod ios` below).

use std::path::PathBuf;
use std::time::Duration;
#[cfg(not(target_os = "ios"))]
use std::time::Instant;

#[cfg(not(target_os = "ios"))]
use tao::event::{Event, StartCause, WindowEvent};
#[cfg(not(target_os = "ios"))]
use tao::event_loop::{ControlFlow, EventLoopBuilder};
#[cfg(not(target_os = "ios"))]
use tao::platform::run_return::EventLoopExtRunReturn;
#[cfg(not(target_os = "ios"))]
use tao::window::WindowBuilder;
#[cfg(not(target_os = "ios"))]
use wry::{PageLoadEvent, WebContext, WebViewBuilder};

pub const FLAG: &str = "--turnstile";
const CHALLENGE: &str = "https://lyrics.api.dacubeking.com/challenge";
/// The widget says when it needs an interaction; this is only a fallback in case that
/// never arrives. Counted from the page having loaded, since a cold WebView2 start can
/// take longer than an invisible pass does.
const SHOW_AFTER: Duration = Duration::from_secs(15);
/// Give up if nothing happens (e.g. the user ignores a shown challenge).
const GIVE_UP_AFTER: Duration = Duration::from_secs(120);
/// The size the window is created and shown with (and centered with). It must not
/// change later: show() resizing it would keep the frame's top-left
/// fixed on macOS and knock the window off-center.
#[cfg(not(target_os = "ios"))]
const WINDOW_SIZE: tao::dpi::LogicalSize<f64> = tao::dpi::LogicalSize::new(360.0, 160.0);

/// The challenge page posts to `window.parent`; at top level that is the page itself,
/// so forward those messages to the native side. The page doesn't say when the widget
/// wants an interaction, so give the widget a before-interactive callback too; it reads
/// it when it renders on DOMContentLoaded, and this listener runs first.
const BRIDGE: &str = r#"
window.addEventListener('message', function (e) {
  if (e.data && typeof e.data.type === 'string' && e.data.type.indexOf('turnstile-') === 0) {
    window.ipc.postMessage(JSON.stringify(e.data));
  }
});
window.ytmTurnstileInteractive = function () {
  window.ipc.postMessage(JSON.stringify({ type: 'turnstile-interactive' }));
};
document.addEventListener('DOMContentLoaded', function () {
  document.querySelectorAll('.cf-turnstile').forEach(function (el) {
    if (!el.getAttribute('data-before-interactive-callback')) {
      el.setAttribute('data-before-interactive-callback', 'ytmTurnstileInteractive');
    }
  });
});
"#;

/// iOS has no child process to run a webview in, so the challenge runs in the app's
/// own process instead: a `WKWebView` presented by the Swift side (see `mod ios`).
/// The profile dir is unused there; the webview's default data store keeps the
/// challenge's cookies between runs, like the desktop profile does.
#[cfg(target_os = "ios")]
pub fn obtain(_profile_dir: PathBuf) -> anyhow::Result<String> {
    ios::obtain()
}

/// The iOS bridge to the Swift challenge sheet (`ios/Sources/TurnstileWebView.swift`),
/// shaped like the sign-in one (`login::ios`): Swift registers an opener before the
/// app starts, Rust calls it with a request id and blocks until Swift answers that id
/// exactly once through `ytm_rs_ios_turnstile_result`. Blocking is safe here because
/// `obtain` is only ever called on a blocking-pool thread (`spawn_blocking` in
/// `lyrics::Client::token`), never on the UI or a runtime worker.
#[cfg(target_os = "ios")]
mod ios {
    use std::ffi::{CStr, c_char};
    use std::sync::Mutex;
    use std::sync::mpsc::{Sender, channel};

    /// The Swift entry that runs the challenge for a request id; it must later call
    /// `ytm_rs_ios_turnstile_result` with the same id exactly once.
    type OpenFn = extern "C" fn(u64);

    const STATUS_TOKEN: u8 = 0;
    const STATUS_CANCELLED: u8 = 1;
    const STATUS_FAILED: u8 = 2;

    static OPEN: Mutex<Option<OpenFn>> = Mutex::new(None);
    static PENDING: Mutex<Option<(u64, Sender<anyhow::Result<String>>)>> = Mutex::new(None);
    static NEXT_ID: Mutex<u64> = Mutex::new(0);

    pub fn obtain() -> anyhow::Result<String> {
        let (tx, rx) = channel();
        // The locks are released before `open` can run.
        let id = {
            let mut pending = PENDING.lock().unwrap();
            if pending.is_some() {
                anyhow::bail!("lyrics verification is already running");
            }
            let mut next = NEXT_ID.lock().unwrap();
            *next += 1;
            let id = *next;
            *pending = Some((id, tx));
            id
        };
        let open = *OPEN.lock().unwrap();
        let Some(open) = open else {
            PENDING.lock().unwrap().take();
            anyhow::bail!("lyrics verification is not available in this build");
        };
        open(id);
        match rx.recv_timeout(super::GIVE_UP_AFTER) {
            Ok(res) => res,
            Err(_) => {
                // Give up; a late answer finds no pending request and is ignored.
                let mut pending = PENDING.lock().unwrap();
                if matches!(pending.as_ref(), Some((p, _)) if *p == id) {
                    pending.take();
                }
                anyhow::bail!("timed out waiting for verification")
            }
        }
    }

    fn complete(id: u64, res: anyhow::Result<String>) {
        // Taken under the lock, run outside it.
        let tx = {
            let mut pending = PENDING.lock().unwrap();
            match pending.as_ref() {
                Some((p, _)) if *p == id => pending.take().map(|(_, tx)| tx),
                _ => None,
            }
        };
        match tx {
            Some(tx) => {
                let _ = tx.send(res);
            }
            None => log::debug!("turnstile: ignoring a result for request {id}"),
        }
    }

    #[cfg_attr(target_os = "ios", unsafe(no_mangle))]
    pub extern "C" fn ytm_rs_register_ios_turnstile(open_fn: Option<OpenFn>) {
        *OPEN.lock().unwrap() = open_fn;
    }

    /// # Safety
    /// `payload` must be null or point to a valid NUL-terminated string, which is only
    /// read during this call.
    #[cfg_attr(target_os = "ios", unsafe(no_mangle))]
    pub unsafe extern "C" fn ytm_rs_ios_turnstile_result(request_id: u64, status: u8, payload: *const c_char) {
        let text = if payload.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(payload) }.to_string_lossy().into_owned()
        };
        let res = match status {
            STATUS_TOKEN if !text.is_empty() => Ok(text),
            STATUS_TOKEN => Err(anyhow::anyhow!("verification returned an empty token")),
            STATUS_CANCELLED => Err(anyhow::anyhow!("verification cancelled")),
            STATUS_FAILED if !text.is_empty() => Err(anyhow::anyhow!("lyrics verification failed: {text}")),
            STATUS_FAILED => Err(anyhow::anyhow!("lyrics verification failed")),
            other => Err(anyhow::anyhow!("unknown iOS verification status ({other})")),
        };
        complete(request_id, res);
    }
}

/// Run the challenge in a child process; returns the Turnstile token.
#[cfg(not(target_os = "ios"))]
pub fn obtain(profile_dir: PathBuf) -> anyhow::Result<String> {
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    crate::proxy::pass_to(&mut cmd);
    crate::login::webkit_env(&mut cmd);
    let out = cmd
        .arg(FLAG)
        .arg(&profile_dir)
        .arg(crate::i18n::current())
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().last().unwrap_or_default();
    if let Some(t) = line.strip_prefix("token ") {
        Ok(t.to_owned())
    } else if let Some(e) = line.strip_prefix("failed ") {
        anyhow::bail!("lyrics verification failed: {e}")
    } else {
        anyhow::bail!("lyrics verification window exited ({})", out.status)
    }
}

/// Entry point of the child process. Never actually reached on iOS, since [`obtain`]
/// there never starts this as a child process.
#[cfg(target_os = "ios")]
pub fn child_main(_profile_dir: PathBuf) {}

/// Entry point of the child process.
#[cfg(not(target_os = "ios"))]
pub fn child_main(profile_dir: PathBuf) {
    match run(profile_dir) {
        Ok(token) => println!("token {token}"),
        Err(e) => println!("failed {e:#}"),
    }
}

#[cfg(not(target_os = "ios"))]
fn run(profile_dir: PathBuf) -> anyhow::Result<String> {
    let mut event_loop = EventLoopBuilder::<String>::with_user_event().build();
    // macOS: no Dock icon for a window that's usually never shown, and no taking over
    // from the app the user is in when this starts (tao activates ignoring it otherwise,
    // on every run, even one that passes invisibly).
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        event_loop.set_activate_ignoring_other_apps(false);
    }
    let window = WindowBuilder::new()
        .with_title(crate::tr!("login-lyrics"))
        .with_inner_size(WINDOW_SIZE)
        .with_visible(false)
        // Nothing here takes the keyboard: not the window, not the page in it.
        .with_focused(false)
        .build(&event_loop)?;

    // Centered on the main screen. Physical pixels throughout: monitor position/size
    // and the window size on that monitor are all physical, with the window's logical
    // size scaled by that monitor's scale factor.
    if let Some(monitor) = window.primary_monitor() {
        let size: tao::dpi::PhysicalSize<u32> = WINDOW_SIZE.to_physical(monitor.scale_factor());
        // Center the frame, not just the content: set_outer_position pins the frame's
        // top-left, so sizing from the content alone leaves the title bar pushing the
        // whole window half a title bar low. The window is still hidden, but tao's
        // outer_size() reads NSWindow::frame, which exists from creation, so the
        // measured title-bar delta is real, not an estimate. The delta comes back in
        // the building screen's physical pixels; points are screen-independent, so
        // rescale it for this monitor, which may run at a different scale. Saturating:
        // on Linux, tao's outer size is meaningless until the window is first configured.
        let build_scale = window.scale_factor();
        let (outer, inner) = (window.outer_size(), window.inner_size());
        let frame_delta_w = outer.width.saturating_sub(inner.width) as f64 / build_scale;
        let frame_delta_h = outer.height.saturating_sub(inner.height) as f64 / build_scale;
        let monitor_scale = monitor.scale_factor();
        let frame = tao::dpi::PhysicalSize::new(
            (size.width as f64 + frame_delta_w * monitor_scale) as u32,
            (size.height as f64 + frame_delta_h * monitor_scale) as u32,
        );
        let origin = monitor.position();
        let at = tao::dpi::PhysicalPosition::new(
            origin.x + (monitor.size().width.saturating_sub(frame.width) / 2) as i32,
            origin.y + (monitor.size().height.saturating_sub(frame.height) / 2) as i32,
        );
        // macOS reports a screen in its own scale's pixels but turns a window position
        // back into points with the window's scale, which differs when the window starts
        // on another screen: hand it points.
        let at: tao::dpi::Position =
            if cfg!(target_os = "macos") { at.to_logical::<f64>(monitor_scale).into() } else { at.into() };
        window.set_outer_position(at);
    }

    let proxy = event_loop.create_proxy();
    let loaded_proxy = proxy.clone();
    let mut context = WebContext::new(Some(profile_dir));
    let webview = crate::login::build_in(
        crate::proxy::webview(WebViewBuilder::new_with_web_context(&mut context), false)
            .with_initialization_script(BRIDGE)
            .with_focused(false)
            .with_ipc_handler(move |req| {
                let _ = proxy.send_event(req.body().clone());
            })
            .with_on_page_load_handler(move |ev, _| {
                if matches!(ev, PageLoadEvent::Finished) {
                    let _ = loaded_proxy.send_event(r#"{"type":"loaded"}"#.to_owned());
                }
            })
            .with_url(CHALLENGE),
        &window,
    )?;

    let started = Instant::now();
    let mut loaded: Option<Instant> = None;
    let mut result: anyhow::Result<String> = Err(anyhow::anyhow!("closed before verification finished"));
    event_loop.run_return(|event, _, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(500));
        match event {
            Event::UserEvent(msg) => {
                let v: serde_json::Value = serde_json::from_str(&msg).unwrap_or_default();
                match v["type"].as_str() {
                    Some("turnstile-token") => {
                        result = v["token"]
                            .as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| anyhow::anyhow!("empty token"));
                        *flow = ControlFlow::Exit;
                    }
                    Some("turnstile-error") => {
                        result = Err(anyhow::anyhow!("challenge error {}", v["error"]));
                        *flow = ControlFlow::Exit;
                    }
                    Some("turnstile-timeout") => {
                        result = Err(anyhow::anyhow!("challenge timed out"));
                        *flow = ControlFlow::Exit;
                    }
                    Some("turnstile-interactive") => show(&window),
                    Some("loaded") => {
                        loaded.get_or_insert_with(Instant::now);
                    }
                    // Expired before use: ask the widget for a fresh one.
                    Some("turnstile-expired") => {
                        let _ = webview.evaluate_script("turnstile.reset()");
                    }
                    _ => {}
                }
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                let waited = started.elapsed();
                if waited > GIVE_UP_AFTER {
                    result = Err(anyhow::anyhow!("timed out waiting for verification"));
                    *flow = ControlFlow::Exit;
                } else if loaded.is_some_and(|t| t.elapsed() > SHOW_AFTER) {
                    show(&window);
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
    drop(webview);
    result
}

/// Cloudflare wants an interaction; let the user see the widget. The window can appear
/// around a song change while the user is typing in another app, so it must be visible
/// and floating but must not take the keyboard. Showing alone would on Windows (and with
/// some X11 window managers), so it's shown unfocusable, then made focusable again so a
/// click on it works as usual.
#[cfg(not(target_os = "ios"))]
fn show(window: &tao::window::Window) {
    if !window.is_visible() {
        window.set_focusable(false);
        window.set_visible(true);
        window.set_always_on_top(true);
        window.set_focusable(true);
    }
}
