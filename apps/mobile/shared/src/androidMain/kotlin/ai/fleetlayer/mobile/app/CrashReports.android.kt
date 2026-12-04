package ai.fleetlayer.mobile.app

import android.os.Build
import io.sentry.SentryEvent
import io.sentry.android.core.SentryAndroidOptions
import io.sentry.kotlin.multiplatform.Sentry
import io.sentry.protocol.User

/**
 * sentry-android, set up as the iPhone app's `CrashReports.start` sets up sentry-cocoa: Android's names for the same
 * switches (an ANR is Android's app hang). Without the NDK's native handler (shared/build.gradle.kts leaves it out),
 * whose reports would go out without passing [anonymous]: a crash in native code is read from the system's record of
 * it on the next launch instead, as a Java event that does.
 */
internal actual object CrashReporter {
    actual fun start(dsn: String, release: String, debug: Boolean) {
        Sentry.initWithPlatformOptions { options: SentryAndroidOptions ->
            options.dsn = dsn
            options.release = release
            // Only phones people use count as production: a test on an emulator mustn't bury their crashes.
            options.environment = if (debug) "debug" else if (emulator()) "emulator" else "production"
            options.isSendDefaultPii = false
            options.maxBreadcrumbs = 0
            options.isEnableActivityLifecycleBreadcrumbs = false
            options.isEnableAppLifecycleBreadcrumbs = false
            options.isEnableSystemEventBreadcrumbs = false
            options.isEnableAppComponentBreadcrumbs = false
            options.isEnableNetworkEventBreadcrumbs = false
            options.isEnableUserInteractionBreadcrumbs = false
            options.isEnableUserInteractionTracing = false
            options.isEnableAutoActivityLifecycleTracing = false
            options.isEnableFramesTracking = false
            options.isAnrEnabled = false
            options.isEnableAutoSessionTracking = false
            options.isAttachScreenshot = false
            options.isAttachViewHierarchy = false
            options.isEnableNdk = false
            options.isTombstoneEnabled = true
            options.setBeforeSend { event, _ -> anonymous(event) }
        }
    }

    actual fun close() = Sentry.close()

    /** Android's emulator (its virtual hardware is ranchu, goldfish before it), not a phone. */
    private fun emulator(): Boolean =
        Build.HARDWARE in setOf("ranchu", "goldfish") || Build.FINGERPRINT.startsWith("generic") || Build.PRODUCT.startsWith("sdk_")

    actual fun enabled(): Boolean = Sentry.isEnabled()

    private fun anonymous(event: SentryEvent): SentryEvent {
        // No user (sentry-android would name this install), and an address that names no one: given none, Sentry uses
        // the connection's IP address and works out the sender's town from it, whatever sendDefaultPii says.
        event.user = User().apply { ipAddress = "0.0.0.0" }
        event.serverName = null
        event.request = null
        event.breadcrumbs = null
        event.message = null
        event.setExtras(null)
        event.tags = null
        // An exception's message often quotes what the code was handling: its type and where it was thrown stay.
        event.exceptions?.forEach { it.value = "" }
        // Each native library's path holds the app's per-install folder; its name and debug ID are enough.
        event.debugMeta?.images?.forEach { image -> image.codeFile = image.codeFile?.substringAfterLast('/') }
        // The ID sentry-android gives this install, and the phone's name: either would tell one person's reports apart.
        event.contexts.device?.let { device ->
            device.id = null
            device.name = null
        }
        return event
    }
}
