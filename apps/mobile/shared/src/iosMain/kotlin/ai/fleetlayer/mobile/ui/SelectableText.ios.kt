package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.viewinterop.UIKitInteropInteractionMode
import androidx.compose.ui.viewinterop.UIKitInteropProperties
import androidx.compose.ui.viewinterop.UIKitView
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.readValue
import platform.CoreGraphics.CGRectZero
import platform.Foundation.setValue
import platform.UIKit.UIColor
import platform.UIKit.UIEdgeInsetsMake
import platform.UIKit.UIFont
import platform.UIKit.UIFontTextStyleBody
import platform.UIKit.UITextView

@Suppress("DEPRECATION") // LocalClipboardManager, as the rest of the app uses it; LocalClipboard's suspend API isn't needed for text.
@Composable
internal actual fun SelectableText(text: String, content: @Composable () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    var selecting by remember { mutableStateOf(false) }
    val clipboard = LocalClipboardManager.current
    val haptics = LocalHapticFeedback.current
    Box(
        Modifier.pointerInput(Unit) {
            detectTapGestures(onLongPress = {
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                menu = true
            })
        },
    ) {
        content()
        if (menu) {
            Menu(
                listOf(
                    MenuItem("Copy") { clipboard.setText(AnnotatedString(text)) },
                    MenuItem("Select Text") { selecting = true },
                ),
                dismiss = { menu = false },
                place = MenuPlace.BELOW,
            )
        }
    }
    if (selecting) {
        Sheet("Select Text", fraction = 1f, dismiss = { selecting = false }) {
            ReadOnlyText(text, Modifier.fillMaxSize())
        }
    }
}

/** The message in iOS's own read-only text view: its selection, handles, magnifier, auto-scroll and edit menu. */
@OptIn(ExperimentalForeignApi::class, ExperimentalComposeUiApi::class)
@Composable
private fun ReadOnlyText(text: String, modifier: Modifier) {
    val label = colours.label
    val accent = colours.accent
    UIKitView(
        factory = {
            UITextView(frame = CGRectZero.readValue(), textContainer = null).apply {
                setEditable(false)
                setSelectable(true)
                font = UIFont.preferredFontForTextStyle(UIFontTextStyleBody)
                adjustsFontForContentSizeCategory = true
                backgroundColor = UIColor.clearColor
                textContainerInset = UIEdgeInsetsMake(12.0, 20.0, 40.0, 20.0)
                alwaysBounceVertical = true
                // What the UI tests find it by (see MessageField.ios.kt for why it's set this way).
                setValue("Selectable message", forKey = "accessibilityIdentifier")
            }
        },
        modifier = modifier,
        update = { view ->
            if (view.text != text) view.text = text
            view.textColor = label.ui()
            view.tintColor = accent.ui()
        },
        properties = UIKitInteropProperties(
            interactionMode = UIKitInteropInteractionMode.NonCooperative,
            isNativeAccessibilityEnabled = true,
            placedAsOverlay = true,
        ),
    )
}
