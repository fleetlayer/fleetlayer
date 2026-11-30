# The mobile app's core on Android

The iPhone app's rules (the outbox, the timeline, how sessions are arranged, what a message says) live in a
Foundation-only Swift package, `../core`. This package builds that same code for Android, so an Android app shares
the rules instead of rewriting them in Kotlin.

## How it fits together

- `Sources/FleetlayerCoreFacade`: the core behind names that take and give JSON (`Facade.call`, `Facade.start`). Plain
  Swift with no JNI, tested with `swift test`.
- `Sources/FleetlayerCoreAndroid` and `Sources/CJNI`: four JNI functions (`call`, `start`, `answer`, `attach`).
  Everything crosses as UTF-8 bytes, so this layer doesn't change when the core does.
- `kotlin/main`: `FleetlayerCore`, the Kotlin class an app uses. The app gives it a function that sends an HTTP
  request (adding the device's token); the core decides the requests and reads the answers. The token never reaches
  Swift.
- `kotlin/test`: one test that loads the library and checks the rules through it, on a JVM or on Android.

## Building and testing

Everything builds on the build server, in a container (`docker/Dockerfile`) at the versions in `versions.env`:

```sh
scripts/on-dev android-test                    # the facade's Swift tests, then the Kotlin test on a JVM (CI runs this)
scripts/on-dev android-core [LINKING=static]   # the libraries for arm64-v8a and x86_64, with sizes
scripts/on-dev android-fetch                   # copy the output back to out/
```

To run the Kotlin test on an emulator or a phone attached to this machine (needs the Android SDK's platform-tools and
build-tools, and a JDK):

```sh
apps/mobile/android-core/scripts/android-device.sh [LINKING=static] [CHECKJNI=1]
```

## Versions

Swift, its SDK for Android and the NDK move together: the SDK must match the toolchain's version exactly, and each SDK
release names the NDK it was built against. Change them in `versions.env` only; `scripts/on-dev` and CI pass every
line of it to the container build.

## What an app ships

`out/<dynamic|static>/jniLibs/<ABI>/`. With `LINKING=static` that is two files (ours and `libc++_shared.so`); about
22 MB of download per ABI either way, nearly all of it ICU. Their licences are in `licenses/` and listed in the
repository's `NOTICE`; an app shows them on its licences screen.

## Crashes

A Swift trap (a force-unwrap, a failed precondition, an array index out of range) ends the whole app with SIGTRAP: it
isn't a Kotlin exception and can't be caught. So:

- The facade answers input it can't read with `{"error": …}`. Nothing an app passes in may reach a force-unwrap or a
  precondition, and `inputThatMakesNoSenseIsAnErrorNotACrash` feeds every method nonsense. Add to it with every new
  method.
- When one happens anyway, its message (`Fatal error: …` with the file and line) is in logcat under `SwiftRuntime` and
  in the tombstone's abort message, which an app can read at its next start (`ApplicationExitInfo`) and report.
- The shipped libraries are stripped, so the Swift frames of a crash are bare addresses. Keep each release's
  unstripped `libFleetlayerCoreAndroid.so`, and name the addresses with
  `scripts/on-dev android-core SYMBOLIZE=0x…,0x…`.
- `scripts/on-dev android-core CRASHTEST=1` builds in a `_trap` method, and `android-device.sh … trap` calls it, to
  see all of this on a device. Never ship that build.

## Not tested yet

Inside a real app (its sandbox, `System.loadLibrary` by name from the APK), a device with 16 KB pages (the libraries
are aligned for it), and a physical phone.
