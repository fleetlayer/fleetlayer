package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

/*
 * A form's parts, as the iPhone's grouped forms have them: sections of rows on rounded cards, 35 points apart, with a
 * heading over a card and a footnote under it; rows 52 points tall with a switch, a value that opens a menu, a
 * disclosure mark, a field or a button. Settings and every page under it are made of these.
 */

/** A form's page: its sections, scrolling, clear of the tab bar at the bottom. */
@Composable
fun FormScroll(modifier: Modifier = Modifier, top: Dp = 0.dp, content: @Composable ColumnScope.() -> Unit) {
    val scroll = rememberScrollState()
    ScrollsToTop(scroll)
    Box(modifier.fillMaxSize()) {
        Column(
            Modifier.fillMaxSize().headerFade { scroll.value.toFloat() }.verticalScroll(scroll).padding(top = top, bottom = LocalBottomClearance.current + 24.dp),
            content = content,
        )
        ScrollBar(scroll, top = top, bottom = LocalBottomClearance.current)
    }
}

/**
 * The system's soft edge under a bar: what scrolls up under the bar fades out instead of being cut off, coming in
 * over the first stretch of scrolling. `scrolled` is how far it's scrolled, in pixels; put it before the scroll.
 */
@Composable
fun Modifier.headerFade(colour: Color = colours.background, scrolled: () -> Float): Modifier =
    // Under Android's top bar the bar tints instead: a fade under it would only dim the words beneath its edge.
    if (LocalUnderBar.current) this else headerFadeDrawn(colour, scrolled)

/** Set under Android's Material top bar, which marks what has scrolled under it by tinting itself. */
val LocalUnderBar = staticCompositionLocalOf { false }

private fun Modifier.headerFadeDrawn(colour: Color, scrolled: () -> Float): Modifier = drawWithContent {
    drawContent()
    val shown = (scrolled() / FADE.toPx()).coerceIn(0f, 1f)
    if (shown > 0f) {
        val depth = FADE.toPx()
        drawRect(
            Brush.verticalGradient(listOf(colour.copy(alpha = shown), colour.copy(alpha = 0f)), startY = 0f, endY = depth),
            size = Size(size.width, depth),
        )
    }
}

/** How far a list has scrolled from its top, for [headerFade]: as far as can matter once its first item is gone. */
fun LazyListState.scrolled(): Float = if (firstVisibleItemIndex > 0) Float.MAX_VALUE else firstVisibleItemScrollOffset.toFloat()

private val FADE = 20.dp

/** The rows of one section, each told where it sits on the card. */
class FormRows {
    internal val rows = mutableListOf<@Composable (Place) -> Unit>()

    fun row(content: @Composable (Place) -> Unit) {
        rows += content
    }
}

/** The space between two sections, and above the first one under a pushed screen's bar. */
val SECTION_GAP = 35.dp

/**
 * One section of a form: a heading over its card (`header`), its rows, and a footnote under it (`footer`). `gap` is the
 * space above it: a section with a heading sits closer, its heading taking the room.
 */
@Composable
fun FormSection(
    header: String? = null,
    footer: String? = null,
    footerColour: Color? = null,
    gap: Dp = SECTION_GAP,
    footerContent: (@Composable () -> Unit)? = null,
    rows: FormRows.() -> Unit,
) {
    val built = FormRows().apply(rows).rows
    if (header != null) {
        FormHeader(header, top = maxOf(gap - 8.3.dp, 0.dp))
    } else {
        Spacer(Modifier.height(gap))
    }
    built.forEachIndexed { i, row -> key(i) { row(Place.of(i, built.size)) } }
    if (footer != null) {
        SectionFooter { Txt(footer, Type.footnote, footerColour ?: colours.secondary) }
    } else if (footerContent != null) {
        SectionFooter(footerContent)
    }
}

/** A form section's heading, as a list's. */
@Composable
fun FormHeader(title: String, top: Dp = 26.7.dp) {
    SectionHeader(title, top = top)
}

/** A form's row: a title and whatever goes at its trailing end. */
@Composable
fun FormRow(place: Place, onClick: (() -> Unit)? = null, minHeight: Dp = 52.dp, lineStart: Dp = Measure.rowSide, content: @Composable RowScope.() -> Unit) {
    CardRow(place, lineStart = lineStart, padding = PaddingValues(horizontal = Measure.rowSide, vertical = 8.dp), minHeight = minHeight, onClick = onClick, content = content)
}

/** A row that opens another page: its title, maybe something before it or a value after it, and a disclosure mark. */
@Composable
fun PushRow(place: Place, title: String, value: String? = null, lineStart: Dp = Measure.rowSide, leading: (@Composable () -> Unit)? = null, go: () -> Unit) {
    FormRow(place, onClick = go, lineStart = lineStart) {
        if (leading != null) {
            leading()
            Spacer(Modifier.width(12.dp))
        }
        Txt(title, Type.body, modifier = Modifier.weight(1f), maxLines = 1)
        if (value != null) {
            Txt(value, Type.body, colours.secondary, maxLines = 1)
            Spacer(Modifier.width(10.dp))
        }
        Chevron()
    }
}

/**
 * A settings row's tile: its symbol in the accent on a wash of it, as the iPhone's Settings has. A row with one draws
 * its hairline from the title, past the tile.
 */
@Composable
fun SettingTile(symbol: ImageVector) {
    Box(Modifier.size(30.dp).background(colours.accentWash, RoundedCornerShape(8.dp)), contentAlignment = Alignment.Center) {
        Symbol(symbol, colours.accent, 17.dp)
    }
}

@Composable
private fun Tiled(tile: ImageVector?) {
    if (tile == null) return
    SettingTile(tile)
    Spacer(Modifier.width(12.dp))
}

/** Where a row's hairline starts: after its tile, if it has one. */
fun tileLine(tile: ImageVector?): Dp = if (tile == null) Measure.rowSide else TILED_LINE

/** A tiled row's hairline start: the row's side, the tile and the space after it. */
val TILED_LINE: Dp = Measure.rowSide + 42.dp

/** A row with a switch, maybe a tile before its title. */
@Composable
fun ToggleRow(place: Place, title: String, on: Boolean, tile: ImageVector? = null, change: (Boolean) -> Unit) {
    val flip = hapticFlip(on, change)
    FormRow(place, onClick = flip, lineStart = tileLine(tile)) {
        Tiled(tile)
        Txt(title, Type.body, modifier = Modifier.weight(1f))
        Spacer(Modifier.width(12.dp))
        Toggle(on, change)
    }
}

/** Flips a switch with the tap a system switch gives. */
@Composable
private fun hapticFlip(on: Boolean, change: (Boolean) -> Unit): () -> Unit {
    val haptics = LocalHapticFeedback.current
    return {
        haptics.performHapticFeedback(if (on) HapticFeedbackType.ToggleOff else HapticFeedbackType.ToggleOn)
        change(!on)
    }
}

/** The iPhone's switch: a capsule with a wide knob that slides across it. */
@Composable
fun Toggle(on: Boolean, change: (Boolean) -> Unit, enabled: Boolean = true) {
    val model = LocalModel.current
    val flip = hapticFlip(on, change)
    val slide by animateDpAsState(if (on) 22.dp else 0.dp, if (model.settings.still) tween(0) else tween(220))
    val off = if (colours.dark) Color(0xFF5A5A5E) else Color(0xFFC5C5C7)
    Box(
        Modifier
            .size(63.dp, 28.dp)
            .graphicsLayer { alpha = if (enabled) 1f else 0.4f }
            .background(if (on) colours.accentFill else off, CircleShape)
            .clickable(remember { MutableInteractionSource() }, indication = null, enabled = enabled, onClick = flip),
    ) {
        Box(
            Modifier
                .offset(x = 2.dp + slide, y = 2.dp)
                .size(37.dp, 24.dp)
                .shadow(1.5.dp, CircleShape, ambientColor = Color(0x33000000), spotColor = Color(0x33000000))
                .background(Color.White, CircleShape),
        )
    }
}

/** A row whose value opens a menu of the choices, as a picker in a form does. */
@Composable
fun MenuRow(place: Place, title: String, value: String, items: List<MenuItem>, tile: ImageVector? = null) {
    var open by remember { mutableStateOf(false) }
    FormRow(place, onClick = { open = true }, lineStart = tileLine(tile)) {
        Tiled(tile)
        Txt(title, Type.body, modifier = Modifier.weight(1f), maxLines = 1)
        Box {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                Txt(value, Type.body, colours.secondary, maxLines = 1)
                Symbol(Symbols.chevronUpDown, colours.secondary, 13.dp)
            }
            if (open) Menu(items, dismiss = { open = false }, place = MenuPlace.BELOW_END)
        }
    }
}

/** A row that's a button: its title in the tint (red when it destroys something), dimmed while it can't be pressed. */
@Composable
fun ButtonRow(place: Place, title: String, colour: Color = colours.accent, enabled: Boolean = true, centred: Boolean = false, tile: ImageVector? = null, go: () -> Unit) {
    FormRow(place, onClick = if (enabled) go else null, lineStart = tileLine(tile)) {
        Tiled(tile)
        Txt(
            title,
            Type.body,
            if (enabled) colour else colours.tertiary,
            Modifier.weight(1f),
            maxLines = 1,
            align = if (centred) TextAlign.Center else null,
        )
    }
}

/**
 * A row with a name and its value, as the iPhone's labelled content: the value after the name, in grey. A `mono` value
 * is an ID: smaller, on one line.
 */
@Composable
fun ValueRow(place: Place, title: String, value: String, mono: Boolean = false) {
    FormRow(place) {
        Txt(title, Type.body, maxLines = 1)
        Spacer(Modifier.width(16.dp))
        Txt(
            value,
            if (mono) Type.footnote.mono() else Type.body,
            colours.secondary,
            Modifier.weight(1f),
            maxLines = if (mono) 1 else Int.MAX_VALUE,
            align = TextAlign.End,
        )
    }
}

/** How a field's keyboard is set up. */
enum class FieldKind {
    /** Names, filters and handles: typed as they are, with no autocorrect. */
    TEXT,
    ADDRESS,
    SECRET,
    /** Words to a session: the keyboard's suggestions, autocorrect and capitals, as in the message box. */
    MESSAGE,
}

/**
 * A form's one field in a section of its own: under `header` with `footer` beneath it, as a grouped list draws it. On
 * Android it's Material's outlined field, `header` (or else `placeholder`) as its label and `footer` as its help, the
 * same field sign-in has: one field style on every screen (sc-11022).
 */
@Composable
fun FieldSection(header: String?, placeholder: String, value: String, change: (String) -> Unit, kind: FieldKind, footer: String?) {
    if (material) {
        Spacer(Modifier.height(if (header != null) 16.dp else SECTION_GAP))
        MaterialField(header ?: placeholder, if (header != null) placeholder else "", value, change, kind, Modifier.padding(horizontal = Measure.cardSide), help = footer)
        return
    }
    FormSection(header = header, footer = footer) { row { FieldRow(it, placeholder, value, change, kind) } }
}

/** A row that's a text field, with grey words in it until something's typed. */
@Composable
fun FieldRow(
    place: Place,
    placeholder: String,
    value: String,
    change: (String) -> Unit,
    kind: FieldKind = FieldKind.TEXT,
    focus: FocusRequester? = null,
    leading: (@Composable () -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null,
    lines: Int = 1,
) {
    FormRow(place) {
        if (leading != null) {
            leading()
            Spacer(Modifier.width(7.dp))
        }
        Field(placeholder, value, change, kind, Modifier.weight(1f), focus, lines = lines)
        if (trailing != null) trailing()
    }
}

/**
 * A text field in the app's style: the body text, the accent's cursor, grey words until something's typed. With
 * `lines` above one it starts at one line and grows as the words wrap or Return is pressed, up to that many, then
 * scrolls, as the message box does.
 */
@Composable
fun Field(
    placeholder: String,
    value: String,
    change: (String) -> Unit,
    kind: FieldKind = FieldKind.TEXT,
    modifier: Modifier = Modifier,
    focus: FocusRequester? = null,
    style: TextStyle = Type.body,
    done: (() -> Unit)? = null,
    lines: Int = 1,
) {
    Box(modifier, contentAlignment = Alignment.CenterStart) {
        if (value.isEmpty()) Txt(placeholder, style, colours.tertiary, maxLines = 1)
        BasicTextField(
            value,
            change,
            Modifier.fillMaxWidth().then(if (focus != null) Modifier.focusRequester(focus) else Modifier),
            textStyle = style.copy(color = colours.label),
            cursorBrush = SolidColor(colours.accent),
            singleLine = lines <= 1,
            minLines = 1,
            maxLines = maxOf(1, lines),
            visualTransformation = if (kind == FieldKind.SECRET) PasswordVisualTransformation() else VisualTransformation.None,
            keyboardOptions = keyboardFor(kind, done != null),
            keyboardActions = androidx.compose.foundation.text.KeyboardActions(onDone = { done?.invoke() }),
        )
    }
}

/** The keyboard a field of this kind brings up, with Done as its action key when `done`. */
internal fun keyboardFor(kind: FieldKind, done: Boolean) = KeyboardOptions(
    capitalization = if (kind == FieldKind.MESSAGE) KeyboardCapitalization.Sentences else KeyboardCapitalization.None,
    autoCorrectEnabled = kind == FieldKind.MESSAGE,
    keyboardType = when (kind) {
        FieldKind.ADDRESS -> KeyboardType.Uri
        FieldKind.SECRET -> KeyboardType.Password
        FieldKind.TEXT, FieldKind.MESSAGE -> KeyboardType.Text
    },
    imeAction = if (done) ImeAction.Done else ImeAction.Default,
    // A secret keeps Compose's own editing, which draws it as dots.
    platformImeOptions = if (kind == FieldKind.SECRET) null else nativeTextInput,
)

/** A row holding a segmented control across it. */
@Composable
fun <T> SegmentedRow(place: Place, options: List<Pair<String, T>>, chosen: T, choose: (T) -> Unit) {
    FormRow(place) { Segmented(options, chosen, choose, Modifier.weight(1f).padding(vertical = 6.dp)) }
}

/** The iPhone's segmented control: a capsule track with the chosen segment raised on it. */
@Composable
fun <T> Segmented(options: List<Pair<String, T>>, chosen: T, choose: (T) -> Unit, modifier: Modifier = Modifier) {
    val track = if (colours.dark) Color(0xFF2C2C2E) else Color(0xFFEEEEEF)
    val raised = if (colours.dark) Color(0xFF5A5A5E) else Color.White
    Row(modifier.height(32.dp).background(track, CircleShape).padding(2.dp)) {
        options.forEach { (title, value) ->
            val on = value == chosen
            Box(
                Modifier
                    .weight(1f)
                    .fillMaxHeight()
                    .then(if (on) Modifier.shadow(2.dp, CircleShape, ambientColor = Color(0x22000000), spotColor = Color(0x22000000)).background(raised, CircleShape) else Modifier)
                    .clickable(remember { MutableInteractionSource() }, indication = null) { choose(value) },
                contentAlignment = Alignment.Center,
            ) { Txt(title, Type.footnote.weight(if (on) FontWeight.SemiBold else FontWeight.Normal), maxLines = 1) }
        }
    }
}

/** A grid of colour swatches, six to a row: a ring around the chosen one. `none` draws the "no colour" swatch. */
@Composable
fun Swatches(colours: List<Color?>, chosen: Int?, choose: (Int) -> Unit, modifier: Modifier = Modifier) {
    val palette = ai.fleetlayer.mobile.ui.colours
    Column(modifier.padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        colours.chunked(6).forEachIndexed { r, row ->
            Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                row.forEachIndexed { c, colour ->
                    val i = r * 6 + c
                    Box(
                        Modifier.weight(1f).aspectRatio(1f).clickable(remember { MutableInteractionSource() }, indication = null) { choose(i) },
                        contentAlignment = Alignment.Center,
                    ) {
                        Canvas(Modifier.fillMaxSize()) {
                            val r0 = size.minDimension / 2
                            drawCircle(colour ?: palette.fillSecondary, r0)
                            drawCircle(palette.label.copy(alpha = 0.15f), r0 - 0.5.dp.toPx(), style = androidx.compose.ui.graphics.drawscope.Stroke(1.dp.toPx()))
                            if (i == chosen) drawCircle(palette.label, r0 + 3.75.dp.toPx(), style = androidx.compose.ui.graphics.drawscope.Stroke(2.5.dp.toPx()))
                        }
                    }
                }
                repeat(6 - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

/**
 * A confirmation from the bottom of the screen, as the iPhone's: the question and what it means, the button that does
 * it (red when it destroys something), and Cancel apart from it.
 */
@Composable
fun Confirm(title: String, message: String?, action: String, destructive: Boolean = true, act: () -> Unit, dismiss: () -> Unit) {
    val rise = remember { Animatable(1f) }
    LaunchedEffect(Unit) { rise.animateTo(0f, tween(300)) }
    val card = if (colours.dark) Color(0xFF2C2C2E) else Color(0xFFF7F7F7)
    Popup(onDismissRequest = dismiss, properties = PopupProperties(focusable = true)) {
        Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.2f * (1 - rise.value))).clickable(remember { MutableInteractionSource() }, indication = null, onClick = dismiss)) {
            Column(
                Modifier
                    .align(Alignment.BottomCenter)
                    .padding(horizontal = 10.dp, vertical = 10.dp)
                    .padding(bottom = 24.dp)
                    .graphicsLayer { translationY = rise.value * 400.dp.toPx() },
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Column(Modifier.fillMaxWidth().background(card, RoundedCornerShape(26.dp)).clickable(remember { MutableInteractionSource() }, indication = null) {}) {
                    Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 16.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Txt(title, Type.footnote.weight(FontWeight.SemiBold), colours.secondary, align = TextAlign.Center)
                        if (message != null) Txt(message, Type.footnote, colours.secondary, align = TextAlign.Center)
                    }
                    Box(Modifier.fillMaxWidth().height(1.dp / LocalDensity.current.density).background(colours.separator))
                    Box(
                        Modifier.fillMaxWidth().height(58.dp).clickable {
                            dismiss()
                            act()
                        },
                        contentAlignment = Alignment.Center,
                    ) { Txt(action, Type.body.size(Type.body.fontSize * 1.06f), if (destructive) colours.red else colours.accent) }
                }
                Box(
                    Modifier.fillMaxWidth().height(58.dp).background(card, RoundedCornerShape(26.dp)).clickable(onClick = dismiss),
                    contentAlignment = Alignment.Center,
                ) { Txt("Cancel", Type.headline.size(Type.body.fontSize * 1.06f), colours.accent) }
            }
        }
    }
}

/** An alert that asks for a line of text: its title, the field, Cancel and the button that takes it. */
@Composable
fun AskText(title: String, placeholder: String, initial: String = "", confirm: String, kind: FieldKind = FieldKind.TEXT, take: (String) -> Unit, dismiss: () -> Unit) {
    var text by remember { mutableStateOf(initial) }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    Dialog(onDismissRequest = dismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Column(
            Modifier.width(300.dp).background(if (colours.dark) Color(0xFF2C2C2E) else Color(0xFFF7F7F7), RoundedCornerShape(30.dp)).padding(20.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Txt(title, Type.headline, align = TextAlign.Center)
            Field(
                placeholder, text, { text = it }, kind,
                Modifier.fillMaxWidth().background(if (colours.dark) Color(0xFF1C1C1E) else Color.White, RoundedCornerShape(10.dp)).padding(horizontal = 10.dp, vertical = 9.dp),
                focus,
                done = {
                    dismiss()
                    take(text)
                },
            )
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Box(
                    Modifier.weight(1f).height(48.dp).background(colours.fillTertiary, RoundedCornerShape(50)).clickable(onClick = dismiss),
                    contentAlignment = Alignment.Center,
                ) { Txt("Cancel", Type.body, colours.label) }
                Box(
                    Modifier.weight(1f).height(48.dp).background(colours.accentFill, RoundedCornerShape(50)).clickable {
                        dismiss()
                        take(text)
                    },
                    contentAlignment = Alignment.Center,
                ) { Txt(confirm, Type.headline, Color.White) }
            }
        }
    }
}

/**
 * A card of rows the person can take away and put in order, as a list in edit mode: swiped from the trailing edge a
 * row offers Delete; while `editing`, each row has the red mark that offers it too, and a handle to drag it up or down.
 */
@Composable
fun <T> EditableCard(
    items: List<T>,
    key: (T) -> Any,
    editing: Boolean,
    delete: (Int) -> Unit,
    move: (from: Int, to: Int) -> Unit,
    lineStart: Dp = Measure.rowSide,
    last: Boolean = true,
    row: @Composable RowScope.(T) -> Unit,
) {
    val density = LocalDensity.current
    var dragging by remember { mutableIntStateOf(-1) }
    var dragY by remember { mutableFloatStateOf(0f) }
    var rowHeight by remember { mutableFloatStateOf(with(density) { 52.dp.toPx() }) }
    items.forEachIndexed { i, item ->
        key(key(item)) {
            val place = Place(first = i == 0, last = last && i == items.lastIndex)
            val shift = when {
                dragging < 0 || i == dragging -> 0f
                else -> {
                    val over = dragging + (dragY / rowHeight).roundToInt()
                    when {
                        i in (dragging + 1)..over -> -rowHeight
                        i in over until dragging -> rowHeight
                        else -> 0f
                    }
                }
            }
            Box(
                Modifier
                    .onSizeChanged { rowHeight = it.height.toFloat() }
                    .graphicsLayer {
                        translationY = if (i == dragging) dragY else shift
                        shadowElevation = if (i == dragging) 12.dp.toPx() else 0f
                    },
            ) {
                EditableRow(
                    place, editing, lineStart,
                    delete = { delete(i) },
                    handle = Modifier.pointerInput(i, items.size) {
                        detectVerticalDragGestures(
                            onDragStart = {
                                dragging = i
                                dragY = 0f
                            },
                            onDragEnd = {
                                val to = (i + (dragY / rowHeight).roundToInt()).coerceIn(0, items.lastIndex)
                                dragging = -1
                                dragY = 0f
                                if (to != i) move(i, to)
                            },
                            onDragCancel = {
                                dragging = -1
                                dragY = 0f
                            },
                        ) { change, amount ->
                            change.consume()
                            dragY = (dragY + amount).coerceIn(-i * rowHeight, (items.lastIndex - i) * rowHeight)
                        }
                    },
                ) { row(item) }
            }
        }
    }
}

/**
 * A row on a card that slides to show one red action from its trailing edge (Delete, Disconnect); while `editing`, the
 * red mark before it offers the action too, and `handle` goes on the drag handle after it.
 */
@Composable
internal fun EditableRow(
    place: Place,
    editing: Boolean,
    lineStart: Dp,
    action: String = "Delete",
    delete: () -> Unit,
    onClick: (() -> Unit)? = null,
    handle: Modifier,
    content: @Composable RowScope.() -> Unit,
) {
    val drag = remember { Animatable(0f) }
    val scope = rememberCoroutineScope()
    val density = LocalDensity.current
    val reach = with(density) { (if (action.length > 7) 118.dp else 82.dp).toPx() }
    var asking by remember { mutableStateOf(false) }
    LaunchedEffect(editing) { if (!editing) asking = false }
    LaunchedEffect(asking) { drag.animateTo(if (asking) -reach else 0f, tween(200)) }
    val separator = colours.separator
    val inset by animateDpAsState(if (editing) 40.dp else 0.dp, tween(200))
    Box(
        Modifier
            .padding(horizontal = Measure.cardSide)
            .fillMaxWidth()
            .clip(place.shape())
            .background(colours.card)
            .drawWithContent {
                drawContent()
                if (!place.last) {
                    val y = size.height - 1.dp.toPx() / 2
                    drawLine(separator, Offset((lineStart + inset).toPx(), y), Offset(size.width - Measure.rowSide.toPx(), y), 1.dp.toPx())
                }
            },
    ) {
        // The row's full height, as the session rows' actions.
        if (drag.value < 0f) {
            Box(Modifier.matchParentSize()) {
                Box(
                    Modifier.align(Alignment.CenterEnd).fillMaxHeight().width(with(density) { (-drag.value).toDp() }).background(colours.red).clickable {
                        asking = false
                        delete()
                    },
                    contentAlignment = Alignment.Center,
                ) { Txt(action, Type.body, Color.White, maxLines = 1) }
            }
        }
        Row(
            Modifier
                .offset { IntOffset(drag.value.roundToInt(), 0) }
                .fillMaxWidth()
                .background(colours.card)
                .pointerInput(editing) {
                    if (editing) return@pointerInput
                    detectHorizontalDragGestures(
                        onDragEnd = {
                            scope.launch {
                                // A full swipe deletes at once, as the system's does; any other action waits for its button.
                                if (action == "Delete" && drag.value < -size.width * 0.55f) {
                                    drag.animateTo(-size.width.toFloat(), tween(160))
                                    delete()
                                    drag.snapTo(0f)
                                } else {
                                    asking = drag.value < -reach / 2
                                    drag.animateTo(if (asking) -reach else 0f, tween(200))
                                }
                            }
                        },
                    ) { change, amount ->
                        change.consume()
                        scope.launch { drag.snapTo(minOf(0f, drag.value + amount)) }
                    }
                }
                .then(
                    if (onClick != null || asking) {
                        Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { if (asking) asking = false else onClick?.invoke() }
                    } else {
                        Modifier
                    },
                )
                .heightIn(min = 52.dp)
                .padding(start = Measure.rowSide, end = if (editing) 0.dp else Measure.rowSide, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (editing) {
                Box(Modifier.size(28.dp).clickable(remember { MutableInteractionSource() }, indication = null) { asking = !asking }, contentAlignment = Alignment.CenterStart) {
                    Symbol(Symbols.minusCircleFill, colours.red, 22.dp)
                }
                Spacer(Modifier.width(12.dp))
            }
            content()
            if (editing) {
                Box(handle.size(52.dp, 36.dp), contentAlignment = Alignment.Center) { Symbol(Symbols.reorder, colours.tertiary, 15.dp) }
            }
        }
    }
}

/** Plain text a person can press: the toolbar buttons of a pushed page ("Edit", "Done"). */
@Composable
fun BarText(title: String, enabled: Boolean = true, bold: Boolean = false, go: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    Box(
        Modifier
            .height(44.dp)
            .shadow(8.dp, CircleShape, ambientColor = colours.shadow, spotColor = colours.shadow)
            .background(colours.bar, CircleShape)
            .clickable(interaction, indication = null, enabled = enabled, onClick = go)
            .padding(horizontal = 16.dp)
            .graphicsLayer { alpha = if (!enabled) 0.35f else if (pressed) 0.6f else 1f },
        contentAlignment = Alignment.Center,
    ) { Txt(title, Type.body.weight(if (bold) FontWeight.SemiBold else FontWeight.Normal), colours.label, maxLines = 1) }
}

/** A round button of the system's glass in a sheet's or a page's bar, holding a symbol (✕ to cancel, ✓ to save). */
@Composable
fun BarSymbol(symbol: androidx.compose.ui.graphics.vector.ImageVector, prominent: Boolean = false, enabled: Boolean = true, size: Dp = 17.dp, go: () -> Unit) {
    val fill = if (prominent && enabled) colours.accentFill else colours.bar
    Box(
        Modifier
            .size(44.dp)
            .shadow(if (prominent && enabled) 0.dp else 8.dp, CircleShape, ambientColor = colours.shadow, spotColor = colours.shadow)
            .background(fill, CircleShape)
            .then(if (!prominent || !enabled) Modifier.border(1.dp / LocalDensity.current.density, colours.barEdge, CircleShape) else Modifier)
            .clickable(remember { MutableInteractionSource() }, indication = null, enabled = enabled, onClick = go),
        contentAlignment = Alignment.Center,
    ) { Symbol(symbol, if (prominent && enabled) Color.White else if (enabled) colours.label else colours.tertiary, size) }
}
