package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.ui.graphics.Color
import org.jetbrains.compose.resources.painterResource
import ai.fleetlayer.mobile.resources.Res
import ai.fleetlayer.mobile.resources.app_icon
import ai.fleetlayer.mobile.app.AppModel
import ai.fleetlayer.mobile.app.Lock
import ai.fleetlayer.mobile.app.OpenLock
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.TodoItem
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.unit.IntSize
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlin.math.roundToInt
import kotlinx.coroutines.launch
import ai.fleetlayer.mobile.core.Theme
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.navigationBars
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
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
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
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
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
    // Second: the tab you open when its badge shows. The numbers are the tabs' saved IDs, not their order.
    TODO(5, "Needs you", Symbols.todo, 24.dp),
    MACHINES(2, "Machines", Symbols.machines, 27.dp),
    USAGE(4, "Usage", Symbols.usage, 26.dp),
    SETTINGS(3, "Settings", Symbols.settings, 26.dp),
}

/** What can be pushed over a tab's first screen. */
sealed interface Route {
    /** A session's conversation, by the session's ID in the fleet. */
    data class Conversation(val session: String) : Route

    /** A question, step or page waiting for the person, by its Needs you ID. */
    /** `ready`: opened as the next item after an answer, its box taking the keyboard. */
    data class Todo(val id: String, val ready: Boolean = false) : Route

    /** Something the person answered, by its row's ID in the history (sc-12075). */
    data class Done(val id: String) : Route

    /** Settings' pages. */
    data object Marks : Route
    data class MarkColour(val mark: StatusMark) : Route
    data object Icons : Route
    data object Groups : Route
    data object Approver : Route
    data object PlaneRoot : Route
    data object Browsers : Route
    data object OutsideAgents : Route

    /** One outside agent's page, by its address (`kiwi@muse`). */
    data class OutsideAgent(val address: String) : Route

    /** A request waiting for the person's say-so, by its ID only: the screen fetches the rest. */
    data class Approval(val id: String) : Route
}

/**
 * Where the app opens (the launch arguments of the made-up fleet's pictures): a tab, a search, a session, or one of
 * the screens reached by taps (`-demoPage`).
 */
data class Start(
    val tab: Int? = null,
    val search: String? = null,
    val session: String? = null,
    val page: String? = null,
    /** Words already in a step's box, with the caret and no keyboard (`-demoTyped`). */
    val typed: String? = null,
    /** Words already in the opened conversation's message box (`-demoDraft`). */
    val draft: String? = null,
) {
    /** The tab a page is on. */
    val pageTab: Int?
        get() = when (page) {
            null -> null
            "icon", "view", "view.custom", "groups", "new", "new.setup", "new.trust", "new.starting" -> Tab.SESSIONS.number
            "marks", "mark.working", "icons", "rule", "approver", "addfleet", "planeroot", "planeroot.new", "planeroot.kit", "planeroot.vouched", "browsers", "pair", "outside", "outside.none", "outside.key", "outside.answers" -> Tab.SETTINGS.number
            else -> if (page.startsWith("ap_") || page.startsWith("todo")) Tab.TODO.number else null
        }

    /** The pages over Settings' first screen for a page. */
    val settingsPages: List<Route>
        get() = when (page) {
            "marks" -> listOf(Route.Marks)
            "mark.working" -> listOf(Route.Marks, Route.MarkColour(StatusMark.WORKING))
            "icons", "rule" -> listOf(Route.Icons)
            "approver" -> listOf(Route.Approver)
            "planeroot", "planeroot.new", "planeroot.kit", "planeroot.vouched" -> listOf(Route.PlaneRoot)
            "browsers", "pair" -> listOf(Route.PlaneRoot, Route.Browsers)
            "outside", "outside.none", "outside.key" -> listOf(Route.OutsideAgents)
            "outside.answers" -> listOf(Route.OutsideAgents, Route.OutsideAgent("kiwi@muse"))
            else -> emptyList()
        }
}

/** The page the app was opened on (`-demoPage`), for the screens that open a sheet of their own for it. */
val LocalStartPage = staticCompositionLocalOf<String?> { null }

/** Words the app was opened with in a step's box (`-demoTyped`). */
val LocalStartTyped = staticCompositionLocalOf<String?> { null }

/** Words the demo puts in the message box at launch (`-demoDraft`), for the pictures. */
val LocalStartDraft = staticCompositionLocalOf<String?> { null }

/**
 * The app's frame: its theme; the first screen until a fleet is connected, then the tabs with a stack of screens in
 * each; and the phone's lock over all of it.
 */
@Composable
fun Shell(model: AppModel, lock: Lock = remember { Lock(OpenLock()) }, start: Start = Start()) {
    val dark = when (model.settings.theme) {
        Theme.SYSTEM -> isSystemInDarkTheme()
        Theme.DARK -> true
        Theme.LIGHT -> false
    }
    SystemAppearance(dark)
    CompositionLocalProvider(
        LocalModel provides model,
        LocalPalette provides if (dark) Palette.dark else Palette.light,
        LocalTextSelectionColors provides (if (dark) Palette.dark else Palette.light).selection,
        LocalStartPage provides start.page,
        LocalStartTyped provides start.typed,
        LocalStartDraft provides start.draft,
    ) {
        LaunchedEffect(Unit) { IconSet.load() }
        val enabled = model.current != null
        FleetMaterialTheme {
            Box(Modifier.fillMaxSize().hidesKeyboard()) {
                if (model.current == null) ConnectScreen() else Tabs(model, start)
                AddsALinkedFleet(model)
                AsksForNotifications(model, shown = enabled && !lock.covers(enabled))
                LockCover(lock, enabled)
            }
        }
        LocksInBackground(lock, enabled)
    }
}

/**
 * A link named a fleet the phone isn't signed in to while another is shown (ConnectLink): the sheet that adds a fleet,
 * with its address filled in. The first screen fills it in by itself when no fleet is shown.
 */
@Composable
private fun AddsALinkedFleet(model: AppModel) {
    var adding by remember { mutableStateOf(false) }
    LaunchedEffect(model.invited, model.current) { if (model.invited != null && model.current != null) adding = true }
    if (!adding) return
    val shown = remember { model.current?.id }
    Sheet("Add a fleet", fraction = 0.92f, dismiss = { adding = false }, leading = SheetButton("Cancel") { adding = false }, trailing = null) {
        ConnectScreen(adding = true)
    }
    // Signed in to the new one: it's the fleet shown now.
    LaunchedEffect(model.current?.id) { if (model.current?.id != shown) adding = false }
}

/**
 * Asks about notifications once a fleet offers them and the system hasn't asked yet (sc-11101): the reason first, and
 * the system's own question only after Allow, and only once the fleet shown has a session ([AppModel.asksPushNow]).
 * `-demoPage notifications` shows it for the screenshots.
 */
@Composable
private fun AsksForNotifications(model: AppModel, shown: Boolean) {
    val startPage = LocalStartPage.current
    var picture by remember { mutableStateOf(startPage == "notifications") }
    if (!shown || !(model.asksPushNow || picture)) return
    Ask(
        "Turn on notifications?",
        "So your agents can reach you.",
        yes = "Allow",
        no = "Not now",
        onYes = {
            picture = false
            model.allowPush()
        },
        onNo = {
            picture = false
            model.pushNotNow()
        },
        shows = { SampleNotification() },
    )
}

/** What a notification will look like (DESIGN.md: show what it will be before the system's question): made up, never a real session. */
@Composable
private fun SampleNotification() {
    Row(
        Modifier.padding(top = 12.dp).fillMaxWidth().background(if (colours.dark) Color(0xFF3A3A3C) else Color.White, RoundedCornerShape(18.dp))
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Image(painterResource(Res.drawable.app_icon), contentDescription = null, Modifier.size(34.dp).clip(RoundedCornerShape(8.dp)))
        Column(Modifier.weight(1f)) {
            Txt("deploy on server", Type.subheadline.copy(fontWeight = FontWeight.SemiBold), colours.label, maxLines = 1)
            Txt("Should the release ship as 2.0.0?", Type.subheadline, colours.secondary, maxLines = 2)
        }
    }
}

/**
 * Each time the app comes back to the front: what the share sheet sent meanwhile, and push. Each time it's in use
 * again: what the share sheet sent. Each time it goes to the background: what's typed is written.
 */
@Composable
private fun BringsUpToDateOnReturn(model: AppModel) {
    val owner = LocalLifecycleOwner.current
    DisposableEffect(owner, model) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_START -> model.resumed()
                // Back from a share sheet shown over the app, which never sends it to the background (sc-12641).
                Lifecycle.Event.ON_RESUME -> model.active()
                Lifecycle.Event.ON_STOP -> model.paused()
                else -> {}
            }
        }
        owner.lifecycle.addObserver(observer)
        onDispose { owner.lifecycle.removeObserver(observer) }
    }
}

/** Locks the app as it goes to the background, and asks to unlock as it comes back. */
@Composable
private fun LocksInBackground(lock: Lock, enabled: Boolean) {
    val owner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    val current by rememberUpdatedState(enabled)
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    DisposableEffect(owner, lock) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_STOP -> {
                    lock.left(current)
                    // Before the cover's first frame, so the field being written never shows over it (sc-13466).
                    if (lock.covers(current)) letGoOfText(focus, keyboard)
                }
                Lifecycle.Event.ON_START -> scope.launch { lock.unlock(current) }
                else -> {}
            }
        }
        owner.lifecycle.addObserver(observer)
        onDispose { owner.lifecycle.removeObserver(observer) }
    }
}

@Composable
private fun Tabs(model: AppModel, start: Start) {
    BringsUpToDateOnReturn(model)
    // Usage only once there's a second account to compare: nobody needs an empty tab (sc-11020). Needs you is always there.
    val tabs = Tab.entries.filter { it != Tab.USAGE || model.usageShown }
    val first = start.pageTab ?: start.tab
    var chosen by rememberSaveable { mutableIntStateOf(first?.takeIf { n -> tabs.any { it.number == n } || n == Tab.USAGE.number } ?: Tab.SESSIONS.number) }
    val tab = tabs.firstOrNull { it.number == chosen } ?: Tab.SESSIONS
    val sessions = rememberNavigator<Route>()
    val settings = rememberNavigator<Route>()
    val todo = rememberNavigator<Route>()
    for (navigator in listOf(sessions, settings, todo)) navigator.still = model.settings.still
    // A tapped notification: its session's conversation, its approval or its Needs you item, over a cleared stack.
    val opening = model.opening
    LaunchedEffect(opening) {
        opening ?: return@LaunchedEffect
        val session = opening.session
        val approval = opening.approval ?: opening.todo?.takeIf { it.startsWith("ap_") }
        val item = opening.todo?.takeUnless { it.startsWith("ap_") }
        if (item != null) {
            // A prompt's item is its session's conversation; anything else, the item's own screen.
            chosen = Tab.TODO.number
            todo.clear()
            val prompt = item.takeIf { it.startsWith("prompt:") }?.split(':')?.takeIf { it.size == 3 }
            todo.push(if (prompt != null) Route.Conversation("${prompt[2]}@${prompt[1]}") else Route.Todo(item))
        } else if (session != null) {
            chosen = Tab.SESSIONS.number
            sessions.clear()
            sessions.push(Route.Conversation(session))
        } else if (approval != null) {
            chosen = Tab.TODO.number
            todo.clear()
            todo.push(Route.Approval(approval))
        }
        model.opening = null
    }
    LaunchedEffect(Unit) {
        // The session that was open (`-place.sessions <id>`, as the iPhone app keeps it): open again, without sliding in.
        if (start.session != null && sessions.entries.isEmpty()) sessions.entries += Route.Conversation(start.session)
        if (settings.entries.isEmpty()) settings.entries += start.settingsPages
        if (start.pageTab == Tab.TODO.number && todo.entries.isEmpty() && start.page!!.startsWith("ap_")) todo.entries += Route.Approval(start.page)
        if (start.pageTab == Tab.TODO.number && todo.entries.isEmpty() && start.page!!.startsWith("todo:")) todo.entries += Route.Todo(start.page.removePrefix("todo:"))
    }
    val saved = rememberSaveableStateHolder()
    val insets = WindowInsets.systemBars.asPaddingValues()
    // The bar floats a little lower than the safe area's edge, as the system's does.
    val barBottom = maxOf(insets.calculateBottomPadding() - 13.dp, 12.dp)
    // What scrolls clears the bar: Android's runs full width over the gesture area, the iPhone's floats above it.
    val clearance = if (material) MATERIAL_BAR_HEIGHT + WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() else BAR_HEIGHT + barBottom + 12.dp
    // A conversation takes the whole screen, its message box where the bar would be.
    val showsBar = when (tab) {
        Tab.SESSIONS -> sessions.entries.isEmpty()
        Tab.TODO -> todo.entries.lastOrNull() !is Route.Conversation
        else -> true
    }
    // What's on screen, recorded once a frame, so the bar can draw it blurred behind its glass.
    val backdrop = rememberGraphicsLayer()
    Box(Modifier.fillMaxSize().background(colours.background)) {
        Box(
            Modifier.fillMaxSize().drawWithContent {
                backdrop.record { this@drawWithContent.drawContent() }
                drawLayer(backdrop)
            },
        ) {
            CompositionLocalProvider(LocalBottomClearance provides clearance) {
                saved.SaveableStateProvider(tab.number) {
                    when (tab) {
                        Tab.SESSIONS -> NavigationStack(
                            sessions,
                            root = {
                                SessionsScreen(
                                    open = { sessions.push(Route.Conversation(it)) },
                                    startSearch = start.search,
                                    startPage = start.page.takeIf { start.pageTab == Tab.SESSIONS.number },
                                )
                            },
                            screen = { route ->
                                when (route) {
                                    is Route.Conversation -> SessionScreen(route.session, back = { sessions.pop() })
                                    else -> {}
                                }
                            },
                        )
                        Tab.MACHINES -> TopTapScope { MachinesScreen() }
                        Tab.USAGE -> TopTapScope { UsageScreen() }
                        Tab.TODO -> NavigationStack(
                            todo,
                            root = {
                                TodoScreen(
                                    open = { item ->
                                        when {
                                            item.kind == TodoItem.Kind.APPROVAL -> todo.push(Route.Approval(item.id))
                                            item.kind == TodoItem.Kind.PROMPT -> item.sessionId?.let { todo.push(Route.Conversation(it)) }
                                            else -> todo.push(Route.Todo(item.id))
                                        }
                                    },
                                    openDone = { todo.push(Route.Done(it.id)) },
                                    openSessions = { chosen = Tab.SESSIONS.number },
                                )
                            },
                            screen = { route ->
                                when (route) {
                                    is Route.Approval -> ApprovalScreen(route.id, back = { todo.pop() }, next = followOn(route.id, todo))
                                    is Route.Todo -> TodoItemScreen(route.id, back = { todo.pop() }, next = followOn(route.id, todo), ready = route.ready)
                                    is Route.Done -> DoneItemScreen(route.id, back = { todo.pop() }, openSession = { todo.push(Route.Conversation(it)) })
                                    is Route.Conversation -> SessionScreen(route.session, back = { todo.pop() })
                                    else -> {}
                                }
                            },
                        )
                        Tab.SETTINGS -> NavigationStack(
                            settings,
                            root = { SettingsScreen(push = { settings.push(it) }) },
                            screen = { route -> SettingsPage(route, back = { settings.pop() }, push = { settings.push(it) }) },
                        )
                    }
                }
            }
        }
        if (showsBar && material) {
            MaterialTabBar(
                tabs = tabs,
                chosen = tab,
                badge = { if (it == Tab.TODO) model.todos?.count ?: 0 else 0 },
                choose = { chosen = it.number },
                modifier = Modifier.align(Alignment.BottomCenter),
            )
        } else if (showsBar) {
            // The system's soft edge: what scrolls under the bar fades into the background around it, so the bar stands
            // clear of it. Drawn over the screen but not into what the bar blurs, so its glass still shows what's under.
            // Solid from the bar's middle down: a row's text never shows beside or below the capsule.
            val fade = colours.background
            Box(
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .height(BAR_HEIGHT + barBottom + 24.dp)
                    .background(Brush.verticalGradient(0f to fade.copy(alpha = 0f), 0.3f to fade.copy(alpha = 0.85f), 0.55f to fade, 1f to fade)),
            )
            TabBar(
                tabs = tabs,
                chosen = tab,
                badge = { if (it == Tab.TODO) model.todos?.count ?: 0 else 0 },
                choose = { chosen = it.number },
                backdrop = backdrop,
                modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = barBottom),
            )
        }
    }
}

/** A page pushed over Settings' first screen. */
@Composable
private fun SettingsPage(route: Route, back: () -> Unit, push: (Route) -> Unit) {
    when (route) {
        Route.Marks -> MarkSettings(back, push)
        is Route.MarkColour -> MarkColourPage(route.mark, back)
        Route.Icons -> IconSettings(back)
        Route.Groups -> GroupsEditor(back)
        Route.Approver -> ApproverSettings(back)
        Route.PlaneRoot -> PlaneRootSettings(back, push)
        Route.Browsers -> BrowsersPage(back)
        Route.OutsideAgents -> OutsideAgentsPage(back, push)
        is Route.OutsideAgent -> OutsideAgentPage(route.address, back)
        else -> Blank()
    }
}

private val BAR_HEIGHT = 62.dp

/**
 * The floating tab bar: a capsule of the system's glass, with what's under it blurred behind it and a soft shadow
 * around it, and the chosen tab on a pill of its own.
 */
@Composable
private fun TabBar(tabs: List<Tab>, chosen: Tab, badge: (Tab) -> Int, choose: (Tab) -> Unit, backdrop: GraphicsLayer, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(50)
    var at by remember { mutableStateOf(Offset.Zero) }
    val blurred = rememberGraphicsLayer()
    val tint = colours.bar.copy(alpha = if (colours.dark) 0.62f else 0.7f)
    Box(
        modifier
            .padding(horizontal = 21.dp)
            .fillMaxWidth()
            .height(BAR_HEIGHT)
            .onGloballyPositioned { at = it.positionInRoot() }
            .shadow(24.dp, shape, ambientColor = colours.shadow, spotColor = colours.shadow.copy(alpha = colours.shadow.alpha * 0.6f))
            .clip(shape)
            .drawBehind {
                // What's behind the bar, blurred: only the bar's own stretch of the screen is recorded, its edges
                // clamped, and the layer clips itself to the capsule (a parent's clip doesn't reach a layer's blur).
                val radius = 16.dp.toPx()
                blurred.renderEffect = BlurEffect(radius, radius, TileMode.Clamp)
                blurred.clip = true
                blurred.setRoundRectOutline(Offset.Zero, size, size.height / 2)
                blurred.record(IntSize(size.width.roundToInt(), size.height.roundToInt())) {
                    translate(-at.x, -at.y) { drawLayer(backdrop) }
                }
                drawLayer(blurred)
                drawRect(tint)
            }
            .border(1.dp / LocalDensity.current.density, colours.barEdge, shape)
            .padding(4.dp),
    ) {
        val measurer = rememberTextMeasurer()
        BoxWithConstraints {
        val inner = constraints.maxWidth
        // As wide as an even share and a little more, so neighbouring pills overlap as the system's do.
        val pill = minOf(inner / tabs.size.coerceAtLeast(1) + with(LocalDensity.current) { 6.dp.roundToPx() }, inner)
        // At large text the labels would run into each other: then every tab shows its icon alone.
        val room = pill - with(LocalDensity.current) { 10.dp.roundToPx() }
        val labels = tabs.all { measurer.measure(it.title, TAB_LABEL, maxLines = 1).size.width <= room }
        Layout(
            content = {
                tabs.forEach { tab ->
                    TabButton(tab, tab == chosen, badge(tab), labels) { choose(tab) }
                }
            },
        ) { measurables, constraints ->
            val n = measurables.size
            val step = if (n > 1) (inner - pill) / (n - 1) else 0
            val placeables = measurables.map { it.measure(constraints.copy(minWidth = pill, maxWidth = pill)) }
            layout(inner, constraints.maxHeight) {
                placeables.forEachIndexed { i, p -> p.place(i * step, 0) }
            }
        }
        }
    }
}

private val TAB_LABEL get() = Type.caption2.copy(fontSize = 10.sp, fontWeight = FontWeight.Medium, letterSpacing = 0.sp, lineHeight = 12.sp)

@Composable
private fun TabButton(tab: Tab, chosen: Boolean, badge: Int, label: Boolean, choose: () -> Unit) {
    val ink = if (chosen) colours.accent else colours.label
    Box(
        Modifier
            .fillMaxSize()
            .background(if (chosen) colours.barPill else androidx.compose.ui.graphics.Color.Transparent, RoundedCornerShape(50))
            .clickable(remember { MutableInteractionSource() }, indication = null, onClick = choose),
    ) {
        Column(
            Modifier.fillMaxSize(),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = if (label) Arrangement.Top else Arrangement.Center,
        ) {
            Box(Modifier.padding(top = if (label) 5.5.dp else 0.dp).height(28.dp), contentAlignment = Alignment.Center) {
                Symbol(tab.symbol, ink, tab.size)
                if (badge > 0) {
                    Box(
                        Modifier.align(Alignment.TopEnd).offset(x = 10.dp, y = (-2).dp).size(18.dp).background(colours.orange, CircleShape),
                        contentAlignment = Alignment.Center,
                    ) {
                        // Amber, as everything that waits on the person, with dark ink that reads on it in both modes.
                        Txt("$badge", Type.caption2.copy(fontWeight = FontWeight.Bold), androidx.compose.ui.graphics.Color(0xFF3A2600))
                    }
                }
            }
            if (label) Txt(tab.title, TAB_LABEL, ink, Modifier.padding(top = 1.5.dp), maxLines = 1)
        }
    }
}

/** Lets the system draw its bars (the status bar's time and battery) for a light or a dark screen. */
@Composable
internal expect fun SystemAppearance(dark: Boolean)

/**
 * What opens once item `id` is answered (Nathan, 9 Dec): the one below it in its group, else the one above, in its
 * place; back to the list only when it was the last. Its neighbour is kept while it's listed, since an answered item
 * has left the list by the time this runs.
 */
@Composable
private fun followOn(id: String, todo: Navigator<Route>): () -> Unit {
    val groups = LocalModel.current.todos?.groups()
    val beside = remember(id) { arrayOfNulls<TodoItem>(1) }
    if (groups != null && groups.has(id)) beside[0] = groups.neighbour(id)
    return {
        val next = beside[0]
        when {
            next == null -> todo.pop()
            next.kind == TodoItem.Kind.APPROVAL -> todo.replace(Route.Approval(next.id))
            next.kind == TodoItem.Kind.PROMPT -> next.sessionId?.let { todo.replace(Route.Conversation(it)) } ?: todo.pop()
            else -> todo.replace(Route.Todo(next.id, ready = true))
        }
    }
}
