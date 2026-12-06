package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.Composable

/**
 * A long press starts a selection in place, with its handles and iOS's edit menu (Copy, Select All), as in every iOS
 * app (sc-10515: Nathan didn't want the Copy / Select Text menu this used to show, or the sheet it opened).
 */
@Composable
internal actual fun SelectableText(text: String, content: @Composable () -> Unit) = SelectionContainer { content() }
