package ai.fleetlayer.mobile.ui

import platform.UIKit.UIAccessibilityIsReduceMotionEnabled

internal actual fun reduceMotion(): Boolean = UIAccessibilityIsReduceMotionEnabled()
