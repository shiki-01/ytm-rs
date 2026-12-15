import Foundation
import MetricKit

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
