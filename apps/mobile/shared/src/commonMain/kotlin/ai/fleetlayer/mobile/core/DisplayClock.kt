package ai.fleetlayer.mobile.core

import kotlin.concurrent.Volatile
import kotlin.time.Clock
import kotlin.time.Instant

/**
 * The moment the app shows times against: the real clock, unless the app fixes it. The pictures of the app are taken
 * from the made-up fleet at one fixed moment, so every run draws the same times and a changed picture means changed
 * code. Timeouts and waits keep the real clock.
 */
object DisplayClock {
    @Volatile
    var fixed: Instant? = null

    val now: Instant get() = fixed ?: Clock.System.now()
}
