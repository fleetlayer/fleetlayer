package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.AccountUsage
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.UsageTrend
import ai.fleetlayer.mobile.core.UsageWindow
import ai.fleetlayer.mobile.core.dollars
import ai.fleetlayer.mobile.core.hoursInWords
import androidx.compose.foundation.Canvas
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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import kotlin.math.abs
import kotlin.math.roundToLong
import kotlinx.coroutines.async
import kotlinx.coroutines.launch

/** Each account's usage: how much of its allowances is used and when they start again, with each harness's pool. */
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
            var first = true
            var footed = false
            // The first section close under the title; one after a footnote closer than after a card.
            fun gap(footer: Boolean = false): androidx.compose.ui.unit.Dp {
                val gap = if (first) 4.dp else if (footed) SECTION_GAP - 10.dp else SECTION_GAP
                first = false
                footed = footer
                return gap
            }
            trend?.let { t ->
                val pools = t.pools
                for (one in pools) {
                    val paced = one.pool.ratePerHour != null || one.pool.avgPerHour != null
                    PoolSection(if (pools.size > 1) one.name.replaceFirstChar { it.uppercase() } else null, one.pool, gap(footer = paced))
                }
            }
            val list = accounts
            when {
                list != null -> {
                    if (list.isEmpty()) FormSection(gap = gap()) { row { FormRow(it) { Txt("No usage reported yet", Type.body, colours.secondary) } } }
                    for (account in list) {
                        val now = DisplayClock.now
                        // Only when it's old enough to matter: a hub that's asleep stops reporting.
                        val read = if ((now - account.at).inWholeSeconds > 3600) "Read ${inWords(account.at, now)}" else null
                        FormSection(
                            header = account.email ?: account.number?.let { "Account $it" } ?: "Account",
                            footer = read,
                            gap = gap(footer = read != null),
                        ) {
                            account.fiveHour?.let { five -> row { UsageBar(it, "5 hours", five, trend?.window(account.id, "5h")?.runsOut) } }
                            account.sevenDay?.let { seven -> row { UsageBar(it, "7 days", seven, trend?.window(account.id, "7d")?.runsOut) } }
                            for (m in account.models) row { UsageBar(it, m.name, m.window, trend?.window(account.id, m.name)?.runsOut) }
                        }
                    }
                }
                failed -> FormSection(gap = gap()) {
                    row { ButtonRow(it, "Couldn't reach the fleet. Try again.") { scope.launch { load() } } }
                }
                else -> Box(Modifier.fillMaxWidth().padding(top = 20.dp), contentAlignment = Alignment.Center) { Spinner() }
            }
        }
    }
}

private val title2 = Type.headline.copy(fontSize = 22.sp, lineHeight = 26.2.sp, letterSpacing = (-0.26f / 22f).em)

/** All of one harness's accounts together: what's left, how fast it goes, and when it runs dry. */
@Composable
private fun PoolSection(name: String?, pool: UsageTrend.Pool, gap: androidx.compose.ui.unit.Dp) {
    val paced = pool.ratePerHour != null || pool.avgPerHour != null
    FormSection(header = name, footer = if (paced) "Pace is in percent of one account's week." else null, gap = gap) {
        row { place ->
            FormRow(place) {
                Column(Modifier.weight(1f).padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row {
                        pool.percentLeft?.let { left ->
                            Txt("${left.roundToLong()}% left", title2.copy(fontFeatureSettings = "tnum"), modifier = Modifier.alignBy(FirstBaseline))
                        }
                        Spacer(Modifier.weight(1f))
                        pool.accounts?.let { n ->
                            Txt("$n account${if (n == 1) "" else "s"}", Type.footnote, colours.secondary, Modifier.alignBy(FirstBaseline))
                        }
                    }
                    val history = pool.history
                    val capacity = pool.capacity
                    if (history.size > 2 && capacity != null && capacity > 0) Chart(history, capacity)
                    pool.outlook?.let { outlook ->
                        val soon = (outlook.dry - DisplayClock.now).inWholeSeconds < 6 * 3600
                        val ink = if (soon) colours.red else colours.warnInk
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Symbol(Symbols.exclamationTriangleFill, ink, 18.dp, Modifier.padding(top = 1.dp))
                            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                Txt("Runs dry ${clockTime(outlook.dry, weekday = true)}", Type.body, ink)
                                Txt(away(outlook), Type.footnote, colours.secondary)
                            }
                        }
                    }
                }
            }
        }
        pool.ratePerHour?.let { rate -> row { ValueRow(it, "Now", pace(rate)) } }
        pool.avgPerHour?.let { average -> row { ValueRow(it, "Last day", pace(average)) } }
        (pool.costPerHour ?: pool.avgCostPerHour)?.takeIf { it > 0 }?.let { cost -> row { ValueRow(it, "On the API", "${dollars(cost)} an hour") } }
    }
}

/** What's left over time: a line with the area under it in the accent, from empty at the bottom to full at the top. */
@Composable
private fun Chart(history: List<UsageTrend.Level>, capacity: Double) {
    val accent = colours.accent
    Canvas(Modifier.fillMaxWidth().height(56.dp)) {
        val start = history.first().at
        val span = (history.last().at - start).inWholeMilliseconds.coerceAtLeast(1)
        fun point(level: UsageTrend.Level) = Offset(
            size.width * (level.at - start).inWholeMilliseconds / span,
            size.height * (1 - (level.left / capacity).coerceIn(0.0, 1.0)).toFloat(),
        )
        val line = Path().apply {
            history.forEachIndexed { i, level -> point(level).let { if (i == 0) moveTo(it.x, it.y) else lineTo(it.x, it.y) } }
        }
        val area = Path().apply {
            addPath(line)
            lineTo(size.width, size.height)
            lineTo(0f, size.height)
            close()
        }
        drawPath(area, accent.copy(alpha = 0.15f))
        drawPath(line, accent, style = Stroke(1.5.dp.toPx(), join = StrokeJoin.Round))
    }
}

/** How long there'd be nothing, and which pace says so. */
private fun away(outlook: UsageTrend.Outlook): String {
    val parts = buildList {
        outlook.gapHours?.takeIf { it > 0 }?.let { add("Back ${hoursInWords(it)} later") }
        if (outlook.atAverage) add("at the last day's pace")
    }
    return parts.joinToString(", ").replaceFirstChar { it.uppercase() }
}

private fun pace(rate: Double): String = "${oneDecimal(rate)}% an hour"

/** A number with one decimal place, halves away from zero ("3.1"). */
internal fun oneDecimal(x: Double): String {
    val tenths = (abs(x) * 10).let { if (it - it.toLong() >= 0.5) it.toLong() + 1 else it.toLong() }
    return (if (x < 0 && tenths > 0) "-" else "") + "${tenths / 10}.${tenths % 10}"
}

/** One allowance: its name, when it starts again (or runs out first), how much is used, and a bar. */
@Composable
private fun UsageBar(place: Place, name: String, window: UsageWindow, runsOut: kotlin.time.Instant?) {
    val percent = window.percent
    val colour = if (percent >= 90) colours.red else if (percent >= 70) colours.orange else colours.accent
    val now = DisplayClock.now
    FormRow(place) {
        Column(Modifier.weight(1f).padding(vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row {
                Txt(name, Type.body, modifier = Modifier.weight(1f).alignBy(FirstBaseline), maxLines = 1)
                val resets = window.resets
                if (runsOut != null && runsOut > now) {
                    Txt("runs out ${inWords(runsOut, now)}", Type.footnote, colours.warnInk, Modifier.alignBy(FirstBaseline), maxLines = 1)
                } else if (resets != null) {
                    Txt("resets ${inWords(resets, now)}", Type.footnote, colours.secondary, Modifier.alignBy(FirstBaseline), maxLines = 1)
                }
                Spacer(Modifier.width(8.dp))
                Txt(
                    "${percent.roundToLong()}%",
                    Type.body.copy(fontFeatureSettings = "tnum"),
                    if (percent >= 90) colours.red else colours.label,
                    Modifier.alignBy(FirstBaseline),
                )
            }
            Box(Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(50)).background(colours.fillTertiary)) {
                if (percent > 0) {
                    Box(
                        Modifier
                            .fillMaxWidth((percent / 100).toFloat().coerceIn(0f, 1f))
                            .height(6.dp)
                            .background(colour, RoundedCornerShape(50)),
                    )
                }
            }
        }
    }
}
