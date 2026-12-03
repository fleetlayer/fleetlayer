package ai.fleetlayer.mobile.ui

import android.text.format.DateFormat
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.time.Instant

internal actual fun relativeShort(date: Instant, now: Instant): String = englishRelativeShort(date, now)

internal actual fun clockTime(date: Instant, weekday: Boolean): String {
    val locale = Locale.getDefault()
    val pattern = DateFormat.getBestDateTimePattern(locale, if (weekday) "EEEjmm" else "jmm")
    return DateTimeFormatter.ofPattern(pattern, locale).format(java.time.Instant.ofEpochSecond(date.epochSeconds).atZone(ZoneId.systemDefault()))
}

internal actual fun sameDay(a: Instant, b: Instant): Boolean {
    val zone = ZoneId.systemDefault()
    return java.time.Instant.ofEpochSecond(a.epochSeconds).atZone(zone).toLocalDate() ==
        java.time.Instant.ofEpochSecond(b.epochSeconds).atZone(zone).toLocalDate()
}
