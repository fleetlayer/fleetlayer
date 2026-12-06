package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.SecretSender
import ai.fleetlayer.mobile.app.SignerProblem
import ai.fleetlayer.mobile.core.SecretPutProblem
import ai.fleetlayer.mobile.core.SecretPuts
import ai.fleetlayer.mobile.core.Session
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.dp
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch

/**
 * Sends a secret to the session's machine (sc-10401): a name, the secret, and the variable its sessions' `fleetlayer
 * secrets run` sets, signed with Face ID or a fingerprint and sealed to the machine's keys. The session is told it's
 * there, never what it is. What's typed lives only in this sheet: closing it forgets it.
 */
@Composable
fun SecretSheet(session: Session, sender: SecretSender, dismiss: () -> Unit) {
    HideFromScreenshots()
    val scope = rememberCoroutineScope()
    var name by remember { mutableStateOf("") }
    var value by remember { mutableStateOf("") }
    var env by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    var sent by remember { mutableStateOf<String?>(null) }
    val nameOk = SecretPuts.nameOk(name)
    val envOk = env.isEmpty() || SecretPuts.envOk(env)
    val tab = session.tab ?: session.title ?: "The session"
    Sheet(
        "Send a secret",
        fraction = 0.92f,
        dismiss = dismiss,
        leading = if (sent == null) SheetButton("Cancel", go = dismiss) else null,
        trailing = if (sent != null) {
            SheetButton("Done", prominent = true, go = dismiss)
        } else {
            SheetButton(if (busy) "Sending…" else "Send", prominent = true, enabled = !busy && nameOk && envOk && value.isNotEmpty()) {
                busy = true
                problem = null
                scope.launch {
                    try {
                        val answer = sender.put(session.node, name, value, env.ifEmpty { null }, session.sessionId)
                        value = ""
                        sent = if (answer.told) "Sent to ${session.node}. $tab was told." else "Sent to ${session.node}."
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: SignerProblem.Cancelled) {
                        // The person closed the prompt: nothing to say.
                    } catch (_: SignerProblem.Missing) {
                        problem = "This phone's approver key is gone. Set approvals up again in Settings."
                    } catch (e: SignerProblem.Refused) {
                        problem = e.why
                    } catch (e: SecretPutProblem) {
                        problem = e.message
                    } finally {
                        busy = false
                    }
                }
            }
        },
    ) {
        FormScroll(Modifier.graphicsLayer { alpha = if (busy) 0.6f else 1f }) {
            (sent ?: problem)?.let { said ->
                Txt(
                    said,
                    Type.footnote,
                    if (problem != null) colours.red else colours.secondary,
                    Modifier.padding(start = Measure.cardSide + Measure.rowSide, end = Measure.cardSide + Measure.rowSide, top = 4.dp),
                )
            }
            if (sent == null) {
                FormSection(
                    header = "To ${session.node}",
                    footer = if (name.isNotEmpty() && !nameOk) "Letters, digits, -, _ and ., up to 64." else null,
                    gap = 8.dp,
                ) {
                    row { FieldRow(it, "Name", name, { typed -> name = typed.trim() }) }
                    row { FieldRow(it, "Secret", value, { typed -> value = typed }, kind = FieldKind.SECRET) }
                }
                FormSection(
                    header = "Variable",
                    footer = if (!envOk) "Capitals, ending in ${SecretPuts.ENV_ENDINGS.joinToString(", ")}." else null,
                ) {
                    row { FieldRow(it, "GITHUB_TOKEN", env, { typed -> env = typed.trim().uppercase() }) }
                }
            }
        }
    }
}
