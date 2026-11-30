import UIKit

/// The app's thin native host (路線1: see docs/ios/feasibility-packaging.md §2.2).
/// `egui`/`wgpu` draw the actual UI; this and `SceneDelegate` only own what has to be
/// native on iOS — launch, the window, and later the sign-in `WKWebView`, background
/// audio session and lock-screen media controls.
@main
class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        true
    }

    func application(_ application: UIApplication, configurationForConnecting connectingSceneSession: UISceneSession, options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: "Default Configuration", sessionRole: connectingSceneSession.role)
        configuration.delegateClass = SceneDelegate.self
        return configuration
    }
}
