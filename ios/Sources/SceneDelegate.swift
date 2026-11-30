import UIKit

/// Puts up the one window iOS wants at launch. The label's text is the whole
/// integration test for this scaffold: if `ytm_rs_ping()` (in `src/lib.rs`, linked in
/// by ../Scripts/build-rust.sh) didn't link correctly, the app would already have
/// failed to launch, not just shown the wrong number.
///
/// Replacing this view with the real `egui`/`wgpu` surface, and adding the
/// `WKWebView` sign-in, `AVAudioSession` and `MPNowPlayingInfoCenter` integration, is
/// follow-up work once this scaffold builds on a Mac (see docs/ios/ci-setup.md).
class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options connectionOptions: UIScene.ConnectionOptions) {
        guard let windowScene = scene as? UIWindowScene else { return }

        let label = UILabel()
        label.textAlignment = .center
        label.numberOfLines = 0
        label.text = "ytm-rs iOS scaffold\nRust link check: ytm_rs_ping() = \(ytm_rs_ping())"

        let viewController = UIViewController()
        viewController.view.backgroundColor = .systemBackground
        viewController.view.addSubview(label)
        label.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: viewController.view.safeAreaLayoutGuide.centerXAnchor),
            label.centerYAnchor.constraint(equalTo: viewController.view.safeAreaLayoutGuide.centerYAnchor),
            label.leadingAnchor.constraint(greaterThanOrEqualTo: viewController.view.safeAreaLayoutGuide.leadingAnchor, constant: 16),
            label.trailingAnchor.constraint(lessThanOrEqualTo: viewController.view.safeAreaLayoutGuide.trailingAnchor, constant: -16),
        ])

        let window = UIWindow(windowScene: windowScene)
        window.rootViewController = viewController
        self.window = window
        window.makeKeyAndVisible()
    }
}
