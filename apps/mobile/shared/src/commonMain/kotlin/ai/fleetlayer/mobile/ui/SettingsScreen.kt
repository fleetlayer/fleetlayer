package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.PushPermission
import ai.fleetlayer.mobile.core.HexColour
import ai.fleetlayer.mobile.core.MarkColours
import ai.fleetlayer.mobile.core.RowSize
import ai.fleetlayer.mobile.core.StatusMark
import ai.fleetlayer.mobile.core.Theme
import ai.fleetlayer.mobile.core.WorkingStyle
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

/** Settings' first screen. `push` opens one of its pages. */
@Composable
fun SettingsScreen(push: (Route) -> Unit) {
    val model = LocalModel.current
    val startPage = LocalStartPage.current
    var adding by remember { mutableStateOf(startPage == "addfleet") }
    var joining by remember { mutableStateOf(false) }
    var disconnecting by remember { mutableStateOf<ai.fleetlayer.mobile.app.Account?>(null) }
    val settings = model.settings
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) {
        TopTitle("Settings")
        FormScroll {
            // What people come here for first: approving and being told, on this phone.
            FormSection(header = "This phone") {
                row { PushRow(it, "Approve from this phone", lineStart = TILED_LINE, leading = { SettingTile(Symbols.presence) }) { push(Route.Approver) } }
                // Notifications the person put off at the app's question, or refused at the system's (sc-11101).
                when {
                    model.pushPermission == PushPermission.NOT_ASKED && model.pushLater ->
                        row { ButtonRow(it, "Turn on notifications", tile = Symbols.bell) { model.allowPush() } }
                    model.pushPermission == PushPermission.REFUSED ->
                        row { ButtonRow(it, "Turn on notifications in Settings", tile = Symbols.bell) { model.openPushSettings() } }
                    else -> Unit
                }
            }
            model.crashReports?.takeIf { it.available }?.let { reports ->
                var sending by remember { mutableStateOf(reports.wanted) }
                FormSection(footer = "Where in the app it crashed, its version, and the phone's model and system version. Never your fleet, your sessions or who you are.") {
                    row {
                        ToggleRow(it, "Send crash reports", sending, tile = Symbols.exclamationTriangle) { on ->
                            sending = on
                            reports.set(on)
                        }
                    }
                }
            }
            // One fleet needs no list of them: its name is under Sign out.
            val several = model.accounts.size > 1
            FormSection(header = "Your fleet") {
                if (several) {
                    for (account in model.accounts) {
                        row { place ->
                            SwipeRow(place, "Sign out", { disconnecting = account }, onClick = { model.show(account) }, lineStart = TILED_LINE) {
                                SettingTile(Symbols.building)
                                Spacer(Modifier.width(12.dp))
                                Column(Modifier.weight(1f).padding(vertical = 7.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                    Txt(account.host, Type.body, maxLines = 1)
                                    Txt(account.handle, Type.footnote, colours.secondary, maxLines = 1)
                                }
                                val n = model.waiting[account.id] ?: 0
                                if (n > 0) {
                                    MarkView(StatusMark.NEEDS_YOU, 9.dp)
                                    Spacer(Modifier.width(6.dp))
                                    Txt("$n", Type.subheadline.copy(fontFeatureSettings = "tnum"), colours.secondary)
                                    Spacer(Modifier.width(10.dp))
                                }
                                if (account == model.current) Symbol(Symbols.checkmark, colours.accent, 20.dp)
                            }
                        }
                    }
                }
                if (model.planeRoots() != null) row { PushRow(it, "Recovery kit", lineStart = TILED_LINE, leading = { SettingTile(Symbols.lockFill) }) { push(Route.PlaneRoot) } }
                model.outsideAgents()?.let { outside ->
                    row {
                        PushRow(it, "Outside agents", lineStart = TILED_LINE, leading = { SettingTile(Symbols.globe) }) {
                            outside.settle()
                            push(Route.OutsideAgents)
                        }
                    }
                }
                row { ButtonRow(it, "Add a fleet", tile = Symbols.plus) { adding = true } }
                if (model.joinUnavailable == null) row { ButtonRow(it, "Add this phone with a code", tile = Symbols.arrowLeftArrowRight) { joining = true } }
            }
            FormSection(header = "Appearance") {
                row {
                    val themes = listOf("System" to Theme.SYSTEM, "Light" to Theme.LIGHT, "Dark" to Theme.DARK)
                    MenuRow(
                        it, "Theme", themes.first { t -> t.second == settings.theme }.first,
                        themes.map { (title, theme) -> MenuItem(title, chosen = theme == settings.theme) { model.settings = model.settings.copy(theme = theme) } },
                        tile = Symbols.circleLeftHalf,
                    )
                }
                row {
                    val sizes = listOf("Regular" to RowSize.REGULAR, "Compact" to RowSize.COMPACT)
                    MenuRow(
                        it, "Interface size", sizes.first { s -> s.second == settings.size }.first,
                        sizes.map { (title, size) -> MenuItem(title, chosen = size == settings.size) { model.settings = model.settings.copy(size = size) } },
                        tile = Symbols.reorder,
                    )
                }
                row { PushRow(it, "Status marks", lineStart = TILED_LINE, leading = { SettingTile(Symbols.squareGrid) }) { push(Route.Marks) } }
                row { PushRow(it, "Icons", lineStart = TILED_LINE, leading = { SettingTile(Symbols.photoOnRectangle) }) { push(Route.Icons) } }
                row { ToggleRow(it, "Show machine", settings.showMachine, tile = Symbols.desktopcomputer) { on -> model.settings = model.settings.copy(showMachine = on) } }
                row { ToggleRow(it, "Show tool steps", settings.expandTools, tile = Symbols.terminal) { on -> model.settings = model.settings.copy(expandTools = on) } }
                // Said the positive way round: on unless the person stopped them.
                row { ToggleRow(it, "Animations", !settings.still, tile = Symbols.sparkle) { on -> model.settings = model.settings.copy(still = !on) } }
            }
            val current = model.current
            FormSection(footer = current?.let { "${it.handle} · ${it.host}" }) {
                row { ButtonRow(it, "Sign out", colours.red) { model.disconnect() } }
            }
        }
    }
    if (adding) {
        val shown = model.current?.id
        Sheet("Add a fleet", fraction = 0.92f, dismiss = { adding = false }, leading = SheetButton("Cancel") { adding = false }, trailing = null) {
            ConnectScreen(adding = true)
        }
        // Signed in to the new one: it's the fleet shown now.
        androidx.compose.runtime.LaunchedEffect(model.current?.id) { if (model.current?.id != shown) adding = false }
    }
    if (joining) {
        val form = remember { ai.fleetlayer.mobile.app.JoinForm(model).apply { address = model.current?.address?.removePrefix("https://") ?: "" } }
        val stop = {
            form.stop()
            joining = false
        }
        Sheet("Add this phone", fraction = 0.92f, dismiss = stop, leading = SheetButton("Cancel") { stop() }, trailing = null) {
            FormScroll { JoinSteps(form) }
        }
        // Joined: the fleet it joined is the one shown now.
        androidx.compose.runtime.LaunchedEffect(form.joined) { if (form.joined) joining = false }
    }
    disconnecting?.let { account ->
        // Not on a full swipe: it forgets what's typed and unsent for that fleet.
        Confirm("Sign out of ${account.host}?", null, "Sign out", act = { model.disconnect(account) }, dismiss = { disconnecting = null })
    }
}

/** A row that offers one action when it's swiped from the trailing edge (never on a full swipe). */
@Composable
fun SwipeRow(place: Place, action: String, act: () -> Unit, onClick: (() -> Unit)? = null, lineStart: androidx.compose.ui.unit.Dp = Measure.rowSide, content: @Composable androidx.compose.foundation.layout.RowScope.() -> Unit) {
    EditableRow(place, editing = false, lineStart = lineStart, action = action, delete = act, onClick = onClick, handle = Modifier, content = content)
}

/** How each status mark looks: a row per mark, drawn as it will be in the list. */
@Composable
fun MarkSettings(back: () -> Unit, push: (Route) -> Unit) {
    val model = LocalModel.current
    val settings = model.settings
    Pushed("Status marks", back) {
        FormScroll {
            // A mark that's switched off isn't one to colour.
            val marks = MARKS.filter { it.first != StatusMark.JUST_FINISHED || settings.justFinished != null }
            FormSection {
                for ((mark, name) in marks) {
                    row {
                        PushRow(it, name, lineStart = Measure.rowSide + 24.dp, leading = { MarkView(mark, 12.dp) }) { push(Route.MarkColour(mark)) }
                    }
                }
            }
            FormSection(header = "Working") {
                row {
                    SegmentedRow(it, listOf("Pulse" to WorkingStyle.PULSE, "Dot" to WorkingStyle.DOT), settings.working) { style ->
                        model.settings = model.settings.copy(working = style)
                    }
                }
            }
            FormSection(header = "Just finished") {
                row {
                    SegmentedRow(it, listOf("Off" to null, "1 min" to 60.0, "5 min" to 300.0, "15 min" to 900.0), settings.justFinished) { after ->
                        model.settings = model.settings.copy(justFinished = after)
                    }
                }
            }
            if (settings.colours != MarkColours()) {
                FormSection { row { ButtonRow(it, "Reset colours") { model.settings = model.settings.copy(colours = MarkColours()) } } }
            }
        }
    }
}

/** The marks, as Settings names them. */
val MARKS = listOf(
    StatusMark.NEEDS_YOU to "Needs you", StatusMark.WORKING to "Working", StatusMark.JUST_FINISHED to "Just finished",
    StatusMark.UNREAD to "Unread", StatusMark.READ to "Read", StatusMark.MUTED_IDLE to "Muted or idle",
)

/** One mark's colour: a grid to pick from, or any colour at all. */
@Composable
fun MarkColourPage(mark: StatusMark, back: () -> Unit) {
    val model = LocalModel.current
    val dark = colours.dark
    val name = MARKS.firstOrNull { it.first == mark }?.second ?: ""
    val current = model.settings.colour(mark, dark)
    val standard = MarkColours.standard(mark, model.settings.working, dark)
    val offered = listOf(standard) + MarkColours.palette.filter { it != standard }
    var custom by remember { mutableStateOf(false) }
    fun set(colour: HexColour?) {
        val s = model.settings
        val c = s.colours
        model.settings = s.copy(
            colours = when (mark) {
                StatusMark.NEEDS_YOU -> c.copy(needsYou = colour)
                StatusMark.WORKING -> c.withWorking(s.working, colour)
                StatusMark.JUST_FINISHED -> c.copy(justFinished = colour)
                StatusMark.UNREAD -> c.copy(unread = colour)
                StatusMark.READ -> c.copy(read = colour)
                StatusMark.MUTED_IDLE, StatusMark.STOPPED, StatusMark.OUT_OF_USAGE -> c.copy(mutedIdle = colour)
            },
        )
    }
    Pushed(name, back, titleContent = {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            MarkView(mark, 11.dp)
            Txt(name, Type.headline, maxLines = 1)
        }
    }) {
        FormScroll {
            FormSection {
                row { place ->
                    CardRow(place, padding = androidx.compose.foundation.layout.PaddingValues(horizontal = 20.dp, vertical = 12.dp)) {
                        Swatches(offered.map { Color(it) }, offered.indexOf(current).takeIf { it >= 0 }, { i -> set(if (offered[i] == standard) null else offered[i]) }, Modifier.weight(1f))
                    }
                }
            }
            FormSection {
                row { place -> ColourWellRow(place, "Custom", Color(current)) { custom = true } }
            }
        }
    }
    if (custom) {
        ColourPicker(current, dismiss = { custom = false }) { picked -> set(if (picked == standard) null else picked) }
    }
}

/** A row that opens a colour picker, the colour shown in a ring at its trailing end. */
@Composable
fun ColourWellRow(place: Place, title: String, colour: Color, open: () -> Unit) {
    FormRow(place, onClick = open) {
        Txt(title, Type.body, modifier = Modifier.weight(1f))
        Box(
            Modifier
                .size(30.dp)
                .border(3.dp, Brush.sweepGradient(listOf(Color(0xFFFF3B30), Color(0xFFFFCC00), Color(0xFF34C759), Color(0xFF00C7BE), Color(0xFF007AFF), Color(0xFFAF52DE), Color(0xFFFF3B30))), CircleShape)
                .padding(5.dp)
                .background(colour, CircleShape),
        )
    }
}

/**
 * Any colour: a field of saturation and brightness, a strip of hues and the colour's code, in a sheet. Picked as it's
 * moved; Done closes it.
 */
@Composable
fun ColourPicker(start: HexColour, dismiss: () -> Unit, pick: (HexColour) -> Unit) {
    val (h0, s0, v0) = remember { hsv(start) }
    var hue by remember { mutableFloatStateOf(h0) }
    var sat by remember { mutableFloatStateOf(s0) }
    var value by remember { mutableFloatStateOf(v0) }
    fun now(): HexColour = hex(hue, sat, value)
    Sheet("Colours", fraction = 0.62f, dismiss = dismiss) {
        Column(Modifier.padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(18.dp)) {
            val pure = Color.hsv(hue, 1f, 1f)
            Canvas(
                Modifier
                    .fillMaxWidth()
                    .aspectRatio(1.6f)
                    .background(Color.White, RoundedCornerShape(12.dp))
                    .pointerInput(Unit) {
                        fun at(o: Offset) {
                            sat = (o.x / size.width).coerceIn(0f, 1f)
                            value = 1f - (o.y / size.height).coerceIn(0f, 1f)
                            pick(now())
                        }
                        detectTapGestures { at(it) }
                    }
                    .pointerInput(Unit) {
                        detectDragGestures { change, _ ->
                            change.consume()
                            sat = (change.position.x / size.width).coerceIn(0f, 1f)
                            value = 1f - (change.position.y / size.height).coerceIn(0f, 1f)
                            pick(now())
                        }
                    },
            ) {
                val r = androidx.compose.ui.geometry.CornerRadius(12.dp.toPx())
                drawRoundRect(Brush.horizontalGradient(listOf(Color.White, pure)), cornerRadius = r)
                drawRoundRect(Brush.verticalGradient(listOf(Color.Transparent, Color.Black)), cornerRadius = r)
                val c = Offset(sat * size.width, (1 - value) * size.height)
                drawCircle(Color.White, 12.dp.toPx(), c, style = Stroke(3.dp.toPx()))
            }
            Canvas(
                Modifier
                    .fillMaxWidth()
                    .height(30.dp)
                    .pointerInput(Unit) {
                        detectTapGestures {
                            hue = (it.x / size.width * 360f).coerceIn(0f, 359.9f)
                            pick(now())
                        }
                    }
                    .pointerInput(Unit) {
                        detectDragGestures { change, _ ->
                            change.consume()
                            hue = (change.position.x / size.width * 360f).coerceIn(0f, 359.9f)
                            pick(now())
                        }
                    },
            ) {
                drawRoundRect(
                    Brush.horizontalGradient((0..6).map { Color.hsv(it * 60f % 360f, 1f, 1f) }),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(size.height / 2),
                )
                drawCircle(Color.White, size.height / 2 - 1.dp.toPx(), Offset(hue / 360f * size.width, size.height / 2), style = Stroke(3.dp.toPx()))
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(44.dp).background(Color(now()), RoundedCornerShape(10.dp)))
                Spacer(Modifier.width(14.dp))
                Txt(now().description, Type.body.copy(fontFeatureSettings = "tnum"), colours.secondary)
            }
        }
    }
}

private fun hsv(colour: HexColour): Triple<Float, Float, Float> {
    val c = colour.rgb
    val max = maxOf(c.red, c.green, c.blue)
    val min = minOf(c.red, c.green, c.blue)
    val d = max - min
    val h = when {
        d == 0.0 -> 0.0
        max == c.red -> 60 * (((c.green - c.blue) / d) % 6)
        max == c.green -> 60 * ((c.blue - c.red) / d + 2)
        else -> 60 * ((c.red - c.green) / d + 4)
    }
    return Triple(((h + 360) % 360).toFloat(), if (max == 0.0) 0f else (d / max).toFloat(), max.toFloat())
}

private fun hex(hue: Float, sat: Float, value: Float): HexColour {
    val c = Color.hsv(hue, sat, value)
    fun byte(v: Float) = (v.coerceIn(0f, 1f) * 255).roundToInt().toString(16).padStart(2, '0')
    return HexColour.parse(byte(c.red) + byte(c.green) + byte(c.blue))!!
}
