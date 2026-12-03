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
- **The made-up fleet:** until the app has a network transport, it always opens on a fake control plane
  (`shared/.../demo/Demo.kt`, a port of the iPhone app's). It takes the iPhone app's launch arguments for pictures:
  `-frozen` (the clock stops at 9:41 on 1 December 2026), `-plain`, `-two-fleets`, `-demoTheme dark`, `-place.tab 2`,
  `-demoSearch build` to open on a transcript search, and `-place.sessions planning-1@server` to open on a session's
  conversation (the made-up sessions are `planning`, `docs` (working, with a subagent), `deploy` (asking permission)
  and `review` (one that can't be typed into) on `server`, and the rest of the list). `-demoExtras` adds what the
  iPhone app's demo has no picture of: `onboarding-1@server` stops to ask a question, and `release-1@studio` is a
  finished conversation with an image, a notice and a thought. On iOS pass them to `xcrun simctl launch`; on Android as
  the activity's `args` extra (`adb shell am start -n ai.fleetlayer.mobile/.android.MainActivity --es args "-frozen -plain"`).
- Two things the build needs that aren't obvious: Compose resources (the icon font in `composeResources/`) need
  `androidResources { enable = true }` with the Android KMP library plugin, and `navigationevent-compose` must be a
  direct dependency, because only Compose's iOS variant brings it in.
