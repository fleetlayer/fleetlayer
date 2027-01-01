package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.ui.window.Dialog
import androidx.compose.material3.Shapes
import androidx.compose.material3.Surface
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.material3.TopAppBarScrollBehavior
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.animation.animateColorAsState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.MediumTopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.IconButton
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Badge
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.runtime.getValue
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.material3.Checkbox
import androidx.compose.material3.RadioButton
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.DialogProperties

/**
 * Whether this platform draws the app in Material: Android does (DESIGN.md: "Material, designed for Android rather
 * than ported from iOS, with the same words and states"); the iPhone keeps its own controls. Screens that differ ask
 * this, so one shared screen serves both.
 */
internal expect val material: Boolean

/**
 * Material's theme from the app's own tokens, on Android only: our faces (Space Grotesk for display, headline and title
 * roles, Inter for body and label), our paper, ink and rules, and no dynamic colour, so the app looks the same on every
 * phone.
 *
 * `primary` is the accent as text and marks (text buttons, a focused field's label and cursor), which reads on the
 * dark paper. A filled button sets its own container to the accent fill, which white reads on (DESIGN.md: text on the
 * accent blue is always white). In light the two are the same blue.
 */
@Composable
internal fun FleetMaterialTheme(content: @Composable () -> Unit) {
    if (!material) return content()
    val p = colours
    val scheme = (if (p.dark) darkColorScheme() else lightColorScheme()).copy(
        primary = p.accent,
        onPrimary = Color.White,
        primaryContainer = p.accentWash,
        onPrimaryContainer = p.label,
        secondaryContainer = p.accentWash,
        // The navigation bar's chosen tab, and any Material part on the wash: the accent reads on it in both modes.
        onSecondaryContainer = p.accent,
        background = p.background,
        onBackground = p.label,
        surface = p.background,
        onSurface = p.label,
        surfaceVariant = p.fillTertiary,
        onSurfaceVariant = p.secondary,
        surfaceContainerLowest = p.card,
        surfaceContainerLow = p.card,
        surfaceContainer = p.card,
        surfaceContainerHigh = p.card,
        surfaceContainerHighest = p.card,
        // Material's own tint is purple: nothing takes it.
        surfaceTint = Color.Transparent,
        outline = p.secondary,
        outlineVariant = p.separator,
        error = p.red,
        onError = Color.White,
    )
    // Fields round to the cards' 14 dp: Material's 4 dp field looked like another app's under our cards (sc-11022).
    MaterialTheme(colorScheme = scheme, typography = materialType(), shapes = Shapes(extraSmall = RoundedCornerShape(14.dp)), content = content)
}

/** Material's type roles in our faces. */
private fun materialType(): Typography {
    val t = Typography()
    fun TextStyle.display() = copy(fontFamily = Faces.display)
    // Material's tracking was set for Roboto: on Inter it spreads the words out next to our untracked text.
    fun TextStyle.text() = copy(fontFamily = Faces.text, letterSpacing = 0.sp)
    return t.copy(
        displayLarge = t.displayLarge.display(),
        displayMedium = t.displayMedium.display(),
        displaySmall = t.displaySmall.display(),
        headlineLarge = t.headlineLarge.display(),
        headlineMedium = t.headlineMedium.display(),
        headlineSmall = t.headlineSmall.display(),
        titleLarge = t.titleLarge.display().copy(fontWeight = FontWeight.SemiBold),
        titleMedium = t.titleMedium.display(),
        titleSmall = t.titleSmall.display(),
        bodyLarge = t.bodyLarge.text(),
        bodyMedium = t.bodyMedium.text(),
        bodySmall = t.bodySmall.text(),
        labelLarge = t.labelLarge.text(),
        labelMedium = t.labelMedium.text(),
        labelSmall = t.labelSmall.text(),
    )
}

/**
 * [BigButton] in Material: filled in the accent fill for the screen's one primary action, tonal for a weighty
 * secondary one. `content` is told the colour its words take.
 */
@Composable
internal fun MaterialBigButton(enabled: Boolean, prominent: Boolean, modifier: Modifier, height: Dp, go: () -> Unit, content: @Composable (Color) -> Unit) {
    val sized = modifier.heightIn(min = height)
    val padding = PaddingValues(horizontal = 24.dp)
    if (prominent) {
        Button(go, sized, enabled, colors = ButtonDefaults.buttonColors(containerColor = colours.accentFill, contentColor = Color.White), contentPadding = padding) {
            content(LocalContentColor.current)
        }
    } else {
        FilledTonalButton(go, sized, enabled, contentPadding = padding) { content(LocalContentColor.current) }
    }
}

/** A quiet action under a form (Join with a code, Use a device token): Material's text button, centred. */
@Composable
internal fun MaterialTextLink(title: String, top: Dp, bottom: Dp, enabled: Boolean = true, go: () -> Unit) {
    Box(Modifier.fillMaxWidth().padding(top = top, bottom = bottom), contentAlignment = Alignment.Center) {
        TextButton(go, enabled = enabled) { Text(typeset(title), style = MaterialTheme.typography.labelLarge, maxLines = 1) }
    }
}

/**
 * Material's text button for a quiet action in a row of them (Snooze, Dismiss): its words, or a spinner in their place
 * while what it did is on its way (`said` names it for a screen reader).
 */
@Composable
internal fun MaterialTextButton(title: String, enabled: Boolean, spinning: Boolean = false, said: String = title, go: () -> Unit) {
    TextButton(go, enabled = enabled && !spinning) {
        if (spinning) {
            Spinner(Modifier.semantics { contentDescription = said }, size = 18.dp)
        } else {
            Text(title, style = MaterialTheme.typography.labelLarge, maxLines = 1)
        }
    }
}

/**
 * An answer's own words in Material ([WordsField] on Android): the outlined field, with the grey words in it until
 * something's typed and no label (the question above says what it's for). It grows to `lines` and then scrolls; chosen
 * with words, its outline takes the accent, as a picked card's does.
 */
@Composable
internal fun MaterialWordsField(
    placeholder: String,
    text: String,
    chosen: Boolean,
    enabled: Boolean,
    lines: Int,
    focus: FocusRequester,
    change: (String) -> Unit,
) {
    val picked = chosen && text.isNotBlank()
    OutlinedTextField(
        text,
        { if (enabled) change(it) },
        Modifier.fillMaxWidth().focusRequester(focus),
        placeholder = { Text(placeholder, color = colours.tertiary) },
        singleLine = lines == 1,
        maxLines = lines,
        keyboardOptions = keyboardFor(FieldKind.MESSAGE, done = false),
        textStyle = MaterialTheme.typography.bodyLarge,
        colors = OutlinedTextFieldDefaults.colors(
            unfocusedContainerColor = colours.card,
            focusedContainerColor = colours.card,
            unfocusedBorderColor = if (picked) colours.accent else colours.separator,
        ),
    )
}

/** A choice's mark in Material, inside its card: the radio for one of several, the checkbox for any of them. */
@Composable
internal fun MaterialPick(picked: Boolean, multi: Boolean) {
    // The card takes the tap: the mark only shows it.
    if (multi) Checkbox(picked, onCheckedChange = null) else RadioButton(picked, onClick = null)
}

/** A form's field in Material: an outlined field with its label on the border and, maybe, a line of help under it. */
@Composable
internal fun MaterialField(
    label: String,
    placeholder: String,
    value: String,
    change: (String) -> Unit,
    kind: FieldKind,
    modifier: Modifier = Modifier,
    help: String? = null,
    focus: FocusRequester? = null,
) {
    OutlinedTextField(
        value,
        change,
        modifier.fillMaxWidth().then(if (focus != null) Modifier.focusRequester(focus) else Modifier),
        label = { Text(typeset(label)) },
        placeholder = { Text(typeset(placeholder), color = colours.tertiary) },
        supportingText = help?.let { { Text(typeset(it)) } },
        singleLine = true,
        visualTransformation = if (kind == FieldKind.SECRET) PasswordVisualTransformation() else VisualTransformation.None,
        keyboardOptions = keyboardFor(kind, done = false),
        textStyle = MaterialTheme.typography.bodyLarge,
        colors = OutlinedTextFieldDefaults.colors(unfocusedContainerColor = colours.card, focusedContainerColor = colours.card),
    )
}

/**
 * Material's dialog, in the same window the app's other dialogs use: the title in the headline role, the message, what
 * saying yes brings (`shows`), and the buttons at the end.
 */
@Composable
private fun MaterialDialog(title: String, message: String, dismiss: () -> Unit, properties: DialogProperties, shows: @Composable () -> Unit = {}, buttons: @Composable RowScope.() -> Unit) {
    Dialog(onDismissRequest = dismiss, properties = properties) {
        Surface(Modifier.padding(horizontal = 24.dp).widthIn(min = 280.dp, max = 560.dp), shape = RoundedCornerShape(28.dp), color = MaterialTheme.colorScheme.surfaceContainerHigh, tonalElevation = 6.dp) {
            Column(Modifier.padding(24.dp)) {
                Text(typeset(title), style = MaterialTheme.typography.headlineSmall, color = colours.label)
                Spacer(Modifier.height(16.dp))
                Text(typeset(message), style = MaterialTheme.typography.bodyMedium, color = colours.secondary)
                shows()
                Spacer(Modifier.height(24.dp))
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End), verticalAlignment = Alignment.CenterVertically, content = buttons)
            }
        }
    }
}

/**
 * [Ask] in Material: a filled button for yes and a text button for no. Only an answer closes it (the back gesture is
 * no), never a tap outside.
 */
@Composable
internal fun MaterialAsk(title: String, message: String, yes: String, no: String, onYes: () -> Unit, onNo: () -> Unit, shows: @Composable () -> Unit) {
    MaterialDialog(title, message, onNo, DialogProperties(usePlatformDefaultWidth = false, dismissOnClickOutside = false), shows) {
        TextButton(onNo) { Text(typeset(no)) }
        Button(onYes, colors = ButtonDefaults.buttonColors(containerColor = colours.accentFill, contentColor = Color.White)) { Text(typeset(yes)) }
    }
}

/** [Alert] in Material: the title, the message and OK. */
@Composable
internal fun MaterialAlert(title: String, message: String, dismiss: () -> Unit) {
    MaterialDialog(title, message, dismiss, DialogProperties(usePlatformDefaultWidth = false)) {
        TextButton(dismiss) { Text("OK") }
    }
}

/**
 * Android's top bar on a pushed screen and a conversation (sc-11022): Material's top app bar, back as an arrow with no
 * circle and the title at the start. `scrolled`: something has gone under it, and it takes the surface container's
 * tint, as Material's bars do. `background` is the screen's own, so the bar at rest reads as part of it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun MaterialTopBar(
    back: () -> Unit,
    background: Color,
    scrolled: Boolean = false,
    insets: Boolean = true,
    /** A pushed screen's: tinted once anything has scrolled under the bar. */
    scroll: TopAppBarScrollBehavior? = null,
    title: @Composable () -> Unit = {},
    actions: @Composable RowScope.() -> Unit = {},
) {
    // How far what's inside has scrolled under it (overlappedFraction needs the bar to have measured its own height).
    val tinted = scrolled || (scroll?.state?.contentOffset ?: 0f) < -1f
    val container by animateColorAsState(if (tinted) MaterialTheme.colorScheme.surfaceContainer else background)
    // Tinted, a hairline along its foot: in light the tint is white on the off-white page and the two barely part.
    val line = colours.separator
    TopAppBar(
        modifier = Modifier.drawWithContent {
            drawContent()
            if (tinted) drawRect(line, Offset(0f, size.height - 1.dp.toPx()), Size(size.width, 1.dp.toPx()))
        },
        title = title,
        navigationIcon = {
            IconButton(back, Modifier.semantics { contentDescription = "Back" }) { Symbol(Symbols.arrowBack, colours.label, 24.dp) }
        },
        actions = actions,
        windowInsets = if (insets) TopAppBarDefaults.windowInsets else WindowInsets(0, 0, 0, 0),
        colors = TopAppBarDefaults.topAppBarColors(containerColor = container, scrolledContainerColor = container),
    )
}

/**
 * [Pushed] on Android: Material's top bar over the screen, flat at the top and tinted once its content has scrolled
 * under it (Material's pinned scroll behaviour, heard from whatever scrolls inside).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun MaterialPushed(
    back: () -> Unit,
    background: Color,
    insets: Boolean,
    title: @Composable () -> Unit,
    actions: @Composable RowScope.() -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    val scroll = TopAppBarDefaults.pinnedScrollBehavior()
    Column(Modifier.fillMaxSize().background(background).nestedScroll(scroll.nestedScrollConnection)) {
        MaterialTopBar(back, background, insets = insets, scroll = scroll, title = title, actions = actions)
        CompositionLocalProvider(LocalUnderBar provides true) { content() }
    }
}

/**
 * A tab's first screen on Android (sc-13385): Material's medium top app bar, its title collapsing into the small bar
 * as the list scrolls (exit until collapsed, heard from whatever scrolls inside), with the tab's buttons in its top row.
 * Flat on the screen's own background while the title is out; once it has collapsed, tinted with a hairline along its
 * foot, as [MaterialTopBar] is.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun MaterialRoot(
    title: String,
    actions: @Composable RowScope.() -> Unit = {},
    pinned: (@Composable ColumnScope.() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit,
) {
    val background = colours.background
    val scroll = TopAppBarDefaults.exitUntilCollapsedScrollBehavior()
    val tinted = scroll.state.collapsedFraction > 0.99f
    val container by animateColorAsState(if (tinted) MaterialTheme.colorScheme.surfaceContainer else background)
    val line = colours.separator
    // The hairline goes under whatever stays at the top: the bar, or the row pinned under it.
    val hairline = Modifier.drawWithContent {
        drawContent()
        if (tinted) drawRect(line, Offset(0f, size.height - 1.dp.toPx()), Size(size.width, 1.dp.toPx()))
    }
    Column(Modifier.fillMaxSize().background(background).nestedScroll(scroll.nestedScrollConnection)) {
        MediumTopAppBar(
            // The title keeps one weight as it shrinks, the iPhone's large title's.
            title = { Text(title, color = colours.label, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            modifier = Modifier.tapsToTop().then(if (pinned == null) hairline else Modifier),
            actions = actions,
            scrollBehavior = scroll,
            colors = TopAppBarDefaults.topAppBarColors(containerColor = background, scrolledContainerColor = container),
        )
        // A row that stays under the bar (a search field, a switch between lists) belongs to the bar: its tint, and
        // the hairline under it.
        pinned?.let { Column(Modifier.fillMaxWidth().background(container).then(hairline)) { it() } }
        CompositionLocalProvider(LocalUnderBar provides true) { content() }
    }
}

/** An icon button in Material's top bar: `label` is what TalkBack and the UI tests call it. */
@Composable
internal fun MaterialBarButton(symbol: ImageVector, label: String, go: () -> Unit) {
    IconButton(go, Modifier.semantics { contentDescription = label }) { Symbol(symbol, colours.label, 24.dp) }
}

/** The height of Material's navigation bar, above the system's gesture area. */
internal val MATERIAL_BAR_HEIGHT = 80.dp

/**
 * Android's tabs (sc-11022): Material's navigation bar, full width along the bottom and over the gesture area. The
 * chosen tab's icon sits on the accent wash; Needs you's count is amber, as everything waiting on the person is.
 */
@Composable
internal fun MaterialTabBar(tabs: List<Tab>, chosen: Tab, badge: (Tab) -> Int, choose: (Tab) -> Unit, modifier: Modifier = Modifier) {
    // At large text the labels shrink together, all to one size, until the longest fits its tab.
    val measurer = rememberTextMeasurer()
    val style = MaterialTheme.typography.labelMedium
    val density = LocalDensity.current
    BoxWithConstraints(modifier) {
    val room = with(density) { (maxWidth / tabs.size.coerceAtLeast(1) - 12.dp).toPx() }
    val widest = tabs.maxOfOrNull { measurer.measure(it.title, style, maxLines = 1).size.width } ?: 0
    val label = if (widest > room) style.copy(fontSize = style.fontSize * (room / widest)) else style
    NavigationBar {
        tabs.forEach { tab ->
            val selected = tab == chosen
            val ink = if (selected) MaterialTheme.colorScheme.onSecondaryContainer else colours.secondary
            NavigationBarItem(
                selected = selected,
                onClick = { choose(tab) },
                icon = {
                    BadgedBox(badge = {
                        val count = badge(tab)
                        if (count > 0) {
                            // Dark ink reads on the amber in both modes.
                            Badge(containerColor = colours.orange, contentColor = Color(0xFF3A2600)) { Text("$count") }
                        }
                    }) {
                        // One box for every icon, whatever its own size, so the labels under them line up.
                        Box(Modifier.size(28.dp), contentAlignment = Alignment.Center) { Symbol(tab.symbol, ink, tab.size) }
                    }
                },
                label = { Text(tab.title, style = label, maxLines = 1, softWrap = false, overflow = TextOverflow.Clip) },
                colors = NavigationBarItemDefaults.colors(
                    selectedTextColor = MaterialTheme.colorScheme.onSecondaryContainer,
                    unselectedTextColor = colours.secondary,
                    indicatorColor = MaterialTheme.colorScheme.secondaryContainer,
                ),
            )
        }
    }
    }
}

/** A top bar's title in Material: the display face's title role (`small`: over a line of its own), on one line. */
@Composable
internal fun MaterialBarTitle(text: String, small: Boolean = false) {
    Text(text, style = if (small) MaterialTheme.typography.titleMedium else MaterialTheme.typography.titleLarge, color = colours.label, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

/** A line under a top bar's title (where a session runs, and what it's doing): Inter, quieter. */
@Composable
internal fun MaterialBarSubtitle(text: String) {
    Text(text, style = MaterialTheme.typography.bodyMedium, color = colours.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

/** The height of Material's top app bar, under the status bar. */
internal val MATERIAL_TOP_BAR = 64.dp
