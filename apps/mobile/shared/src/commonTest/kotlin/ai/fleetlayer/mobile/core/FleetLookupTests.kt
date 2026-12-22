package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlinx.serialization.json.Json

/** Which listed session a message to `<tab or ID>@<node>` reaches (sc-13390). */
class FleetLookupTests {
    private fun session(id: String, meta: String): Session =
        Session.fromJson(Json.parseToJsonElement("""{"node":"mac","sessionId":"$id","meta":{"tab":"shapes"$meta}}"""))

    // As the control plane listed it on 22 Dec 2026: the tab's ended session, kept for its unanswered question, sorts
    // before the running one that took over the tab.
    private val ended = session("0497", ""","running":false,"forms":[]""")
    private val live = session("f126", ""","running":true,"status":"working"""")
    private val fleet = Fleet(sessions = listOf(ended, live))

    @Test
    fun aMessageToATabReachesItsRunningSessionNotAnEndedOneListedFirst() {
        assertEquals("f126", fleet.session("shapes@mac")?.sessionId)
    }

    @Test
    fun aMessageToAnIDReachesThatSessionEvenWhenItHasEnded() {
        // A follow-up to a question goes to the session that asked, by ID.
        assertEquals("0497", fleet.session("0497@mac")?.sessionId)
        assertEquals("f126", fleet.session("f126@mac")?.sessionId)
    }

    @Test
    fun aTabWithOnlyAnEndedSessionStillFindsItAndAnUnknownOneNothing() {
        assertEquals("0497", Fleet(sessions = listOf(ended)).session("shapes@mac")?.sessionId)
        assertNull(fleet.session("shapes@other"))
        assertNull(fleet.session("docs@mac"))
    }
}
