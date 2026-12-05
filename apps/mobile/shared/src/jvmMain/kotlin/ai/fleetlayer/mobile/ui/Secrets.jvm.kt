package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable

/** The JVM build (tests, pictures) copies nothing. */
@Composable
internal actual fun rememberSecretCopier(): (String) -> Unit = {}

@Composable
internal actual fun HideFromScreenshots() {}
