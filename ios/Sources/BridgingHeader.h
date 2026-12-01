// Declares the C ABI surface `src/lib.rs` exports (built as a staticlib for iOS —
// see ../Scripts/build-rust.sh). Kept in step with `#[unsafe(no_mangle)] pub extern
// "C" fn ...` definitions there; cbindgen can regenerate this automatically once the
// FFI surface grows past the two below.
#ifndef YTM_RS_BRIDGING_HEADER_H
#define YTM_RS_BRIDGING_HEADER_H

#include <stdint.h>

// The app's actual entry point; called once from Sources/main.swift and never returns
// (winit's `UIApplicationMain` call takes over the process — see that file).
void ytm_rs_main(void);

// A liveness check, unused now that main.swift calls ytm_rs_main() directly, but kept
// as a minimal symbol to probe the link from a debugger or a future diagnostic.
int32_t ytm_rs_ping(void);

#endif
