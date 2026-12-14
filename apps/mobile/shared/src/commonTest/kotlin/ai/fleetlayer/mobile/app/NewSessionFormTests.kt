package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.NewSession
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

    /** sc-12521: the start waits as long as the control plane gives the machine (170 s), and a little more. */
    @Test
    fun theStartWaitsLongerThanTheControlPlaneDoes() {
        val waits = APIRequest.start(NewSession(tab = "api", cwd = "/home/sam/app")).waitMillis
        assertTrue(waits != null && waits > 170_000L, "waits $waits")
    }

    /** sc-12892: a computer that names the screen gets the phone's own words, with the command that reaches the session. */
    @Test
    fun aNamedSetupScreenIsSaidInThePhonesWords() = runTest {
        val f = form(start = 403 to """{"code":-32001,"message":"Claude Code is showing its first-run setup for sam here.","data":{"mayHaveArrived":true,"node":"server","tab":"api","screen":"first-run"}}""")
        f.load()
        f.name = "api"
        assertNull(f.start())
        assertEquals(Started("server", "api", null, "first-run"), f.opened)
        assertEquals(
            Waits("Claude Code needs its first-time setup on server. To finish it, run fleetlayer attach api there.", "fleetlayer attach api"),
            f.waits,
        )
    }

    @Test
    fun eachScreenHasItsWordsAndAnOddNameIsQuotedForTheShell() {
        val login = Waits.of(Started("studio", "my tab", null, "login"), "claude", null)!!
        assertEquals("fleetlayer attach 'my tab'", login.command)
        assertEquals("Claude Code needs you to sign in on studio. To sign in, run fleetlayer attach 'my tab' there.", login.words)
        val trust = Waits.of(Started("studio", "web", null, "trust"), "codex", "~/code/web")!!
        assertEquals("Codex is asking whether to trust ~/code/web on studio. To answer, run fleetlayer attach web there.", trust.words)
        assertNull(Waits.of(Started("studio", "web", null, "something-new"), "claude", "~/x"), "a screen the phone doesn't know")
        assertEquals("'it'\\''s'", Waits.shellWord("it's"))
        assertEquals("fleetlayer\u00A0attach\u00A0'my\u00A0tab'", login.shown, "the shown command doesn't break across lines")
    }

    /** sc-12519 and sc-12521: a start that stops at Claude Code's first-run setup opened its session, so it's a warning. */
    @Test
    fun aStartThatStopsAtASetupScreenSaysWhichAndThatItOpened() = runTest {
        val says = "Claude Code is showing its first-run setup for sam here (its theme picker). The tmux window stays open, so someone at the computer can finish setup there."
        val f = form(start = 403 to """{"code":-32001,"message":"$says","data":{"mayHaveArrived":true,"node":"server","tab":"api","address":"main:3"}}""")
        f.load()
        f.name = "api"
        assertNull(f.start())
        assertEquals(says, f.failed)
        assertEquals(Started("server", "api", null), f.opened)
        assertNull(f.waits, "an older computer names no screen: its own words show")

        // A plain refusal opened nothing, and a node that seals its names leaves the tab out.
        for (body in listOf("""{"message":"no"}""", """{"message":"no","data":{"mayHaveArrived":true,"node":"server"}}""")) {
            val g = form(start = 403 to body)
            g.load()
            g.name = "api"
            assertNull(g.start())
            assertEquals("no", g.failed)
            assertNull(g.opened)
        }
    }

    /** sc-12521: an answer that never came may still have started it, so the list is looked at before it fails. */
    @Test
    fun aStartWhoseAnswerWasLostIsFoundInTheList() = runTest {
        var listed = emptyList<Session>()
        var looks = 0
        val lost = Client(object : ai.fleetlayer.mobile.core.Transport {
            override suspend fun send(request: APIRequest): ai.fleetlayer.mobile.core.TransportResponse =
                if (request.method == "POST") throw NoAnswer() else ai.fleetlayer.mobile.core.TransportResponse(200, options.encodeToByteArray())
        })
        val f = NewSessionForm(lost, wait = { looks += 1; if (looks == 3) listed = listOf(Session("server", "s9", tab = "api")) }, listed = { listed })
        f.load()
        f.name = "api"
        assertEquals(Started("server", "api", "s9"), f.start())
        assertNull(f.failed)
        assertEquals(3, looks)

        // Never listed: then it's said, after about ten seconds of looking.
        var waited = 0
        val g = NewSessionForm(lost, wait = { waited += 1 }, listed = { emptyList() })
        g.load()
        g.name = "api"
        assertNull(g.start())
        assertEquals("Couldn't reach the fleet.", g.failed)
        assertEquals(NewSessionForm.LOOK_FOR - 1, waited)
        assertFalse(g.starting)
    }

    /** sc-12517: a computer that names its own sessions takes a start with nothing typed, and says what it'll make. */
    @Test
    fun withNothingTypedTheComputerNamesTheSessionAndItsFolder() = runTest {
        val asked = mutableListOf<APIRequest>()
        val named = """{"suggested":"server","nodes":[{"node":"server","harnesses":["claude","codex"],"managers":["tmux"],"folders":[],
            "presets":[{"name":"Long review","harness":"codex"}],
            "defaultTabs":{"claude":"claude-3","codex":"codex-1"},"defaultFolder":"~/fleetlayer/claude-3","folderRoot":"~/fleetlayer"}]}"""
        val f = NewSessionForm(Client(Scripted { r -> asked += r; if (r.method == "POST") 200 to """{"node":"server","tab":"claude-3","sessionId":"s3"}""" else 200 to named }))
        f.load()
        assertEquals("", f.folder)
        assertEquals("claude-3", f.defaultName)
        assertEquals("~/fleetlayer/claude-3", f.defaultFolder)
        assertTrue(f.canStart, "nothing to type")
        // The folder follows the name typed, by the computer's own rule.
        f.name = "Docs review!"
        assertEquals("~/fleetlayer/docs-review", f.defaultFolder)
        f.name = ""
        f.chooseHarness("codex")
        assertEquals("codex-1", f.defaultName)
        f.chooseHarness("claude")
        f.choosePreset("Long review")
        assertEquals("codex-1", f.defaultName, "a preset brings its own harness")
        f.choosePreset(null)
        // A folder typed is a path on the computer.
        f.folder = "projects"
        assertFalse(f.canStart)
        f.folder = "~/projects"
        assertTrue(f.canStart)
        f.folder = ""
        assertEquals(Started("server", "claude-3", "s3"), f.start())
        val sent = Json.parseToJsonElement(body(asked.last())).toString()
        assertTrue(""""tab":""""" in sent && """"cwd":""""" in sent, sent)
    }

    /** An older control plane sends no defaults: a name and a folder are still needed. */
    @Test
    fun anOlderControlPlaneStillNeedsANameAndAFolder() = runTest {
        val f = form()
        f.load()
        f.folder = ""
        f.name = "api"
        assertNull(f.defaultName)
        assertNull(f.defaultFolder)
        assertFalse(f.canStart)
        f.folder = "/home/sam/app"
        f.name = ""
        assertFalse(f.canStart)
    }

    @Test
    fun theFolderRuleIsTheComputers() {
        val node = ai.fleetlayer.mobile.core.StartNode("server", folderRoot = "~/fleetlayer")
        assertEquals("~/fleetlayer/docs-review", node.folderFor("Docs review"))
        assertEquals("~/fleetlayer/a-b", node.folderFor("..a  /  b--"))
        assertEquals("~/fleetlayer/v1.2_x", node.folderFor("v1.2_x"))
        assertEquals("~/fleetlayer/session", node.folderFor("!!!"))
    }
}
