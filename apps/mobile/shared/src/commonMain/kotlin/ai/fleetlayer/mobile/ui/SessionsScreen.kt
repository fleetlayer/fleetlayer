package ai.fleetlayer.mobile.ui

import androidx.compose.ui.platform.LocalUriHandler
import ai.fleetlayer.mobile.app.Link
import ai.fleetlayer.mobile.app.Reach
import ai.fleetlayer.mobile.app.justFinishedFor
import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.IconChoice
import ai.fleetlayer.mobile.core.find
import ai.fleetlayer.mobile.core.fold
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Grouping
import ai.fleetlayer.mobile.core.Copy
import ai.fleetlayer.mobile.core.RowSize
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.SessionOrder
import ai.fleetlayer.mobile.core.SessionSection
import ai.fleetlayer.mobile.core.UsageTrend
import ai.fleetlayer.mobile.core.needsYou
import ai.fleetlayer.mobile.core.outOfUsage
import ai.fleetlayer.mobile.core.parseTime
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.TranscriptSearch
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.homeAsTilde
import ai.fleetlayer.mobile.core.searched
import ai.fleetlayer.mobile.core.statusMark
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.coroutines.cancellation.CancellationException
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** A search of the transcripts, for the text it was asked for. */
private data class Found(val text: String, val answer: TranscriptSearch? = null, val problem: String? = null) {
    companion object {
        fun words(error: APIError): String = when (error) {
            APIError.TooManyRequests -> "Ten searches a minute at most. Try again in a moment."
            APIError.NotFound -> "This fleet's control plane doesn't search transcripts yet."
            APIError.Unreachable -> "Couldn't reach the fleet."
            is APIError.Refused -> error.reason
            is APIError.Conflict -> error.reason
            is APIError.VersionMismatch -> error.reason
            APIError.SignedOut -> "This device was removed."
            APIError.NodeOffline, is APIError.Server -> "The search failed. Try again in a moment."
            APIError.Unreadable -> "The answer couldn't be read."
        }
    }
}

/**
 * The fleet's sessions, grouped, with the search box over them. Tapping one opens it (`open`, by its ID). The made-up
 * fleet's pictures can open it searching for `startSearch`.
 */
@Composable
fun SessionsScreen(open: (String) -> Unit, startSearch: String? = null, startPage: String? = null) {
    val model = LocalModel.current
    var search by rememberSaveable { mutableStateOf(startSearch ?: "") }
    var searchOn by remember { mutableStateOf(startSearch != null) }
    var found by remember { mutableStateOf<Found?>(null) }
    var choosingView by remember { mutableStateOf(startPage == "view" || startPage == "view.custom" || startPage == "groups") }
    var startingNew by remember { mutableStateOf(startPage == "new" || startPage?.startsWith("new.") == true) }
    var iconFor by remember { mutableStateOf<Session?>(null) }
    // The planning session's icon (`-demoPage icon`), once the list has it.
    if (startPage == "icon") {
        LaunchedEffect(model.loaded) { if (model.loaded && iconFor == null) iconFor = model.fleet.sessions.firstOrNull { it.name == "planning" } }
    }
    var now by remember { mutableStateOf(DisplayClock.now) }
    val scope = rememberCoroutineScope()
    val focus = LocalFocusManager.current
    val list = rememberLazyListState()
    ScrollsToTop(list)
    val lifting = remember { SessionDrag() }
    var origin by remember { mutableStateOf(Offset.Zero) }

    // "Just finished" ends by the clock, not by anything the control plane sends.
    LaunchedEffect(Unit) {
        while (true) {
            delay(10.seconds)
            now = DisplayClock.now
        }
    }
    LaunchedEffect(search) { if (search.isEmpty()) found = null }
    // The keyboard goes as soon as the list moves.
    LaunchedEffect(list.isScrollInProgress) { if (list.isScrollInProgress) focus.clearFocus() }

    // What every session said, searched for the text in the box: on asking, never as it's typed (the fleet takes ten
    // searches a minute).
    fun searchTranscripts() {
        val text = search.trim()
        if (text.isEmpty() || (found?.text == text && found?.problem == null)) return
        TranscriptSearch.problem(text)?.let {
            found = Found(text, problem = it)
            return
        }
        found = Found(text)
        scope.launch {
            val answer = try {
                Found(text, answer = model.search(text))
            } catch (e: APIError) {
                Found(text, problem = Found.words(e))
            }
            if (found?.text == text) found = answer
        }
    }

    LaunchedEffect(model.loaded) { if (startSearch != null && model.loaded) searchTranscripts() }

    val typed = search.isNotBlank()
    // From the moment the box is tapped: the sessions come up under it, with nothing between.
    val searching = typed || searchOn
    val sections = remember(model.sections, search) { searched(model.sections, search) }
    val compact = model.settings.size == RowSize.COMPACT

    val top: @Composable ColumnScope.() -> Unit = {
        Top(
            search = search,
            change = { search = it },
            searchOn = searchOn,
            focused = { searchOn = it },
            submit = { searchTranscripts() },
            cancel = {
                search = ""
                focus.clearFocus()
            },
            chooseView = { choosingView = true },
            newSession = { startingNew = true },
        )
    }
    val body: @Composable ColumnScope.() -> Unit = {
        Box(Modifier.weight(1f).fillMaxWidth().onGloballyPositioned { origin = it.positionInRoot() }) {
          CompositionLocalProvider(LocalDrag provides lifting) {
            LazyColumn(Modifier.headerFade { list.scrolled() }, state = list, contentPadding = PaddingValues(top = 4.dp, bottom = LocalBottomClearance.current)) {
                val mismatch = model.mismatch
                if (model.link == Link.OUTDATED && mismatch != null) {
                    item("outdated") { Outdated(mismatch) }
                }
                if (model.link == Link.WAITING || model.link == Link.SIGNED_OUT) {
                    item("link") {
                        CardRow(Place.alone, Modifier.padding(top = 16.dp), minHeight = 44.dp) {
                            val signedOut = model.link == Link.SIGNED_OUT
                            Symbol(if (signedOut) Symbols.personCropCircleBadgeXmark else Symbols.wifiSlash, colours.secondary, 16.dp)
                            Spacer(Modifier.width(10.dp))
                            Txt(if (signedOut) "This device was removed" else "Waiting for network…", Type.footnote, colours.secondary)
                        }
                    }
                }
                if (model.loaded && model.sections.isNotEmpty() && !searching) {
                    item("counts") { Counts(now) }
                    val waiting = model.fleet.sessions.count { it.running && it.outOfUsage }
                    if (waiting > 0) item("usage-wait") { UsageWait(waiting, now) }
                }
                sections.forEachIndexed { index, section ->
                    sessionSection(section, index == 0, typed, compact, now, open, iconFor = { iconFor = it })
                }
                if (typed) transcripts(search.trim(), found, ask = { searchTranscripts() }, open = open)
                // Away a while, not only relinking after a deploy of the plane (sc-10532).
                val offline = model.fleet.nodes.filter { it.away(now) }
                if (offline.isNotEmpty() && !searching) {
                    item("offline-header") { SectionHeader("Offline", top = 31.dp) }
                    itemsIndexed(offline, key = { _, node -> "offline:${node.name}" }) { i, node ->
                        CardRow(Place.of(i, offline.size), lineStart = 50.dp, minHeight = 52.dp) {
                            Symbol(Symbols.wifiSlash, colours.secondary, 19.dp)
                            Spacer(Modifier.width(14.dp))
                            Txt(node.name, Type.body, colours.secondary, maxLines = 1)
                        }
                    }
                }
            }
          }
            ScrollBar(list, bottom = LocalBottomClearance.current)
            // The dragged row, lifted under the finger.
            lifting.session?.let { session ->
                val density = LocalDensity.current
                val shape = RoundedCornerShape(Measure.cardCorner)
                Row(
                    Modifier
                        .offset {
                            IntOffset(
                                (lifting.bounds.left - origin.x + lifting.at.x - lifting.start.x).roundToInt(),
                                (lifting.bounds.top - origin.y + lifting.at.y - lifting.start.y).roundToInt(),
                            )
                        }
                        .width(with(density) { lifting.bounds.width.toDp() })
                        .shadow(18.dp, shape, ambientColor = colours.shadow, spotColor = colours.shadow)
                        .background(colours.card, shape)
                        .padding(Measure.rowInsets(compact)),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    SessionRow(session, now, showsNode = showsMachine(model.settings), modifier = Modifier.weight(1f))
                }
            }
            when {
                !model.loaded && model.link == Link.CONNECTING -> Spinner(Modifier.align(Alignment.Center))
                model.loaded && model.sections.isEmpty() ->
                    Empty(Copy.Empty.Sessions.title, Copy.Empty.Sessions.body)
                typed && sections.isEmpty() && TranscriptSearch.problem(search) != null ->
                    Unavailable("No Results for “${search.trim()}”", Symbols.search, "Check the spelling or try a new search.")
            }
        }
    }
    // Android: the title is Material's medium top app bar's (sc-13385), with the view and new-session buttons in it,
    // and the search row pinned under it.
    if (material) {
        MaterialRoot(
            "Sessions",
            actions = {
                MaterialBarButton(Symbols.filter, "View") { choosingView = true }
                if (model.loaded && model.client != null) MaterialBarButton(Symbols.plus, "New session") { startingNew = true }
            },
            pinned = top,
            content = body,
        )
    } else {
        Column(Modifier.fillMaxSize().background(colours.background)) {
            top()
            body()
        }
    }
    if (startingNew) NewSessionSheet(dismiss = { startingNew = false }, open = open, picture = startPage?.takeIf { it.startsWith("new.") })
    if (choosingView) ViewSheet(dismiss = { choosingView = false }, start = if (startPage == "groups") Route.Groups else null)
    iconFor?.let { session ->
        val address = session.address
        val rest = model.fleet.sessions.filter { it.address != address }
        val own = model.settings.imageIcons[address]?.let { IconChoice(image = it) } ?: model.view.icons[address]?.let { IconChoice(icon = it) }
        IconEditor(
            session.name,
            own,
            dismiss = { iconFor = null },
            others = rest.map { it.name },
            saveOthers = { part, icon ->
                val wanted = fold(part.trim()).text
                model.setIcon(icon, rest.filter { wanted.isNotEmpty() && fold(it.name).find(wanted) != null }.map { it.address })
            },
        ) { icon -> model.setIcon(icon, listOf(address)) }
    }
    model.viewProblem?.let { Alert("Not saved", it, dismiss = { model.viewProblem = null }) }
}

/** The tab's title over the search box and the view button; the title makes way while the person searches. */
@Composable
private fun Top(
    search: String,
    change: (String) -> Unit,
    searchOn: Boolean,
    focused: (Boolean) -> Unit,
    submit: () -> Unit,
    cancel: () -> Unit,
    chooseView: () -> Unit,
    newSession: () -> Unit,
) {
    val model = LocalModel.current
    val requester = remember { FocusRequester() }
    // On Android the row is pinned under the bar, and takes the bar's tint from there.
    Column(Modifier.fillMaxWidth().then(if (material) Modifier else Modifier.background(colours.background).tapsToTop().statusBarsPadding())) {
        if (!material && !searchOn && search.isEmpty()) {
            Txt(
                "Sessions",
                Type.largeTitle,
                modifier = Modifier.padding(start = Measure.side + 2.7.dp, end = Measure.side, top = Measure.titleTop),
                maxLines = 1,
            )
        }
        Row(
            Modifier
                .fillMaxWidth()
                .padding(start = 16.dp, end = 16.dp, top = if (material) 4.dp else Measure.titleTop, bottom = Measure.titleBottom),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (model.accounts.size > 1 && !searchOn && search.isEmpty()) Fleets()
            Row(
                Modifier
                    .weight(1f)
                    .height(40.dp)
                    .background(colours.fillTertiary, RoundedCornerShape(12.dp))
                    .clickable(remember { MutableInteractionSource() }, indication = null) { requester.requestFocus() }
                    .padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
            ) {
                Symbol(Symbols.search, colours.secondary, 18.dp)
                Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                    if (search.isEmpty()) Txt("Search", Type.body, colours.secondary, maxLines = 1)
                    BasicTextField(
                        value = search,
                        onValueChange = change,
                        singleLine = true,
                        textStyle = Type.body.copy(color = colours.label),
                        cursorBrush = SolidColor(colours.accent),
                        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false, imeAction = ImeAction.Search, platformImeOptions = nativeTextInput),
                        keyboardActions = KeyboardActions(onSearch = { submit() }),
                        modifier = Modifier.fillMaxWidth().focusRequester(requester).onFocusChanged { focused(it.isFocused) },
                    )
                }
                if (search.isNotEmpty()) {
                    Box(Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { change("") }) {
                        Symbol(Symbols.clear, colours.secondary, 20.dp)
                    }
                }
            }
            if (searchOn || search.isNotEmpty()) {
                Txt("Cancel", Type.body, colours.accent, Modifier.clickable(remember { MutableInteractionSource() }, indication = null, onClick = cancel), maxLines = 1)
            } else if (!material) {
                Box(
                    Modifier.size(40.dp).clickable(remember { MutableInteractionSource() }, indication = null, onClick = chooseView),
                    contentAlignment = Alignment.Center,
                ) { Symbol(Symbols.filter, colours.accent, 24.dp) }
                if (model.loaded && model.client != null) {
                    Box(
                        Modifier.size(40.dp).clickable(remember { MutableInteractionSource() }, indication = null, onClick = newSession),
                        contentAlignment = Alignment.Center,
                    ) { Symbol(Symbols.plus, colours.accent, 22.dp) }
                }
            }
        }
    }
}

/** Which fleet is shown, with the others a tap away: only when the phone is signed in to several. */
@Composable
private fun Fleets() {
    val model = LocalModel.current
    var open by remember { mutableStateOf(false) }
    val others = model.waiting.values.sum()
    Box {
        Box(
            Modifier.size(40.dp).background(colours.fillTertiary, RoundedCornerShape(12.dp)).clickable { open = true },
            contentAlignment = Alignment.Center,
        ) {
            Txt(model.current?.host?.take(1)?.uppercase() ?: "F", Type.subheadline.copy(fontWeight = FontWeight.SemiBold))
        }
        // Something waits on the person in a fleet that isn't the one shown.
        if (others > 0) MarkView(StatusMark.NEEDS_YOU, 9.dp, Modifier.align(Alignment.TopEnd).offset(3.dp, (-3).dp))
        if (open) {
            Menu(
                model.accounts.map { account ->
                    val n = model.waiting[account.id] ?: 0
                    MenuItem(if (n > 0) "${account.host} · $n waiting" else account.host, chosen = account == model.current) { model.show(account) }
                },
                dismiss = { open = false },
            )
        }
    }
}

/**
 * The fleet at a glance: one square per running session in its state's colour (up to [GLANCE_SQUARES], then how many
 * more), and how many need the person, are working, or have finished since they looked.
 */
@Composable
private fun Counts(now: Instant) {
    val model = LocalModel.current
    val counts = model.counts(now)
    val marks = model.fleet.sessions.filter { it.running }.map { statusMark(it, now, model.settings.justFinishedFor) }.glanceOrder()
    Column(Modifier.fillMaxWidth().padding(start = 20.dp, end = 20.dp, top = 18.dp, bottom = 4.dp)) {
        // The counts centre on the squares alone: how many more is a line of its own under them (Nathan, 10 Dec).
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(18.dp)) {
            if (marks.isNotEmpty()) {
                Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                    marks.take(GLANCE_SQUARES).chunked(4).forEach { line ->
                        Row(horizontalArrangement = Arrangement.spacedBy(5.dp)) { line.forEach { MarkView(it, 14.dp, glyphs = false) } }
                    }
                }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                listOf(
                    Triple(counts.needYou, if (counts.needYou == 1) "needs you" else "need you", colours.warnInk),
                    Triple(counts.working, "working", colours.accent),
                    Triple(counts.finished, "done", colours.green),
                ).forEach { (n, title, ink) ->
                    Column {
                        Txt("$n", Type.count.copy(fontFeatureSettings = "tnum"), if (n == 0) colours.tertiary else ink, maxLines = 1)
                        Spacer(Modifier.height(3.dp))
                        Txt(title, Type.footnote, colours.secondary, maxLines = 1)
                    }
                }
            }
        }
        if (marks.size > GLANCE_SQUARES) {
            Txt("+${marks.size - GLANCE_SQUARES}", Type.caption.weight(FontWeight.SemiBold), colours.secondary, Modifier.padding(top = 5.dp), maxLines = 1)
        }
    }
}

/**
 * A session being dragged onto a group (Custom grouping), as the iPhone's list lets a row be dragged: held, lifted
 * under the finger, and dropped on a group's heading or any of its rows.
 */
@Stable
private class SessionDrag {
    var session: Session? by mutableStateOf(null)
        private set

    /** Where the row was and where the finger is, in the window's coordinates. */
    var bounds: Rect by mutableStateOf(Rect.Zero)
        private set
    var start: Offset by mutableStateOf(Offset.Zero)
        private set
    var at: Offset by mutableStateOf(Offset.Zero)
        private set

    /** The section under the finger, by its ID: its heading lights up. */
    var target: String? by mutableStateOf(null)
        private set

    /** Each heading's and row's place, with the section it drops into. */
    private val places = HashMap<String, Pair<SessionSection, Rect>>()

    fun place(key: String, section: SessionSection, bounds: Rect) {
        places[key] = section to bounds
    }

    fun forget(key: String) {
        places.remove(key)
    }

    fun begin(session: Session, bounds: Rect, at: Offset) {
        this.session = session
        this.bounds = bounds
        start = at
        this.at = at
        target = null
    }

    fun move(to: Offset) {
        at = to
        target = under(to)?.id
    }

    /** Ends the drag: the section it was dropped on, if any. */
    fun end(): SessionSection? {
        val dropped = if (target != null) under(at) else null
        session = null
        target = null
        return dropped
    }

    private fun under(point: Offset): SessionSection? = places.values.firstOrNull { it.second.contains(point) }?.first
}

private val LocalDrag = staticCompositionLocalOf { SessionDrag() }

private fun LazyListScope.sessionSection(
    section: SessionSection,
    first: Boolean,
    typed: Boolean,
    compact: Boolean,
    now: Instant,
    open: (String) -> Unit,
    iconFor: (Session) -> Unit,
) {
    val title = section.title
    item("header:${section.id}") {
        val model = LocalModel.current
        val key = "${model.settings.grouping.raw}:${section.id}"
        // A search looks inside folded sections too.
        val folded = title != null && key in model.settings.collapsed && !typed
        if (title != null) {
            GroupHeader(section, title, folded, first, LocalDrag.current.target == section.id) {
                val collapsed = model.settings.collapsed
                model.settings = model.settings.copy(collapsed = if (folded) collapsed - key else collapsed + key)
            }
        } else {
            Spacer(Modifier.height(if (first) 16.dp else 32.dp))
        }
    }
    itemsIndexed(section.sessions, key = { _, s -> "session:${section.id}:${s.id}" }) { i, session ->
        val model = LocalModel.current
        val key = "${model.settings.grouping.raw}:${section.id}"
        val folded = title != null && key in model.settings.collapsed && !typed
        if (!folded) {
            SessionCard(session, section, Place.of(i, section.sessions.size), compact, now, open, iconFor)
        }
    }
}

/**
 * A group's heading: tapping it folds the group shut, and folded it still says how much is in it and whether anything
 * waits. Grouped by node, a long press offers Restart sessions (sc-10469), and the heading says how far one has got.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun GroupHeader(section: SessionSection, title: String, folded: Boolean, first: Boolean, targeted: Boolean, toggle: () -> Unit) {
    val turn by animateFloatAsState(if (folded) 0f else 90f, tween(200))
    val drag = LocalDrag.current
    val key = "header:${section.id}"
    DisposableEffect(key) { onDispose { drag.forget(key) } }
    val model = LocalModel.current
    val scope = rememberCoroutineScope()
    val node = model.fleet.nodes.find { it.name == title }?.takeIf { model.settings.grouping == Grouping.NODE && it.online == true }
    val agents = section.sessions.filter { it.running && it.harness in setOf("claude", "codex") }
    val needing = agents.count { it.restartNeeded.isNotEmpty() }
    var menu by remember { mutableStateOf(false) }
    var asking by remember { mutableStateOf<Boolean?>(null) }
    var said by remember { mutableStateOf<String?>(null) }
    Row(
        Modifier
            .fillMaxWidth()
            .padding(start = Measure.cardSide + 4.dp, end = Measure.cardSide + Measure.rowSide, top = if (first) 18.dp else 22.dp, bottom = 6.dp)
            .onGloballyPositioned { drag.place(key, section, it.boundsInRoot()) }
            // Where a dragged session would go.
            .background(if (targeted) colours.accent.copy(alpha = 0.18f) else Color.Transparent, RoundedCornerShape(8.dp))
            .combinedClickable(
                remember { MutableInteractionSource() }, indication = null, onClick = toggle,
                onLongClick = {
                    val roll = node?.restarting
                    if (node != null && (roll?.canStop == true || (agents.isNotEmpty() && roll?.ended != false))) menu = true
                },
            )
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        // Grouped by machine, whether it's online, as a dot before its name.
        model.fleet.nodes.find { it.name == title }?.takeIf { model.settings.grouping == Grouping.NODE }?.let {
            Box(Modifier.size(7.dp).background(if (it.online == true) colours.green else colours.tertiary, CircleShape))
        }
        section.icon?.let { IconSquare(it, 18.dp) }
        // The name and its fold chevron together; the count sits at the far edge.
        Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Txt(title, Type.group, colours.secondary, Modifier.weight(1f, fill = false), maxLines = 1)
            Symbol(Symbols.chevron, colours.tertiary, 10.dp, Modifier.rotate(turn))
        }
        val named = { id: String -> section.sessions.find { it.sessionId == id }?.let { it.tab ?: it.title } }
        (said ?: node?.restarting?.words(named))?.let { Txt(it, Type.footnote, colours.secondary, maxLines = 1) }
        // Stop restarting (sc-10491): only for whoever started it; the session under way finishes first.
        val stop = { name: String ->
            scope.launch {
                said = try {
                    model.client?.stopNodeRestart(name)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: APIError) {
                    "Not stopped: ${e.message ?: "it couldn't be reached"}"
                }
                delay(6.seconds)
                said = null
            }
        }
        if (menu) {
            Menu(
                buildList {
                    if (node?.restarting?.canStop == true) {
                        add(MenuItem("Stop restarting", Symbols.stopFill) { stop(title) })
                    } else {
                        if (needing > 0) add(MenuItem("Restart the $needing that need it", Symbols.arrowClockwise) { asking = true })
                        add(MenuItem("Restart all ${agents.size} sessions", Symbols.arrowClockwise) { asking = false })
                    }
                },
                dismiss = { menu = false },
                place = MenuPlace.BELOW_END,
            )
        }
        asking?.let { needed ->
            val n = if (needed) needing else agents.size
            Confirm(
                "Restart ${if (n == 1) "1 session" else "$n sessions"} on $title?",
                "Each closes and comes back in its tab, one at a time. A working one waits for its turn to end.",
                "Restart", destructive = false,
                act = {
                    scope.launch {
                        said = try {
                            model.client?.restartNode(title, needed)
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: APIError) {
                            "Not restarted: ${e.message ?: "it couldn't be reached"}"
                        }
                        delay(6.seconds)
                        said = null
                    }
                },
                dismiss = { asking = null },
            )
        }
        if (folded && section.sessions.any { it.needsYou }) MarkView(StatusMark.NEEDS_YOU, 9.dp)
        Txt("${section.sessions.size}", Type.footnote.copy(fontFeatureSettings = "tnum"), colours.tertiary)
    }
}

/** An action a row shows when it's swiped. */
private class SwipeAction(val title: String, val symbol: ImageVector, val tint: Color, val act: () -> Unit)

/**
 * A session's row on its card: tapped it opens, swiped from the leading edge it's marked read or unread, from the
 * trailing edge muted or unmuted, and a long press offers its icon and group.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SessionCard(session: Session, section: SessionSection, place: Place, compact: Boolean, now: Instant, open: (String) -> Unit, iconFor: (Session) -> Unit) {
    val model = LocalModel.current
    val lifting = LocalDrag.current
    val custom = model.settings.grouping == Grouping.CUSTOM
    val placeKey = "row:${section.id}:${session.id}"
    var bounds by remember { mutableStateOf(Rect.Zero) }
    DisposableEffect(placeKey) { onDispose { lifting.forget(placeKey) } }
    val mark = statusMark(session, now, model.settings.justFinishedFor)
    // Read and unread are about a finished turn: a session that's working, or one waiting on the person, has neither.
    val leading = if (mark != StatusMark.WORKING && mark != StatusMark.NEEDS_YOU) {
        SwipeAction(
            if (session.mark.unread) "Read" else "Unread",
            if (session.mark.unread) Symbols.circle else Symbols.circleFill,
            Color(model.settings.colour(StatusMark.UNREAD, dark = colours.dark)),
        ) { model.mark(session, read = session.mark.unread) }
    } else {
        null
    }
    val trailing = SwipeAction(
        if (session.mark.muted) "Unmute" else "Mute",
        if (session.mark.muted) Symbols.bell else Symbols.bellSlash,
        colours.gray,
    ) { model.mark(session, muted = !session.mark.muted) }
    var menu by remember { mutableStateOf(false) }
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val drag = remember { Animatable(0f) }
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val actionWidth = with(density) { 82.dp.toPx() }
    var width by remember { mutableStateOf(1f) }
    val separator = colours.separator
    val lineStart = Measure.rowSide + Measure.mark(compact) + Measure.rowGap(compact)

    Box(
        Modifier
            .padding(horizontal = Measure.cardSide)
            .fillMaxWidth()
            .clip(place.shape())
            .background(colours.card)
            .onSizeChanged { width = it.width.toFloat() }
            .onGloballyPositioned {
                bounds = it.boundsInRoot()
                lifting.place(placeKey, section, bounds)
            }
            // Lifted out while it's dragged.
            .graphicsLayer { alpha = if (lifting.session?.id == session.id) 0.4f else 1f }
            .drawWithContent {
                drawContent()
                if (!place.last) {
                    val y = size.height - 1.dp.toPx() / 2
                    drawLine(separator, Offset(lineStart.toPx(), y), Offset(size.width - Measure.rowSide.toPx(), y), 1.dp.toPx())
                }
            },
    ) {
        // The actions under the row, uncovered as it slides, the row's full height (matchParentSize: a plain
        // fillMaxHeight in a list has no height to fill, and left the action inset from the row's edges).
        if (drag.value > 0f && leading != null) {
            Box(Modifier.matchParentSize()) {
                ActionButton(leading, Modifier.align(Alignment.CenterStart).fillMaxHeight().width(with(density) { drag.value.toDp() }))
            }
        }
        if (drag.value < 0f) {
            Box(Modifier.matchParentSize()) {
                ActionButton(trailing, Modifier.align(Alignment.CenterEnd).fillMaxHeight().width(with(density) { (-drag.value).toDp() }))
            }
        }
        Row(
            Modifier
                .offset { IntOffset(drag.value.roundToInt(), 0) }
                .fillMaxWidth()
                .background(if (pressed) pressedColour() else colours.card)
                .pointerInput(leading != null) {
                    detectHorizontalDragGestures(
                        onDragEnd = {
                            scope.launch {
                                val x = drag.value
                                when {
                                    // A long swipe does the first action at once, as the system's does.
                                    x > width * 0.55f && leading != null -> {
                                        drag.animateTo(width, tween(160))
                                        leading.act()
                                        drag.animateTo(0f, tween(240))
                                    }
                                    x < -width * 0.55f -> {
                                        drag.animateTo(-width, tween(160))
                                        trailing.act()
                                        drag.animateTo(0f, tween(240))
                                    }
                                    x > actionWidth / 2 && leading != null -> drag.animateTo(actionWidth, tween(200))
                                    x < -actionWidth / 2 -> drag.animateTo(-actionWidth, tween(200))
                                    else -> drag.animateTo(0f, tween(200))
                                }
                            }
                        },
                        onDragCancel = { scope.launch { drag.animateTo(0f) } },
                    ) { change, amount ->
                        change.consume()
                        val next = drag.value + amount
                        scope.launch { drag.snapTo(if (leading == null) minOf(0f, next) else next) }
                    }
                }
                .clickable(interaction, indication = null) {
                    if (abs(drag.value) > 1f) {
                        scope.launch { drag.animateTo(0f, tween(200)) }
                    } else {
                        open(session.id)
                    }
                }
                // A long press: the menu, or in Custom grouping a drag onto another group (the menu when it's let go
                // without moving). Inside the tap, so it takes the release from it.
                .pointerInput(custom, session.id) {
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        val early = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
                            var ended = false
                            while (!ended) {
                                val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                                ended = change == null || !change.pressed || change.isConsumed ||
                                    (change.position - down.position).getDistance() > viewConfiguration.touchSlop
                            }
                            true
                        }
                        if (early != null) return@awaitEachGesture
                        if (custom) lifting.begin(session, bounds, bounds.topLeft + down.position)
                        var moved = false
                        while (true) {
                            val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                            change.consume()
                            if (!change.pressed) break
                            if ((change.position - down.position).getDistance() > viewConfiguration.touchSlop) moved = true
                            if (custom) lifting.move(bounds.topLeft + change.position)
                        }
                        val target = if (custom) lifting.end() else null
                        if (!moved) {
                            menu = true
                        } else if (target != null && model.view.group(session.address)?.id != target.group) {
                            model.changeView { it.moved(session.address, target.group) }
                        }
                    }
                }
                .heightIn(min = Measure.rowHeight(compact))
                .padding(Measure.rowInsets(compact)),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            // No chevron: every row opens, and the time sits at the edge as in the proposal.
            SessionRow(session, now, showsNode = showsMachine(model.settings), modifier = Modifier.weight(1f))
        }
        if (menu) {
            val items = buildList {
                add(MenuItem("Icon", Symbols.appBadge) { iconFor(session) })
                if (model.settings.grouping == Grouping.CUSTOM && model.view.groups.isNotEmpty()) {
                    val address = session.address
                    val current = model.view.group(address)?.id
                    for (group in model.view.groups) {
                        add(MenuItem(group.label, Symbols.folder, chosen = group.id == current) { model.changeView { it.moved(address, group.id) } })
                    }
                    if (current != null) add(MenuItem("Ungrouped") { model.changeView { it.moved(address, null) } })
                }
            }
            Menu(items, dismiss = { menu = false })
        }
    }
}

@Composable
private fun pressedColour(): Color = if (colours.dark) Color(0xFF3A3A3C) else Color(0xFFD1D1D6)

@Composable
private fun ActionButton(action: SwipeAction, modifier: Modifier) {
    Box(modifier.background(action.tint).clickable { action.act() }, contentAlignment = Alignment.Center) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Symbol(action.symbol, Color.White, 20.dp)
            Txt(action.title, Type.footnote.copy(fontWeight = FontWeight.Medium), Color.White, maxLines = 1)
        }
    }
}

/** A session's name and line, its mark and icon, and when it last changed. */
@Composable
fun SessionRow(session: Session, now: Instant, showsNode: Boolean, modifier: Modifier = Modifier) {
    val model = LocalModel.current
    val mark = statusMark(session, now, model.settings.justFinishedFor)
    val compact = model.settings.size == RowSize.COMPACT
    val icon = model.icon(session)
    val density = LocalDensity.current
    val bold = mark == StatusMark.UNREAD || mark == StatusMark.NEEDS_YOU || mark == StatusMark.JUST_FINISHED
    val nameAndLine: @Composable () -> Unit = {
        Column(verticalArrangement = Arrangement.spacedBy(Measure.lineGap(compact))) {
            Row(Modifier.fillMaxWidth()) {
                Row(Modifier.weight(1f).alignByBaseline(), verticalAlignment = Alignment.CenterVertically) {
                    Txt(
                        session.name,
                        Measure.name(compact).copy(fontWeight = if (bold) FontWeight.SemiBold else FontWeight.Normal),
                        modifier = Modifier.weight(1f, fill = false),
                        maxLines = 1,
                    )
                    if (session.mark.muted) {
                        Spacer(Modifier.width(6.dp))
                        Symbol(Symbols.bellSlashFill, colours.tertiary, 11.dp)
                    }
                    // Questions the agent asked without stopping: it's still working, so this isn't its status mark.
                    if (model.chats?.forms(session)?.isNotEmpty() == true) {
                        Spacer(Modifier.width(6.dp))
                        QuestionBadge()
                    }
                }
                Spacer(Modifier.width(8.dp))
                session.changedAt?.let {
                    Txt(shortly(it, now), Type.caption.copy(fontFeatureSettings = "tnum"), colours.tertiary, Modifier.alignByBaseline(), maxLines = 1)
                }
            }
            val line = session.summary ?: if (showsNode) null else session.cwd?.let { homeAsTilde(it, model.user(session)) }
            if (line != null) Txt(line, Measure.detail(compact), colours.secondary, maxLines = if (compact) 1 else 2)
        }
    }
    // The machine, who shared it and a pause: under the name and line, never moving the mark or icon.
    val foot = listOfNotNull(session.node.takeIf { showsNode }, session.sharedBy?.let { "shared by $it" })
    val pause = session.pausedForUsage
    // At its usage limit: said plainly in grey, since it carries on by itself (sc-12808).
    val outOfUsage = pause == null && mark == StatusMark.OUT_OF_USAGE
    val extras: @Composable () -> Unit = {
        if (foot.isNotEmpty()) Txt(foot.joinToString(" · "), Type.caption, colours.tertiary, maxLines = 1)
        pause?.let {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                // Grey, as "Out of usage" is: usage is left and the tiers keep it, so nothing waits on the person (sc-13062).
                Symbol(Symbols.pauseCircleFill, colours.secondary, 13.dp)
                Txt(paused(it, now), Type.caption, colours.secondary, maxLines = 1)
            }
        }
        if (outOfUsage) Txt(Copy.Status.outOfUsage, Type.caption, colours.secondary, maxLines = 1)
    }
    val hasExtras = foot.isNotEmpty() || pause != null || outOfUsage
    val markSize = Measure.mark(compact)
    val gap = Measure.rowGap(compact)
    if (icon == null) {
        Row(modifier.padding(vertical = Measure.rowPadding(compact)), horizontalArrangement = Arrangement.spacedBy(gap)) {
            // The mark's foot sits 3 points under the name's baseline.
            val nameStyle = Measure.name(compact)
            val baseline = with(density) { (nameStyle.lineHeight.toDp() + nameStyle.fontSize.toDp() * 0.7f) / 2 }
            MarkView(mark, markSize, Modifier.padding(top = baseline - markSize + 3.dp))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(Measure.lineGap(compact))) {
                nameAndLine()
                if (hasExtras) extras()
            }
        }
    } else {
        // The mark and the icon sit at the middle of the name and line (sc-12468), the icon as tall as those two.
        val iconSize = if (compact) 34.dp else 40.dp
        Column(modifier.padding(vertical = Measure.rowPadding(compact)), verticalArrangement = Arrangement.spacedBy(Measure.lineGap(compact))) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(gap)) {
                MarkView(mark, markSize)
                IconView(icon, iconSize)
                Box(Modifier.weight(1f)) { nameAndLine() }
            }
            if (hasExtras) {
                Column(Modifier.padding(start = markSize + gap + iconSize + gap), verticalArrangement = Arrangement.spacedBy(Measure.lineGap(compact))) {
                    extras()
                }
            }
        }
    }
}

/** Whether rows name their machine: the person's setting, unless the list's groups are machines already. */
internal fun showsMachine(settings: ViewSettings): Boolean =
    settings.showMachine && settings.grouping != Grouping.MACHINE && settings.grouping != Grouping.NODE

private fun LazyListScope.transcripts(text: String, found: Found?, ask: () -> Unit, open: (String) -> Unit) {
    if (TranscriptSearch.problem(text) != null && found?.text != text) return
    item("transcripts-header") { SectionHeader("Transcripts", top = 9.dp) }
    val mine = found?.takeIf { it.text == text }
    when {
        mine == null -> item("transcripts-ask") {
            CardRow(Place.alone, onClick = ask, minHeight = 44.dp) {
                Symbol(Symbols.textMagnifyingGlass, colours.accent, 18.dp)
                Spacer(Modifier.width(12.dp))
                Txt("Search transcripts", Type.body, colours.accent)
            }
        }
        mine.problem != null -> item("transcripts-problem") {
            CardRow(Place.alone, minHeight = 44.dp) { Txt(mine.problem, Type.body, colours.secondary) }
        }
        mine.answer != null -> {
            val answer = mine.answer
            val terms = TranscriptSearch.terms(text)
            if (answer.hits.isEmpty()) {
                item("transcripts-none") { CardRow(Place.alone, minHeight = 44.dp) { Txt("Nothing found", Type.body, colours.secondary) } }
            }
            itemsIndexed(answer.hits, key = { _, hit -> "hit:${hit.id}" }) { i, hit ->
                val model = LocalModel.current
                val session = model.session(hit.session)
                CardRow(
                    Place.of(i, answer.hits.size),
                    onClick = if (session == null) null else ({
                        model.reach = Reach(hit.session, hit.agentId, hit.offset)
                        open(hit.session)
                    }),
                ) {
                    HitRow(hit, hit.tab ?: session?.name ?: hit.sessionId.take(8), terms, gone = session == null)
                }
            }
            val notes = notes(answer)
            if (notes.isNotEmpty()) {
                item("transcripts-notes") {
                    SectionFooter {
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) { notes.forEach { Txt(it, Type.footnote, colours.secondary) } }
                    }
                }
            }
        }
        else -> item("transcripts-wait") {
            CardRow(Place.alone, minHeight = 44.dp) { Spinner() }
        }
    }
}

/** What a search couldn't cover, never left out: nodes not searched, nodes still indexing, and more hits than shown. */
private fun notes(answer: TranscriptSearch): List<String> = buildList {
    if (answer.missing.isNotEmpty()) add("Not searched: ${answer.missing.joinToString(", ") { "${it.node} (${it.why})" }}.")
    if (answer.indexing.isNotEmpty()) add("Still indexing, so searched newest first rather than ranked: ${answer.indexing.joinToString(", ")}.")
    if (answer.partial) add("There's more: add words to narrow it down.")
}

/** One place a search found: whose transcript, when, and the words around it, all as plain text. */
@Composable
private fun HitRow(hit: TranscriptSearch.Hit, name: String, terms: List<String>, gone: Boolean) {
    val icon = when (hit.kind) {
        "user" -> Symbols.personFill
        "peer" -> Symbols.arrowLeftArrowRight
        "assistant" -> Symbols.sparkle
        "tool", "result" -> Symbols.wrench
        else -> null
    }
    Column(Modifier.padding(top = 6.3.dp, bottom = 5.dp).graphicsLayer { alpha = if (gone) 0.6f else 1f }, verticalArrangement = Arrangement.spacedBy(1.7.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
            if (icon != null) Symbol(icon, colours.secondary, 14.dp)
            Txt(name, Type.subheadline.copy(fontWeight = FontWeight.SemiBold), maxLines = 1)
            Txt(if (hit.agentId == null) "@${hit.node}" else "@${hit.node} · subagent", Type.subheadline, colours.secondary, Modifier.weight(1f), maxLines = 1)
            hit.timestamp?.let { Txt(shortly(it), Type.caption.copy(fontFeatureSettings = "tnum"), colours.secondary, maxLines = 1) }
            if (!gone) Chevron(height = 11.dp)
        }
        // The excerpt as written, never read as markup, with the words searched for in bold.
        val text = hit.excerpt.replace("\n", " ")
        val label = colours.label
        val excerpt: AnnotatedString = buildAnnotatedString {
            append(text)
            for (range in TranscriptSearch.matches(terms, text)) {
                addStyle(SpanStyle(color = label, fontWeight = FontWeight.SemiBold), range.first, range.last + 1)
            }
        }
        // Lines of a paragraph sit further apart than one line's own height, as the iPhone sets them.
        WordText(excerpt, Type.subheadline.copy(color = colours.secondary, lineHeight = 20.sp), maxLines = 4)
    }
}

/** Grouping and order for Sessions, kept on the phone, with the pages of Settings that shape the list. */
@Composable
private fun ViewSheet(dismiss: () -> Unit, start: Route? = null) {
    val model = LocalModel.current
    val pages = rememberNavigator<Route>()
    pages.still = model.settings.still
    LaunchedEffect(Unit) { if (start != null && pages.entries.isEmpty()) pages.entries += start }
    Sheet("View", fraction = 0.52f, dismiss = dismiss, bar = false) {
        NavigationStack(
            pages,
            root = {
                Column(Modifier.fillMaxSize().background(colours.background)) {
                    SheetBar("View", trailing = SheetButton("Done", go = dismiss))
                    LazyColumn(contentPadding = PaddingValues(bottom = 24.dp)) {
                        item { SectionHeader("Group by", top = 2.dp) }
                        val groupings = listOf("Machine" to Grouping.MACHINE, "Node" to Grouping.NODE, "None" to Grouping.NONE, "Custom" to Grouping.CUSTOM)
                        val custom = model.settings.grouping == Grouping.CUSTOM
                        groupings.forEachIndexed { i, (title, grouping) ->
                            item {
                                Choice(title, model.settings.grouping == grouping, Place(i == 0, i == groupings.lastIndex && !custom)) {
                                    model.settings = model.settings.copy(grouping = grouping)
                                }
                            }
                        }
                        if (custom) item { Link("Groups", Place(first = false, last = true)) { pages.push(Route.Groups) } }
                        item { SectionHeader("Order") }
                        val orders = listOf("Default" to SessionOrder.MANAGER, "Recently updated" to SessionOrder.RECENT, "Alphabetical" to SessionOrder.ALPHABETICAL)
                        orders.forEachIndexed { i, (title, order) ->
                            item {
                                Choice(title, model.settings.order == order, Place.of(i, orders.size)) { model.settings = model.settings.copy(order = order) }
                            }
                        }
                        item { Spacer(Modifier.height(SECTION_GAP)) }
                        item {
                            ToggleRow(Place(first = true, last = true), "Needs you first", model.settings.needsYouFirst) {
                                model.settings = model.settings.copy(needsYouFirst = it)
                            }
                        }
                        item { Spacer(Modifier.height(SECTION_GAP)) }
                        item { Link("Status marks", Place(first = true, last = false)) { pages.push(Route.Marks) } }
                        item { Link("Icons", Place(first = false, last = true)) { pages.push(Route.Icons) } }
                    }
                }
            },
            screen = { route ->
                when (route) {
                    Route.Groups -> GroupsEditor(back = { pages.pop() })
                    Route.Marks -> MarkSettings(back = { pages.pop() }, push = { pages.push(it) })
                    is Route.MarkColour -> MarkColourPage(route.mark, back = { pages.pop() })
                    Route.Icons -> IconSettings(back = { pages.pop() })
                    else -> Blank()
                }
            },
        )
    }
}

@Composable
private fun Choice(title: String, chosen: Boolean, place: Place, choose: () -> Unit) {
    CardRow(place, onClick = choose, minHeight = 50.dp) {
        Txt(title, Type.body, colours.accent, Modifier.weight(1f))
        if (chosen) Symbol(Symbols.checkmark, colours.accent, 17.dp)
    }
}

@Composable
private fun Link(title: String, place: Place, go: () -> Unit) {
    CardRow(place, onClick = go, minHeight = 52.dp) {
        Txt(title, Type.body, modifier = Modifier.weight(1f))
        Chevron()
    }
}

/**
 * The control plane and this app speak no version in common: the plane's own sentence says which to upgrade, and when
 * it's the app, a tap opens where it's updated.
 */
@Composable
private fun Outdated(mismatch: APIError.VersionMismatch) {
    val uri = LocalUriHandler.current
    val update = appUpdateLink.takeIf { mismatch.appIsBehind }
    CardRow(Place.alone, Modifier.padding(top = 16.dp), minHeight = 44.dp, onClick = update?.let { link -> { uri.openUri(link) } }) {
        Symbol(Symbols.exclamationTriangle, colours.orange, 16.dp)
        Spacer(Modifier.width(10.dp))
        Txt(mismatch.reason, Type.footnote, colours.secondary, modifier = Modifier.weight(1f))
        if (update != null) {
            Spacer(Modifier.width(10.dp))
            Txt("Update", Type.footnote.weight(FontWeight.SemiBold), colours.accent)
        }
    }
}

/**
 * Sessions at their usage limit (sc-12808): when Claude usage is back and how many wait for it, in one quiet line
 * that goes when they do. Nothing to answer: the node moves them on by itself.
 */
@Composable
private fun UsageWait(waiting: Int, now: Instant) {
    val model = LocalModel.current
    var trend by remember { mutableStateOf<UsageTrend?>(null) }
    // Read again whenever how many wait changes: a time that moved is read then (no timer, which would keep the
    // screen from ever being idle).
    LaunchedEffect(waiting) { model.usageTrend()?.let { trend = it } }
    val roomAt = parseTime(trend?.fleets?.get("claude")?.roomAt)
    CardRow(Place.alone, Modifier.padding(top = 16.dp), minHeight = 44.dp) {
        Symbol(Symbols.usage, colours.secondary, 16.dp)
        Spacer(Modifier.width(10.dp))
        Txt(usageWait(waiting, roomAt, now), Type.footnote, colours.secondary, modifier = Modifier.weight(1f))
    }
}

/** A session's questions waiting for the person (sc-10287): amber, beside its name. */
@Composable
internal fun QuestionBadge(modifier: Modifier = Modifier) {
    Box(
        modifier.size(15.dp).background(colours.orange, CircleShape).semantics { contentDescription = "Has a question for you" },
        contentAlignment = Alignment.Center,
    ) { Txt("?", Type.caption2.weight(FontWeight.Bold), Color.White, maxLines = 1) }
}
