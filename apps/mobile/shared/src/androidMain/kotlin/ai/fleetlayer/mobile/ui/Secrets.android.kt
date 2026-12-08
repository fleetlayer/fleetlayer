package ai.fleetlayer.mobile.ui

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.ContextWrapper
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import android.view.WindowManager
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext

private const val LABEL = "Fleetlayer recovery kit"

/** Marked sensitive (kept out of the clipboard preview and keyboard history), and cleared after two minutes. */
@Composable
internal actual fun rememberSecretCopier(): (String) -> Unit {
    val context = LocalContext.current
    return remember(context) { { text: String -> copySecret(context, text) } }
}

/** The system's share sheet: the person picks their password manager or Files. */
@Composable
internal actual fun rememberSecretSharer(): (String) -> Unit {
    val context = LocalContext.current
    return remember(context) {
        { text: String ->
            val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, text)
            val chooser = Intent.createChooser(send, null)
            if (context !is Activity) chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            context.startActivity(chooser)
        }
    }
}

private fun copySecret(context: Context, text: String) {
    val manager = context.getSystemService(ClipboardManager::class.java) ?: return
    val clip = ClipData.newPlainText(LABEL, text)
    // ClipDescription.EXTRA_IS_SENSITIVE (Android 13), by its value: earlier versions ignore it.
    clip.description.extras = PersistableBundle().apply { putBoolean("android.content.extra.IS_SENSITIVE", true) }
    manager.setPrimaryClip(clip)
    Handler(Looper.getMainLooper()).postDelayed({
        // Only ours: another app's clip copied since stays. An app in the background may not read the label (null).
        val label = manager.primaryClipDescription?.label
        if (label == null || label == LABEL) {
            manager.clearPrimaryClip()
        }
    }, 120_000)
}

/** FLAG_SECURE while it shows: no screenshots, screen recordings or picture in the recent apps. */
@Composable
internal actual fun HideFromScreenshots() {
    val activity = LocalContext.current.activity()
    DisposableEffect(activity) {
        activity?.window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        onDispose { activity?.window?.clearFlags(WindowManager.LayoutParams.FLAG_SECURE) }
    }
}

private tailrec fun Context.activity(): Activity? = when (this) {
    is Activity -> this
    is ContextWrapper -> baseContext.activity()
    else -> null
}
