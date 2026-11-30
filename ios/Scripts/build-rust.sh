#!/usr/bin/env bash
# Run as an Xcode "Run Script" build phase (see ../project.yml's preBuildScripts) on
# macOS with Xcode and a Rust toolchain installed. Builds the ytm-rs staticlib
# (src/lib.rs, crate-type = ["staticlib"]) for whichever target(s) Xcode is building
# this platform for, combines multi-arch slices with lipo, and writes the result to
# $BUILT_PRODUCTS_DIR/libytm_rs.a, where the app target's LIBRARY_SEARCH_PATHS /
# OTHER_LDFLAGS (also in project.yml) pick it up.
#
# Not runnable on Linux: aarch64-apple-ios needs Apple's `cc`/`xcrun` to build a few
# dependencies' native shims (see docs/ios/feasibility-deps.md §1.2). CI builds and
# runs this only on macos-latest (.github/workflows/ios-build.yml, ios-testflight.yml).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# CARGO_BUILD_PROFILE lets the calling workflow ask for a release build (TestFlight
# archives); plain simulator test builds default to debug, which is faster.
PROFILE="${CARGO_BUILD_PROFILE:-debug}"
CARGO_PROFILE_FLAGS=()
OUT_SUBDIR="debug"
if [ "$PROFILE" = "release" ]; then
    CARGO_PROFILE_FLAGS=(--release)
    OUT_SUBDIR="release"
fi

case "${PLATFORM_NAME:-}" in
iphoneos)
    RUST_TARGETS=(aarch64-apple-ios)
    ;;
iphonesimulator)
    RUST_TARGETS=()
    for arch in ${ARCHS:-arm64}; do
        case "$arch" in
        arm64) RUST_TARGETS+=(aarch64-apple-ios-sim) ;;
        x86_64) RUST_TARGETS+=(x86_64-apple-ios) ;;
        *)
            echo "build-rust.sh: unsupported simulator arch '$arch'" >&2
            exit 1
            ;;
        esac
    done
    ;;
*)
    echo "build-rust.sh: unsupported or unset PLATFORM_NAME '${PLATFORM_NAME:-}' (expected iphoneos or iphonesimulator)" >&2
    exit 1
    ;;
esac

LIBS=()
for target in "${RUST_TARGETS[@]}"; do
    rustup target add "$target"
    (cd "$REPO_ROOT" && cargo build --manifest-path Cargo.toml --lib --target "$target" "${CARGO_PROFILE_FLAGS[@]}")
    LIBS+=("$REPO_ROOT/target/$target/$OUT_SUBDIR/libytm_rs.a")
done

DEST_DIR="${BUILT_PRODUCTS_DIR:-$REPO_ROOT/ios/build}"
mkdir -p "$DEST_DIR"
OUT="$DEST_DIR/libytm_rs.a"
if [ "${#LIBS[@]}" -eq 1 ]; then
    cp "${LIBS[0]}" "$OUT"
else
    # Simulator ARCHS with more than one entry (e.g. an Intel Mac building a
    # universal simulator binary): combine into one fat library per Apple's docs.
    lipo -create "${LIBS[@]}" -output "$OUT"
fi
echo "build-rust.sh: wrote $OUT ($(lipo -info "$OUT" 2>/dev/null || true))"
