#!/usr/bin/env bash
# The Kotlin Multiplatform build's JVM and Android parts, in the container (../docker/Dockerfile), from apps/mobile:
#   kmp.sh test      the shared tests on the JVM and Android's host
#   kmp.sh android   the Android app's debug APK, left in out/fleetlayer-kmp-debug.apk
#   kmp.sh release   the Android app's release for Google Play, unsigned: out/fleetlayer-release-unsigned.{aab,apk}
#   kmp.sh screenshots   the Android app's screens from its made-up fleet, drawn on the JVM (androidApp's
#                        ScreenshotsTest), left in out/screenshots/<screen>-<light|dark>.png
#   kmp.sh <tasks>   any other Gradle tasks
set -euo pipefail
# Gradle's downloads and caches stay in the checkout's copy on the build host (gitignored), not in the container,
# and so does the debug signing key, or each build is signed by a new one and won't install over the last.
export GRADLE_USER_HOME=$PWD/.gradle-home
export ANDROID_USER_HOME=$PWD/.gradle-home/android
# The Kotlin compiler's daemon is a second JVM, which by default takes Gradle's own heap again (-Xmx4g in
# gradle.properties): two of those don't fit the container's memory (scripts/on-dev, --memory 8g), and the kernel
# kills Gradle with signal 9 ("Gradle build daemon disappeared unexpectedly"). So the compiler gets 2g here.
gradle() { ./gradlew --console=plain --no-daemon -Pkotlin.daemon.jvmargs=-Xmx2g "$@"; }
case "${1:-test}" in
  test) shift || true; gradle :shared:jvmTest :shared:testAndroidHostTest "$@" ;;
  android) shift
    gradle :androidApp:assembleDebug "$@"
    mkdir -p out
    cp androidApp/build/outputs/apk/debug/androidApp-debug.apk out/fleetlayer-kmp-debug.apk
    ls -l out/fleetlayer-kmp-debug.apk ;;
  # The release for Google Play, unsigned: the bundle and an APK of the same build to try on an emulator first.
  # SENTRY_DSN (passed in by scripts/on-dev) is what lets its crash reports reach Sentry.
  release) shift
    gradle :androidApp:bundleRelease :androidApp:assembleRelease "$@"
    mkdir -p out
    cp androidApp/build/outputs/bundle/release/androidApp-release.aab out/fleetlayer-release-unsigned.aab
    cp androidApp/build/outputs/apk/release/androidApp-release-unsigned.apk out/fleetlayer-release-unsigned.apk
    ls -l out/fleetlayer-release-unsigned.* ;;
  screenshots) shift
    rm -rf out/screenshots
    mkdir -p out/screenshots
    SHOTS=$PWD/out/screenshots gradle :androidApp:testDebugUnitTest --tests '*ScreenshotsTest*' "$@"
    ls out/screenshots ;;
  *) gradle "$@" ;;
esac
