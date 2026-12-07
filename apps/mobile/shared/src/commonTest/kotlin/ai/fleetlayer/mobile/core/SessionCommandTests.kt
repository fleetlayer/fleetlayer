package ai.fleetlayer.mobile.core

import ai.fleetlayer.mobile.app.commandRefusal
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json

/** A session's slash commands, offered in its menu and typed in from the phone (sc-10689). */
class SessionCommandTests {
    private fun session(meta: String): Session =
        Session.fromJson(Json.parseToJsonElement("""{"node":"server","sessionId":"api-1","meta":{"tab":"api","status":"idle"$meta}}"""))

    @Test
    fun theFleetListsTheCommandsASessionTakes() {
        val s = session(
            ""","capabilities":{"commands":true,"commandList":[""" +
                """{"command":"/compact","description":"Summarise the conversation so far to free up context"},{"command":"/clear"}]}""",
        )
        assertEquals(
            listOf(
                Capabilities.Command("/compact", "Summarise the conversation so far to free up context"),
                Capabilities.Command("/clear"),
            ),
            s.capabilities?.commandList,
        )
        // None listed, or a list that isn't one: no Commands menu, and the rest of what the node says still stands.
        assertEquals(emptyList(), session(""","capabilities":{"interrupt":true}""").capabilities?.commandList)
        val odd = session(""","capabilities":{"interrupt":true,"commandList":"all"}""")
        assertEquals(emptyList(), odd.capabilities?.commandList)
        assertEquals(true, odd.capabilities?.interrupt)
        // One it can't read, one with arguments, one that isn't a slash command or a repeat is left out; the rest stay.
        val mixed = session(
            ""","capabilities":{"commandList":[{"command":"/compact"},{"name":"x"},{"command":"/compact focus on tests"},""" +
                """{"command":"compact"},{"command":"/compact"},{"command":"/clear","description":" "}]}""",
        )
        assertEquals(listOf(Capabilities.Command("/compact"), Capabilities.Command("/clear")), mixed.capabilities?.commandList)
    }

    @Test
    fun aCommandIsSentAsWritten() = runTest {
        var asked: APIRequest? = null
        Client(Scripted { asked = it; 200 to """{"done":"typed"}""" }).sessionCommand("api@server", "/compact")
        assertEquals("v1/sessions/command", asked?.path)
        assertEquals("POST", asked?.method)
        assertEquals(Json.parseToJsonElement("""{"to":"api@server","command":"/compact"}"""), Json.parseToJsonElement(body(asked!!)))
    }

    @Test
    fun aRefusalSaysWhyInTheFleetsWords() = runTest {
        suspend fun refused(status: Int, body: String) =
            commandRefusal(apiError { Client(Scripted { status to body }).sessionCommand("api@server", "/clear") }, "/clear")
        assertEquals(
            "api is working: try again once it's idle.",
            refused(409, """{"code":-32012,"message":"api is working: try again once it's idle","data":{"reason":"state_unknown"}}"""),
        )
        assertEquals("Your fleet can't run commands from here yet.", refused(404, "not found"))
        assertEquals("/clear wasn't sent.", refused(403, "<html>forbidden</html>"))
    }
}
