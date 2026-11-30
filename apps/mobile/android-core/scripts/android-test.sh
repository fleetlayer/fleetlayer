#!/usr/bin/env bash
# The facade's own Swift tests, then the same facade built for Linux, loaded through JNI by a Kotlin test on a JVM.
# Runs in the container (see docker/Dockerfile), from apps/mobile/android-core.
set -euo pipefail
jni=(-Xcc "-I$JAVA_HOME/include" -Xcc "-I$JAVA_HOME/include/linux")
swift test "${jni[@]}" 2>&1 | grep -v "swift-frontend\|^\[" | tail -40
swift build -c release --product FleetlayerCoreAndroid "${jni[@]}" 2>&1 | grep -v "swift-frontend\|^\[" | tail -40
lib=$(swift build -c release --show-bin-path "${jni[@]}")
ls -l "$lib/libFleetlayerCoreAndroid.so"
jars=$(ls /opt/jars/*.jar | tr '\n' ':')
mkdir -p out
# A jar left from an earlier run would hide a Kotlin file that no longer compiles.
rm -f out/facade-test.jar
began=$(date +%s)
kotlinc -nowarn -cp "$jars" kotlin/main kotlin/test -include-runtime -d out/facade-test.jar 2>&1 | grep -v '^warning' || true
echo "kotlinc: $(($(date +%s) - began))s"
# For running the same test on an Android device (scripts/android-device.sh): the libraries it needs, to be dexed.
mkdir -p out/jars && cp /opt/jars/*.jar out/jars/
java -Djava.library.path="$lib" -cp "out/facade-test.jar:$jars" dev.fleetlayer.core.FacadeTestKt "$@"
