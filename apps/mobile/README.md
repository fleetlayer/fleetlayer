# The phone app

Fleetlayer's phone app is moving to one Kotlin Multiplatform project with shared Compose Multiplatform screens, for
iOS and Android alike (sc-9048). Until it's at parity, the apps people use are the older ones beside it.

| Folder | What it is |
| --- | --- |
| `shared/` | The Kotlin Multiplatform module: the core and every screen, for Android, iOS and the JVM. |
| `androidApp/` | Android's host: an activity that shows the shared app. |
| `iosApp/` | iOS's host: an Xcode project (`xcodegen generate` there) whose build compiles `shared` into `Shared.framework`. Bundle ID `ai.fleetlayer.app.next` until it replaces `ios/`. |
| `ios/`, `core/` | The SwiftUI iPhone app and its Swift core, the one in the App Store. |
| `android/`, `android-core/` | The first Android app, on the Swift core compiled for Android. |

## Building

- **Shared tests and the Android APK** run on the build server: `scripts/on-dev kmp test` (the default) and
  `scripts/on-dev kmp android` (the APK comes back to `out/fleetlayer-kmp-debug.apk`). Versions: `kmp-versions.env`
  for the toolchain, `gradle/libs.versions.toml` for the libraries.
- **iOS** builds on a Mac with Xcode and a JDK 17 or later: `cd iosApp && xcodegen generate`, then build the
  `Fleetlayer` scheme. Its build phase runs Gradle for the framework; set `JAVA_HOME` if `/usr/libexec/java_home`
  doesn't find the JDK. `./gradlew :shared:iosSimulatorArm64Test` runs the shared tests on the simulator.
- CI: `.github/workflows/mobile.yml`.
