package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.AppModel
import ai.fleetlayer.mobile.core.Theme
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** The app's state holder, for every screen. */
val LocalModel = staticCompositionLocalOf<AppModel> { error("no app model") }

/** How much room the floating tab bar takes at the bottom, so lists can scroll clear of it. */
val LocalBottomClearance = staticCompositionLocalOf { 0.dp }

/** A tab, by the iPhone app's numbers for them (kept the same, so a saved place still opens the same tab). */
enum class Tab(val number: Int, val title: String, val symbol: ImageVector, val size: Dp) {
    SESSIONS(1, "Sessions", Symbols.sessions, 29.dp),
    MACHINES(2, "Machines", Symbols.machines, 27.dp),
    USAGE(4, "Usage", Symbols.usage, 26.dp),
    APPROVALS(5, "Approvals", Symbols.approvals, 26.dp),
    SETTINGS(3, "Settings", Symbols.settings, 26.dp),
}

/** What can be pushed over a tab's first screen. */
sealed interface Route {
    /** A session's conversation, by the session's ID in the fleet. */
    data class Conversation(val session: String) : Route
}

/** The app's frame: its theme, and the tabs with a stack of screens in each. */
@Composable
fun Shell(model: AppModel, startTab: Int? = null, startSearch: String? = null, startSession: String? = null) {
    val dark = when (model.settings.theme) {
        Theme.SYSTEM -> isSystemInDarkTheme()
        Theme.DARK -> true
        Theme.LIGHT -> false
    }
    SystemAppearance(dark)
    CompositionLocalProvider(LocalModel provides model, LocalPalette provides if (dark) Palette.dark else Palette.light) {
        LaunchedEffect(Unit) { IconSet.load() }
        Tabs(model, startTab, startSearch, startSession)
    }
}

@Composable
private fun Tabs(model: AppModel, startTab: Int?, startSearch: String?, startSession: String?) {
    // Only once this phone answers for the fleet: nobody needs an empty tab.
    val tabs = Tab.entries.filter { it != Tab.APPROVALS || model.approvalsShown }
    var chosen by rememberSaveable { mutableIntStateOf(startTab?.takeIf { n -> tabs.any { it.number == n } } ?: Tab.SESSIONS.number) }
    val tab = tabs.firstOrNull { it.number == chosen } ?: Tab.SESSIONS
    val sessions = rememberNavigator<Route>()
    sessions.still = model.settings.still
    // The session that was open (`-place.sessions <id>`, as the iPhone app keeps it): open again, without sliding in.
    LaunchedEffect(Unit) { if (startSession != null && sessions.entries.isEmpty()) sessions.entries += Route.Conversation(startSession) }
    val saved = rememberSaveableStateHolder()
    val insets = WindowInsets.systemBars.asPaddingValues()
    // The bar floats a little lower than the safe area's edge, as the system's does.
    val barBottom = maxOf(insets.calculateBottomPadding() - 13.dp, 12.dp)
    val showsBar = tab != Tab.SESSIONS || sessions.entries.isEmpty()
    Box(Modifier.fillMaxSize().background(colours.background)) {
        CompositionLocalProvider(LocalBottomClearance provides BAR_HEIGHT + barBottom + 12.dp) {
            saved.SaveableStateProvider(tab.number) {
                when (tab) {
                    Tab.SESSIONS -> NavigationStack(
                        sessions,
                        root = { SessionsScreen(open = { sessions.push(Route.Conversation(it)) }, startSearch = startSearch) },
                        screen = { route ->
                            when (route) {
                                is Route.Conversation -> SessionScreen(route.session, back = { sessions.pop() })
                            }
                        },
                    )
                    Tab.MACHINES -> MachinesScreen()
                    Tab.USAGE -> TabPlaceholder("Usage")
                    Tab.APPROVALS -> TabPlaceholder("Approvals")
                    Tab.SETTINGS -> TabPlaceholder("Settings")
                }
            }
        }
        if (showsBar) {
            // What scrolls under the bar fades into the background, so the bar stands clear of it.
            Box(
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .height(BAR_HEIGHT + barBottom + 24.dp)
                    .background(Brush.verticalGradient(listOf(colours.background.copy(alpha = 0f), colours.background.copy(alpha = 0.85f)))),
            )
            TabBar(
                tabs = tabs,
                chosen = tab,
                badge = { if (it == Tab.APPROVALS) model.approvalsPending else 0 },
                choose = { chosen = it.number },
                modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = barBottom),
            )
        }
    }
}

private val BAR_HEIGHT = 62.dp

/** The floating tab bar: a capsule with the chosen tab on a pill of its own. */
@Composable
private fun TabBar(tabs: List<Tab>, chosen: Tab, badge: (Tab) -> Int, choose: (Tab) -> Unit, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(50)
    Box(
        modifier
            .padding(horizontal = 21.dp)
            .fillMaxWidth()
            .height(BAR_HEIGHT)
            .shadow(18.dp, shape, ambientColor = colours.shadow, spotColor = colours.shadow)
            .background(colours.bar, shape)
            .border(1.dp / LocalDensity.current.density, colours.barEdge, shape)
            .padding(4.dp),
    ) {
        Layout(
            content = {
                tabs.forEach { tab ->
                    TabButton(tab, tab == chosen, badge(tab)) { choose(tab) }
                }
            },
        ) { measurables, constraints ->
            val n = measurables.size
            val inner = constraints.maxWidth
            // As wide as an even share and a little more, so neighbouring pills overlap as the system's do.
            val pill = minOf(inner / n + 6.dp.roundToPx(), inner)
            val step = if (n > 1) (inner - pill) / (n - 1) else 0
            val placeables = measurables.map { it.measure(constraints.copy(minWidth = pill, maxWidth = pill)) }
            layout(inner, constraints.maxHeight) {
                placeables.forEachIndexed { i, p -> p.place(i * step, 0) }
            }
        }
    }
}

@Composable
private fun TabButton(tab: Tab, chosen: Boolean, badge: Int, choose: () -> Unit) {
    val ink = if (chosen) colours.accent else colours.label
    Box(
        Modifier
            .fillMaxSize()
            .background(if (chosen) colours.barPill else androidx.compose.ui.graphics.Color.Transparent, RoundedCornerShape(50))
            .clickable(remember { MutableInteractionSource() }, indication = null, onClick = choose),
    ) {
        Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally) {
            Box(Modifier.padding(top = 5.5.dp).height(28.dp), contentAlignment = Alignment.Center) {
                Symbol(tab.symbol, ink, tab.size)
                if (badge > 0) {
                    Box(
                        Modifier.align(Alignment.TopEnd).offset(x = 10.dp, y = (-2).dp).size(18.dp).background(colours.red, CircleShape),
                        contentAlignment = Alignment.Center,
                    ) { Txt("$badge", Type.caption2.copy(fontWeight = FontWeight.SemiBold), androidx.compose.ui.graphics.Color.White) }
                }
            }
            Txt(
                tab.title,
                Type.caption2.copy(fontSize = 10.sp, fontWeight = FontWeight.Medium, letterSpacing = 0.sp, lineHeight = 12.sp),
                ink,
                Modifier.padding(top = 1.5.dp),
                maxLines = 1,
            )
        }
    }
}

/** Lets the system draw its bars (the status bar's time and battery) for a light or a dark screen. */
@Composable
internal expect fun SystemAppearance(dark: Boolean)
