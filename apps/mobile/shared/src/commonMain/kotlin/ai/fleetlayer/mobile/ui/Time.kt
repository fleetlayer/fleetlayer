package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Session
import kotlin.math.abs
import kotlin.time.Instant

/**
 * A time as short as it goes ("4m ago", "2d ago"), against the moment the app shows times against, for the sessions
 * list. Under a minute either way is "now": a server's clock a few seconds ahead of the phone's would otherwise read
 * "in 3 sec.".
 */
fun shortly(date: Instant, now: Instant = DisplayClock.now): String {
    if (abs((date - now).inWholeSeconds) < 60) return "now"
    return relativeShort(date, now)
}

/** The phone's own words for a time against another, in its shortest form (the iPhone's formatter on iOS). */
internal expect fun relativeShort(date: Instant, now: Instant): String

/** The time of day in the phone's own format ("9:41 AM"), after the day of the week when asked ("Sat 9:41 AM"). */
internal expect fun clockTime(date: Instant, weekday: Boolean): String

/** Whether two moments fall on the same day where the phone is. */
internal expect fun sameDay(a: Instant, b: Instant): Boolean

/** The same words as the iPhone's for its shortest form, in English, where the platform has none of its own. */
internal fun englishRelativeShort(date: Instant, now: Instant): String {
    val seconds = (date - now).inWholeSeconds
    val ago = seconds < 0
    val s = abs(seconds)
    val amount = when {
        s < 3600 -> "${s / 60}m"
        s < 86_400 -> "${s / 3600}h"
        s < 7 * 86_400 -> "${s / 86_400}d"
        s < 30 * 86_400 -> "${s / (7 * 86_400)}w"
        s < 365 * 86_400 -> "${s / (30 * 86_400)}mo"
        else -> "${s / (365 * 86_400)}y"
    }
    return if (ago) "$amount ago" else "in $amount"
}

/** A paused session's line: that usage ran low, and when it carries on if the fleet can tell. */
fun paused(pause: Session.UsagePause, now: Instant = DisplayClock.now): String {
    val resumes = pause.resumes
    if (resumes == null || resumes <= now) return "Paused: usage is low"
    return "Paused for usage until ${clockTime(resumes, weekday = !sameDay(resumes, now))}"
}
