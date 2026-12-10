package ai.fleetlayer.mobile.ui

import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.time.Instant

// Android's and the JVM's times, alike but for the clock's format (Time.android.kt, Time.jvm.kt).

internal actual fun relativeShort(date: Instant, now: Instant): String = englishRelativeShort(date, now)

internal actual fun sameDay(a: Instant, b: Instant): Boolean {
    val zone = ZoneId.systemDefault()
    return java.time.Instant.ofEpochSecond(a.epochSeconds).atZone(zone).toLocalDate() ==
        java.time.Instant.ofEpochSecond(b.epochSeconds).atZone(zone).toLocalDate()
}

internal actual fun relativeLong(date: Instant, now: Instant, named: Boolean): String = englishRelativeLong(date, now, named)

internal actual fun dateAndTime(date: Instant): String =
    DateTimeFormatter.ofPattern("MMM d, yyyy 'at' h:mm a", Locale.getDefault())
        .format(java.time.Instant.ofEpochSecond(date.epochSeconds).atZone(ZoneId.systemDefault()))

internal actual fun dayAndMonth(date: Instant, now: Instant): String {
    val zone = ZoneId.systemDefault()
    val day = java.time.Instant.ofEpochMilli(date.toEpochMilliseconds()).atZone(zone)
    val year = java.time.Instant.ofEpochMilli(now.toEpochMilliseconds()).atZone(zone).year
    return DateTimeFormatter.ofPattern(if (day.year == year) "d MMM" else "d MMM yyyy", Locale.getDefault()).format(day)
}

internal actual fun fileStamp(date: Instant): String =
    DateTimeFormatter.ofPattern("yyyyMMdd-HHmmss", Locale.ROOT)
        .format(java.time.Instant.ofEpochSecond(date.epochSeconds).atZone(ZoneId.systemDefault()))

internal actual fun atLocalHour(now: Instant, days: Int, hour: Int): Instant {
    val day = java.time.Instant.ofEpochMilli(now.toEpochMilliseconds()).atZone(ZoneId.systemDefault()).toLocalDate().plusDays(days.toLong())
    return Instant.fromEpochMilliseconds(day.atTime(hour, 0).atZone(ZoneId.systemDefault()).toInstant().toEpochMilli())
}

internal actual fun localHour(now: Instant): Int = java.time.Instant.ofEpochMilli(now.toEpochMilliseconds()).atZone(ZoneId.systemDefault()).hour
