package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.Copy
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.TodoItem
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlin.math.roundToLong
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.launch

/** More than this many sessions are listed a machine to a row, with Show all for the rest. */
private const val ROWS = 5

/**
 * Needs you's `limits` item (sc-13059): sessions stopped at their usage limit that the overflow account's extra usage
 * could pay for. It says when usage is back, whose extra usage pays and what's left of its monthly limit, and each
 * session's switch chooses it for that account at once. Past five sessions, a machine's switch sets every session on
 * it; Show all lists them.
 */
@Composable
internal fun LimitsItemScreen(item: TodoItem, limits: TodoItem.Limits, back: () -> Unit) {
    val model = LocalModel.current
    val todos = model.todos ?: return
    val scope = rememberCoroutineScope()
    var problem by remember(item.id) { mutableStateOf<String?>(null) }
    var all by remember(item.id) { mutableStateOf(false) }
    val now = DisplayClock.now
    val name = limits.harness.replaceFirstChar { it.uppercase() }
    val roomAt = limits.roomAt?.let { Instant.fromEpochMilliseconds(it) }?.takeIf { it > now + 60.seconds }
    fun tick(waiting: List<TodoItem.Limits.Waiting>, on: Boolean) {
        problem = null
        scope.launch {
            for (w in waiting.filter { todos.ticked(it) != on }) {
                todos.tick(item.id, w, on)?.let {
                    problem = it
                    return@launch
                }
            }
        }
    }
    Pushed("", back, background = colours.screen) {
        val scroll = rememberScrollState()
        ScrollsToTop(scroll)
        Column(
            Modifier
                .fillMaxSize()
                .verticalScroll(scroll)
                .padding(top = 8.dp, bottom = 40.dp + LocalBottomClearance.current),
        ) {
            Column(Modifier.padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                Txt(limitsTitle(limits, now), Type.headline.copy(fontFamily = Faces.display))
                val account = limits.account
                Txt(
                    if (roomAt != null) {
                        Copy.Usage.Choose.switchSpentUntil(name, clockTime(roomAt, weekday = !sameDay(roomAt, now)), account)
                    } else {
                        Copy.Usage.Choose.switchSpent(name, account)
                    },
                    Type.body,
                )
                spendLine(limits)?.let { Txt(it, Type.subheadline, colours.secondary) }
                problem?.let { Notice(NoticeKind.ERROR, it) }
            }
            val sessions = limits.sessions
            if (sessions.size <= ROWS || all) {
                FormSection(gap = 20.dp) {
                    for (w in sessions) {
                        row { place -> WaitingRow(place, w.tab, if (sessions.size <= ROWS) w.node else null, todos.ticked(w), busy = w.key in todos.ticking) { tick(listOf(w), it) } }
                    }
                }
            } else {
                FormSection(gap = 20.dp) {
                    for ((node, here) in sessions.groupBy { it.node }.entries.sortedBy { it.key }) {
                        val on = here.all { todos.ticked(it) }
                        val sub = if (here.size == 1) "1 session" else "${here.size} sessions"
                        row { place -> WaitingRow(place, node, sub, on, busy = here.any { it.key in todos.ticking }) { tick(here, it) } }
                    }
                    row { place -> PushRow(place, Copy.Usage.Choose.showAll(sessions.size.toString())) { all = true } }
                }
            }
        }
    }
}

/** The status line's words: when usage is back, in the phone's clock, and how many wait for it. */
internal fun limitsTitle(limits: TodoItem.Limits, now: Instant = DisplayClock.now): String {
    val roomAt = limits.roomAt?.let { Instant.fromEpochMilliseconds(it) }?.takeIf { it > now + 60.seconds }
    return usageWait(limits.sessions.size, roomAt, now, limits.harness.replaceFirstChar { it.uppercase() })
}

/** A session (or a machine's sessions) and its switch; `sub` under it in grey. */
@Composable
private fun WaitingRow(place: Place, title: String, sub: String?, on: Boolean, busy: Boolean, change: (Boolean) -> Unit) {
    FormRow(place, onClick = { if (!busy) change(!on) }) {
        Column(Modifier.weight(1f)) {
            Txt(title, Type.body, maxLines = 1)
            sub?.let { Txt(it, Type.footnote, colours.secondary, maxLines = 1) }
        }
        Spacer(Modifier.width(12.dp))
        Toggle(on, change, enabled = !busy)
    }
}

/** "Spending about $4.20 an hour now. $423.60 is left of the $1,000 monthly limit.", or only the second sentence. */
internal fun spendLine(limits: TodoItem.Limits): String? {
    val left = limits.left ?: return null
    val limit = limits.limit ?: return null
    val rate = limits.perHour?.takeIf { it > 0.0 }?.let { Copy.Usage.Choose.rate(money(it, limits.currency)) + " " }.orEmpty()
    return rate + Copy.Usage.Choose.left(money(left, limits.currency), money(limit, limits.currency))
}

/** "$1,000", "$423.60" or "96.20 EUR", as the dashboard writes them. */
internal fun money(v: Double, currency: String): String {
    val cents = (v * 100).roundToLong()
    val whole = (cents / 100).toString().reversed().chunked(3).joinToString(",").reversed()
    val n = if (cents % 100 == 0L) whole else "$whole.${(cents % 100).toString().padStart(2, '0')}"
    return if (currency.isEmpty() || currency == "USD") "$$n" else "$n $currency"
}
