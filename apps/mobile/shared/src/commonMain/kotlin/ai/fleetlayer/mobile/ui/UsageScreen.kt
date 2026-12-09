package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.AccountUsage
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.UsageTrend
import ai.fleetlayer.mobile.core.UsageWindow
import ai.fleetlayer.mobile.core.dollars
import ai.fleetlayer.mobile.core.hoursInWords
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.unit.Dp
import kotlin.time.Instant
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import kotlin.math.abs
import kotlin.math.roundToLong
import kotlinx.coroutines.async
import kotlinx.coroutines.launch

/**
 * How much Claude is left: one big number (the share left this week), a meter, and one line if it runs out before the
 * week does; then each account as a card, with a thin meter for each limit that turns amber close to its end.
 */
@Composable
fun UsageScreen() {
    val model = LocalModel.current
    var accounts by remember { mutableStateOf<List<AccountUsage>?>(null) }
    var failed by remember { mutableStateOf(false) }
    var trend by remember { mutableStateOf<UsageTrend?>(null) }
    val scope = rememberCoroutineScope()
    suspend fun load() {
        failed = false
        val forecast = scope.async { model.usageTrend() }
        val fresh = model.usage()
        if (fresh != null) accounts = fresh else if (accounts == null) failed = true
        // Kept when a read fails; a fleet from before forecasts shows the allowances alone.
        forecast.await()?.let { trend = it }
    }
    LaunchedEffect(model.current?.id) { load() }
    Column(Modifier.fillMaxSize().background(colours.background).statusBarsPadding()) {
        TopTitle("Usage")
        FormScroll {
            trend?.let { t ->
                val pools = t.pools.filter { it.pool.percentLeft != null }
                for (one in pools) Pool(if (pools.size > 1) one.name.replaceFirstChar { it.uppercase() } else null, one.pool)
            }
            Spacer(Modifier.height(8.dp))
            val list = accounts
            when {
                list != null -> {
                    if (list.isEmpty()) FormSection(gap = 4.dp) { row { FormRow(it) { Txt("No usage reported yet", Type.body, colours.secondary) } } }
                    Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
                        for (account in list) AccountCard(account, trend)
                    }
                }
                failed -> FormSection(gap = 4.dp) {
                    row { ButtonRow(it, "Couldn't reach the fleet. Try again.") { scope.launch { load() } } }
                }
                else -> Box(Modifier.fillMaxWidth().padding(top = 20.dp), contentAlignment = Alignment.Center) { Spinner() }
            }
        }
    }
}

/**
 * All of one harness's accounts together, on the page rather than a card: the share left in the big number, a meter,
 * when it runs out if that's before the week ends, and how fast it's going in one quiet line.
 */
@Composable
private fun Pool(name: String?, pool: UsageTrend.Pool) {
    val left = pool.percentLeft ?: return
    Column(Modifier.fillMaxWidth().padding(horizontal = Measure.cardSide + 4.dp).padding(top = 6.dp, bottom = 10.dp)) {
        if (name != null) Txt(name, Type.group, colours.secondary, maxLines = 1)
        Row {
            Txt("${left.roundToLong()}%", Type.bigNumber.copy(fontFeatureSettings = "tnum"), modifier = Modifier.alignBy(FirstBaseline), maxLines = 1)
            // Half the big number's em, so the words sit apart from it as a word space at its size would.
            Spacer(Modifier.width(12.dp))
            Txt("left this week", Type.title.copy(fontWeight = FontWeight.Medium), colours.secondary, Modifier.alignBy(FirstBaseline), maxLines = 1)
        }
        Spacer(Modifier.height(12.dp))
        Meter(left, colours.accentFill, 8.dp)
        pool.outlook?.let { outlook ->
            val soon = (outlook.dry - DisplayClock.now).inWholeSeconds < 6 * 3600
            Spacer(Modifier.height(14.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(10.dp).background(if (soon) colours.red else colours.orange, RoundedCornerShape(3.dp)))
                Spacer(Modifier.width(9.dp))
                Txt(runsOut(outlook), Type.callout.weight(FontWeight.Medium), if (soon) colours.red else colours.warnInk)
            }
        }
        val pace = listOfNotNull(
            pool.ratePerHour?.let { "${oneDecimal(it)}% an hour now" },
            pool.avgPerHour?.let { "${oneDecimal(it)}% over the last day" },
            (pool.costPerHour ?: pool.avgCostPerHour)?.takeIf { it > 0 }?.let { "${dollars(it)} an hour on the API" },
        )
        if (pace.isNotEmpty()) {
            Spacer(Modifier.height(8.dp))
            // Balanced, so a wrapped line never leaves a word or two alone.
            Txt(pace.joinToString(" · "), Type.footnote.copy(lineBreak = LineBreak.Heading), colours.secondary)
        }
    }
}

/** "Runs out Wed 5:41 AM, 3 days early", and "at the last day's pace" when that's the pace that says so. */
private fun runsOut(outlook: UsageTrend.Outlook): String = buildString {
    append("Runs out ${clockTime(outlook.dry, weekday = true)}")
    outlook.gapHours?.takeIf { it > 0 }?.let { append(", ${hoursInWords(it)} early") }
    if (outlook.atAverage) append(" at the last day's pace")
}

/** A number with one decimal place, halves away from zero ("3.1"). */
internal fun oneDecimal(x: Double): String {
    val tenths = (abs(x) * 10).let { if (it - it.toLong() >= 0.5) it.toLong() + 1 else it.toLong() }
    return (if (x < 0 && tenths > 0) "-" else "") + "${tenths / 10}.${tenths % 10}"
}

/** One account's card: its address, then a row for each of its limits. */
@Composable
private fun AccountCard(account: AccountUsage, trend: UsageTrend?) {
    val now = DisplayClock.now
    val limits = buildList {
        account.fiveHour?.let { add(Triple("5 hours", it, trend?.window(account.id, "5h")?.runsOut)) }
        account.sevenDay?.let { add(Triple("7 days", it, trend?.window(account.id, "7d")?.runsOut)) }
        for (m in account.models) add(Triple(m.name, m.window, trend?.window(account.id, m.name)?.runsOut))
    }
    CardRow(Place(first = true, last = true), padding = PaddingValues(horizontal = 18.dp, vertical = 16.dp)) {
        Column(Modifier.weight(1f)) {
            Txt(account.email ?: account.number?.let { "Account $it" } ?: "Account", Type.headline, maxLines = 1)
            limits.forEachIndexed { i, (name, window, runsOut) ->
                if (i > 0) Box(Modifier.padding(top = 14.dp).fillMaxWidth().height(1.dp).background(colours.separator))
                Limit(name, window, runsOut, now)
            }
            // Only when it's old enough to matter: a hub that's asleep stops reporting.
            if ((now - account.at).inWholeSeconds > 3600) {
                Txt("Read ${inWords(account.at, now)}", Type.footnote, colours.secondary, Modifier.padding(top = 12.dp))
            }
        }
    }
}

/** One limit: its name, when it starts again (or runs out first), how much is used, and a thin meter. */
@Composable
private fun Limit(name: String, window: UsageWindow, runsOut: Instant?, now: Instant) {
    val percent = window.percent
    val out = runsOut != null && runsOut > now
    // Amber close to its end or when it runs out before it resets; red only once it's used up.
    val ink = when {
        percent >= 100 -> colours.red
        percent >= 90 || out -> colours.warnInk
        else -> colours.label
    }
    val fill = when {
        percent >= 100 -> colours.red
        percent >= 90 || out -> colours.orange
        else -> colours.accentFill
    }
    Column(Modifier.padding(top = 14.dp), verticalArrangement = Arrangement.spacedBy(9.dp)) {
        Row {
            Txt(name, Type.body.weight(FontWeight.SemiBold), modifier = Modifier.alignBy(FirstBaseline), maxLines = 1)
            Spacer(Modifier.width(8.dp))
            val resets = window.resets
            val note = when {
                out -> "runs out ${inWords(runsOut!!, now)}"
                resets != null -> "resets ${inWords(resets, now)}"
                else -> ""
            }
            Txt(note, Type.subheadline, if (out) colours.warnInk else colours.secondary, Modifier.weight(1f).alignBy(FirstBaseline), maxLines = 1)
            Txt("${percent.roundToLong()}%", Type.headline.copy(fontFamily = Faces.display, fontFeatureSettings = "tnum"), ink, Modifier.alignBy(FirstBaseline))
        }
        Meter(percent, fill, 6.dp)
    }
}

/** A rounded meter, `percent` of it filled. */
@Composable
private fun Meter(percent: Double, fill: Color, height: Dp) {
    Box(Modifier.fillMaxWidth().height(height).clip(RoundedCornerShape(50)).background(colours.fillTertiary)) {
        if (percent > 0) {
            Box(Modifier.fillMaxWidth((percent / 100).toFloat().coerceIn(0f, 1f)).height(height).background(fill, RoundedCornerShape(50)))
        }
    }
}
