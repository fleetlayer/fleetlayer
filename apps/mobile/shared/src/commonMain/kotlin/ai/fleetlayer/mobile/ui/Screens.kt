package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.justFinishedFor
import ai.fleetlayer.mobile.core.Copy
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Node
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.statusMark
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.delay
import ai.fleetlayer.mobile.core.compareNames
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.unit.dp

/**
 * The machines of the fleet: a card for each, with whether it's online and a square for each of its running sessions
 * in its state's colour, so a machine with an agent waiting on the person shows it at a glance.
 */
@Composable
fun MachinesScreen() {
    val model = LocalModel.current
    // A node listed only for a session shared with them is no machine of theirs.
    val mine = model.fleet.nodes.filter { it.shared != true }
    val machines = mine.groupBy { it.machine ?: it.name }
    var now by remember { mutableStateOf(DisplayClock.now) }
    // "Just finished" and "last seen" move with the clock, not with anything the control plane sends.
    LaunchedEffect(Unit) {
        while (true) {
            delay(10.seconds)
            now = DisplayClock.now
        }
    }
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) {
        TopTitle("Machines")
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val list = rememberLazyListState()
            ScrollsToTop(list)
            LazyColumn(
                Modifier.headerFade { list.scrolled() },
                state = list,
                contentPadding = PaddingValues(top = 9.dp, bottom = LocalBottomClearance.current),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                // A machine with one node of the same name is its card; only a machine with several nodes gets its
                // name above their cards.
                // Online machines first: an offline one has nothing to act on.
                val names = machines.keys.sortedWith(compareBy<String> { name -> machines.getValue(name).all { it.online == false } }.thenComparator(::compareNames))
                val single = names.filter { machines[it]?.singleOrNull()?.name == it }
                val groups = buildList {
                    if (single.isNotEmpty()) add(null to single.map { machines.getValue(it).single() })
                    names.filter { it !in single }.forEach { add(it to machines.getValue(it)) }
                }
                groups.forEachIndexed { index, (machine, nodes) ->
                    if (machine != null) item("machine:$machine") { SectionHeader(machine, top = if (index == 0) 0.dp else 14.dp) }
                    items(nodes, key = { node -> "node:${node.name}" }) { node -> MachineCard(node, now) }
                }
            }
            ScrollBar(list, bottom = LocalBottomClearance.current)
            if (mine.isEmpty()) Empty("Your computers show up here", "Run the installer on a computer to add it.")
        }
    }
}

/** One machine's card: its name, account and version, whether it's online, and its sessions' squares and counts. */
@Composable
private fun MachineCard(node: Node, now: Instant) {
    val model = LocalModel.current
    val offline = node.online == false
    val marks = model.fleet.sessions.filter { it.node == node.name && it.running }
        .map { statusMark(it, now, model.settings.justFinishedFor) }.glanceOrder()
    CardRow(
        Place(first = true, last = true),
        modifier = Modifier.alpha(if (offline) 0.62f else 1f),
        padding = PaddingValues(horizontal = 18.dp, vertical = 16.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Row(Modifier.weight(1f), verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Txt(node.name, Type.machine, maxLines = 1, modifier = Modifier.alignByBaseline())
                    val about = listOfNotNull(node.user, node.version?.let { "v$it" }).joinToString(" · ")
                    if (about.isNotEmpty()) Txt(about, Type.subheadline, colours.secondary, Modifier.alignByBaseline().weight(1f, fill = false), maxLines = 1)
                }
                Spacer(Modifier.width(10.dp))
                val ink = if (offline) colours.secondary else colours.green
                Canvas(Modifier.size(7.dp)) { drawCircle(ink) }
                Spacer(Modifier.width(6.dp))
                Txt(if (offline) "Offline" else "Online", Type.footnote.weight(FontWeight.Medium), ink, maxLines = 1)
            }
            if (offline) {
                Txt(node.lastSeenAt?.let { "Last seen ${inWords(it, now, named = false)}" } ?: "Offline", Type.subheadline, colours.secondary, maxLines = 1)
            } else if (marks.isEmpty()) {
                // Before the first session, what to know is that there's none yet (as on the web's first run).
                Txt(if (model.fleet.sessions.isEmpty()) Copy.Empty.Machines.noSessionsYet else "No sessions running", Type.subheadline, colours.secondary, maxLines = 1)
            } else {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                    marks.take(GLANCE_SQUARES).forEach { MarkView(it, 18.dp, glyphs = false) }
                    if (marks.size > GLANCE_SQUARES) {
                        Spacer(Modifier.width(3.dp))
                        Txt("+${marks.size - GLANCE_SQUARES}", Type.subheadline.weight(FontWeight.SemiBold), colours.secondary, maxLines = 1)
                    }
                }
                MachineCounts(marks)
            }
        }
    }
}

/**
 * "1 needs you · 2 working · 1 done · 3 idle", each in its squares' order (amber, blue, green, grey), the first in full
 * ink so what matters most reads first.
 */
@Composable
private fun MachineCounts(marks: List<StatusMark>) {
    val needYou = marks.count { it == StatusMark.NEEDS_YOU }
    val working = marks.count { it == StatusMark.WORKING }
    val done = marks.count { it == StatusMark.JUST_FINISHED || it == StatusMark.UNREAD }
    val idle = marks.size - needYou - working - done
    val parts = listOfNotNull(
        if (needYou > 0) "$needYou ${if (needYou == 1) "needs you" else "need you"}" else null,
        if (working > 0) "$working working" else null,
        if (done > 0) "$done done" else null,
        if (idle > 0) "$idle idle" else null,
    )
    val label = colours.label
    val text = buildAnnotatedString {
        parts.forEachIndexed { i, part ->
            if (i > 0) append(" · ")
            if (i == 0) withStyle(SpanStyle(color = label, fontWeight = FontWeight.SemiBold)) { append(typeset(part)) } else append(typeset(part))
        }
    }
    BasicText(text, style = Type.subheadline.copy(color = colours.secondary, fontFeatureSettings = "tnum"), maxLines = 1)
}

/** A tab that comes with part 3 of the port: its title, at the top as on every tab. */
@Composable
fun TabPlaceholder(title: String) {
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) { TopTitle(title) }
}

/**
 * A screen pushed over another, with the small title and the back button every pushed screen has, and maybe a button
 * at the trailing end of its bar (Edit).
 */
@Composable
fun Pushed(
    title: String,
    back: () -> Unit,
    trailing: (@Composable () -> Unit)? = null,
    titleContent: (@Composable () -> Unit)? = null,
    background: androidx.compose.ui.graphics.Color = colours.background,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit = {},
) {
    val inSheet = LocalInSheet.current
    // Android: Material's top app bar, back as an arrow and the title at the start (sc-11022).
    if (material) {
        Column(Modifier.fillMaxSize().background(background)) {
            MaterialTopBar(
                back,
                background,
                insets = !inSheet,
                title = { if (titleContent != null) titleContent() else if (title.isNotEmpty()) MaterialBarTitle(title) },
                actions = { trailing?.invoke() },
            )
            content()
        }
        return
    }
    Column(Modifier.fillMaxSize().background(background).then(if (inSheet) Modifier else Modifier.statusBarsPadding())) {
        // The bar's buttons sit a little above its middle, as the system's do under the status bar.
        Box(Modifier.fillMaxWidth().tapsToTop().height(if (inSheet) SHEET_BAR else 54.dp).padding(horizontal = 16.dp).padding(bottom = if (inSheet) 0.dp else 10.dp)) {
            Box(
                Modifier
                    .align(Alignment.CenterStart)
                    .size(44.dp)
                    .shadow(8.dp, CircleShape, ambientColor = colours.shadow, spotColor = colours.shadow)
                    .background(colours.bar, CircleShape)
                    .clickable(remember { MutableInteractionSource() }, indication = null, role = Role.Button, onClick = back)
                    .semantics { contentDescription = "Back" },
                contentAlignment = Alignment.Center,
            ) { Symbol(Symbols.chevron, colours.label, 17.dp, Modifier.padding(end = 2.dp).scale(-1f, 1f)) }
            Box(Modifier.align(Alignment.Center).padding(horizontal = 76.dp)) {
                if (titleContent != null) titleContent() else Txt(title, Type.headline, maxLines = 1)
            }
            if (trailing != null) Box(Modifier.align(Alignment.CenterEnd)) { trailing() }
        }
        content()
    }
}

