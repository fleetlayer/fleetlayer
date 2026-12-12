## A Compose Multiplatform iPhone app opens with blank text after a silent push started it

**What it is:** an app whose screens are Compose Multiplatform, hosted in a SwiftUI `WindowGroup`, and which takes
silent pushes (`UIBackgroundModes: remote-notification`). When the app isn't running (after an update, or after iOS
ended it), a silent push starts it in the background. SwiftUI still builds the window's content there, so Compose
creates its Metal layer and draws its first frames while iOS refuses GPU work from the background. When the person
opens the app, every word is missing and icon-font glyphs are solid squares. Vector shapes look fine. Nothing crashes
and nothing reaches the crash reporter. Closing and reopening the app fixes it.

**How it was solved:** the `WindowGroup` shows a plain view in the launch screen's colour (`systemBackground` for a
generated launch screen) until `scenePhase` is first `.active`, and only then makes the Compose view controller
(`.onChange(of: scenePhase, initial: true)`). `onOpenURL` sits on the outer view, so a link that launched the app still
arrives.

**Where it lives now:** apps/mobile/iosApp/iosApp/FleetlayerApp.swift. It belongs in a guide to building the phone app
(Compose Multiplatform on iOS: background launches, push and extensions).
