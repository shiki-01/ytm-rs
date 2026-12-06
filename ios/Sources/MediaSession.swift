import AVFoundation
import Foundation
import MediaPlayer
import UIKit

/// Manages `AVAudioSession` background playback, `MPNowPlayingInfoCenter` lock-screen
/// metadata, and `MPRemoteCommandCenter` remote controls for Rust (`src/media.rs`).
final class IosMediaSession {
    static let shared = IosMediaSession()

    // Matches `ytm_rs_ios_media_event` in BridgingHeader.h / src/media.rs
    // (5 = Stop, 7 = SeekForward, 8 = SeekBackward are also defined on the Rust side).
    private static let eventPlay: UInt32 = 0
    private static let eventPause: UInt32 = 1
    private static let eventToggle: UInt32 = 2
    private static let eventNext: UInt32 = 3
    private static let eventPrevious: UInt32 = 4
    private static let eventSetPosition: UInt32 = 6
    private static let eventSessionInterrupted: UInt32 = 9

    private static var launchObserver: NSObjectProtocol?

    private var configured = false
    /// Set once the audio session has actually been made `.playback`/active, which only
    /// happens from `ensureActive()` (just before this app itself starts playing).
    private var sessionActivated = false
    private var observers: [NSObjectProtocol] = []
    private var commandTargets: [Any] = []

    private var nowPlayingInfo: [String: Any] = [:]
    private var isPlaying = false
    private var wasPlayingBeforeInterruption = false
    private var lastElapsedSecs: Double = 0.0
    private var lastElapsedUptime: TimeInterval?

    private var cachedCoverPath: String?
    private var cachedArtwork: MPMediaItemArtwork?

    private init() {}

    /// Registers C callbacks with Rust and schedules post-launch audio/remote setup.
    /// Called from `main.swift` *before* `UIApplicationMain`, so `UIApplication.shared`
    /// must not be touched synchronously here.
    static func register() {
        ytm_rs_register_ios_media(
            { title, artist, album, coverPath, durationSecs in
                let titleStr = title.map { String(cString: $0) }
                let artistStr = artist.map { String(cString: $0) }
                let albumStr = album.map { String(cString: $0) }
                let coverStr = coverPath.map { String(cString: $0) }
                DispatchQueue.main.async {
                    IosMediaSession.shared.setMetadata(
                        title: titleStr,
                        artist: artistStr,
                        album: albumStr,
                        coverPath: coverStr,
                        durationSecs: durationSecs
                    )
                }
            },
            { playing, elapsedSecs in
                let isPlaying = playing != 0
                DispatchQueue.main.async {
                    IosMediaSession.shared.setPlayback(playing: isPlaying, elapsedSecs: elapsedSecs)
                }
            },
            {
                DispatchQueue.main.async {
                    IosMediaSession.shared.ensureActive()
                }
            }
        )

        launchObserver = NotificationCenter.default.addObserver(
            forName: UIApplication.didFinishLaunchingNotification,
            object: nil,
            queue: .main
        ) { _ in
            IosMediaSession.shared.configureIfNeeded()
        }
    }

    /// Idempotent main-thread setup of `AVAudioSession`, notifications, and remote commands.
    func configureIfNeeded() {
        guard !configured else { return }
        configured = true

        // Not `applyCategoryAndActivate()` here: this runs right at launch (see
        // `register()`'s `didFinishLaunchingNotification` observer), before the user
        // has asked to play anything. Activating a `.playback` session deactivates
        // whatever else is already playing, so that's deferred to `ensureActive()`,
        // called only once this app is actually about to start playing audio.

        let nc = NotificationCenter.default
        observers.append(
            nc.addObserver(
                forName: AVAudioSession.interruptionNotification,
                object: nil,
                queue: .main
            ) { [weak self] notification in
                self?.handleInterruption(notification)
            }
        )
        observers.append(
            nc.addObserver(
                forName: AVAudioSession.routeChangeNotification,
                object: nil,
                queue: .main
            ) { [weak self] notification in
                self?.handleRouteChange(notification)
            }
        )
        observers.append(
            nc.addObserver(
                forName: AVAudioSession.mediaServicesWereResetNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                self?.handleMediaServicesWereReset()
            }
        )

        registerRemoteCommands()
        UIApplication.shared.beginReceivingRemoteControlEvents()
    }

    func ensureActive() {
        configureIfNeeded()
        applyCategoryAndActivate()
    }

    func setMetadata(
        title: String?,
        artist: String?,
        album: String?,
        coverPath: String?,
        durationSecs: Double
    ) {
        configureIfNeeded()

        if let title = title {
            nowPlayingInfo[MPMediaItemPropertyTitle] = title
        } else {
            nowPlayingInfo.removeValue(forKey: MPMediaItemPropertyTitle)
        }

        if let artist = artist {
            nowPlayingInfo[MPMediaItemPropertyArtist] = artist
        } else {
            nowPlayingInfo.removeValue(forKey: MPMediaItemPropertyArtist)
        }

        if let album = album {
            nowPlayingInfo[MPMediaItemPropertyAlbumTitle] = album
        } else {
            nowPlayingInfo.removeValue(forKey: MPMediaItemPropertyAlbumTitle)
        }

        if durationSecs.isFinite && durationSecs >= 0.0 {
            nowPlayingInfo[MPMediaItemPropertyPlaybackDuration] = durationSecs
        } else {
            nowPlayingInfo.removeValue(forKey: MPMediaItemPropertyPlaybackDuration)
        }

        updateArtwork(coverPath: coverPath)

        // Preserve current interpolated elapsed time so assigning nowPlayingInfo does not
        // snap the lock-screen scrubber back to an older timestamp.
        if lastElapsedUptime != nil {
            let now = ProcessInfo.processInfo.systemUptime
            let elapsed = currentElapsedSecs(at: now)
            lastElapsedSecs = elapsed
            lastElapsedUptime = now
            nowPlayingInfo[MPNowPlayingInfoPropertyElapsedPlaybackTime] = elapsed
            nowPlayingInfo[MPNowPlayingInfoPropertyPlaybackRate] = isPlaying ? 1.0 : 0.0
        }

        MPNowPlayingInfoCenter.default().nowPlayingInfo = nowPlayingInfo
    }

    func setPlayback(playing: Bool, elapsedSecs: Double) {
        configureIfNeeded()

        isPlaying = playing

        if elapsedSecs.isFinite && elapsedSecs >= 0.0 {
            lastElapsedSecs = elapsedSecs
            lastElapsedUptime = ProcessInfo.processInfo.systemUptime
            nowPlayingInfo[MPNowPlayingInfoPropertyElapsedPlaybackTime] = elapsedSecs
        }

        nowPlayingInfo[MPNowPlayingInfoPropertyPlaybackRate] = playing ? 1.0 : 0.0
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nowPlayingInfo
    }

    private func applyCategoryAndActivate() {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [])
            try session.setActive(true)
            sessionActivated = true
        } catch {
            NSLog("ytm-rs: AVAudioSession setup failed: %@", "\(error)")
        }
    }

    private func activateSession() {
        do {
            try AVAudioSession.sharedInstance().setActive(true)
        } catch {
            NSLog("ytm-rs: AVAudioSession setActive(true) failed: %@", "\(error)")
        }
    }

    private func currentElapsedSecs(at uptime: TimeInterval = ProcessInfo.processInfo.systemUptime) -> Double {
        guard isPlaying, let since = lastElapsedUptime else {
            return lastElapsedSecs
        }
        let advanced = lastElapsedSecs + max(0.0, uptime - since)
        if let duration = nowPlayingInfo[MPMediaItemPropertyPlaybackDuration] as? Double, duration > 0.0 {
            return min(advanced, duration)
        }
        return advanced
    }

    private func applyOptimisticPlaybackState(_ playing: Bool) {
        let now = ProcessInfo.processInfo.systemUptime
        let elapsed = currentElapsedSecs(at: now)
        isPlaying = playing
        lastElapsedSecs = elapsed
        lastElapsedUptime = now
        if !nowPlayingInfo.isEmpty {
            nowPlayingInfo[MPNowPlayingInfoPropertyElapsedPlaybackTime] = elapsed
            nowPlayingInfo[MPNowPlayingInfoPropertyPlaybackRate] = playing ? 1.0 : 0.0
            MPNowPlayingInfoCenter.default().nowPlayingInfo = nowPlayingInfo
        }
    }

    private func handleInterruption(_ notification: Notification) {
        guard let userInfo = notification.userInfo,
              let rawType = (userInfo[AVAudioSessionInterruptionTypeKey] as? NSNumber)?.uintValue,
              let type = AVAudioSession.InterruptionType(rawValue: rawType)
        else {
            return
        }

        switch type {
        case .began:
            wasPlayingBeforeInterruption = isPlaying
            applyOptimisticPlaybackState(false)
            ytm_rs_ios_media_event(IosMediaSession.eventPause, 0)
            // The system stops this app's audio unit without the Rust output
            // stream erroring, so it would look open forever while nothing
            // pulls it: the engine lets go of the device for this, and the
            // next play opens a fresh one against the reactivated session.
            ytm_rs_ios_media_event(IosMediaSession.eventSessionInterrupted, 0)

        case .ended:
            let shouldResume = wasPlayingBeforeInterruption
            wasPlayingBeforeInterruption = false
            let rawOptions = (userInfo[AVAudioSessionInterruptionOptionKey] as? NSNumber)?.uintValue ?? 0
            let options = AVAudioSession.InterruptionOptions(rawValue: rawOptions)
            if shouldResume && options.contains(.shouldResume) {
                activateSession()
                ytm_rs_ios_media_event(IosMediaSession.eventPlay, 0)
            }

        @unknown default:
            break
        }
    }

    private func handleRouteChange(_ notification: Notification) {
        guard let userInfo = notification.userInfo,
              let rawReason = (userInfo[AVAudioSessionRouteChangeReasonKey] as? NSNumber)?.uintValue,
              let reason = AVAudioSession.RouteChangeReason(rawValue: rawReason)
        else {
            return
        }

        if reason == .oldDeviceUnavailable {
            applyOptimisticPlaybackState(false)
            ytm_rs_ios_media_event(IosMediaSession.eventPause, 0)
        }
    }

    private func handleMediaServicesWereReset() {
        // A reset kills the audio unit behind the Rust output stream the same
        // way an interruption does: the engine lets go of the device, and
        // reopens it itself if a song is playing.
        ytm_rs_ios_media_event(IosMediaSession.eventSessionInterrupted, 0)
        // Only restores a session this app had actually activated; otherwise this
        // app hasn't asked to play anything yet, and shouldn't start now either.
        if sessionActivated {
            applyCategoryAndActivate()
        }
        if !nowPlayingInfo.isEmpty {
            MPNowPlayingInfoCenter.default().nowPlayingInfo = nowPlayingInfo
        }
    }

    private func registerRemoteCommands() {
        let center = MPRemoteCommandCenter.shared()

        center.playCommand.isEnabled = true
        commandTargets.append(
            center.playCommand.addTarget { [weak self] _ in
                self?.ensureActive()
                self?.applyOptimisticPlaybackState(true)
                ytm_rs_ios_media_event(IosMediaSession.eventPlay, 0)
                return .success
            }
        )

        center.pauseCommand.isEnabled = true
        commandTargets.append(
            center.pauseCommand.addTarget { [weak self] _ in
                self?.applyOptimisticPlaybackState(false)
                ytm_rs_ios_media_event(IosMediaSession.eventPause, 0)
                return .success
            }
        )

        center.togglePlayPauseCommand.isEnabled = true
        commandTargets.append(
            center.togglePlayPauseCommand.addTarget { [weak self] _ in
                if let self = self {
                    let nextPlaying = !self.isPlaying
                    if nextPlaying {
                        self.ensureActive()
                    }
                    self.applyOptimisticPlaybackState(nextPlaying)
                }
                ytm_rs_ios_media_event(IosMediaSession.eventToggle, 0)
                return .success
            }
        )

        center.nextTrackCommand.isEnabled = true
        commandTargets.append(
            center.nextTrackCommand.addTarget { _ in
                ytm_rs_ios_media_event(IosMediaSession.eventNext, 0)
                return .success
            }
        )

        center.previousTrackCommand.isEnabled = true
        commandTargets.append(
            center.previousTrackCommand.addTarget { _ in
                ytm_rs_ios_media_event(IosMediaSession.eventPrevious, 0)
                return .success
            }
        )

        center.changePlaybackPositionCommand.isEnabled = true
        commandTargets.append(
            center.changePlaybackPositionCommand.addTarget { event in
                if let posEvent = event as? MPChangePlaybackPositionCommandEvent {
                    ytm_rs_ios_media_event(IosMediaSession.eventSetPosition, max(0.0, posEvent.positionTime))
                }
                return .success
            }
        )
    }

    private func updateArtwork(coverPath: String?) {
        guard let raw = coverPath, let localPath = IosMediaSession.localFilePath(from: raw) else {
            cachedCoverPath = nil
            cachedArtwork = nil
            nowPlayingInfo.removeValue(forKey: MPMediaItemPropertyArtwork)
            return
        }

        if localPath == cachedCoverPath, let artwork = cachedArtwork {
            nowPlayingInfo[MPMediaItemPropertyArtwork] = artwork
            return
        }

        if let artwork = IosMediaSession.makeArtwork(fromPath: localPath) {
            cachedCoverPath = localPath
            cachedArtwork = artwork
            nowPlayingInfo[MPMediaItemPropertyArtwork] = artwork
        } else {
            cachedCoverPath = nil
            cachedArtwork = nil
            nowPlayingInfo.removeValue(forKey: MPMediaItemPropertyArtwork)
        }
    }

    /// Resolves a `"/"` or `"file://"` local path; returns `nil` for remote URLs (`https://`).
    private static func localFilePath(from raw: String) -> String? {
        if raw.hasPrefix("/") {
            return raw
        }
        if raw.hasPrefix("file://") {
            if let url = URL(string: raw), url.isFileURL {
                return url.path(percentEncoded: false)
            }
            let stripped = String(raw.dropFirst("file://".count))
            if stripped.hasPrefix("/") {
                if FileManager.default.fileExists(atPath: stripped) {
                    return stripped
                }
                return stripped.removingPercentEncoding ?? stripped
            }
        }
        return nil
    }

    private static func makeArtwork(fromPath path: String) -> MPMediaItemArtwork? {
        guard let image = UIImage(contentsOfFile: path) else {
            return nil
        }
        let size = image.size
        guard size.width > 0.0, size.height > 0.0 else {
            return nil
        }

        let maxSide: CGFloat = 600.0
        let longest = max(size.width, size.height)
        let rendered: UIImage
        if longest > maxSide {
            let ratio = maxSide / longest
            let targetSize = CGSize(
                width: max(1.0, (size.width * ratio).rounded()),
                height: max(1.0, (size.height * ratio).rounded())
            )
            let format = UIGraphicsImageRendererFormat.default()
            format.scale = 1.0
            let renderer = UIGraphicsImageRenderer(size: targetSize, format: format)
            rendered = renderer.image { _ in
                image.draw(in: CGRect(origin: .zero, size: targetSize))
            }
        } else {
            rendered = image
        }

        let bounds = rendered.size
        return MPMediaItemArtwork(boundsSize: bounds) { _ in rendered }
    }
}
