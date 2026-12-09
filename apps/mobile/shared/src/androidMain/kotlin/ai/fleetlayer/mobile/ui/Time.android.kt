package ai.fleetlayer.mobile.ui

import android.text.format.DateFormat
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.time.Instant

internal actual fun clockTime(date: Instant, weekday: Boolean): String {
    val locale = Locale.getDefault()
    val pattern = DateFormat.getBestDateTimePattern(locale, if (weekday) "EEEjmm" else "jmm")
    return DateTimeFormatter.ofPattern(pattern, locale).format(java.time.Instant.ofEpochSecond(date.epochSeconds).atZone(ZoneId.systemDefault()))
}
