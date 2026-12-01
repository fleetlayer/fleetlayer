#!/usr/bin/env bash
# Builds the Android app's debug APK. Runs in the container (see ../android-core/docker/Dockerfile, stage `app`), from
# apps/mobile/android. The core's libraries are built first when they aren't there.
set -euo pipefail
[ -d ../android-core/out/static/jniLibs/arm64-v8a ] || (cd ../android-core && scripts/android-core.sh LINKING=static | tail -5)
# Gradle's downloads and caches stay in the checkout's copy on the build host (gitignored), not in the container.
export GRADLE_USER_HOME=$PWD/.gradle-home
gradle --no-daemon --console=plain -q assembleDebug "$@"
mkdir -p out
cp app/build/outputs/apk/debug/app-debug.apk out/fleetlayer-debug.apk
ls -l out/fleetlayer-debug.apk
