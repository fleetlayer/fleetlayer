package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.Composable

@Composable
internal actual fun SelectableText(text: String, content: @Composable () -> Unit) = SelectionContainer { content() }
