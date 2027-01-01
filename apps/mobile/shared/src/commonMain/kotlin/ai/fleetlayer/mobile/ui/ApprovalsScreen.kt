package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.text.BasicText
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.withStyle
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
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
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
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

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
fun ApprovalScreen(id: String, back: () -> Unit, next: () -> Unit = back) {
    val model = LocalModel.current
    val approvals = model.approvals
    // Opened before the fleet has loaded (a tapped notification, a started app): wait for this phone's key, which
    // decides, rather than leaving at once.
    if (approvals == null || approvals.decider == null) {
        Blank()
        return
    }
    val scope = rememberCoroutineScope()
    val detail = remember(approvals, id) { ApprovalDetail(approvals, scope, id) }
    LaunchedEffect(detail) { detail.follow() }
    // Decided, here or elsewhere: the next item opens in its place.
    LaunchedEffect(detail.gone) { if (detail.gone) next() }
    val shown = detail.shown
    // Which button was pressed (Approve is true), while its decision is on its way.
    var pressed by remember(id) { mutableStateOf<Boolean?>(null) }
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
                    ApprovalContent(shown, Modifier.padding(horizontal = DETAIL_SIDE).padding(top = 16.dp, bottom = 12.dp))
                    // Words for the agent that asked, deciding nothing (Nathan, 9 Dec): how he redirects it.
                    SayBox(shown.request.from, Modifier.padding(horizontal = DETAIL_SIDE))
                } else if (detail.problem == null) {
                    Box(Modifier.fillMaxWidth().padding(top = 60.dp), contentAlignment = Alignment.Center) { Spinner() }
                }
            }
            ScrollBar(scroll, bottom = 140.dp + LocalBottomClearance.current)
            DecisionBar(detail, pressed, Modifier.align(Alignment.BottomCenter)) { approve ->
                pressed = approve
                scope.launch {
                    try {
                        detail.decide(approve)
                    } finally {
                        pressed = null
                    }
                }
            }
        }
    }
}

/** A request's margin, wider than a list's, like the system's readable width. */
private val DETAIL_SIDE = 20.dp

/** Refuse and Approve, over the tab bar, with what went wrong above them. */
@Composable
private fun DecisionBar(detail: ApprovalDetail, pressed: Boolean?, modifier: Modifier, decide: (Boolean) -> Unit) {
    val shown = detail.shown
    Column(
        modifier
            .fillMaxWidth()
            .background(colours.chatBar)
            .padding(start = DETAIL_SIDE, end = DETAIL_SIDE, top = 10.dp, bottom = LocalBottomClearance.current + if (material) 10.dp else (-2).dp), // Android's clearance has no room to spare
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        detail.problem?.let { Txt(it, Type.footnote, colours.red, align = TextAlign.Center) }
        if (shown != null && !shown.decides) {
            // One they see but someone else decides: their agent's that goes to an admin, someone else's browser takeover.
            Txt(Copy.Approval.someoneElseDecides, Type.footnote, colours.secondary, align = TextAlign.Center)
        } else {
            val enabled = shown != null && !detail.busy && pressed == null
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                BigButton(enabled = enabled, prominent = false, go = { decide(false) }) { ink ->
                    if (pressed == false) {
                        Spinner(Modifier.semantics { contentDescription = "Sending" }, size = 18.dp, colour = ink)
                    } else {
                        Txt(Copy.Approval.deny, Type.body, ink, maxLines = 1)
                    }
                }
                BigButton(enabled = enabled, prominent = true, modifier = Modifier.weight(1f), go = { decide(true) }) { ink ->
                    if (pressed == true) {
                        Spinner(Modifier.semantics { contentDescription = "Sending" }, size = 18.dp, colour = ink)
                    } else {
                        Symbol(Symbols.presence, ink, 20.dp)
                        Spacer(Modifier.width(12.dp))
                        Txt(Copy.Approval.approve, Type.body, ink, maxLines = 1)
                    }
                }
            }
        }
    }
}

/**
 * A large capsule button: the accent filled for the one that matters (grey while it can't be pressed), a grey one
 * beside it. `content` is told the colour its words take. On Android, Material's filled and tonal buttons.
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
    if (material) return MaterialBigButton(enabled, prominent, modifier, height, go, content)
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val fill = when {
        prominent && enabled -> colours.accentFill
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
 * A detail the control plane wrote from what it stored (a proposed change): read in its parts, the outside-data warning,
 * who proposes what, the agent's one line marked as its words, the diff, then the whole new text, each box scrolling.
 * A detail that doesn't read as its parts shows every line as written, under "From Fleetlayer".
 */
@Composable
private fun FleetlayersDetail(detail: FleetlayerDetail) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        val parts = detail.parts
        parts?.outside?.let { Notice(NoticeKind.WARNING, it) }
        detail.reason?.takeIf { it.isNotEmpty() }?.let { reason ->
            DetailBox(spacing = 4.dp) {
                AgentWords(reason, Type.callout, selectable = true)
            }
        }
        // Everything under this heading is the control plane's own words, built from what it stored.
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Caps("From Fleetlayer")
            if (parts == null) {
                CodeBox(detail.lines)
            } else {
                BasicText(withCode(parts.summary), style = Type.subheadline.copy(color = colours.secondary))
                Spacer(Modifier.height(2.dp))
                Txt("The change", Type.footnote.weight(FontWeight.SemiBold), colours.secondary)
                CodeBox(parts.change, hunks = true)
                Spacer(Modifier.height(2.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Txt("The new text in full", Type.footnote.weight(FontWeight.SemiBold), colours.secondary)
                    Spacer(Modifier.width(8.dp))
                    Txt(parts.fullNote, Type.footnote, colours.tertiary, maxLines = 1)
                }
                CodeBox(parts.full.mapIndexed { n, text -> FleetlayerDetail.Line(n, text) })
            }
        }
    }
}

/** Lines in the code face in a box that scrolls, a diff's added and removed lines tinted. */
/** The control plane's words with each `backticked` name in the monospaced face, as a message's code is, without its backticks. */
internal fun withCode(text: String): AnnotatedString {
    val code = SpanStyle(fontFamily = monospaced)
    return buildAnnotatedString {
        // An odd number of backticks leaves the last one as written.
        val pieces = text.split('`')
        pieces.forEachIndexed { n, piece ->
            when {
                // Prose is typeset after the code before it (its last character); code is drawn as written.
                n % 2 == 0 -> append(typeset(piece, pieces.getOrNull(n - 1)?.lastOrNull()))
                n == pieces.lastIndex -> append("`${typeset(piece, '`')}")
                else -> withStyle(code) { append(piece) }
            }
        }
    }
}

@Composable
private fun CodeBox(lines: List<FleetlayerDetail.Line>, hunks: Boolean = false) {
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
                lines.forEachIndexed { n, line ->
                    // A diff's hunk headers ("@@ -2,3 +2,4 @@") say nothing to a reader: the first is left out, and
                    // each later one becomes a thin rule between hunks. Every other line of a diff starts with a
                    // space, "+" or "-", so nothing else can be taken for one.
                    if (hunks && line.text.startsWith("@@")) {
                        if (n > 0) Box(Modifier.fillMaxWidth().padding(vertical = 5.dp).height(1.dp).background(colours.separator))
                        return@forEachIndexed
                    }
                    val (ink, tint) = when (line.mark) {
                        FleetlayerDetail.Mark.ADDED -> colours.okInk to colours.green.copy(alpha = 0.12f)
                        FleetlayerDetail.Mark.REMOVED -> colours.badInk to colours.red.copy(alpha = 0.12f)
                        null -> colours.label to Color.Transparent
                    }
                    Txt(
                        line.text.ifEmpty { " " },
                        Type.caption.mono().copy(letterSpacing = 0.05.sp, lineHeight = 16.sp),
                        ink,
                        Modifier.fillMaxWidth().background(tint).padding(horizontal = 4.dp),
                    )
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
