package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable

/**
 * A message's text, which a person can copy or select part of (sc-10159). `text` is what Copy takes and what Select Text
 * shows; `content` draws it in the chat. On Android Compose's own selection, in place. On iOS, where Compose's
 * re-implementation of selection doesn't behave as iOS does (a press-and-drag scrolls the chat, no auto-scroll at the
 * edge, a tap clears the selection instead of offering Copy), a long press offers Copy and Select Text; Select Text
 * opens the message in iOS's own text view (`SelectableText.ios.kt`), as the ChatGPT and Claude apps do.
 */
@Composable
internal expect fun SelectableText(text: String, content: @Composable () -> Unit)
