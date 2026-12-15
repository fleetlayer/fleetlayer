package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.UsageTrend
import ai.fleetlayer.mobile.ui.untilWords
import ai.fleetlayer.mobile.ui.usageWait
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Instant
import kotlinx.serialization.json.Json

/** The line at the top of Sessions while sessions wait at their usage limit (sc-12808), worded as the dashboard's. */
class UsageWaitTests {
    private val now = Instant.parse("2026-12-15T12:00:00Z")

    @Test
    fun itSaysHowManyWaitAndWhenUsageIsBack() {
        assertEquals("3\u00A0sessions are waiting for Claude usage.", usageWait(3, null, now))
        assertEquals("1\u00A0session is waiting for Claude usage.", usageWait(1, null, now))
        assertEquals("Claude usage is back. 2\u00A0sessions are moving to it and carrying on.", usageWait(2, now - 5.minutes, now))
        assertEquals("in 9 hours", untilWords(now + 9.hours + 10.minutes, now))
        assertEquals("in 1 minute", untilWords(now + kotlin.time.Duration.parse("10s"), now))
        assertEquals("in 45 minutes", untilWords(now + 45.minutes, now))
        assertEquals("in 2 days", untilWords(now + 47.hours, now))
    }

    @Test
    fun theTrendSaysWhenAnAccountHasRoom() {
        val pool = UsageTrend.Pool.fromJson(Json.parseToJsonElement("""{"roomAt":"2026-12-15T21:00:00Z","roomAccount":"team@example.com"}"""))
        assertEquals("2026-12-15T21:00:00Z", pool.roomAt)
        assertEquals("team@example.com", pool.roomAccount)
    }
}
