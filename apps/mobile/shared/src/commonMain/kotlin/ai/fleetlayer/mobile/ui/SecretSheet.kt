package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.SecretSender
import ai.fleetlayer.mobile.app.SignerProblem
import ai.fleetlayer.mobile.core.SecretPutProblem
import ai.fleetlayer.mobile.core.SecretPuts
import ai.fleetlayer.mobile.core.Session
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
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
    val tab = session.tab ?: session.title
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
                        sent = sentWords(session.node, tab, answer.told)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: SignerProblem.Cancelled) {
                        // The person closed the prompt: nothing to say.
                    } catch (_: SignerProblem.Missing) {
                        problem = notSent("this phone's approver key is gone. Set approvals up again in Settings.")
                    } catch (e: SignerProblem.Refused) {
                        problem = notSent(e.why)
                    } catch (e: SecretPutProblem) {
                        problem = notSent(e.message)
                    } finally {
                        busy = false
                    }
                }
            }
        },
    ) {
        // The form stays in view while it's sent, in full colour (sc-10610: no blank or dimmed frame), and gives way
        // to the outcome once the machine has it.
        Crossfade(sent, animationSpec = tween(220)) { done ->
            if (done != null) {
                FormScroll { Outcome(NoticeKind.SUCCESS, done) }
                return@Crossfade
            }
            FormScroll {
                val notice = when {
                    busy -> NoticeKind.INFO to "Sending to ${session.node}…"
                    problem != null -> NoticeKind.ERROR to problem!!
                    else -> null
                }
                notice?.let { (kind, words) ->
                    Notice(kind, words, Modifier.padding(horizontal = Measure.cardSide).padding(top = 4.dp, bottom = 8.dp), busy = busy)
                }
                FormSection(
                    header = "To ${session.node}",
                    footer = if (name.isNotEmpty() && !nameOk) "Letters, digits, -, _ and ., up to 64." else null,
                    gap = 8.dp,
                ) {
                    row { FieldRow(it, "Name", name, { typed -> if (!busy) name = typed.trim() }) }
                    row { FieldRow(it, "Secret", value, { typed -> if (!busy) value = typed }, kind = FieldKind.SECRET) }
                }
                FormSection(
                    header = "Variable",
                    footer = if (!envOk) "Capitals, ending in ${SecretPuts.ENV_ENDINGS.joinToString(", ")}." else null,
                ) {
                    row { FieldRow(it, "GITHUB_TOKEN", env, { typed -> if (!busy) env = typed.trim().uppercase() }) }
                }
            }
        }
    }
}

/** What the sheet says once the machine has it: where it went, and the session told. */
internal fun sentWords(node: String, tab: String?, told: Boolean): String = when {
    told && tab != null -> "Sent to $node, and $tab was told."
    told -> "Sent to $node, and the session was told."
    else -> "Sent to $node."
}

/** A refusal as the sheet says it: that it wasn't sent, then the check that failed and what to do. */
internal fun notSent(why: String?): String {
    val reason = why?.trim()?.trimEnd('.')?.takeIf { it.isNotEmpty() } ?: return "Not sent. Try again."
    // "The sign-in service…" reads on as "the sign-in service…"; a name ("Face ID", a machine's) stays as it is.
    val first = reason.substringBefore(' ')
    val lower = first.length > 1 && first[0].isUpperCase() && first.drop(1).all { !it.isUpperCase() } && first !in KEEP_CASE
    return "Not sent: ${if (lower) reason.replaceFirstChar { it.lowercaseChar() } else reason}."
}

private val KEEP_CASE = setOf("Face", "Touch", "Fleetlayer")

