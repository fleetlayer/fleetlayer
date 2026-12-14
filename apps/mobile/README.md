# The phone app

Fleetlayer's phone app is one Kotlin Multiplatform project with shared Compose Multiplatform screens, for iOS and
Android alike (sc-9048). Since 0.2.0 it's the app in the App Store; the older apps beside it are kept until they're
removed.

| Folder | What it is |
| --- | --- |
| `shared/` | The Kotlin Multiplatform module: the core and every screen, for Android, iOS and the JVM. |
| `androidApp/` | Android's host: an activity that shows the shared app. |
| `iosApp/` | iOS's host: an Xcode project (`xcodegen generate` there) whose build compiles `shared` into `Shared.framework`. The App Store build (bundle ID `ai.fleetlayer.app`, passed as `APP_ID`; `ai.fleetlayer.app.next` by default). |
| `ios/`, `core/` | The older SwiftUI iPhone app and its Swift core, no longer the one in the App Store. |
| `android/`, `android-core/` | The first Android app, on the Swift core compiled for Android. |

## Building

- **Shared tests and the Android APK** run on the build server: `scripts/on-dev kmp test` (the default) and
  `scripts/on-dev kmp android` (the APK comes back to `out/fleetlayer-kmp-debug.apk`). Versions: `kmp-versions.env`
  for the toolchain, `gradle/libs.versions.toml` for the libraries.
- **iOS** builds on a Mac with Xcode and a JDK 17 or later: `cd iosApp && xcodegen generate`, then build the
  `Fleetlayer` scheme. Its build phase runs Gradle for the framework; set `JAVA_HOME` if `/usr/libexec/java_home`
  doesn't find the JDK. `./gradlew :shared:iosSimulatorArm64Test` runs the shared tests on the simulator.
- CI: `.github/workflows/mobile.yml`.
- **Screenshots** of the Android app (fleetlayer.ai/screenshots' Android tab): `scripts/on-dev kmp screenshots` draws
  them on the JVM with Robolectric (`androidApp/src/test/.../ScreenshotsTest.kt`, the made-up fleet with `-demo
  -frozen`) and copies them back to `out/screenshots/`; CI sends them to VisualCI (`android-screenshots.yml`).
- **The real thing and the made-up fleet** (`shared/.../Launch.kt` picks at launch): normally the app talks to fleets
  over the network (Ktor's client: URLSession on iOS, OkHttp on Android) and keeps what the iPhone app keeps, laid out
  as it lays it out (`app/FileStores.kt`): JSON files in Application Support on iOS (the app's files folder on Android),
  `settings.json` and `accounts.json` for the phone, `outbox.json`, `drafts.json`, `t-….json` and the rest per fleet
  (`f<id>-` before each name but the first fleet's), pictures in `<scope>outgoing/` and `icon-pictures/`, conversation
  images in Caches' `images/`, and the last fleet shown and the crash-report switch in `UserDefaults` (a
  `preferences.json` on Android). "Look around a demo fleet" on the sign-in screen is answered inside the app.
- **Secrets, keys and prompts** (`Phone` in `app/Disk.kt`, made by `Phone.ios.kt` and `Phone.android.kt`): device
  tokens in the Keychain as the iPhone app keeps them (service `ai.fleetlayer.mobile.device-token`, account the fleet's
  token name; `Keychain.ios.kt`), on Android in `device-tokens.sealed`, sealed by an AES-GCM key in the Android Keystore
  (`Keystore.android.kt`). Approver keys in the Secure Enclave with the iPhone app's tags and access control
  (`SecureEnclave.ios.kt`), on Android in StrongBox or the TEE behind a strong biometric for every signature,
  through `BiometricPrompt` with a `CryptoObject`; the rules (never a key that skips the person, never a fallback, a
  refusal with its reason) are `HardwareSigner`'s, the same on both (`app/ApproverKeys.kt`). A simulator has no Secure
  Enclave, so it refuses to set up approving and says why. Signing in uses `ASWebAuthenticationSession` (Safari's
  cookies, as the iPhone app) and Custom Tabs, which come back to `MainActivity` through its
  `ai.fleetlayer.mobile` intent filter; the lock is `LAContext` and `BiometricPrompt` with the screen lock. The
  made-up fleets keep no token and make no key. A chat share still can't ask for the passkey again
  (`PasskeyAgain.NOT_YET`, nothing is sent): the sign-in service's `/login` doesn't send a phone back yet.
- **Crash reports:** Sentry's Kotlin Multiplatform SDK, set up as the iPhone app's `CrashReports.swift`
  (`app/CrashReports*.kt`). The DSN comes from `SENTRY_DSN` when the build is made (iOS: the `SENTRY_DSN` build setting,
  read from Info.plist's `SentryDSN`; Android: the manifest placeholder in `androidApp/build.gradle.kts`); empty, which
  every build from the repository is, sends nothing. The iOS host links sentry-cocoa 9.35.0, the version the SDK is
  built against; the shared tests' iOS executables get the same version's framework from `fetchSentryCocoa`.
- **The made-up fleet:** a debug build launched with `-demo` opens on a fake control plane
  (`shared/.../demo/Demo.kt`, a port of the iPhone app's) and keeps nothing on the phone. With `-demo` it takes the
  iPhone app's launch arguments for pictures: `-frozen` (the clock stops at 9:41 on 1 December 2026), `-plain`, `-two-fleets`, `-demoTheme dark`, `-place.tab 2`,
  `-demoSearch build` to open on a transcript search, and `-place.sessions planning-1@server` to open on a session's
  conversation (the made-up sessions are `planning`, `docs` (working, with a subagent), `deploy` (asking permission)
  and `review` (one that can't be typed into) on `server`, and the rest of the list). `-demoExtras` adds what the
  iPhone app's demo has no picture of: `onboarding-1@server` stops to ask a question, `release-1@studio` is a
  finished conversation with an image, a file sent with a message, a notice and a thought, `pairing-1@dana-laptop` is shared with Sam by `dana`,
  and with `-demoApprover` a third request (`ap_3`, a sensitive tool's) carries words the agent wrote. `-fresh` opens as just installed, on the sign-in screen
  (only the made-up fleets answer: "Look around a demo fleet", or the device token `demo` at their address);
  `-demoLocked` puts the lock screen over the app, its prompt always cancelled; `-demoApprover` sets the phone up to
  approve, so Needs you lists its two made-up requests beside the questions and steps; `-demoPresence away` (or `desk`) says where the person is, so the steps that need a desk fold away or not. `-demoPage <page>` opens on a screen reached by
  taps: `marks`, `mark.working`, `icons`, `rule`, `approver`, `addfleet` and `outside` (Outside agents; `outside.none`
  with none, `outside.key` with a key just made, `outside.answers` for Kiwi's page) under Settings; `icon` (the planning
  session's icon), `view`, `view.custom`, `groups` (the Custom grouping with one group) and `new` (New Session) over
  Sessions; `ap_1`, `ap_2` and `ap_3` (a request, with `-demoApprover`); `share` (the Share sheet over the conversation `-place.sessions`
  opens); and with `-fresh`, `signin.service` and `signin.token`. With `-demo` the phone's keys, keychain, sign-in
  sheet and lock are stand-ins (`DemoSigner`, `MemoryTokens`, `DemoSignIn`, `OpenLock`) that sign and keep nothing
  real. On iOS pass them to `xcrun simctl launch`; on Android as
  the activity's `args` extra (`adb shell am start -n ai.fleetlayer.mobile/.android.MainActivity --es args "-demo -frozen -plain"`).
- Two things the build needs that aren't obvious: Compose resources (the icon font in `composeResources/`) need
  `androidResources { enable = true }` with the Android KMP library plugin, and `navigationevent-compose` must be a
  direct dependency, because only Compose's iOS variant brings it in.
