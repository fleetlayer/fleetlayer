package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.ApprovalDetail
import ai.fleetlayer.mobile.app.Approvals
import ai.fleetlayer.mobile.app.SummaryReading
import ai.fleetlayer.mobile.core.ApprovalAnswer
import ai.fleetlayer.mobile.core.ApproverKey
import ai.fleetlayer.mobile.core.Copy
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.EnrolDetail
import ai.fleetlayer.mobile.core.FleetlayerDetail
import ai.fleetlayer.mobile.core.RevealDetail
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** What waits for the person's say-so, read every few seconds while the tab is on screen. */
@Composable
fun ApprovalsScreen(open: (String) -> Unit) {
    val model = LocalModel.current
    val approvals = model.approvals
    DisposableEffect(approvals) {
        approvals?.watching = true
        onDispose { approvals?.watching = false }
    }
    val pending = approvals?.pending.orEmpty()
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) {
        TopTitle("Approvals")
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val list = rememberLazyListState()
            ScrollsToTop(list)
            LazyColumn(Modifier.headerFade { list.scrolled() }, state = list, contentPadding = PaddingValues(top = 4.dp, bottom = LocalBottomClearance.current)) {
                itemsIndexed(pending, key = { _, row -> row.id }) { i, row ->
                    CardRow(
                        Place.of(i, pending.size),
                        padding = Measure.rowInsets(false),
                        minHeight = Measure.rowHeight(false),
                        onClick = { open(row.id) },
                    ) {
                        Column(
                            Modifier.weight(1f).padding(vertical = Measure.rowPadding(false)),
                            verticalArrangement = Arrangement.spacedBy(Measure.lineGap(false)),
                        ) {
                            // The line names who's asking, so it isn't repeated under it.
                            LineText(row.parts, row.line, Measure.name(false), maxLines = 3)
                            row.agentDetail?.takeIf { it.isNotBlank() }?.let { AgentWords(it, Type.footnote, maxLines = 2) }
                            if (row.strong == true || row.createdAt != null) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    if (row.strong == true) {
                                        Symbol(Symbols.lockFill, colours.secondary, 12.dp)
                                        Spacer(Modifier.width(6.dp))
                                    }
                                    row.createdAt?.let { at -> AskedAt(at, Measure.detail(false), colours.secondary) }
                                }
                            }
                        }
                        Spacer(Modifier.width(12.dp))
                        Chevron()
                    }
                }
            }
            if (pending.isEmpty()) {
                if (approvals?.enrolment?.active == false) {
                    Unavailable("Waiting to be confirmed", Symbols.personBadgeKey)
                } else {
                    Empty("Nothing waiting for you")
                }
            }
        }
    }
}

/** When a request was made, kept current while it's on screen. */
@Composable
fun AskedAt(ms: Long, style: androidx.compose.ui.text.TextStyle, colour: Color, modifier: Modifier = Modifier) {
    val now by produceState(DisplayClock.now) {
        while (true) {
            delay(30.seconds)
            value = DisplayClock.now
        }
    }
    Txt(askedAt(ms, now), style, colour, modifier)
}

/**
 * One request: fetched from the control plane by its ID, drawn from what came back, and decided by signing that same
 * value. Nothing but the ID comes in, so nothing whoever opened it passed along can be shown or signed.
 */
@Composable
fun ApprovalScreen(id: String, back: () -> Unit) {
    val model = LocalModel.current
    val approvals = model.approvals
    if (approvals == null) {
        LaunchedEffect(Unit) { back() }
        Blank()
        return
    }
    val scope = rememberCoroutineScope()
    val detail = remember(approvals, id) { ApprovalDetail(approvals, scope, id) }
    LaunchedEffect(detail) { detail.follow() }
    LaunchedEffect(detail.gone) { if (detail.gone) back() }
    val shown = detail.shown
    Pushed("", back, background = colours.screen) {
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val scroll = rememberScrollState()
            ScrollsToTop(scroll)
            Column(Modifier.fillMaxSize().headerFade(colours.screen) { scroll.value.toFloat() }.windowInsetsPadding(WindowInsets.ime.only(WindowInsetsSides.Bottom)).verticalScroll(scroll).padding(bottom = 140.dp + LocalBottomClearance.current)) {
                if (shown != null) {
                    (approvals.enrolment?.fleet ?: shown.fleet?.takeIf { approvals.chain != null })?.let { fleet ->
                        Row(Modifier.padding(horizontal = DETAIL_SIDE).padding(bottom = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                            Symbol(Symbols.building, colours.secondary, 15.dp)
                            Spacer(Modifier.width(8.dp))
                            Txt(fleet.name, Type.footnote, colours.secondary, maxLines = 1)
                        }
                    }
                    ApprovalContent(shown, Modifier.padding(horizontal = DETAIL_SIDE, vertical = 16.dp))
                    // Words for the agent that asked, deciding nothing (Nathan, 9 Dec): how he redirects it.
                    SayBox(shown.request.from, Modifier.padding(horizontal = DETAIL_SIDE).padding(top = 8.dp))
                } else if (detail.problem == null) {
                    Box(Modifier.fillMaxWidth().padding(top = 60.dp), contentAlignment = Alignment.Center) { Spinner() }
                }
            }
            DecisionBar(detail, Modifier.align(Alignment.BottomCenter)) { approve -> scope.launch { detail.decide(approve) } }
        }
    }
}

/** A request's margin, wider than a list's, like the system's readable width. */
private val DETAIL_SIDE = 20.dp

/** Refuse and Approve, over the tab bar, with what went wrong above them. */
@Composable
private fun DecisionBar(detail: ApprovalDetail, modifier: Modifier, decide: (Boolean) -> Unit) {
    val shown = detail.shown
    Column(
        modifier
            .fillMaxWidth()
            .background(colours.chatBar)
            .padding(start = DETAIL_SIDE, end = DETAIL_SIDE, top = 10.dp, bottom = LocalBottomClearance.current - 2.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        detail.problem?.let { Txt(it, Type.footnote, colours.red, align = TextAlign.Center) }
        if (shown != null && !shown.decides) {
            // One they see but someone else decides: their agent's that goes to an admin, someone else's browser takeover.
            Txt(Copy.Approval.someoneElseDecides, Type.footnote, colours.secondary, align = TextAlign.Center)
        } else {
            val enabled = shown != null && !detail.busy
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                BigButton(enabled = enabled, prominent = false, go = { decide(false) }) { ink ->
                    Txt(Copy.Approval.deny, Type.body, ink, maxLines = 1)
                }
                BigButton(enabled = enabled, prominent = true, modifier = Modifier.weight(1f), go = { decide(true) }) { ink ->
                    Symbol(Symbols.faceid, ink, 20.dp)
                    Spacer(Modifier.width(12.dp))
                    Txt(Copy.Approval.approve, Type.body, ink, maxLines = 1)
                }
            }
        }
    }
}

/**
 * A large capsule button: the accent filled for the one that matters (grey while it can't be pressed), a grey one
 * beside it. `content` is told the colour its words take.
 */
@Composable
fun BigButton(
    enabled: Boolean,
    prominent: Boolean,
    modifier: Modifier = Modifier,
    height: Dp = 50.dp,
    go: () -> Unit,
    content: @Composable (Color) -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val fill = when {
        prominent && enabled -> colours.accent
        prominent -> colours.fillTertiary
        // The bordered button: the system's glass.
        else -> colours.bar
    }
    val ink = when {
        prominent && enabled -> Color.White
        prominent -> colours.tertiary
        else -> colours.accent
    }
    Row(
        modifier
            .height(height)
            .graphicsLayer { alpha = if (!enabled && !prominent) 0.4f else if (pressed) 0.7f else 1f }
            .background(fill, RoundedCornerShape(50))
            .clickable(interaction, indication = null, enabled = enabled, onClick = go)
            .padding(horizontal = 20.dp),
        horizontalArrangement = Arrangement.Center,
        verticalAlignment = Alignment.CenterVertically,
    ) { content(ink) }
}

/**
 * Everything a request has, as the control plane sent it: the plain line, who asks, the target, how long an approval
 * holds, and the detail: the asker's own, marked as its own, or one the control plane wrote, shown as Fleetlayer's.
 * Drawn only from a fetched [ApprovalAnswer].
 */
@Composable
fun ApprovalContent(answer: ApprovalAnswer, modifier: Modifier = Modifier) {
    val request = answer.request
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        LineText(answer.parts, answer.line, Type.headline)
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            // Who asks, unless the sentence already starts with them in the same words (nearly always).
            if (!answer.askedByOpensLine) Fact("Asked by", answer.askedBy ?: request.from)
            Row {
                Txt("Asked", Type.callout, colours.secondary, Modifier.width(80.dp).alignBy(FirstBaseline))
                AskedAt(request.createdAt, Type.callout, colours.label, Modifier.alignBy(FirstBaseline))
            }
            Fact("Target", request.to, mono = true)
            Fact("Holds", request.holds)
        }
        val device = if (request.enrols != null) EnrolDetail.parse(request.detail) else null
        val text = request.detail
        when {
            // The control plane wrote this detail itself: the device asking to approve as the person.
            device != null -> DetailBox {
                Fact("Device", device.name)
                Fact("From", device.node)
                Fact("Approves", device.signFingerprint, mono = true)
                Fact("Reads", device.readFingerprint, mono = true)
                Txt(
                    "Approve only if you're setting that device up now and it shows these two fingerprints.",
                    Type.footnote,
                    colours.secondary,
                    Modifier.padding(top = 4.dp),
                )
            }
            request.detailIsFleetlayers && !text.isNullOrEmpty() -> FleetlayersDetail(FleetlayerDetail.from(text))
            !text.isNullOrEmpty() -> DetailBox {
                // The asker wrote this part: it's shown, never trusted, beside the bar that marks an agent's words.
                val reveal = RevealDetail.parse(text)
                if (reveal != null) {
                    reveal.why?.takeIf { it.isNotEmpty() }?.let { AgentWords(it, Type.body) }
                    reveal.command?.takeIf { it.isNotEmpty() }?.let { Fact("Runs", it, mono = true) }
                    reveal.cwd?.takeIf { it.isNotEmpty() }?.let { Fact("In", it, mono = true) }
                    Fact(if (reveal.refs.size == 1) "Secret" else "Secrets", reveal.refs.joinToString("\n"), mono = true)
                } else {
                    AgentWords(text, Type.callout, selectable = true)
                }
            }
        }
        // A sensitive tool's request: what the agent wrote, kept apart from Fleetlayer's words above, and marked as its.
        request.agentDetail?.takeIf { it.isNotBlank() }?.let { AgentWords(it, Type.callout, selectable = true) }
    }
}

/**
 * Words an agent wrote on its request, as the control plane keeps them apart from its own (`agentDetail`): beside an
 * orange bar, so they never read as Fleetlayer's. No heading says whose they are (Nathan, 8 Dec 2026: "it's
 * obvious"). Shown, never trusted.
 */
@Composable
fun AgentWords(text: String, style: androidx.compose.ui.text.TextStyle, maxLines: Int = Int.MAX_VALUE, selectable: Boolean = false) {
    Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
        Box(Modifier.width(3.dp).fillMaxHeight().background(colours.orange, RoundedCornerShape(2.dp)))
        Spacer(Modifier.width(9.dp))
        Column(Modifier.weight(1f)) {
            if (selectable) {
                SelectionContainer { Txt(text, style, colours.label, maxLines = maxLines) }
            } else {
                Txt(text, style, colours.label, maxLines = maxLines)
            }
        }
    }
}

/**
 * A detail the control plane wrote from what it stored (a proposed change: the diff, then the whole new text): the
 * agent's one line on its own, marked as its words, then every line as written, in a box that scrolls.
 */
@Composable
private fun FleetlayersDetail(detail: FleetlayerDetail) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        detail.reason?.takeIf { it.isNotEmpty() }?.let { reason ->
            DetailBox(spacing = 4.dp) {
                AgentWords(reason, Type.callout, selectable = true)
            }
        }
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Caps("From Fleetlayer")
            Box(
                Modifier
                    .fillMaxWidth()
                    .heightIn(max = 340.dp)
                    .background(colours.fillQuaternary, RoundedCornerShape(8.dp))
                    .verticalScroll(rememberScrollState())
                    .padding(6.dp),
            ) {
                SelectionContainer {
                    Column {
                        for (line in detail.lines) {
                            val ink = when (line.mark) {
                                FleetlayerDetail.Mark.ADDED -> colours.green
                                FleetlayerDetail.Mark.REMOVED -> colours.red
                                null -> colours.label
                            }
                            Txt(
                                line.text.ifEmpty { " " },
                                Type.caption.mono().copy(letterSpacing = 0.05.sp, lineHeight = 16.sp),
                                ink,
                                Modifier
                                    .fillMaxWidth()
                                    .background(if (line.mark == null) Color.Transparent else ink.copy(alpha = 0.12f))
                                    .padding(horizontal = 4.dp),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun DetailBox(spacing: Dp = 6.dp, content: @Composable ColumnScope.() -> Unit) {
    Column(
        Modifier.fillMaxWidth().background(colours.fillQuaternary, RoundedCornerShape(8.dp)).padding(10.dp),
        verticalArrangement = Arrangement.spacedBy(spacing),
        content = content,
    )
}

/** A small heading in capitals, as the iPhone's uppercased caption. */
@Composable
private fun Caps(text: String) {
    Txt(text.uppercase(), Type.caption, colours.secondary)
}

/** Code's face at the callout size, without the proportional face's tracking, as the iPhone sets it. */
private val monoCallout = Type.callout.mono().copy(letterSpacing = 0.sp, lineHeight = 21.sp)

/** Fingerprints' face: code's at the body size. */
private val monoBody = Type.body.mono().copy(letterSpacing = 0.sp, lineHeight = 22.sp)

/** A name and its value, the names in a column of their own. */
@Composable
private fun Fact(name: String, value: String, mono: Boolean = false) {
    Row {
        Txt(name, Type.callout, colours.secondary, Modifier.width(80.dp).alignBy(FirstBaseline))
        SelectionContainer(Modifier.alignBy(FirstBaseline)) { Txt(value, if (mono) monoCallout else Type.callout) }
    }
}

/** Settings' page for letting this phone answer what agents wait on. */
@Composable
fun ApproverSettings(back: () -> Unit) {
    val model = LocalModel.current
    val approvals = model.approvals
    val scope = rememberCoroutineScope()
    var removing by remember { mutableStateOf<ApproverKey?>(null) }
    // Kept fresh while the page shows: a new device's wait, and the other devices, change from elsewhere.
    LaunchedEffect(approvals) {
        while (approvals != null) {
            approvals.readDevices()
            delay(5.seconds)
        }
    }
    val busy = approvals?.busy == true
    Pushed("Approve from this phone", back) {
        FormScroll(Modifier.graphicsLayer { alpha = if (busy) 0.6f else 1f }) {
            val enrolment = approvals?.enrolment
            if (enrolment != null) {
                // What to do comes first, above the fingerprints it talks about.
                val header = when {
                    !enrolment.active && approvals.confirmed && approvals.hasAnother -> "Now approve it on a device that already approves."
                    !enrolment.active -> "Check the sign-in page shows these two fingerprints, then tap They match and confirm with your passkey."
                    else -> approvals.listed?.approvesFrom(DisplayClock.now)?.let { from ->
                        "Approves from ${clockTime(from, weekday = false)}. It can refuse now."
                    }
                }
                if (header != null) {
                    Txt(
                        header,
                        Type.footnote,
                        colours.secondary,
                        Modifier.padding(start = Measure.cardSide + Measure.rowSide, end = Measure.cardSide + Measure.rowSide, top = 20.dp, bottom = 8.dp),
                    )
                }
                FormSection(gap = if (header != null) 0.dp else SECTION_GAP) {
                    row { Fingerprint(it, "Approves", enrolment.signFingerprint) }
                    row { Fingerprint(it, "Reads", enrolment.readFingerprint) }
                }
                if (!enrolment.active) {
                    FormSection { row { ButtonRow(it, "Open the sign-in page", enabled = !busy) { scope.launch { approvals.confirm() } } } }
                }
                approvals.reading?.takeIf { enrolment.active }?.let { reading -> Reader(approvals, reading, enrolment.key) }
                FormSection { row { ButtonRow(it, "Remove from this phone", colours.red, enabled = !busy) { scope.launch { approvals.removeHere() } } } }
                val others = approvals.devices.filter { it.id != enrolment.key }
                if (others.isNotEmpty()) {
                    FormSection(header = "Your other devices") {
                        for (device in others) {
                            row { place ->
                                SwipeRow(place, "Remove", { removing = device }) {
                                    Column(Modifier.weight(1f).padding(vertical = 7.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                        Txt(device.name, Type.body, maxLines = 1)
                                        Txt(note(device), Type.footnote, colours.secondary, maxLines = 1)
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                FormSection(footer = "When an agent needs your say-so, approve it here with $presenceCheck.") {
                    row { ButtonRow(it, "Set up", enabled = approvals != null && !busy) { scope.launch { approvals?.setUp() } } }
                }
            }
            (approvals?.problem ?: approvals?.ended)?.let { problem ->
                FormSection { row { FormRow(it) { Txt(problem, Type.body, colours.red) } } }
            }
        }
    }
    removing?.let { device ->
        Confirm(
            "Remove ${device.name}?",
            "It stops approving for good.",
            "Remove",
            act = { scope.launch { approvals?.remove(device) } },
            dismiss = { removing = null },
        )
    }
}

/** A key's fingerprint, its name over it, in the monospaced face. */
@Composable
private fun Fingerprint(place: Place, name: String, value: String) {
    FormRow(place, minHeight = 52.dp) {
        Column(Modifier.weight(1f).padding(vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Txt(name, monoBody)
            Txt(value, monoBody, colours.secondary)
        }
    }
}

/**
 * This phone as a reader of what the person's machines seal for her (sc-10382): offered by itself once, right after
 * the key comes to count here, and a row to do it later. The fingerprint is the one the sign-in page shows.
 */
@Composable
private fun Reader(approvals: Approvals, reading: SummaryReading, keyID: String) {
    val scope = rememberCoroutineScope()
    val added = reading.isAdded(keyID)
    LaunchedEffect(approvals.justActive) {
        val approver = approvals.approver
        if (approvals.justActive && !added && approver != null) {
            approvals.justActive = false
            reading.add(approver)
        }
    }
    // Adding again stays offered once added: the phone can't see a removal on the sign-in service's devices page, and
    // an "added" it was sent back with may not have been the page's.
    FormSection(footer = reading.fingerprint?.let { "The sign-in page shows $it." }) {
        if (added) row { ValueRow(it, "Sealed sessions", "Read here") }
        row {
            ButtonRow(it, if (added) "Add this phone again" else "Read sealed sessions here", enabled = !reading.busy) {
                approvals.approver?.let { approver -> scope.launch { reading.add(approver) } }
            }
        }
    }
    reading.problem?.let { problem -> FormSection { row { FormRow(it) { Txt(problem, Type.body, colours.red) } } } }
}

/** One line about another device: whether it approves yet, and when it last did. */
private fun note(device: ApproverKey, now: Instant = DisplayClock.now): String {
    if (!device.isActive) return "Waiting to be confirmed"
    device.approvesFrom(now)?.let { return "Approves from ${clockTime(it, weekday = false)}" }
    val used = device.lastUsedAt ?: return "Not used yet"
    return "Used ${inWords(Instant.fromEpochMilliseconds(used), now)}"
}
