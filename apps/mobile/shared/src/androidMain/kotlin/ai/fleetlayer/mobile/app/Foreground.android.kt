package ai.fleetlayer.mobile.app

import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import androidx.browser.customtabs.CustomTabsIntent
import androidx.core.util.Consumer
import androidx.fragment.app.FragmentActivity
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import java.lang.ref.WeakReference
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * The activity the app is shown in, for what needs one: the fingerprint and face prompts (`BiometricPrompt`) and the
 * sign-in sheet (a Custom Tab), and the addresses the sign-in service sends the person back to
 * (`ai.fleetlayer.mobile:/…`, which the manifest routes to it), and the links that open the app on a fleet
 * ([ConnectLink], the same scheme). The host calls [attach] once its activity is made.
 */
object Foreground {
    private var current: WeakReference<FragmentActivity>? = null

    /** The activity on screen, or the last one made; null when there's none. */
    val activity: FragmentActivity? get() = current?.get()?.takeUnless { it.isDestroyed }

    /** Takes `activity` as the app's own: its lifecycle, and the addresses that come back to it. */
    fun attach(activity: FragmentActivity) {
        current = WeakReference(activity)
        activity.intent?.data?.let { address ->
            arrived(address)
            // Taken once: the activity made again when the phone turns gets the same intent.
            if (ConnectLink.isConnect(address.toString())) activity.intent = Intent(activity.intent).setData(null)
        }
        activity.addOnNewIntentListener(Consumer<Intent> { intent -> intent.data?.let(::arrived) })
        activity.lifecycle.addObserver(
            object : DefaultLifecycleObserver {
                override fun onPause(owner: LifecycleOwner) = Sheet.left()

                override fun onResume(owner: LifecycleOwner) = Sheet.back()

                override fun onDestroy(owner: LifecycleOwner) {
                    if (current?.get() === activity) current = null
                }
            },
        )
    }

    /** A link that opens the app on a fleet goes to the app; anything else is the sign-in sheet's answer. */
    private fun arrived(address: Uri) {
        val text = address.toString()
        if (ConnectLink.isConnect(text)) Links.arrived(text) else Sheet.arrived(address)
    }
}

/**
 * The sign-in sheet on Android: a Custom Tab over the app, answered by the address the service sends the person back
 * to (`ai.fleetlayer.mobile:/signin?code=…`, `ai.fleetlayer.mobile:/stepup`), which the manifest routes to the app's
 * activity. Closing the tab brings the app back with no address: the person closed the sheet.
 */
class CustomTabSheet : SignInSheet {
    override suspend fun authenticate(url: String, callbackScheme: String): String? = Sheet.show(url, callbackScheme)

    override suspend fun open(page: String, callbackScheme: String) {
        try {
            Sheet.show(page, callbackScheme)
        } catch (_: SignInProblem) {
        }
    }
}

/** The one Custom Tab shown at a time, and what came back from it. Used on the main thread only. */
internal object Sheet {
    private var waiting: CompletableDeferred<String?>? = null
    private var scheme: String? = null

    /** The app went behind the tab since it was shown. */
    private var away = false

    suspend fun show(url: String, callbackScheme: String): String? = withContext(Dispatchers.Main) {
        val activity = Foreground.activity ?: throw SignInProblem("Sign-in didn't finish.")
        waiting?.complete(null)
        val answer = CompletableDeferred<String?>()
        waiting = answer
        scheme = callbackScheme
        away = false
        try {
            CustomTabsIntent.Builder().setShowTitle(true).build().launchUrl(activity, Uri.parse(url))
        } catch (_: ActivityNotFoundException) {
            waiting = null
            throw SignInProblem("This phone has no browser to sign in with.")
        }
        try {
            answer.await()
        } finally {
            if (waiting === answer) waiting = null
        }
    }

    /** An address the service sent the person back to: the answer, when it's the scheme being waited for. */
    fun arrived(address: Uri) {
        val answer = waiting ?: return
        if (address.scheme != scheme) return
        answer.complete(address.toString())
    }

    fun left() {
        if (waiting != null) away = true
    }

    /**
     * The app is back. An answer arrives before this (Android delivers the new intent before resuming), so one still
     * waiting now means the person closed the tab.
     */
    fun back() {
        if (waiting == null || !away) return
        val answer = waiting
        Handler(Looper.getMainLooper()).post { if (waiting === answer) answer?.complete(null) }
    }
}
