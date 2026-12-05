package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.ui.TopTaps
import kotlinx.cinterop.ExperimentalForeignApi
import platform.CoreGraphics.CGPointMake
import platform.CoreGraphics.CGRectMake
import platform.CoreGraphics.CGSizeMake
import platform.UIKit.UIScrollView
import platform.UIKit.UIScrollViewDelegateProtocol
import platform.UIKit.UIView
import platform.UIKit.UIViewAutoresizingFlexibleWidth
import platform.darwin.NSObject

/**
 * Hears a tap on the status bar, which iOS gives only to a scroll view and Compose doesn't have one: a scroll view of
 * one point, behind the app's screens, that says no to scrolling itself and passes the tap to [TopTaps]. It must be the
 * only scroll view in the window that scrolls to the top, or iOS sends the tap to none of them.
 */
private class StatusBarTap : NSObject(), UIScrollViewDelegateProtocol {
    override fun scrollViewShouldScrollToTop(scrollView: UIScrollView): Boolean {
        TopTaps.statusBarTapped()
        return false
    }
}

/** Held here: a scroll view holds its delegate weakly. */
private val statusBarTap = StatusBarTap()

/** Puts the status bar's listener behind everything in `view`. */
@OptIn(ExperimentalForeignApi::class)
internal fun hearStatusBarTaps(view: UIView) {
    val width = 400.0
    val listener = UIScrollView(frame = CGRectMake(0.0, 0.0, width, 1.0))
    listener.autoresizingMask = UIViewAutoresizingFlexibleWidth
    listener.setContentSize(CGSizeMake(width, 2.0))
    // Not at its top, so iOS has somewhere to scroll it and asks.
    listener.setContentOffset(CGPointMake(0.0, 1.0))
    listener.scrollsToTop = true
    listener.showsVerticalScrollIndicator = false
    listener.delegate = statusBarTap
    view.insertSubview(listener, atIndex = 0)
}
