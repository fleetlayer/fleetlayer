package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.BrowserPairing
import ai.fleetlayer.mobile.core.BrowserCode
import ai.fleetlayer.mobile.core.BrowserKey
import ai.fleetlayer.mobile.core.BrowserKeys
import ai.fleetlayer.mobile.core.BrowserPerson
import ai.fleetlayer.mobile.core.PlaneRootProblem
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import kotlin.coroutines.cancellation.CancellationException
import kotlin.time.Instant

/**
 * The browsers paired with the plane (sc-9994, docs/browser-keys.md): each one signs in to the plane's view-only
 * dashboard as a person. Listing, pairing and unpairing are each signed by this phone's admin key, so each asks for the
 * person's face or fingerprint.
 */
@Composable
fun BrowsersPage(back: () -> Unit) {
    val model = LocalModel.current
    val pairing = remember(model.client) { model.planeRoots()?.browsers() }
    var keys by remember { mutableStateOf<List<BrowserKey>?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val startPage = LocalStartPage.current
    var pairingOpen by remember { mutableStateOf(startPage == "pair") }
    var unpairing by remember { mutableStateOf<BrowserKey?>(null) }

    fun run(work: suspend () -> Unit) {
        busy = true
        problem = null
        model.rootWork {
            try {
                work()
            } catch (e: CancellationException) {
                throw e
            } catch (e: PlaneRootProblem) {
                problem = e.message
            } catch (e: Exception) {
                problem = "Couldn't reach the control plane."
            } finally {
                busy = false
            }
        }
    }
    fun load() = run { keys = pairing?.list() }
    LaunchedEffect(pairing) { if (pairing != null) load() }

    Pushed("Browsers", back) {
        FormScroll {
            FormSection(footer = "Scan the code on your fleet's dashboard.") {
                row { ButtonRow(it, "Pair a browser", enabled = pairing != null && !busy) { pairingOpen = true } }
            }
            val shown = keys
            when {
                shown == null && problem == null -> Box(Modifier.fillMaxWidth().padding(top = 40.dp)) { Spinner(Modifier.align(Alignment.Center)) }
                !shown.isNullOrEmpty() -> FormSection {
                    for (key in shown) row { KeyRow(it, key) { unpairing = key } }
                }
            }
            problem?.let { p ->
                FormSection { row { FormRow(it) { Txt(p, Type.body, colours.red) } } }
                FormSection { row { ButtonRow(it, "Try again", enabled = !busy) { load() } } }
            }
        }
    }
    unpairing?.let { key ->
        Confirm(
            "Unpair ${key.label}?",
            "It can't open the dashboard any more.",
            "Unpair",
            act = { run { pairing?.unpair(key.kid); keys = pairing?.list() } },
            dismiss = { unpairing = null },
        )
    }
    if (pairingOpen && pairing != null) {
        PairSheet(pairing, known = keys.orEmpty().filter { !it.revoked }.map { it.handle }.distinct(), dismiss = { pairingOpen = false }) {
            pairingOpen = false
            load()
        }
    }
}

/** A paired browser: its name, whose it is and when it was last used; one that's unpaired is greyed out. */
@Composable
private fun KeyRow(place: Place, key: BrowserKey, unpair: () -> Unit) {
    FormRow(place, onClick = if (key.revoked) null else unpair, minHeight = 60.dp) {
        Column(Modifier.weight(1f).padding(vertical = 4.dp)) {
            Txt(key.label, Type.body, if (key.revoked) colours.tertiary else colours.label, maxLines = 1)
            val used = key.lastUsedAt?.let { "used ${shortly(Instant.fromEpochMilliseconds(it))}" } ?: "not used yet"
            Txt(if (key.revoked) "${key.handle} · unpaired" else "${key.handle} · $used", Type.footnote, colours.secondary, maxLines = 1)
        }
    }
}

/**
 * Pairs a browser: the code from its pairing page, scanned or pasted, checked against the plane's ID and its own
 * dashboard's address; then what the page shows (its name, address and key fingerprint) for the person to compare, who
 * it's for, and the signature.
 */
@Composable
private fun PairSheet(pairing: BrowserPairing, known: List<String>, dismiss: () -> Unit, paired: () -> Unit) {
    val model = LocalModel.current
    var text by remember { mutableStateOf("") }
    var code by remember { mutableStateOf<BrowserCode?>(null) }
    var existing by remember { mutableStateOf(false) }
    var handle by remember { mutableStateOf("") }
    var name by remember { mutableStateOf("") }
    var problem by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var cameraRefused by remember { mutableStateOf(false) }

    fun run(work: suspend () -> Unit) {
        busy = true
        problem = null
        model.rootWork {
            try {
                work()
            } catch (e: CancellationException) {
                throw e
            } catch (e: PlaneRootProblem) {
                problem = e.message
            } catch (e: Exception) {
                problem = "Couldn't reach the control plane."
            } finally {
                busy = false
            }
        }
    }
    fun check(raw: String) {
        if (busy) return
        run { code = pairing.check(raw) }
    }

    val checked = code
    val handleProblem = handle.takeIf { it.isNotEmpty() }?.let(BrowserKeys::handleProblem)
    val ready = checked != null && !busy && handle.isNotEmpty() && handleProblem == null && (existing || BrowserKeys.nameProblem(name) == null)
    Sheet(
        "Pair a browser",
        fraction = 0.92f,
        dismiss = dismiss,
        leading = SheetButton("Cancel", go = dismiss),
        trailing = if (checked == null) {
            SheetButton("Next", prominent = true, enabled = !busy && text.isNotBlank()) { check(text) }
        } else {
            SheetButton("Pair", prominent = true, enabled = ready) {
                run {
                    pairing.pair(checked, if (existing) BrowserPerson.Existing(handle) else BrowserPerson.New(handle, name.trim()))
                    paired()
                }
            }
        },
    ) {
        FormScroll {
            if (checked == null) {
                val scanning = canScanCodes() && !cameraRefused
                if (scanning) {
                    Spacer(Modifier.padding(top = 12.dp))
                    Box(
                        Modifier
                            .padding(horizontal = Measure.rowSide)
                            .fillMaxWidth()
                            .aspectRatio(1f)
                            .clip(RoundedCornerShape(26.dp))
                            .background(colours.card),
                    ) {
                        CodeScanner(found = { if (it.startsWith(BrowserKeys.CODE_PREFIX)) check(it) }, refused = { cameraRefused = true }, modifier = Modifier.fillMaxSize())
                        if (busy) Spinner(Modifier.align(Alignment.Center))
                    }
                }
                val footer = when {
                    cameraRefused -> "Fleetlayer can't use the camera: allow it in Settings, or paste the code."
                    scanning -> "Or paste it from Copy code."
                    else -> "Paste it from Copy code on the dashboard."
                }
                FormSection(footer = footer) {
                    row { FieldRow(it, BrowserKeys.CODE_PREFIX + "…", text, { text = it }, lines = 4) }
                }
            } else {
                FormSection(footer = "The dashboard shows the same.") {
                    row { ValueRow(it, "Browser", checked.label) }
                    row { ValueRow(it, "Address", checked.origin.removePrefix("https://")) }
                    row {
                        FormRow(it) {
                            Column(Modifier.weight(1f).padding(vertical = 4.dp)) {
                                Txt("Key", Type.body)
                                Txt(checked.fingerprint, Type.body.mono(), colours.secondary)
                            }
                        }
                    }
                }
                FormSection(header = "Signs in as", footer = handleProblem) {
                    row {
                        MenuRow(
                            it, "Person", if (existing) "Existing" else "New",
                            listOf(MenuItem("New") { existing = false }, MenuItem("Existing") { existing = true }),
                        )
                    }
                    row { FieldRow(it, "Handle", handle, { handle = it.lowercase().trim() }) }
                    if (!existing) row { FieldRow(it, "Name", name, { name = it }) }
                }
                if (existing && known.isNotEmpty()) {
                    FormSection(header = "Has a browser already") {
                        for (h in known) row { ButtonRow(it, h, colour = if (h == handle) colours.accent else colours.label) { handle = h } }
                    }
                }
            }
            problem?.let { p -> FormSection { row { FormRow(it) { Txt(p, Type.body, colours.red) } } } }
            Spacer(Modifier.width(1.dp).padding(bottom = 24.dp))
        }
    }
}

/** Whether this phone has a camera to read codes with (none in the simulator). */
@Composable
internal expect fun canScanCodes(): Boolean

/**
 * The camera, reading QR codes: `found` gets each code's text as it's seen (the same code again and again while it's in
 * view). `refused`: the person hasn't let the app use the camera. Asks for the camera the first time.
 */
@Composable
internal expect fun CodeScanner(found: (String) -> Unit, refused: () -> Unit, modifier: Modifier)
