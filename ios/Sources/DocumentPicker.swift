import ObjectiveC
import UIKit
import UniformTypeIdentifiers

/// Presents `UIDocumentPickerViewController` for Rust's file picker / exporter (`src/file_picker.rs`).
/// Every request id is answered with `ytm_rs_ios_file_picker_result` or
/// `ytm_rs_ios_file_exporter_result` exactly once, on every path (picked/exported,
/// cancelled, swiped away, nothing to present on, already busy).
final class IosDocumentPicker: NSObject, UIDocumentPickerDelegate, UIAdaptivePresentationControllerDelegate {
    private enum Mode {
        case open
        case export
    }

    /// The picker currently on screen; kept alive here since the delegate is weak.
    private static var current: IosDocumentPicker?

    private let requestId: UInt64
    private let mode: Mode
    private var answered = false

    private init(requestId: UInt64, mode: Mode) {
        self.requestId = requestId
        self.mode = mode
    }

    /// Hands the entry points to Rust. Call before `ytm_rs_main()`.
    static func register() {
        ytm_rs_register_ios_file_picker { requestId, allowMultiple, extensionsCsv in
            let csv = extensionsCsv.map { String(cString: $0) } ?? ""
            DispatchQueue.main.async {
                IosDocumentPicker.present(requestId: requestId, allowMultiple: allowMultiple != 0, extensionsCsv: csv)
            }
        }
        ytm_rs_register_ios_file_exporter { requestId, filePath in
            let path = filePath.map { String(cString: $0) } ?? ""
            DispatchQueue.main.async {
                IosDocumentPicker.presentExport(requestId: requestId, filePath: path)
            }
        }
    }

    private static func present(requestId: UInt64, allowMultiple: Bool, extensionsCsv: String) {
        guard current == nil else {
            ytm_rs_ios_file_picker_result(requestId, nil, 0, "file picker already open")
            return
        }
        guard let host = topViewController() else {
            ytm_rs_ios_file_picker_result(requestId, nil, 0, "no active view controller to present file picker")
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
        let owner = IosDocumentPicker(requestId: requestId, mode: .open)
        picker.delegate = owner
        picker.presentationController?.delegate = owner
        objc_setAssociatedObject(picker, &sentinelKey, DeinitSentinel(owner: owner), .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        current = owner
        host.present(picker, animated: true)
        // No synchronous presentingViewController check: on iOS 16+ the remote
        // picker presents asynchronously, so it is still nil here. If UIKit
        // refuses, the picker is released and DeinitSentinel reports failure.
    }

    private static func presentExport(requestId: UInt64, filePath: String) {
        guard current == nil else {
            ytm_rs_ios_file_exporter_result(requestId, 0, "file picker already open")
            return
        }
        guard !filePath.isEmpty, FileManager.default.fileExists(atPath: filePath) else {
            ytm_rs_ios_file_exporter_result(requestId, 0, "staged export file does not exist")
            return
        }
        guard let host = topViewController() else {
            ytm_rs_ios_file_exporter_result(requestId, 0, "no active view controller to present file exporter")
            return
        }
        let url = URL(fileURLWithPath: filePath)
        let picker = UIDocumentPickerViewController(forExporting: [url], asCopy: true)
        picker.modalPresentationStyle = .formSheet
        let owner = IosDocumentPicker(requestId: requestId, mode: .export)
        picker.delegate = owner
        picker.presentationController?.delegate = owner
        objc_setAssociatedObject(picker, &sentinelKey, DeinitSentinel(owner: owner), .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        current = owner
        host.present(picker, animated: true)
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

    /// Reports to Rust (once) and lets go of this picker. `error` non-nil is an abnormal
    /// end; no paths and no error is a plain cancel.
    private func finish(paths: [String], error: String?) {
        guard !answered else { return }
        answered = true
        IosDocumentPicker.current = nil
        // The C strings live until the result call returns.
        let cStrings: [UnsafeMutablePointer<CChar>?] = paths.map { strdup($0) }
        defer { cStrings.forEach { free($0) } }
        let report = { (message: UnsafePointer<CChar>?) in
            if cStrings.isEmpty {
                ytm_rs_ios_file_picker_result(self.requestId, nil, 0, message)
            } else {
                cStrings.withUnsafeBufferPointer { buffer in
                    buffer.withMemoryRebound(to: UnsafePointer<CChar>?.self) { pointers in
                        ytm_rs_ios_file_picker_result(self.requestId, pointers.baseAddress, pointers.count, message)
                    }
                }
            }
        }
        if let error = error {
            error.withCString { report($0) }
        } else {
            report(nil)
        }
    }

    private func finishExport(saved: Bool, error: String?) {
        guard !answered else { return }
        answered = true
        IosDocumentPicker.current = nil
        if let error = error {
            error.withCString { ytm_rs_ios_file_exporter_result(self.requestId, 0, $0) }
        } else {
            ytm_rs_ios_file_exporter_result(self.requestId, saved ? 1 : 0, nil)
        }
    }

    fileprivate func cancel() {
        switch mode {
        case .open:
            finish(paths: [], error: nil)
        case .export:
            finishExport(saved: false, error: nil)
        }
    }

    fileprivate func fail(_ message: String) {
        switch mode {
        case .open:
            finish(paths: [], error: message)
        case .export:
            finishExport(saved: false, error: message)
        }
    }

    /// Copies each picked file into an app-owned staging directory *before* returning from
    /// the delegate callback: the `asCopy` temporary files may be reclaimed by iOS as soon
    /// as it returns, while Rust only reads the paths on a later frame. Rust deletes the
    /// staged files when done.
    private func stage(_ urls: [URL]) {
        guard !urls.isEmpty else {
            fail("iOS document picker returned no files")
            return
        }
        let fm = FileManager.default
        let stagingDir = fm.temporaryDirectory.appendingPathComponent("ytm-rs-picker-\(requestId)", isDirectory: true)
        var staged: [String] = []
        var errors: [String] = []
        for (index, url) in urls.enumerated() {
            let accessed = url.startAccessingSecurityScopedResource()
            defer { if accessed { url.stopAccessingSecurityScopedResource() } }
            let rawName = url.lastPathComponent
            let name = (rawName.isEmpty || rawName == "/" || rawName == "." || rawName == ".." || rawName.contains("/"))
                ? "picked-\(index).json" : rawName
            let subdir = stagingDir.appendingPathComponent("\(index)", isDirectory: true)
            do {
                try fm.createDirectory(at: subdir, withIntermediateDirectories: true)
                let dest = subdir.appendingPathComponent(name)
                do {
                    try fm.copyItem(at: url, to: dest)
                } catch {
                    // Fall back to reading the bytes directly.
                    try? fm.removeItem(at: dest)
                    try Data(contentsOf: url).write(to: dest)
                }
                staged.append(dest.path(percentEncoded: false))
            } catch {
                try? fm.removeItem(at: subdir)
                errors.append("\(name): \(error.localizedDescription)")
            }
        }
        if !errors.isEmpty || staged.isEmpty {
            // Any failure is reported (the C ABI ignores paths alongside an error), so
            // nothing staged is handed over: clean everything up.
            try? fm.removeItem(at: stagingDir)
            fail(errors.isEmpty ? "iOS document picker returned no files" : errors.joined(separator: "; "))
        } else {
            finish(paths: staged, error: nil)
        }
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        switch mode {
        case .open:
            stage(urls)
        case .export:
            if urls.isEmpty {
                fail("iOS document exporter returned no destination")
            } else {
                finishExport(saved: true, error: nil)
            }
        }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        cancel()
    }

    /// Swiping the form sheet down dismisses it without either delegate call above.
    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        cancel()
    }
}

/// Fallback for a picker that goes away without any delegate callback (e.g. a
/// programmatic `dismiss`): when the picker is released, report a failure.
/// `IosDocumentPicker.finish` ignores it if already answered. Deferred to the main
/// queue so it never runs ahead of a delegate callback still being delivered.
private final class DeinitSentinel {
    let owner: IosDocumentPicker

    init(owner: IosDocumentPicker) {
        self.owner = owner
    }

    deinit {
        let owner = self.owner
        DispatchQueue.main.async { owner.fail("document picker dismissed without delegate callback") }
    }
}

private var sentinelKey: UInt8 = 0
