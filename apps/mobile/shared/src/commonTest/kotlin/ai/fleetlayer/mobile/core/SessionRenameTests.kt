package ai.fleetlayer.mobile.core

import ai.fleetlayer.mobile.app.renameRefusal
import ai.fleetlayer.mobile.ui.renameOk
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json

/** Renaming a session's tab from the phone (sc-12754). */
class SessionRenameTests {
    private fun session(meta: String): Session =
        Session.fromJson(Json.parseToJsonElement("""{"node":"server","sessionId":"api-1","meta":{"tab":"api","status":"idle"$meta}}"""))

    @Test
    fun renameIsOfferedOnlyWhereTheMachineSaysItCan() {
        assertEquals(true, session(""","capabilities":{"rename":true}""").capabilities?.rename)
        assertNull(session(""","capabilities":{"interrupt":true}""").capabilities?.rename)
        assertNull(session("").capabilities?.rename)
    }

    @Test
    fun renamingSendsTheNewNameAndReadsTheOneItHasNow() = runTest {
        var asked: APIRequest? = null
        val client = Client(
            Scripted {
                asked = it
                200 to """{"node":"server","sessionId":"api-1","done":"renamed","tab":"billing"}"""
            },
        )
        assertEquals("billing", client.rename("api@server", "billing"))
        assertEquals("v1/sessions/rename", asked?.path)
        assertEquals(Json.parseToJsonElement("""{"to":"api@server","tab":"billing"}"""), Json.parseToJsonElement(body(asked!!)))
    }

    @Test
    fun aRefusalSaysWhyInTheFleetsWords() = runTest {
        suspend fun refused(status: Int, body: String) = renameRefusal(apiError { Client(Scripted { status to body }).rename("api@server", "docs") })
        assertEquals(
            "docs@server is taken by another running session.",
            refused(409, """{"code":-32012,"message":"docs@server is taken by another running session","data":{"reason":"name_taken"}}"""),
        )
        assertEquals("Your fleet can't rename sessions yet.", refused(404, "not found"))
        assertEquals("Couldn't reach the session. Try again.", refused(502, "<html>bad gateway</html>"))
    }

    @Test
    fun theNewNameFollowsTheMachinesRules() {
        for (ok in listOf("billing", "fleetlayer mobile", "review-2", "Ēnei")) assertTrue(renameOk(ok), ok)
        for (bad in listOf("", " api", "-rf", "a@b", "code`", "two\nlines", "*", "person:nathan", "Plugin:x", "x".repeat(65))) {
            assertFalse(renameOk(bad), bad)
        }
    }
}
