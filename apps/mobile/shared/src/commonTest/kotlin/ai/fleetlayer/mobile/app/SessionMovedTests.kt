package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.ui.movedBy
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.time.Instant
import kotlinx.serialization.json.Json

/** A session the account rotation moved to another Claude account (sc-12967): the line where it happened. */
class SessionMovedTests {
    private fun session(extra: String): Session =
        Session.fromJson(Json.parseToJsonElement("""{"node":"server","sessionId":"api-1"$extra,"meta":{"tab":"api","status":"idle"}}"""))

    @Test
    fun theFleetSaysWhenAndByWhomASessionWasLastMoved() {
        val moved = session(""","moved":{"at":"2026-12-15T09:12:03Z","by":"account rotation"}""").moved
        assertEquals(Session.Move("2026-12-15T09:12:03Z", "account rotation"), moved)
        assertEquals(Instant.parse("2026-12-15T09:12:03Z"), moved?.date)
        // None, or one this version can't read or place in time: no line, and the rest of the row still stands.
        assertNull(session("").moved)
        assertNull(session(""","moved":"yesterday"""").moved)
        assertNull(session(""","moved":{"at":"soon"}""").moved)
        assertEquals("api", session(""","moved":{"by":"account rotation"}""").tab)
    }

    @Test
    fun theLineNamesTheAccountRotation() {
        assertEquals("Moved to another account by the account rotation", movedBy("account rotation"))
        // A move that names nobody is the rotation's, the only mover there is.
        assertEquals(movedBy("account rotation"), movedBy(null))
        assertEquals("Moved to another account by sam", movedBy("sam"))
    }
}
