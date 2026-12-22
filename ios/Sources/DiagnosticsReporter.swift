import Foundation
import MetricKit
import UIKit

/// Saves the system's crash, hang, CPU and memory-termination reports into Documents (the
/// Files app shows it). Settings > Privacy has no Analytics list on every phone, and these
/// reports say why the app was ended (crash, hang, or the system running out of memory).
/// iOS hands them over on the launch after the problem.
final class IosDiagnosticsReporter: NSObject, MXMetricManagerSubscriber {
    static let shared = IosDiagnosticsReporter()

    static func register() {
        MXMetricManager.shared.add(shared)
        // Anything the system already has waiting.
        shared.didReceive(MXMetricManager.shared.pastDiagnosticPayloads)
        shared.didReceive(MXMetricManager.shared.pastPayloads)
        ytm_rs_register_ios_open_logs {
            IosDiagnosticsReporter.openLogs()
        }
    }

    static func openLogs() {
        DispatchQueue.main.async {
            guard let host = topViewController(),
                  !(host is UIActivityViewController),
                  !(host is UIAlertController)
            else { return }

            let fm = FileManager.default
            let dir = fm.urls(for: .documentDirectory, in: .userDomainMask).first
            var urls: [URL] = []

            if let dir = dir {
                for name in ["ytm-rs.log", "ytm-rs.prev.log"] {
                    let url = dir.appendingPathComponent(name)
                    if fm.fileExists(atPath: url.path) {
                        urls.append(url)
                    }
                }
                if let entries = try? fm.contentsOfDirectory(
                    at: dir,
                    includingPropertiesForKeys: [.contentModificationDateKey],
                    options: [.skipsHiddenFiles]
                ) {
                    let diagnostics = entries.filter { url in
                        let name = url.lastPathComponent
                        return name.hasSuffix(".json")
                            && (name.hasPrefix("ytm-rs-diagnostic-") || name.hasPrefix("ytm-rs-metric-"))
                    }.sorted { lhs, rhs in
                        let lDate = (try? lhs.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
                        let rDate = (try? rhs.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
                        if lDate != rDate {
                            return lDate > rDate
                        }
                        return lhs.lastPathComponent > rhs.lastPathComponent
                    }
                    urls.append(contentsOf: diagnostics.prefix(20))
                }
            }

            if !urls.isEmpty {
                let activity = UIActivityViewController(activityItems: urls, applicationActivities: nil)
                if let popover = activity.popoverPresentationController {
                    popover.sourceView = host.view
                    popover.sourceRect = CGRect(x: host.view.bounds.midX, y: host.view.bounds.midY, width: 0, height: 0)
                    popover.permittedArrowDirections = []
                }
                host.present(activity, animated: true)
                return
            }

            if let dir = dir,
               var components = URLComponents(url: dir, resolvingAgainstBaseURL: false)
            {
                components.scheme = "shareddocuments"
                if let sharedUrl = components.url {
                    UIApplication.shared.open(sharedUrl, options: [:]) { opened in
                        if !opened {
                            presentNoLogsAlert(on: host)
                        }
                    }
                    return
                }
            }

            presentNoLogsAlert(on: host)
        }
    }

    private static func presentNoLogsAlert(on host: UIViewController) {
        guard host.presentedViewController == nil, !host.isBeingDismissed, host.viewIfLoaded?.window != nil else { return }
        let alert = UIAlertController(
            title: "No Log Files",
            message: "No log files have been recorded yet.",
            preferredStyle: .alert
        )
        alert.addAction(UIAlertAction(title: "OK", style: .default))
        host.present(alert, animated: true)
    }

    /// The frontmost view controller: winit makes a plain `UIWindow` (no scene
    /// manifest), so look in the connected scenes and the legacy window list.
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

    func didReceive(_ payloads: [MXDiagnosticPayload]) {
        for payload in payloads {
            write(payload.jsonRepresentation(), kind: "diagnostic", date: payload.timeStampEnd)
        }
    }

    func didReceive(_ payloads: [MXMetricPayload]) {
        for payload in payloads {
            write(payload.jsonRepresentation(), kind: "metric", date: payload.timeStampEnd)
        }
    }

    private func write(_ json: Data, kind: String, date: Date) {
        guard let dir = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first else { return }
        let stamp = ISO8601DateFormatter().string(from: date).replacingOccurrences(of: ":", with: "-")
        let url = dir.appendingPathComponent("ytm-rs-\(kind)-\(stamp).json")
        guard !FileManager.default.fileExists(atPath: url.path) else { return }
        try? json.write(to: url)
    }
}
