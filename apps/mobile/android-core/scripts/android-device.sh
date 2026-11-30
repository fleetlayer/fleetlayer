#!/usr/bin/env bash
# Runs the Kotlin test (kotlin/test/FacadeTest.kt) on a connected Android device or emulator, under ART, against the
# Android build of the library. Runs on the machine the device is attached to, after
# `scripts/on-dev android-core [LINKING=static]`, `scripts/on-dev android-test` and `scripts/on-dev android-fetch`.
# No app is installed: the test is dexed and run with app_process from /data/local/tmp, as the shell user.
#   scripts/android-device.sh [LINKING=static] [CHECKJNI=1] [trap]
# Needs the Android SDK's platform-tools and build-tools ($ANDROID_HOME, default ~/Library/Android/sdk) and a JDK.
set -euo pipefail
cd "$(dirname "$0")/.."
linking=dynamic checkjni=0 args=()
for arg in "$@"; do
  case $arg in LINKING=*) linking=${arg#*=} ;; CHECKJNI=*) checkjni=${arg#*=} ;; *) args+=("$arg") ;; esac
done
sdk=${ANDROID_HOME:-$HOME/Library/Android/sdk}
adb=$sdk/platform-tools/adb
tools=$(ls -d "$sdk"/build-tools/* | tail -1)
platform=$(ls -d "$sdk"/platforms/android-* | tail -1)
abi=$("$adb" shell getprop ro.product.cpu.abi | tr -d '\r')
libs=out/$linking/jniLibs/$abi
[ -d "$libs" ] || { echo "no $libs: build it and run scripts/on-dev android-fetch"; exit 1; }

mkdir -p out/dex
"$tools/d8" --min-api 28 --lib "$platform/android.jar" --output out/dex/facade-test.zip out/facade-test.jar out/jars/*.jar \
  > out/dex/d8.log 2>&1 || { cat out/dex/d8.log; exit 1; }  # d8 older than the Kotlin compiler warns at length
dir=/data/local/tmp/fleetlayer-core
"$adb" shell "rm -rf $dir && mkdir -p $dir/lib"
"$adb" push out/dex/facade-test.zip $dir/ >/dev/null
"$adb" push "$libs"/. $dir/lib/ >/dev/null
flags=()
[ "$checkjni" = 1 ] && flags+=(-Xcheck:jni)
echo "$abi, Android API $("$adb" shell getprop ro.build.version.sdk | tr -d '\r'), $linking Swift runtime, CheckJNI $checkjni"
"$adb" shell "CLASSPATH=$dir/facade-test.zip LD_LIBRARY_PATH=$dir/lib app_process ${flags[*]:-} \
  -Dfleetlayer.core.library=$dir/lib/libFleetlayerCoreAndroid.so / dev.fleetlayer.core.FacadeTestKt ${args[*]:-}"
