package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.SayFile
import ai.fleetlayer.mobile.core.SayImage
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.core.DoneItem
import ai.fleetlayer.mobile.core.SealMark
import ai.fleetlayer.mobile.core.SealedSays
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

    /** Answers asked to be sealed: to, ID, words, chosen. */
    val answers = mutableListOf<Answer>()

    data class Answer(val to: String, val id: String, val text: String, val chosen: List<Int>)

    override suspend fun sealAnswer(to: String, id: String, text: String, chosen: List<Int>): Sealing {
        answers += Answer(to, id, text, chosen)
        return answer(OutboxMessage(id = id, to = to, text = text, createdAt = kotlin.time.Instant.fromEpochMilliseconds(0), ifStatusChangedAt = null))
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
        // Sealed when it's sent, as the step's answer: its form, version and first question, chosen Done.
        val seals = Seals()
        val (todos, notes) = phone(seals)
        val item = assertNotNull(todos.item(step))
        val form = assertNotNull(item.form)
        assertNull(todos.act(TodoAction.Done(step, "  Paid with the new card.  ")))
        assertEquals(listOf(Seals.Answer(item.from.session, SealedSays.answerId(form.id, form.version, 0), "Paid with the new card.", listOf(0))), seals.answers)
        val (path, body) = notes.posted.single()
        assertEquals("/v1/todo/$step/done", path)
        assertEquals(setOf("sealed"), body.keys, "no words in the clear")

        // Sealing says no: nothing goes, and why shows.
        val (refusing, quiet) = phone(Seals { Sealing.Refused("Not sent. This phone couldn't seal the message.") })
        assertEquals("Not sent. This phone couldn't seal the message.", refusing.act(TodoAction.Done(step, "Again")))
        assertTrue(quiet.posted.isEmpty())

        // The machine has never taken sealed messages: the words go as before. Without words, nothing to seal.
        val clearSeals = Seals { Sealing.Clear }
        val (clear, plain) = phone(clearSeals)
        assertNull(clear.act(TodoAction.Done(step, "Plain")))
        assertEquals("Plain", plain.posted.single().second["text"]!!.jsonPrimitive.content)
        val (wordless, none) = phone(Seals())
        assertNull(wordless.act(TodoAction.Done(step)))
        assertTrue("sealed" !in none.posted.single().second)

        // Its session has ended: the machine opens the words and resumes it, so they go sealed, with nothing to ask.
        val ended = "form:server:support-1:t-4"
        val (resuming, asked) = phone(Seals())
        assertTrue(assertNotNull(resuming.item(ended)).ended)
        assertNull(resuming.act(TodoAction.Done(ended, "Renewed it.")))
        assertEquals(setOf("sealed"), asked.posted.single().second.keys)
    }

    /** The answer ID is the control plane's to the byte: `sealed_say::answer_id`'s pinned values. */
    @Test
    fun anAnswerIdIsBuiltAsTheNodeBuildsIt() {
        assertEquals("answer:f-deploy:2:0", SealedSays.answerId("f-deploy", 2, 0))
        assertEquals("dfe357c495a6ceba78695e981cb412d5ebc7ac7abfb9fe95a9fe314cb4917650", SealedSays.answerId("a/b", 1, 0))
        assertEquals(64, SealedSays.answerId("q".repeat(60), 1, 0).length)
    }
}
