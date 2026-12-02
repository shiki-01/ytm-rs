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

#endif
