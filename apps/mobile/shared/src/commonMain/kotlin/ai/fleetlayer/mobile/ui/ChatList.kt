package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.Canvas
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.FocusRequester
import ai.fleetlayer.mobile.app.ChatEntry
import ai.fleetlayer.mobile.app.ANSWER_UNREACHED
import ai.fleetlayer.mobile.app.Chats
import ai.fleetlayer.mobile.app.Conversation
import ai.fleetlayer.mobile.app.PromptForm
import ai.fleetlayer.mobile.core.BlockedPrompt
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.FormAnswer
import ai.fleetlayer.mobile.core.MessagePart
import ai.fleetlayer.mobile.core.Node
import ai.fleetlayer.mobile.core.OutboxFile
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.PromptAnswer
import ai.fleetlayer.mobile.core.SendOutcome
import ai.fleetlayer.mobile.core.SentMessage
import ai.fleetlayer.mobile.core.SessionForm
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.ShownImage
import ai.fleetlayer.mobile.core.Status
import ai.fleetlayer.mobile.core.TimelineItem
import ai.fleetlayer.mobile.core.TimelineRow
import ai.fleetlayer.mobile.core.ToolRow
import ai.fleetlayer.mobile.core.formSessionMark
import ai.fleetlayer.mobile.core.homeAsTilde
import ai.fleetlayer.mobile.core.sentFiles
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
import androidx.compose.foundation.layout.RowScope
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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.time.Clock
import kotlin.time.Duration
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.minutes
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
    val panels = remember(entries) { panelParts(entries) }
    val accent = colours.accent
    val panelFill = colours.code
    val panelEdge = colours.separator
    // A finger held still long enough to start a text selection: the list doesn't scroll until it lifts, so dragging
    // it extends the selection (Nathan, 8 Dec: the drag scrolled the chat instead).
    var holding by remember { mutableStateOf(false) }
    LazyColumn(
        modifier
            .holdStopsScrolling { holding = it }
            .nestedScroll(dismissal)
            // A tap anywhere in the conversation puts the keyboard away. Buttons and links under it still get the tap.
            .pointerInput(focus) { detectTapGestures { focus.clearFocus() } },
        state = state,
        userScrollEnabled = !holding,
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
            val part = panels[entry.id]
            Box(
                Modifier
                    .fillMaxWidth()
                    .drawWithContent {
                        if (part != null) drawPanel(part, panelFill, panelEdge, (16.dp - PANEL_PAD).toPx(), above.toPx(), gap.toPx())
                        if (glow > 0f) drawRoundRect(accent.copy(alpha = 0.16f * glow), cornerRadius = CornerRadius(10.dp.toPx()))
                        drawContent()
                    }
                    // As tall as the iPhone's list cells at least, what's in it in their middle.
                    .heightIn(min = CELL)
                    .padding(start = 16.dp, end = 16.dp, top = above, bottom = gap)
                    // Inside a panel, room above its first line and below its last. Its sides are drawn outside the
                    // line instead, so opening a run moves nothing sideways (the craftsman, 9 Dec).
                    .then(if (part != null) Modifier.padding(top = if (part.top) 9.dp else 0.dp, bottom = if (part.bottom) 9.dp else 0.dp) else Modifier),
                contentAlignment = Alignment.CenterStart,
            ) { cell(entry) }
        }
    }
}

/** How far a panel reaches out past the lines in it, on each side. */
private val PANEL_PAD = 10.dp

/** Where an entry sits in an open run of tool steps' panel: its first line has the top edge, its last the bottom. */
internal data class PanelPart(val top: Boolean, val bottom: Boolean)

/** Each open run's line and its steps, which share one quiet panel. */
internal fun panelParts(entries: List<ChatEntry>): Map<String, PanelPart> {
    val out = HashMap<String, PanelPart>()
    fun row(e: ChatEntry) = (e.kind as? ChatEntry.Kind.Row)?.row
    var i = 0
    while (i < entries.size) {
        val fold = row(entries[i]) as? TimelineRow.Folded
        if (fold == null || !fold.fold.expanded) {
            i++
            continue
        }
        var end = i
        while (end + 1 < entries.size && row(entries[end + 1]) is TimelineRow.Tool) end++
        for (k in i..end) out[entries[k].id] = PanelPart(top = k == i, bottom = k == end)
        i = end + 1
    }
    return out
}

/** This entry's slice of a panel: a rounded card on a hairline, inset `side` from the edges, across the gap between rows. */
private fun androidx.compose.ui.graphics.drawscope.DrawScope.drawPanel(part: PanelPart, fill: Color, edge: Color, side: Float, above: Float, below: Float) {
    val r = 14.dp.toPx()
    val left = side
    val right = size.width - side
    val top = if (part.top) above else 0f
    val bottom = if (part.bottom) size.height - below else size.height
    val shape = androidx.compose.ui.geometry.RoundRect(
        rect = androidx.compose.ui.geometry.Rect(left, top, right, bottom),
        topLeft = CornerRadius(if (part.top) r else 0f), topRight = CornerRadius(if (part.top) r else 0f),
        bottomLeft = CornerRadius(if (part.bottom) r else 0f), bottomRight = CornerRadius(if (part.bottom) r else 0f),
    )
    drawPath(androidx.compose.ui.graphics.Path().apply { addRoundRect(shape) }, fill)
    // The hairline: the sides always, the top and bottom only where the panel starts and ends.
    val hair = 1f
    val h = hair / 2
    val line = androidx.compose.ui.graphics.Path().apply {
        moveTo(left + h, if (part.top) top + r else top)
        if (part.top) {
            arcTo(androidx.compose.ui.geometry.Rect(left + h, top + h, left + 2 * r - h, top + 2 * r - h), 180f, 90f, false)
            lineTo(right - r, top + h)
            arcTo(androidx.compose.ui.geometry.Rect(right - 2 * r + h, top + h, right - h, top + 2 * r - h), 270f, 90f, false)
        } else {
            moveTo(right - h, top)
        }
        lineTo(right - h, if (part.bottom) bottom - r else bottom)
        if (part.bottom) {
            arcTo(androidx.compose.ui.geometry.Rect(right - 2 * r + h, bottom - 2 * r + h, right - h, bottom - h), 0f, 90f, false)
            lineTo(left + r, bottom - h)
            arcTo(androidx.compose.ui.geometry.Rect(left + h, bottom - 2 * r + h, left + 2 * r - h, bottom - h), 90f, 90f, false)
        } else {
            moveTo(left + h, bottom)
        }
        lineTo(left + h, if (part.top) top + r else top)
    }
    drawPath(line, edge, style = androidx.compose.ui.graphics.drawscope.Stroke(hair))
}

/** One entry of a session's conversation. */
@Composable
fun EntryView(entry: ChatEntry, session: Session, agent: String?, user: String?, conversation: Conversation, look: (ToolRow) -> Unit) {
    val chats = LocalModel.current.chats ?: return
    when (val kind = entry.kind) {
        is ChatEntry.Kind.Row -> {
            // The session's copy of a message sent from here with pictures: the pictures stay over it. Its files show
            // as the phone sent them, and any other message's as its node named them.
            val own = entry.sentID?.let { id -> chats.sent.firstOrNull { it.id == id } }
            val images = own?.images.orEmpty()
            val ownFiles = own?.files.orEmpty()
            val said = (kind.row as? TimelineRow.Item)?.item?.takeIf { it.kind == TimelineItem.Kind.USER }?.text
            val named = remember(said) { said?.let(::sentFiles).orEmpty() }
            if (images.isEmpty() && ownFiles.isEmpty() && named.isEmpty()) {
                Line(kind.row, session, agent, user, conversation, look)
            } else {
                Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(5.dp)) {
                    OutgoingRow(images)
                    if (ownFiles.isNotEmpty()) FileRows(ownFiles) else NamedFileRows(named)
                    Line(kind.row, session, agent, user, conversation, look)
                }
            }
        }
        is ChatEntry.Kind.Mine -> MineView(kind.message, kind.state, chats)
        // One sent from this phone can be taken back and changed.
        is ChatEntry.Kind.Queued -> QueuedView(session, kind.text, kind.last, kind.images, kind.files, entry.sentID, chats)
        is ChatEntry.Kind.Prompt -> PromptView(session, kind.prompt, chats)
        is ChatEntry.Kind.Form -> FormView(session, kind.form, chats)
        is ChatEntry.Kind.FormNote -> FormNoteLine(kind.text)
        ChatEntry.Kind.Working -> WorkingLine(session.changedAt)
        is ChatEntry.Kind.Done -> DoneLine(kind.at)
        is ChatEntry.Kind.Moved -> Txt(movedLine(kind.by, kind.at), Type.caption, colours.secondary, Modifier.fillMaxWidth(), align = TextAlign.Center)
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
                // The logo's square, grey: steps the agent took, not an agent of its own.
                Box(Modifier.size(8.dp).background(colours.tertiary.copy(alpha = 0.7f), RoundedCornerShape(2.dp)))
                Spacer(Modifier.width(9.dp))
                Txt(fold.summary, Type.footnote.weight(FontWeight.Medium), colours.label.copy(alpha = 0.82f), maxLines = 1)
                fold.seconds?.let { Txt(" · ${duration(it)}", Type.footnote.copy(fontFeatureSettings = "tnum"), colours.secondary, maxLines = 1) }
                Spacer(Modifier.weight(1f))
                if (switch) Symbol(Symbols.chevron, colours.tertiary, 10.dp, Modifier.rotate(turn))
            }
        }
        is TimelineRow.Tool -> {
            val tool = row.row
            Row(
                Modifier
                    .fillMaxWidth()
                    .clickable(remember { MutableInteractionSource() }, indication = null) { look(tool) },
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

/** How long something took or has run: "12s", "4m", "4m 10s", "1h 5m". */
internal fun duration(seconds: Int): String = when {
    seconds < 60 -> "${seconds}s"
    seconds < 3600 -> if (seconds % 60 == 0) "${seconds / 60}m" else "${seconds / 60}m ${seconds % 60}s"
    else -> if (seconds % 3600 / 60 == 0) "${seconds / 3600}h" else "${seconds / 3600}h ${seconds % 3600 / 60}m"
}

internal fun androidx.compose.ui.text.TextStyle.mono() = copy(fontFamily = monospaced)

/**
 * A style for text that runs over several lines: the iPhone's leading between them (22 points for the body), and a
 * single line as tall as before.
 */
private fun androidx.compose.ui.text.TextStyle.leading(points: Float) =
    copy(lineHeight = points.sp, lineHeightStyle = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.Both))

private val prose = Type.body.leading(22f)

/**
 * A bubble for what a person said: the same whether it's a message just sent from here or the session's copy. Theirs is
 * solid blue with white words (links underlined, as colour can't mark them there); a peer's is quiet grey.
 */
@Composable
private fun Bubble(text: String, from: String? = null, quiet: Boolean = false) {
    Column(Modifier.fillMaxWidth().padding(start = 44.dp), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(3.dp)) {
        if (from != null) Txt(from, Type.caption, colours.secondary)
        val ink = if (quiet) colours.label else Color.White
        val link = if (quiet) colours.accent else Color.White
        val annotated = remember(text, link, quiet) { Markdown.links(text).annotated(link, underlined = !quiet) }
        CompositionLocalProvider(LocalTextSelectionColors provides if (quiet) colours.selection else OnAccentSelection) {
            SelectableText(text) {
                BasicText(
                    annotated,
                    Modifier
                        .background(if (quiet) colours.fillTertiary else colours.accentFill, RoundedCornerShape(18.dp))
                        .padding(horizontal = 14.dp, vertical = 9.dp)
                        .noOrphan(annotated, prose),
                    style = prose.copy(color = ink),
                )
            }
        }
    }
}

@Composable
private fun ItemView(item: TimelineItem, user: String?, session: Session, agent: String?) {
    when (item.kind) {
        // Only pictures or files, with no words: no empty bubble under them.
        TimelineItem.Kind.USER -> if (item.said.isNotBlank() || item.speaker != null) Bubble(item.said, from = item.speaker?.name)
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
                            SelectableText(annotated.text) {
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

/**
 * A small bordered button, as the iPhone's mini bordered buttons look. `prominent`: the main one of a row, filled with
 * its tint (the iPhone's mini bordered-prominent button).
 */
@Composable
internal fun MiniButton(title: String, enabled: Boolean = true, destructive: Boolean = false, prominent: Boolean = false, action: () -> Unit) {
    val tint = if (destructive) colours.red else colours.accent
    val filled = prominent && enabled
    val fill = if (destructive) colours.red else colours.accentFill
    Txt(
        title,
        Type.footnote.weight(if (filled) FontWeight.SemiBold else FontWeight.Medium),
        if (filled) Color.White else if (enabled) tint else colours.tertiary,
        Modifier
            .background(if (filled) fill else if (enabled) tint.copy(alpha = 0.15f) else colours.fillTertiary, RoundedCornerShape(50))
            .then(if (enabled) Modifier.clickable(remember { MutableInteractionSource() }, indication = null, onClick = action) else Modifier)
            .padding(horizontal = 10.dp, vertical = 4.dp),
        maxLines = 1,
    )
}

/** A message waiting in a working session: an outline, not yet a bubble. The last one can be pushed in now. */
@Composable
private fun QueuedView(session: Session, text: String, last: Boolean, images: List<String>, files: List<OutboxFile>, id: String?, chats: Chats) {
    var sending by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    var menu by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxWidth().padding(start = 44.dp), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        OutgoingRow(images, Modifier.graphicsLayer { alpha = 0.6f })
        FileRows(files, Modifier.graphicsLayer { alpha = 0.6f })
        if (text.isNotEmpty()) {
            val line = colours.secondary.copy(alpha = colours.secondary.alpha * 0.6f)
            val editable = id != null && images.isEmpty() && files.isEmpty() && session.queueCanBeEdited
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
        FileRows(message.files ?: emptyList())
        if (message.text.isNotEmpty()) Bubble(message.text)
        val held = chats.outbox.messages.firstOrNull { it.id == message.id }
        // Send anyway and Retry only where the session's node agreed them on its link (`send-left`); the message's
        // address is `<tab>@<node>`.
        val node = held?.to?.substringAfterLast('@')?.let { name -> LocalModel.current.fleet.nodes.firstOrNull { it.name == name } }
        val sendsLeft = node?.sendsLeft == true
        when (state) {
            null -> {}
            OutboxMessage.State.Queued, OutboxMessage.State.Sending -> {
                // Kept current while it waits: how long its machine has been offline, and when a word is due.
                val now by produceState(Clock.System.now()) {
                    while (true) {
                        delay(5.seconds)
                        value = Clock.System.now()
                    }
                }
                val words = if (chats.outbox.stoppedAhead(message.id) > 0) {
                    "Waiting for the message in its input box"
                } else if (held?.inputLine == true) {
                    null
                } else {
                    onItsWay(node, state == OutboxMessage.State.Sending, held?.waiting, now - message.at, now)
                }
                words?.let { Txt(it, Type.caption, colours.secondary, align = TextAlign.End) }
            }
            is OutboxMessage.State.Held -> if (held?.isHeldInBox == true && sendsLeft) {
                // Its text is in the session's input box with something beside it (sc-10153): Send anyway enters the
                // box as it is, Retry sends this message again under its own ID.
                Txt(held.waiting ?: "It's in the session's input box, not sent yet", Type.caption, colours.warnInk, align = TextAlign.End)
                Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    MiniButton("Send anyway", prominent = true) { chats.sendAnyway(message.id) }
                    MiniButton("Retry") { chats.retry(message.id) }
                    MiniButton("Delete", destructive = true) { chats.discard(message.id) }
                }
            } else {
                val words = when {
                    state.why == OutboxMessage.Held.LEFT_GONE -> held?.waiting ?: "It wasn't sent"
                    // Why it isn't known, when this try is the one that went unanswered (sc-10512).
                    else -> held?.waiting?.let { "$it: it may or may not have been sent" } ?: "It may or may not have been sent"
                }
                Txt(words, Type.caption, colours.warnInk, align = TextAlign.End)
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
        if (send != null) MiniButton(send) { chats.sendAgain(id) }
        MiniButton("Delete", destructive = true) { chats.discard(id) }
    }
}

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

/**
 * Shown under the conversation while the agent works: three of the logo's squares, a light running through them, and
 * how long it has been at it. A small movement, so Reduce Motion leaves it running; turning off the app's own
 * Animations, and its pictures (`-frozen`), hold it still.
 */
@Composable
private fun WorkingLine(since: Instant?) {
    val model = LocalModel.current
    val still = model.settings.still || model.frozen
    val now by produceState(DisplayClock.now, still) {
        while (!still) {
            delay(1.seconds)
            value = DisplayClock.now
        }
    }
    val phase = if (still) {
        0f
    } else {
        val beat by rememberInfiniteTransition("working").animateFloat(
            0f, 3f, infiniteRepeatable(tween(1500, easing = LinearEasing)), label = "working",
        )
        beat
    }
    val fill = colours.accentFill
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Row(horizontalArrangement = Arrangement.spacedBy(3.dp)) {
            for (i in 0 until 3) {
                // The lit square moves along: full, then fading behind it, as the mock-up's 1, .55, .25.
                val behind = ((phase - i) % 3f + 3f) % 3f
                val alpha = when {
                    still -> listOf(1f, 0.55f, 0.25f)[i]
                    behind < 1f -> 1f - 0.45f * behind
                    behind < 2f -> 0.55f - 0.3f * (behind - 1f)
                    else -> 0.25f + 0.75f * (behind - 2f)
                }
                Box(Modifier.size(7.dp).graphicsLayer { this.alpha = alpha }.background(fill, RoundedCornerShape(2.dp)))
            }
        }
        Spacer(Modifier.width(10.dp))
        val seconds = since?.let { secondsSince(it, now) }
        Txt(if (seconds == null) "Working" else "Working · ${duration(seconds)}", Type.subheadline.copy(fontFeatureSettings = "tnum"), colours.secondary, maxLines = 1)
    }
}

/** Whole seconds from `since` to `now`, or null when the clocks disagree (a time ahead of this phone's). */
private fun secondsSince(since: Instant, now: Instant): Int? = (now - since).inWholeSeconds.takeIf { it >= 0 }?.toInt()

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

/**
 * What a blocked session is asking, answered here as in its terminal: one card per question of a form (a pick, several
 * for a multiple choice, or typed words for "Type something"), sent together once each has an answer; a single question
 * with one pick goes on the tap. A plan's "Tell Claude what to change" and a permission prompt's "No, and tell Claude
 * what to do differently" open a field for the words.
 */
@Composable
private fun PromptView(session: Session, prompt: BlockedPrompt, chats: Chats) {
    var problem by remember(prompt.id) { mutableStateOf<String?>(null) }
    var sending by remember(prompt.id) { mutableStateOf(false) }
    // The choice tapped, while its answer is on its way.
    var tapped by remember(prompt.id) { mutableStateOf<Int?>(null) }
    val form = remember(prompt) { PromptForm(prompt, session.answersOther, session.answersOtherOnMultipleChoice) }
    val scope = rememberCoroutineScope()
    val terminal = "Answer this one in its terminal."
    val can = session.canAnswerAll(prompt)
    // Folded to one line, to go on chatting and answer later (sc-10514).
    var folded by rememberSaveable(prompt.id) { mutableStateOf(false) }
    fun send(answers: List<PromptAnswer>, then: String? = null) {
        sending = true
        scope.launch {
            problem = chats.answer(session, prompt, answers)
            if (problem == null && then != null) chats.say(then, session)
            sending = false
        }
    }
    val foldable = prompt.kind != BlockedPrompt.Kind.OTHER
    val summary = when (prompt.kind) {
        BlockedPrompt.Kind.QUESTION -> form.questions.firstOrNull()?.question ?: "Question"
        BlockedPrompt.Kind.PLAN -> "Plan to approve"
        else -> prompt.tool?.let { it.description ?: it.command ?: it.name } ?: "Tool call"
    }
    // Open, the fold button sits in the card's corner beside the first heading, not on a row of its own.
    val besideFold = if (foldable) Modifier.padding(end = 24.dp) else Modifier
    // A tool call's own > (show what it runs) keeps clear of the fold's ^, so the two never read as one control (sc-10861).
    val besideFoldWide = if (foldable) Modifier.padding(end = 40.dp) else Modifier
    Box(Modifier.fillMaxWidth()) {
        Column(
            Modifier.fillMaxWidth().background(colours.red.copy(alpha = 0.08f), RoundedCornerShape(14.dp)).padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (foldable && folded) {
                FoldRow(true, summary, colours.secondary, toggle = { folded = false })
                return@Column
            }
            when (prompt.kind) {
                BlockedPrompt.Kind.QUESTION -> {
                    val several = form.questions.size > 1
                    form.questions.forEachIndexed { q, question ->
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            val headed = several && !question.header.isNullOrBlank()
                            if (headed) Txt(question.header!!.uppercase(), Type.caption.weight(FontWeight.SemiBold), colours.secondary, if (q == 0) besideFold else Modifier)
                            Box(if (q == 0 && !headed) besideFold else Modifier) { QuestionText(question.question) }
                            for (option in form.options(q)) {
                                if (form.answersOnTap) {
                                    ChoiceButton(option, choiceCards(form.options(q)), enabled = can && !sending, sending = sending && tapped == option.n) {
                                        tapped = option.n
                                        send(listOf(PromptAnswer(pick = option.n)))
                                    }
                                } else {
                                    OptionCard(option, picked = form.picked(q, option.n), multi = form.isMulti(q), enabled = can && !sending) { form.tap(q, option.n) }
                                }
                            }
                            if (can && form.offersOther(q)) WordsField("Type something", form.typed(q), form.typing(q), !sending) { form.type(q, it) }
                        }
                    }
                    if (can && (!form.answersOnTap || form.typing(0))) {
                        SendButton(if (form.isMulti(0) && !several) "Done" else "Send", form.complete && !sending) { form.answers()?.let { send(it) } }
                    }
                    if (!can) Txt(terminal, Type.caption, colours.secondary)
                }
                BlockedPrompt.Kind.PERMISSION, BlockedPrompt.Kind.PLAN -> {
                    if (prompt.kind == BlockedPrompt.Kind.PERMISSION) {
                        val tool = prompt.tool
                        Box(if (tool?.detail != null) besideFoldWide else besideFold) {
                            if (tool != null) ToolAsked(tool) else Txt("Tool call", Type.subheadline.weight(FontWeight.SemiBold))
                        }
                    } else {
                        Txt("Plan to approve", Type.subheadline.weight(FontWeight.SemiBold), colours.label, besideFold)
                        prompt.plan?.let { Txt(it, Type.footnote, maxLines = 12) }
                    }
                    for (option in prompt.options) {
                        val words = option.takesFeedback || option.refusesWithWords
                        OptionCard(option, picked = words && form.wordsFor == option, multi = false, enabled = can && !sending) {
                            if (words) form.askWords(option) else send(listOf(PromptAnswer(pick = option.n)))
                        }
                        if (form.wordsFor == option) {
                            WordsField(if (option.takesFeedback) "What to change" else "What to do instead", form.words, true, !sending) { form.words = it }
                            SendButton("Send", form.wordsAnswer() != null && !sending) { form.wordsAnswer()?.let { (answer, then) -> send(listOf(answer), then) } }
                        }
                    }
                    // The node reads the choices off the session's screen a moment after the prompt shows.
                    if (!can || prompt.options.isEmpty()) Txt(terminal, Type.caption, colours.secondary)
                }
                BlockedPrompt.Kind.OTHER -> Txt("Waiting on a prompt in its terminal.", Type.footnote, colours.secondary)
            }
            problem?.let { Txt(it, Type.caption, colours.red) }
        }
        if (foldable && !folded) {
            FoldButton(false, colours.secondary, { folded = true }, Modifier.align(Alignment.TopEnd).padding(top = 6.dp, end = 6.dp))
        }
    }
}

/**
 * A question the agent asked without stopping (sc-10287), on a card of its own colour: the session keeps working while
 * it waits. Filled in as a blocked prompt's questions are: one question with one pick has its choices as buttons, sent
 * on a tap, as in Needs you (Nathan, 11 Dec); the rest are picked, then sent with Send, which also sends typed words.
 * Dismiss ends it without an answer. It goes from the chat once the
 * agent has the answer. A question outlives its session: on an ended one, the card says answering resumes it.
 */
@Composable
internal fun FormView(session: Session, form: SessionForm, chats: Chats) {
    val answers = remember(form) { PromptForm(form.asPrompt()) }
    val scope = rememberCoroutineScope()
    // The question stays until its session takes the answer (then it leaves the lists): a spinner while it goes, why
    // not when it's refused or the fleet can't be reached (sc-11445). What was picked and typed stays.
    val state = chats.formState(session, form)
    val busy = state == Chats.FormState.Sending || state == Chats.FormState.Unreached
    val open = !busy
    val mark = formSessionMark(session)
    var folded by rememberSaveable(form.id) { mutableStateOf(false) }
    // The choice tapped on a question that answers on a tap, so its spinner shows while the answer goes.
    var tapped by remember(form.id, form.version) { mutableStateOf<Int?>(null) }
    Column(
        Modifier.fillMaxWidth().background(colours.orange.copy(alpha = 0.1f), RoundedCornerShape(14.dp)).padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        val summary = form.title ?: form.questions.firstOrNull()?.question ?: form.topic ?: "Question"
        FoldRow(folded, summary, colours.secondary, toggle = { folded = !folded }) {
            form.topic?.let { Txt(it.uppercase(), Type.caption.weight(FontWeight.SemiBold), colours.warnInk, Modifier.weight(1f)) } ?: Spacer(Modifier.weight(1f))
        }
        if (folded) {
            FormProblem(state)
            return@Column
        }
        mark?.let { Txt(it, Type.caption, colours.secondary) }
        form.title?.let { Txt(it, Type.headline) }
        val several = form.questions.size > 1
        val go: (List<FormAnswer>) -> Unit = { given -> scope.launch { chats.answerForm(session, form, given) } }
        val dismiss: () -> Unit = { scope.launch { chats.dismissForm(session, form) } }
        if (form.oneClick) {
            StepView(form, open, busy, go, dismiss)
            FormProblem(state) { chats.dropQueuedForm(session, form) }
            return@Column
        }
        form.questions.forEachIndexed { q, question ->
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (several && question.header != null) Txt(question.header.uppercase(), Type.caption.weight(FontWeight.SemiBold), colours.secondary)
                QuestionText(question.question)
                for (option in answers.options(q)) {
                    if (answers.answersOnTap) {
                        ChoiceButton(option, choiceCards(answers.options(q)), enabled = open, sending = busy && tapped == option.n, recommended = question.recommended == option.n) {
                            tapped = option.n
                            go(form.answers(listOf(PromptAnswer(pick = option.n))))
                        }
                    } else {
                        OptionCard(option, picked = answers.picked(q, option.n), multi = answers.isMulti(q), enabled = open, recommended = question.recommended == option.n) {
                            answers.tap(q, option.n)
                        }
                    }
                }
                // Every question has a box to write in (Nathan, 9 Dec). Return starts a new line: the answer reaches the
                // agent as a message, line breaks and all. (A blocked session's menu keeps one line: its own box would
                // take a line break as Enter.)
                val placeholder = when (question.kind) {
                    SessionForm.Kind.TEXT -> "Your answer"
                    SessionForm.Kind.DONE -> "Write to the agent"
                    else -> "Or write your own"
                }
                WordsField(placeholder, answers.typed(q), answers.typing(q), open, lines = WORDS_LINES) { answers.type(q, it) }
            }
        }
        // A question that answers on a tap shows Send only for typed words.
        if (!answers.answersOnTap || answers.options(0).isEmpty() || answers.typed(0).isNotBlank()) {
            SendButton("Send", answers.complete && open, busy && tapped == null) {
                tapped = null
                val given = answers.answers() ?: return@SendButton
                go(form.answers(given))
            }
        }
        // Secondary to Send: ends the question without an answer, and its asker is told.
        DismissButton(open, dismiss)
        FormProblem(state) { chats.dropQueuedForm(session, form) }
    }
}

/** Why an answer hasn't gone: refused, or kept while the fleet can't be reached, with a way to stop and change it. */
@Composable
private fun FormProblem(state: Chats.FormState, drop: (() -> Unit)? = null) {
    when (state) {
        is Chats.FormState.Refused -> Notice(NoticeKind.ERROR, state.why)
        Chats.FormState.Unreached -> {
            Notice(NoticeKind.WARNING, ANSWER_UNREACHED)
            if (drop != null) StepLink("Change the answer", drop)
        }
        else -> {}
    }
}

/**
 * A step for the person (Nathan, 8 Dec, q_37), with a box to write in always open (Nathan, 9 Dec): its arrow sends the
 * words alone, for when it isn't done; Done answers it, with the words or without.
 */
@Composable
private fun StepView(form: SessionForm, open: Boolean, busy: Boolean, go: (List<FormAnswer>) -> Unit, dismiss: () -> Unit) {
    val typed = LocalStartTyped.current
    var note by remember(form.id, form.version) { mutableStateOf(typed ?: "") }
    // Which went, so the spinner stays on the one pressed until the fleet takes the answer.
    var sentDone by remember(form.id, form.version) { mutableStateOf(true) }
    QuestionText(form.questions[0].question)
    WordsField(
        "Write to the agent", note, note.isNotEmpty(), open, lines = WORDS_LINES, sending = busy && !sentDone,
        ready = typed != null, keyboard = typed == null, send = {
        sentDone = false
        go(form.stepAnswers(note, done = false))
    }) { note = it }
    SendButton("Done", open, busy && sentDone) {
        sentDone = true
        go(form.stepAnswers(note))
    }
    if (open) StepLink("Dismiss", dismiss)
}

@Composable
private fun StepLink(title: String, tap: () -> Unit) {
    Txt(
        title,
        Type.subheadline,
        colours.accent,
        Modifier.fillMaxWidth().clickable(remember { MutableInteractionSource() }, indication = null, onClick = tap).padding(vertical = 6.dp),
    )
}

/**
 * One option of a prompt, a card of its own so a few lines of description stay left-aligned; its preview below. A
 * single choice has a radio circle, a multiple choice a box to tick, and the picked one is outlined in the accent.
 */
@Composable
internal fun OptionCard(
    option: BlockedPrompt.Option,
    picked: Boolean,
    multi: Boolean,
    enabled: Boolean,
    recommended: Boolean = false,
    tap: () -> Unit,
) {
    val shape = RoundedCornerShape(14.dp)
    Column(
        Modifier
            .fillMaxWidth()
            // The whole card is the tap target: at least Material's 48 dp on Android.
            .heightIn(min = if (material) 48.dp else 0.dp)
            .graphicsLayer { alpha = if (enabled) 1f else 0.5f }
            .background(if (picked) colours.accentWash else colours.card, shape)
            .border(if (picked) 2.dp else 1.dp, if (picked) colours.accent else colours.separator, shape)
            .clickable(remember { MutableInteractionSource() }, indication = null, enabled = enabled, onClick = tap)
            .semantics { selected = picked }
            .padding(horizontal = 14.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row {
            Box(Modifier.padding(top = 1.dp)) { if (material) MaterialPick(picked, multi) else if (multi) TickBox(picked) else Radio(picked) }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Txt(option.label, Type.body.weight(FontWeight.SemiBold))
                if (recommended) {
                    Txt(
                        "Recommended",
                        Type.caption.weight(FontWeight.SemiBold),
                        colours.accent,
                        Modifier
                            .padding(vertical = 2.dp)
                            .border(1.dp, colours.accent.copy(alpha = 0.4f), RoundedCornerShape(50))
                            .padding(horizontal = 8.dp, vertical = 2.dp),
                        maxLines = 1,
                    )
                }
                option.description?.let { Txt(it, Type.subheadline, colours.secondary) }
            }
        }
        option.preview?.let { preview ->
            Box(Modifier.fillMaxWidth().background(colours.background, RoundedCornerShape(8.dp)).horizontalScroll(rememberScrollState())) {
                Txt(preview, Type.caption.mono(), modifier = Modifier.padding(10.dp), maxLines = 20)
            }
        }
    }
}

/**
 * A choice that answers on its own (one question, one pick): a button, sent on a tap, never a radio to pick and then
 * send (Nathan, 11 Dec: "why not just one tap on Yes, making it a blue button?"). One shape for the whole set
 * ([choiceCards]): pills when no choice has more to say, left-aligned cards, with the description or preview inside,
 * when any does, so the set reads as answers to one question. While its answer is on its way a spinner takes its
 * words, and the other choices wait.
 */
@Composable
internal fun ChoiceButton(option: BlockedPrompt.Option, card: Boolean, enabled: Boolean, sending: Boolean, recommended: Boolean = false, tap: () -> Unit) {
    val ink = Color.White
    val label: @Composable () -> Unit = {
        if (sending) {
            Spinner(Modifier.semantics { contentDescription = "Sending ${option.label}" }, size = 18.dp, colour = ink)
        } else {
            Txt(option.label, Type.body.weight(FontWeight.SemiBold), ink)
        }
    }
    val chip: @Composable () -> Unit = {
        Txt(
            "Recommended",
            Type.caption.weight(FontWeight.SemiBold),
            ink,
            Modifier.border(1.dp, ink.copy(alpha = 0.5f), RoundedCornerShape(50)).padding(horizontal = 8.dp, vertical = 2.dp),
            maxLines = 1,
        )
    }
    if (!card) {
        BigButton(enabled = enabled || sending, prominent = true, modifier = Modifier.fillMaxWidth(), go = { if (enabled) tap() }) {
            label()
            if (recommended && !sending) {
                Spacer(Modifier.width(8.dp))
                chip()
            }
        }
        return
    }
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    Column(
        Modifier
            .fillMaxWidth()
            .graphicsLayer { alpha = if (!enabled && !sending) 0.5f else if (pressed) 0.7f else 1f }
            .background(colours.accentFill, RoundedCornerShape(14.dp))
            .clickable(interaction, indication = null, enabled = enabled, onClick = tap)
            .semantics { role = Role.Button }
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            label()
            if (recommended && !sending) chip()
        }
        option.description?.let { Txt(it, Type.subheadline, ink.copy(alpha = 0.85f)) }
        option.preview?.let { preview ->
            Box(Modifier.fillMaxWidth().background(colours.background, RoundedCornerShape(8.dp)).horizontalScroll(rememberScrollState())) {
                Txt(preview, Type.caption.mono(), modifier = Modifier.padding(10.dp), maxLines = 20)
            }
        }
    }
}

/** Whether a question's choices are drawn as cards: any of them has a description or preview to show. */
internal fun choiceCards(options: List<BlockedPrompt.Option>): Boolean = options.any { it.description != null || it.preview != null }

/** A field for a prompt's typed answer, lit while it's the one chosen. */
@Composable
internal fun WordsField(
    placeholder: String,
    text: String,
    chosen: Boolean,
    enabled: Boolean,
    lines: Int = 1,
    corner: Dp = 12.dp,
    sending: Boolean = false,
    send: (() -> Unit)? = null,
    /** Set: the box takes the keyboard as it appears (the next item after an answer, ready to type in). */
    ready: Boolean = false,
    /** Off: the box takes the caret as it appears without the software keyboard (`-demoTyped`'s pictures). */
    keyboard: Boolean = true,
    change: (String) -> Unit,
) {
    val focus = remember { FocusRequester() }
    val keys = LocalSoftwareKeyboardController.current
    LaunchedEffect(ready) {
        if (ready) runCatching { focus.requestFocus() }
        // The keyboard comes up a beat after the focus.
        if (ready && !keyboard) repeat(3) { delay(400); keys?.hide() }
    }
    // On Android an answer's field is Material's outlined one. A box that sends (Write to the agent, Follow up) is a
    // chat composer, and keeps its own rounded box, as a messaging app's does (sc-11022).
    if (material && send == null) return MaterialWordsField(placeholder, text, chosen, enabled, lines, focus, change)
    Row(
        Modifier
            .fillMaxWidth()
            // A card on a hairline, as the screen's other cards; chosen with words, the line and a tint turn cobalt.
            .let { m ->
                val picked = chosen && text.isNotBlank()
                m.background(if (picked) colours.accent.copy(alpha = 0.08f) else colours.card, RoundedCornerShape(corner))
                    .border(1.dp, if (picked) colours.accent else colours.separator, RoundedCornerShape(corner))
            }
            .padding(start = 12.dp, end = if (send != null) 6.dp else 12.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.Bottom,
    ) {
        Field(placeholder, text, { if (enabled) change(it) }, FieldKind.MESSAGE, Modifier.weight(1f).padding(vertical = 6.dp).focusRequester(focus), style = Type.subheadline, lines = lines)
        // With a way to send, the message bar's round arrow sits at the right edge, and only once there are words.
        if (send != null && (sending || text.isNotBlank())) {
            Spacer(Modifier.width(8.dp))
            Box(
                Modifier
                    .size(30.dp)
                    .background(colours.accentFill, CircleShape)
                    .clickable(remember { MutableInteractionSource() }, indication = null, enabled = enabled && !sending, onClick = send)
                    .semantics { contentDescription = "Send" },
                contentAlignment = Alignment.Center,
            ) {
                if (sending) Spinner(Modifier.semantics { contentDescription = "Sending" }, size = 16.dp, colour = Color.White) else Symbol(Symbols.arrowUp, Color.White, 16.dp)
            }
        }
    }
}

/** How many lines a question's own-words box grows to before it scrolls. */
internal const val WORDS_LINES = 8

@Composable
private fun SendButton(
    title: String,
    enabled: Boolean,
    busy: Boolean = false,
    prominent: Boolean = true,
    modifier: Modifier = Modifier.fillMaxWidth(),
    go: () -> Unit,
) {
    BigButton(enabled = enabled && !busy, prominent = prominent, modifier = modifier, height = 42.dp, go = go) { ink ->
        // While it goes: a spinner in place of the words, so the button keeps its size.
        if (busy) Spinner(Modifier.semantics { contentDescription = "Sending your answer" }, size = 18.dp, colour = ink) else Txt(title, Type.subheadline.weight(FontWeight.SemiBold), ink)
    }
}

@Composable
private fun DismissButton(enabled: Boolean, go: () -> Unit) {
    // On Android a text button, as on the Needs you screen (sc-11022).
    if (material) return MaterialTextLink("Dismiss", top = 0.dp, bottom = 0.dp, enabled = enabled, go = go)
    BigButton(enabled = enabled, prominent = false, modifier = Modifier.fillMaxWidth(), height = 36.dp, go = go) { ink ->
        Txt("Dismiss", Type.subheadline, ink)
    }
}

/** What the fleet said about an answer just given: its session had ended, and was resumed or couldn't be. */
@Composable
internal fun FormNoteLine(text: String) {
    Txt(text, Type.caption, colours.secondary, Modifier.fillMaxWidth())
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

/** A single choice's radio circle: a ring, filled in the accent when picked. */
@Composable
private fun Radio(picked: Boolean) {
    val ring = if (picked) colours.accent else colours.tertiary
    val dot = colours.accentFill
    Canvas(Modifier.size(22.dp)) {
        val r = size.minDimension / 2
        drawCircle(ring, r - (if (picked) 2.dp else 1.5.dp).toPx() / 2, style = Stroke((if (picked) 2.dp else 1.5.dp).toPx()))
        if (picked) drawCircle(dot, 5.5.dp.toPx())
    }
}

/** A multiple choice's box to tick. */
@Composable
private fun TickBox(picked: Boolean) {
    Box(
        Modifier
            .size(22.dp)
            .background(if (picked) colours.accentFill else Color.Transparent, RoundedCornerShape(6.dp))
            .border(1.5.dp, if (picked) colours.accentFill else colours.tertiary, RoundedCornerShape(6.dp)),
        contentAlignment = Alignment.Center,
    ) { if (picked) Symbol(Symbols.checkmark, Color.White, 12.dp) }
}

/**
 * A question's words: its links open, and a long press selects or copies them (sc-10509). The first line is in the
 * display face; what follows it (a step's numbered list) is body text, so four lines don't read as one shout.
 */
@Composable
internal fun QuestionText(text: String) {
    val accent = colours.accent
    val (head, rest) = titleParts(text)
    val annotated = remember(head, accent) { Markdown.spans(head).annotated(accent) }
    val more = remember(rest, accent) { rest?.let { Markdown.spans(it).annotated(accent) } }
    SelectableText(text) {
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            BasicText(annotated, Modifier.fillMaxWidth(), style = Type.headline.copy(fontFamily = Faces.display, color = colours.label))
            more?.let { BasicText(it, Modifier.fillMaxWidth(), style = Type.body.copy(color = colours.label)) }
        }
    }
}

/**
 * The word under a message still on its way (sc-10512), or null while there's nothing to say: its machine offline
 * (for how long, and that it goes once it's back), the fleet's reason it can't take it yet, or that its machine hasn't
 * answered. Only an offline machine is said at once; the rest after the few seconds a message normally takes.
 */
internal fun onItsWay(node: Node?, sending: Boolean, why: String?, waited: Duration, now: Instant): String? = when {
    // It may have gone: the control plane asks its machine (sc-10645).
    why == SendOutcome.CHECKING && node?.away(now) == true -> "${offline(node, now)}. Whether it went is checked once it's back."
    why == SendOutcome.CHECKING -> "Checking whether it went"
    node?.away(now) == true -> "${offline(node, now)}. It goes once it's back."
    waited < 8.seconds -> null
    // Unlinked for a moment (a deploy of the plane, sc-10532): not offline yet.
    node?.online == false -> "Not delivered yet: its machine is reconnecting"
    why == SendOutcome.OFFLINE -> "Not delivered yet: its machine is offline. It goes once it's back."
    why != null -> "Not delivered yet: $why"
    sending -> "Waiting for its machine to answer"
    else -> null
}

/** A machine that's offline, and for how long when the fleet says when it last answered. */
internal fun offline(node: Node, now: Instant): String {
    val gone = node.lastSeenAt?.let { now - it } ?: return "${node.name} is offline"
    return when {
        gone < 1.minutes -> "${node.name} went offline just now"
        gone < 1.hours -> "${node.name} has been offline for ${gone.inWholeMinutes} min"
        gone < 1.days -> "${node.name} has been offline for ${gone.inWholeHours} h"
        else -> "${node.name} has been offline for ${gone.inWholeDays} d"
    }
}

/**
 * The top of a question card (sc-10514): unfolded, `lead` and the fold button; folded, the one line it asks, which
 * opens it again on a tap, so the person can go on chatting and answer later.
 */
@Composable
private fun FoldRow(
    folded: Boolean,
    summary: String,
    tint: Color,
    toggle: () -> Unit,
    lead: @Composable RowScope.() -> Unit = { Spacer(Modifier.weight(1f)) },
) {
    val tap = toggle
    Row(
        Modifier
            .fillMaxWidth()
            .then(if (folded) Modifier.clickable(remember { MutableInteractionSource() }, indication = null, onClick = tap) else Modifier),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (folded) Txt(summary, Type.subheadline.weight(FontWeight.SemiBold), colours.label, Modifier.weight(1f), maxLines = 1) else lead()
        FoldButton(folded, tint, tap)
    }
}

/** The chevron that folds a card to one line, or opens it again. */
@Composable
private fun FoldButton(folded: Boolean, tint: Color, toggle: () -> Unit, modifier: Modifier = Modifier) {
    Box(
        modifier
            .size(28.dp)
            .clickable(remember { MutableInteractionSource() }, indication = null, onClick = toggle)
            .semantics { contentDescription = if (folded) "Show the question" else "Fold the question" },
        contentAlignment = Alignment.Center,
    ) {
        Symbol(if (folded) Symbols.chevronDown else Symbols.chevronUp, tint, 13.dp)
    }
}

/**
 * Tells when a finger has been held still for a long press (where a text selection starts) and when it lifts. It only
 * watches (the Initial pass, nothing consumed), so the selection, taps and links still get every event.
 */
internal fun Modifier.holdStopsScrolling(holding: (Boolean) -> Unit): Modifier = pointerInput(Unit) {
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
        val slop = viewConfiguration.touchSlop
        // True when the finger lifted or moved before the long press: a tap or a scroll, not a hold.
        val ended = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
            var over = false
            while (!over) {
                val change = awaitPointerEvent(PointerEventPass.Initial).changes.firstOrNull { it.id == down.id }
                over = change == null || !change.pressed || (change.position - down.position).getDistance() > slop
            }
            true
        }
        if (ended != null) return@awaitEachGesture
        holding(true)
        try {
            while (awaitPointerEvent(PointerEventPass.Initial).changes.any { it.pressed }) {
                // Held: the selection follows the finger.
            }
        } finally {
            holding(false)
        }
    }
}
