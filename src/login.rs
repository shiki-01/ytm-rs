//! "Sign in with Google" and "Sign in to Spotify" windows.
//!
//! Opens the service's normal sign-in page in the system webview (WebView2 on Windows,
//! WKWebView on macOS, WebKitGTK on Linux), waits until the flow lands on the app's
//! site, then hands the session cookies (HttpOnly ones included) to the app.
//!
//! The window runs in a child process on desktop (`ytm-rs --login <dir>`): tao and winit
//! crash when both pump windows in one process (STATUS_FATAL_USER_CALLBACK_EXCEPTION),
//! and a separate process also returns all webview memory to the OS once sign-in ends.
//! On iOS there is no child process: [`spawn`] asks `ios/Sources/LoginWebView.swift` to
//! present a modal `WKWebView` over a small C ABI registered before `ytm_rs_main()`.

use std::path::PathBuf;

#[cfg(not(target_os = "ios"))]
use tao::event::{Event, WindowEvent};
#[cfg(not(target_os = "ios"))]
use tao::event_loop::{ControlFlow, EventLoopBuilder};
#[cfg(not(target_os = "ios"))]
use tao::platform::run_return::EventLoopExtRunReturn;
#[cfg(not(target_os = "ios"))]
use tao::window::WindowBuilder;
#[cfg(not(target_os = "ios"))]
use wry::{PageLoadEvent, WebContext, WebViewBuilder};

/// Which sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    /// youtube.com, for YouTube Music.
    Google,
    /// open.spotify.com, for the Spotify transfer.
    Spotify,
}

#[cfg_attr(target_os = "ios", allow(dead_code))]
impl Site {
    fn flag(self) -> &'static str {
        match self {
            Site::Google => FLAG,
            Site::Spotify => SPOTIFY_FLAG,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Site::Google => crate::tr!("login-youtube"),
            Site::Spotify => crate::tr!("transfer-sign-in-spotify"),
        }
    }

    fn start(self) -> &'static str {
        match self {
            Site::Google => "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F",
            Site::Spotify => "https://accounts.spotify.com/en/login?continue=https%3A%2F%2Fopen.spotify.com%2F",
        }
    }

    /// Where the flow lands once signed in.
    fn home(self) -> &'static str {
        match self {
            Site::Google => "https://music.youtube.com/",
            Site::Spotify => "https://open.spotify.com/",
        }
    }

    /// The cookie that only a signed-in session has.
    fn session_cookie(self) -> &'static str {
        match self {
            Site::Google => "SAPISID",
            Site::Spotify => "sp_dc",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Google: the `Cookie` header value for youtube.com. Spotify: the `sp_dc` cookie's value.
    Cookie(String),
    Cancelled,
    Failed(String),
}

/// What to do with the outcome of a sign-in request. (Only the iOS bridge uses it
/// outside tests.)
#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
type Callback = Box<dyn FnOnce(Outcome) + Send>;

/// One outstanding request at a time, matched by id. (Only the iOS bridge uses it
/// outside tests.)
#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
#[derive(Default)]
struct Tracker {
    next_id: u64,
    active: Option<(u64, Callback)>,
}

#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
impl Tracker {
    /// Starts a request, returning its id; `Err` gives the callback back if one is
    /// already outstanding.
    fn begin(&mut self, cb: Callback) -> Result<u64, Callback> {
        if self.active.is_some() {
            return Err(cb);
        }
        self.next_id += 1;
        self.active = Some((self.next_id, cb));
        Ok(self.next_id)
    }

    /// Takes the callback of request `id`; `None` for a stale, unknown or already
    /// answered id (so a duplicate notification is ignored).
    fn finish(&mut self, id: u64) -> Option<Callback> {
        match self.active {
            Some((active, _)) if active == id => self.active.take().map(|(_, cb)| cb),
            _ => None,
        }
    }
}

/// Safari's user agent (macOS always reports 10_15_7 here, whatever the version).
#[cfg(target_os = "macos")]
const SAFARI_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

/// Command-line flags that make the binary run only a sign-in window.
pub const FLAG: &str = "--login";
pub const SPOTIFY_FLAG: &str = "--login-spotify";

/// Show the sign-in sheet on iOS (`ios/Sources/LoginWebView.swift`, a modal
/// `WKWebView`); `done` is called exactly once.
#[cfg(target_os = "ios")]
pub fn spawn(site: Site, _profile_dir: PathBuf, done: impl FnOnce(Outcome) + Send + 'static) {
    ios::spawn(site, Box::new(done));
}

/// Show the sign-in window in a child process; `done` is called exactly once.
#[cfg(not(target_os = "ios"))]
pub fn spawn(site: Site, profile_dir: PathBuf, done: impl FnOnce(Outcome) + Send + 'static) {
    std::thread::Builder::new()
        .name("login".into())
        .spawn(move || {
            let res = std::env::current_exe().and_then(|exe| {
                let mut cmd = std::process::Command::new(exe);
                crate::proxy::pass_to(&mut cmd);
                webkit_env(&mut cmd);
                cmd.arg(site.flag())
                    .arg(&profile_dir)
                    .arg(crate::i18n::current())
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output()
            });
            done(match res {
                Err(e) => Outcome::Failed(format!("could not start sign-in window: {e}")),
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    let line = text.lines().last().unwrap_or_default();
                    if let Some(c) = line.strip_prefix("cookie ") {
                        Outcome::Cookie(c.to_owned())
                    } else if let Some(e) = line.strip_prefix("failed ") {
                        Outcome::Failed(e.to_owned())
                    } else if line == "cancelled" {
                        Outcome::Cancelled
                    } else {
                        Outcome::Failed(format!("sign-in window exited unexpectedly ({})", out.status))
                    }
                }
            })
        })
        .expect("spawn login thread");
}

/// For a webview window's process. WebKitGTK's DMA-BUF renderer draws nothing at all
/// with NVIDIA's own driver on many cards, so the window stays blank: there it draws
/// the older way. `WEBKIT_DISABLE_DMABUF_RENDERER=0` keeps it.
#[cfg(not(target_os = "ios"))]
pub fn webkit_env(cmd: &mut std::process::Command) {
    const VAR: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
    if cfg!(target_os = "linux") && std::env::var_os(VAR).is_none() && std::path::Path::new("/proc/driver/nvidia/version").exists() {
        cmd.env(VAR, "1");
    }
}

/// Entry point of the child process: run the window and report on stdout. Never
/// actually reached on iOS, since [`spawn`] there never starts this as a child process.
#[cfg(target_os = "ios")]
pub fn child_main(_site: Site, _profile_dir: PathBuf) {}

/// Entry point of the child process: run the window and report on stdout.
#[cfg(not(target_os = "ios"))]
pub fn child_main(site: Site, profile_dir: PathBuf) {
    match run(site, profile_dir) {
        Ok(Outcome::Cookie(c)) => println!("cookie {c}"),
        Ok(Outcome::Cancelled) => println!("cancelled"),
        Ok(Outcome::Failed(e)) => println!("failed {e}"),
        Err(e) => println!("failed {e:#}"),
    }
}

/// Put the webview in its window. On Linux it goes in the GTK box tao made for it:
/// wry's plain `build` only works with an X11 window that already exists, and these
/// start hidden (and Wayland has no such window at all).
#[cfg(not(target_os = "ios"))]
pub fn build_in<'a>(builder: WebViewBuilder<'a>, window: &'a tao::window::Window) -> wry::Result<wry::WebView> {
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().expect("tao makes a vbox by default"))
    }
    #[cfg(not(target_os = "linux"))]
    builder.build(window)
}

/// The cookies the browser would send to `url`.
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn cookies_for(webview: &wry::WebView, url: &str) -> wry::Result<Vec<wry::cookie::Cookie<'static>>> {
    webview.cookies_for_url(url)
}

/// On macOS wry's `cookies_for_url` keeps only cookies set for exactly the page's host, so
/// Google's, set for `.youtube.com`, never came back and signing in never finished.
#[cfg(target_os = "macos")]
fn cookies_for(webview: &wry::WebView, url: &str) -> wry::Result<Vec<wry::cookie::Cookie<'static>>> {
    let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    Ok(webview.cookies()?.into_iter().filter(|c| c.domain().is_some_and(|d| domain_matches(&host, d))).collect())
}

/// Whether a cookie for `domain` (".youtube.com", "youtube.com", "music.youtube.com")
/// goes to `host`.
#[cfg(not(target_os = "ios"))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn domain_matches(host: &str, domain: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}

/// Delete the webview profile so the next sign-in starts fresh (on sign-out, and after
/// signing in). The browser processes can hold its files for a moment after the
/// window closes, so it tries again for a few seconds; blocks meanwhile.
pub fn forget(profile_dir: &std::path::Path) {
    for tries in 1..=10 {
        match std::fs::remove_dir_all(profile_dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) if tries == 10 => log::warn!("couldn't delete the sign-in window's profile {}: {e}", profile_dir.display()),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
    }
}

/// WKWebView has no profile folder (wry ignores the context's on macOS), so each
/// profile gets a data store of its own (macOS 14+; older ones share the default),
/// named by an id kept in the folder. `forget` deletes the folder, so the next sign-in
/// starts from a fresh store.
#[cfg(target_os = "macos")]
fn store_id(profile_dir: &std::path::Path) -> [u8; 16] {
    use sha1::Digest;
    let file = profile_dir.join("store-id");
    if let Ok(saved) = std::fs::read(&file)
        && let Ok(id) = <[u8; 16]>::try_from(saved.as_slice())
    {
        return id;
    }
    let seed = format!("{} {:?} {}", profile_dir.display(), std::time::SystemTime::now(), std::process::id());
    let mut id = [0u8; 16];
    id.copy_from_slice(&sha1::Sha1::digest(seed)[..16]);
    let _ = std::fs::create_dir_all(profile_dir);
    let _ = std::fs::write(&file, id);
    id
}

#[cfg(not(target_os = "ios"))]
fn run(site: Site, profile_dir: PathBuf) -> anyhow::Result<Outcome> {
    let mut event_loop = EventLoopBuilder::<()>::with_user_event().build();

    let window = WindowBuilder::new()
        .with_title(site.title())
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 720.0))
        .build(&event_loop)?;

    let proxy = event_loop.create_proxy();
    #[cfg(target_os = "macos")]
    let store = store_id(&profile_dir);
    let mut context = WebContext::new(Some(profile_dir));
    let builder = WebViewBuilder::new_with_web_context(&mut context);
    #[cfg(target_os = "macos")]
    let builder = {
        use wry::WebViewBuilderExtDarwin;
        // WKWebView's own user agent has no "Version/… Safari/…", so YouTube Music takes it
        // for an unknown browser and shows "not optimized for your browser" instead of the
        // site. Say it's Safari, which is the engine it is.
        builder.with_data_store_identifier(store).with_user_agent(SAFARI_UA)
    };
    // Google binds a sign-in from a browser that offers device-bound sessions to a key
    // only that browser holds (`__Secure-1PSIDRTS`, renewed every 10 minutes), so the
    // copy the app takes stops working after some hours. Without them Google signs in
    // the way it does Firefox and Safari, and the copy lasts.
    let webview = build_in(
        crate::proxy::webview(builder, matches!(site, Site::Google))
            .with_url(site.start())
            .with_on_page_load_handler(move |ev, url| {
                if matches!(ev, PageLoadEvent::Finished) && url.starts_with(site.home()) {
                    let _ = proxy.send_event(());
                }
            }),
        &window,
    )?;

    let mut outcome = Outcome::Cancelled;
    event_loop.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(()) => match cookies_for(&webview, site.home()) {
                Ok(cookies) => {
                    // Landing there while signed out also fires this; only a signed-in
                    // session has the session cookie (SAPISID, sp_dc).
                    if let Some(c) = cookies.iter().find(|c| c.name() == site.session_cookie()) {
                        outcome = Outcome::Cookie(match site {
                            Site::Spotify => c.value().to_owned(),
                            Site::Google => cookies.iter().map(|c| format!("{}={}", c.name(), c.value())).collect::<Vec<_>>().join("; "),
                        });
                        *flow = ControlFlow::Exit;
                    }
                }
                Err(e) => {
                    outcome = Outcome::Failed(format!("could not read cookies: {e}"));
                    *flow = ControlFlow::Exit;
                }
            },
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
    drop(webview);
    Ok(outcome)
}

#[cfg(any(target_os = "ios", all(test, unix)))]
mod ios {
    use super::{Callback, Outcome, Site, Tracker};
    use std::ffi::{CStr, c_char};
    use std::sync::Mutex;

    /// The Swift entry that presents the sign-in sheet (`request_id`, `site`:
    /// 0 = Google, 1 = Spotify); it must later call `ytm_rs_ios_login_result` with
    /// the same id exactly once.
    type OpenFn = extern "C" fn(u64, u8);

    const SITE_GOOGLE: u8 = 0;
    const SITE_SPOTIFY: u8 = 1;

    const STATUS_COOKIE: u8 = 0;
    const STATUS_CANCELLED: u8 = 1;
    const STATUS_FAILED: u8 = 2;

    static OPEN: Mutex<Option<OpenFn>> = Mutex::new(None);
    static TRACKER: Mutex<Tracker> = Mutex::new(Tracker { next_id: 0, active: None });

    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    pub fn spawn(site: Site, done: Callback) {
        // The lock is released before `done` or `open` can run.
        let begun = TRACKER.lock().unwrap().begin(done);
        let id = match begun {
            Ok(id) => id,
            Err(done) => return done(Outcome::Failed("sign-in window is already open".into())),
        };
        let open = *OPEN.lock().unwrap();
        let Some(open) = open else {
            log::error!("login: no opener registered by the Swift side");
            return complete(id, Outcome::Failed("iOS sign-in is not registered".into()));
        };
        let raw_site = match site {
            Site::Google => SITE_GOOGLE,
            Site::Spotify => SITE_SPOTIFY,
        };
        open(id, raw_site);
    }

    fn complete(id: u64, outcome: Outcome) {
        // Taken under the lock, run outside it.
        let cb = TRACKER.lock().unwrap().finish(id);
        match cb {
            Some(cb) => cb(outcome),
            None => log::debug!("login: ignoring a result for request {id}"),
        }
    }

    #[cfg_attr(target_os = "ios", unsafe(no_mangle))]
    pub extern "C" fn ytm_rs_register_ios_login(open_fn: Option<OpenFn>) {
        *OPEN.lock().unwrap() = open_fn;
    }

    /// # Safety
    /// `payload` must be null or point to a valid NUL-terminated string, which is only
    /// read during this call.
    #[cfg_attr(target_os = "ios", unsafe(no_mangle))]
    pub unsafe extern "C" fn ytm_rs_ios_login_result(request_id: u64, status: u8, payload: *const c_char) {
        let text = if payload.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(payload) }.to_string_lossy().into_owned()
        };
        let outcome = match status {
            STATUS_COOKIE if !text.is_empty() => Outcome::Cookie(text),
            STATUS_COOKIE => Outcome::Failed("sign-in returned an empty cookie".into()),
            STATUS_CANCELLED => Outcome::Cancelled,
            STATUS_FAILED if !text.is_empty() => Outcome::Failed(text),
            STATUS_FAILED => Outcome::Failed("sign-in failed".into()),
            other => Outcome::Failed(format!("unknown iOS sign-in status ({other})")),
        };
        complete(request_id, outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn recorder() -> (Arc<Mutex<Vec<Outcome>>>, impl Fn() -> Callback) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        (log, move || {
            let l = l.clone();
            Box::new(move |o| l.lock().unwrap().push(o))
        })
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn parent_domain_cookies_go_to_subdomains() {
        assert!(domain_matches("music.youtube.com", ".youtube.com"));
        assert!(domain_matches("music.youtube.com", "youtube.com"));
        assert!(domain_matches("music.youtube.com", "music.youtube.com"));
        assert!(!domain_matches("music.youtube.com", "accounts.google.com"));
        assert!(!domain_matches("music.youtube.com", "tube.com"));
        assert!(!domain_matches("evilyoutube.com", ".youtube.com"));
    }

    #[test]
    fn answers_once_and_ignores_duplicates() {
        let (log, make) = recorder();
        let mut t = Tracker::default();
        let id = t.begin(make()).ok().unwrap();
        t.finish(id).unwrap()(Outcome::Cookie("SAPISID=1".into()));
        assert!(t.finish(id).is_none());
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn refuses_a_second_request_while_busy() {
        let (log, make) = recorder();
        let mut t = Tracker::default();
        let id = t.begin(make()).ok().unwrap();
        assert!(t.begin(make()).is_err());
        t.finish(id).unwrap()(Outcome::Failed("boom".into()));
        assert_eq!(*log.lock().unwrap(), vec![Outcome::Failed("boom".into())]);
        assert!(t.begin(make()).is_ok());
    }

    #[test]
    fn stale_ids_do_not_release_the_current_request() {
        let (_log, make) = recorder();
        let mut t = Tracker::default();
        let old = t.begin(make()).ok().unwrap();
        t.finish(old).unwrap()(Outcome::Cancelled);
        let new = t.begin(make()).ok().unwrap();
        assert!(t.finish(old).is_none());
        assert!(t.finish(new + 1).is_none());
        assert!(t.finish(new).is_some());
    }
}

#[cfg(all(test, unix))]
mod ios_tests {
    use super::ios::*;
    use super::{Callback, Outcome, Site};
    use std::ffi::CString;
    use std::sync::{Arc, Mutex};

    static LAST: Mutex<Option<(u64, u8)>> = Mutex::new(None);

    extern "C" fn fake_open(id: u64, site: u8) {
        *LAST.lock().unwrap() = Some((id, site));
    }

    fn capture() -> (Arc<Mutex<Vec<Outcome>>>, Callback) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        (got, Box::new(move |o| g.lock().unwrap().push(o)))
    }

    /// One test: the bridge's statics are process-wide, so the steps must not interleave.
    #[test]
    fn bridge_round_trips() {
        // Nothing registered: fails immediately and releases the tracker slot.
        ytm_rs_register_ios_login(None);
        let (got, cb) = capture();
        spawn(Site::Google, cb);
        assert_eq!(*got.lock().unwrap(), vec![Outcome::Failed("iOS sign-in is not registered".into())]);

        // Registered (Google = 0): reaches Swift; a busy second request is refused.
        ytm_rs_register_ios_login(Some(fake_open));
        let (got, cb) = capture();
        spawn(Site::Google, cb);
        let (id, site) = LAST.lock().unwrap().take().unwrap();
        assert_eq!(site, 0);

        let (busy, cb2) = capture();
        spawn(Site::Spotify, cb2);
        assert_eq!(*busy.lock().unwrap(), vec![Outcome::Failed("sign-in window is already open".into())]);
        assert!(LAST.lock().unwrap().is_none());

        // Stale id is ignored; matching id delivers Cookie once and ignores duplicate.
        unsafe { ytm_rs_ios_login_result(id + 100, 1, std::ptr::null()) };
        assert!(got.lock().unwrap().is_empty());

        let cookie = CString::new("SAPISID=abc; HSID=def").unwrap();
        unsafe { ytm_rs_ios_login_result(id, 0, cookie.as_ptr()) };
        unsafe { ytm_rs_ios_login_result(id, 0, cookie.as_ptr()) };
        assert_eq!(*got.lock().unwrap(), vec![Outcome::Cookie("SAPISID=abc; HSID=def".into())]);

        // Spotify = 1: delivers raw sp_dc token value.
        let (got, cb) = capture();
        spawn(Site::Spotify, cb);
        let (id, site) = LAST.lock().unwrap().take().unwrap();
        assert_eq!(site, 1);
        let sp_dc = CString::new("AQB_spotify_sp_dc_token").unwrap();
        unsafe { ytm_rs_ios_login_result(id, 0, sp_dc.as_ptr()) };
        assert_eq!(*got.lock().unwrap(), vec![Outcome::Cookie("AQB_spotify_sp_dc_token".into())]);

        // Status 1 (Cancelled) with NULL payload.
        let (got, cb) = capture();
        spawn(Site::Google, cb);
        let (id, _) = LAST.lock().unwrap().take().unwrap();
        unsafe { ytm_rs_ios_login_result(id, 1, std::ptr::null()) };
        assert_eq!(*got.lock().unwrap(), vec![Outcome::Cancelled]);

        // Status 2 (Failed) with error payload, and with NULL payload fallback.
        let (got, cb) = capture();
        spawn(Site::Google, cb);
        let (id, _) = LAST.lock().unwrap().take().unwrap();
        let err = CString::new("network error").unwrap();
        unsafe { ytm_rs_ios_login_result(id, 2, err.as_ptr()) };
        assert_eq!(*got.lock().unwrap(), vec![Outcome::Failed("network error".into())]);

        let (got, cb) = capture();
        spawn(Site::Google, cb);
        let (id, _) = LAST.lock().unwrap().take().unwrap();
        unsafe { ytm_rs_ios_login_result(id, 2, std::ptr::null()) };
        assert_eq!(*got.lock().unwrap(), vec![Outcome::Failed("sign-in failed".into())]);

        // Defensive: empty cookie payload or unknown status code still resolves as Failed.
        let (got, cb) = capture();
        spawn(Site::Google, cb);
        let (id, _) = LAST.lock().unwrap().take().unwrap();
        unsafe { ytm_rs_ios_login_result(id, 0, std::ptr::null()) };
        assert_eq!(*got.lock().unwrap(), vec![Outcome::Failed("sign-in returned an empty cookie".into())]);

        let (got, cb) = capture();
        spawn(Site::Google, cb);
        let (id, _) = LAST.lock().unwrap().take().unwrap();
        unsafe { ytm_rs_ios_login_result(id, 99, std::ptr::null()) };
        assert_eq!(*got.lock().unwrap(), vec![Outcome::Failed("unknown iOS sign-in status (99)".into())]);

        ytm_rs_register_ios_login(None);
    }
}
