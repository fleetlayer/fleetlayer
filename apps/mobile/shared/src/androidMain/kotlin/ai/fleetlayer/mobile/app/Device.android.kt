package ai.fleetlayer.mobile.app

import android.os.Build

/** The model's name ("Pixel 9"): the name the person gave the phone needs a permission an app shouldn't ask for. */
internal actual fun deviceName(): String = Build.MODEL ?: "Android phone"
