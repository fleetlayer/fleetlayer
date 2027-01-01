package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.layout.ColumnScope
import ai.fleetlayer.mobile.app.PromptForm
import ai.fleetlayer.mobile.app.TODO_DONE_RESUME_ASK
import ai.fleetlayer.mobile.app.TODO_UNREACHED
import ai.fleetlayer.mobile.app.TodoGroups
import ai.fleetlayer.mobile.app.TodoState
import ai.fleetlayer.mobile.app.Todos
import ai.fleetlayer.mobile.core.AnswerDraft
import ai.fleetlayer.mobile.core.Copy
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.flow.drop
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.FORM_ENDED_MARK
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.PromptAnswer
import ai.fleetlayer.mobile.core.SessionForm
import ai.fleetlayer.mobile.core.TodoAction
import ai.fleetlayer.mobile.core.DoneItem
import ai.fleetlayer.mobile.core.TodoItem
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlin.time.Instant
import kotlinx.coroutines.launch

/**
 * Everything waiting for the person (sc-11406): one list in the order asked, each row a short title and who asked;
 * a tap opens the whole of it. Away from the desk, what needs the desk folds into one row; what's snoozed is one more.
 */
@Composable
fun TodoScreen(open: (TodoItem) -> Unit, openDone: (DoneItem) -> Unit = {}, openSessions: () -> Unit = {}) {
    val model = LocalModel.current
    val todos = model.todos
    val groups = todos?.groups() ?: TodoGroups(emptyList(), emptyList(), emptyList())
    var deskShown by rememberSaveable { mutableStateOf(false) }
    var snoozedShown by rememberSaveable { mutableStateOf(false) }
    // What the person answered, beside what's waiting (sc-12075): only from a control plane that keeps it.
    val done = todos?.done
    var showDone by rememberSaveable { mutableStateOf(false) }
    // Questions withdrawn under the person after they'd typed into them, kept with their words until they send, copy or
    // discard them (sc-12201): at the top, even after the app was closed.
    val withdrawn = if (todos?.loaded == true) model.chats?.answerDrafts?.values?.filter { it.hasWords && !groups.has(it.id) }?.sortedBy { it.at }.orEmpty() else emptyList()
    // Waiting and Done stay at the top, under the bar.
    val switch: @Composable ColumnScope.() -> Unit = {
        if (done != null) {
            Segmented(
                listOf("Waiting" to false, "Done" to true),
                showDone,
                { showDone = it },
                Modifier.fillMaxWidth().padding(horizontal = Measure.cardSide).padding(bottom = 12.dp),
            )
        }
    }
    RootScreen("Needs you", pinned = switch) {
        if (showDone && done != null) {
            Box(Modifier.weight(1f).fillMaxWidth()) {
                val list = rememberLazyListState()
                ScrollsToTop(list)
                LazyColumn(Modifier.headerFade { list.scrolled() }, state = list, contentPadding = PaddingValues(top = 4.dp, bottom = LocalBottomClearance.current)) {
                    doneRows(done, openDone)
                }
                ScrollBar(list, bottom = LocalBottomClearance.current)
                if (done.isEmpty()) Empty("Nothing answered yet")
            }
            return@RootScreen
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val list = rememberLazyListState()
            ScrollsToTop(list)
            LazyColumn(Modifier.headerFade { list.scrolled() }, state = list, contentPadding = PaddingValues(top = 4.dp, bottom = LocalBottomClearance.current)) {
                // With nothing waiting, the empty state says it instead.
                todos?.freshNote()?.takeIf { !groups.isEmpty || withdrawn.isNotEmpty() }?.let { note ->
                    item("note") { Notice(NoticeKind.INFO, note.line, Modifier.padding(horizontal = Measure.cardSide).padding(bottom = 14.dp)) }
                }
                if (withdrawn.isNotEmpty()) withdrawnRows(withdrawn, open, below = groups.list.isNotEmpty())
                todoRows("list", groups.list, open)
                if (groups.desk.isNotEmpty()) {
                    item("desk") {
                        FoldedRow("${groups.desk.size} for your desk", deskShown, Modifier.padding(top = if (groups.list.isEmpty()) 0.dp else 22.dp)) { deskShown = !deskShown }
                    }
                    if (deskShown) todoRows("desk", groups.desk, open, top = 8.dp)
                }
                if (groups.snoozed.isNotEmpty()) {
                    item("snoozed") {
                        FoldedRow("${groups.snoozed.size} snoozed", snoozedShown, Modifier.padding(top = 22.dp)) { snoozedShown = !snoozedShown }
                    }
                    if (snoozedShown) todoRows("snoozed", groups.snoozed, open, top = 8.dp)
                }
            }
            ScrollBar(list, bottom = LocalBottomClearance.current)
            if (todos?.loaded == true && groups.isEmpty && withdrawn.isEmpty()) {
                CaughtUp(model.fleet.sessions, done, todos.freshNote()?.line, openSessions, openDone, allDone = { showDone = true })
            }
        }
    }
}

/** The questions withdrawn under the person with their words still here, each opening its card (Send, Copy, Discard). */
private fun LazyListScope.withdrawnRows(drafts: List<AnswerDraft>, open: (TodoItem) -> Unit, below: Boolean) {
    itemsIndexed(drafts, key = { _, draft -> "withdrawn:${draft.id}" }) { i, draft ->
        CardRow(
            Place.of(i, drafts.size),
            modifier = if (i == drafts.lastIndex && below) Modifier.padding(bottom = 22.dp) else Modifier,
            padding = Measure.rowInsets(false),
            minHeight = Measure.rowHeight(false),
            // Opened as its question, which, gone with the person's words kept, is the withdrawn card.
            onClick = { open(TodoItem(id = draft.id, kind = TodoItem.Kind.QUESTION, title = draft.title, from = TodoItem.From(draft.asker))) },
        ) {
            Symbol(Symbols.bubbleLeft, colours.orange, 20.dp)
            Spacer(Modifier.width(14.dp))
            Column(
                Modifier.weight(1f).padding(vertical = Measure.rowPadding(false)),
                verticalArrangement = Arrangement.spacedBy(Measure.lineGap(false)),
            ) {
                Txt(draft.title, Measure.name(false), maxLines = 2)
                Txt("${draft.askerName} withdrew this question", Measure.detail(false), colours.secondary, maxLines = 1)
            }
            Spacer(Modifier.width(12.dp))
            Chevron()
        }
    }
}

private fun LazyListScope.todoRows(group: String, items: List<TodoItem>, open: (TodoItem) -> Unit, top: androidx.compose.ui.unit.Dp = 0.dp) {
    itemsIndexed(items, key = { _, item -> "$group:${item.id}" }) { i, item ->
        CardRow(
            Place.of(i, items.size),
            modifier = if (i == 0 && top > 0.dp) Modifier.padding(top = top) else Modifier,
            padding = Measure.rowInsets(false),
            minHeight = Measure.rowHeight(false),
            onClick = { open(item) },
        ) {
            Symbol(kindSymbol(item.kind), if (item.high) colours.orange else colours.secondary, 20.dp)
            Spacer(Modifier.width(14.dp))
            Column(
                Modifier.weight(1f).padding(vertical = Measure.rowPadding(false)),
                verticalArrangement = Arrangement.spacedBy(Measure.lineGap(false)),
            ) {
                // A usage-limit item's time in the phone's own clock, and the account that would pay (sc-13059). Its
                // sentence ends with how many sessions wait, which a narrow phone cut at two lines: it gets three.
                Txt(item.limits?.let { limitsTitle(it) } ?: item.title, Measure.name(false), maxLines = if (item.limits != null) 3 else 2)
                // Who asked, and at the end of the line how long ago (Nathan, 10 Dec, as on the dashboard): the name gives
                // way first, so the age is never cut.
                // The account that would pay wraps rather than end in "Extra usage…", which says nothing (sc-13059).
                Row(verticalAlignment = Alignment.CenterVertically) {
                    val from = item.limits?.let { Copy.Usage.Choose.from(it.account) }
                    Txt(from ?: item.from.words, Measure.detail(false), colours.secondary, Modifier.weight(1f), maxLines = if (from != null) 2 else 1)
                    item.askedAt?.let {
                        Spacer(Modifier.width(8.dp))
                        Txt(shortAgo(it), Measure.detail(false), colours.tertiary, maxLines = 1)
                    }
                }
            }
            Spacer(Modifier.width(12.dp))
            Chevron()
        }
    }
}

/** A row standing for several items folded away: a tap shows them under it, another folds them again. */
@Composable
private fun FoldedRow(title: String, open: Boolean, modifier: Modifier = Modifier, toggle: () -> Unit) {
    CardRow(Place.alone, modifier = modifier, padding = Measure.rowInsets(false), minHeight = 44.dp, onClick = toggle) {
        Txt(title, Type.body, colours.secondary, Modifier.weight(1f), maxLines = 1)
        Txt(if (open) "Hide" else "Show", Type.body, colours.accent, maxLines = 1)
    }
}

private fun kindSymbol(kind: TodoItem.Kind): ImageVector = when (kind) {
    TodoItem.Kind.APPROVAL -> Symbols.checkmarkSeal
    TodoItem.Kind.QUESTION -> Symbols.bubbleLeft
    TodoItem.Kind.TASK -> Symbols.checkmarkCircle
    TodoItem.Kind.PAGE -> Symbols.doc
    TodoItem.Kind.PROMPT -> Symbols.terminal
    TodoItem.Kind.LIMITS -> Symbols.usage
}

/**
 * One question, step or page, opened from the list: the whole of what the agent wrote, beside the orange bar that marks
 * its words, then what the person can do. A question's choices and own words, then Send answer (a question with one
 * pick has its choices as buttons, sent on a tap, and Send answer only for typed words); a step's or a page's
 * box to write to the agent, always open, with the arrow inside it sending the words alone and Done (with them or without). Each can be
 * snoozed.
 */
@Composable
fun TodoItemScreen(id: String, back: () -> Unit, next: () -> Unit = back, ready: Boolean = false) {
    // Once only: an answer here and the item's leaving the list both move on.
    val leave = remember(id) {
        var gone = false
        { if (!gone) { gone = true; next() } }
    }
    val model = LocalModel.current
    val todos = model.todos
    val item = todos?.item(id)
    // Gone: done here, or finished elsewhere and read back. The next item opens in its place. Not before the list has
    // been read: opened from a notification, it isn't there yet.
    val gone = item == null && todos?.loaded == true
    // Unless the person had typed into it: a question withdrawn under them stays, with their words (sc-12201).
    val draft = model.chats?.answerDrafts?.get(id)
    val withdrawn = gone && draft?.hasWords == true
    LaunchedEffect(gone, withdrawn) { if (gone && !withdrawn) leave() }
    if (withdrawn && draft != null) {
        WithdrawnAnswer(draft, back, leave)
        return
    }
    if (todos == null || item == null) {
        Blank()
        return
    }
    // Sessions to tick for the overflow account's extra usage (sc-13059): switches, no Done or note.
    if (item.kind == TodoItem.Kind.LIMITS && item.limits != null) {
        LimitsItemScreen(item, item.limits, back)
        return
    }
    val scope = rememberCoroutineScope()
    // Answering a question goes through its session's chat; everything else is the list's own action, whose state
    // the model keeps, so it's the same when the screen is opened again.
    var answering by remember(id) { mutableStateOf(false) }
    // The choice tapped on a question that answers on a tap, while its answer is on its way.
    var tapped by remember(id) { mutableStateOf<Int?>(null) }
    var dismissing by remember(id) { mutableStateOf(false) }
    var problem by remember(id) { mutableStateOf<String?>(null) }
    // Told its session has ended and that resuming sends the note unsealed: the next Done resumes it (sc-12455).
    var resume by remember(id) { mutableStateOf(false) }
    val state = todos.state(id)
    val pending = todos.pending(id)
    val busy = answering || dismissing || state == TodoState.Sending || state == TodoState.Unreached
    var note by rememberSaveable(id) { mutableStateOf("") }
    var snoozing by remember(id) { mutableStateOf(false) }
    val form = item.form
    // What was typed and chosen before, kept on the phone, comes back: after leaving, a restart, or in a new version of
    // the question (sc-12201).
    val answers = remember(form) {
        form?.let { f ->
            PromptForm(f.asPrompt()).also { answers -> model.chats?.answerDrafts?.get(id)?.let { kept -> answers.restore(kept.questions.map { it.picks to it.typed }) } }
        }
    }
    if (form != null && answers != null && item.kind == TodoItem.Kind.QUESTION) {
        LaunchedEffect(answers) {
            snapshotFlow { answerDraft(item, form, answers) }.drop(1).collect { model.chats?.answerDraft(it) }
        }
    }
    val noteKey = rememberSaveable(id) { OutboxMessage.newID() }
    // The item stays, with a spinner on what was pressed, until the control plane takes it; a done one then leaves the
    // list (and this screen with it), a snoozed one moves.
    fun act(action: TodoAction, leaves: Boolean) {
        problem = null
        scope.launch {
            // Done takes the note itself (sealed first where the box's line said nothing); anything else that ends or
            // hides the item sends it first.
            if (action is TodoAction.Done) {
                val said = todos.done(id, action.text, noteKey, resume)
                resume = said == TODO_DONE_RESUME_ASK
                if (resume) problem = said
                if (said == null && leaves) leave()
                return@launch
            }
            if (note.isNotBlank() && !item.ended) {
                if (todos.act(TodoAction.Note(id, note.trim(), noteKey)) != null) return@launch
                note = ""
            }
            if (todos.act(action) == null && leaves) leave()
        }
    }
    // The session that asked, in the fleet shown: a question is answered or dismissed through its chat.
    fun asker() = model.fleet.sessions.firstOrNull { it.id == item.sessionId } ?: model.fleet.sessions.firstOrNull { it.address == item.from.session }
    val doneSpins = busy && ((answering && tapped == null) || pending is TodoAction.Done)
    val noteSpins = busy && pending is TodoAction.Note
    val snoozeSpins = busy && (pending is TodoAction.SnoozeUntil || pending is TodoAction.SnoozeForDesk || pending is TodoAction.Unsnooze)
    // Sends a question's answer through its session's chat. It stays, with a spinner on what was pressed, until that's
    // taken, then leaves the list; refused or unreached, it stays with the reason (Nathan, 8 Dec).
    fun answer(given: List<PromptAnswer>, pick: Int? = null) {
        val session = asker()
        val chats = model.chats
        if (session == null || chats == null || form == null) {
            problem = "Its session isn't in your fleet now."
            return
        }
        answering = true
        tapped = pick
        problem = null
        scope.launch {
            problem = chats.answerForm(session, form, form.answers(given))
            answering = false
            tapped = null
            // Taken: it leaves the list now, as the control plane's next read will say.
            if (problem == null) {
                chats.dropAnswerDraft(id)
                chats.formNote(session)?.let { todos.noted(id, it) }
                todos.finish(id)
                leave()
            }
        }
    }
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
                    .padding(horizontal = DETAIL_SIDE)
                    .padding(top = 8.dp, bottom = 40.dp + LocalBottomClearance.current),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                // The first line in the display face, as a question's words are in a conversation; the rest (a step's
                // numbered list) as body text, so four lines don't read as one shout.
                val (head, rest) = titleParts(item.title)
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Txt(head, Type.headline.copy(fontFamily = Faces.display))
                    rest?.let { Txt(it, Type.body) }
                }
                // Who asked, then what's true of it now, kept together.
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Txt(item.from.words + item.askedAt?.let { " · ${shortAgo(it)}" }.orEmpty(), Type.subheadline, colours.secondary, maxLines = 1)
                    if (item.ended) Txt(FORM_ENDED_MARK, Type.footnote, colours.secondary)
                    item.snooze?.let { Txt(snoozedLine(it, DisplayClock.now), Type.footnote, colours.secondary) }
                }
                // What the fleet said about the answer just given (the next item opens in its place).
                todos.freshNote()?.let { Notice(NoticeKind.INFO, it.line) }
                when {
                    state == TodoState.Unreached -> Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Notice(NoticeKind.WARNING, TODO_UNREACHED)
                        TextLink("Cancel", enabled = true) { todos.cancel(id) }
                    }
                    state is TodoState.Refused -> Notice(NoticeKind.ERROR, state.why)
                    problem != null -> Notice(if (problem == TODO_DONE_RESUME_ASK) NoticeKind.WARNING else NoticeKind.ERROR, problem!!)
                }
                if (form != null && answers != null) {
                    FormBody(item, form, answers, enabled = !busy, tapped = tapped) { pick -> answer(listOf(PromptAnswer(pick = pick)), pick) }
                }
                item.page?.url?.let { url ->
                    val uri = LocalUriHandler.current
                    BigButton(enabled = true, prominent = false, modifier = Modifier.fillMaxWidth(), go = { uri.openUri(url) }) { ink ->
                        Symbol(Symbols.doc, ink, 18.dp)
                        Spacer(Modifier.width(10.dp))
                        Txt("Open the page", Type.body, ink, maxLines = 1)
                    }
                }
                val isQuestion = item.kind == TodoItem.Kind.QUESTION
                if (!isQuestion) {
                    // Always open (Nathan, 9 Dec): words to the agent are how he redirects it.
                    // The message bar's arrow inside the box sends the words alone and keeps the item; the next one opens.
                    WordsField(
                        "Write to the agent", note, chosen = note.isNotBlank(), enabled = !busy, lines = WORDS_LINES,
                        sending = noteSpins, ready = ready,
                        // An ended session takes no words alone (they'd have nowhere to go): Done carries them and resumes it.
                        send = if (item.ended) null else fun() {
                            problem = null
                            scope.launch {
                                if (todos.act(TodoAction.Note(id, note.trim(), noteKey)) == null) {
                                    note = ""
                                    leave()
                                }
                            }
                        },
                    ) { note = it }
                    // Said as for a message (sc-12455): a note that will go unsealed, or won't go at all.
                    if (note.isNotBlank() && !item.ended) SealLine(todos.noteMark(id))
                }
                Spacer(Modifier.height(4.dp))
                // A choice that answers on a tap leaves Send answer to typed words: shown once there are some.
                val sendShown = answers == null || !answers.answersOnTap || answers.options(0).isEmpty() || answers.typed(0).isNotBlank()
                if (isQuestion) {
                    if (sendShown) {
                        BigButton(enabled = !busy && answers?.complete == true, prominent = true, modifier = Modifier.fillMaxWidth(), go = {
                            answers?.answers()?.let { answer(it) }
                        }) { ink -> ButtonLabel("Send answer", ink, doneSpins, "Sending your answer") }
                    }
                } else {
                    // Done finishes it, with the words or without.
                    BigButton(enabled = !busy, prominent = true, modifier = Modifier.fillMaxWidth(), go = {
                        act(TodoAction.Done(id, note), leaves = true)
                    }) { ink -> ButtonLabel("Done", ink, doneSpins, "Sending") }
                }
                // Snoozed already: the line under who asked says until when, and this takes it back.
                val snoozed = item.snooze != null
                val snooze: () -> Unit = { if (snoozed) act(TodoAction.Unsnooze(id), leaves = false) else snoozing = true }
                // Ends it without an answer, and its asker is told; it stays, with a spinner, until that's taken.
                val dismiss: () -> Unit = dismiss@{
                    val f = form ?: return@dismiss
                    val session = asker()
                    val chats = model.chats
                    if (session == null || chats == null) {
                        problem = "Its session isn't in your fleet now."
                        return@dismiss
                    }
                    dismissing = true
                    problem = null
                    scope.launch {
                        problem = chats.dismissForm(session, f)
                        dismissing = false
                        if (problem == null) {
                            chats.dropAnswerDraft(id)
                            todos.finish(id)
                            leave()
                        }
                    }
                }
                val dismissable = isQuestion && form != null
                if (material) {
                    // Android: Snooze and Dismiss are text buttons side by side under the one filled button (sc-11022).
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally), verticalAlignment = Alignment.CenterVertically) {
                        Box {
                            MaterialTextButton(if (snoozed) "Unsnooze" else "Snooze", enabled = !busy, spinning = snoozeSpins, said = if (snoozed) "Unsnoozing" else "Snoozing", go = snooze)
                            if (snoozing) {
                                Menu(snoozeChoices(id, DisplayClock.now) { act(it, leaves = true) }, dismiss = { snoozing = false }, place = MenuPlace.ABOVE)
                            }
                        }
                        if (dismissable) MaterialTextButton("Dismiss", enabled = !busy, spinning = dismissing, said = "Dismissing", go = dismiss)
                    }
                } else {
                    Box {
                        BigButton(enabled = !busy, prominent = false, modifier = Modifier.fillMaxWidth(), go = snooze) { ink ->
                            if (snoozeSpins) {
                                Spinner(Modifier.semantics { contentDescription = if (snoozed) "Unsnoozing" else "Snoozing" }, size = 18.dp, colour = ink)
                            } else {
                                Txt(if (snoozed) "Unsnooze" else "Snooze", Type.body, ink, maxLines = 1)
                            }
                        }
                        if (snoozing) {
                            Menu(snoozeChoices(id, DisplayClock.now) { act(it, leaves = true) }, dismiss = { snoozing = false }, place = MenuPlace.ABOVE)
                        }
                    }
                    if (dismissable) {
                        if (dismissing) {
                            Box(Modifier.fillMaxWidth().padding(vertical = 6.dp), contentAlignment = Alignment.Center) {
                                Spinner(Modifier.semantics { contentDescription = "Dismissing" }, size = 18.dp)
                            }
                        } else {
                            TextLink("Dismiss", enabled = !busy, go = dismiss)
                        }
                    }
                }
            }
            ScrollBar(scroll, bottom = LocalBottomClearance.current)
        }
    }
}

/** A button's words, or a spinner in their place while what it sent is on its way. */
@Composable
private fun ButtonLabel(title: String, ink: Color, spinning: Boolean, said: String) {
    if (spinning) {
        Spinner(Modifier.semantics { contentDescription = said }, size = 18.dp, colour = ink)
    } else {
        Txt(title, Type.body.weight(FontWeight.SemiBold), ink, maxLines = 1)
    }
}

/** A question's or a step's words, each beside the bar that marks them as the agent's, with a question's choices. */
@Composable
private fun FormBody(item: TodoItem, form: SessionForm, answers: PromptForm, enabled: Boolean, tapped: Int?, onTap: (Int) -> Unit) {
    val several = form.questions.size > 1
    form.questions.forEachIndexed { q, question ->
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (several && question.header != null) Txt(question.header, Type.footnote.weight(FontWeight.SemiBold), colours.secondary)
            // The title already says it when it's the only question: the agent's words here are what it wrote under it.
            if (question.question != item.title || several) AgentWords(question.question, Type.body, selectable = true)
            if (item.kind == TodoItem.Kind.QUESTION) {
                for (option in answers.options(q)) {
                    if (answers.answersOnTap) {
                        ChoiceButton(option, choiceCards(answers.options(q)), enabled = enabled, sending = tapped == option.n, recommended = question.recommended == option.n) { onTap(option.n) }
                    } else {
                        OptionCard(option, picked = answers.picked(q, option.n), multi = answers.isMulti(q), enabled = enabled, recommended = question.recommended == option.n) {
                            answers.tap(q, option.n)
                        }
                    }
                }
                // Every question has a box to write in (Nathan, 9 Dec).
                val placeholder = if (question.kind == SessionForm.Kind.TEXT) "Your answer" else "Or write your own"
                WordsField(placeholder, answers.typed(q), answers.typing(q), enabled, lines = WORDS_LINES) { answers.type(q, it) }
            }
        }
    }
}

/** Plain accent words that act, centred under the buttons. */
@Composable
internal fun TextLink(title: String, enabled: Boolean, go: () -> Unit) {
    if (material) return MaterialTextLink(title, top = 0.dp, bottom = 0.dp, enabled = enabled, go = go)
    Box(Modifier.fillMaxWidth().padding(vertical = 6.dp), contentAlignment = Alignment.Center) {
        Txt(
            title,
            Type.body,
            if (enabled) colours.accent else colours.tertiary,
            Modifier.clickable(remember { MutableInteractionSource() }, indication = null, enabled = enabled, onClick = go),
            maxLines = 1,
        )
    }
}

/** What's typed and chosen in a question so far, as it's kept on the phone ([AnswerDraft]). */
internal fun answerDraft(item: TodoItem, form: SessionForm, answers: PromptForm): AnswerDraft = AnswerDraft(
    id = item.id,
    title = item.title,
    asker = item.from.session.let { if ('@' in it || item.from.node == null) it else "$it@${item.from.node}" },
    sessionId = item.sessionId,
    questions = form.questions.indices.map { q ->
        AnswerDraft.Asked(
            question = form.questions[q].question,
            options = answers.options(q).map { AnswerDraft.Asked.Option(it.n, it.label) },
            picks = answers.picks(q),
            typed = if (answers.typing(q)) answers.typed(q) else null,
        )
    },
)

/** The snooze menu's choices: until the desk, an hour, this evening (while it's still to come), tomorrow morning. */
internal fun snoozeChoices(id: String, now: Instant, act: (TodoAction) -> Unit): List<MenuItem> = buildList {
    add(MenuItem("Until I'm at my desk") { act(TodoAction.SnoozeForDesk(id)) })
    add(MenuItem("For an hour") { act(TodoAction.SnoozeUntil(id, now.toEpochMilliseconds() + 3_600_000)) })
    if (localHour(now) < EVENING - 1) add(MenuItem("Until this evening") { act(TodoAction.SnoozeUntil(id, atLocalHour(now, 0, EVENING).toEpochMilliseconds())) })
    add(MenuItem("Until tomorrow morning") { act(TodoAction.SnoozeUntil(id, atLocalHour(now, 1, MORNING).toEpochMilliseconds())) })
}

/** "Snoozed until 6:00 PM", with the weekday when it isn't today, or "Snoozed until you're at your desk". */
internal fun snoozedLine(
    snooze: TodoItem.Snooze,
    now: Instant,
    // The platform's clock words; a test passes its own (Android's need the platform, which a JVM test doesn't have).
    time: (Instant, Boolean) -> String = { at, weekday -> clockTime(at, weekday) },
    oneDay: (Instant, Instant) -> Boolean = { a, b -> sameDay(a, b) },
): String = when (snooze) {
    TodoItem.Snooze.Desk -> "Snoozed until you're at your desk"
    is TodoItem.Snooze.Until -> Instant.fromEpochMilliseconds(snooze.ms).let { "Snoozed until ${time(it, !oneDay(it, now))}" }
}

private const val EVENING = 18
private const val MORNING = 9

/** A request's margin, wider than a list's, like the system's readable width. */
private val DETAIL_SIDE = 20.dp

/** An item's title split at its first line break: the line for the display face, and what follows it, if anything. */
internal fun titleParts(title: String): Pair<String, String?> {
    val head = title.substringBefore('\n').trim()
    val rest = title.substringAfter('\n', "").trim().ifEmpty { null }
    return head to rest
}
