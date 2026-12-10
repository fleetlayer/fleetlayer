package ai.fleetlayer.mobile.ui

import kotlin.time.Instant
import platform.Foundation.NSCalendar
import platform.Foundation.NSCalendarUnitDay
import platform.Foundation.NSCalendarUnitHour
import platform.Foundation.NSCalendarUnitYear
import platform.Foundation.timeIntervalSince1970
import platform.Foundation.NSDate
import platform.Foundation.NSDateFormatter
import platform.Foundation.NSLocale
import platform.Foundation.NSRelativeDateTimeFormatter
import platform.Foundation.NSDateFormatterMediumStyle
import platform.Foundation.NSDateFormatterShortStyle
import platform.Foundation.NSRelativeDateTimeFormatterStyleNamed
import platform.Foundation.NSRelativeDateTimeFormatterStyleNumeric
import platform.Foundation.NSRelativeDateTimeFormatterUnitsStyleAbbreviated
import platform.Foundation.NSRelativeDateTimeFormatterUnitsStyleFull
import platform.Foundation.dateWithTimeIntervalSince1970

private fun Instant.date(): NSDate = NSDate.dateWithTimeIntervalSince1970(epochSeconds + nanosecondsOfSecond / 1e9)

internal actual fun relativeShort(date: Instant, now: Instant): String {
    val words = NSRelativeDateTimeFormatter()
    words.unitsStyle = NSRelativeDateTimeFormatterUnitsStyleAbbreviated
    return words.localizedStringForDate(date.date(), relativeToDate = now.date())
}

internal actual fun clockTime(date: Instant, weekday: Boolean): String {
    val format = NSDateFormatter()
    format.setLocalizedDateFormatFromTemplate(if (weekday) "EEEjmm" else "jmm")
    return format.stringFromDate(date.date())
}

internal actual fun sameDay(a: Instant, b: Instant): Boolean = NSCalendar.currentCalendar.isDate(a.date(), inSameDayAsDate = b.date())

internal actual fun atLocalHour(now: Instant, days: Int, hour: Int): Instant {
    val calendar = NSCalendar.currentCalendar
    val day = calendar.dateByAddingUnit(NSCalendarUnitDay, value = days.toLong(), toDate = now.date(), options = 0u) ?: now.date()
    val at = calendar.dateBySettingHour(hour.toLong(), minute = 0, second = 0, ofDate = day, options = 0u) ?: day
    return Instant.fromEpochMilliseconds((at.timeIntervalSince1970 * 1000).toLong())
}

internal actual fun localHour(now: Instant): Int = NSCalendar.currentCalendar.component(NSCalendarUnitHour, fromDate = now.date()).toInt()

internal actual fun relativeLong(date: Instant, now: Instant, named: Boolean): String {
    val words = NSRelativeDateTimeFormatter()
    words.unitsStyle = NSRelativeDateTimeFormatterUnitsStyleFull
    words.dateTimeStyle = if (named) NSRelativeDateTimeFormatterStyleNamed else NSRelativeDateTimeFormatterStyleNumeric
    return words.localizedStringForDate(date.date(), relativeToDate = now.date())
}

internal actual fun dateAndTime(date: Instant): String {
    val format = NSDateFormatter()
    format.dateStyle = NSDateFormatterMediumStyle
    format.timeStyle = NSDateFormatterShortStyle
    format.doesRelativeDateFormatting = false
    return format.stringFromDate(date.date())
}

internal actual fun dayAndMonth(date: Instant, now: Instant): String {
    val calendar = NSCalendar.currentCalendar
    val sameYear = calendar.component(NSCalendarUnitYear, fromDate = date.date()) == calendar.component(NSCalendarUnitYear, fromDate = now.date())
    val format = NSDateFormatter()
    format.dateFormat = if (sameYear) "d MMM" else "d MMM yyyy"
    return format.stringFromDate(date.date())
}

internal actual fun fileStamp(date: Instant): String {
    val format = NSDateFormatter()
    // The Gregorian calendar and Western digits whatever the phone's own, as a file's name should be.
    format.locale = NSLocale(localeIdentifier = "en_US_POSIX")
    format.dateFormat = "yyyyMMdd-HHmmss"
    return format.stringFromDate(date.date())
}
