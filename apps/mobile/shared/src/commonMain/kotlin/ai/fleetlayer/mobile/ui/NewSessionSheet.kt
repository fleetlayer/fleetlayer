package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.NewSessionForm
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
fun NewSessionSheet(dismiss: () -> Unit, open: (String) -> Unit) {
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
    Sheet(
        "New Session",
        fraction = 0.92f,
        dismiss = dismiss,
        leading = SheetButton("Cancel", go = dismiss),
        trailing = SheetButton("Start", prominent = true, enabled = form.canStart, busy = form.starting, go = start),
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
            row { FieldRow(it, "Name", form.name, { form.name = it }) }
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
            row { FieldRow(it, "/path/to/project", form.folder, { form.folder = it }, FieldKind.ADDRESS) }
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
        // A start that opened at a setup screen did start: a warning, not a failure.
        FormSection(footer = form.failed, footerColour = if (form.opened != null) colours.orange else colours.red) {
            row { FieldRow(it, "First message", form.prompt, { form.prompt = it }, FieldKind.MESSAGE) }
            row {
                MenuRow(
                    it, "Usage tier", form.tier?.toString() ?: "None",
                    listOf(MenuItem("None", chosen = form.tier == null) { form.tier = null }) +
                        (1..9).map { t -> MenuItem("$t", chosen = form.tier == t) { form.tier = t } },
                )
            }
        }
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
