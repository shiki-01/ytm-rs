// Declares the C ABI surface `src/lib.rs` exports (built as a staticlib for iOS —
// see ../Scripts/build-rust.sh). Kept in step with `#[unsafe(no_mangle)] pub extern
// "C" fn ...` definitions there; cbindgen can regenerate this automatically once the
// FFI surface grows past the one liveness check below.
#ifndef YTM_RS_BRIDGING_HEADER_H
#define YTM_RS_BRIDGING_HEADER_H

#include <stdint.h>

int32_t ytm_rs_ping(void);

#endif
