package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ChatEntry
import ai.fleetlayer.mobile.app.Chats
import ai.fleetlayer.mobile.app.Link
import ai.fleetlayer.mobile.app.ModelSet
import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Capabilities
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.SessionWatch
import ai.fleetlayer.mobile.core.Standing
import ai.fleetlayer.mobile.core.Copy
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.Subagent
import ai.fleetlayer.mobile.core.ToolRow
import ai.fleetlayer.mobile.core.homeAsTilde
import ai.fleetlayer.mobile.core.parseTime
import ai.fleetlayer.mobile.core.statusMark
import ai.fleetlayer.mobile.core.subagentOrder
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.launch

private val BAR = 54.dp

/**
 * One session: its conversation, what it's asking, and a box to say something. A session missing from the fleet's
 * latest answer is shown as last heard ([SessionWatch]), so a reconnect never takes the chat or what's typed away.
 */
@Composable
fun SessionScreen(id: String, back: () -> Unit) {
    val model = LocalModel.current
    // The session shown: the one opened, or the one it went on as (resumed, moved to another account, chosen to send to).
    var shownId by rememberSaveable(id) { mutableStateOf(id) }
    val watch = remember(shownId, model.client) { SessionWatch(shownId) }
    var looks by remember { mutableStateOf(0) }
    val fleet = model.fleet
    val loaded = model.loaded
    val reachable = model.link == Link.FINE
    val standing = remember(watch, fleet, loaded, reachable, looks) { watch.standing(fleet, loaded, reachable, DisplayClock.now) }
    // A missing session counts as ended only once its grace is over: looked at again then.
    LaunchedEffect(watch, standing) {
        val at = watch.recheckAt ?: return@LaunchedEffect
        delay(at - DisplayClock.now)
        looks += 1
    }
    LaunchedEffect(standing) {
        if (standing is Standing.Moved) {
            model.chats?.moveDraft(standing.from.address, standing.to.address)
            shownId = standing.to.id
        }
    }
    val session = standing.shown
    val chats = model.chats
    Box(Modifier.fillMaxSize().background(colours.screen)) {
        if (session == null || chats == null) {
            if (standing == Standing.Unknown) Unavailable("This session has ended", Symbols.terminal)
            Header(null, back, menu = null)
        } else {
            Conversation(session, standing, back) { shownId = it }
        }
    }
}

@Composable
private fun Conversation(session: Session, standing: Standing, back: () -> Unit, show: (String) -> Unit) {
    val model = LocalModel.current
    val chats = model.chats ?: return
    // The subagent whose conversation is shown; null: the session's own.
    var agent by rememberSaveable(session.id) { mutableStateOf<String?>(null) }
    var choosingAgent by remember { mutableStateOf(false) }
    var looking by remember { mutableStateOf<ToolRow?>(null) }
    var menu by remember { mutableStateOf(false) }
    // Whom it's shared with, and Share in the menu when the fleet says the person may share it.
    val sharing = remember(session.id, model.client) { model.sharing(session) }
    var sharingShown by remember { mutableStateOf(false) }
    val secrets = remember(session.id, model.client, model.approvals?.enrolment) { model.secretSender(session) }
    var secretShown by remember { mutableStateOf(false) }
    var renaming by remember { mutableStateOf(false) }
    // What a Restart from the menu did, shown for a few seconds (sc-10353).
    var restartSaid by remember(session.id) { mutableStateOf<String?>(null) }
    // The models on offer, open from the menu; and how a change went: on its way, done, or why not (sc-10673).
    var choosingModel by remember { mutableStateOf(false) }
    var modelChanging by remember(session.id) { mutableStateOf<String?>(null) }
    var modelSaid by remember(session.id) { mutableStateOf<ModelSet?>(null) }
    // Its slash commands, open from the menu; the one waiting for a yes (/clear), and the one on its way (sc-10689).
    var choosingCommand by remember { mutableStateOf(false) }
    var confirming by remember(session.id) { mutableStateOf<Capabilities.Command?>(null) }
    var commandSending by remember(session.id) { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val startPage = LocalStartPage.current
    LaunchedEffect(sharing) {
        sharing?.load()
        if (startPage == "share" && sharing?.mayShare == true) sharingShown = true
        if (startPage == "secret" && secrets != null) secretShown = true
    }
    // The pictures' Rename sheet (`-demoPage rename`), once the session's machine says it renames.
    LaunchedEffect(session.capabilities?.rename) {
        if (startPage == "rename" && session.capabilities?.rename == true) renaming = true
    }
    // Raised to bring the list back to the newest message; a search's hit to bring into view.
    var jump by remember { mutableStateOf(0) }
    var reveal by remember { mutableStateOf<Pair<String, Int>?>(null) }
    val agents = chats.subagents[session.id].orEmpty()
    val user = model.user(session)
    val insets = WindowInsets.statusBars.asPaddingValues()
    val top = insets.calculateTopPadding() + if (material) MATERIAL_TOP_BAR else BAR
    // Older messages under the bar: Android's takes its tint.
    var scrolled by remember { mutableStateOf(false) }

    Column(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f).fillMaxWidth()) {
            key(agent) {
                val conversation = chats.conversation(session, agent)
                val entries = chats.entries(session, agent)
                val state = rememberLazyListState()
                val follow = rememberFollowing(state, entries, jump, reveal, still = model.settings.still)
                ScrollsToOldest(state) { follow.pinned = false }
                val lit = rememberGlow(reveal)
                LaunchedEffect(state) { snapshotFlow { state.canScrollForward }.collect { scrolled = it } }
                ChatList(entries, state, top, lit, Modifier.fillMaxSize()) { entry ->
                    EntryView(entry, session, agent, user, conversation) { looking = it }
                }
                ScrollBar(state, top = top, bottom = 10.dp, reversed = true)
                // Older history as the reader nears the top, or straight away when what's held doesn't fill the screen.
                LaunchedEffect(state, session.id, agent) {
                    snapshotFlow {
                        val info = state.layoutInfo
                        val last = info.visibleItemsInfo.lastOrNull()?.index ?: -1
                        info.totalItemsCount > 0 && (last >= info.totalItemsCount - 3 || !state.canScrollForward)
                    }.distinctUntilChanged().filter { it }.collect { chats.older(session, agent) }
                }
                LaunchedEffect(session.id, agent) {
                    if (session.mark.unread) model.mark(session, read = true)
                    model.opened(session)
                    chats.follow(session.id, agent) { follow.away }
                }
                if (entries.isEmpty()) {
                    val problem = conversation.problem
                    when {
                        problem != null -> Unavailable(problem, Symbols.exclamationTriangle)
                        session.missingPlugin != null ->
                            Unavailable("Its machine has no plugin for it", Symbols.exclamationTriangle, detail = session.missingPlugin)
                        !session.hasTranscript -> Unavailable("Its conversation stays in its terminal", Symbols.terminal)
                        !conversation.loaded -> ChatPlaceholder(Modifier.align(Alignment.BottomStart))
                    }
                }
                if (model.settings.debug) {
                    val t = conversation.timeline
                    Txt(
                        "${t.items.size} items · newest ${t.items.lastOrNull()?.id ?: "none"} · ${if (t.hasOlder) "more above" else "from the start"}" +
                            " · heard ${conversation.heardAt ?: "never"}${conversation.took?.let { " in ${it.inWholeMilliseconds} ms" } ?: ""}" +
                            (conversation.problem?.let { " · $it" } ?: ""),
                        Type.caption2.mono(),
                        modifier = Modifier
                            .align(Alignment.TopCenter)
                            .padding(top = top + 4.dp)
                            .background(colours.card, RoundedCornerShape(6.dp))
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
                JumpButton(follow.away && !follow.pinned, Modifier.align(Alignment.BottomCenter)) { jump += 1 }
            }
            Header(session, back, menu = { menu = true }, scrolled = scrolled)
            (standing as? Standing.Reconnecting)?.let { r ->
                ReconnectingBadge(
                    if (r.why == Standing.Why.MACHINE) "${session.node} is offline" else "Reconnecting…",
                    Modifier.align(Alignment.TopEnd).padding(top = top - 2.dp, end = 16.dp),
                )
            }
            restartSaid?.let { ReconnectingBadge(it, Modifier.align(Alignment.TopEnd).padding(top = top - 2.dp, end = 16.dp), spinning = false) }
            modelChanging?.let { ReconnectingBadge("Switching to $it…", Modifier.align(Alignment.TopEnd).padding(top = top - 2.dp, end = 16.dp)) }
            commandSending?.let { ReconnectingBadge("Sending $it…", Modifier.align(Alignment.TopEnd).padding(top = top - 2.dp, end = 16.dp)) }
            modelSaid?.let { said ->
                if (said.changed) {
                    ReconnectingBadge(said.said, Modifier.align(Alignment.TopEnd).padding(top = top - 2.dp, end = 16.dp), spinning = false)
                } else {
                    Notice(NoticeKind.ERROR, said.said, Modifier.align(Alignment.TopCenter).padding(top = top + 4.dp).padding(horizontal = Measure.cardSide))
                }
            }
            if (menu) {
                Box(Modifier.align(Alignment.TopEnd).padding(top = top - 6.dp, end = 16.dp)) {
                    Menu(
                        buildList {
                            add(MenuItem("Show tool steps", chosen = model.settings.expandTools) {
                                model.settings = model.settings.copy(expandTools = !model.settings.expandTools)
                            })
                            // How the conversation loaded (its items, when it was last heard), for finding why it's wrong.
                            add(MenuItem("Show conversation details", chosen = model.settings.debug) {
                                model.settings = model.settings.copy(debug = !model.settings.debug)
                            })
                            if (agents.isNotEmpty()) add(MenuItem("Subagents (${agents.size})", Symbols.branch) { choosingAgent = true })
                            if (sharing?.mayShare == true) add(MenuItem("Share", Symbols.share) { sharingShown = true })
                            if (secrets != null) add(MenuItem("Send a secret", Symbols.lockFill) { secretShown = true })
                            if (standing !is Standing.Ended && session.running && session.capabilities?.model != null) {
                                add(MenuItem(session.model?.let { "Model: ${it.name}" } ?: "Model") { choosingModel = true })
                            }
                            if (standing !is Standing.Ended && session.running && session.capabilities?.rename == true) {
                                add(MenuItem("Rename", Symbols.pencil) { renaming = true })
                            }
                            if (standing !is Standing.Ended && session.running && session.capabilities?.commandList?.isNotEmpty() == true) {
                                add(MenuItem("Commands") { choosingCommand = true })
                            }
                            if (standing !is Standing.Ended && session.running && session.harness in setOf("claude", "codex")) {
                                add(MenuItem(if (session.restartNeeded.isEmpty()) "Restart" else "Restart (update waiting)", Symbols.arrowClockwise) {
                                    scope.launch {
                                        restartSaid = try {
                                            model.client?.restart(session.address)
                                        } catch (e: CancellationException) {
                                            throw e
                                        } catch (e: APIError) {
                                            "Not restarted: ${e.message ?: "it couldn't be reached"}"
                                        }
                                        delay(4.seconds)
                                        restartSaid = null
                                    }
                                })
                            }
                        },
                        dismiss = { menu = false },
                        place = MenuPlace.BELOW_END,
                    )
                }
            }
            val offered = session.capabilities?.model?.models
            if (choosingModel && offered != null) {
                Box(Modifier.align(Alignment.TopEnd).padding(top = top - 6.dp, end = 16.dp)) {
                    Menu(
                        offered.map { choice ->
                            MenuItem(choice.name, chosen = choice.value == session.model?.value) {
                                if (choice.value == session.model?.value || modelChanging != null) return@MenuItem
                                scope.launch {
                                    modelSaid = null
                                    modelChanging = choice.name
                                    val said = try {
                                        chats.setModel(session, choice)
                                    } finally {
                                        modelChanging = null
                                    }
                                    modelSaid = said
                                    // A refusal says what to do first, so it stays long enough to read.
                                    delay(if (said.changed) 4.seconds else 8.seconds)
                                    if (modelSaid == said) modelSaid = null
                                }
                            }
                        },
                        dismiss = { choosingModel = false },
                        place = MenuPlace.BELOW_END,
                    )
                }
            }
            fun run(command: Capabilities.Command) {
                if (commandSending != null) return
                scope.launch {
                    modelSaid = null
                    commandSending = command.command
                    val said = try {
                        chats.runCommand(session, command)
                    } finally {
                        commandSending = null
                    }
                    modelSaid = said
                    delay(if (said.changed) 4.seconds else 8.seconds)
                    if (modelSaid == said) modelSaid = null
                }
            }
            val commands = session.capabilities?.commandList.orEmpty()
            if (choosingCommand && commands.isNotEmpty()) {
                Box(Modifier.align(Alignment.TopEnd).padding(top = top - 6.dp, end = 16.dp)) {
                    Menu(
                        commands.map { command ->
                            // /clear throws the conversation away: it asks first.
                            MenuItem(command.command) { if (command.command == "/clear") confirming = command else run(command) }
                        },
                        dismiss = { choosingCommand = false },
                        place = MenuPlace.BELOW_END,
                    )
                }
            }
            confirming?.let { command ->
                Confirm(
                    title = "Clear ${session.name}'s conversation?",
                    message = command.description,
                    action = "Clear",
                    act = { confirming = null; run(command) },
                    dismiss = { confirming = null },
                )
            }
        }
        // The bar over the keyboard: it rises with the keyboard, and the list above keeps its bottom in place.
        Column(
            Modifier
                .fillMaxWidth()
                .background(colours.chatBar)
                .windowInsetsPadding(WindowInsets.ime.union(WindowInsets.navigationBars).only(WindowInsetsSides.Bottom)),
        ) {
            // Only while some are at work, or while one's conversation is open: the finished ones are in the menu.
            if (agents.any { it.running(DisplayClock.now) } || agent != null) AgentBar(agents, agent, choose = { choosingAgent = true }, main = { agent = null })
            // A subagent's conversation is only read.
            val heldElsewhere = if (agent == null) chats.heldElsewhere(session) else emptyList()
            if (heldElsewhere.isNotEmpty()) {
                HeldBar(session, heldElsewhere.first(), chats)
            } else if (agent == null && chats.inputLineBlocks(session)) {
                InputLineBar(session, chats)
            }
            val ended = standing is Standing.Ended
            if (agent == null && ended) EndedBar(session, show)
            if (agent == null) key(session.address) { Composer(session, closed = ended) { jump += 1 } }
        }
    }

    if (choosingAgent) AgentList(agents, agent, choose = { agent = it }, dismiss = { choosingAgent = false })
    looking?.let { ToolDetail(session, agent, it, user) { looking = null } }
    if (sharingShown && sharing != null) ShareSheet(sharing) { sharingShown = false }
    if (secretShown && secrets != null) SecretSheet(session, secrets) { secretShown = false }
    if (renaming) RenameSheet(session, { tab -> chats.rename(session, tab) }) { renaming = false }

    // A search's hit: its conversation (a subagent's, if it's there), older pages until the hit's line is held, then
    // the row it's in, brought into view.
    val place = model.reach
    LaunchedEffect(place) {
        if (place == null || place.session != session.id) return@LaunchedEffect
        if (agent != place.agent) agent = place.agent
        val target = chats.reach(session, place)
        model.reach = null
        // Drawn first, then moved to.
        delay(50.milliseconds)
        if (target != null) reveal = target to ((reveal?.second ?: 0) + 1)
    }
}

/** Says the session isn't heard right now; everything on screen stays as it was. */
@Composable
private fun ReconnectingBadge(text: String, modifier: Modifier, spinning: Boolean = true) {
    Row(
        modifier
            .background(colours.bar, RoundedCornerShape(50))
            .border(0.5.dp, colours.separator.copy(alpha = 0.6f), RoundedCornerShape(50))
            .padding(horizontal = 10.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (spinning) Spinner(Modifier.size(11.dp))
        Txt(text, Type.caption, colours.secondary, maxLines = 1)
    }
}

/**
 * The session has ended. Its conversation and what's typed stay; the draft can go to the session started again where
 * it left off, to another session, or be copied.
 */
@Composable
private fun EndedBar(session: Session, show: (String) -> Unit) {
    val model = LocalModel.current
    val chats = model.chats ?: return
    val scope = rememberCoroutineScope()
    val clipboard = LocalClipboardManager.current
    var resuming by remember(session.id) { mutableStateOf(false) }
    var problem by remember(session.id) { mutableStateOf<String?>(null) }
    var choosing by remember { mutableStateOf(false) }
    var copied by remember { mutableStateOf(false) }
    val draft = chats.drafts[session.address].orEmpty()
    Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Txt(problem ?: "This session has ended", Type.footnote, if (problem != null) colours.red else colours.secondary)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            MiniButton(if (resuming) "Resuming…" else "Resume", enabled = !resuming) {
                resuming = true
                problem = null
                scope.launch {
                    problem = try {
                        model.client?.resume(session)
                        null
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: APIError) {
                        if (e.isTemporary) "Couldn't reach it. Try again." else e.message ?: "It can't be resumed."
                    }
                    if (problem != null) resuming = false
                }
            }
            if (draft.isNotEmpty() || chats.draftFiles[session.address]?.isEmpty == false) MiniButton("Send to…") { choosing = true }
            if (draft.isNotEmpty()) {
                MiniButton(if (copied) "Copied" else "Copy") {
                    clipboard.setText(AnnotatedString(draft))
                    copied = true
                }
            }
        }
    }
    if (choosing) {
        SendToSheet(session, dismiss = { choosing = false }) { to ->
            chats.moveDraft(session.address, to.address)
            show(to.id)
        }
    }
}

/** The running sessions the draft can go to instead, the person's own first as the list orders them. */
@Composable
private fun SendToSheet(from: Session, dismiss: () -> Unit, choose: (Session) -> Unit) {
    val model = LocalModel.current
    val sessions = model.sections.flatMap { it.sessions }.filter { it.running && it.id != from.id && it.takesMessages }
    Sheet("Send to", fraction = 0.6f, dismiss = dismiss) {
        if (sessions.isEmpty()) {
            Box(Modifier.fillMaxWidth().padding(top = 40.dp)) { Unavailable("No other session takes messages", Symbols.terminal) }
        } else {
            LazyColumn(contentPadding = PaddingValues(bottom = 24.dp)) {
                itemsIndexed(sessions, key = { _, s -> s.id }) { i, s ->
                    CardRow(Place.of(i, sessions.size), lineStart = Measure.rowSide + 21.dp, onClick = {
                        dismiss()
                        choose(s)
                    }) {
                        MarkView(statusMark(s, DisplayClock.now, justFinished = null), 10.dp)
                        Spacer(Modifier.width(11.dp))
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Txt(s.name, Type.body, maxLines = 1)
                            Txt(s.node, Type.footnote, colours.secondary, maxLines = 1)
                        }
                    }
                }
            }
        }
    }
}

/** Where the reader is in the list, and whether the list follows the newest message. */
private class Following {
    /**
     * The reader is at the bottom, so the list keeps them there as it grows. Only their finger, or a tap on the title,
     * changes it.
     */
    var pinned by mutableStateOf(true)

    /** More than a screenful or so above the newest: somewhere worth a way back from. */
    var away by mutableStateOf(false)
}

@Composable
private fun rememberFollowing(state: LazyListState, entries: List<ChatEntry>, jump: Int, reveal: Pair<String, Int>?, still: Boolean): Following {
    val following = remember(state) { Following() }
    val far = with(LocalDensity.current) { 300.dp.toPx() }
    val near = with(LocalDensity.current) { 24.dp.toPx() }
    val haptics = LocalHapticFeedback.current
    val atBottom by remember(state) { derivedStateOf { state.firstVisibleItemIndex == 0 && state.firstVisibleItemScrollOffset <= near } }
    val farUp by remember(state) { derivedStateOf { state.firstVisibleItemIndex > 0 || state.firstVisibleItemScrollOffset > far } }
    // The reader's finger decides whether the list follows: when a drag or fling of theirs ends, where it ended.
    LaunchedEffect(state) {
        snapshotFlow { state.isScrollInProgress }.collect { moving -> if (!moving) following.pinned = atBottom }
    }
    LaunchedEffect(state) { snapshotFlow { farUp && !following.pinned }.collect { following.away = it } }
    // At the bottom: stay there as messages arrive.
    val newest = entries.lastOrNull()?.id
    LaunchedEffect(newest, entries.size) {
        if (following.pinned && state.firstVisibleItemIndex != 0) state.scrollToItem(0)
    }
    // Back to the newest message: the same short glide however far up the reader is.
    val first = remember(state) { jump }
    LaunchedEffect(jump) {
        if (jump == first) return@LaunchedEffect
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        following.pinned = true
        following.away = false
        if (still) {
            state.scrollToItem(0)
        } else {
            if (state.firstVisibleItemIndex > 4) state.scrollToItem(4)
            state.animateScrollToItem(0)
        }
        following.pinned = true
    }
    // A search's hit, in the middle of the screen; the list no longer follows the newest.
    LaunchedEffect(reveal) {
        val target = reveal?.first ?: return@LaunchedEffect
        val index = entries.asReversed().indexOfFirst { it.id == target }
        if (index < 0) return@LaunchedEffect
        following.pinned = false
        state.scrollToItem(index)
        val info = state.layoutInfo
        val item = info.visibleItemsInfo.firstOrNull { it.index == index }
        val viewport = info.viewportEndOffset - info.viewportStartOffset
        if (item != null) state.scrollBy(-((viewport - item.size) / 2f))
        following.away = true
    }
    return following
}

private suspend fun LazyListState.scrollBy(by: Float) {
    scroll { scrollBy(by) }
}

/**
 * The way back to the newest message, once the reader is well above it: a pill centred over the composer's top edge,
 * as the dashboard's (one look on every surface).
 */
@Composable
private fun JumpButton(shown: Boolean, modifier: Modifier, jump: () -> Unit) {
    // The pictures of the app (`-frozen`) show it at once: one taken while it faded in caught it half-drawn (iPhone build
    // 6427's composer-long, sc-12932).
    val pictured = LocalModel.current.frozen
    AnimatedVisibility(
        shown,
        modifier.padding(bottom = 10.dp),
        enter = if (pictured) EnterTransition.None else fadeIn(tween(150)) + scaleIn(tween(150), initialScale = 0.8f),
        exit = if (pictured) ExitTransition.None else fadeOut(tween(150)) + scaleOut(tween(150), targetScale = 0.8f),
    ) {
        Row(
            Modifier
                .height(34.dp)
                .shadow(4.dp, CircleShape, ambientColor = colours.shadow, spotColor = colours.shadow)
                .background(colours.bar, CircleShape)
                .border(0.5.dp, colours.separator.copy(alpha = 0.6f), CircleShape)
                .clickable(remember { MutableInteractionSource() }, indication = null, onClick = jump)
                // One name for VoiceOver, TalkBack and the UI tests.
                .clearAndSetSemantics { contentDescription = "Latest"; role = Role.Button }
                .padding(horizontal = 14.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Symbol(Symbols.chevronDown, colours.label, 7.dp)
            Txt("Latest", Type.footnote.weight(FontWeight.Medium), colours.label, maxLines = 1)
        }
    }
}

/**
 * The bar over the conversation: back, the session's mark and name, and its menu. What scrolls under it fades into
 * the screen's background, as the iPhone's bars let it.
 */
@Composable
private fun Header(session: Session?, back: () -> Unit, menu: (() -> Unit)?, scrolled: Boolean = false) {
    val screen = colours.screen
    if (material) return MaterialHeader(session, back, menu, scrolled)
    Box(
        Modifier
            .fillMaxWidth()
            .background(Brush.verticalGradient(0f to screen, 0.84f to screen, 1f to screen.copy(alpha = 0f))),
    ) {
        Box(Modifier.windowInsetsPadding(WindowInsets.statusBars).fillMaxWidth().tapsToTop().height(BAR + 16.dp).padding(start = 16.dp, end = 16.dp, bottom = 27.dp)) {
            RoundButton(Modifier.align(Alignment.CenterStart), "Back", back) {
                Symbol(Symbols.back, colours.label, 18.7.dp, Modifier.padding(end = 2.dp))
            }
            if (session != null) {
                Column(Modifier.align(Alignment.Center).padding(horizontal = 56.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    val mark = statusMark(session, DisplayClock.now, justFinished = null)
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        MarkView(mark, 10.dp)
                        Spacer(Modifier.width(7.dp))
                        Txt(session.name, Type.headline, maxLines = 1)
                    }
                    Txt(whereAndDoing(session, mark), Type.caption, colours.secondary, maxLines = 1)
                }
            }
            if (menu != null) RoundButton(Modifier.align(Alignment.CenterEnd), "More", menu) { Symbol(Symbols.ellipsisCircle, colours.label, 25.dp) }
        }
    }
}

/** Where a session runs, and in words what its square says only in colour (working has no glyph). */
@Composable
private fun whereAndDoing(session: Session, mark: StatusMark): String {
    val nodes = LocalModel.current.fleet.nodes
    val where = session.sharedBy?.let { "shared by $it" }
        ?: nodes.firstOrNull { it.name == session.node }?.let { it.machine ?: it.name } ?: session.node
    val doing = when (mark) {
        StatusMark.NEEDS_YOU -> "needs you"
        StatusMark.WORKING -> "working"
        StatusMark.OUT_OF_USAGE -> Copy.Status.outOfUsage.lowercase()
        else -> null
    }
    return listOfNotNull(where, doing).joinToString(" · ")
}

/**
 * The conversation's bar on Android (sc-11022): Material's top app bar, with the session's mark and name at the start,
 * where it runs under them, and the overflow menu. It takes the surface tint once older messages are under it.
 */
@Composable
private fun MaterialHeader(session: Session?, back: () -> Unit, menu: (() -> Unit)?, scrolled: Boolean) {
    MaterialTopBar(
        back,
        colours.screen,
        scrolled = scrolled,
        title = {
            if (session != null) {
                val mark = statusMark(session, DisplayClock.now, justFinished = null)
                Column {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        MarkView(mark, 10.dp)
                        Spacer(Modifier.width(8.dp))
                        MaterialBarTitle(session.name, small = true)
                    }
                    MaterialBarSubtitle(whereAndDoing(session, mark))
                }
            }
        },
        actions = { if (menu != null) MaterialBarButton(Symbols.moreVertical, "More", menu) },
    )
}

/** The glass buttons' shadow: on white it rings them softly, on black it's not seen. */
private val GLASS_SHADOW = Color.Black.copy(alpha = 0.5f)

/** A round button in the bar, an icon only: `label` is what VoiceOver and TalkBack call it. */
@Composable
private fun RoundButton(modifier: Modifier, label: String, action: () -> Unit, content: @Composable () -> Unit) {
    Box(
        modifier
            .size(44.dp)
            .shadow(12.dp, CircleShape, ambientColor = GLASS_SHADOW, spotColor = GLASS_SHADOW)
            .background(colours.glass, CircleShape)
            .border(1.dp / LocalDensity.current.density, colours.barEdge, CircleShape)
            .clickable(remember { MutableInteractionSource() }, indication = null, role = Role.Button, onClick = action)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) { content() }
}

/** Which conversation is shown and how many subagents there are; opens the list of them. */
@Composable
private fun AgentBar(agents: List<Subagent>, agent: String?, choose: () -> Unit, main: () -> Unit) {
    val now = DisplayClock.now
    val running = agents.count { it.running(now) }
    val shown = agent?.let { id -> agents.firstOrNull { it.agentId == id } }
    Row(
        // The message box under it brings its own space above, so less below here keeps the line centred.
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 11.dp, bottom = if (agent == null) 3.dp else 11.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(
            Modifier.weight(1f).clickable(remember { MutableInteractionSource() }, indication = null, onClick = choose),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Symbol(Symbols.branch, colours.label, 13.dp)
            Spacer(Modifier.width(6.dp))
            Txt(shown?.name ?: "main", Type.footnote.weight(FontWeight.Medium), maxLines = 1, modifier = Modifier.weight(1f, fill = false))
            Spacer(Modifier.width(6.dp))
            Txt(if (running > 0) "· $running subagent${if (running == 1) "" else "s"} running" else "· subagent", Type.footnote, colours.secondary, maxLines = 1)
            Spacer(Modifier.width(6.dp))
            Symbol(Symbols.chevronUp, colours.secondary, 5.5.dp)
        }
        if (agent != null) MiniButton("main", action = main)
    }
}

/** A session's conversations: its own first, then its subagents, the running ones on top. */
@Composable
private fun AgentList(agents: List<Subagent>, chosen: String?, choose: (String?) -> Unit, dismiss: () -> Unit) {
    var search by remember { mutableStateOf("") }
    val now = DisplayClock.now
    val found = subagentOrder(agents, now).filter {
        search.isEmpty() || it.name.contains(search, ignoreCase = true) || (it.kind ?: "").contains(search, ignoreCase = true)
    }
    Sheet("Subagents", fraction = 0.55f, dismiss = dismiss) {
        Box(
            Modifier.padding(horizontal = 16.dp).padding(bottom = 10.dp).fillMaxWidth().height(36.dp).background(colours.fillTertiary, RoundedCornerShape(50)),
            contentAlignment = Alignment.CenterStart,
        ) {
            Row(Modifier.padding(horizontal = 11.dp), verticalAlignment = Alignment.CenterVertically) {
                Symbol(Symbols.search, colours.secondary, 16.dp)
                Spacer(Modifier.width(6.dp))
                Box(Modifier.weight(1f)) {
                    if (search.isEmpty()) Txt("Search", Type.body, colours.secondary)
                    BasicTextField(search, { search = it }, singleLine = true, textStyle = Type.body.copy(color = colours.label), cursorBrush = SolidColor(colours.accent), keyboardOptions = KeyboardOptions(platformImeOptions = nativeTextInput))
                }
            }
        }
        val rows = buildList {
            if (search.isEmpty()) add(null)
            addAll(found)
        }
        LazyColumn(contentPadding = PaddingValues(bottom = 24.dp)) {
            itemsIndexed(rows, key = { _, a -> a?.agentId ?: "main" }) { i, a ->
                CardRow(Place.of(i, rows.size), lineStart = Measure.rowSide + 21.dp, onClick = {
                    choose(a?.agentId)
                    dismiss()
                }) {
                    when {
                        a == null -> Symbol(Symbols.bubbleLeft, colours.accent, 12.dp)
                        a.running(now) -> MarkView(StatusMark.WORKING, 10.dp)
                        else -> MarkView(StatusMark.READ, 10.dp)
                    }
                    Spacer(Modifier.width(11.dp))
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Txt(a?.name ?: "main", Type.body, maxLines = 2)
                        if (a != null) {
                            val kind = if (a.description == null) null else a.kind
                            val whenText = if (a.running(now)) "running" else parseTime(a.updatedAt)?.let { shortly(it, now) }
                            val detail = listOfNotNull(kind, whenText).joinToString(" · ")
                            if (detail.isNotEmpty()) Txt(detail, Type.caption, colours.secondary)
                        }
                    }
                    if ((a?.agentId) == chosen) Symbol(Symbols.checkmark, colours.accent, 14.dp)
                }
            }
        }
    }
}

/** One tool call in full: what it was given and what came back. */
@Composable
private fun ToolDetail(session: Session, agent: String?, tool: ToolRow, user: String?, dismiss: () -> Unit) {
    val chats = LocalModel.current.chats ?: return
    var input by remember(tool) { mutableStateOf<String?>(null) }
    var output by remember(tool) { mutableStateOf<String?>(null) }
    LaunchedEffect(tool) {
        input = chats.record(session, tool.call.id, agent)
        tool.result?.let { output = chats.record(session, it.id, agent) }
    }
    Sheet(tool.call.tool?.label ?: "Tool", fraction = 0.92f, dismiss = dismiss) {
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(18.dp)) {
            @Composable
            fun part(title: String, text: String?) {
                if (text.isNullOrEmpty()) return
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Txt(title, Type.caption.weight(FontWeight.SemiBold), colours.secondary)
                    SelectionContainer { Txt(homeAsTilde(text, user), Type.caption.mono()) }
                }
            }
            part("Input", input ?: tool.call.tool?.summary)
            if (tool.result != null) part(if (tool.failed) "Error" else "Output", output ?: tool.result.text)
        }
    }
}

/**
 * Above the message field while the session's input box holds one of the person's messages that this phone no longer
 * has as unsent (sc-10460): the harness put it back unanswered, or another device sent it. Send anyway enters it; Clear
 * throws it away. Later messages wait until one of them is done.
 */
@Composable
private fun HeldBar(session: Session, id: String, chats: Chats) {
    val scope = rememberCoroutineScope()
    var busy by remember(id) { mutableStateOf(false) }
    var problem by remember(id) { mutableStateOf<String?>(null) }
    Row(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 10.dp, bottom = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Txt(
            problem ?: "Your earlier message is back in its input box, unsent",
            Type.footnote,
            if (problem != null) colours.red else colours.warnInk,
            Modifier.weight(1f),
        )
        MiniButton("Clear", enabled = !busy, destructive = true) {
            busy = true
            scope.launch {
                problem = chats.clearInput(session)
                busy = false
            }
        }
        MiniButton("Send anyway", enabled = !busy, prominent = true) {
            busy = true
            scope.launch {
                problem = chats.sendHeld(session, id)
                busy = false
            }
        }
    }
}

/**
 * Above the message field while the session's input line holds text Fleetlayer didn't type there: every message waits
 * behind it until it's sent or cleared, and clearing it is nearly always what the person wants.
 */
@Composable
private fun InputLineBar(session: Session, chats: Chats) {
    val scope = rememberCoroutineScope()
    var clearing by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    Row(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 10.dp, bottom = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Txt(
            problem ?: "Unsent text in its input line is holding up your messages",
            Type.footnote,
            if (problem != null) colours.red else colours.warnInk,
            Modifier.weight(1f),
        )
        MiniButton("Clear", enabled = !clearing) {
            clearing = true
            scope.launch {
                problem = chats.clearInput(session)
                clearing = false
            }
        }
    }
}
