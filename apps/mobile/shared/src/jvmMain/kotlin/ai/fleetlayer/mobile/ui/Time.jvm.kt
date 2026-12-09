package ai.fleetlayer.mobile.ui

import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.time.Instant

internal actual fun clockTime(date: Instant, weekday: Boolean): String =
    DateTimeFormatter.ofPattern(if (weekday) "EEE h:mm a" else "h:mm a", Locale.getDefault())
        .format(java.time.Instant.ofEpochSecond(date.epochSeconds).atZone(ZoneId.systemDefault()))
