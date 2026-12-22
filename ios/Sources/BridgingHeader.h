// Declares the C ABI surface `src/lib.rs` exports (built as a staticlib for iOS —
// see ../Scripts/build-rust.sh). Kept in step with `#[unsafe(no_mangle)] pub extern
// "C" fn ...` definitions there; cbindgen can regenerate this automatically once the
// FFI surface grows past the two below.
#ifndef YTM_RS_BRIDGING_HEADER_H
#define YTM_RS_BRIDGING_HEADER_H

#include <stddef.h>
#include <stdint.h>

// The app's actual entry point; called once from Sources/main.swift and never returns
// (winit's `UIApplicationMain` call takes over the process — see that file).
void ytm_rs_main(void);

// A liveness check, unused now that main.swift calls ytm_rs_main() directly, but kept
// as a minimal symbol to probe the link from a debugger or a future diagnostic.
int32_t ytm_rs_ping(void);

// The file picker (src/file_picker.rs). Swift registers `open_fn` once, before calling
// ytm_rs_main(); Rust then calls it with a request id, whether several files may be
// chosen (non-zero) and the allowed extensions as a comma-separated list ("json").
// Swift must answer every request id exactly once with ytm_rs_ios_file_picker_result:
// the chosen paths (staged copies, which Rust deletes), or none (count 0, paths may be
// NULL) when cancelled. `error_message` is NULL unless something went wrong; then it is
// a non-empty description and the paths are ignored. The strings only need to
// stay valid during that call.
typedef void (*ytm_rs_file_picker_open_fn)(uint64_t request_id, uint8_t allow_multiple, const char *extensions_csv);

void ytm_rs_register_ios_file_picker(ytm_rs_file_picker_open_fn open_fn);

void ytm_rs_ios_file_picker_result(uint64_t request_id, const char *const *paths, size_t count, const char *error_message);

// File exporter (src/file_picker.rs). Swift registers `export_fn` once before
// ytm_rs_main(); Rust writes a temporary file and passes its path. Swift presents
// UIDocumentPickerViewController(forExporting:asCopy:) and answers every request_id
// exactly once with ytm_rs_ios_file_exporter_result (saved: non-zero on export,
// 0 on cancel or error).
typedef void (*ytm_rs_file_exporter_open_fn)(uint64_t request_id, const char *file_path);

void ytm_rs_register_ios_file_exporter(ytm_rs_file_exporter_open_fn export_fn);

void ytm_rs_ios_file_exporter_result(uint64_t request_id, uint8_t saved, const char *error_message);

// Background audio session and lock-screen / Control Center media controls
// (src/media.rs, Sources/MediaSession.swift). Swift registers the callbacks once before
// calling ytm_rs_main(), and forwards remote-command / audio-session events back through
// ytm_rs_ios_media_event. Strings passed to set_metadata_fn are only valid during that call.
typedef void (*ytm_rs_ios_media_set_metadata_fn)(
    const char *title,       // NULL allowed
    const char *artist,      // NULL allowed
    const char *album,       // NULL allowed
    const char *cover_path,  // local file path or file:// URL, NULL allowed
    double duration_secs     // < 0.0 when unknown (e.g. -1.0)
);
typedef void (*ytm_rs_ios_media_set_playback_fn)(
    uint8_t playing,         // 0 = paused, 1 = playing
    double elapsed_secs      // current position (seconds)
);
typedef void (*ytm_rs_ios_media_ensure_active_fn)(void);

void ytm_rs_register_ios_media(
    ytm_rs_ios_media_set_metadata_fn set_metadata_fn,
    ytm_rs_ios_media_set_playback_fn set_playback_fn,
    ytm_rs_ios_media_ensure_active_fn ensure_active_fn
);

// kind:
//   0=Play, 1=Pause, 2=Toggle, 3=Next, 4=Previous, 5=Stop,
//   6=SetPosition(arg_secs), 7=SeekForward(arg_secs), 8=SeekBackward(arg_secs),
//   9=SessionInterrupted
void ytm_rs_ios_media_event(uint32_t kind, double arg_secs);

// The sign-in WebView modal (src/login.rs, Sources/LoginWebView.swift). Swift registers
// `open_fn` once before calling ytm_rs_main(), and answers every request_id exactly once
// with ytm_rs_ios_login_result. `payload` only needs to stay valid during that call.
// site: 0 = Google (YouTube Music), 1 = Spotify
typedef void (*ytm_rs_ios_login_open_fn)(uint64_t request_id, uint8_t site);

void ytm_rs_register_ios_login(ytm_rs_ios_login_open_fn open_fn);

// status: 0 = Cookie (payload = cookie string), 1 = Cancelled (payload = NULL), 2 = Failed (payload = error message)
void ytm_rs_ios_login_result(uint64_t request_id, uint8_t status, const char *payload);

// The Better Lyrics verification (Turnstile) WebView (src/turnstile.rs,
// Sources/TurnstileWebView.swift). Swift registers `open_fn` once before calling
// ytm_rs_main(), and answers every request_id exactly once with
// ytm_rs_ios_turnstile_result. `payload` only needs to stay valid during that call.
typedef void (*ytm_rs_ios_turnstile_open_fn)(uint64_t request_id);

void ytm_rs_register_ios_turnstile(ytm_rs_ios_turnstile_open_fn open_fn);

// status: 0 = Token (payload = Turnstile token), 1 = Cancelled (payload = NULL), 2 = Failed (payload = error message)
void ytm_rs_ios_turnstile_result(uint64_t request_id, uint8_t status, const char *payload);

// Log sharing (src/downloads.rs, Sources/DiagnosticsReporter.swift). Swift registers
// `open_fn` once before calling ytm_rs_main() to present a share sheet for the log and
// MetricKit diagnostic files in Documents.
typedef void (*ytm_rs_ios_open_logs_fn)(void);

void ytm_rs_register_ios_open_logs(ytm_rs_ios_open_logs_fn open_fn);

#endif
