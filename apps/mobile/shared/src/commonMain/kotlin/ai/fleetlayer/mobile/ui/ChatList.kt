package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ChatEntry
import ai.fleetlayer.mobile.app.Chats
import ai.fleetlayer.mobile.app.Conversation
import ai.fleetlayer.mobile.core.BlockedPrompt
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.MessagePart
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.PromptAnswer
import ai.fleetlayer.mobile.core.SentMessage
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.ShownImage
import ai.fleetlayer.mobile.core.Status
import ai.fleetlayer.mobile.core.TimelineItem
import ai.fleetlayer.mobile.core.TimelineRow
import ai.fleetlayer.mobile.core.ToolRow
import ai.fleetlayer.mobile.core.homeAsTilde
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.animateFloat
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.time.Clock
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * A conversation's list: newest at the bottom, laid out from the bottom up, so it ends exactly where its content ends,
 * stays at the bottom while the reader is there (as the keyboard opens, as rows grow), and keeps the reader's place
 * when older history arrives above or new messages below. Each entry keeps its ID as its key, so a long timeline
 * scrolls without drawing anything twice.
 *
 * `top`: how far the bar over the list reaches down, so the first row can scroll clear of it. `lit`: an entry lit up
 * for a moment (a search's hit), and how strongly.
 */
/** The least height of a row of the conversation, as the iPhone app's list draws its cells. */
private val CELL = 52.dp

@Composable
fun ChatList(
    entries: List<ChatEntry>,
    state: LazyListState,
    top: Dp,
    lit: Pair<String, Float>?,
    modifier: Modifier = Modifier,
    cell: @Composable (ChatEntry) -> Unit,
) {
    val focus = LocalFocusManager.current
    // A drag down the list takes the keyboard away, as the iPhone's interactive dismissal starts to.
    val dismissal = remember(focus) {
        object : NestedScrollConnection {
            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (source == NestedScrollSource.UserInput && available.y > 8f) focus.clearFocus()
                return Offset.Zero
            }
        }
    }
    // Two rows with one key would stop the app (the list refuses them): the first one is shown.
    val reversed = remember(entries) { entries.distinctBy { it.id }.asReversed() }
    val accent = colours.accent
    LazyColumn(
        modifier
            .nestedScroll(dismissal)
            // A tap anywhere in the conversation puts the keyboard away. Buttons and links under it still get the tap.
            .pointerInput(focus) { detectTapGestures { focus.clearFocus() } },
        state = state,
        reverseLayout = true,
        // A little air between the last message and the message box.
        contentPadding = PaddingValues(top = top, bottom = 10.dp),
    ) {
        items(reversed, key = { it.id }, contentType = { it.kind::class.simpleName }) { entry ->
            // Tool lines and the working line belong together, so they sit closer than messages do.
            val gap = when (val kind = entry.kind) {
                ChatEntry.Kind.Working, is ChatEntry.Kind.Done -> 3.dp
                is ChatEntry.Kind.Row -> if (kind.row is TimelineRow.Folded || kind.row is TimelineRow.Tool) 3.dp else 7.dp
                else -> 7.dp
            }
            // The working and done lines sit right under what they follow.
            val above = if (entry.kind == ChatEntry.Kind.Working || entry.kind is ChatEntry.Kind.Done) 0.dp else gap
            val glow = if (lit?.first == entry.id) lit.second else 0f
            Box(
                Modifier
                    .fillMaxWidth()
                    .drawWithContent {
                        if (glow > 0f) drawRoundRect(accent.copy(alpha = 0.16f * glow), cornerRadius = CornerRadius(10.dp.toPx()))
                        drawContent()
                    }
                    // As tall as the iPhone's list cells at least, what's in it in their middle.
                    .heightIn(min = CELL)
                    .padding(start = 16.dp, end = 16.dp, top = above, bottom = gap),
                contentAlignment = Alignment.CenterStart,
            ) { cell(entry) }
        }
    }
}

/** One entry of a session's conversation. */
@Composable
fun EntryView(entry: ChatEntry, session: Session, agent: String?, user: String?, conversation: Conversation, look: (ToolRow) -> Unit) {
    val chats = LocalModel.current.chats ?: return
    when (val kind = entry.kind) {
        is ChatEntry.Kind.Row -> {
            // The session's copy of a message sent from here with pictures: the pictures stay over it.
            val own = entry.sentID?.let { id -> chats.sent.firstOrNull { it.id == id }?.images }.orEmpty()
            if (own.isEmpty()) {
                Line(kind.row, session, agent, user, conversation, look)
            } else {
                Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(5.dp)) {
                    OutgoingRow(own)
                    Line(kind.row, session, agent, user, conversation, look)
                }
            }
        }
        is ChatEntry.Kind.Mine -> MineView(kind.message, kind.state, chats)
        // One sent from this phone can be taken back and changed.
        is ChatEntry.Kind.Queued -> QueuedView(session, kind.text, kind.last, kind.images, entry.sentID, chats)
        is ChatEntry.Kind.Prompt -> PromptView(session, kind.prompt, chats)
        ChatEntry.Kind.Working -> WorkingLine()
        is ChatEntry.Kind.Done -> DoneLine(kind.at)
        ChatEntry.Kind.Older -> Box(Modifier.fillMaxWidth().height(20.dp), contentAlignment = Alignment.Center) {
            if (conversation.loadingOlder) Spinner()
        }
    }
}

@Composable
private fun Line(row: TimelineRow, session: Session, agent: String?, user: String?, conversation: Conversation, look: (ToolRow) -> Unit) {
    val model = LocalModel.current
    when (row) {
        is TimelineRow.Item -> ItemView(row.item, user, session, agent)
        is TimelineRow.Folded -> {
            val fold = row.fold
            val turn by animateFloatAsState(if (fold.expanded) 90f else 0f, tween(200))
            // With every run open by the setting, the row is a heading, not a switch.
            val switch = !model.settings.expandTools
            Row(
                Modifier
                    .fillMaxWidth()
                    .then(
                        if (switch) {
                            Modifier.clickable(remember { MutableInteractionSource() }, indication = null) {
                                conversation.open = if (row.id in conversation.open) conversation.open - row.id else conversation.open + row.id
                            }
                        } else {
                            Modifier
                        },
                    ),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Symbol(Symbols.chevron, colours.secondary, 9.dp, Modifier.rotate(turn))
                Spacer(Modifier.width(6.dp))
                Txt(fold.summary + (fold.seconds?.let { " · ${duration(it)}" } ?: ""), Type.footnote, colours.secondary)
            }
        }
        is TimelineRow.Tool -> {
            val tool = row.row
            Row(
                Modifier
                    .fillMaxWidth()
                    .clickable(remember { MutableInteractionSource() }, indication = null) { look(tool) }
                    .padding(start = 14.dp),
            ) {
                val symbol = when {
                    tool.result == null -> Symbols.circleDotted
                    tool.failed -> Symbols.xmarkCircle
                    else -> Symbols.checkmarkCircle
                }
                Symbol(symbol, if (tool.failed) colours.red else colours.secondary, 17.dp, Modifier.padding(top = 0.dp))
                Spacer(Modifier.width(8.dp))
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Txt(tool.call.tool?.label ?: "Tool", Type.footnote.weight(FontWeight.Medium))
                    val summary = tool.call.tool?.summary
                    if (!summary.isNullOrEmpty()) Txt(homeAsTilde(summary, user), Type.caption.mono(), colours.secondary, maxLines = 3)
                }
                tool.seconds?.let { Txt(duration(it), Type.caption.copy(fontFeatureSettings = "tnum"), colours.tertiary, Modifier.padding(start = 8.dp)) }
                Symbol(Symbols.chevron, colours.tertiary, 10.dp, Modifier.padding(start = 8.dp, top = 3.dp))
            }
        }
    }
}

private fun duration(seconds: Int): String = if (seconds < 60) "${seconds}s" else "${seconds / 60}m ${seconds % 60}s"

internal fun androidx.compose.ui.text.TextStyle.mono() = copy(fontFamily = monospaced)

/**
 * A style for text that runs over several lines: the iPhone's leading between them (22 points for the body), and a
 * single line as tall as before.
 */
private fun androidx.compose.ui.text.TextStyle.leading(points: Float) =
    copy(lineHeight = points.sp, lineHeightStyle = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.Both))

private val prose = Type.body.leading(22f)

/** A bubble for what a person said: the same whether it's a message just sent from here or the session's copy. */
@Composable
private fun Bubble(text: String, from: String? = null, quiet: Boolean = false) {
    Column(Modifier.fillMaxWidth().padding(start = 44.dp), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(3.dp)) {
        if (from != null) Txt(from, Type.caption, colours.secondary)
        SelectionContainer {
            Txt(
                text,
                prose,
                modifier = Modifier
                    .background(if (quiet) colours.fillTertiary else colours.accent.copy(alpha = 0.18f), RoundedCornerShape(17.dp))
                    .padding(horizontal = 13.dp, vertical = 9.dp)
                    .noOrphan(text, prose),
            )
        }
    }
}

@Composable
private fun ItemView(item: TimelineItem, user: String?, session: Session, agent: String?) {
    when (item.kind) {
        TimelineItem.Kind.USER -> Bubble(item.said, from = item.speaker?.name)
        TimelineItem.Kind.PEER -> Bubble(item.text ?: "", from = item.from, quiet = true)
        TimelineItem.Kind.ASSISTANT -> {
            val text = item.text ?: ""
            val parts = remember(text) { ShownImage.parts(text) }
            val accent = colours.accent
            Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                for (part in parts) {
                    when (part) {
                        is MessagePart.Text -> {
                            val annotated = remember(part.text, accent) { Markdown.spans(part.text).annotated(accent) }
                            SelectionContainer {
                                BasicText(annotated, Modifier.fillMaxWidth().noOrphan(annotated, prose), style = prose.copy(color = colours.label))
                            }
                        }
                        is MessagePart.Image -> ChatImage(session, agent, item.id, part.image)
                    }
                }
            }
        }
        TimelineItem.Kind.THOUGHT -> Txt(item.text ?: "", Type.footnote.leading(18f).copy(fontStyle = FontStyle.Italic), colours.tertiary, Modifier.fillMaxWidth())
        TimelineItem.Kind.NOTICE -> Txt(item.text ?: "", Type.caption, colours.secondary, Modifier.fillMaxWidth(), align = TextAlign.Center)
        TimelineItem.Kind.RESULT, TimelineItem.Kind.TOOL, TimelineItem.Kind.OTHER ->
            Txt(homeAsTilde(item.text ?: item.tool?.summary ?: "", user), Type.caption.mono(), colours.secondary, Modifier.fillMaxWidth(), maxLines = 6)
    }
}

/** A small bordered button, as the iPhone's mini bordered buttons look. */
@Composable
internal fun MiniButton(title: String, enabled: Boolean = true, destructive: Boolean = false, action: () -> Unit) {
    val tint = if (destructive) colours.red else colours.accent
    Txt(
        title,
        Type.footnote.weight(FontWeight.Medium),
        if (enabled) tint else colours.tertiary,
        Modifier
            .background(if (enabled) tint.copy(alpha = 0.15f) else colours.fillTertiary, RoundedCornerShape(50))
            .then(if (enabled) Modifier.clickable(remember { MutableInteractionSource() }, indication = null, onClick = action) else Modifier)
            .padding(horizontal = 10.dp, vertical = 4.dp),
        maxLines = 1,
    )
}

/** A message waiting in a working session: an outline, not yet a bubble. The last one can be pushed in now. */
@Composable
private fun QueuedView(session: Session, text: String, last: Boolean, images: List<String>, id: String?, chats: Chats) {
    var sending by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    var menu by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxWidth().padding(start = 44.dp), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        OutgoingRow(images, Modifier.graphicsLayer { alpha = 0.6f })
        if (text.isNotEmpty()) {
            val line = colours.secondary.copy(alpha = colours.secondary.alpha * 0.6f)
            val editable = id != null && images.isEmpty() && session.queueCanBeEdited
            Box {
                Txt(
                    text,
                    prose,
                    colours.secondary,
                    Modifier
                        .drawWithContent {
                            drawContent()
                            val w = 1.dp.toPx()
                            drawRoundRect(
                                line, topLeft = Offset(w / 2, w / 2), size = Size(size.width - w, size.height - w),
                                cornerRadius = CornerRadius(17.dp.toPx() - w / 2),
                                style = Stroke(w, pathEffect = PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 3.dp.toPx()))),
                            )
                        }
                        .then(
                            if (editable) {
                                Modifier.combinedClickable(remember { MutableInteractionSource() }, indication = null, onLongClick = { menu = true }) {}
                            } else {
                                Modifier
                            },
                        )
                        .padding(horizontal = 13.dp, vertical = 9.dp)
                        .noOrphan(text, prose),
                )
                if (menu && id != null) {
                    Menu(
                        listOf(MenuItem("Edit", Symbols.pencil) { scope.launch { problem = chats.edit(id, session, text) } }),
                        dismiss = { menu = false },
                        place = MenuPlace.ABOVE_END,
                    )
                }
            }
        }
        if (last && session.status == Status.WORKING && session.queueCanBeSentNow) {
            MiniButton("Send now", enabled = !sending) {
                sending = true
                scope.launch {
                    problem = chats.sendNow(session)
                    sending = false
                }
            }
        }
        problem?.let { Txt(it, Type.caption, colours.red) }
    }
}

/**
 * A message sent from this phone that the session hasn't shown yet: already in its place, with a quiet word under it
 * only when something needs saying.
 */
@Composable
private fun MineView(message: SentMessage, state: OutboxMessage.State?, chats: Chats) {
    Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(5.dp)) {
        OutgoingRow(message.images ?: emptyList())
        if (message.text.isNotEmpty()) Bubble(message.text)
        val held = chats.outbox.messages.firstOrNull { it.id == message.id }
        when (state) {
            null -> {}
            OutboxMessage.State.Queued, OutboxMessage.State.Sending -> {
                val ahead = chats.outbox.stoppedAhead(message.id)
                val why = held?.waiting
                if (ahead > 0) {
                    Txt("Waiting behind $ahead message${if (ahead == 1) "" else "s"}", Type.caption, colours.secondary)
                    MiniButton("Send this first") { chats.skipAhead(message.id) }
                } else if (why != null && Clock.System.now() - message.at > 8.seconds) {
                    // Still waiting after a while, and the control plane said why: said, so nobody is left guessing.
                    Txt("Not delivered yet: $why", Type.caption, colours.secondary, align = TextAlign.End)
                }
            }
            is OutboxMessage.State.Held -> {
                val words = if (state.why == OutboxMessage.Held.LEFT_GONE) held?.waiting ?: "It wasn't sent" else "It may or may not have been sent"
                Txt(words, Type.caption, colours.orange, align = TextAlign.End)
                Actions(message.id, send = "Send again", chats)
            }
            is OutboxMessage.State.Failed -> {
                Txt(state.why, Type.caption, colours.red, align = TextAlign.End)
                Actions(message.id, send = null, chats)
            }
        }
    }
}

@Composable
private fun Actions(id: String, send: String?, chats: Chats) {
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        MiniButton("Delete", destructive = true) { chats.discard(id) }
        if (send != null) MiniButton(send) { chats.sendAgain(id) }
    }
}

/**
 * Shown under the conversation while the agent works: a word with a light passing across it. A small movement, so
 * Reduce Motion leaves it running; the app's own "Disable all animations" and its pictures (`-frozen`) stop it.
 */
/** Under a finished turn: when it ended, kept current while it's on screen. */
@Composable
private fun DoneLine(at: Instant) {
    val now by produceState(DisplayClock.now) {
        while (true) {
            delay(30.seconds)
            value = DisplayClock.now
        }
    }
    Txt(doneAt(at, now), Type.caption.copy(fontFeatureSettings = "tnum"), colours.tertiary, Modifier.fillMaxWidth())
}

@Composable
private fun WorkingLine() {
    val model = LocalModel.current
    val style = Type.subheadline.weight(FontWeight.Medium)
    if (model.settings.still || model.frozen) {
        Txt("Working…", style, colours.secondary, Modifier.fillMaxWidth())
        return
    }
    val across by rememberInfiniteTransition("sheen").animateFloat(
        -0.6f, 1f, infiniteRepeatable(tween(2600, easing = LinearEasing)), label = "sheen",
    )
    val light = colours.label.copy(alpha = 0.5f)
    Box(Modifier.fillMaxWidth()) {
        Txt(
            "Working…",
            style,
            colours.secondary,
            Modifier
                .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
                .drawWithContent {
                    drawContent()
                    val w = size.width
                    drawRect(
                        Brush.horizontalGradient(listOf(Color.Transparent, light, Color.Transparent), startX = across * w, endX = (across + 0.6f) * w),
                        blendMode = BlendMode.SrcAtop,
                    )
                },
        )
    }
}

/** The tool call a permission prompt asks about: what it is on one line, and what it would run on a tap. */
@Composable
private fun ToolAsked(tool: BlockedPrompt.Tool) {
    var open by remember { mutableStateOf(false) }
    val turn by animateFloatAsState(if (open) 90f else 0f, tween(200))
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            Modifier
                .fillMaxWidth()
                .then(if (tool.detail != null) Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { open = !open } else Modifier),
        ) {
            Symbol(if (tool.command != null) Symbols.terminal else Symbols.wrench, colours.secondary, 16.dp, Modifier.padding(top = 1.dp))
            Spacer(Modifier.width(8.dp))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Txt(tool.title, Type.subheadline.weight(FontWeight.SemiBold))
                val line = tool.description ?: tool.detail?.lineSequence()?.firstOrNull()
                if (line != null) Txt(line, Type.footnote, colours.secondary, maxLines = if (open) Int.MAX_VALUE else 1)
            }
            if (tool.detail != null) {
                Spacer(Modifier.width(8.dp))
                Symbol(Symbols.chevron, colours.tertiary, 11.dp, Modifier.padding(top = 4.dp).rotate(turn))
            }
        }
        val detail = tool.detail
        if (open && detail != null) {
            Box(Modifier.fillMaxWidth().background(colours.fillTertiary, RoundedCornerShape(10.dp)).horizontalScroll(rememberScrollState())) {
                SelectionContainer { Txt(detail, Type.caption.mono(), modifier = Modifier.padding(10.dp)) }
            }
        }
    }
}

/** What a blocked session is asking, with its options as buttons. */
@Composable
private fun PromptView(session: Session, prompt: BlockedPrompt, chats: Chats) {
    var problem by remember(prompt.id) { mutableStateOf<String?>(null) }
    var sending by remember(prompt.id) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val terminal = "Answer this one in its terminal."
    fun options(options: List<BlockedPrompt.Option>, single: Boolean): @Composable () -> Unit = {
        if (single) {
            val can = session.canAnswer(prompt)
            for (option in options) {
                // A card of its own: a few lines of description stay left-aligned and readable.
                Column(
                    Modifier
                        .fillMaxWidth()
                        .graphicsLayer { alpha = if (sending) 0.5f else 1f }
                        .background(colours.fillTertiary, RoundedCornerShape(12.dp))
                        .clickable(remember { MutableInteractionSource() }, indication = null, enabled = !sending && can) {
                            sending = true
                            scope.launch {
                                problem = chats.answer(session, prompt, listOf(PromptAnswer(pick = option.n)))
                                sending = false
                            }
                        }
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    Txt(option.label, Type.subheadline.weight(FontWeight.SemiBold))
                    option.description?.let { Txt(it, Type.footnote, colours.secondary) }
                }
            }
            if (!can && options.isNotEmpty()) Txt(terminal, Type.caption, colours.secondary)
        }
    }
    Column(
        Modifier.fillMaxWidth().background(colours.red.copy(alpha = 0.08f), RoundedCornerShape(14.dp)).padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        when (prompt.kind) {
            BlockedPrompt.Kind.QUESTION -> {
                val single = prompt.questions.size == 1 && prompt.questions[0].multiSelect != true
                prompt.questions.firstOrNull()?.let { q ->
                    Txt(q.question, Type.subheadline.weight(FontWeight.SemiBold))
                    options(q.options.filter { it.n != q.other }, single)()
                }
                if (prompt.questions.size > 1 || prompt.questions.firstOrNull()?.multiSelect == true) Txt(terminal, Type.caption, colours.secondary)
            }
            BlockedPrompt.Kind.PERMISSION -> {
                val tool = prompt.tool
                if (tool != null) ToolAsked(tool) else Txt("Tool call", Type.subheadline.weight(FontWeight.SemiBold))
                options(prompt.options, true)()
                // The node reads the choices off the session's screen a moment after the prompt shows.
                if (prompt.options.isEmpty()) Txt(terminal, Type.caption, colours.secondary)
            }
            BlockedPrompt.Kind.PLAN -> {
                Txt("Plan to approve", Type.subheadline.weight(FontWeight.SemiBold))
                prompt.plan?.let { Txt(it, Type.footnote, maxLines = 12) }
                options(prompt.options, true)()
            }
            BlockedPrompt.Kind.OTHER -> Txt("Waiting on a prompt in its terminal.", Type.footnote, colours.secondary)
        }
        problem?.let { Txt(it, Type.caption, colours.red) }
    }
}

/** Shown for the moment before anything is known about a conversation: never a blank screen. */
@Composable
fun ChatPlaceholder(modifier: Modifier = Modifier) {
    Column(modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(18.dp)) {
        for (width in listOf(0.7f, 0.9f, 0.5f, 0.8f)) {
            Box(Modifier.fillMaxWidth(width).height(44.dp).background(colours.fillTertiary, RoundedCornerShape(8.dp)))
        }
    }
}

/** Lights a search's hit for two seconds, then lets it fade. */
@Composable
internal fun rememberGlow(reveal: Pair<String, Int>?): Pair<String, Float>? {
    val glow = remember { Animatable(0f) }
    var lit by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(reveal) {
        val target = reveal ?: return@LaunchedEffect
        lit = target.first
        glow.snapTo(1f)
        delay(2000)
        glow.animateTo(0f, tween(600))
        lit = null
    }
    return lit?.let { it to glow.value }
}
