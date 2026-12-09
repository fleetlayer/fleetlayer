package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.OutboxMessage
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

/**
 * A box to write to the session behind something that waits on the person, such as an approval (Nathan, 9 Dec: every
 * item that needs you has a box to write in). It's how they redirect the agent without deciding. The words go the way
 * the conversation's do, and stay in the box with a spinner until the control plane takes them; then the box empties
 * and says they went. Nothing shows when the session isn't in the fleet.
 */
@Composable
internal fun SayBox(address: String, modifier: Modifier = Modifier) {
    val model = LocalModel.current
    val chats = model.chats ?: return
    val session = model.fleet.sessions.firstOrNull { it.address == address } ?: return
    var text by rememberSaveable(address) { mutableStateOf("") }
    var sending by remember(address) { mutableStateOf<String?>(null) }
    var went by remember(address) { mutableStateOf(false) }
    val message = sending?.let { id -> chats.outbox.messages.firstOrNull { it.id == id } }
    val failed = (message?.state as? OutboxMessage.State.Failed)?.why
    // Out of the outbox without failing: the control plane took it.
    LaunchedEffect(sending, message == null) {
        if (sending != null && message == null) {
            sending = null
            text = ""
            went = true
        }
    }
    val busy = sending != null && failed == null
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        WordsField("Write to the agent", text, text.isNotEmpty(), enabled = !busy, lines = WORDS_LINES) {
            text = it
            went = false
        }
        BigButton(enabled = !busy && text.isNotBlank(), prominent = false, modifier = Modifier.fillMaxWidth(), height = 42.dp, go = {
            went = false
            sending = chats.say(text.trim(), session)
        }) { ink ->
            if (busy) {
                Spinner(Modifier.semantics { contentDescription = "Sending" }, size = 18.dp, colour = ink)
            } else {
                Txt("Send", Type.subheadline.weight(FontWeight.SemiBold), ink)
            }
        }
        when {
            failed != null -> Notice(NoticeKind.ERROR, failed)
            message?.waiting != null -> Notice(NoticeKind.INFO, message.waiting)
            went -> Notice(NoticeKind.SUCCESS, "Sent to ${session.name}.")
        }
    }
}
