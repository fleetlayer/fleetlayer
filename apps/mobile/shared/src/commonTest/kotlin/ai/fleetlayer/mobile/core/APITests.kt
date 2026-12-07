package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.test.fail
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.async
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.yield

internal class Offline : Exception("no connection")

/** Answers every request from a function, and can be told there's no connection (it throws). */
internal class Scripted(val answer: (APIRequest) -> Pair<Int, String>) : Transport {
    override suspend fun send(request: APIRequest): TransportResponse {
        val (status, body) = answer(request)
        return TransportResponse(status, body.encodeToByteArray())
    }
}

internal fun body(request: APIRequest): String = (request.body ?: ByteArray(0)).decodeToString()

/** Runs `block`, which must throw an `APIError`, and gives it. */
internal suspend fun apiError(block: suspend () -> Unit): APIError {
    try {
        block()
    } catch (e: APIError) {
        return e
    }
    fail("expected an APIError")
}

class RequestsTest {
    private val planning = Session(node = "server", sessionId = "45be", tab = "planning")

    @Test
    fun aRequestCarriesTheDevicesTokenAndKeepsAPlusSign() {
        val request = APIRequest.timeline("c++ build@server", Timeline.Request.After(4096), agentId = "a1")
        assertEquals(
            "https://fleet.example/base/v1/sessions/timeline?to=c%2B%2B%20build@server&after=4096&agentId=a1",
            request.url("https://fleet.example/base"),
        )
        assertEquals("Bearer fld_abc", request.allHeaders("fld_abc")["Authorization"])
        assertEquals("GET", request.method)
        assertNull(request.body)
        assertNull(request.allHeaders("fld_abc")["Content-Type"])
    }

    @Test
    fun pagesAndRecords() {
        assertEquals(listOf(QueryItem("to", "planning@server")), APIRequest.timeline("planning@server", Timeline.Request.Newest).query)
        assertEquals(QueryItem("before", "900"), APIRequest.timeline("planning@server", Timeline.Request.Before(900)).query.last())
        assertEquals(QueryItem("tail", "65536"), APIRequest.timeline("planning@server", Timeline.Request.Newest, tail = 65536).query.last())
        assertEquals(2, APIRequest.timeline("planning@server", Timeline.Request.After(9), tail = 65536).query.size, "after takes no tail")
        val record = APIRequest.record("planning@server", of = ItemID.parse("4096.2")!!)
        assertEquals("v1/sessions/record", record.path)
        assertEquals(QueryItem("at", "4096"), record.query.last())
    }

    @Test
    fun whatIsPosted() {
        val message = OutboxMessage(
            id = "m-0001-abcd", to = "planning@server", text = "yes, split it", createdAt = Instant.fromEpochSeconds(0),
            ifStatusChangedAt = "2026-11-29T10:00:00Z",
        )
        val say = APIRequest.say(message)
        assertEquals("POST", say.method)
        assertEquals("v1/sessions/say", say.path)
        assertEquals("""{"from":"the phone","messageId":"m-0001-abcd","text":"yes, split it","to":"planning@server"}""", body(say))
        val anyway = message.copy(ifStatusChangedAt = null)
        assertFalse(body(APIRequest.say(anyway)).contains("ifStatusChangedAt"))
        assertEquals(
            """{"answers":[{"pick":2},{"picks":[1,3]},{"text":"later"}],"prompt":"p1","to":"planning@server"}""",
            body(APIRequest.answer("planning@server", prompt = "p1", answers = listOf(PromptAnswer(pick = 2), PromptAnswer(picks = listOf(1, 3)), PromptAnswer(text = "later")))),
        )
        assertEquals("v1/sessions/interrupt", APIRequest.interrupt("planning@server").path)
        assertEquals("""{"to":"planning@server"}""", body(APIRequest.interrupt("planning@server")))
        assertEquals("v1/sessions/send-now", APIRequest.sendNow("planning@server").path)
        assertEquals("""{"to":"planning@server"}""", body(APIRequest.sendNow("planning@server")))
        assertEquals("v1/sessions/restart", APIRequest.restart("planning@server").path)
        assertEquals("""{"to":"planning@server"}""", body(APIRequest.restart("planning@server")))
        val own = FleetView(
            icons = mapOf("planning@server" to SessionIcon(text = "$", colour = HexColour.parse("#2dd4bf"))),
            groups = listOf(ViewGroup(id = "g1", label = "Work")),
        )
        assertEquals(
            """{"rev":3,"view":{"groups":[{"id":"g1","label":"Work","sessions":[]}],"icons":{"planning@server":{"colour":"#2dd4bf","text":"$"}}}}""",
            body(APIRequest.putView(own, rev = 3)),
        )
        var moved = own.copy(groups = own.groups + ViewGroup(id = "g2", label = "Home", sessions = listOf("planning@server")))
        moved = moved.moved("planning@server", to = "g1")
        assertEquals(listOf(listOf("planning@server"), emptyList()), moved.groups.map { it.sessions })
        assertEquals("g1", moved.group(of = "planning@server")?.id)
        moved = moved.moved("planning@server", to = null)
        assertNull(moved.group(of = "planning@server"))
        val custom = arrange(listOf(planning), nodes = emptyList(), grouping = Grouping.CUSTOM, order = SessionOrder.ALPHABETICAL, view = own)
        assertEquals(listOf("Work", "Ungrouped"), custom.map { it.title })
        assertEquals(listOf(0, 1), custom.map { it.sessions.size })
        assertEquals("group:g1", custom[0].id)
        assertEquals(
            listOf<String?>(null),
            arrange(listOf(planning), nodes = emptyList(), grouping = Grouping.CUSTOM, order = SessionOrder.ALPHABETICAL, view = null).map { it.title },
        )
        assertEquals("v1/sessions/subagents", APIRequest.subagents("planning@server").path)
        val now = Instant.fromEpochSeconds(1_796_000_000)
        fun at(ago: Long) = (now - ago.seconds).toString()
        val agents = listOf(
            Subagent(agentId = "a1", description = "Old and done", startedAt = at(9000), updatedAt = at(8000), finished = true),
            Subagent(agentId = "a2", kind = "Explore", startedAt = at(300), updatedAt = at(5)),
            Subagent(agentId = "a3", startedAt = at(4000), updatedAt = at(3000)),
            Subagent(agentId = "a4", startedAt = at(100), updatedAt = at(1), finished = true),
        )
        assertEquals(listOf(false, true, false, false), agents.map { it.running(now) }, "one that stopped growing isn't running")
        assertEquals(listOf("a2", "a4", "a3", "a1"), subagentOrder(agents, now).map { it.agentId })
        assertEquals(listOf("Old and done", "Explore", "a3", "a4"), agents.map { it.name })
        assertEquals("""{"node":"server","read":false,"sessionId":"45be"}""", body(APIRequest.mark(planning, read = false)))
        assertEquals("""{"muted":true,"node":"server","sessionId":"45be"}""", body(APIRequest.mark(planning, muted = true)))
        assertEquals("""{"node":"server","sessionId":"45be"}""", body(APIRequest.resume(planning)))
        assertEquals(APIRequest(method = "DELETE", path = "v1/devices/d1"), APIRequest.removeDevice("d1"))
    }
}

class ClientsTest {
    private val planning = Session(node = "server", sessionId = "45be", tab = "planning")

    @Test
    fun answersAreRead() = runTest {
        val client = Client(
            Scripted { request ->
                when (request.path) {
                    "v1/me" -> 200 to """{"person":{"id":"p_1","handle":"sam"},"tenant":"default","device":{"id":"d1","label":"Phone"}}"""
                    "v1/devices" -> 200 to """{"devices":[{"id":"d1","label":"Phone","createdAt":1764400000000,"lastUsedAt":null,"current":true}]}"""
                    "v1/sessions/mark" -> 200 to """{"mark":{"unread":true,"muted":false}}"""
                    "v1/sessions/record" -> 200 to """{"sessionId":"45be","format":"claude-jsonl","record":{"type":"user"}}"""
                    else -> 200 to """{"nodes":[],"sessions":[{"node":"server","sessionId":"45be","meta":{"status":"blocked","prompt":{"id":"p1","kind":"question","at":"2026-11-29T10:00:00Z","source":"hook","questions":[{"header":"Split","question":"Split the migration?","multiSelect":false,"options":[{"n":1,"label":"Yes"},{"n":2,"label":"No","description":"One step"}],"other":3}]}}}]}"""
                }
            },
        )
        assertEquals("sam", client.me().person.handle)
        assertEquals(true, client.devices().first().current)
        assertEquals(SessionMark(unread = true, muted = false), client.mark(planning, read = false))
        assertTrue(client.record("planning@server", of = ItemID.parse("0.0")!!).size > 10)
        val prompt = assertNotNull(client.fleet().sessions.first().prompt)
        assertEquals(BlockedPrompt.Kind.QUESTION, prompt.kind)
        assertEquals(listOf("Yes", "No"), prompt.questions[0].options.map { it.label })
        assertEquals(3, prompt.questions[0].other)
        assertTrue(prompt.options.isEmpty())
    }

    @Test
    fun theFleetIsFollowedByWaitingForItToChange() = runTest {
        val client = Client(
            Scripted { request ->
                when (request.query.firstOrNull()?.value) {
                    null -> 200 to """{"etag":"e1","nodes":[],"sessions":[]}"""
                    "e1" -> 200 to """{"etag":"e2","nodes":[{"name":"server"}],"sessions":[]}"""
                    else -> 200 to """{"unchanged":true,"etag":"e2"}"""
                }
            },
        )
        val first = client.fleet()
        assertEquals("e1", first.etag)
        val second = assertNotNull(client.fleet(after = first))
        assertEquals("e2", second.etag)
        assertEquals(listOf("server"), second.nodes.map { it.name })
        assertNull(client.fleet(after = second))
        assertEquals(listOf("e2", "50"), APIRequest.fleet(unless = "e2", wait = 50).query.map { it.value })
        // A reader names its sealing key ID, for the sealed names sealed to it (sc-10459).
        assertEquals(listOf("unless" to "e2", "wait" to "50", "reader" to "K1"), APIRequest.fleet(unless = "e2", wait = 50, reader = "K1").query.map { it.name to it.value })
        assertEquals(listOf("reader" to "K1"), APIRequest.fleet(reader = "K1").query.map { it.name to it.value })
        assertEquals(APIRequest.fleet, APIRequest.fleet(reader = null))
    }

    @Test
    fun whatGoesWrongHasAName() = runTest {
        suspend fun failure(status: Int, text: String = ""): APIError? = try {
            Client(Scripted { status to text }).fleet()
            null
        } catch (e: APIError) {
            e
        }
        assertEquals(APIError.SignedOut, failure(401))
        assertEquals(APIError.Refused("sam may not read it"), failure(403, """{"code":-32011,"message":"sam may not read it"}"""))
        assertEquals(APIError.NotFound, failure(404))
        assertEquals(APIError.Conflict("the prompt is gone"), failure(409, "the prompt is gone"))
        assertEquals(APIError.TooManyRequests, failure(429))
        assertEquals(APIError.NodeOffline, failure(503, "node laptop is offline"))
        assertEquals(APIError.NodeOffline, failure(503, """{"code":-32010,"message":"node laptop is offline"}"""))
        assertEquals(APIError.Server(503), failure(503), "a proxy's 503 while the control plane restarts")
        assertEquals(APIError.Server(500), failure(500))
        assertEquals(APIError.Unreadable, failure(200, "<html>"))
        val offline = Client(Scripted { throw Offline() })
        val error = apiError { offline.fleet() }
        assertEquals(APIError.Unreachable, error)
        assertTrue(error.isTemporary)
        assertFalse(APIError.SignedOut.isTemporary)
    }

    @Test
    fun aSendThatGotNoAnswerIsTriedAgainWithTheSameID() = runTest {
        val message = OutboxMessage(id = "m-0001-abcd", to = "planning@server", text = "go", createdAt = DisplayClock.now, ifStatusChangedAt = null)
        assertEquals(SendOutcome.NoAnswer, Client(Scripted { throw Offline() }).say(message))
        assertEquals(SendOutcome.Sent(), Client(Scripted { 200 to """{"done":"typed","repeat":true}""" }).say(message))
        assertEquals(SendOutcome.OutcomeUnknown(), Client(Scripted { 409 to """{"error":"outcome_unknown"}""" }).say(message))
    }
}

/** What a scripted control plane was sent, and what it answers next (null: no answer at all). */
private class Line(answers: List<Pair<Int, String>?>) {
    private val answers = answers.toMutableList()
    val sent = mutableListOf<String>()
    var saves = 0
        private set

    fun answer(request: APIRequest): Pair<Int, String> {
        sent.add(lenient { readJson(body(request)) { it.asObject().required("messageId") { id -> id.asString() } } } ?: "?")
        val next = if (answers.isEmpty()) 200 to "{}" else answers.removeAt(0)
        return next ?: throw Offline()
    }

    fun saved() {
        saves += 1
    }
}

class SendersTest {
    private fun message(id: String, to: String = "api@server") =
        OutboxMessage(id = id, to = to, text = "go", createdAt = Instant.fromEpochSeconds(0), ifStatusChangedAt = null)

    @Test
    fun eachSessionsMessagesGoInOrderAndABusyOneWaitsItsTurn() = runTest {
        // api is working when its first message arrives; ci's goes through.
        val line = Line(listOf(409 to """{"code":-32012,"message":"working"}""", 200 to "{}"))
        val sender = Sender(Client(Scripted { line.answer(it) }), outbox = Outbox()) { line.saved() }
        sender.enqueue(message("a1-000000"))
        sender.enqueue(message("a2-000000"))
        sender.enqueue(message("c1-000000", to = "ci@laptop"))
        assertTrue(sender.drain())
        assertEquals(listOf("a1-000000", "c1-000000"), line.sent, "a2 never overtakes a1")
        assertEquals(listOf("a1-000000", "a2-000000"), sender.outbox.messages.map { it.id })
        assertFalse(sender.drain())
        assertEquals(listOf("a1-000000", "c1-000000", "a1-000000", "a2-000000"), line.sent)
        assertTrue(sender.outbox.messages.isEmpty())
        assertEquals(3 + 8, line.saves)
    }

    @Test
    fun noAnswerMeansTheSameIDAgainAndAHeldMessageStopsItsSession() = runTest {
        val line = Line(listOf(null, 200 to """{"repeat":true}""", 409 to """{"error":"moved_on"}"""))
        val sender = Sender(Client(Scripted { line.answer(it) }), outbox = Outbox()) {}
        sender.enqueue(message("a1-000000"))
        assertTrue(sender.drain())
        assertTrue(sender.outbox.messages[0].unanswered)
        sender.enqueue(message("a2-000000"))
        sender.enqueue(message("a3-000000"))
        assertFalse(sender.drain(), "a2 is held for the person: nothing to try again by itself")
        assertEquals(listOf("a1-000000", "a1-000000", "a2-000000"), line.sent)
        assertEquals(
            listOf(OutboxMessage.State.Held(OutboxMessage.Held.MOVED_ON), OutboxMessage.State.Queued),
            sender.outbox.messages.map { it.state },
        )
        sender.change { it.sendAnyway("a2-000000", newID = "unused") }
        assertFalse(sender.drain())
        assertTrue(sender.outbox.messages.isEmpty())
        assertEquals(listOf("a2-000000", "a3-000000"), line.sent.takeLast(2))
    }

    @Test
    fun aMessageOnItsWayWhenTheAppClosedGoesAgain() = runTest {
        val saved = Outbox()
        saved.enqueue(message("a1-000000"))
        saved.sending("a1-000000")
        val line = Line(emptyList())
        val sender = Sender(Client(Scripted { line.answer(it) }), outbox = saved) {}
        assertFalse(sender.drain())
        assertEquals(listOf("a1-000000"), line.sent)
    }

    /** Not in the Swift tests: the actor's rule that a second pass returns at once, kept with a lock. */
    @Test
    fun aSecondPassWhileOneIsRunningReturnsAtOnce() = runTest {
        val gate = Mutex(locked = true)
        val sent = mutableListOf<String>()
        val transport = object : Transport {
            override suspend fun send(request: APIRequest): TransportResponse {
                gate.withLock { }
                sent.add(body(request))
                return TransportResponse(200, "{}".encodeToByteArray())
            }
        }
        val sender = Sender(Client(transport), outbox = Outbox()) {}
        sender.enqueue(message("a1-000000"))
        val first = async { sender.drain() }
        yield()
        // The first pass waits on its answer: a second one leaves it to pick up what's added meanwhile.
        assertFalse(sender.drain())
        sender.enqueue(message("a2-000000"))
        gate.unlock()
        assertFalse(first.await())
        assertEquals(2, sent.size)
        assertTrue(sender.outbox.messages.isEmpty())
        assertEquals(2, sender.tries.size)
        assertEquals("sent", sender.tries[0].outcome)
    }
}

class TakingAMessageBackTest {
    private suspend fun withdrawn(status: Int, body: String): Withdrawn =
        Client(
            Scripted { request ->
                assertEquals("v1/sessions/withdraw", request.path)
                status to body
            },
        ).withdraw("api@laptop", messageId = "m1")

    @Test
    fun onlyDeliveredMeansItWentIn() = runTest {
        assertEquals(Withdrawn.Clear, withdrawn(200, """{"done":"withdrawn"}"""))
        assertEquals(Withdrawn.Clear, withdrawn(404, ""))
        // Out of the session's queue, with its text to change.
        assertEquals(Withdrawn.Unqueued("Add a section", others = emptyList()), withdrawn(200, """{"done":"unqueued","text":"Add a section"}"""))
        assertEquals(Withdrawn.TookOut(with = listOf("m2", "m3")), withdrawn(200, """{"done":"withdrawn","with":["m2","m3"]}"""))
        assertEquals(Withdrawn.Clear, withdrawn(200, """{"done":"withdrawn"}"""))
        assertEquals(
            Withdrawn.NotYet("Your 2 waiting messages are in the session's input line now. Edit one again to take them out."),
            withdrawn(409, """{"error":"queue_in_box","message":"x","data":{"inBox":[{"messageId":"m1","text":"a"},{"messageId":"m2","text":"b"}]}}"""),
        )
        assertEquals(
            Withdrawn.Unqueued("a", others = listOf("b")),
            withdrawn(200, """{"done":"unqueued","text":"a","others":[{"messageId":"m2","text":"b"}],"left":[{"messageId":"m3","text":"c"}]}"""),
        )
        assertEquals(Withdrawn.NotYet("It's being read."), withdrawn(409, """{"error":"conflict","message":"It's being read.","data":{"reason":"read"}}"""))
        assertEquals(Withdrawn.Delivered, withdrawn(409, """{"error":"delivered"}"""))
        assertEquals(Withdrawn.NotYet(null), withdrawn(409, """{"error":"in_flight"}"""))
        val prompt = """{"code":-32012,"message":"api is showing a prompt","data":{"reason":"prompt"}}"""
        assertEquals(Withdrawn.NotYet("api is showing a prompt"), withdrawn(409, prompt))
        apiError { withdrawn(400, "another session's message") }
    }
}

class ALeftMessageTheNodeCantCheckTest {
    private val body = """{"code":-32012,"message":"it's in the input line as a pasted block","data":{"typed":"left","reason":"left_unchecked"}}"""

    @Test
    fun stopsBeingTriedAndIsShown() {
        // Send anyway can still enter it (sc-10153).
        assertEquals(SendOutcome.LeftGone("it's in the input line as a pasted block", inBox = true), SendOutcome.from(409, body.encodeToByteArray()))
        // Left in the box behind a prompt: held the same way, the prompt only the why.
        val prompt = """{"code":-32012,"message":"behind a prompt","data":{"typed":"left","reason":"prompt"}}"""
        assertEquals(SendOutcome.LeftGone("behind a prompt", inBox = true), SendOutcome.from(409, prompt.encodeToByteArray()))
    }

    @Test
    fun isSimplyRemovedWhenDeleted() = runTest {
        val body = body
        val client = Client(Scripted { 409 to body })
        assertEquals(Withdrawn.Clear, client.withdraw("api@laptop", messageId = "m1"))
    }
}

/** The app API's version, offered on every request and checked by the control plane (docs/compatibility.md, On HTTP). */
class ContractTest {
    @Test
    fun everyRequestOffersTheAppApiVersionsItSpeaks() {
        assertEquals("app-api=1", APIRequest.me.allHeaders("fld_abc")["Fleetlayer-Contract"])
        assertEquals("app-api=1", APIRequest.contracts.allHeaders(null)["Fleetlayer-Contract"])
    }

    @Test
    fun noVersionInCommonIsTheControlPlanesSentenceAndWhichSideUpgrades() {
        val body = """{"error":"version_mismatch","message":"This app is older than the control plane: update the app (0.6.0 or later).",
            "data":{"contract":"app-api","ours":[2,2],"theirs":[1,1],"upgrade":"app","release":"0.6.0"}}"""
        val e = assertIs<APIError.VersionMismatch>(APIError.from(426, body.encodeToByteArray()))
        assertEquals("This app is older than the control plane: update the app (0.6.0 or later).", e.reason)
        assertEquals("0.6.0", e.release)
        assertTrue(e.appIsBehind)
        assertFalse(e.isTemporary)
        val plane = assertIs<APIError.VersionMismatch>(APIError.from(426, """{"message":"Upgrade the control plane.","data":{"upgrade":"control plane"}}""".encodeToByteArray()))
        assertFalse(plane.appIsBehind)
        // A bare 426 still says something.
        assertIs<APIError.VersionMismatch>(APIError.from(426, ByteArray(0)))
    }

    @Test
    fun theAppApisCapabilitiesAreReadFromTheContractsList() = runTest {
        val list = """{"build":{"version":"0.5.0"},"contracts":[
            {"name":"link","versions":[1,1],"capabilities":[{"name":"sealed-names","since":1}]},
            {"name":"app-api","versions":[1,2],"capabilities":[{"name":"forms","since":1},{"name":"sealed-summaries","since":2}]}]}"""
        assertEquals(setOf("forms", "sealed-summaries"), Client(Scripted { 200 to list }).capabilities())
        assertEquals(emptySet(), Client(Scripted { 200 to """{"contracts":[{"name":"app-api","versions":[1,1]}]}""" }).capabilities())
        assertEquals(emptySet(), Client(Scripted { 200 to "{}" }).capabilities())
    }
}

/** Not in the Swift tests: the parts of an answer the iPhone app's own types read, read the same way here. */
class AnswersReadAsBeforeTest {
    @Test
    fun aRefusalsTextIsItsMessageThenItsErrorThenItsStart() {
        assertEquals(APIError.Refused("no"), APIError.from(403, """{"error":"no"}""".encodeToByteArray()))
        assertEquals(APIError.Refused("a".repeat(400)), APIError.from(403, "a".repeat(500).encodeToByteArray()))
        // A message that isn't text: the body as it came.
        assertEquals(APIError.Refused("""{"message":3}"""), APIError.from(403, """{"message":3}""".encodeToByteArray()))
        assertNull(APIError.from(204, ByteArray(0)))
        assertIs<APIError.Refused>(APIError.from(302, ByteArray(0)))
    }

    @Test
    fun aTryIsRecordedAsTheIPhoneAppWroteIt() {
        assertEquals("tryLater(Optional(\"working\"), left: false)", SendOutcome.TryLater("working").description)
        assertEquals("tryLater(nil, left: true)", SendOutcome.TryLater(null, left = true).description)
        assertEquals("refused(\"say \\\"no\\\"\")", SendOutcome.Refused("say \"no\"").description)
        val t = SayTry("m1", "a@b", Instant.fromEpochSeconds(978_307_200 + 10), 1.5.seconds, "sent")
        assertEquals("""{"id":"m1","to":"a@b","at":10.0,"took":1.5,"outcome":"sent"}""", t.toJson().toString())
        assertEquals(t, readJson(t.toJson().toString()) { SayTry.fromJson(it) })
    }
}

/** Send anyway (sc-10153): Enter on a session's input box holding a stopped message, and every answer it can get. */
class SendAnywayTest {
    private suspend fun sentAnyway(status: Int, body: String): SentAnyway =
        Client(
            Scripted { request ->
                assertEquals("v1/sessions/send-anyway", request.path)
                val sent = readJson(request.body!!.decodeToString()) { it.asObject() }
                assertEquals("api@laptop", sent["to"]?.asString())
                assertEquals("m1", sent["messageId"]?.asString())
                status to body
            },
        ).sendAnyway("api@laptop", "m1")

    @Test
    fun everyAnswerIsAnOutcome() = runTest {
        assertEquals(SentAnyway.Sent(listOf("m1", "m2")), sentAnyway(200, """{"done":"sent","with":["m1","m2"]}"""))
        assertEquals(SentAnyway.Gone, sentAnyway(200, """{"done":"gone"}"""))
        assertEquals(SentAnyway.Nothing, sentAnyway(409, """{"error":"nothing","message":"nothing of it is held there"}"""))
        assertEquals(SentAnyway.Sent(listOf("m1")), sentAnyway(409, """{"error":"delivered"}"""))
        assertIs<SentAnyway.NotYet>(sentAnyway(409, """{"error":"in_flight"}"""))
        val prompt = """{"code":-32012,"message":"api is showing a prompt","data":{"reason":"prompt"}}"""
        assertEquals(SentAnyway.NotYet("The session is showing a prompt. Answer it first, then send this."), sentAnyway(409, prompt))
        assertIs<SentAnyway.NotYet>(sentAnyway(404, "not found"))
        apiError { sentAnyway(400, "another session's message") }
    }

    @Test
    fun aSayThatEnteredHeldMessagesFirstSaysWhich() {
        val body = """{"done":"typed","sentFirst":["m0"]}""".encodeToByteArray()
        assertEquals(SendOutcome.Sent(listOf("m0")), SendOutcome.from(200, body))
        // Beside someone else's text in the box: held for the person, not tried again by itself.
        val beside = """{"code":-32012,"message":"someone is typing in api","data":{"typed":"left","reason":"typing"}}"""
        assertEquals(SendOutcome.LeftGone("someone is typing in api", inBox = true), SendOutcome.from(409, beside.encodeToByteArray()))
    }
}
