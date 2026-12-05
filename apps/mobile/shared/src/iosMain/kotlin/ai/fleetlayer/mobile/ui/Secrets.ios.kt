package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import platform.Foundation.NSDate
import platform.Foundation.dateWithTimeIntervalSinceNow
import platform.UIKit.UIPasteboard
import platform.UIKit.UIPasteboardOptionExpirationDate
import platform.UIKit.UIPasteboardOptionLocalOnly

/** This iPhone only (never Universal Clipboard to a Mac where agents run), and gone after two minutes. */
@Composable
internal actual fun rememberSecretCopier(): (String) -> Unit = remember {
    { text: String ->
        UIPasteboard.generalPasteboard.setItems(
            listOf(mapOf<Any?, Any?>("public.utf8-plain-text" to text)),
            mapOf<Any?, Any?>(
                UIPasteboardOptionLocalOnly to true,
                UIPasteboardOptionExpirationDate to NSDate.dateWithTimeIntervalSinceNow(120.0),
            ),
        )
    }
}

/** iOS can't stop a screenshot; the kit's sheet asks before it closes instead. */
@Composable
internal actual fun HideFromScreenshots() {}
