package ai.fleetlayer.mobile.android

import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.app.ShortcutSuggestions
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.app.androidPhone
import ai.fleetlayer.mobile.launchShareIn
import ai.fleetlayer.mobile.ui.ShareInScreen
import ai.fleetlayer.mobile.ui.sharedItem
import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * "Fleetlayer" in Android's share sheet: up to four pictures and four files of any kind from another app, and any text
 * it shares, sent to a session, with the shared screen ([ShareInScreen]). A sharing shortcut (a session opened in the
 * app) picks its session to start with.
 */
class ShareActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val phone = androidPhone(applicationContext)
        // In the app's own process: the same messages key and record of machines sealed to, so it seals as the app does.
        val share = launchShareIn(
            phone.handoff,
            phone.tokens,
            ShortcutSuggestions.sessionOf(intent.getStringExtra(Intent.EXTRA_SHORTCUT_ID)),
            messagesKeys = phone.messagesKeys ?: phone.approverKeys,
            preferences = phone.preferences,
        )
        val shared = uris(intent).take(MOST)
        val words = sharedWords(intent.getCharSequenceExtra(Intent.EXTRA_TEXT), intent.getCharSequenceExtra(Intent.EXTRA_SUBJECT))
        setContent {
            var items by remember { mutableStateOf<List<SharedItem>?>(null) }
            // Never more of a file than one may be: a larger one comes with its name and size, to be refused by name.
            // A picture may be read whole to be drawn afresh, so only as many as a message takes: one more comes with
            // no bytes, enough to say there are too many.
            LaunchedEffect(Unit) {
                items = withContext(Dispatchers.IO) {
                    val out = mutableListOf<SharedItem>()
                    for (uri in shared) {
                        val pictures = out.count { it.image && it.bytes != null } < SayImage.MOST
                        sharedItem(applicationContext, uri, SayFile.MAX_BYTES, pictures = pictures)?.let(out::add)
                    }
                    out
                }
            }
            items?.let { loaded ->
                ShareInScreen(share, loaded, words) { sent ->
                    setResult(if (sent) Activity.RESULT_OK else Activity.RESULT_CANCELED)
                    finish()
                }
            }
        }
    }

    private fun uris(intent: Intent): List<Uri> = when (intent.action) {
        Intent.ACTION_SEND -> listOfNotNull(stream(intent))
        Intent.ACTION_SEND_MULTIPLE -> streams(intent)
        else -> emptyList()
    }

    private fun stream(intent: Intent): Uri? =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableExtra(Intent.EXTRA_STREAM)
        }

    private fun streams(intent: Intent): List<Uri> =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
        }

    private companion object {
        /** As many pictures and files as a message takes. */
        const val MOST = 8
    }
}

/**
 * The words shared with the files, for the message box (sc-12757): the text (a link, a caption), with the page's title
 * above a link when the app gives one as the subject (Chrome does). Text that came with files stays too.
 */
internal fun sharedWords(text: CharSequence?, subject: CharSequence?): String {
    val words = text?.toString()?.trim().orEmpty()
    val title = subject?.toString()?.trim().orEmpty()
    val link = words.startsWith("http://") || words.startsWith("https://")
    return if (link && title.isNotEmpty() && title !in words) "$title\n$words" else words
}
