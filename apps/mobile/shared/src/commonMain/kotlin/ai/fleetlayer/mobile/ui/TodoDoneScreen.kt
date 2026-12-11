package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.TODO_RESUME_ASK
import ai.fleetlayer.mobile.app.TODO_UNREACHED
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.DoneItem
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.Status
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlin.time.Instant
import kotlinx.coroutines.launch
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.text.selection.SelectionContainer

/** How many answered items the empty list shows under "Answered lately". */
private const val LATELY = 3

/** The Done list's rows: what the person answered, newest first, each opening its card. */
internal fun LazyListScope.doneRows(items: List<DoneItem>, open: (DoneItem) -> Unit) {
    itemsIndexed(items, key = { _, item -> "done:${item.id}" }) { i, item ->
        CardRow(
            Place.of(i, items.size),
            padding = Measure.rowInsets(false),
            minHeight = Measure.rowHeight(false),
            onClick = { open(item) },
        ) {
            Symbol(Symbols.checkmarkCircle, colours.tertiary, 20.dp)
            Spacer(Modifier.width(14.dp))
            Column(
                Modifier.weight(1f).padding(vertical = Measure.rowPadding(false)),
                verticalArrangement = Arrangement.spacedBy(Measure.lineGap(false)),
            ) {
                Txt(item.heading, Measure.name(false), maxLines = 2)
                // History: when it was answered, as the dashboard's Done rows say it.
                Txt("${item.who} · ${shortly(Instant.fromEpochMilliseconds(item.doneAt))}", Measure.detail(false), colours.secondary, maxLines = 1)
            }
            Spacer(Modifier.width(12.dp))
            Chevron()
        }
    }
}

/**
 * Nothing waiting (sc-12075): the logo's nine squares, all green; "All caught up"; how many sessions are at work, with
 * the way to them; then the last few answered, each opening its card, and the way to all of them.
 */
@Composable
internal fun CaughtUp(sessions: List<Session>, done: List<DoneItem>?, note: String?, openSessions: () -> Unit, openDone: (DoneItem) -> Unit, allDone: () -> Unit) {
    val scroll = rememberScrollState()
    Column(
        Modifier
            .fillMaxSize()
            .verticalScroll(scroll)
            .padding(horizontal = Measure.cardSide + 4.dp)
            .padding(top = 56.dp, bottom = LocalBottomClearance.current + 24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        // What the fleet said about the last answer, which emptied the list.
        note?.let {
            Notice(NoticeKind.INFO, it, Modifier.fillMaxWidth())
            Spacer(Modifier.height(32.dp))
        }
        Squares()
        Spacer(Modifier.height(20.dp))
        Txt("All caught up", Type.title, align = TextAlign.Center)
        sessionsLine(sessions)?.let { (working, words) ->
            Spacer(Modifier.height(10.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (working) {
                    Box(Modifier.size(8.dp).background(colours.accentFill, RoundedCornerShape(2.dp)))
                    Spacer(Modifier.width(8.dp))
                }
                Txt(words, Type.subheadline, colours.secondary)
                Txt(" · ", Type.subheadline, colours.tertiary)
                Txt(
                    "Sessions",
                    Type.subheadline,
                    colours.accent,
                    Modifier.clickable(remember { MutableInteractionSource() }, indication = null, onClick = openSessions),
                    maxLines = 1,
                )
            }
        }
        val lately = done.orEmpty().take(LATELY)
        if (lately.isNotEmpty()) {
            Spacer(Modifier.height(44.dp))
            Column(Modifier.fillMaxWidth()) {
                Txt("Answered lately", Type.footnote.weight(FontWeight.Medium), colours.tertiary, Modifier.padding(bottom = 6.dp))
                for (item in lately) {
                    Hairline()
                    LatelyRow(item) { openDone(item) }
                }
                Hairline()
                Row(
                    Modifier
                        .fillMaxWidth()
                        .heightIn(min = 46.dp)
                        .clickable(remember { MutableInteractionSource() }, indication = null, onClick = allDone),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Txt("All answered", Type.body, colours.accent, Modifier.weight(1f), maxLines = 1)
                    Chevron(colours.accent)
                }
            }
        }
    }
}

/** The logo's nine squares in their grid, all green: every one of them done. */
@Composable
private fun Squares() {
    val green = colours.green
    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
        for (row in 0 until 3) {
            Row(horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                for (column in 0 until 3) {
                    Box(Modifier.size(14.dp).alpha(if ((row * 3 + column) % 2 == 1) 0.55f else 1f).background(green, RoundedCornerShape(2.dp)))
                }
            }
        }
    }
}

@Composable
private fun Hairline() {
    Box(Modifier.fillMaxWidth().height(0.5.dp).background(colours.separator))
}

/** One answered item: its title, who asked in grey, and Follow up on the right. */
@Composable
private fun LatelyRow(item: DoneItem, open: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .clickable(remember { MutableInteractionSource() }, indication = null, onClick = open)
            .padding(vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Txt(item.heading, Type.body, maxLines = 2)
            Txt(item.who, Type.footnote, colours.secondary, maxLines = 1)
        }
        Spacer(Modifier.width(12.dp))
        Txt("Follow up", Type.subheadline, colours.accent, maxLines = 1)
    }
}

/**
 * The line under "All caught up": whether any of the person's sessions are at work (with the accent square when they
 * are), or null with no sessions at all.
 */
internal fun sessionsLine(sessions: List<Session>): Pair<Boolean, String>? {
    val live = sessions.filter { !it.ended }
    if (live.isEmpty()) return null
    val working = live.count { it.status == Status.WORKING }
    val words = when {
        live.size == 1 && working == 1 -> "Your one session is working"
        live.size == 1 -> "Your one session isn't working right now"
        working == 0 -> "None of your ${live.size} sessions is working right now"
        else -> "$working of your ${live.size} sessions ${if (working == 1) "is" else "are"} working"
    }
    return (working > 0) to words
}

/**
 * Something answered, opened from Done: what was asked and the answer, when and from where, then a box that follows it
 * up with the session in the person's own words, which resumes it when it has ended. The item stays once sent.
 */
@Composable
fun DoneItemScreen(id: String, back: () -> Unit, openSession: (String) -> Unit) {
    val model = LocalModel.current
    val todos = model.todos
    val item = todos?.done?.firstOrNull { it.id == id }
    if (todos == null || item == null) {
        Blank()
        return
    }
    val scope = rememberCoroutineScope()
    var words by rememberSaveable(id) { mutableStateOf("") }
    var sending by remember(id) { mutableStateOf(false) }
    var said by remember(id) { mutableStateOf<Pair<NoticeKind, String>?>(null) }
    // A retry with the same key is sent once; each follow-up sent takes a new one.
    var key by rememberSaveable(id) { mutableStateOf(OutboxMessage.newID()) }
    // Told its session has ended and that resuming sends the words unsealed: the next Send resumes it (sc-12455).
    var resume by remember(id) { mutableStateOf(false) }
    Pushed("", back, background = colours.screen) {
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val scroll = rememberScrollState()
            ScrollsToTop(scroll)
            Column(
                Modifier
                    .fillMaxSize()
                    .headerFade(colours.screen) { scroll.value.toFloat() }
                    .windowInsetsPadding(WindowInsets.ime.only(WindowInsetsSides.Bottom))
                    .verticalScroll(scroll)
                    .padding(horizontal = 20.dp)
                    .padding(top = 8.dp, bottom = 40.dp + LocalBottomClearance.current),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Txt(item.heading, Type.headline.copy(fontFamily = Faces.display))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Txt(item.who, Type.subheadline, colours.secondary, Modifier.weight(1f), maxLines = 1)
                    if (!item.ended && item.sessionId.isNotEmpty()) {
                        Txt(
                            "Open session",
                            Type.subheadline,
                            colours.accent,
                            Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { openSession(item.sessionId) },
                            maxLines = 1,
                        )
                    }
                }
                if (item.sealed) {
                    Txt("Its words are sealed to your devices.", Type.body, colours.secondary)
                } else {
                    for (exchange in item.exchange) {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            if (exchange.question.isNotEmpty() && exchange.question != item.heading) AgentWords(exchange.question, Type.body, selectable = true)
                            // The person's own words under the agent's: labelled, so they don't read as the agent's.
                            if (exchange.picked.isNotEmpty() || exchange.words != null) YourAnswer(exchange.picked, exchange.words)
                        }
                    }
                }
                Txt("${item.outcome}${item.viaWords} ${inWords(Instant.fromEpochMilliseconds(item.doneAt), DisplayClock.now)}", Type.footnote, colours.secondary)
                said?.let { (kind, text) -> Notice(kind, text) }
                WordsField(
                    if (item.ended) "Follow up: it picks up where it left off" else "Follow up with the agent",
                    words,
                    chosen = words.isNotBlank(),
                    enabled = !sending,
                    lines = WORDS_LINES,
                    sending = sending,
                    send = fun() {
                        if (words.isBlank()) return
                        sending = true
                        said = null
                        scope.launch {
                            val problem = todos.followUp(item, words, key, resume = resume)
                            sending = false
                            resume = problem == TODO_RESUME_ASK
                            said = when (problem) {
                                null -> {
                                    words = ""
                                    key = OutboxMessage.newID()
                                    NoticeKind.SUCCESS to "Sent to ${item.sessionName}"
                                }
                                TODO_RESUME_ASK -> NoticeKind.WARNING to problem
                                TODO_UNREACHED -> NoticeKind.WARNING to "Not sent: your fleet couldn't be reached. Try again."
                                else -> NoticeKind.ERROR to problem
                            }
                        }
                    },
                ) { words = it }
                if (words.isNotBlank()) SealLine(todos.followUpMark(item))
            }
            ScrollBar(scroll, bottom = LocalBottomClearance.current)
        }
    }
}

/**
 * The person's own answer to a question, beside a cobalt rail as an agent's words sit beside an orange bar, so the two
 * never read as each other's (sc-12225): under "Your answer", what they picked in SemiBold and what they typed as they
 * wrote it, which they can select. On a done question and on one withdrawn under them alike.
 */
@Composable
internal fun YourAnswer(picked: List<String>, words: String?) {
    Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
        Box(Modifier.width(3.dp).fillMaxHeight().background(colours.accent, RoundedCornerShape(2.dp)))
        Spacer(Modifier.width(9.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Txt("Your answer", Type.footnote, colours.secondary)
            if (picked.isNotEmpty()) Txt(picked.joinToString(", "), Type.body.weight(FontWeight.SemiBold))
            words?.takeIf { it.isNotBlank() }?.let { SelectionContainer { Txt(it, Type.body) } }
        }
    }
}
