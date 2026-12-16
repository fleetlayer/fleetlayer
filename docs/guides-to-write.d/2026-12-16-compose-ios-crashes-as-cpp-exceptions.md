## A Compose Multiplatform crash on iOS reaches Sentry as a bare "C++ Exception"

**What it is:** an uncaught Kotlin exception in a Compose Multiplatform app on iOS shows up in Sentry as "C++ Exception"
(SIGABRT, mechanism `cpp_exception`), with no Kotlin type or message. Symbolicated, the stack stops at
`ExceptionObjHolder::Throw` under Compose's `BaseComposeScene.measureAndLayout` (`trace()`'s `finally` rethrowing), so
it never shows which composable threw. Kotlin/Native throws its exceptions as C++ exceptions underneath, and
sentry-cocoa's C++ exception monitor gets there before Sentry's Kotlin hook. Sentry also groups the same crash into
separate issues while the frames aren't symbolicated, so it looks rarer than it is.

**How it was solved:** sentry-kotlin-multiplatform has an option for this (`enableUnhandledCppExceptionMonitoring =
false`, recommended for Compose in its 0.2x changelog), but only `Sentry.init` reads it. An app that starts with
`Sentry.initWithPlatformOptions`, to set sentry-cocoa's own options, keeps the C++ monitor on. After starting, turn it
off with the same call the SDK makes:
`sentrycrash_setMonitoring(sentrycrashcm_getActiveMonitors() and SentryCrashMonitorTypeCPPException.inv())`, from the
SDK's `Internal.Sentry` cinterop. A C++ exception in C++ code (Skia) still crashes the app and is still reported, by
the signal monitor, without its C++ type.

The second half is symbols. A build's dSYMs must reach Sentry before its DerivedData is cleaned, or the report can only
be read by rebuilding the same commit with the same configuration, checking that `__TEXT` is the same size, and running
`atos -l <image load address>` on the event's raw addresses (from the event's JSON). Send them from a last build phase
that runs for every build (`sentry-cli debug-files upload "$DWARF_DSYM_FOLDER_PATH"`, with the phase's environment kept
out of the log), not only from the App Store script.

**Where it lives now:** `apps/mobile/shared/src/iosMain/.../CrashReports.ios.kt` (`reportKotlinExceptionsAsKotlin`),
`apps/mobile/iosApp/project.yml` (the "Send debug symbols to Sentry" phase), and `docs/guides/phone-app.md` ("Crash
reports"). It belongs in a guide on crash reporting for a Kotlin Multiplatform phone app.
