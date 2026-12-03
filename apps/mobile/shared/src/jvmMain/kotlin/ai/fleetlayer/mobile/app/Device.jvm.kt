package ai.fleetlayer.mobile.app

internal actual fun deviceName(): String = System.getProperty("os.name") ?: "Computer"
