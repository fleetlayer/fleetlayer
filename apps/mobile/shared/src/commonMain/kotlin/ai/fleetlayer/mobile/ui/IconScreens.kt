package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.addingGroup
import ai.fleetlayer.mobile.app.moved
import ai.fleetlayer.mobile.app.movingGroup
import ai.fleetlayer.mobile.app.removingGroup
import ai.fleetlayer.mobile.app.renamingGroup
import ai.fleetlayer.mobile.app.withGroupIcon
import ai.fleetlayer.mobile.core.HexColour
import ai.fleetlayer.mobile.core.IconChoice
import ai.fleetlayer.mobile.core.IconRule
import ai.fleetlayer.mobile.core.MarkColours
import ai.fleetlayer.mobile.core.SessionIcon
import ai.fleetlayer.mobile.core.ViewGroup
import ai.fleetlayer.mobile.core.find
import ai.fleetlayer.mobile.core.fold
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid
import kotlinx.coroutines.launch

/** Saved pictures drawn once and kept, by name, as the iPhone app's cache of them. */
private object IconImages {
    val drawn = mutableStateMapOf<String, ImageBitmap>()
}

/** A saved picture, drawn for an icon: null until it's been read. */
@Composable
private fun savedPicture(name: String): ImageBitmap? {
    val model = LocalModel.current
    val drawn = IconImages.drawn[name]
    LaunchedEffect(name) {
        if (IconImages.drawn[name] == null) {
            val bytes = model.iconPictures.read(name) ?: return@LaunchedEffect
            drawPicture(bytes, 192)?.let { IconImages.drawn[name] = it }
        }
    }
    return drawn
}

/** An icon, whichever kind it is, in a rounded square: a saved picture, or one every client can draw. */
@Composable
fun IconView(choice: IconChoice, size: Dp = 26.dp, modifier: Modifier = Modifier) {
    val image = choice.image?.let { savedPicture(it) }
    if (image != null) {
        Image(image, null, modifier.size(size).clip(RoundedCornerShape(size * 0.26f)), contentScale = ContentScale.Fit)
    } else {
        IconSquare(choice.icon ?: SessionIcon(text = ""), size, modifier)
    }
}

/** Icons: whether they're shown, the rules that give them by name, and the saved pictures. */
@Composable
fun IconSettings(back: () -> Unit) {
    val model = LocalModel.current
    val settings = model.settings
    // A new rule being written (`-demoPage rule`), for the pictures.
    val startRule = if (LocalStartPage.current == "rule") IconRule(id = "rule-new", match = IconRule.Match.STARTS_WITH, text = "deploy", icon = IconChoice()) else null
    var editing by remember { mutableStateOf(startRule) }
    var reordering by remember { mutableStateOf(false) }
    Pushed(
        "Icons", back,
        trailing = if (settings.iconRules.size > 1) ({ BarText(if (reordering) "Done" else "Edit", bold = reordering) { reordering = !reordering } }) else null,
    ) {
        FormScroll {
            FormSection {
                row { ToggleRow(it, "Show icons", settings.showIcons) { on -> model.settings = model.settings.copy(showIcons = on) } }
            }
            FormHeader("Rules")
            val rules = settings.iconRules
            EditableCard(
                rules, key = { it.id }, editing = reordering,
                delete = { i -> model.settings = model.settings.copy(iconRules = model.settings.iconRules.filterIndexed { j, _ -> j != i }) },
                move = { from, to -> model.settings = model.settings.copy(iconRules = model.settings.iconRules.moved(from, to)) },
                lineStart = Measure.rowSide + 42.dp,
                last = false,
            ) { rule ->
                Row(
                    Modifier.weight(1f).clickable(remember { MutableInteractionSource() }, indication = null) { if (!reordering) editing = rule },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    IconView(rule.icon, 30.dp)
                    Spacer(Modifier.width(12.dp))
                    Txt("${if (rule.match == IconRule.Match.STARTS_WITH) "Starts with" else "Contains"} “${rule.text}”", Type.body, maxLines = 1)
                }
            }
            FormRow(Place(first = rules.isEmpty(), last = true)) {
                AddRow("New rule") {
                    @OptIn(ExperimentalUuidApi::class)
                    editing = IconRule(id = Uuid.random().toString().lowercase(), match = IconRule.Match.STARTS_WITH, text = "", icon = IconChoice())
                }
            }
            FormSection(header = "Pictures") {
                if (settings.pictures.isNotEmpty()) {
                    row { place ->
                        CardRow(place, padding = PaddingValues(horizontal = Measure.rowSide, vertical = 12.dp)) {
                            PictureGrid(settings.pictures, Modifier.weight(1f))
                        }
                    }
                }
                row { place -> FormRow(place) { AddPicture() } }
            }
        }
    }
    editing?.let { rule -> RuleEditor(rule, dismiss = { editing = null }) }
}

/** The saved pictures, five to a row; a long press on one offers to remove it. */
@Composable
private fun PictureGrid(pictures: List<String>, modifier: Modifier = Modifier) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(12.dp)) {
        pictures.chunked(5).forEach { row ->
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                row.forEach { picture ->
                    Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                        RemovesPicture(picture) { IconView(IconChoice(image = picture), 52.dp) }
                    }
                }
                repeat(5 - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

/** A list's "+ New …" row: the plus and its words in the accent. */
@Composable
fun androidx.compose.foundation.layout.RowScope.AddRow(title: String, go: () -> Unit) {
    Row(
        Modifier.weight(1f).clickable(remember { MutableInteractionSource() }, indication = null, onClick = go),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Symbol(Symbols.plus, colours.accent, 17.dp)
        Txt(title, Type.body, colours.accent, maxLines = 1)
    }
}

/**
 * A long press on a saved picture offers to remove it. Removing it takes it off every session and rule that used it.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun RemovesPicture(picture: String, removed: () -> Unit = {}, onClick: (() -> Unit)? = null, content: @Composable () -> Unit) {
    val model = LocalModel.current
    val haptics = LocalHapticFeedback.current
    var asking by remember { mutableStateOf(false) }
    Box(
        Modifier.combinedClickable(
            interactionSource = remember { MutableInteractionSource() },
            indication = null,
            onLongClick = {
                haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                asking = true
            },
            onClick = { onClick?.invoke() },
        ),
    ) { content() }
    if (asking) {
        Confirm(
            "Remove this picture?", "Sessions and rules that use it lose their icon.", "Remove",
            act = {
                removed()
                model.removePicture(picture)
                IconImages.drawn.remove(picture)
            },
            dismiss = { asking = false },
        )
    }
}

/** Adds a picture to the saved ones: from the photo library, or a website's icon. Called with the new one's name. */
@Composable
fun AddPicture(added: (String) -> Unit = {}) {
    val model = LocalModel.current
    val scope = rememberCoroutineScope()
    var menu by remember { mutableStateOf(false) }
    var asking by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    fun take(failed: String, load: suspend () -> ByteArray?) {
        busy = true
        scope.launch {
            val name = load()?.let { model.addPicture(it) }
            busy = false
            if (name == null) problem = failed else added(name)
        }
    }
    val picker = rememberPicturePicker(most = 1, anyFile = false, fileLimit = 0) { picked ->
        picked.firstOrNull()?.let { item -> take("That picture couldn't be read.") { item.bytes } }
    }
    Box {
        if (busy) {
            Spinner()
        } else {
            Row(
                Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { menu = true },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Symbol(Symbols.plus, colours.accent, 17.dp)
                Txt("Add a picture", Type.body, colours.accent, maxLines = 1)
            }
        }
        if (menu) {
            Menu(
                listOf(
                    MenuItem("Photo Library", Symbols.photoOnRectangle) { picker.library() },
                    MenuItem("From a website", Symbols.globe) { asking = true },
                ),
                dismiss = { menu = false },
                place = MenuPlace.BELOW,
            )
        }
    }
    if (asking) {
        AskText("Website", "example.com", confirm = "Get icon", kind = FieldKind.ADDRESS, take = { site -> take("No icon found there.") { model.iconPictures.favicon(site) } }, dismiss = { asking = false })
    }
    problem?.let { Alert("Not added", it, dismiss = { problem = null }) }
}

/** One rule: which names it matches and the icon they get. */
@Composable
private fun RuleEditor(start: IconRule, dismiss: () -> Unit) {
    val model = LocalModel.current
    var rule by remember { mutableStateOf(start) }
    var choosing by remember { mutableStateOf(false) }
    val ready = rule.text.isNotEmpty() && (rule.icon.icon != null || rule.icon.image != null)
    val matching = model.fleet.sessions.filter { rule.matches(it.name) }
    fun keep() {
        val rules = model.settings.iconRules
        val at = rules.indexOfFirst { it.id == rule.id }
        model.settings = model.settings.copy(iconRules = if (at >= 0) rules.toMutableList().also { it[at] = rule } else rules + rule)
    }
    Sheet(
        "Rule", fraction = 0.92f, dismiss = dismiss,
        leading = SheetButton("Cancel", go = dismiss),
        trailing = SheetButton("Save", prominent = true, enabled = ready) {
            keep()
            dismiss()
        },
    ) {
        FormScroll {
            FormSection(
                gap = 30.dp,
                footer = if (rule.text.isNotEmpty()) (if (matching.isEmpty()) "No sessions" else "${matching.size} session${if (matching.size == 1) "" else "s"}") else null,
            ) {
                row {
                    SegmentedRow(it, listOf("Starts with" to IconRule.Match.STARTS_WITH, "Contains" to IconRule.Match.CONTAINS), rule.match) { m -> rule = rule.copy(match = m) }
                }
                row { FieldRow(it, "Text", rule.text, { t -> rule = rule.copy(text = t) }) }
                row { place ->
                    FormRow(place, onClick = { choosing = true }) {
                        Txt("Icon", Type.body, modifier = Modifier.weight(1f))
                        if (rule.icon.icon != null || rule.icon.image != null) {
                            IconView(rule.icon, 30.dp)
                            Spacer(Modifier.width(10.dp))
                        }
                        Chevron()
                    }
                }
            }
            FormSection {
                // A session with an icon of its own keeps it, until this puts the rule's in its place.
                row {
                    ButtonRow(it, "Apply to existing sessions", enabled = ready && matching.isNotEmpty()) {
                        keep()
                        model.followRules(matching.map { s -> s.address })
                        dismiss()
                    }
                }
            }
        }
    }
    if (choosing) {
        IconEditor(
            "Icon",
            icon = if (rule.icon.icon == null && rule.icon.image == null) null else rule.icon,
            dismiss = { choosing = false },
            save = { icon -> rule = rule.copy(icon = icon ?: IconChoice()) },
        )
    }
}

/**
 * Choosing an icon: one from the set or a letter or emoji, and the colour behind it; or one of the saved pictures,
 * when they're offered (`pictures`: they stay on this phone, while a group's icon is kept with the fleet). `others`
 * are the names of the other sessions it could go on too.
 */
@Composable
fun IconEditor(
    title: String,
    icon: IconChoice?,
    dismiss: () -> Unit,
    pictures: Boolean = true,
    others: List<String> = emptyList(),
    saveOthers: (String, IconChoice) -> Unit = { _, _ -> },
    save: (IconChoice?) -> Unit,
) {
    val model = LocalModel.current
    var text by remember { mutableStateOf(icon?.icon?.text ?: "") }
    var name by remember { mutableStateOf(icon?.icon?.icon) }
    var image by remember { mutableStateOf(icon?.image) }
    var colour by remember { mutableStateOf(icon?.icon?.colour) }
    var search by remember { mutableStateOf("") }
    var spreading by remember { mutableStateOf(false) }
    var contains by remember { mutableStateOf("") }
    var custom by remember { mutableStateOf(false) }
    val chosen: IconChoice? = when {
        image != null -> IconChoice(image = image)
        name != null -> IconChoice(icon = SessionIcon(icon = name, colour = colour))
        text.trim().isNotEmpty() -> IconChoice(icon = SessionIcon(text = text.trim(), colour = colour))
        else -> null
    }
    fun matching(part: String): List<String> {
        val wanted = fold(part.trim()).text
        if (wanted.isEmpty()) return emptyList()
        return others.filter { fold(it).find(wanted) != null }
    }
    Sheet(
        title, fraction = 0.94f, dismiss = dismiss,
        leading = SheetButton("Cancel", go = dismiss),
        trailing = SheetButton("Save", prominent = true, enabled = chosen != null) {
            val picked = chosen ?: return@SheetButton
            save(picked)
            if (spreading && matching(contains).isNotEmpty()) saveOthers(contains.trim(), picked)
            dismiss()
        },
    ) {
        FormScroll {
            FormSection(gap = 30.dp) {
                row { place ->
                    CardRow(place, padding = PaddingValues(horizontal = Measure.rowSide, vertical = 19.dp)) {
                        IconView(chosen ?: IconChoice(icon = SessionIcon(text = "", colour = colour)), 52.dp)
                        Spacer(Modifier.width(16.dp))
                        Field(
                            "Letter or emoji", text,
                            { typed ->
                                // One or two characters, as a person counts them. Typing one puts the set's icon down.
                                text = firstCharacters(typed, 2)
                                if (text.isNotEmpty()) {
                                    name = null
                                    image = null
                                }
                            },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }
            if (pictures) {
                FormSection {
                    if (model.settings.pictures.isNotEmpty()) {
                        row { place ->
                            CardRow(place, padding = PaddingValues(start = Measure.rowSide, top = 10.dp, bottom = 10.dp)) {
                                SavedPictures(image) { picture ->
                                    image = picture
                                    name = null
                                    text = ""
                                }
                            }
                        }
                    }
                    row { place ->
                        FormRow(place) {
                            AddPicture { added ->
                                image = added
                                name = null
                                text = ""
                            }
                        }
                    }
                }
            }
            FormSection {
                row { place ->
                    FieldRow(
                        place, "Search icons", search, { search = it },
                        leading = { Symbol(Symbols.search, colours.secondary, 17.dp) },
                        trailing = if (search.isNotEmpty()) ({
                            Box(Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { search = "" }) { Symbol(Symbols.clear, colours.secondary, 18.dp) }
                        }) else null,
                    )
                }
                row { place ->
                    val found = IconSet.search(search)
                    CardRow(place, padding = PaddingValues(horizontal = Measure.rowSide, vertical = 10.dp)) {
                        if (found.isEmpty()) {
                            Txt("No icons", Type.body, colours.secondary)
                        } else {
                            IconGrid(found, name, Modifier.weight(1f)) { picked ->
                                name = picked
                                text = ""
                                image = null
                            }
                        }
                    }
                }
            }
            FormSection {
                row { place ->
                    CardRow(place, padding = PaddingValues(horizontal = 20.dp, vertical = 12.dp)) {
                        val offered = listOf<HexColour?>(null) + MarkColours.iconPalette
                        Swatches(offered.map { it?.let { c -> Color(c) } }, offered.indexOf(colour).takeIf { it >= 0 }, { i -> colour = offered[i] }, Modifier.weight(1f))
                    }
                }
                row { place -> ColourWellRow(place, "Custom", colour?.let { Color(it) } ?: colours.gray) { custom = true } }
            }
            if (others.isNotEmpty()) {
                FormSection {
                    row { ToggleRow(it, "Apply to others", spreading) { on -> spreading = on } }
                    if (spreading) {
                        row { FieldRow(it, "Name contains", contains, { c -> contains = c }) }
                        if (contains.trim().isNotEmpty()) {
                            row { place ->
                                val n = matching(contains).size
                                FormRow(place) { Txt(if (n == 0) "No sessions" else "$n session${if (n == 1) "" else "s"}", Type.body, colours.secondary) }
                            }
                        }
                    }
                }
            }
            if (icon != null) {
                FormSection {
                    row {
                        ButtonRow(it, "Remove icon", colours.red) {
                            save(null)
                            dismiss()
                        }
                    }
                }
            }
        }
    }
    if (custom) ColourPicker(colour ?: HexColour.parse("#8e8e93")!!, dismiss = { custom = false }) { colour = it }
}

/** The first `n` characters of a text as a person counts them: an emoji made of several code points counts once. */
internal fun firstCharacters(text: String, n: Int): String {
    var count = 0
    var i = 0
    while (i < text.length) {
        if (count == n) return text.substring(0, i)
        i = nextCharacter(text, i)
        count++
    }
    return text
}

/** Where the character starting at `i` ends: a surrogate pair, and what joins on to it (variation selectors, skin tones, joiners). */
private fun nextCharacter(text: String, start: Int): Int {
    var i = start
    fun step() {
        i += if (text[i].isHighSurrogate() && i + 1 < text.length && text[i + 1].isLowSurrogate()) 2 else 1
    }
    step()
    while (i < text.length) {
        val c = text[i]
        val code = if (c.isHighSurrogate() && i + 1 < text.length) ((c.code - 0xD800) shl 10) + (text[i + 1].code - 0xDC00) + 0x10000 else c.code
        val joins = code == 0x200D || code in 0xFE00..0xFE0F || code in 0x1F3FB..0x1F3FF || code in 0xE0020..0xE007F || code == 0x20E3
        if (!joins) break
        val wasJoiner = code == 0x200D
        step()
        if (wasJoiner && i < text.length) step()
    }
    return i
}

/** The saved pictures in a row that scrolls: five and a half show, so half a picture at the edge says there are more. */
@Composable
private fun SavedPictures(chosen: String?, choose: (String) -> Unit) {
    val model = LocalModel.current
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val side = (maxWidth - 8.dp * 5) / 5.5f
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            model.settings.pictures.forEach { picture ->
                RemovesPicture(picture, removed = { if (chosen == picture) choose("") }, onClick = { choose(picture) }) {
                    Box(
                        Modifier
                            .size(side)
                            .then(if (chosen == picture) Modifier.border(2.5.dp, colours.accent, RoundedCornerShape(14.dp)) else Modifier)
                            .padding(3.dp),
                        contentAlignment = Alignment.Center,
                    ) { IconView(IconChoice(image = picture), side - 6.dp) }
                }
            }
            Spacer(Modifier.width(8.dp))
        }
    }
}

/** Icons from the set, seven to a row, the chosen one on a tinted square. */
@Composable
private fun IconGrid(icons: List<IconSet.Icon>, chosen: String?, modifier: Modifier = Modifier, choose: (String) -> Unit) {
    val font = phosphor()
    val tint = colours.accent.copy(alpha = 0.22f)
    Column(modifier.padding(vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        icons.chunked(7).forEach { row ->
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                row.forEach { one ->
                    Box(
                        Modifier
                            .weight(1f)
                            .height(40.dp)
                            .background(if (chosen == one.n) tint else Color.Transparent, RoundedCornerShape(9.dp))
                            .clickable(remember { MutableInteractionSource() }, indication = null) { choose(one.n) },
                        contentAlignment = Alignment.Center,
                    ) { BasicText(one.glyph, style = TextStyle(fontFamily = font, fontSize = 24.sp, color = colours.label, textAlign = TextAlign.Center)) }
                }
                // A short last row keeps the columns' width.
                repeat(7 - row.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

/** The person's own groups: their names, icons and order. */
@Composable
fun GroupsEditor(back: () -> Unit) {
    val model = LocalModel.current
    var naming by remember { mutableStateOf<ViewGroup?>(null) }
    var adding by remember { mutableStateOf(false) }
    var iconFor by remember { mutableStateOf<ViewGroup?>(null) }
    var editing by remember { mutableStateOf(false) }
    val groups = model.view.groups
    Pushed(
        "Groups", back,
        trailing = if (groups.isNotEmpty()) ({ BarText(if (editing) "Done" else "Edit", bold = editing) { editing = !editing } }) else null,
    ) {
        FormScroll {
            Spacer(Modifier.height(27.dp))
            EditableCard(
                groups, key = { it.id }, editing = editing,
                delete = { i -> model.changeView { it.removingGroup(i) } },
                move = { from, to -> model.changeView { it.movingGroup(from, to) } },
                lineStart = Measure.rowSide + 40.dp,
                last = false,
            ) { group ->
                Box(Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { iconFor = group }) {
                    val icon = group.icon
                    if (icon != null) {
                        IconSquare(icon, 28.dp)
                    } else {
                        val line = colours.secondary.copy(alpha = colours.secondary.alpha * 0.5f)
                        Canvas(Modifier.size(28.dp)) {
                            drawRoundRect(
                                line, topLeft = Offset(0.5.dp.toPx(), 0.5.dp.toPx()),
                                size = androidx.compose.ui.geometry.Size(size.width - 1.dp.toPx(), size.height - 1.dp.toPx()),
                                cornerRadius = androidx.compose.ui.geometry.CornerRadius(7.dp.toPx()),
                                style = Stroke(1.dp.toPx(), pathEffect = PathEffect.dashPathEffect(floatArrayOf(3.dp.toPx(), 3.dp.toPx()))),
                            )
                        }
                    }
                }
                Spacer(Modifier.width(12.dp))
                Row(
                    Modifier.weight(1f).clickable(remember { MutableInteractionSource() }, indication = null) { naming = group },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Txt(group.label, Type.body, modifier = Modifier.weight(1f), maxLines = 1)
                    Txt("${group.sessions.size}", Type.body.copy(fontFeatureSettings = "tnum"), colours.secondary)
                }
            }
            FormRow(Place(first = groups.isEmpty(), last = true)) { AddRow("New group") { adding = true } }
        }
    }
    if (adding) {
        AskText("New group", "Name", confirm = "Add", take = { typed -> model.changeView { it.addingGroup(typed) } }, dismiss = { adding = false })
    }
    naming?.let { group ->
        AskText("Rename group", "Name", initial = group.label, confirm = "Save", take = { typed -> model.changeView { it.renamingGroup(group.id, typed) } }, dismiss = { naming = null })
    }
    iconFor?.let { group ->
        IconEditor(group.label, group.icon?.let { IconChoice(icon = it) }, dismiss = { iconFor = null }, pictures = false) { icon ->
            model.changeView { it.withGroupIcon(group.id, icon?.icon) }
        }
    }
}
