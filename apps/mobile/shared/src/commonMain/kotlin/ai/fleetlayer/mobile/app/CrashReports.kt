package ai.fleetlayer.mobile.app

/**
 * Crash reports, sent to DocSpring's Sentry so crashes get fixed (docs/app-privacy.md says what a report carries): the
 * iPhone app's `CrashReports`, through Sentry's Kotlin Multiplatform SDK (sentry-cocoa on iOS, sentry-android on
 * Android). On unless the person turns them off in Settings ("Send crash reports"). Only crashes: no breadcrumbs,
 * screenshots, view trees, network or HTTP failure capture, performance traces, app hangs or session counts, and
 * nothing that names the person, their fleet or their phone. A build without a DSN (the repository's, anyone else's,
 * CI's) sends nothing, and neither does the made-up fleet's launch.
 */
class CrashReports(
    private val preferences: Preferences,
    /** From the build (`SENTRY_DSN`); never in the repository. */
    private val dsn: String,
    private val release: String,
    private val debug: Boolean,
    /** The made-up fleet's launch (`-demo`): nothing is sent. */
    private val demo: Boolean = false,
) {
    /** Whether this build can send them at all, so Settings shows the switch only where it does something. */
    val available: Boolean get() = dsn.startsWith("https://") && !demo

    /** The switch in Settings, kept on this phone only. */
    val wanted: Boolean get() = preferences.bool(Preferences.CRASH_REPORTS) ?: true

    fun start() {
        if (!wanted || !available || CrashReporter.enabled()) return
        CrashReporter.start(dsn, release, debug)
    }

    /** Turning the switch off stops sending at once; turning it on starts again. */
    fun set(on: Boolean) {
        preferences.set(Preferences.CRASH_REPORTS, on)
        if (on) start() else if (CrashReporter.enabled()) CrashReporter.close()
    }

    /**
     * `-crashReportTest` crashes a debug build on purpose once crash reports are on, so what a report carries can be
     * read in Sentry (the next launch sends it).
     */
    fun crashIfAsked(arguments: List<String>) {
        if (debug && CrashReporter.enabled() && "-crashReportTest" in arguments) {
            throw IllegalStateException("A crash asked for with -crashReportTest")
        }
    }
}

/**
 * The platform's side of Sentry: started with the iPhone app's options, each platform's own way. The JVM (tests, and
 * a desktop app later) sends nothing.
 */
internal expect object CrashReporter {
    fun start(dsn: String, release: String, debug: Boolean)

    fun close()

    fun enabled(): Boolean
}
