package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.RowSize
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
import androidx.compose.foundation.lazy.itemsIndexed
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

/** The machines of the fleet and the nodes on each. */
@Composable
fun MachinesScreen() {
    val model = LocalModel.current
    // A node listed only for a session shared with them is no machine of theirs.
    val mine = model.fleet.nodes.filter { it.shared != true }
    val machines = mine.groupBy { it.machine ?: it.name }
    val compact = model.settings.size == RowSize.COMPACT
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) {
        TopTitle("Machines")
        Box(Modifier.weight(1f).fillMaxWidth()) {
            val list = rememberLazyListState()
            ScrollsToTop(list)
            LazyColumn(Modifier.headerFade { list.scrolled() }, state = list, contentPadding = PaddingValues(top = 4.dp, bottom = LocalBottomClearance.current)) {
                // A machine with one node of the same name would be named twice, as a header over its one row: those
                // share one card with no header, and only a machine with several nodes gets its name above them.
                val names = machines.keys.sortedWith(::compareNames)
                val single = names.filter { machines[it]?.singleOrNull()?.name == it }
                val groups = buildList {
                    if (single.isNotEmpty()) add(null to single.map { machines.getValue(it).single() })
                    names.filter { it !in single }.forEach { add(it to machines.getValue(it)) }
                }
                groups.forEachIndexed { index, (machine, nodes) ->
                    if (machine == null) {
                        item("machines:single") { Spacer(Modifier.height(9.dp)) }
                    } else {
                        item("machine:$machine") { SectionHeader(machine, top = if (index == 0) 9.dp else 26.7.dp) }
                    }
                    itemsIndexed(nodes, key = { _, node -> "node:${node.name}" }) { i, node ->
                        val count = model.fleet.sessions.count { it.node == node.name }
                        val offline = node.online == false
                        CardRow(
                            Place.of(i, nodes.size),
                            lineStart = Measure.rowSide + Measure.mark(compact) + Measure.rowGap(compact),
                            padding = Measure.rowInsets(compact),
                            minHeight = Measure.rowHeight(compact),
                        ) {
                            val dot = if (offline) colours.secondary.copy(alpha = colours.secondary.alpha * 0.4f) else colours.green
                            Canvas(Modifier.size(Measure.mark(compact))) { drawCircle(dot) }
                            Spacer(Modifier.width(Measure.rowGap(compact)))
                            Column(Modifier.weight(1f).padding(vertical = Measure.rowPadding(compact)), verticalArrangement = Arrangement.spacedBy(Measure.lineGap(compact))) {
                                Txt(node.name, Measure.name(compact), maxLines = 1)
                                // Before the first session, what to know is that there's none yet; the account and
                                // version wait until there's more to tell machines apart (as on the web's first run).
                                val detail = if (model.fleet.sessions.isEmpty() && !offline) NO_SESSIONS_YET
                                    else listOfNotNull(node.user, node.version?.let { "v$it" }).joinToString(" · ")
                                Txt(detail, Measure.detail(compact), colours.secondary, maxLines = 1)
                            }
                            if (offline) {
                                Txt("Offline", Type.footnote, colours.secondary)
                            } else if (count > 0) {
                                Txt("$count", Type.footnote.copy(fontFeatureSettings = "tnum"), colours.secondary)
                            }
                        }
                    }
                }
            }
            if (mine.isEmpty()) Empty("Your computers show up here", "Run the installer on a computer to add it.")
        }
    }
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

private const val NO_SESSIONS_YET = "No sessions yet"
