// The app's only Swift file, and deliberately not `@main`: Swift's `@main`/implicit
// `main.swift`-as-entry-point machinery would generate its own C `main`, and this
// process can only have one. `winit`'s iOS backend (vendor/winit/src/platform/ios.rs,
// src/platform_impl/ios/event_loop.rs) calls `UIApplicationMain` itself from inside
// `ytm_rs_main()` below — note none, delegate none, so UIKit uses a plain
// `UIApplication` as its own delegate and winit drives everything else through
// `NSNotificationCenter` observers and its own `UIWindow`/`UIViewController`. That call
// never returns; this file exists only to give the linked `libytm_rs.a` (src/lib.rs)
// that one process entry point, since this target has no AppDelegate/SceneDelegate of
// its own (路線1: see docs/ios/feasibility-packaging.md §2.2).
// Registers the native iOS bridges with Rust first (src/file_picker.rs, src/media.rs, src/login.rs, src/turnstile.rs).
IosDocumentPicker.register()
IosMediaSession.register()
IosLoginWebView.register()
IosTurnstileWebView.register()
IosDiagnosticsReporter.register()
ytm_rs_main()
