import ObjectiveC
import UIKit
import UniformTypeIdentifiers

/// Presents `UIDocumentPickerViewController` for Rust's file picker (src/file_picker.rs).
/// Every request id is answered with `ytm_rs_ios_file_picker_result` exactly once, on
/// every path (picked, cancelled, swiped away, nothing to present on, already busy).
final class IosDocumentPicker: NSObject, UIDocumentPickerDelegate, UIAdaptivePresentationControllerDelegate {
    /// The picker currently on screen; kept alive here since the delegate is weak.
    private static var current: IosDocumentPicker?

    private let requestId: UInt64
    private var answered = false

    private init(requestId: UInt64) {
        self.requestId = requestId
    }

    /// Hands the entry point to Rust. Call before `ytm_rs_main()`.
    static func register() {
        ytm_rs_register_ios_file_picker { requestId, allowMultiple, extensionsCsv in
            let csv = extensionsCsv.map { String(cString: $0) } ?? ""
            DispatchQueue.main.async {
                IosDocumentPicker.present(requestId: requestId, allowMultiple: allowMultiple != 0, extensionsCsv: csv)
            }
        }
    }

    private static func present(requestId: UInt64, allowMultiple: Bool, extensionsCsv: String) {
        guard current == nil, let host = topViewController() else {
            ytm_rs_ios_file_picker_result(requestId, nil, 0)
            return
        }
        var types = extensionsCsv
            .split(separator: ",")
            .compactMap { UTType(filenameExtension: String($0).trimmingCharacters(in: .whitespaces)) }
        if types.isEmpty {
            types = [UTType.item]
        }
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: types, asCopy: true)
        picker.allowsMultipleSelection = allowMultiple
        picker.modalPresentationStyle = .formSheet
        let owner = IosDocumentPicker(requestId: requestId)
        picker.delegate = owner
        picker.presentationController?.delegate = owner
        objc_setAssociatedObject(picker, &sentinelKey, DeinitSentinel(owner: owner), .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        current = owner
        host.present(picker, animated: true)
        // UIKit may refuse the presentation without telling anyone.
        if picker.presentingViewController == nil {
            owner.finish([])
        }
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
        // Nothing can be presented from a controller that's coming or going, or that
        // isn't in a window.
        guard let host = top, !host.isBeingDismissed, !host.isBeingPresented, host.viewIfLoaded?.window != nil else {
            return nil
        }
        return host
    }

    /// Reports to Rust (once) and lets go of this picker.
    fileprivate func finish(_ urls: [URL]) {
        guard !answered else { return }
        answered = true
        IosDocumentPicker.current = nil
        // The C strings live until the result call returns.
        let cStrings: [UnsafeMutablePointer<CChar>?] = urls.map { strdup($0.path) }
        defer { cStrings.forEach { free($0) } }
        if cStrings.isEmpty {
            ytm_rs_ios_file_picker_result(requestId, nil, 0)
        } else {
            cStrings.withUnsafeBufferPointer { buffer in
                buffer.withMemoryRebound(to: UnsafePointer<CChar>?.self) { paths in
                    ytm_rs_ios_file_picker_result(requestId, paths.baseAddress, paths.count)
                }
            }
        }
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        finish(urls)
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        finish([])
    }

    /// Swiping the form sheet down dismisses it without either delegate call above.
    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        finish([])
    }
}

/// Fallback for a picker that goes away without any delegate callback (e.g. a
/// programmatic `dismiss`): when the picker is released, answer with "nothing picked".
/// `IosDocumentPicker.finish` ignores it if already answered. Deferred to the main
/// queue so it never runs ahead of a delegate callback still being delivered.
private final class DeinitSentinel {
    let owner: IosDocumentPicker

    init(owner: IosDocumentPicker) {
        self.owner = owner
    }

    deinit {
        let owner = self.owner
        DispatchQueue.main.async { owner.finish([]) }
    }
}

private var sentinelKey: UInt8 = 0
