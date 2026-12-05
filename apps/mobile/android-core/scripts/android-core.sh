#!/usr/bin/env bash
# Cross-compiles the facade for Android and gathers what an app would ship under out/jniLibs/<ABI>/, with sizes.
# Runs in the container (see docker/Dockerfile), from apps/mobile/android-core.
# Arguments:
#   ANDROID_API=23   the lowest Android API level to build for (default 28)
#   LINKING=static   the Swift runtime linked into our library (default `dynamic`: as its own .so files)
#   CRASHTEST=1      with the facade's `_trap` method, for seeing what a crash inside Swift looks like on a device
#       (scripts/android-device.sh … trap). Never for a build that ships.
#   SYMBOLIZE=0xe97b4,0x6b114   also name these addresses of the arm64 library (the `pc` values of a crash report's
#       frames in libFleetlayerCoreAndroid.so), from the copy that still has its debug information
set -euo pipefail
# shellcheck disable=SC2163 # each argument is NAME=value: export it as written
for arg in "$@"; do case $arg in ANDROID_API=* | LINKING=* | CRASHTEST=* | SYMBOLIZE=*) export "$arg" ;; *) echo "unknown argument $arg"; exit 2 ;; esac; done
sdk=$(swift sdk list | grep -m1 android)
api=${ANDROID_API:-28}
linking=${LINKING:-dynamic}
ndk=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64
flags=()
[ "$linking" = static ] && flags+=(--static-swift-stdlib)
[ "${CRASHTEST:-0}" = 1 ] && flags+=(-Xswiftc -DFLEETLAYER_CRASH_TEST)
swift --version 2>&1 | head -1
echo "SDK $sdk, NDK $(sed -n 's/Pkg.Revision = //p' "$ANDROID_NDK_HOME/source.properties"), API $api, $linking Swift runtime"

for pair in aarch64:arm64-v8a x86_64:x86_64; do
  arch=${pair%%:*} abi=${pair##*:}
  triple=$arch-unknown-linux-android$api
  scratch=.build/android-$linking
  began=$(date +%s)
  swift build -c release --swift-sdk "$sdk" --triple "$triple" --scratch-path "$scratch" \
    --product FleetlayerCoreAndroid "${flags[@]}" 2>&1 | grep -v "swift-frontend\|^\[" | tail -30
  echo "== $abi: built in $(($(date +%s) - began))s"
  out=out/$linking/jniLibs/$abi
  rm -rf "$out" && mkdir -p "$out"
  bin=$(swift build -c release --swift-sdk "$sdk" --triple "$triple" --scratch-path "$scratch" "${flags[@]}" --show-bin-path)
  cp "$bin/libFleetlayerCoreAndroid.so" "$out/"
  # Every library ours needs that Android doesn't have itself: the Swift runtime's from the SDK, libc++ from the NDK.
  runtime=$(ls -d ~/.swiftpm/swift-sdks/*android*/swift-android/swift-resources/usr/lib/swift-$arch/android | head -1)
  [ -n "$runtime" ] || { echo "the SDK's runtime libraries for $arch weren't found"; exit 1; }
  todo=("$out/libFleetlayerCoreAndroid.so")
  while [ ${#todo[@]} -gt 0 ]; do
    lib=${todo[0]}; todo=("${todo[@]:1}")
    for need in $("$ndk/bin/llvm-readelf" -d "$lib" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p'); do
      [ -e "$out/$need" ] && continue
      from=$(ls "$runtime/$need" "$ndk/sysroot/usr/lib/$arch-linux-android/$need" 2>/dev/null | head -1 || true)
      # libc, libm, libdl, liblog and the like are the system's.
      [ -n "$from" ] || continue
      case $need in libc.so | libm.so | libdl.so | liblog.so | libandroid.so | libz.so) continue ;; esac
      cp "$from" "$out/$need"; todo+=("$out/$need")
    done
  done
  if [ -n "${SYMBOLIZE:-}" ] && [ "$abi" = arm64-v8a ]; then
    echo "-- $SYMBOLIZE in libFleetlayerCoreAndroid.so"
    "$ndk/bin/llvm-symbolizer" --obj="$bin/libFleetlayerCoreAndroid.so" --demangle --pretty-print ${SYMBOLIZE//,/ } | swift demangle --simplified
  fi
  "$ndk/bin/llvm-strip" --strip-unneeded "$out"/*.so
  echo "-- shipped libraries (stripped bytes, then deflated as an APK would store them compressed)"
  total=0 packed=0
  for lib in "$out"/*.so; do
    size=$(stat -c %s "$lib"); small=$(gzip -9 -c "$lib" | wc -c)
    total=$((total + size)); packed=$((packed + small))
    printf '%12d %12d  %s\n' "$size" "$small" "$(basename "$lib")"
  done
  printf '%12d %12d  total (%s)\n' "$total" "$packed" "$abi"
  echo "-- JNI symbols"
  "$ndk/bin/llvm-nm" -D --defined-only "$out/libFleetlayerCoreAndroid.so" | grep ' T Java_' || { echo "no JNI symbols"; exit 1; }
  echo "-- LOAD segment alignment (0x4000 or more is 16 KB page ready)"
  for lib in "$out"/*.so; do
    printf '%s %s\n' "$("$ndk/bin/llvm-readelf" -lW "$lib" | awk '$1 == "LOAD" { print $NF }' | sort -u | tr '\n' ' ')" "$(basename "$lib")"
  done
done
