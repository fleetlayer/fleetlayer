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
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
            FormSection(header = "Code", footer = CODE_FOOTER) {
                row { FieldRow(it, "ABCDE-FGHIJ", form.code, { text -> form.code = text.uppercase() }, FieldKind.TEXT) }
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
            // The fleet names the person; nothing has confirmed it yet, so it reads as the fleet's word.
            FormSection(header = "Join this chain?", footer = "As the fleet names it. Your other device confirms it next.", gap = 13.dp) {
                row { ValueRow(it, "Person", stage.handle ?: stage.person, mono = stage.handle == null) }
            }
            Spacer(Modifier.height(SECTION_GAP + 1.dp))
            BigButton(
                enabled = true,
                prominent = true,
                modifier = Modifier.padding(horizontal = Measure.cardSide).fillMaxWidth(),
                go = { form.answer(true) },
            ) { ink -> Txt("Join", Type.headline, ink, maxLines = 1) }
            FormSection(gap = 16.dp) {
                row { ButtonRow(it, "Cancel", centred = true) { form.answer(false) } }
            }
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
            FormSection(header = "Confirmation", footer = "Your other device shows it once the numbers match.") {
                row { FieldRow(it, "123 456", form.typed, { text -> form.typed = text }, FieldKind.TEXT) }
            }
            Spacer(Modifier.height(SECTION_GAP + 1.dp))
            BigButton(
                enabled = form.canConfirm,
                prominent = true,
                modifier = Modifier.padding(horizontal = Measure.cardSide).fillMaxWidth(),
                go = { form.confirm() },
            ) { ink -> Txt("Confirm", Type.headline, ink, maxLines = 1) }
            FormSection(gap = 16.dp) {
                row { ButtonRow(it, "Stop", colours.red, centred = true) { form.stop() } }
            }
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

private const val CODE_FOOTER = "On a device that's already yours: fleetlayer plane chain add-device."
