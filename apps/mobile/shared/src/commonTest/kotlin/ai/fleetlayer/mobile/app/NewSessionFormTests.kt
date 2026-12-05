package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Scripted
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.Started
import ai.fleetlayer.mobile.core.body
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

class NewSessionFormTests {
    private val options = """{"suggested":"server","nodes":[
        {"node":"studio","harnesses":["codex"],"managers":["herdr"],"folders":["/Users/sam/app"],"full":"6 of its 6 sessions are open","sessions":6,"maxSessions":6},
        {"node":"server","harnesses":["codex","claude"],"managers":["herdr","tmux"],"folders":["/home/sam/app","/home/sam/docs"],"full":null,"sessions":4}
    ]}"""

    private fun form(asked: MutableList<APIRequest> = mutableListOf(), start: Pair<Int, String> = 200 to """{"node":"server","tab":"api","sessionId":"s9"}""") =
        NewSessionForm(Client(Scripted { r -> asked += r; if (r.method == "POST") start else 200 to options }))

    @Test
    fun itStartsOnTheNodeWithTheMostRoomWithThatNodesDefaults() = runTest {
        val f = form()
        f.load()
        assertEquals(listOf("server", "claude", "herdr", "/home/sam/app"), listOf(f.node, f.harness, f.manager, f.folder))
        assertNull(f.warning)
        assertFalse(f.canStart, "it needs a name")
        f.name = "api"
        assertTrue(f.canStart)
    }

    @Test
    fun aFullNodeIsWarnedAboutButCanBeChosen() = runTest {
        val f = form()
        f.load()
        f.name = "api"
        f.choose("studio")
        assertEquals(listOf("codex", "herdr", "/Users/sam/app"), listOf(f.harness, f.manager, f.folder))
        assertEquals("6 of its 6 sessions are open", f.warning)
        assertTrue(f.canStart)
    }

    @Test
    fun theStartSendsWhatWasChosenAndLeavesDefaultsToTheNode() = runTest {
        val asked = mutableListOf<APIRequest>()
        val f = form(asked)
        f.load()
        f.name = " api "
        f.prompt = "fix the build"
        f.tier = 3
        assertEquals(Started("server", "api", "s9"), f.start())
        val sent = body(asked.single { it.method == "POST" })
        assertTrue(""""tab":"api"""" in sent && """"cwd":"/home/sam/app"""" in sent && """"harness":"claude"""" in sent, sent)
        assertTrue(""""prompt":"fix the build"""" in sent && """"tier":3""" in sent, sent)
        assertFalse("manager" in sent || "model" in sent, "the node's default manager and model aren't named: $sent")
        f.manager = "tmux"
        assertEquals("tmux", f.request().manager)
    }

    @Test
    fun aRefusalIsShownInItsOwnWords() = runTest {
        val f = form(start = 403 to """{"error":"refused","message":"person:sam may not start api@server"}""")
        f.load()
        f.name = "api"
        assertNull(f.start())
        assertEquals("person:sam may not start api@server", f.failed)
        assertFalse(f.starting)
    }

    @Test
    fun theNewSessionIsFoundByItsIdOrItsTab() {
        val sessions = listOf(Session("server", "s1", tab = "api"), Session("server", "s9", tab = "api"))
        assertEquals("s9", NewSessionForm.find(sessions, Started("server", "api", "s9"))?.sessionId)
        assertEquals("s1", NewSessionForm.find(sessions, Started("server", "api", null))?.sessionId)
        assertNull(NewSessionForm.find(sessions, Started("studio", "api", "s9")))
    }
}
