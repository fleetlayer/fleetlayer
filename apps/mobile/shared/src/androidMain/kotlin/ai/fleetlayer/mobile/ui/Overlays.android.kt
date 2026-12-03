package ai.fleetlayer.mobile.ui

import androidx.compose.ui.window.PopupProperties

internal actual fun sheetWindow(): PopupProperties = PopupProperties(focusable = true, clippingEnabled = false)
