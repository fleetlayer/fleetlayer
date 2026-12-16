package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.Copy
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Session
import kotlin.math.abs
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.seconds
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

/** `hour` o'clock where the phone is, `days` days after the day `now` falls on (a snooze's "this evening"). */
internal expect fun atLocalHour(now: Instant, days: Int, hour: Int): Instant

/** The hour of the day where the phone is, 0 to 23. */
internal expect fun localHour(now: Instant): Int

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

/**
 * When a turn ended, under its last answer: how long ago, then the time ("Done 2h ago (12:25 PM)"), with the day once
 * it isn't today ("Done 3d ago (Tue 9:41 AM)") and the date once it's a week or more ago.
 */
fun doneAt(at: Instant, now: Instant = DisplayClock.now): String {
    val time = when {
        sameDay(at, now) -> clockTime(at, weekday = false)
        now - at < 6.days -> clockTime(at, weekday = true)
        else -> dateAndTime(at)
    }
    return "Done ${doneAgo(at, now)} ($time)"
}

/** How long ago a turn ended, as Claude Code writes it: "just now", "2h ago". */
internal fun doneAgo(at: Instant, now: Instant): String =
    if (abs((now - at).inWholeSeconds) < 60) "just now" else englishRelativeShort(at, now)

/**
 * Where a session moved to another Claude account (sc-12967): who moved it and when, the time as a finished turn's.
 * The account rotation is the only mover today, so a move that names nobody is its.
 */
fun movedLine(by: String?, at: Instant, now: Instant = DisplayClock.now): String {
    val time = when {
        sameDay(at, now) -> clockTime(at, weekday = false)
        now - at < 6.days -> clockTime(at, weekday = true)
        else -> dateAndTime(at)
    }
    return "${movedBy(by)} · $time"
}

/** Who moved a session, in words: the account rotation unless the move names someone else. */
fun movedBy(by: String?): String = if (by == null || by == ACCOUNT_ROTATION) Copy.Session.Moved.byRotation else Copy.Session.Moved.by(by)

/** The control plane's name for the account rotation, in a move's `by`. */
const val ACCOUNT_ROTATION = "account rotation"

/** A session the usage tiers hold back: "Saving usage", and until when if the fleet can tell (sc-13062). */
fun paused(pause: Session.UsagePause, now: Instant = DisplayClock.now): String {
    val resumes = pause.resumes
    if (resumes == null || resumes <= now) return Copy.Status.savingUsage
    return Copy.Session.Saving.until(clockTime(resumes, weekday = !sameDay(resumes, now)))
}

/**
 * A time in words against now, as the iPhone's relative formatter writes it in full: "2 days ago", "in 3 hours", and
 * with `named` the named days ("yesterday", "next week").
 */
fun inWords(date: Instant, now: Instant = DisplayClock.now, named: Boolean = true): String = relativeLong(date, now, named)

/**
 * When a request was made: how long ago first, then the date and time ("5 minutes ago · Dec 3, 2026 at 5:42 PM").
 * Every request shows it, so an old one is never mistaken for one just made.
 */
fun askedAt(ms: Long, now: Instant = DisplayClock.now): String {
    val at = Instant.fromEpochMilliseconds(ms)
    val ago = if (abs((now - at).inWholeSeconds) < 60) "Just now" else relativeLong(at, now, named = false)
    return "$ago · ${dateAndTime(at)}"
}

/**
 * How long ago something was asked, short enough for the end of a row, in the dashboard's words (Nathan, 10 Dec 2026):
 * "just now", "5m ago", "2h ago", "yesterday", then the day ("3 Dec", with the year once it isn't this one's).
 */
fun shortAgo(ms: Long, now: Instant = DisplayClock.now): String {
    val at = Instant.fromEpochMilliseconds(ms)
    val s = (now - at).inWholeSeconds.coerceAtLeast(0)
    return when {
        s < 60 -> "just now"
        s < 3600 -> "${s / 60}m ago"
        s < 86_400 -> "${s / 3600}h ago"
        s < 172_800 -> "yesterday"
        else -> dayAndMonth(at, now)
    }
}

/** A day where the phone is, as "3 Dec", with the year ("3 Dec 2025") when it isn't the year `now` falls in. */
internal expect fun dayAndMonth(date: Instant, now: Instant): String

/** The phone's own full words for a time against another (the iPhone's formatter on iOS). */
internal expect fun relativeLong(date: Instant, now: Instant, named: Boolean): String

/** A date and a time in the phone's own format, the date abbreviated ("Dec 3, 2026 at 5:42 PM"). */
internal expect fun dateAndTime(date: Instant): String

/** The local date and time for a file's name: `20261207-143012`. */
internal expect fun fileStamp(date: Instant): String

/** The same words as the iPhone's in full, in English, where the platform has none of its own. */
internal fun englishRelativeLong(date: Instant, now: Instant, named: Boolean): String {
    val seconds = (date - now).inWholeSeconds
    val ago = seconds < 0
    val s = abs(seconds)
    fun some(n: Long, unit: String) = "$n $unit${if (n == 1L) "" else "s"}"
    if (named && s < 60) return "now"
    val (n, unit) = when {
        s < 60 -> s to "second"
        s < 3600 -> s / 60 to "minute"
        s < 86_400 -> s / 3600 to "hour"
        s < 7 * 86_400 -> s / 86_400 to "day"
        s < 30 * 86_400 -> s / (7 * 86_400) to "week"
        s < 365 * 86_400 -> s / (30 * 86_400) to "month"
        else -> s / (365 * 86_400) to "year"
    }
    if (named && n == 1L) {
        when (unit) {
            "day" -> return if (ago) "yesterday" else "tomorrow"
            "week", "month", "year" -> return if (ago) "last $unit" else "next $unit"
        }
    }
    return if (ago) "${some(n, unit)} ago" else "in ${some(n, unit)}"
}

/**
 * The line at the top of Sessions while sessions wait at their usage limit (sc-12808), as the dashboard words it:
 * "Claude usage is back at 9:00 PM, in 9 hours. 3 sessions are waiting for it." `roomAt` is when an account has room
 * again (the trend's `roomAt`); null when no account says.
 */
fun usageWait(waiting: Int, roomAt: Instant?, now: Instant = DisplayClock.now, name: String = "Claude"): String {
    val who = if (waiting == 1) "1\u00A0session is" else "$waiting\u00A0sessions are" // The count never wraps away from its noun.
    return when {
        roomAt == null -> "$who waiting for $name usage."
        roomAt <= now + 60.seconds -> "$name usage is back. $who moving to it and carrying on."
        else -> "$name usage is back at ${clockTime(roomAt, weekday = !sameDay(roomAt, now))}, ${untilWords(roomAt, now)}. $who waiting for it."
    }
}

/** "in 9 hours", rounded to what matters: minutes under an hour, hours under a day and a half, then days. */
internal fun untilWords(at: Instant, now: Instant): String {
    val m = (maxOf(0L, (at - now).inWholeMilliseconds) + 30_000) / 60_000
    val (n, unit) = when {
        m < 60 -> maxOf(1L, m) to "minute"
        m < 2160 -> (m + 30) / 60 to "hour"
        else -> (m + 720) / 1440 to "day"
    }
    return "in $n $unit${if (n == 1L) "" else "s"}"
}
