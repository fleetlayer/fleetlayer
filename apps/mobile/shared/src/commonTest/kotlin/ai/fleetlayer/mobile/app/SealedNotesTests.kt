package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.core.DoneItem
import ai.fleetlayer.mobile.core.SealMark
import ai.fleetlayer.mobile.core.Sealing
import ai.fleetlayer.mobile.core.TodoAction
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Sealing what it's asked to, or answering as set: what it was asked, kept. */
private class Seals(var answer: (OutboxMessage) -> Sealing = { Sealing.Sealed("ENVELOPE") }) : SaySealing {
    val asked = mutableListOf<OutboxMessage>()
    var marks: (String) -> SealMark = { SealMark.Sealed }

    override fun mark(to: String): SealMark = marks(to)

    override suspend fun seal(message: OutboxMessage, images: List<SayImage>, files: List<SayFile>): Sealing {
        asked += message
        return answer(message)
    }
}

/** The made-up control plane, with Needs you's notes and follow-ups answered here and their bodies kept. */
private class Notes(private val inner: Transport) : Transport {
    val posted = mutableListOf<Pair<String, JsonObject>>()

    /** A sealed follow-up's session has ended, as the plane says. */
    var ended = false

    override suspend fun send(request: APIRequest): TransportResponse {
        val path = "/" + request.path.trimStart('/')
        if (request.method == "POST" && path.endsWith("/note")) {
            val body = Json.parseToJsonElement(request.body!!.decodeToString()).jsonObject
            posted += path to body
            if (ended && "sealed" in body) {
                return TransportResponse(409, """{"error":"ended","message":"this session has ended: resuming it sends your follow-up as its first prompt"}""".encodeToByteArray())
            }
            return TransportResponse(200, """{"ok":true}""".encodeToByteArray())
        }
        if (request.method == "POST" && path.endsWith("/done")) {
            posted += path to Json.parseToJsonElement(request.body!!.decodeToString()).jsonObject
            return TransportResponse(200, """{"ok":true}""".encodeToByteArray())
        }
        return inner.send(request)
    }
}

/**
 * Needs you's notes and follow-ups sealed to the session's machine (sc-12455): written whole as the plane frames them,
 * posted as an envelope with no words, never in the clear where sealing says no, and a session the plane says has ended
 * resumed only when the person sends it again.
 */
class SealedNotesTests {
    @Test
    fun aNoteIsSealedWholeAndThePlaneGetsNoWords() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val notes = Notes(DemoTransport(server, DemoOptions.ADDRESS))
        val seals = Seals()
        val todos = Todos(backgroundScope, Client(notes), MemoryStore(), approver = { null }, sealing = { seals }) { 1_796_100_000_000 }
        todos.refresh()
        val step = "form:server:billing-1:t-1"
        val item = assertNotNull(todos.item(step))
        assertNull(todos.act(TodoAction.Note(step, "  Use the new card.  ", "k1")))
        val sealed = seals.asked.single()
        assertEquals(item.from.session, sealed.to)
        assertEquals("todo-k1", sealed.id)
        assertEquals((item.notePrefix ?: "A note on \"${item.title}\": ") + "Use the new card.", sealed.text)
        val (path, body) = notes.posted.single()
        assertEquals("/v1/todo/$step/note", path)
        assertEquals(setOf("sealed", "messageId", "key"), body.keys)
        assertEquals("todo-k1", body["messageId"]!!.jsonPrimitive.content)

        // Sealing says no (the machine takes sealed messages, and this one couldn't be): nothing goes, and why shows.
        seals.answer = { Sealing.Refused("Not sent. This phone couldn't seal the message.") }
        assertEquals("Not sent. This phone couldn't seal the message.", todos.act(TodoAction.Note(step, "Again", "k2")))
        assertEquals(1, notes.posted.size)
        // Where the phone can't seal and never sealed there, the plane frames it, as before.
        seals.answer = { Sealing.Clear }
        assertNull(todos.act(TodoAction.Note(step, "Plain", "k3")))
        assertEquals("Plain", notes.posted.last().second["text"]!!.jsonPrimitive.content)
    }

    @Test
    fun anEndedSessionIsResumedOnlyWhenTheFollowUpIsSentAgain() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false, caughtUp = true), backgroundScope)
        val notes = Notes(DemoTransport(server, DemoOptions.ADDRESS))
        val seals = Seals()
        val todos = Todos(backgroundScope, Client(notes), MemoryStore(), approver = { null }, sealing = { seals }) { 1_796_100_000_000 }
        todos.refresh()
        val item = assertNotNull(todos.done).first()
        notes.ended = true
        assertEquals(TODO_RESUME_ASK, todos.followUp(item, "And the VPS after that.", "k1"))
        assertEquals("${item.sessionId}@${item.node}", seals.asked.single().to)
        assertEquals(1, notes.posted.size, "the plane's 'ended' is never followed by the words on its own")
        assertTrue("sealed" in notes.posted.single().second && "text" !in notes.posted.single().second)

        // Sent again: now the words go, to start it.
        assertNull(todos.followUp(item, "And the VPS after that.", "k1", resume = true))
        assertEquals("And the VPS after that.", notes.posted.last().second["text"]!!.jsonPrimitive.content)
        assertEquals(1, seals.asked.size, "not sealed again")

        // Not listed any more, on a machine sealed to before: the person decides too, and nothing goes.
        seals.answer = { Sealing.Refused(SaySealer.NO_SESSION) }
        assertEquals(TODO_RESUME_ASK, todos.followUp(item, "More", "k2"))
        assertEquals(2, notes.posted.size)
    }

    @Test
    fun aFollowUpWithNoSessionToSealToAsksFirst() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false, caughtUp = true), backgroundScope)
        val notes = Notes(DemoTransport(server, DemoOptions.ADDRESS))
        val seals = Seals()
        val todos = Todos(backgroundScope, Client(notes), MemoryStore(), approver = { null }, sealing = { seals }) { 1_796_100_000_000 }
        val nowhere = DoneItem(id = "d_nowhere", kind = "question")
        assertEquals(TODO_RESUME_ASK, todos.followUp(nowhere, "Hello", "k1"))
        assertTrue(notes.posted.isEmpty())
        assertTrue(seals.asked.isEmpty())
        assertNull(todos.followUp(nowhere, "Hello", "k1", resume = true))
        assertEquals("Hello", notes.posted.single().second["text"]!!.jsonPrimitive.content)
    }

    @Test
    fun theBoxesSayWhenWordsWillGoUnsealed() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val seals = Seals()
        val todos = Todos(backgroundScope, Client(Notes(DemoTransport(server, DemoOptions.ADDRESS))), MemoryStore(), approver = { null }, sealing = { seals }) { 1_796_100_000_000 }
        todos.refresh()
        val step = "form:server:billing-1:t-1"
        val asked = mutableListOf<String>()
        seals.marks = { asked += it; SealMark.Clear("server") }
        assertEquals(SealMark.Clear("server"), todos.noteMark(step))
        assertEquals(listOf(todos.item(step)!!.from.session), asked)

        val live = DoneItem(id = "d_1", kind = "question", node = "server", sessionId = "abc")
        assertEquals(SealMark.Clear("server"), todos.followUpMark(live))
        assertEquals("abc@server", asked.last())
        // An ended session's follow-up asks before going unsealed, so the box doesn't also say it won't go.
        seals.marks = { SealMark.Blocked("server") }
        assertNull(todos.followUpMark(live.copy(ended = true)))
        assertEquals(SealMark.Blocked("server"), todos.followUpMark(live))
        assertNull(todos.followUpMark(DoneItem(id = "d_2", kind = "question")))
        // No sealing on this phone: nothing to say.
        val plain = Todos(backgroundScope, Client(DemoTransport(server, DemoOptions.ADDRESS)), MemoryStore(), approver = { null }) { 1_796_100_000_000 }
        assertNull(plain.followUpMark(live))
    }

    @Test
    fun doneWithANoteToASealedMachineSendsTheWordsSealed() = runTest {
        val server = DemoServer(DemoOptions(frozen = true, numbered = false), backgroundScope)
        val step = "form:server:billing-1:t-1"
        // A fresh phone each time: a done item leaves the list.
        suspend fun phone(seals: Seals): Pair<Todos, Notes> {
            val notes = Notes(DemoTransport(server, DemoOptions.ADDRESS))
            val todos = Todos(backgroundScope, Client(notes), MemoryStore(), approver = { null }, sealing = { seals }) { 1_796_100_000_000 }
            todos.refresh()
            return todos to notes
        }
        val (todos, notes) = phone(Seals())
        assertNull(todos.done(step, "  Paid with the new card.  ", "k1"))
        assertEquals(listOf("/v1/todo/$step/note", "/v1/todo/$step/done"), notes.posted.map { it.first })
        assertEquals(setOf("sealed", "messageId", "key"), notes.posted[0].second.keys)
        assertTrue(notes.posted.none { (_, body) -> body.toString().contains("new card") }, "no words in the clear")

        // Sealing says no: nothing goes, Done included, and why shows.
        val blocked = Seals { Sealing.Refused("Not sent. This phone couldn't seal the message.") }.apply { marks = { SealMark.Blocked("server") } }
        val (refusing, quiet) = phone(blocked)
        assertEquals("Not sent. This phone couldn't seal the message.", refusing.done(step, "Again", "k2"))
        assertTrue(quiet.posted.isEmpty())

        // The line said unsealed: Done carries the words, as before.
        val (clear, plain) = phone(Seals().apply { marks = { SealMark.Clear("server") } })
        assertNull(clear.done(step, "Plain", "k3"))
        assertEquals("Plain", plain.posted.single().second["text"]!!.jsonPrimitive.content)

        // Its session has ended: it takes no note, and Done resumes it with the words in the clear, so it asks first.
        val ended = "form:server:support-1:t-4"
        val (resuming, asked) = phone(Seals())
        assertTrue(assertNotNull(resuming.item(ended)).ended)
        assertEquals(TODO_DONE_RESUME_ASK, resuming.done(ended, "Renewed it.", "k4"))
        assertTrue(asked.posted.isEmpty())
        assertNull(resuming.done(ended, "Renewed it.", "k4", resume = true))
        assertEquals("/v1/todo/$ended/done", asked.posted.single().first)
        assertEquals("Renewed it.", asked.posted.single().second["text"]!!.jsonPrimitive.content)
    }
}
