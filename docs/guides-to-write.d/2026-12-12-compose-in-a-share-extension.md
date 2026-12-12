## Compose Multiplatform in an iOS share extension: too big for its 120 MB

**What it is:** an iOS share extension gets about 120 MB. A Compose Multiplatform screen in one, showing a single
screenshot, measured 76 MB once drawn and peaked at 111-116 MB while the picture loaded. iOS kills the extension at the
limit with a jetsam event and no crash report, so the sheet just closes. Lowering Skia's caches
(`org.jetbrains.skia.Graphics`) changed nothing, since they held almost nothing: the cost is Compose, Metal and the
drawing surfaces.

**How it was solved:** draw the extension's screen in SwiftUI and keep the logic shared. A Kotlin class holds what the
screen says and allows (titles, button states, notices, the list), and both Android's Compose screen and the SwiftUI
one draw from it. A small iOS bridge sends SwiftUI one plain data class each time the state changes, through
`snapshotFlow`. Without a Compose screen, nothing sends Compose's snapshot apply notifications, so the bridge registers
a global write observer that calls `Snapshot.sendApplyNotifications()` on the main thread. Without it, `snapshotFlow`
never emits. Draw thumbnails with `CGImageSourceCreateThumbnailAtIndex` at 400 pixels, never a full decode. Screenshot
both screens from the same made-up data (a launch argument opens the share screen in the app) and compare them in
VisualCI.

**Where it lives now:** apps/mobile/iosApp/iosShare/ShareSheetView.swift, apps/mobile/shared/src/iosMain/.../ShareSheet.kt,
apps/mobile/shared/src/commonMain/.../ui/ShareInPage.kt, and docs/guides/phone-app.md ("The iPhone draws the share sheet
in SwiftUI"). It belongs in a guide to building a share extension with Kotlin Multiplatform.
