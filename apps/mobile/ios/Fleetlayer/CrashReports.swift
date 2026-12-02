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
            options.beforeSend = { event in
                event.user = nil
                event.serverName = nil
                event.request = nil
                event.breadcrumbs = nil
                // A hash that stays the same for this phone and app: it would tell one person's reports apart.
                if var app = event.context?["app"] {
                    app.removeValue(forKey: "device_app_hash")
                    event.context?["app"] = app
                }
                return event
            }
        }
    }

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
