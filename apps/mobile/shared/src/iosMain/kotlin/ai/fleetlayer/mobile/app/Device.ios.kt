package ai.fleetlayer.mobile.app

import platform.UIKit.UIDevice

internal actual fun deviceName(): String = UIDevice.currentDevice.name
