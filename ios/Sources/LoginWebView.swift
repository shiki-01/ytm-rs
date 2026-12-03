import ObjectiveC
import UIKit
import WebKit

/// Presents a modal `WKWebView` for Google (YouTube Music) and Spotify sign-in
/// (`src/login.rs`). Every request id is answered with `ytm_rs_ios_login_result`
/// exactly once across all exit paths (cookie captured, cancel button, swipe-down,
/// unexpected dismissal, nothing to present on, or already open).
final class IosLoginWebView: NSObject, WKNavigationDelegate, WKUIDelegate, UIAdaptivePresentationControllerDelegate {
    /// Matches `ytm_rs_ios_login_result` status codes in `BridgingHeader.h` / `src/login.rs`.
    fileprivate static let statusCookie: UInt8 = 0
    fileprivate static let statusCancelled: UInt8 = 1
    fileprivate static let statusFailed: UInt8 = 2

    /// Safari-compatible suffix appended to `WKWebView`'s default iOS user agent so
    /// Google Sign-In and YouTube Music treat the embedded view as Mobile Safari.
    private static let safariUserAgentApplicationName = "Version/18.0 Mobile/15E148 Safari/604.1"

    /// Active sign-in controller; retained here because UIKit/WebKit delegates are weak.
    private static var current: IosLoginWebView?

    private enum Site {
        case google
        case spotify

        init?(rawValue: UInt8) {
            switch rawValue {
            case 0: self = .google
            case 1: self = .spotify
            default: return nil
            }
        }

        var title: String {
            switch self {
            case .google: return "YouTube Music"
            case .spotify: return "Spotify"
            }
        }

        var startURLString: String {
            switch self {
            case .google:
                return "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F"
            case .spotify:
                return "https://accounts.spotify.com/en/login?continue=https%3A%2F%2Fopen.spotify.com%2F"
            }
        }

        var homePrefix: String {
            switch self {
            case .google: return "https://music.youtube.com/"
            case .spotify: return "https://open.spotify.com/"
            }
        }

        var cookieHost: String {
            switch self {
            case .google: return "music.youtube.com"
            case .spotify: return "open.spotify.com"
            }
        }

        var sessionCookieName: String {
            switch self {
            case .google: return "SAPISID"
            case .spotify: return "sp_dc"
            }
        }
    }

    private let requestId: UInt64
    private let site: Site
    private let startURL: URL
    private var answered = false
    private var hasCommittedPage = false

    private weak var navController: UINavigationController?
    private weak var webView: WKWebView?
    private weak var spinner: UIActivityIndicatorView?
    private var urlObservation: NSKeyValueObservation?
    private var loadingObservation: NSKeyValueObservation?

    private init(requestId: UInt64, site: Site, startURL: URL) {
        self.requestId = requestId
        self.site = site
        self.startURL = startURL
    }

    /// Registers the C callback with Rust. Must be called before `ytm_rs_main()`.
    static func register() {
        ytm_rs_register_ios_login { requestId, rawSite in
            DispatchQueue.main.async {
                IosLoginWebView.present(requestId: requestId, rawSite: rawSite)
            }
        }
    }

    private static func present(requestId: UInt64, rawSite: UInt8) {
        guard let site = Site(rawValue: rawSite) else {
            report(requestId: requestId, status: statusFailed, payload: "unknown sign-in site (\(rawSite))")
            return
        }
        guard current == nil else {
            report(requestId: requestId, status: statusFailed, payload: "sign-in window is already open")
            return
        }
        guard let host = topViewController() else {
            report(requestId: requestId, status: statusFailed, payload: "no active view controller to present sign-in")
            return
        }
        guard let startURL = URL(string: site.startURLString) else {
            report(requestId: requestId, status: statusFailed, payload: "invalid sign-in start URL")
            return
        }

        let config = WKWebViewConfiguration()
        config.websiteDataStore = WKWebsiteDataStore.nonPersistent()
        config.applicationNameForUserAgent = safariUserAgentApplicationName

        let owner = IosLoginWebView(requestId: requestId, site: site, startURL: startURL)

        let webView = WKWebView(frame: .zero, configuration: config)
        webView.translatesAutoresizingMaskIntoConstraints = false
        webView.allowsBackForwardNavigationGestures = true
        webView.navigationDelegate = owner
        webView.uiDelegate = owner

        let spinner = UIActivityIndicatorView(style: .medium)
        spinner.hidesWhenStopped = true
        spinner.startAnimating()

        let webVC = UIViewController()
        webVC.title = site.title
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
            target: owner,
            action: #selector(IosLoginWebView.cancelTapped)
        )
        webVC.navigationItem.rightBarButtonItem = UIBarButtonItem(customView: spinner)

        let nav = UINavigationController(rootViewController: webVC)
        nav.modalPresentationStyle = .pageSheet
        nav.presentationController?.delegate = owner
        objc_setAssociatedObject(nav, &sentinelKey, DeinitSentinel(owner: owner), .OBJC_ASSOCIATION_RETAIN_NONATOMIC)

        owner.navController = nav
        owner.webView = webView
        owner.spinner = spinner

        // Also watch URL changes via KVO so SPA transitions to the target home URL
        // that do not trigger `didFinish` still capture session cookies immediately.
        owner.urlObservation = webView.observe(\.url, options: [.new]) { [weak owner] observedWebView, _ in
            DispatchQueue.main.async { [weak owner, weak observedWebView] in
                owner?.checkCompletionIfAtHome(url: observedWebView?.url)
            }
        }
        owner.loadingObservation = webView.observe(\.isLoading, options: [.new]) { [weak owner] observedWebView, _ in
            DispatchQueue.main.async { [weak owner, weak observedWebView] in
                guard let owner = owner, let observedWebView = observedWebView else { return }
                owner.updateSpinner(isLoading: observedWebView.isLoading)
            }
        }

        current = owner
        webView.load(URLRequest(url: startURL))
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

    /// Matches `domain_matches` in `src/login.rs:192-196`.
    private static func domainMatches(host: String, cookieDomain: String) -> Bool {
        let d = String(cookieDomain.drop(while: { $0 == "." })).lowercased()
        let h = host.lowercased()
        return !d.isEmpty && (h == d || h.hasSuffix("." + d))
    }

    private static func report(requestId: UInt64, status: UInt8, payload: String?) {
        if let payload = payload {
            payload.withCString { cStr in
                ytm_rs_ios_login_result(requestId, status, cStr)
            }
        } else {
            ytm_rs_ios_login_result(requestId, status, nil)
        }
    }

    /// Delivers the outcome to Rust once and tears down observers/delegates.
    fileprivate func finish(status: UInt8, payload: String?) {
        guard !answered else { return }
        answered = true
        urlObservation?.invalidate()
        urlObservation = nil
        loadingObservation?.invalidate()
        loadingObservation = nil
        webView?.navigationDelegate = nil
        webView?.uiDelegate = nil
        webView?.stopLoading()
        IosLoginWebView.current = nil
        IosLoginWebView.report(requestId: requestId, status: status, payload: payload)
    }

    private func finishAndDismiss(status: UInt8, payload: String?) {
        let nav = self.navController
        finish(status: status, payload: payload)
        nav?.dismiss(animated: true)
    }

    @objc private func cancelTapped() {
        finishAndDismiss(status: IosLoginWebView.statusCancelled, payload: nil)
    }

    private func updateSpinner(isLoading: Bool) {
        if isLoading {
            spinner?.startAnimating()
        } else {
            spinner?.stopAnimating()
        }
    }

    private func checkCompletionIfAtHome(url: URL?) {
        guard !answered else { return }
        guard let urlString = url?.absoluteString, urlString.hasPrefix(site.homePrefix) else {
            return
        }
        captureSessionCookiesIfPresent()
    }

    /// Looks for the session cookie in the cookie store right now, finishing (and
    /// dismissing) if it's there. Landing on the home URL, or a navigation to it, while
    /// still signed out is not completion, so finding nothing is not an error: whatever
    /// triggered this (`didFinish`, the URL KVO, or `decidePolicyFor`) just isn't it yet.
    private func captureSessionCookiesIfPresent() {
        guard !answered, let webView = self.webView else { return }
        let site = self.site
        webView.configuration.websiteDataStore.httpCookieStore.getAllCookies { [weak self] cookies in
            DispatchQueue.main.async {
                guard let self = self, !self.answered else { return }
                let matched = cookies.filter {
                    IosLoginWebView.domainMatches(host: site.cookieHost, cookieDomain: $0.domain)
                }
                guard let sessionCookie = matched.first(where: { $0.name == site.sessionCookieName }),
                      !sessionCookie.value.isEmpty
                else {
                    return
                }
                let output: String
                switch site {
                case .google:
                    output = matched.map { "\($0.name)=\($0.value)" }.joined(separator: "; ")
                case .spotify:
                    output = sessionCookie.value
                }
                self.finishAndDismiss(status: IosLoginWebView.statusCookie, payload: output)
            }
        }
    }

    // MARK: - WKNavigationDelegate

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        guard let url = navigationAction.request.url, let scheme = url.scheme?.lowercased() else {
            decisionHandler(.cancel)
            return
        }
        guard scheme == "http" || scheme == "https" || scheme == "about" else {
            // Keep sign-in inside the WebView instead of launching external apps
            // (`ytmusic://`, `spotify://`, etc.).
            decisionHandler(.cancel)
            return
        }
        // A top-level navigation to the signed-in site itself (`music.youtube.com`,
        // `open.spotify.com`) can be handed off by iOS to that site's universal link,
        // launching the official app instead of landing in this WebView. The session
        // cookie is already in the cookie store by the time such a navigation starts
        // (set while still on the sign-in domain, during the redirect chain), so grab it
        // and close here instead of allowing the navigation through.
        let host = url.host?.lowercased() ?? ""
        let isTargetSite = host == site.cookieHost || host.hasSuffix("." + site.cookieHost)
        if navigationAction.targetFrame?.isMainFrame == true, isTargetSite {
            decisionHandler(.cancel)
            captureSessionCookiesIfPresent()
            return
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
        updateSpinner(isLoading: true)
    }

    func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
        hasCommittedPage = true
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        hasCommittedPage = true
        updateSpinner(isLoading: webView.isLoading)
        checkCompletionIfAtHome(url: webView.url)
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
        // Redirects and cancelled custom-scheme navigations routinely report -999 or
        // FrameLoadInterruptedByPolicyChange (102) / PlugInWillHandleLoad (204).
        if nsError.domain == NSURLErrorDomain && nsError.code == NSURLErrorCancelled {
            return
        }
        if (nsError.domain == WKError.errorDomain || nsError.domain == "WebKitErrorDomain")
            && (nsError.code == 102 || nsError.code == 204)
        {
            return
        }

        NSLog("ytm-rs: login webview navigation error (%@ %ld): %@", nsError.domain, nsError.code, nsError.localizedDescription)

        // Once a page is on screen, do not interrupt the user on transient or subframe errors.
        guard !hasCommittedPage, webView.url == nil else {
            return
        }
        guard let nav = self.navController, nav.presentedViewController == nil else {
            return
        }

        let alert = UIAlertController(
            title: site.title,
            message: nsError.localizedDescription,
            preferredStyle: .alert
        )
        alert.addAction(
            UIAlertAction(title: "Retry", style: .default) { [weak self] _ in
                guard let self = self, !self.answered, let webView = self.webView else { return }
                self.updateSpinner(isLoading: true)
                webView.load(URLRequest(url: self.startURL))
            }
        )
        alert.addAction(
            UIAlertAction(title: "Close", style: .cancel) { [weak self] _ in
                self?.finishAndDismiss(status: IosLoginWebView.statusFailed, payload: nsError.localizedDescription)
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
        finish(status: IosLoginWebView.statusCancelled, payload: nil)
    }
}

/// Fallback when the navigation controller is released without firing any delegate
/// callback: answers the request as cancelled so Rust's sign-in state never wedges.
private final class DeinitSentinel {
    let owner: IosLoginWebView

    init(owner: IosLoginWebView) {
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
