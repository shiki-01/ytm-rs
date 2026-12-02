//! Asynchronous "pick files" requests, for the places that can't call a blocking dialog
//! on the UI thread.
//!
//! - Desktop: [`pick`] runs `rfd::FileDialog` on its own thread (rfd's dialogs must not
//!   run on the UI thread: the COM model clash on Windows makes them silently do
//!   nothing, and the UI freezes behind them everywhere).
//! - iOS: [`pick`] asks the Swift side (`ios/Sources/DocumentPicker.swift`, a
//!   `UIDocumentPickerViewController`) through a tiny C ABI: Swift registers an "open"
//!   function pointer once before `ytm_rs_main()` (so this crate never has an
//!   unresolved Swift symbol at link time), and reports the outcome back through
//!   `ytm_rs_ios_file_picker_result`.
//!
//! The request bookkeeping ([`Tracker`]) is plain Rust, compiled on every target so it
//! can be unit tested: one request at a time, matched by id, answered exactly once.

use std::path::PathBuf;

/// How a picker request ended.
#[derive(Debug, PartialEq, Eq)]
pub enum PickOutcome {
    /// The files the user chose (never empty).
    Picked(Vec<PathBuf>),
    /// The user dismissed the picker without choosing.
    Cancelled,
    /// The picker could not be shown, or the chosen files could not be handed over.
    /// (Only the iOS bridge constructs it outside tests.)
    #[cfg_attr(not(any(target_os = "ios", all(test, unix))), allow(dead_code))]
    Failed(String),
}

/// What to do with the outcome of a picker request.
pub type Callback = Box<dyn FnOnce(PickOutcome) + Send>;

/// One outstanding request at a time, matched by id. (Only the iOS bridge uses it
/// outside tests.)
#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
#[derive(Default)]
pub struct Tracker {
    next_id: u64,
    active: Option<(u64, Callback)>,
}

#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
impl Tracker {
    /// Starts a request, returning its id; `Err` gives the callback back if one is
    /// already outstanding.
    pub fn begin(&mut self, cb: Callback) -> Result<u64, Callback> {
        if self.active.is_some() {
            return Err(cb);
        }
        self.next_id += 1;
        self.active = Some((self.next_id, cb));
        Ok(self.next_id)
    }

    /// Takes the callback of request `id`; `None` for a stale, unknown or already
    /// answered id (so a duplicate notification is ignored).
    pub fn finish(&mut self, id: u64) -> Option<Callback> {
        match self.active {
            Some((active, _)) if active == id => self.active.take().map(|(_, cb)| cb),
            _ => None,
        }
    }
}

/// Lets the user choose files (`extensions` without dots, e.g. `["json"]`, shown as
/// `filter_name`); `done` gets the [`PickOutcome`] (picked, cancelled, or failed). It's always called exactly once: on desktop from the dialog's
/// own thread; on iOS from the UI thread when Swift reports back (or at once, from the
/// calling thread, if no picker could be started). On iOS the paths are temporary
/// copies the caller should delete when it's done with them.
pub fn pick(title: String, filter_name: &'static str, extensions: &'static [&'static str], multiple: bool, done: Callback) {
    #[cfg(not(target_os = "ios"))]
    std::thread::spawn(move || {
        let dialog = rfd::FileDialog::new().set_title(title).add_filter(filter_name, extensions);
        let paths: Vec<PathBuf> = if multiple { dialog.pick_files().unwrap_or_default() } else { dialog.pick_file().into_iter().collect() };
        done(if paths.is_empty() { PickOutcome::Cancelled } else { PickOutcome::Picked(paths) });
    });
    #[cfg(target_os = "ios")]
    {
        let _ = (title, filter_name);
        ios::pick(extensions, multiple, done);
    }
}

#[cfg(any(target_os = "ios", all(test, unix)))]
mod ios {
    use super::{Callback, PickOutcome, Tracker};
    use std::ffi::{CStr, CString, c_char};
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// The Swift entry that presents the picker (`request_id`, `allow_multiple`,
    /// comma-separated extensions); it must later call `ytm_rs_ios_file_picker_result`
    /// with the same id exactly once.
    type OpenFn = extern "C" fn(u64, u8, *const c_char);

    static OPEN: Mutex<Option<OpenFn>> = Mutex::new(None);
    static TRACKER: Mutex<Tracker> = Mutex::new(Tracker { next_id: 0, active: None });

    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    pub fn pick(extensions: &[&str], multiple: bool, done: Callback) {
        // The lock is released before `done` can run.
        let begun = TRACKER.lock().unwrap().begin(done);
        let id = match begun {
            Ok(id) => id,
            Err(done) => return done(PickOutcome::Failed("file picker is already open".into())),
        };
        let open = *OPEN.lock().unwrap();
        let Some(open) = open else {
            log::error!("file picker: no opener registered by the Swift side");
            return complete(id, PickOutcome::Failed("iOS file picker is not registered".into()));
        };
        let csv = CString::new(extensions.join(",")).unwrap_or_default();
        open(id, multiple as u8, csv.as_ptr());
    }

    fn complete(id: u64, outcome: PickOutcome) {
        // Taken under the lock, run outside it.
        let cb = TRACKER.lock().unwrap().finish(id);
        match cb {
            Some(cb) => cb(outcome),
            None => log::debug!("file picker: ignoring a result for request {id}"),
        }
    }

    #[cfg_attr(target_os = "ios", unsafe(no_mangle))]
    pub extern "C" fn ytm_rs_register_ios_file_picker(open_fn: Option<OpenFn>) {
        *OPEN.lock().unwrap() = open_fn;
    }

    /// # Safety
    /// `paths` must point to `count` valid NUL-terminated strings (or be null with
    /// `count == 0`); `error_message` is null or a valid NUL-terminated string. They're
    /// only read during this call.
    #[cfg_attr(target_os = "ios", unsafe(no_mangle))]
    pub unsafe extern "C" fn ytm_rs_ios_file_picker_result(request_id: u64, paths: *const *const c_char, count: usize, error_message: *const c_char) {
        use std::os::unix::ffi::OsStrExt;
        let mut out = Vec::new();
        if !paths.is_null() {
            for i in 0..count {
                let p = unsafe { *paths.add(i) };
                if !p.is_null() {
                    out.push(PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(p) }.to_bytes())));
                }
            }
        }
        let error = if error_message.is_null() { String::new() } else { unsafe { CStr::from_ptr(error_message) }.to_string_lossy().into_owned() };
        let outcome = if !error.is_empty() {
            PickOutcome::Failed(error)
        } else if out.is_empty() {
            PickOutcome::Cancelled
        } else {
            PickOutcome::Picked(out)
        };
        complete(request_id, outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn recorder() -> (Arc<Mutex<Vec<PickOutcome>>>, impl Fn() -> Callback) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        (log, move || {
            let l = l.clone();
            Box::new(move |p| l.lock().unwrap().push(p))
        })
    }

    #[test]
    fn answers_once_and_ignores_duplicates() {
        let (log, make) = recorder();
        let mut t = Tracker::default();
        let id = t.begin(make()).ok().unwrap();
        t.finish(id).unwrap()(PickOutcome::Picked(vec!["a.json".into()]));
        assert!(t.finish(id).is_none());
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn refuses_a_second_request_while_busy() {
        let (_log, make) = recorder();
        let mut t = Tracker::default();
        let id = t.begin(make()).ok().unwrap();
        assert!(t.begin(make()).is_err());
        t.finish(id).unwrap()(PickOutcome::Failed("boom".into()));
        assert_eq!(*_log.lock().unwrap(), vec![PickOutcome::Failed("boom".into())]);
        assert!(t.begin(make()).is_ok());
    }

    #[test]
    fn stale_ids_do_not_release_the_current_request() {
        let (_log, make) = recorder();
        let mut t = Tracker::default();
        let old = t.begin(make()).ok().unwrap();
        t.finish(old).unwrap()(PickOutcome::Cancelled);
        let new = t.begin(make()).ok().unwrap();
        assert!(t.finish(old).is_none());
        assert!(t.finish(new + 1).is_none());
        assert!(t.finish(new).is_some());
    }
}

#[cfg(all(test, unix))]
mod ios_tests {
    use super::PickOutcome;
    use super::ios::*;
    use std::ffi::{CStr, CString, c_char};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    static LAST: Mutex<Option<(u64, String, u8)>> = Mutex::new(None);

    extern "C" fn fake_open(id: u64, multiple: u8, csv: *const c_char) {
        let csv = unsafe { CStr::from_ptr(csv) }.to_string_lossy().into_owned();
        *LAST.lock().unwrap() = Some((id, csv, multiple));
    }

    fn capture() -> (Arc<Mutex<Vec<PickOutcome>>>, super::Callback) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        (got, Box::new(move |p| g.lock().unwrap().push(p)))
    }

    /// One test: the bridge's statics are process-wide, so the steps must not interleave.
    #[test]
    fn bridge_round_trips() {
        // Nothing registered: failed at once, and the next request still works.
        ytm_rs_register_ios_file_picker(None);
        let (got, cb) = capture();
        pick(&["json"], false, cb);
        assert_eq!(*got.lock().unwrap(), vec![PickOutcome::Failed("iOS file picker is not registered".into())]);

        // Registered: the request reaches Swift's function; a busy second one is refused.
        ytm_rs_register_ios_file_picker(Some(fake_open));
        let (got, cb) = capture();
        pick(&["json", "txt"], true, cb);
        let (id, csv, multiple) = LAST.lock().unwrap().take().unwrap();
        assert_eq!((csv.as_str(), multiple), ("json,txt", 1));
        let (busy, cb2) = capture();
        pick(&["json"], false, cb2);
        assert_eq!(*busy.lock().unwrap(), vec![PickOutcome::Failed("file picker is already open".into())]);
        assert!(LAST.lock().unwrap().is_none());

        // A stale id changes nothing; the right one delivers the paths once.
        unsafe { ytm_rs_ios_file_picker_result(id + 100, std::ptr::null(), 0, std::ptr::null()) };
        assert!(got.lock().unwrap().is_empty());
        let a = CString::new("/tmp/a.json").unwrap();
        let b = CString::new("/tmp/b.json").unwrap();
        let paths = [a.as_ptr(), b.as_ptr()];
        unsafe { ytm_rs_ios_file_picker_result(id, paths.as_ptr(), paths.len(), std::ptr::null()) };
        unsafe { ytm_rs_ios_file_picker_result(id, paths.as_ptr(), paths.len(), std::ptr::null()) };
        assert_eq!(*got.lock().unwrap(), vec![PickOutcome::Picked(vec![PathBuf::from("/tmp/a.json"), PathBuf::from("/tmp/b.json")])]);

        // NULL paths with count 0 is a cancel.
        let (got, cb) = capture();
        pick(&["json"], false, cb);
        let (id, ..) = LAST.lock().unwrap().take().unwrap();
        unsafe { ytm_rs_ios_file_picker_result(id, std::ptr::null(), 0, std::ptr::null()) };
        assert_eq!(*got.lock().unwrap(), vec![PickOutcome::Cancelled]);

        // An empty error string is no error; a real one wins over any paths.
        let (got, cb) = capture();
        pick(&["json"], false, cb);
        let (id, ..) = LAST.lock().unwrap().take().unwrap();
        let empty = CString::new("").unwrap();
        unsafe { ytm_rs_ios_file_picker_result(id, std::ptr::null(), 0, empty.as_ptr()) };
        assert_eq!(*got.lock().unwrap(), vec![PickOutcome::Cancelled]);

        let (got, cb) = capture();
        pick(&["json"], false, cb);
        let (id, ..) = LAST.lock().unwrap().take().unwrap();
        let msg = CString::new("copy failed").unwrap();
        let a = CString::new("/tmp/a.json").unwrap();
        let paths = [a.as_ptr()];
        unsafe { ytm_rs_ios_file_picker_result(id, paths.as_ptr(), paths.len(), msg.as_ptr()) };
        assert_eq!(*got.lock().unwrap(), vec![PickOutcome::Failed("copy failed".into())]);
        ytm_rs_register_ios_file_picker(None);
    }
}
