package ai.fleetlayer.mobile.app

/** The JVM (the tests) sends no crash reports. */
internal actual object CrashReporter {
    actual fun start(dsn: String, release: String, debug: Boolean) {}

    actual fun close() {}

    actual fun enabled(): Boolean = false
}
