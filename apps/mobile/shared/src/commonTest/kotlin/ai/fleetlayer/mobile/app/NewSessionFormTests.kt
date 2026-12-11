package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.NoAgent
import ai.fleetlayer.mobile.core.Scripted
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.StartOptions
import ai.fleetlayer.mobile.core.Started
import ai.fleetlayer.mobile.core.body
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json

class NewSessionFormTests {
    private val options = """{"suggested":"server","nodes":[
        {"node":"studio","harnesses":["codex"],"managers":["herdr"],"folders":["/Users/sam/app"],"full":"6 of its 6 sessions are open","sessions":6,"maxSessions":6},
        {"node":"server","harnesses":["codex","claude"],"managers":["herdr","tmux"],"folders":["/home/sam/app","/home/sam/docs"],"full":null,"sessions":4,
         "models":{"claude":["opus","sonnet","haiku"]},"presets":[{"name":"Long review","harness":"claude","model":"opus","effort":"high"}]}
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
    fun withNoSuggestionAMachineOthersReadIsNeverPickedForThePerson() = runTest {
        fun loaded(json: String) = NewSessionForm(Client(Scripted { 200 to json }))
        // Only a team's and the organisation's have room: nothing is picked, so the person chooses (sc-10303).
        val shared = loaded("""{"suggested":null,"nodes":[{"node":"studio","harnesses":["codex"],"owner":"team:design"},
            {"node":"office","harnesses":["codex"],"owner":"tenant"}]}""")
        shared.load()
        assertNull(shared.node)
        shared.name = "api"
        assertFalse(shared.canStart, "no machine is chosen yet")
        // One nobody owns with room is fine to start on.
        val spare = loaded("""{"suggested":null,"nodes":[{"node":"studio","harnesses":["codex"],"owner":"team:design"},
            {"node":"spare","harnesses":["codex"]}]}""")
        spare.load()
        assertEquals("spare", spare.node)
    }

    /** sc-12513: a machine with no agent comes with the control plane's sentence; an older control plane sends none. */
    @Test
    fun aMachineWithNoAgentSaysWhatToDo() {
        val options = StartOptions.fromJson(
            Json.parseToJsonElement(
                """{"suggested":null,"nodes":[],"unavailable":[
                    {"node":"box","reason":"No agent is installed on box: install Claude Code, then run fleetlayer up --add claude-code.","owner":"yours"},
                    {"node":"broken"}]}""",
            ),
        )
        assertEquals(listOf(NoAgent("box", "No agent is installed on box: install Claude Code, then run fleetlayer up --add claude-code.", "yours")), options.unavailable)
        assertEquals(emptyList(), StartOptions.fromJson(Json.parseToJsonElement("""{"suggested":null,"nodes":[]}""")).unavailable)
    }

    @Test
    fun eachMachineSaysWhoElseReadsItsSessions() {
        val nodes = StartOptions.fromJson(
            Json.parseToJsonElement(
                """{"nodes":[{"node":"mine","owner":"yours"},{"node":"family","owner":"team:family-app"},
                    {"node":"office","owner":"tenant"},{"node":"spare","owner":null},{"node":"old"},{"node":"odd","owner":"team:"}]}""",
            ),
        ).nodes
        // Nothing on the person's own machine or one nobody owns; the team by name; "everyone" on the organisation's.
        assertEquals(listOf(null, "family-app", "everyone", null, null, null), nodes.map { it.sharedWith })
        assertEquals("team:family-app", nodes[1].owner)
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
    fun aHarnessOffersItsModelsAndAPresetBringsItsOwnHarnessAndModel() = runTest {
        val asked = mutableListOf<APIRequest>()
        val f = form(asked)
        f.load()
        f.name = "review"
        assertEquals(listOf("opus", "sonnet", "haiku"), f.models)
        f.model = "sonnet"
        f.chooseHarness("codex")
        assertEquals(listOf<Any>("", false), listOf<Any>(f.model, f.typesModel), "a new harness starts at its own default model")
        assertTrue(f.models.isEmpty(), "codex's models aren't known here, so one is typed")
        f.choosePreset("Long review")
        assertEquals("Long review", f.preset)
        f.start()
        val sent = body(asked.single { it.method == "POST" })
        assertTrue("\"preset\":\"Long review\"" in sent, sent)
        assertFalse("harness" in sent || "model" in sent, "a preset brings its own: $sent")
        f.choose("studio")
        assertNull(f.preset, "another machine has its own presets")
        f.choosePreset("Long review")
        assertNull(f.preset, "studio has no such preset")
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

    /** Seen on 6 Dec 2026: a blip while opening it read "That machine is offline." It asks again before saying anything. */
    @Test
    fun aFailedLoadIsAskedAgainBeforeAnythingIsSaid() = runTest {
        var asks = 0
        val waits = mutableListOf<kotlin.time.Duration>()
        val f = NewSessionForm(Client(Scripted { asks += 1; if (asks <= 2) 503 to """{"error":"offline"}""" else 200 to options }), wait = { waits += it })
        f.load()
        assertEquals(3, asks)
        assertNull(f.loadFailed)
        assertEquals("server", f.node)
        assertEquals(NewSessionForm.LOAD_RETRIES.take(2), waits)
        assertFalse(f.loading)

        // Still failing after every try: about the fleet, never "that machine".
        asks = 0
        val down = NewSessionForm(Client(Scripted { asks += 1; 503 to """{"error":"offline"}""" }), wait = {})
        down.load()
        assertEquals(NewSessionForm.LOAD_RETRIES.size + 1, asks)
        assertEquals("Couldn't reach the fleet.", down.loadFailed)

        // A fleet that can't do it at all isn't asked again.
        asks = 0
        val old = NewSessionForm(Client(Scripted { asks += 1; 404 to "" }), wait = {})
        old.load()
        assertEquals(1, asks)
        assertEquals("This fleet can't start sessions from the app yet.", old.loadFailed)
    }

    @Test
    fun theNewSessionIsFoundByItsIdOrItsTab() {
        val sessions = listOf(Session("server", "s1", tab = "api"), Session("server", "s9", tab = "api"))
        assertEquals("s9", NewSessionForm.find(sessions, Started("server", "api", "s9"))?.sessionId)
        assertEquals("s1", NewSessionForm.find(sessions, Started("server", "api", null))?.sessionId)
        assertNull(NewSessionForm.find(sessions, Started("studio", "api", "s9")))
    }
}
