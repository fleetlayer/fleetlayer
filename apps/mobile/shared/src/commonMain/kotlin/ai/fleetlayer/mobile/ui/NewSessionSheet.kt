package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.NewSessionForm
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.clickable
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.foundation.text.BasicText
import ai.fleetlayer.mobile.core.Copy
import ai.fleetlayer.mobile.app.Waits
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.Row
import androidx.compose.runtime.withFrameNanos
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.getValue
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * New Session (sc-9584): a name, the machine (the one with the most room first; a full one shown but not choosable),
 * its harness, session manager and model, the folder, an optional first message and a usage tier. Once it's started
 * and the fleet lists it, its conversation opens.
 */
@Composable
fun NewSessionSheet(
    dismiss: () -> Unit,
    open: (String) -> Unit,
    /** For the pictures (`-demoPage new.setup`, `new.trust`, `new.starting`): a name typed and Start tapped once the form is filled. */
    picture: String? = null,
) {
    val model = LocalModel.current
    val client = model.client ?: return
    val form = remember(client) { NewSessionForm(client, listed = { model.fleet.sessions }) }
    val focus = LocalFocusManager.current
    val scope = rememberCoroutineScope()
    LaunchedEffect(form) { form.load() }
    val start: () -> Unit = {
        // The keyboard goes, so a failure under the last field shows.
        focus.clearFocus()
        scope.launch {
            val started = form.start() ?: return@launch
            // Opened once the fleet lists it (within a few seconds); a session it doesn't list shows in the list later.
            repeat(40) {
                NewSessionForm.find(model.fleet.sessions, started)?.let { session ->
                    dismiss()
                    open(session.id)
                    return@launch
                }
                delay(250)
            }
            dismiss()
        }
    }
    LaunchedEffect(form.options) {
        if (picture != null && form.options != null && form.name.isEmpty()) {
            form.name = "review"
            // The setup message is the tmux one: the screen names the same session manager.
            if (picture == "new.setup" || picture == "new.trust") form.manager = "tmux"
            if (picture == "new.trust") form.folder = "~/code/clients/northwind-traders/infrastructure/terraform-modules"
            start()
        }
    }
    Sheet(
        "New Session",
        fraction = 0.92f,
        dismiss = dismiss,
        leading = SheetButton("Cancel", go = dismiss),
        // A start that opened at a setup screen is done here: its session is in the list, and Start again would only
        // ask for a name that's taken.
        trailing = if (form.opened != null) {
            SheetButton("Done", prominent = true, go = dismiss)
        } else {
            SheetButton("Start", prominent = true, enabled = form.canStart, busy = "Starting".takeIf { form.starting }, go = start)
        },
    ) {
        val options = form.options
        if (options != null && options.nodes.isNotEmpty()) {
            Form(form)
        } else {
            Box(Modifier.fillMaxSize()) {
                when {
                    options == null && form.loadFailed != null && !form.loading ->
                        Unavailable(form.loadFailed ?: "", Symbols.wifiSlash, action = "Try Again") { scope.launch { form.load() } }
                    options == null -> Spinner(Modifier.align(Alignment.Center))
                    // No machine has an agent: the control plane says what to do (sc-12513); an older one says nothing.
                    options.unavailable.isNotEmpty() ->
                        Unavailable("No agent installed", Symbols.machines, detail = options.unavailable.joinToString("\n\n") { it.reason })
                    else -> Unavailable("No machine you may start on", Symbols.machines)
                }
            }
        }
    }
}

@Composable
private fun Form(form: NewSessionForm) {
    val options = form.options ?: return
    val chosen = form.chosen
    FormScroll {
        FormSection {
            row { FieldRow(it, form.defaultName ?: "Name", form.name, { form.name = it }) }
        }
        FormSection(
            footer = listOfNotNull(
                chosen?.sharedWith?.let { "Shared with $it: they can read and message sessions here." },
                form.warning?.let { "Full: $it" } ?: chosen?.let { roomWords(it) },
            ).joinToString("\n").ifEmpty { null },
            footerColour = if (form.warning != null || chosen?.sharedWith != null) colours.warnInk else null,
        ) {
            row {
                MenuRow(
                    it, "Machine", form.node ?: "Choose one",
                    options.nodes.map { n ->
                        MenuItem(
                            n.node + listOfNotNull(if (n.full != null) "full" else null, n.sharedWith?.let { "shared" })
                                .takeIf { it.isNotEmpty() }?.joinToString(", ", " (", ")").orEmpty(),
                            chosen = n.node == form.node,
                            // A start on a full machine is refused, so it can't be chosen (sc-11260).
                            enabled = n.full == null || n.node == form.node,
                        ) { form.choose(n.node) }
                    },
                )
            }
            if (chosen != null && chosen.presets.isNotEmpty()) {
                row {
                    MenuRow(
                        it, "Preset", form.preset ?: "None",
                        listOf(MenuItem("None", chosen = form.preset == null) { form.choosePreset(null) }) +
                            chosen.presets.map { p -> MenuItem(p.name, chosen = p.name == form.preset) { form.choosePreset(p.name) } },
                    )
                }
            }
            if (form.preset == null) {
                if (chosen != null && chosen.harnesses.isNotEmpty()) {
                    row {
                        MenuRow(it, "Harness", form.harness ?: "", chosen.harnesses.map { h -> MenuItem(h, chosen = h == form.harness) { form.chooseHarness(h) } })
                    }
                }
                val models = form.models
                if (models.isEmpty() || form.typesModel) {
                    row { FieldRow(it, "Model", form.model, { form.model = it }) }
                } else {
                    row {
                        MenuRow(
                            it, "Model", form.model.ifEmpty { "Default" },
                            listOf(MenuItem("Default", chosen = form.model.isEmpty()) { form.model = "" }) +
                                models.map { m -> MenuItem(m, chosen = m == form.model) { form.model = m } } +
                                MenuItem("Other…") { form.model = ""; form.typesModel = true },
                        )
                    }
                }
            }
            if (chosen != null && chosen.managers.size > 1) {
                row {
                    MenuRow(it, "Session manager", form.manager ?: "", chosen.managers.map { m -> MenuItem(m, chosen = m == form.manager) { form.manager = m } })
                }
            }
        }
        val folders = chosen?.folders.orEmpty()
        FormSection(header = "Folder") {
            row { FieldRow(it, form.defaultFolder?.let { "New folder: $it" } ?: "/path/to/project", form.folder, { form.folder = it }, FieldKind.ADDRESS) }
            for (folder in folders.filter { it != form.folder }.take(6)) {
                row {
                    FormRow(it, onClick = { form.folder = folder }) {
                        Symbol(Symbols.folder, colours.secondary, 16.dp)
                        Spacer(Modifier.width(10.dp))
                        Txt(folder, Type.body, colours.secondary, Modifier.weight(1f), maxLines = 1)
                    }
                }
            }
        }
        // What the start said sits under the last section: scrolled into view once it's laid out, wherever the person was,
        // with the form's bottom margin too (the scroll stops at its end), so the last line clears the home indicator.
        val end = remember { BringIntoViewRequester() }
        var endSize by remember { mutableStateOf(IntSize.Zero) }
        val margin = with(LocalDensity.current) { (LocalBottomClearance.current + 24.dp).toPx() }
        LaunchedEffect(form.failed) {
            if (form.failed != null) {
                withFrameNanos {}
                end.bringIntoView(Rect(0f, 0f, endSize.width.toFloat(), endSize.height + margin))
            }
        }
        // A start that opened at a setup screen did start: a warning, not a failure. Its paragraph is in the footer's
        // own ink, marked by an orange symbol, since orange text that long is hard to read (craftsman, 13 Dec).
        // A machine's reasons come without a full stop (they're read inside other sentences too); here one stands alone.
        val said = form.failed?.let { if (it.trimEnd().last() in ".!?") it else it.trimEnd() + "." }
        val warning = said?.takeIf { form.opened != null }
        // When the computer named the screen, the phone says it in its own words, with the command that reaches it
        // (sc-12892); the computer's own text is for agents and the CLI.
        val waits = form.waits.takeIf { warning != null }
        Column(Modifier.bringIntoViewRequester(end).onSizeChanged { endSize = it }) { FormSection(
            footer = said.takeIf { warning == null },
            footerColour = colours.red,
            footerContent = warning?.let { words ->
                {
                    Row {
                        Symbol(Symbols.exclamationTriangle, colours.orange, 13.dp, Modifier.padding(top = 2.dp))
                        Spacer(Modifier.width(6.dp))
                        if (waits == null) Txt(words, Type.footnote, colours.secondary) else WaitsAt(waits)
                    }
                }
            },
        ) {
            row { FieldRow(it, "First message", form.prompt, { form.prompt = it }, FieldKind.MESSAGE) }
            row {
                MenuRow(
                    it, "Usage tier", form.tier?.toString() ?: "None",
                    listOf(MenuItem("None", chosen = form.tier == null) { form.tier = null }) +
                        (1..9).map { t -> MenuItem("$t", chosen = form.tier == t) { form.tier = t } },
                )
            }
        } }
    }
}

/** What a started session waits at, its command in code's face, and a button that copies the command. */
@Composable
private fun WaitsAt(waits: Waits) {
    val clipboard = LocalClipboardManager.current
    var copied by remember(waits) { mutableStateOf(false) }
    val at = waits.words.indexOf(waits.command)
    val text = buildAnnotatedString {
        if (at < 0) {
            append(waits.words)
        } else {
            append(waits.words, 0, at)
            withStyle(SpanStyle(fontFamily = monospaced, color = colours.label)) { append(waits.command) }
            append(waits.words, at + waits.command.length, waits.words.length)
        }
    }
    val copy = {
        clipboard.setText(AnnotatedString(waits.command))
        copied = true
    }
    Column {
        BasicText(text, style = Type.footnote.copy(color = colours.secondary))
        // The pill is small; the space a finger can hit around it is 48 by 48 (craftsman, 14 Dec).
        Box(
            Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp)
                .clickable(remember { MutableInteractionSource() }, indication = null, onClick = copy),
            contentAlignment = Alignment.CenterStart,
        ) { MiniButton(if (copied) Copy.Common.copied else Copy.Common.copy, action = copy) }
    }
}

/** A machine's room: its sessions and free memory. */
private fun roomWords(n: ai.fleetlayer.mobile.core.StartNode): String {
    val sessions = n.maxSessions?.let { "${n.sessions} of $it sessions" } ?: "${n.sessions} sessions"
    val free = n.memAvailable?.let { a -> n.memTotal?.let { t -> "${gb(a)} of ${gb(t)} free" } ?: "${gb(a)} free" }
    return listOfNotNull(sessions, free).joinToString(" · ") + if (n.ask) " · asks your approval" else ""
}

private fun gb(bytes: Long): String {
    val g = bytes / 1_073_741_824.0
    return if (g >= 10) "${g.toInt()} GB" else "${(g * 10).toInt() / 10.0} GB"
}
