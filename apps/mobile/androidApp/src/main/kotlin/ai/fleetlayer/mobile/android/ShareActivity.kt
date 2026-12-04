package ai.fleetlayer.mobile.android

import ai.fleetlayer.mobile.app.ShortcutSuggestions
import ai.fleetlayer.mobile.app.androidPhone
import ai.fleetlayer.mobile.launchShareIn
import ai.fleetlayer.mobile.ui.ShareInScreen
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
 * "Fleetlayer" in Android's share sheet: up to four pictures from another app sent to a session, with the shared
 * screen ([ShareInScreen]). A sharing shortcut (a session opened in the app) picks its session to start with.
 */
class ShareActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val phone = androidPhone(applicationContext)
        val share = launchShareIn(phone.handoff, phone.tokens, ShortcutSuggestions.sessionOf(intent.getStringExtra(Intent.EXTRA_SHORTCUT_ID)))
        val shared = uris(intent).take(MOST)
        setContent {
            var pictures by remember { mutableStateOf<List<ByteArray>?>(null) }
            LaunchedEffect(Unit) { pictures = withContext(Dispatchers.IO) { shared.mapNotNull(::read) } }
            pictures?.let { loaded ->
                ShareInScreen(share, loaded) { sent ->
                    setResult(if (sent) Activity.RESULT_OK else Activity.RESULT_CANCELED)
                    finish()
                }
            }
        }
    }

    private fun read(uri: Uri): ByteArray? = runCatching { contentResolver.openInputStream(uri)?.use { it.readBytes() } }.getOrNull()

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
        /** As many pictures as a message takes. */
        const val MOST = 4
    }
}
