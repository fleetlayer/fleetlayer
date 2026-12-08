package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

/**
 * Every question waiting for the person across the fleet (sc-10287), high priority first, then the oldest: each under
 * its session's name, which opens the session's conversation. A question answered or dismissed here leaves the list
 * once its session no longer carries it; what the fleet said about an answer (its ended session was resumed, or
 * couldn't be) shows at the top for a while.
 */
@Composable
fun QuestionsScreen(open: (String) -> Unit, back: () -> Unit) {
    val model = LocalModel.current
    val chats = model.chats
    val waiting = chats?.waitingForms(model.fleet.sessions).orEmpty()
    val notes = chats?.formNotes(model.fleet.sessions).orEmpty()
    Pushed("Questions", back) {
        if (chats == null || (waiting.isEmpty() && notes.isEmpty())) {
            Box(Modifier.fillMaxSize()) { Empty("No questions for you") }
            return@Pushed
        }
        // The keyboard shortens the list, so the box being typed in scrolls up above it, and Send with it.
        FormScroll(Modifier.windowInsetsPadding(WindowInsets.ime.only(WindowInsetsSides.Bottom))) {
            Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(22.dp)) {
                Spacer(Modifier.height(4.dp))
                for ((session, note) in notes) {
                    key("note", session.address) {
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            SessionLink(session.name) { open(session.id) }
                            FormNoteLine(note)
                        }
                    }
                }
                for ((session, form) in waiting) {
                    key(session.address, form.id, form.version) {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            SessionLink(session.name) { open(session.id) }
                            FormView(session, form, chats)
                        }
                    }
                }
            }
        }
    }
}

/** A session's name over what's shown for it, opening its conversation. */
@Composable
private fun SessionLink(name: String, open: () -> Unit) {
    Row(
        Modifier.clickable(remember { MutableInteractionSource() }, indication = null, onClick = open),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Txt(name, Type.subheadline.weight(FontWeight.SemiBold), colours.accent, maxLines = 1)
        Spacer(Modifier.width(4.dp))
        Chevron()
    }
}
