package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import kotlinx.cinterop.ExperimentalForeignApi
import platform.Foundation.NSDate
import platform.Foundation.NSNotificationCenter
import platform.Foundation.NSOperationQueue
import platform.Foundation.dateWithTimeIntervalSinceNow
import platform.UIKit.UIActivityTypeAirDrop
import platform.UIKit.UIActivityTypeCopyToPasteboard
import platform.UIKit.UIActivityViewController
import platform.UIKit.UIApplication
import platform.UIKit.UIApplicationDidBecomeActiveNotification
import platform.UIKit.UIApplicationWillResignActiveNotification
import platform.UIKit.UIApplicationDidEnterBackgroundNotification
import platform.UIKit.UIColor
import platform.UIKit.UIView
import platform.UIKit.UIViewAutoresizingFlexibleHeight
import platform.UIKit.UIViewAutoresizingFlexibleWidth
import platform.UIKit.systemBackgroundColor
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

/** The share sheet, with AirDrop and the shared clipboard left out: a password manager or Files on this iPhone. */
@Composable
internal actual fun rememberSecretSharer(): (String) -> Unit = remember {
    { text: String ->
        presenter()?.let { top ->
            val sheet = UIActivityViewController(activityItems = listOf(text), applicationActivities = null)
            sheet.excludedActivityTypes = listOf(UIActivityTypeAirDrop, UIActivityTypeCopyToPasteboard)
            top.presentViewController(sheet, animated = true, completion = null)
        }
    }
}

/**
 * iOS can't stop a screenshot (the kit's sheet asks before it closes instead), but it can keep the kit out of the app
 * switcher's picture: while this is shown, the window is covered as the app leaves the foreground.
 */
@OptIn(ExperimentalForeignApi::class)
@Composable
internal actual fun HideFromScreenshots() {
    DisposableEffect(Unit) {
        val center = NSNotificationCenter.defaultCenter
        var cover: UIView? = null
        fun hide() {
            @Suppress("DEPRECATION")
            val window = UIApplication.sharedApplication.keyWindow
            if (window != null && cover == null) {
                cover = UIView(frame = window.bounds).apply {
                    backgroundColor = UIColor.systemBackgroundColor
                    autoresizingMask = UIViewAutoresizingFlexibleWidth or UIViewAutoresizingFlexibleHeight
                    window.addSubview(this)
                }
            }
        }
        // The app's own Face ID prompt makes it inactive too: covering the window then blacked the whole screen out
        // behind the prompt (sc-10610). It's covered as it goes to the background whatever is asked.
        val leaving = center.addObserverForName(UIApplicationWillResignActiveNotification, null, NSOperationQueue.mainQueue) { _ ->
            if (!OwnPrompt.showing) hide()
        }
        val gone = center.addObserverForName(UIApplicationDidEnterBackgroundNotification, null, NSOperationQueue.mainQueue) { _ -> hide() }
        val back = center.addObserverForName(UIApplicationDidBecomeActiveNotification, null, NSOperationQueue.mainQueue) { _ ->
            cover?.removeFromSuperview()
            cover = null
        }
        onDispose {
            center.removeObserver(leaving)
            center.removeObserver(gone)
            center.removeObserver(back)
            cover?.removeFromSuperview()
        }
    }
}

/** Whether the app's own Face ID or Touch ID prompt is up (a signature in the Secure Enclave), which makes it inactive. */
internal object OwnPrompt {
    private val count = kotlin.concurrent.AtomicInt(0)

    val showing: Boolean get() = count.value > 0

    suspend fun <T> during(block: suspend () -> T): T {
        count.incrementAndGet()
        try {
            return block()
        } finally {
            count.decrementAndGet()
        }
    }
}
