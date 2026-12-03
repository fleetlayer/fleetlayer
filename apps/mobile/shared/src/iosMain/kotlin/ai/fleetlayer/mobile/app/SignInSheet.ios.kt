package ai.fleetlayer.mobile.app

import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import platform.AuthenticationServices.ASPresentationAnchor
import platform.AuthenticationServices.ASWebAuthenticationPresentationContextProvidingProtocol
import platform.AuthenticationServices.ASWebAuthenticationSession
import platform.AuthenticationServices.ASWebAuthenticationSessionErrorCodeCanceledLogin
import platform.AuthenticationServices.ASWebAuthenticationSessionErrorDomain
import platform.Foundation.NSURL
import platform.LocalAuthentication.LAContext
import platform.LocalAuthentication.LAPolicyDeviceOwnerAuthentication
import platform.UIKit.UIApplication
import platform.UIKit.UIWindow
import platform.UIKit.UIWindowScene
import platform.darwin.NSObject
import platform.darwin.dispatch_async
import platform.darwin.dispatch_get_main_queue

/**
 * The system's sign-in sheet, `ASWebAuthenticationSession`, as the iPhone app opens it (SwiftUI's
 * `webAuthenticationSession`, which shares Safari's cookies: not an ephemeral session). The sign-in service's session
 * is then the one the person already has in Safari, as it is for the iPhone app.
 */
class WebSheet : SignInSheet {
    override suspend fun authenticate(url: String, callbackScheme: String): String? = present(url, callbackScheme)

    override suspend fun open(page: String, callbackScheme: String) {
        // Closed by the person or by the page: either way, the caller reads again.
        try {
            present(page, callbackScheme)
        } catch (_: SignInProblem) {
        }
    }

    private suspend fun present(url: String, scheme: String): String? = withContext(Dispatchers.Main) {
        val address = NSURL.URLWithString(url) ?: throw SignInProblem("That sign-in service can't be used.")
        suspendCancellableCoroutine { going ->
            val anchor = Anchor()
            val session = ASWebAuthenticationSession(uRL = address, callbackURLScheme = scheme) { back, error ->
                showing = null
                when {
                    back != null -> going.resume(back.absoluteString)
                    error != null && error.domain == ASWebAuthenticationSessionErrorDomain && error.code == ASWebAuthenticationSessionErrorCodeCanceledLogin ->
                        going.resume(null)
                    else -> going.resumeWithException(SignInProblem("Sign-in didn't finish."))
                }
            }
            session.presentationContextProvider = anchor
            session.prefersEphemeralWebBrowserSession = false
            // Held while it's shown: the session must be kept, and it keeps its context provider only weakly.
            showing = session to anchor
            if (!session.start()) {
                showing = null
                going.resumeWithException(SignInProblem("Sign-in didn't finish."))
                return@suspendCancellableCoroutine
            }
            going.invokeOnCancellation { dispatch_async(dispatch_get_main_queue()) { session.cancel() } }
        }
    }

    private var showing: Pair<ASWebAuthenticationSession, Anchor>? = null

    /** The window the sheet is shown over: the app's key window. */
    private class Anchor : NSObject(), ASWebAuthenticationPresentationContextProvidingProtocol {
        override fun presentationAnchorForWebAuthenticationSession(session: ASWebAuthenticationSession): ASPresentationAnchor {
            for (scene in UIApplication.sharedApplication.connectedScenes) {
                val windows = (scene as? UIWindowScene)?.windows ?: continue
                windows.firstOrNull { (it as? UIWindow)?.isKeyWindow() == true }?.let { return it as UIWindow }
            }
            return UIApplication.sharedApplication.connectedScenes.firstNotNullOfOrNull { (it as? UIWindowScene)?.windows?.firstOrNull() as? UIWindow }
                ?: UIWindow()
        }
    }
}

/**
 * The phone's own lock, as the iPhone app's `Locked` asks it: `LAContext` with `deviceOwnerAuthentication` (Face ID,
 * Touch ID or the passcode). A phone with nothing to ask for (no passcode) stays open.
 */
@OptIn(kotlinx.cinterop.ExperimentalForeignApi::class)
class PhoneLock : DeviceLock {
    override fun available(): Boolean = LAContext().canEvaluatePolicy(LAPolicyDeviceOwnerAuthentication, null)

    override suspend fun unlock(reason: String): Boolean = suspendCancellableCoroutine { going ->
        val context = LAContext()
        context.evaluatePolicy(LAPolicyDeviceOwnerAuthentication, reason) { ok, _ -> going.resume(ok) }
        going.invokeOnCancellation { context.invalidate() }
    }
}
