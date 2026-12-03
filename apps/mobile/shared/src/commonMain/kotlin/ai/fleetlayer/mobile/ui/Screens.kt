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
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.unit.dp

/** The machines of the fleet and the nodes on each. */
@Composable
fun MachinesScreen() {
    val model = LocalModel.current
    val machines = model.fleet.nodes.groupBy { it.machine ?: it.name }
    val compact = model.settings.size == RowSize.COMPACT
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) {
        TopTitle("Machines")
        Box(Modifier.weight(1f).fillMaxWidth()) {
            LazyColumn(contentPadding = PaddingValues(top = 4.dp, bottom = LocalBottomClearance.current)) {
                machines.keys.sortedWith(::compareNames).forEachIndexed { index, machine ->
                    item("machine:$machine") { SectionHeader(machine, top = if (index == 0) 9.dp else 26.7.dp) }
                    val nodes = machines[machine].orEmpty()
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
                                Txt(listOfNotNull(node.user, node.version?.let { "v$it" }).joinToString(" · "), Measure.detail(compact), colours.secondary, maxLines = 1)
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
            if (model.fleet.nodes.isEmpty()) Unavailable("No machines", Symbols.machines)
        }
    }
}

/** A tab that comes with part 3 of the port: its title, at the top as on every tab. */
@Composable
fun TabPlaceholder(title: String) {
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) { TopTitle(title) }
}

/** A screen pushed over another, with the small title and the back button every pushed screen has. */
@Composable
fun Pushed(title: String, back: () -> Unit, content: @Composable () -> Unit = {}) {
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) {
        Box(Modifier.fillMaxWidth().height(54.dp).padding(horizontal = 16.dp)) {
            Box(
                Modifier
                    .align(Alignment.CenterStart)
                    .size(44.dp)
                    .shadow(8.dp, CircleShape, ambientColor = colours.shadow, spotColor = colours.shadow)
                    .background(colours.bar, CircleShape)
                    .clickable(remember { MutableInteractionSource() }, indication = null, onClick = back),
                contentAlignment = Alignment.Center,
            ) { Symbol(Symbols.chevron, colours.label, 17.dp, Modifier.padding(end = 2.dp).scale(-1f, 1f)) }
            Txt(title, Type.headline, modifier = Modifier.align(Alignment.Center).padding(horizontal = 56.dp), maxLines = 1)
        }
        content()
    }
}

/** A session's conversation, which comes with part 2 of the port. */
@Composable
fun ConversationPlaceholder(session: String, back: () -> Unit) {
    val model = LocalModel.current
    Pushed(model.session(session)?.name ?: session.substringBefore('@'), back)
}

/** A page that comes with part 3 of the port. */
@Composable
fun PushedPlaceholder(title: String, back: () -> Unit) = Pushed(title, back)
