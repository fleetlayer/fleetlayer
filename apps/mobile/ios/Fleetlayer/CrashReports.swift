import Foundation
import Sentry

/// Crash reports, sent to DocSpring's Sentry so crashes get fixed (docs/app-privacy.md says what a report carries).
/// On unless the person turns them off in Settings ("Send crash reports"). Only crashes: no breadcrumbs, screenshots,
/// view trees, network or HTTP failure capture, performance traces, app hangs or session counts, and nothing that names
/// the person, their fleet or their phone. A build without a DSN (the repository's, anyone else's, CI's) sends nothing,
/// and neither does the made-up fleet.
enum CrashReports {
    /// The switch in Settings, kept on this phone only.
    static let key = "crashReports"

    static var wanted: Bool { UserDefaults.standard.object(forKey: key) as? Bool ?? true }

    private static var dsn: String? {
        guard let dsn = Bundle.main.object(forInfoDictionaryKey: "SentryDSN") as? String,
            dsn.hasPrefix("https://")
        else { return nil }
        return dsn
    }

    /// Whether this build can send them at all, so Settings shows the switch only where it does something.
    static var available: Bool { dsn != nil && !Demo.on }

    static func start() {
        guard wanted, available, let dsn, !SentrySDK.isEnabled else { return }
        SentrySDK.start { options in
            options.dsn = dsn
            options.releaseName = release
            #if DEBUG
                options.environment = "debug"
                // A development install (Xcode, devicectl) replaces the running app with the same version and build,
                // which the SDK takes for the system killing it (FLEETLAYER-IOS-2): release builds keep the check.
                options.enableWatchdogTerminationTracking = false
            #else
                options.environment = "production"
            #endif
            options.sendDefaultPii = false
            options.maxBreadcrumbs = 0
            options.enableAutoBreadcrumbTracking = false
            options.enableNetworkBreadcrumbs = false
            options.enableNetworkTracking = false
            options.enableCaptureFailedRequests = false
            options.enableAutoPerformanceTracing = false
            options.enableAppHangTracking = false
            options.enableAutoSessionTracking = false
            options.attachScreenshot = false
            options.attachViewHierarchy = false
            options.beforeSend = scrub
        }
    }

    /// What a report carries, cut down before it's sent. Sentry calls it on its own queue, so it's nonisolated: tied to
    /// the main actor (the app's default), Swift stopped the app each time a report was sent (FLEETLAYER-IOS-3).
    nonisolated private static func scrub(_ event: Event) -> Event? {
        // No user, and an address that names no one: given none, Sentry uses the connection's IP address and
        // works out the sender's town from it, whatever sendDefaultPii says.
        let nobody = User()
        nobody.ipAddress = "0.0.0.0"
        event.user = nobody
        event.serverName = nil
        event.request = nil
        event.breadcrumbs = nil
        event.message = nil
        event.extra = nil
        event.tags = nil
        // An Objective-C exception's reason can describe the object it was given (a string's text); the
        // exception's name and where it was thrown stay. Swift's own crash messages carry no data.
        for exception in event.exceptions ?? [] where exception.mechanism?.type == "nsexception" {
            exception.value = ""
        }
        // Each library's path holds the app's per-install folder ID; its name and debug ID are enough.
        for image in event.debugMeta ?? [] {
            image.codeFile = image.codeFile.map { ($0 as NSString).lastPathComponent }
        }
        // A hash that stays the same for this phone and app: it would tell one person's reports apart.
        if var app = event.context?["app"] {
            app.removeValue(forKey: "device_app_hash")
            event.context?["app"] = app
        }
        return event
    }

    #if DEBUG
        /// `-crashReportTest` crashes a debug build on purpose once crash reports are on, so what a report carries
        /// can be read in Sentry (the next launch sends it).
        static func crashIfAsked() {
            if SentrySDK.isEnabled, ProcessInfo.processInfo.arguments.contains("-crashReportTest") { SentrySDK.crash() }
        }
    #endif

    /// Turning the switch off stops sending at once; turning it on starts again.
    static func set(_ on: Bool) {
        UserDefaults.standard.set(on, forKey: key)
        if on { start() } else if SentrySDK.isEnabled { SentrySDK.close() }
    }

    private static var release: String {
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        return "ai.fleetlayer.app@\(version)+\(build)"
    }
}
