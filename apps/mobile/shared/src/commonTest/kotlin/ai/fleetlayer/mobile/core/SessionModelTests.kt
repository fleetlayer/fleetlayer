package ai.fleetlayer.mobile.core

import ai.fleetlayer.mobile.app.modelRefusal
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json

/** A session's model, the models on offer, and moving it to another (sc-10673). */
class SessionModelTests {
    private fun session(meta: String): Session =
        Session.fromJson(Json.parseToJsonElement("""{"node":"server","sessionId":"api-1","meta":{"tab":"api","status":"idle"$meta}}"""))

    @Test
    fun theFleetSaysWhichModelASessionIsOnAndWhichItCanMoveTo() {
        val s = session(
            ""","model":{"name":"Opus 5.5","id":"claude-opus-5-5","value":"opus"},""" +
                """"capabilities":{"model":{"models":[{"value":"opus","name":"Opus 5.5"},{"value":"fable","name":"Fable 5.2"}]}}""",
        )
        assertEquals(SessionModel("Opus 5.5", "claude-opus-5-5", "opus"), s.model)
        assertEquals(listOf("opus" to "Opus 5.5", "fable" to "Fable 5.2"), s.capabilities?.model?.models?.map { it.value to it.name })
        // A model outside the list has a name only; one the node doesn't know yet isn't there, and nothing is guessed.
        assertEquals(SessionModel("Opus 4.1"), session(""","model":{"name":"Opus 4.1"}""").model)
        assertNull(session("").model)
        assertNull(session(""","model":"opus"""").model)
        // No list, or an empty or unreadable one: no Model menu, and the rest of what the node says still stands.
        assertNull(session(""","capabilities":{"interrupt":true}""").capabilities?.model)
        assertNull(session(""","capabilities":{"model":{"models":[]}}""").capabilities?.model)
        val odd = session(""","capabilities":{"interrupt":true,"model":{"models":"all"}}""")
        assertNull(odd.capabilities?.model)
        assertEquals(true, odd.capabilities?.interrupt)
    }

    @Test
    fun movingASessionSendsTheChoiceAndReadsTheModelItIsOnNow() = runTest {
        var asked: APIRequest? = null
        val client = Client(
            Scripted {
                asked = it
                200 to """{"node":"server","sessionId":"api-1","done":"model_set","model":{"name":"Fable 5.2","id":"claude-fable-5-2","value":"fable"}}"""
            },
        )
        assertEquals(SessionModel("Fable 5.2", "claude-fable-5-2", "fable"), client.setModel("api@server", "fable"))
        assertEquals("v1/sessions/model", asked?.path)
        assertEquals(Json.parseToJsonElement("""{"to":"api@server","model":"fable"}"""), Json.parseToJsonElement(body(asked!!)))
        // An answer with no model still counts: the menu shows the choice's own name.
        assertNull(Client(Scripted { 200 to """{"done":"unchanged"}""" }).setModel("api@server", "fable"))
    }

    @Test
    fun aRefusalSaysWhyInTheFleetsWords() = runTest {
        suspend fun refused(status: Int, body: String) = modelRefusal(apiError { Client(Scripted { status to body }).setModel("api@server", "fable") })
        assertEquals(
            "api is waiting on a prompt: answer it first, so its model wasn't changed.",
            refused(409, """{"code":-32012,"message":"api is waiting on a prompt: answer it first, so its model wasn't changed","data":{"reason":"prompt"}}"""),
        )
        assertEquals("Claude Code doesn't offer fable here.", refused(403, """{"code":-32010,"message":"Claude Code doesn't offer fable here."}"""))
        // A control plane from before this, and a proxy's page, say nothing of their own.
        assertEquals("Your fleet can't change models yet.", refused(404, "not found"))
        assertEquals("Couldn't reach the session. Try again.", refused(502, "<html>bad gateway</html>"))
    }
}
