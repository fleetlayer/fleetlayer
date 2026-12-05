package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ChatEntry
import ai.fleetlayer.mobile.app.Chats
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.Subagent
import ai.fleetlayer.mobile.core.ToolRow
import ai.fleetlayer.mobile.core.homeAsTilde
import ai.fleetlayer.mobile.core.parseTime
import ai.fleetlayer.mobile.core.statusMark
import ai.fleetlayer.mobile.core.subagentOrder
import androidx.compose.animation.AnimatedVisibility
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.launch

private val BAR = 54.dp

/** One session: its conversation, what it's asking, and a box to say something. */
@Composable
fun SessionScreen(id: String, back: () -> Unit) {
    val model = LocalModel.current
    val session = model.session(id)
    val chats = model.chats
    Box(Modifier.fillMaxSize().background(colours.screen)) {
        if (session == null || chats == null) {
            // Gone from the fleet; until the fleet is first heard, nothing is known either way.
            if (model.loaded) Unavailable("This session is gone", Symbols.terminal)
            Header(null, back, menu = null)
        } else {
            Conversation(session, back)
        }
    }
}

@Composable
private fun Conversation(session: Session, back: () -> Unit) {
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
    val startPage = LocalStartPage.current
    LaunchedEffect(sharing) {
        sharing?.load()
        if (startPage == "share" && sharing?.mayShare == true) sharingShown = true
    }
    // Raised to bring the list back to the newest message; a search's hit to bring into view.
    var jump by remember { mutableStateOf(0) }
    var reveal by remember { mutableStateOf<Pair<String, Int>?>(null) }
    val agents = chats.subagents[session.id].orEmpty()
    val user = model.user(session)
    val insets = WindowInsets.statusBars.asPaddingValues()
    val top = insets.calculateTopPadding() + BAR

    Column(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f).fillMaxWidth()) {
            key(agent) {
                val conversation = chats.conversation(session, agent)
                val entries = chats.entries(session, agent)
                val state = rememberLazyListState()
                val follow = rememberFollowing(state, entries, jump, reveal, still = model.settings.still)
                ScrollsToOldest(state) { follow.pinned = false }
                val lit = rememberGlow(reveal)
                ChatList(entries, state, top, lit, Modifier.fillMaxSize()) { entry ->
                    EntryView(entry, session, agent, user, conversation) { looking = it }
                }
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
                JumpButton(follow.away && !follow.pinned, Modifier.align(Alignment.BottomEnd)) { jump += 1 }
            }
            Header(session, back, menu = { menu = true })
            if (menu) {
                Box(Modifier.align(Alignment.TopEnd).padding(top = top - 6.dp, end = 16.dp)) {
                    Menu(
                        buildList {
                            add(MenuItem("Expand tool calls", chosen = model.settings.expandTools) {
                                model.settings = model.settings.copy(expandTools = !model.settings.expandTools)
                            })
                            if (agents.isNotEmpty()) add(MenuItem("Subagents (${agents.size})", Symbols.branch) { choosingAgent = true })
                            if (sharing?.mayShare == true) add(MenuItem("Share", Symbols.share) { sharingShown = true })
                        },
                        dismiss = { menu = false },
                        place = MenuPlace.BELOW_END,
                    )
                }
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
            if (agent == null && chats.inputLineBlocks(session)) InputLineBar(session, chats)
            if (agent == null) key(session.address) { Composer(session) { jump += 1 } }
        }
    }

    if (choosingAgent) AgentList(agents, agent, choose = { agent = it }, dismiss = { choosingAgent = false })
    looking?.let { ToolDetail(session, agent, it, user) { looking = null } }
    if (sharingShown && sharing != null) ShareSheet(sharing) { sharingShown = false }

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

/** The way back to the newest message, once the reader is well above it. */
@Composable
private fun JumpButton(shown: Boolean, modifier: Modifier, jump: () -> Unit) {
    AnimatedVisibility(
        shown,
        modifier.padding(end = 12.dp, bottom = 10.dp),
        enter = fadeIn(tween(150)) + scaleIn(tween(150), initialScale = 0.8f),
        exit = fadeOut(tween(150)) + scaleOut(tween(150), targetScale = 0.8f),
    ) {
        Box(
            Modifier
                .size(38.dp)
                .shadow(4.dp, CircleShape, ambientColor = colours.shadow, spotColor = colours.shadow)
                .background(colours.bar, CircleShape)
                .border(0.5.dp, colours.separator.copy(alpha = 0.6f), CircleShape)
                .clickable(remember { MutableInteractionSource() }, indication = null, onClick = jump),
            contentAlignment = Alignment.Center,
        ) { Symbol(Symbols.chevronDown, colours.label, 8.5.dp) }
    }
}

/**
 * The bar over the conversation: back, the session's mark and name, and its menu. What scrolls under it fades into
 * the screen's background, as the iPhone's bars let it.
 */
@Composable
private fun Header(session: Session?, back: () -> Unit, menu: (() -> Unit)?) {
    val screen = colours.screen
    Box(
        Modifier
            .fillMaxWidth()
            .background(Brush.verticalGradient(0f to screen, 0.84f to screen, 1f to screen.copy(alpha = 0f))),
    ) {
        Box(Modifier.windowInsetsPadding(WindowInsets.statusBars).fillMaxWidth().tapsToTop().height(BAR + 16.dp).padding(start = 16.dp, end = 16.dp, bottom = 27.dp)) {
            RoundButton(Modifier.align(Alignment.CenterStart), back) {
                Symbol(Symbols.back, colours.label, 18.7.dp, Modifier.padding(end = 2.dp))
            }
            if (session != null) {
                Column(Modifier.align(Alignment.Center).padding(horizontal = 56.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        MarkView(statusMark(session, DisplayClock.now, justFinished = null), 9.dp)
                        Spacer(Modifier.width(7.dp))
                        Txt(session.name, Type.headline, maxLines = 1)
                    }
                    session.sharedBy?.let { Txt("shared by $it", Type.caption, colours.secondary, maxLines = 1) }
                }
            }
            if (menu != null) RoundButton(Modifier.align(Alignment.CenterEnd), menu) { Symbol(Symbols.ellipsisCircle, colours.label, 25.dp) }
        }
    }
}

/** The glass buttons' shadow: on white it rings them softly, on black it's not seen. */
private val GLASS_SHADOW = Color.Black.copy(alpha = 0.5f)

@Composable
private fun RoundButton(modifier: Modifier, action: () -> Unit, content: @Composable () -> Unit) {
    Box(
        modifier
            .size(44.dp)
            .shadow(12.dp, CircleShape, ambientColor = GLASS_SHADOW, spotColor = GLASS_SHADOW)
            .background(colours.glass, CircleShape)
            .border(1.dp / LocalDensity.current.density, colours.barEdge, CircleShape)
            .clickable(remember { MutableInteractionSource() }, indication = null, onClick = action),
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
            if (problem != null) colours.red else colours.orange,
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
