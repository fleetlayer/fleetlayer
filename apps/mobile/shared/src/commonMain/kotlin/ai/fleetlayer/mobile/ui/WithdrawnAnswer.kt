package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.AnswerDraft
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.TodoItem
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

/** What the person is told on a question withdrawn under them, the same words as the dashboard's. */
internal fun withdrawnLine(asker: String): String = "$asker withdrew this question. Your answer is still here."

/**
 * A question the person had typed into, withdrawn under them (sc-12201, the phone's half of sc-12196): it stays, with
 * their words, and in place of answering it what they can do with them: send them to the session as a message, copy
 * them, or let them go. As on the dashboard.
 */
@Composable
internal fun WithdrawnAnswer(draft: AnswerDraft, back: () -> Unit, leave: () -> Unit) {
    val model = LocalModel.current
    val clipboard = LocalClipboardManager.current
    val asker = draft.askerName
    var said by remember(draft.id) { mutableStateOf<Pair<NoticeKind, String>?>(null) }
    Pushed("", back, background = colours.screen) {
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val scroll = rememberScrollState()
            ScrollsToTop(scroll)
            Column(
                Modifier
                    .fillMaxSize()
                    .headerFade(colours.screen) { scroll.value.toFloat() }
                    .verticalScroll(scroll)
                    .padding(horizontal = 20.dp)
                    .padding(top = 8.dp, bottom = 40.dp + LocalBottomClearance.current),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                val (head, rest) = titleParts(draft.title)
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Txt(head, Type.headline.copy(fontFamily = Faces.display))
                    rest?.let { Txt(it, Type.body) }
                }
                Txt(TodoItem.From(draft.asker).words, Type.subheadline, colours.secondary, maxLines = 1)
                Notice(NoticeKind.WARNING, withdrawnLine(asker))
                // What was asked and what they gave it, whole: nothing here can be answered any more.
                val several = draft.questions.size > 1
                draft.questions.forEach { q ->
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        if (q.question.isNotBlank() && (several || q.question != draft.title)) AgentWords(q.question, Type.body, selectable = true)
                        if (q.picked.isNotEmpty()) Txt(q.picked.joinToString(", "), Type.body.weight(FontWeight.SemiBold))
                        q.typed?.takeIf { it.isNotBlank() }?.let { Txt(it, Type.body) }
                    }
                }
                said?.let { (kind, words) -> Notice(kind, words) }
                Spacer(Modifier.height(4.dp))
                BigButton(enabled = true, prominent = true, modifier = Modifier.fillMaxWidth(), go = {
                    val chats = model.chats
                    val session = model.fleet.sessions.firstOrNull { it.id == draft.sessionId } ?: model.fleet.sessions.firstOrNull { it.address == draft.asker }
                    said = when {
                        chats == null || session == null -> NoticeKind.ERROR to "$asker isn't in your fleet now: copy your answer instead."
                        session.ended -> NoticeKind.ERROR to "$asker has ended: copy your answer to use it somewhere else."
                        Sayable.problem(draft.text) != null -> NoticeKind.ERROR to "Your answer is too long for a message: copy it instead."
                        else -> {
                            // Into the outbox, which keeps it until it's delivered: the words are safe from here.
                            chats.say(draft.text, session)
                            chats.dropAnswerDraft(draft.id)
                            model.todos?.told(TodoItem.From(draft.asker).words, "Sent to $asker as a message.")
                            leave()
                            null
                        }
                    }
                }) { ink -> Txt("Send it to $asker as a message", Type.body.weight(FontWeight.SemiBold), ink, maxLines = 1) }
                BigButton(enabled = true, prominent = false, modifier = Modifier.fillMaxWidth(), go = {
                    clipboard.setText(AnnotatedString(draft.text))
                    said = NoticeKind.SUCCESS to "Copied."
                }) { ink -> Txt("Copy", Type.body, ink, maxLines = 1) }
                TextLink("Discard", enabled = true) {
                    model.chats?.dropAnswerDraft(draft.id)
                    leave()
                }
            }
            ScrollBar(scroll, bottom = LocalBottomClearance.current)
        }
    }
}
