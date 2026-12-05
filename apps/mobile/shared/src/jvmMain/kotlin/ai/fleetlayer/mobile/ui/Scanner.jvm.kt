package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier

/** No camera to read codes with here: the code is pasted. */
@Composable
internal actual fun canScanCodes(): Boolean = false

@Composable
internal actual fun CodeScanner(found: (String) -> Unit, refused: () -> Unit, modifier: Modifier) {}
