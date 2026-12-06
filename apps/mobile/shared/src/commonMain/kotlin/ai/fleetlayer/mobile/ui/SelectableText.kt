package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable

/**
 * A message's text, which a person can select part of and copy (sc-10159, sc-10515). `content` draws it; a long press
 * starts a selection in place with Compose's own selection, its handles and the platform's edit menu, as every app
 * does on Android and iOS. `text` is the message's words as written.
 */
@Composable
internal expect fun SelectableText(text: String, content: @Composable () -> Unit)
