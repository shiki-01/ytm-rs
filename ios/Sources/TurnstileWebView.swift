import ObjectiveC
import UIKit
import WebKit

/// Runs the Better Lyrics verification (Cloudflare Turnstile) challenge in a
/// `WKWebView` (`src/turnstile.rs`). iOS has no child process for the desktop
/// flow, so the same challenge page runs in-process instead: the web view starts
/// hidden and off-screen-interactive, and is only presented as a sheet if the
/// widget asks for an interaction (or takes too long to pass invisibly) — the
/// same shape as the desktop window, which starts invisible and is shown on
/// demand. Every request id is answered with `ytm_rs_ios_turnstile_result`
/// exactly once across all exit paths (token received, challenge error, cancel
/// button, swipe-down, give-up timeout, nothing to present on, or already open).
final class IosTurnstileWebView: NSObject, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate, UIAdaptivePresentationControllerDelegate {
    /// Matches `ytm_rs_ios_turnstile_result` status codes in `BridgingHeader.h` / `src/turnstile.rs`.
    fileprivate static let statusToken: UInt8 = 0
    fileprivate static let statusCancelled: UInt8 = 1
    fileprivate static let statusFailed: UInt8 = 2

    /// Matches `CHALLENGE` in `src/turnstile.rs`.
    private static let challengeURLString = "https://lyrics.api.dacubeking.com/challenge"
    /// Matches `SHOW_AFTER` / `GIVE_UP_AFTER` in `src/turnstile.rs`.
    private static let showAfter: TimeInterval = 15
    private static let giveUpAfter: TimeInterval = 120

    /// The desktop bridge script (`BRIDGE` in `src/turnstile.rs`), preceded by a
    /// shim that gives the page the `window.ipc` the desktop webview provides:
    /// here it forwards to the script message handler below. The challenge page
    /// posts to `window.parent`; at top level that is the page itself, so the
    /// listener forwards those messages to the native side. The page doesn't say
    /// when the widget wants an interaction, so the bridge also gives the widget
    /// a before-interactive callback; it reads it when it renders on
    /// DOMContentLoaded, and this listener runs first.
    private static let bridgeScript = """
    window.ipc = { postMessage: function (msg) { window.webkit.messageHandlers.ytmTurnstile.postMessage(msg); } };
    window.addEventListener('message', function (e) {
      if (e.data && typeof e.data.type === 'string' && e.data.type.indexOf('turnstile-') === 0) {
        window.ipc.postMessage(JSON.stringify(e.data));
      }
    });
    window.ytmTurnstileInteractive = function () {
      window.ipc.postMessage(JSON.stringify({ type: 'turnstile-interactive' }));
    };
    document.addEventListener('DOMContentLoaded', function () {
      document.querySelectorAll('.cf-turnstile').forEach(function (el) {
        if (!el.getAttribute('data-before-interactive-callback')) {
          el.setAttribute('data-before-interactive-callback', 'ytmTurnstileInteractive');
        }
      });
    });
    """

    /// Active verification controller; retained here because UIKit/WebKit delegates are weak.
    private static var current: IosTurnstileWebView?

    private let requestId: UInt64
    private var answered = false
    private var presented = false
    private var hasCommittedPage = false
    private var loadedOnce = false

    private weak var navController: UINavigationController?
    private weak var webView: WKWebView?
    private weak var spinner: UIActivityIndicatorView?
    private var loadingObservation: NSKeyValueObservation?
    private var showTimer: Timer?
    private var giveUpTimer: Timer?

    private init(requestId: UInt64) {
        self.requestId = requestId
    }

    /// Registers the C callback with Rust. Must be called before `ytm_rs_main()`.
    static func register() {
        ytm_rs_register_ios_turnstile { requestId in
            DispatchQueue.main.async {
                IosTurnstileWebView.begin(requestId: requestId)
            }
        }
    }

    private static func begin(requestId: UInt64) {
        guard current == nil else {
            report(requestId: requestId, status: statusFailed, payload: "verification window is already open")
            return
        }
        guard let host = topViewController() else {
            report(requestId: requestId, status: statusFailed, payload: "no active view controller to run verification")
            return
        }
        guard let challengeURL = URL(string: challengeURLString) else {
            report(requestId: requestId, status: statusFailed, payload: "invalid verification URL")
            return
        }

        let owner = IosTurnstileWebView(requestId: requestId)

        let config = WKWebViewConfiguration()
        // Persistent (the default store), like the desktop profile directory: the
        // challenge's cookies survive between runs.
        config.websiteDataStore = WKWebsiteDataStore.default()
        let script = WKUserScript(source: bridgeScript, injectionTime: .atDocumentStart, forMainFrameOnly: false)
        config.userContentController.addUserScript(script)
        config.userContentController.add(owner, name: "ytmTurnstile")

        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = owner
        webView.uiDelegate = owner
        owner.webView = webView

        owner.loadingObservation = webView.observe(\.isLoading, options: [.new]) { [weak owner, weak webView] _, _ in
            DispatchQueue.main.async {
                guard let owner = owner, let webView = webView else { return }
                owner.updateSpinner(isLoading: webView.isLoading)
            }
        }

        current = owner

        // Hidden until the widget wants an interaction: a real (but invisible and
        // non-interactive) 360x160 view, the size of the desktop window, attached
        // to the host so WebKit actually renders the page.
        let size = CGSize(width: 360, height: 160)
        webView.frame = CGRect(
            x: (host.view.bounds.width - size.width) / 2,
            y: (host.view.bounds.height - size.height) / 2,
            width: size.width,
            height: size.height
        )
        webView.alpha = 0
        webView.isUserInteractionEnabled = false
        host.view.addSubview(webView)

        owner.giveUpTimer = Timer.scheduledTimer(withTimeInterval: giveUpAfter, repeats: false) { [weak owner] _ in
            guard let owner = owner, !owner.answered else { return }
            owner.finishAndDismiss(status: statusFailed, payload: "timed out waiting for verification")
        }

        webView.load(URLRequest(url: challengeURL))
    }

    /// Moves the web view into a presented sheet so the user can complete the
    /// widget. No-op once presented or answered.
    private func presentSheet() {
        guard !answered, !presented else { return }
        guard let host = IosTurnstileWebView.topViewController() else { return }
        guard let webView = self.webView else { return }
        presented = true
        showTimer?.invalidate()
        showTimer = nil

        webView.removeFromSuperview()
        webView.translatesAutoresizingMaskIntoConstraints = false
        webView.alpha = 1
        webView.isUserInteractionEnabled = true

        let spinner = UIActivityIndicatorView(style: .medium)
        spinner.hidesWhenStopped = true
        if webView.isLoading {
            spinner.startAnimating()
        }
        self.spinner = spinner

        let webVC = UIViewController()
        webVC.title = "Better Lyrics"
        webVC.view.backgroundColor = .systemBackground
        webVC.view.addSubview(webView)
        NSLayoutConstraint.activate([
            webView.topAnchor.constraint(equalTo: webVC.view.topAnchor),
            webView.leadingAnchor.constraint(equalTo: webVC.view.leadingAnchor),
            webView.trailingAnchor.constraint(equalTo: webVC.view.trailingAnchor),
            webView.bottomAnchor.constraint(equalTo: webVC.view.bottomAnchor),
        ])
        webVC.navigationItem.leftBarButtonItem = UIBarButtonItem(
            barButtonSystemItem: .cancel,
            target: self,
            action: #selector(IosTurnstileWebView.cancelTapped)
        )
        webVC.navigationItem.rightBarButtonItem = UIBarButtonItem(customView: spinner)

        let nav = UINavigationController(rootViewController: webVC)
        nav.modalPresentationStyle = .pageSheet
        nav.presentationController?.delegate = self
        objc_setAssociatedObject(nav, &sentinelKey, DeinitSentinel(owner: self), .OBJC_ASSOCIATION_RETAIN_NONATOMIC)

        self.navController = nav
        host.present(nav, animated: true)
        // Do not check `nav.presentingViewController` synchronously here: UIKit may
        // attach it asynchronously; if presentation fails, `nav` deallocates and
        // `DeinitSentinel` safely resolves the request.
    }

    /// Finds the frontmost view controller across scene windows and legacy windows
    /// (winit creates its `UIWindow` without a scene manifest).
    private static func topViewController() -> UIViewController? {
        var windows: [UIWindow] = []
        for scene in UIApplication.shared.connectedScenes {
            if let windowScene = scene as? UIWindowScene {
                windows.append(contentsOf: windowScene.windows)
            }
        }
        windows.append(contentsOf: UIApplication.shared.windows)
        let candidates = windows.filter { !$0.isHidden && $0.rootViewController != nil }
        let window = candidates.first { $0.isKeyWindow } ?? candidates.first
        var top = window?.rootViewController
        while let presented = top?.presentedViewController {
            if presented.isBeingDismissed {
                return nil
            }
            top = presented
        }
        guard let host = top, !host.isBeingDismissed, !host.isBeingPresented, host.viewIfLoaded?.window != nil else {
            return nil
        }
        return host
    }

    private static func report(requestId: UInt64, status: UInt8, payload: String?) {
        if let payload = payload {
            payload.withCString { cStr in
                ytm_rs_ios_turnstile_result(requestId, status, cStr)
            }
        } else {
            ytm_rs_ios_turnstile_result(requestId, status, nil)
        }
    }

    /// Delivers the outcome to Rust once and tears down observers/delegates.
    fileprivate func finish(status: UInt8, payload: String?) {
        guard !answered else { return }
        answered = true
        showTimer?.invalidate()
        showTimer = nil
        giveUpTimer?.invalidate()
        giveUpTimer = nil
        loadingObservation?.invalidate()
        loadingObservation = nil
        if let webView = self.webView {
            webView.navigationDelegate = nil
            webView.uiDelegate = nil
            webView.stopLoading()
            // The script message handler is retained by the user content
            // controller; removing it breaks the cycle so the web view can go.
            webView.configuration.userContentController.removeScriptMessageHandler(forName: "ytmTurnstile")
            webView.removeFromSuperview()
        }
        IosTurnstileWebView.current = nil
        IosTurnstileWebView.report(requestId: requestId, status: status, payload: payload)
    }

    private func finishAndDismiss(status: UInt8, payload: String?) {
        let nav = self.navController
        finish(status: status, payload: payload)
        nav?.dismiss(animated: true)
    }

    @objc private func cancelTapped() {
        finishAndDismiss(status: IosTurnstileWebView.statusCancelled, payload: nil)
    }

    private func updateSpinner(isLoading: Bool) {
        if isLoading {
            spinner?.startAnimating()
        } else {
            spinner?.stopAnimating()
        }
    }

    // MARK: - WKScriptMessageHandler

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard !answered, message.name == "ytmTurnstile", let body = message.body as? String else { return }
        guard let data = body.data(using: .utf8),
              let dict = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let type = dict["type"] as? String
        else {
            return
        }
        switch type {
        case "turnstile-token":
            if let token = dict["token"] as? String, !token.isEmpty {
                finishAndDismiss(status: IosTurnstileWebView.statusToken, payload: token)
            } else {
                finishAndDismiss(status: IosTurnstileWebView.statusFailed, payload: "empty token")
            }
        case "turnstile-error":
            finishAndDismiss(status: IosTurnstileWebView.statusFailed, payload: "challenge error \(dict["error"] ?? "unknown")")
        case "turnstile-timeout":
            finishAndDismiss(status: IosTurnstileWebView.statusFailed, payload: "challenge timed out")
        case "turnstile-interactive":
            presentSheet()
        case "turnstile-expired":
            // Expired before use: ask the widget for a fresh one.
            webView?.evaluateJavaScript("turnstile.reset()", completionHandler: nil)
        default:
            break
        }
    }

    // MARK: - WKNavigationDelegate

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        hasCommittedPage = true
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        hasCommittedPage = true
        updateSpinner(isLoading: webView.isLoading)
        // The desktop fallback: if the invisible pass never reports, show the
        // window once the loaded page has had long enough.
        if !loadedOnce {
            loadedOnce = true
            showTimer = Timer.scheduledTimer(withTimeInterval: IosTurnstileWebView.showAfter, repeats: false) { [weak self] _ in
                self?.presentSheet()
            }
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        updateSpinner(isLoading: webView.isLoading)
        handleNavigationError(webView, error: error)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        updateSpinner(isLoading: webView.isLoading)
        handleNavigationError(webView, error: error)
    }

    private func handleNavigationError(_ webView: WKWebView, error: Error) {
        guard !answered else { return }
        let nsError = error as NSError
        // Redirects and cancelled navigations routinely report -999 or
        // FrameLoadInterruptedByPolicyChange (102) / PlugInWillHandleLoad (204).
        if nsError.domain == NSURLErrorDomain && nsError.code == NSURLErrorCancelled {
            return
        }
        if (nsError.domain == WKError.errorDomain || nsError.domain == "WebKitErrorDomain")
            && (nsError.code == 102 || nsError.code == 204)
        {
            return
        }

        NSLog("ytm-rs: turnstile webview navigation error (%@ %ld): %@", nsError.domain, nsError.code, nsError.localizedDescription)

        // Once a page is on screen, do not interrupt the user on transient or subframe errors.
        guard !hasCommittedPage, webView.url == nil else {
            return
        }
        if !presented {
            presentSheet()
        }
        guard let nav = self.navController, nav.presentedViewController == nil else {
            return
        }

        let alert = UIAlertController(
            title: "Better Lyrics",
            message: nsError.localizedDescription,
            preferredStyle: .alert
        )
        alert.addAction(
            UIAlertAction(title: "Retry", style: .default) { [weak self] _ in
                guard let self = self, !self.answered, let webView = self.webView else { return }
                self.updateSpinner(isLoading: true)
                webView.load(URLRequest(url: URL(string: IosTurnstileWebView.challengeURLString)!))
            }
        )
        alert.addAction(
            UIAlertAction(title: "Close", style: .cancel) { [weak self] _ in
                self?.finishAndDismiss(status: IosTurnstileWebView.statusFailed, payload: nsError.localizedDescription)
            }
        )
        nav.present(alert, animated: true)
    }

    // MARK: - WKUIDelegate

    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        if navigationAction.targetFrame == nil,
           let url = navigationAction.request.url,
           let scheme = url.scheme?.lowercased(),
           scheme == "http" || scheme == "https"
        {
            webView.load(navigationAction.request)
        }
        return nil
    }

    // MARK: - UIAdaptivePresentationControllerDelegate

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        finish(status: IosTurnstileWebView.statusCancelled, payload: nil)
    }
}

/// Fallback when the navigation controller is released without firing any delegate
/// callback: answers the request as cancelled so Rust's verification state never wedges.
private final class DeinitSentinel {
    let owner: IosTurnstileWebView

    init(owner: IosTurnstileWebView) {
        self.owner = owner
    }

    deinit {
        let owner = self.owner
        DispatchQueue.main.async {
            owner.finish(status: 1, payload: nil)
        }
    }
}

private var sentinelKey: UInt8 = 0
