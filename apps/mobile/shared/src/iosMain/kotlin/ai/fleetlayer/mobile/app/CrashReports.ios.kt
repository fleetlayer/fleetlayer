package ai.fleetlayer.mobile.app

import cocoapods.Sentry.SentryDebugMeta
import cocoapods.Sentry.SentryEvent
import cocoapods.Sentry.SentryException
import cocoapods.Sentry.SentryOptions
import cocoapods.Sentry.SentryUser
import io.sentry.kotlin.multiplatform.Sentry
import kotlinx.cinterop.ExperimentalForeignApi
import platform.Foundation.NSProcessInfo

/** sentry-cocoa, set up as the iPhone app's `CrashReports.start` sets it up. */
@OptIn(ExperimentalForeignApi::class)
internal actual object CrashReporter {
    actual fun start(dsn: String, release: String, debug: Boolean) {
        Sentry.initWithPlatformOptions { options: SentryOptions ->
            options.setDsn(dsn)
            options.setReleaseName(release)
            if (debug) {
                options.setEnvironment("debug")
                // A development install (Xcode, devicectl) replaces the running app with the same version and build,
                // which the SDK takes for the system killing it (FLEETLAYER-IOS-2): release builds keep the check.
                options.setEnableWatchdogTerminationTracking(false)
            } else {
                // Only phones people use count as production: a test on the simulator mustn't bury their crashes.
                val simulator = NSProcessInfo.processInfo.environment["SIMULATOR_DEVICE_NAME"] != null
                options.setEnvironment(if (simulator) "simulator" else "production")
            }
            options.setSendDefaultPii(false)
            options.setMaxBreadcrumbs(0u)
            options.setEnableAutoBreadcrumbTracking(false)
            options.setEnableNetworkBreadcrumbs(false)
            options.setEnableNetworkTracking(false)
            options.setEnableCaptureFailedRequests(false)
            options.setEnableAutoPerformanceTracing(false)
            options.setEnableAppHangTracking(false)
            options.setEnableAutoSessionTracking(false)
            options.setAttachScreenshot(false)
            options.setAttachViewHierarchy(false)
            options.setBeforeSend({ event: SentryEvent? -> event?.let(::anonymous) })
        }
    }

    actual fun close() = Sentry.close()

    actual fun enabled(): Boolean = Sentry.isEnabled()

    private fun anonymous(event: SentryEvent): SentryEvent {
        // No user, and an address that names no one: given none, Sentry uses the connection's IP address and works
        // out the sender's town from it, whatever sendDefaultPii says.
        val nobody = SentryUser()
        nobody.setIpAddress("0.0.0.0")
        event.setUser(nobody)
        event.setServerName(null)
        event.setRequest(null)
        event.setBreadcrumbs(null)
        event.setMessage(null)
        event.setExtra(null)
        event.setTags(null)
        // An exception's text can carry what the app was handling: a Kotlin exception's message often quotes its data
        // (the iPhone app's, in Swift, carried none), and an Objective-C one's can describe the object it was given.
        // Its type and where it was thrown stay.
        for (exception in event.exceptions().orEmpty()) (exception as? SentryException)?.setValue("")
        // Each library's path holds the app's per-install folder ID; its name and debug ID are enough.
        for (image in event.debugMeta().orEmpty()) {
            val meta = image as? SentryDebugMeta ?: continue
            meta.setCodeFile(meta.codeFile()?.substringAfterLast('/'))
        }
        // A hash that stays the same for this phone and app: it would tell one person's reports apart.
        val contexts = event.context()
        val app = contexts?.get("app") as? Map<*, *>
        if (contexts != null && app != null && "device_app_hash" in app) {
            event.setContext(contexts + ("app" to (app - "device_app_hash")))
        }
        return event
    }
}
