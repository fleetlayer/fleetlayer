package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.JoinForm
import ai.fleetlayer.mobile.app.JoinStage
import ai.fleetlayer.mobile.core.JoinStep
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch

/**
 * Joining the person's chain at a fleet with the code a device that's already theirs shows (sc-10755), step by step:
 * the address and the code, whose chain it is, the three numbers to type there and the confirmation it shows, then the
 * steps of the run. Used inside a form's scroll (the first screen, and Settings' sheet).
 */
@Composable
fun JoinSteps(form: JoinForm) {
    val scope = rememberCoroutineScope()
    when (val stage = form.stage) {
        JoinStage.Code -> {
            FormSection(header = "Fleet", gap = 13.dp) {
                row { FieldRow(it, "fleet.example.com", form.address, { text -> form.address = text }, FieldKind.ADDRESS) }
            }
            FormSection(header = "Code", footerContent = { CodeFooter() }) {
                row { FieldRow(it, "From your other device", form.code, { text -> form.code = text.uppercase() }, FieldKind.TEXT) }
            }
            Spacer(Modifier.height(SECTION_GAP + 1.dp))
            BigButton(
                enabled = form.canJoin,
                prominent = true,
                modifier = Modifier.padding(horizontal = Measure.cardSide).fillMaxWidth(),
                go = { scope.launch { form.start() } },
            ) { ink ->
                if (form.working) Spinner(colour = ink) else Txt("Join", Type.headline, ink, maxLines = 1)
            }
            form.problem?.let { problem -> SectionFooter { Txt(problem, Type.footnote, colours.red, Modifier.padding(top = 6.dp)) } }
        }
        is JoinStage.Asked -> {
            // The fleet names the person; nothing has confirmed it yet, so it reads as the fleet's word. A person with no
            // name shows by their ID, on a row of its own.
            val named = stage.handle
            Column(
                Modifier.fillMaxWidth().padding(horizontal = Measure.cardSide, vertical = 16.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Txt(
                    if (named != null) "Add this phone to $named's devices?" else "Add this phone to this person's devices?",
                    Type.headline,
                    align = TextAlign.Center,
                )
                Txt(
                    if (named != null) "$named is the name the fleet gives. Your other device confirms it next." else "Your other device confirms it next.",
                    Type.footnote,
                    colours.secondary,
                    align = TextAlign.Center,
                )
            }
            if (named == null) FormSection(gap = 0.dp) { row { ValueRow(it, "Person", stage.person, mono = true) } }
            Spacer(Modifier.height(SECTION_GAP + 1.dp))
            BigButton(
                enabled = true,
                prominent = true,
                modifier = Modifier.padding(horizontal = Measure.cardSide).fillMaxWidth(),
                go = { form.answer(true) },
            ) { ink -> Txt("Join", Type.headline, ink, maxLines = 1) }
            CancelLink { form.answer(false) }
        }
        is JoinStage.Numbers -> {
            Column(
                Modifier.fillMaxWidth().padding(horizontal = Measure.cardSide, vertical = 16.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Txt("Type these on your other device", Type.subheadline, colours.secondary, align = TextAlign.Center)
                Txt(stage.shown, Type.largeTitle.mono(), align = TextAlign.Center, maxLines = 1)
            }
            FieldSection("Confirmation", "6 digits", form.typed, { text -> form.typed = groupedConfirmation(text) }, FieldKind.TEXT, "Your other device shows it once the numbers match.")
            Spacer(Modifier.height(SECTION_GAP + 1.dp))
            BigButton(
                enabled = form.canConfirm,
                prominent = true,
                modifier = Modifier.padding(horizontal = Measure.cardSide).fillMaxWidth(),
                go = { form.confirm() },
            ) { ink -> Txt("Confirm", Type.headline, ink, maxLines = 1) }
            CancelLink { form.stop() }
        }
        is JoinStage.Working -> {
            Box(Modifier.fillMaxWidth().padding(vertical = 40.dp), contentAlignment = Alignment.Center) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Spinner()
                    Spacer(Modifier.width(10.dp))
                    Txt(stepWords(stage.step), Type.body, colours.secondary, maxLines = 1)
                }
            }
        }
    }
}

private fun stepWords(step: JoinStep): String = when (step) {
    JoinStep.JOINING -> "Joining…"
    JoinStep.WAITING -> "Waiting for your other device…"
    JoinStep.PROVING -> "Adding this phone…"
    JoinStep.CHECKING -> "Checking your chain…"
}

/** Where the code comes from: the command, in mono, with a button that copies it. */
@Composable
private fun CodeFooter() {
    val clipboard = LocalClipboardManager.current
    var copied by remember { mutableStateOf(false) }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Txt("On a device that's already yours:", Type.footnote, colours.secondary)
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Txt(ADD_DEVICE, Type.footnote.mono(), colours.label, Modifier.weight(1f, fill = false))
            MiniButton(if (copied) "Copied" else "Copy") {
                clipboard.setText(AnnotatedString(ADD_DEVICE))
                copied = true
            }
        }
    }
}

/** The confirmation as typed, digits only, grouped three and three ("123 456"). */
internal fun groupedConfirmation(typed: String): String {
    val d = typed.filter { it in '0'..'9' }.take(6)
    return if (d.length > 3) d.take(3) + " " + d.drop(3) else d
}

private const val ADD_DEVICE = "fleetlayer plane chain add-device"

/** Cancel under a join's buttons: a centred row on the iPhone, Material's text button on Android. */
@Composable
private fun CancelLink(go: () -> Unit) {
    if (material) {
        MaterialTextLink("Cancel", top = 8.dp, bottom = 0.dp, go = go)
    } else {
        FormSection(gap = 16.dp) { row { ButtonRow(it, "Cancel", centred = true, go = go) } }
    }
}
