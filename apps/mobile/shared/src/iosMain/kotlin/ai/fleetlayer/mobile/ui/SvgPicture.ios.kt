@file:OptIn(ExperimentalForeignApi::class)

package ai.fleetlayer.mobile.ui

import kotlin.coroutines.resume
import kotlin.io.encoding.Base64
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.ObjCSignatureOverride
import kotlinx.cinterop.useContents
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import platform.CoreGraphics.CGRectMake
import platform.Foundation.NSError
import platform.UIKit.UIApplication
import platform.UIKit.UIColor
import platform.UIKit.UIImagePNGRepresentation
import platform.UIKit.UIScrollViewContentInsetAdjustmentBehavior
import platform.UIKit.UIWindow
import platform.UIKit.UIWindowScene
import platform.WebKit.WKNavigation
import platform.WebKit.WKNavigationDelegateProtocol
import platform.WebKit.WKSnapshotConfiguration
import platform.WebKit.WKWebView
import platform.WebKit.WKWebViewConfiguration
import platform.WebKit.WKWebsiteDataStore
import platform.darwin.NSObject

/** The side, in points, a drawing is drawn at to become an icon. */
private const val SIDE = 192.0

/**
 * An SVG drawn as a PNG, [SIDE] points a side, or null if it couldn't be drawn in time. iOS can't read a drawing as a
 * picture, so it's drawn in a web view that runs no scripts and keeps nothing, out of sight under the app's window, and
 * photographed (the Swift app's `SVGPicture`). The drawing goes in as an image, so nothing inside it can run or fetch.
 */
internal suspend fun drawSvg(svg: ByteArray): ByteArray? = withContext(Dispatchers.Main) {
    val window = window() ?: return@withContext null
    val settings = WKWebViewConfiguration()
    settings.defaultWebpagePreferences.allowsContentJavaScript = false
    settings.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore()
    // In the middle of the window, clear of its safe areas: at the top, the web view lays its page out below the
    // status bar's inset, and the strip above photographs as junk (sc-12537).
    val middle = window.bounds.useContents { (size.height - SIDE) / 2 }.coerceAtLeast(0.0)
    val view = WKWebView(frame = CGRectMake(0.0, middle, SIDE, SIDE), configuration = settings)
    view.opaque = false
    view.backgroundColor = UIColor.clearColor
    view.scrollView.backgroundColor = UIColor.clearColor
    view.userInteractionEnabled = false
    // Or the page is pushed down by the status bar's height and its foot is cut off.
    view.scrollView.contentInsetAdjustmentBehavior =
        UIScrollViewContentInsetAdjustmentBehavior.UIScrollViewContentInsetAdjustmentNever
    view.scrollView.scrollEnabled = false
    // It draws only when it's in a window: under everything else, where it's never seen.
    window.insertSubview(view, atIndex = 0)
    val loading = Loading()
    view.navigationDelegate = loading
    try {
        val side = SIDE.toInt()
        val page = """<meta name="viewport" content="width=$side, initial-scale=1, viewport-fit=cover"><style>html,body{margin:0;background:transparent}
            img{width:${side}px;height:${side}px;object-fit:contain;display:block}</style>
            <img src="data:image/svg+xml;base64,${Base64.Default.encode(svg)}">"""
        val loaded = withTimeoutOrNull(5_000) {
            suspendCancellableCoroutine { waiting ->
                loading.done = { fine -> if (waiting.isActive) waiting.resume(fine) }
                view.loadHTMLString(page, baseURL = null)
            }
        } ?: false
        if (!loaded) return@withContext null
        // A moment for the image itself to be drawn after the page has loaded.
        delay(150)
        val shot = WKSnapshotConfiguration()
        shot.rect = CGRectMake(0.0, 0.0, SIDE, SIDE)
        withTimeoutOrNull(5_000) {
            suspendCancellableCoroutine { waiting ->
                view.takeSnapshotWithConfiguration(shot) { image, _ ->
                    if (waiting.isActive) waiting.resume(image?.let { UIImagePNGRepresentation(it)?.toByteArray() })
                }
            }
        }
    } finally {
        // The web view holds its delegate only weakly: this keeps it until here.
        loading.done = {}
        view.navigationDelegate = null
        view.removeFromSuperview()
    }
}

/** The app's key window, or its first. */
private fun window(): UIWindow? {
    var first: UIWindow? = null
    for (scene in UIApplication.sharedApplication.connectedScenes) {
        for (window in (scene as? UIWindowScene)?.windows ?: continue) {
            val w = window as? UIWindow ?: continue
            if (w.isKeyWindow()) return w
            if (first == null) first = w
        }
    }
    return first
}

/** Tells whether the page finished loading. */
private class Loading : NSObject(), WKNavigationDelegateProtocol {
    var done: (Boolean) -> Unit = {}

    @ObjCSignatureOverride
    override fun webView(webView: WKWebView, didFinishNavigation: WKNavigation?) = done(true)

    @ObjCSignatureOverride
    override fun webView(webView: WKWebView, didFailNavigation: WKNavigation?, withError: NSError) = done(false)

    @ObjCSignatureOverride
    override fun webView(webView: WKWebView, didFailProvisionalNavigation: WKNavigation?, withError: NSError) = done(false)
}
