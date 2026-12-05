package ai.fleetlayer.mobile.ui

import androidx.compose.ui.text.input.PlatformImeOptions

/**
 * The platform's own text editing for a field, where Compose offers it: on iOS, the system's selection, magnifier and
 * double-tap-and-drag (Compose's own version of them didn't select well). Null where the platform's is already used.
 */
internal expect val nativeTextInput: PlatformImeOptions?
