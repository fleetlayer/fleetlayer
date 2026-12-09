package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier

@Composable
internal actual fun MessageField(text: String, change: (String) -> Unit, modifier: Modifier, hint: String, diverts: (String, String) -> Boolean, bare: Boolean) = ComposeMessageField(text, change, modifier, hint, bare)
