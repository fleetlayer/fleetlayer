package ai.fleetlayer.mobile.ui

import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.text.input.PlatformImeOptions

@OptIn(ExperimentalComposeUiApi::class)
internal actual val nativeTextInput: PlatformImeOptions? = PlatformImeOptions { usingNativeTextInput(true) }
