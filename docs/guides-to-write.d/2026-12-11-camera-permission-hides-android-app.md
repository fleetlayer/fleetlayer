## Asking for the camera hides an Android app from Chromebooks and tablets on Google Play

**What it is:** an app that adds `android.permission.CAMERA` (here, to scan a pairing QR code) is taken by Google Play
to require `android.hardware.camera`, the rear camera, even if the manifest marks `android.hardware.camera.any`
optional. The release review then says "This release no longer supports 409 devices": every car, most desktops and
Chromebooks, and a few percent of tablets and phones. Nothing fails at build time, and the app runs fine on the
emulator. `aapt2 dump badging` shows it as `uses-implied-feature: name='android.hardware.camera' reason='requested
android.permission.CAMERA permission'`.

**How it was solved:** declare both features optional in the manifest, `android.hardware.camera` and
`android.hardware.camera.any` with `android:required="false"`. The app then offers another way when there's no camera
(pasting the code). Check `aapt2 dump badging` on the release APK before each upload: a `uses-feature` that isn't
`-not-required` is a device filter.

**Where it lives now:** `apps/mobile/androidApp/src/main/AndroidManifest.xml`. It belongs in the phone-app guide's
Google Play section and in a guide on publishing an Android client.
